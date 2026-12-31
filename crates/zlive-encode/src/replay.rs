use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Result, anyhow};
use tracing::{error, info, warn};
use windows::Win32::System::SystemInformation::GetLocalTime;
use zlive_audio::{AUDIO_CHANNELS, EncodedAudioPacket};
use zlive_core::VideoCodec;

use crate::EncodedVideoPacket;
use crate::fmp4::{AudioTrackSpec, Fmp4Writer};

#[derive(Debug, Clone, Default)]
pub struct ReplayBufferStats {
    pub active: bool,
    pub target_secs: u32,
    pub buffered_secs: f32,
    pub ram_bytes: u64,
    pub saving: bool,
    pub clips_saved: u32,
    pub last_clip_path: Option<PathBuf>,
    pub last_clip_summary: Option<String>,
    pub last_error: Option<String>,
}

struct SharedReplayState {
    buffered_ms: AtomicU64,
    ram_bytes: AtomicU64,
    saving: AtomicBool,
    clips_saved: AtomicU32,
    last_clip_path: Mutex<Option<PathBuf>>,
    last_clip_summary: Mutex<Option<String>>,
    last_error: Mutex<Option<String>>,
}

/// Pure in-memory GOP-aligned rolling ring buffer for encoded video + multi-track AAC audio.
///
/// Guarantees that trimming old packets always advances to a clean IDR keyframe boundary so
/// every saved clip starts instantaneously on an IDR frame with synchronized multi-track audio.
pub struct ReplayRing {
    max_duration_100ns: i64,
    video: VecDeque<EncodedVideoPacket>,
    audio: VecDeque<EncodedAudioPacket>,
    ram_bytes: u64,
}

impl ReplayRing {
    pub fn new(target_secs: u32) -> Self {
        let secs = target_secs.clamp(5, 300) as i64;
        Self {
            max_duration_100ns: secs * 10_000_000,
            video: VecDeque::with_capacity(secs as usize * 62),
            audio: VecDeque::with_capacity(secs as usize * 200),
            ram_bytes: 0,
        }
    }

    pub fn push_video(&mut self, pkt: EncodedVideoPacket) {
        // Wait for the very first IDR keyframe before buffering anything.
        if self.video.is_empty() && !pkt.is_keyframe {
            return;
        }
        self.ram_bytes = self.ram_bytes.saturating_add(pkt.annex_b.len() as u64);
        self.video.push_back(pkt);
        self.trim_to_window();
    }

    pub fn push_audio(&mut self, pkt: EncodedAudioPacket) {
        if self.video.is_empty() {
            return;
        }
        self.ram_bytes = self.ram_bytes.saturating_add(pkt.data.len() as u64);
        self.audio.push_back(pkt);
    }

    fn trim_to_window(&mut self) {
        let (Some(first), Some(last)) = (self.video.front(), self.video.back()) else {
            return;
        };
        let span = (last.dts_100ns + last.duration_100ns) - first.dts_100ns;
        if span <= self.max_duration_100ns {
            return;
        }

        // Find the furthest keyframe index that still keeps >= target_secs (or at least 1 full GOP).
        let cutoff_dts = (last.dts_100ns + last.duration_100ns) - self.max_duration_100ns;
        let mut drop_to: Option<usize> = None;
        for (i, p) in self.video.iter().enumerate().skip(1) {
            if p.is_keyframe && p.dts_100ns <= cutoff_dts {
                drop_to = Some(i);
            } else if p.dts_100ns > cutoff_dts {
                break;
            }
        }

        if let Some(idx) = drop_to {
            for _ in 0..idx {
                if let Some(removed) = self.video.pop_front() {
                    self.ram_bytes = self.ram_bytes.saturating_sub(removed.annex_b.len() as u64);
                }
            }
            if let Some(new_first) = self.video.front() {
                let min_audio_pts = new_first.dts_100ns.saturating_sub(250_000); // 25 ms margin
                while let Some(front_a) = self.audio.front() {
                    if front_a.pts_100ns < min_audio_pts {
                        if let Some(removed) = self.audio.pop_front() {
                            self.ram_bytes =
                                self.ram_bytes.saturating_sub(removed.data.len() as u64);
                        }
                    } else {
                        break;
                    }
                }
            }
        }
    }

    pub fn buffered_ms(&self) -> u64 {
        let (Some(first), Some(last)) = (self.video.front(), self.video.back()) else {
            return 0;
        };
        let span_100ns = ((last.dts_100ns + last.duration_100ns) - first.dts_100ns).max(0);
        (span_100ns / 10_000) as u64
    }

    pub fn ram_bytes(&self) -> u64 {
        self.ram_bytes
    }

    pub fn snapshot(&self) -> Option<(Vec<EncodedVideoPacket>, Vec<EncodedAudioPacket>, f32)> {
        if self.video.is_empty() {
            return None;
        }
        let secs = self.buffered_ms() as f32 / 1000.0;
        let v: Vec<EncodedVideoPacket> = self.video.iter().cloned().collect();
        let a: Vec<EncodedAudioPacket> = self.audio.iter().cloned().collect();
        Some((v, a, secs))
    }
}

/// Dedicated background RAM Replay Buffer that receives encoded video & 4-track AAC packets
/// with zero SSD wear and flushes instant Hybrid MP4 clips on demand.
pub struct ReplayBufferWriter {
    target_secs: u32,
    video_tx: Option<mpsc::SyncSender<EncodedVideoPacket>>,
    audio_tx: Option<mpsc::SyncSender<EncodedAudioPacket>>,
    save_tx: Option<mpsc::Sender<PathBuf>>,
    stop: Arc<AtomicBool>,
    shared: Arc<SharedReplayState>,
    join: Option<JoinHandle<()>>,
}

impl ReplayBufferWriter {
    pub fn start(
        target_secs: u32,
        codec: VideoCodec,
        width: u32,
        height: u32,
        audio_track_count: usize,
    ) -> Result<(Self, mpsc::SyncSender<EncodedAudioPacket>)> {
        let target_secs = target_secs.clamp(15, 120);
        let track_count = audio_track_count.clamp(1, 4);
        let (video_tx, video_rx) = mpsc::sync_channel::<EncodedVideoPacket>(360);
        let (audio_tx, audio_rx) = mpsc::sync_channel::<EncodedAudioPacket>(1024);
        let (save_tx, save_rx) = mpsc::channel::<PathBuf>();
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(SharedReplayState {
            buffered_ms: AtomicU64::new(0),
            ram_bytes: AtomicU64::new(0),
            saving: AtomicBool::new(false),
            clips_saved: AtomicU32::new(0),
            last_clip_path: Mutex::new(None),
            last_clip_summary: Mutex::new(None),
            last_error: Mutex::new(None),
        });

        let stop_bg = Arc::clone(&stop);
        let shared_bg = Arc::clone(&shared);

        let join = thread::Builder::new()
            .name("zlive-replay-buffer".to_string())
            .spawn(move || {
                zlive_gpu::set_current_thread_background_priority();
                let mut ring = ReplayRing::new(target_secs);
                info!(target_secs, width, height, ?codec, "Started RAM Replay Buffer");

                loop {
                    let mut did_work = false;
                    while let Ok(vpkt) = video_rx.try_recv() {
                        did_work = true;
                        ring.push_video(vpkt);
                    }
                    while let Ok(apkt) = audio_rx.try_recv() {
                        did_work = true;
                        ring.push_audio(apkt);
                    }
                    if did_work {
                        shared_bg
                            .buffered_ms
                            .store(ring.buffered_ms(), Ordering::Relaxed);
                        shared_bg
                            .ram_bytes
                            .store(ring.ram_bytes(), Ordering::Relaxed);
                    }

                    while let Ok(clip_path) = save_rx.try_recv() {
                        did_work = true;
                        match ring.snapshot() {
                            Some((video_pkts, audio_pkts, dur_secs)) => {
                                shared_bg.saving.store(true, Ordering::Relaxed);
                                let shared_save = Arc::clone(&shared_bg);
                                let _ = thread::Builder::new()
                                    .name("zlive-clip-writer".to_string())
                                    .spawn(move || {
                                        zlive_gpu::set_current_thread_background_priority();
                                        let res = write_clip_mp4(
                                            &clip_path,
                                            codec,
                                            width,
                                            height,
                                            track_count,
                                            &video_pkts,
                                            &audio_pkts,
                                        );
                                        match res {
                                            Ok(bytes) => {
                                                let mb = bytes as f64 / (1024.0 * 1024.0);
                                                let summary = format!(
                                                    "Clip guardado · {:.0}s · {:.1} MB",
                                                    dur_secs.round(),
                                                    mb
                                                );
                                                info!(
                                                    file = %clip_path.display(),
                                                    secs = dur_secs,
                                                    bytes,
                                                    "Saved Replay Buffer clip"
                                                );
                                                shared_save
                                                    .clips_saved
                                                    .fetch_add(1, Ordering::Relaxed);
                                                if let Ok(mut g) = shared_save.last_clip_path.lock()
                                                {
                                                    *g = Some(clip_path);
                                                }
                                                if let Ok(mut g) =
                                                    shared_save.last_clip_summary.lock()
                                                {
                                                    *g = Some(summary);
                                                }
                                                if let Ok(mut g) = shared_save.last_error.lock() {
                                                    *g = None;
                                                }
                                            }
                                            Err(err) => {
                                                error!("Replay clip write failed: {err:#}");
                                                if let Ok(mut g) = shared_save.last_error.lock() {
                                                    *g = Some(format!("{err:#}"));
                                                }
                                            }
                                        }
                                        shared_save.saving.store(false, Ordering::Relaxed);
                                    });
                            }
                            None => {
                                warn!("Replay Buffer save requested before first keyframe arrived");
                                if let Ok(mut g) = shared_bg.last_error.lock() {
                                    *g = Some(
                                        "El búfer aún no tiene suficientes fotogramas".to_string(),
                                    );
                                }
                            }
                        }
                    }

                    if stop_bg.load(Ordering::Relaxed) && !did_work {
                        break;
                    }
                    if !did_work {
                        thread::sleep(Duration::from_millis(5));
                    }
                }
                info!("Stopped RAM Replay Buffer");
            })?;

        let handle = Self {
            target_secs,
            video_tx: Some(video_tx),
            audio_tx: Some(audio_tx.clone()),
            save_tx: Some(save_tx),
            stop,
            shared,
            join: Some(join),
        };
        Ok((handle, audio_tx))
    }

    pub fn try_send_video(&self, pkt: EncodedVideoPacket) -> bool {
        if let Some(tx) = &self.video_tx {
            tx.try_send(pkt).is_ok()
        } else {
            false
        }
    }

    pub fn save_clip(&self, output_path: PathBuf) -> Result<()> {
        self.save_tx
            .as_ref()
            .ok_or_else(|| anyhow!("Replay Buffer no está activo"))?
            .send(output_path)
            .map_err(|_| anyhow!("Hilo del Replay Buffer desconectado"))
    }

    pub fn stats(&self) -> ReplayBufferStats {
        ReplayBufferStats {
            active: true,
            target_secs: self.target_secs,
            buffered_secs: self.shared.buffered_ms.load(Ordering::Relaxed) as f32 / 1000.0,
            ram_bytes: self.shared.ram_bytes.load(Ordering::Relaxed),
            saving: self.shared.saving.load(Ordering::Relaxed),
            clips_saved: self.shared.clips_saved.load(Ordering::Relaxed),
            last_clip_path: self
                .shared
                .last_clip_path
                .lock()
                .ok()
                .and_then(|g| g.clone()),
            last_clip_summary: self
                .shared
                .last_clip_summary
                .lock()
                .ok()
                .and_then(|g| g.clone()),
            last_error: self.shared.last_error.lock().ok().and_then(|g| g.clone()),
        }
    }
}

impl Drop for ReplayBufferWriter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.video_tx.take();
        self.audio_tx.take();
        self.save_tx.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

pub fn write_clip_mp4(
    path: &Path,
    codec: VideoCodec,
    width: u32,
    height: u32,
    audio_track_count: usize,
    video_pkts: &[EncodedVideoPacket],
    audio_pkts: &[EncodedAudioPacket],
) -> Result<u64> {
    let track_count = audio_track_count.clamp(1, 4);
    let asc = audio_specific_config_48k_stereo();
    let tracks = (0..track_count)
        .map(|_| AudioTrackSpec {
            bitrate_bps: 192_000,
            audio_specific_config: asc.clone(),
        })
        .collect();

    let mut writer = Fmp4Writer::create(path, codec, width, height, tracks)?;
    let mut audio_idx = 0usize;

    for vpkt in video_pkts {
        // Interleave audio packets chronologically ahead of each video packet.
        while let Some(apkt) = audio_pkts.get(audio_idx) {
            if apkt.pts_100ns <= vpkt.dts_100ns {
                if apkt.track_index < track_count {
                    let _ = writer.push_audio_frame(apkt.track_index, &apkt.data);
                }
                audio_idx += 1;
            } else {
                break;
            }
        }
        let cts_offset_100ns = (vpkt.pts_100ns - vpkt.dts_100ns).max(0);
        writer.push_video_frame(
            &vpkt.annex_b,
            vpkt.duration_100ns,
            cts_offset_100ns,
            vpkt.is_keyframe,
        )?;
    }
    while let Some(apkt) = audio_pkts.get(audio_idx) {
        if apkt.track_index < track_count {
            let _ = writer.push_audio_frame(apkt.track_index, &apkt.data);
        }
        audio_idx += 1;
    }

    writer.finish()?;
    Ok(writer.bytes_written())
}

pub fn next_clip_path(base_output_dir: &str, is_vertical: bool) -> PathBuf {
    let clips_dir = PathBuf::from(base_output_dir).join("Clips");
    // SAFETY: Win32 `GetLocalTime` writes into a valid `SYSTEMTIME` struct.
    let st = unsafe { GetLocalTime() };
    let suffix = if is_vertical { "_vertical" } else { "" };
    let filename = format!(
        "ZLive_Clip_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}{suffix}.mp4",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    );
    clips_dir.join(filename)
}

fn audio_specific_config_48k_stereo() -> Vec<u8> {
    let audio_object_type: u16 = 2; // AAC-LC
    let sampling_freq_index: u16 = 3; // 48000 Hz
    let channel_config: u16 = AUDIO_CHANNELS as u16;
    let val = (audio_object_type << 11) | (sampling_freq_index << 7) | (channel_config << 3);
    val.to_be_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_h264_idr() -> Vec<u8> {
        vec![
            0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0xAC, 0xD9, 0x40, 0x78, 0x02, 0x27, // SPS
            0, 0, 0, 1, 0x68, 0xEB, 0xE3, 0xCB, // PPS
            0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00, 0x11, 0x22, // IDR
        ]
    }

    fn fake_h264_p() -> Vec<u8> {
        vec![0, 0, 0, 1, 0x41, 0x9A, 0x11, 0x22, 0x33]
    }

    #[test]
    fn replay_ring_trims_cleanly_on_idr_boundaries_and_writes_hybrid_mp4() {
        let mut ring = ReplayRing::new(5); // 5-second rolling window
        let frame_dur = 10_000_000 / 30; // 30 fps
        // Push 10 seconds (300 frames) with 2-second GOPs (IDR every 60 frames)
        for i in 0..300i64 {
            let is_idr = i % 60 == 0;
            let dts = i * frame_dur;
            ring.push_video(EncodedVideoPacket {
                codec: VideoCodec::H264,
                pts_100ns: dts,
                dts_100ns: dts,
                duration_100ns: frame_dur,
                is_keyframe: is_idr,
                annex_b: Arc::from(if is_idr { fake_h264_idr() } else { fake_h264_p() }),
            });
            if i % 2 == 0 {
                for trk in 0..4 {
                    ring.push_audio(EncodedAudioPacket {
                        track_index: trk,
                        pts_100ns: dts,
                        duration_samples: 1024,
                        data: vec![0xDE, 0xAD, 0xBE, 0xEF],
                    });
                }
            }
        }

        let (v, a, secs) = ring.snapshot().expect("snapshot should exist");
        assert!(v[0].is_keyframe, "trimmed clip must start on an IDR keyframe");
        assert!(
            (4.5..=7.5).contains(&secs),
            "expected ~5-6s buffered window, got {secs:.2}s"
        );
        assert!(!a.is_empty());

        let out = std::env::temp_dir().join("zlive_replay_clip_test.mp4");
        let _ = std::fs::remove_file(&out);
        let bytes = write_clip_mp4(&out, VideoCodec::H264, 1920, 1080, 4, &v, &a)
            .expect("write_clip_mp4 should succeed");
        assert!(bytes > 1024);
        let raw = std::fs::read(&out).unwrap();
        assert!(raw.windows(4).any(|w| w == b"moov"), "missing standard moov");
        assert!(raw.windows(4).any(|w| w == b"stss"), "missing stss keyframe table");
        assert!(raw.windows(4).any(|w| w == b"co64"), "missing co64 chunk table");
        let _ = std::fs::remove_file(&out);
    }
}
