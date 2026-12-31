use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use tracing::{error, info, warn};
use windows::Win32::System::SystemInformation::GetLocalTime;
use zlive_audio::{AUDIO_CHANNELS, EncodedAudioPacket};

use crate::fmp4::{AudioTrackSpec, Fmp4Writer};
use crate::EncodedVideoPacket;

#[derive(Debug, Clone, Default)]
pub struct RecordingStats {
    pub active: bool,
    pub path: Option<PathBuf>,
    pub elapsed_secs: f32,
    pub bytes_written: u64,
    pub video_frames: u64,
    pub last_error: Option<String>,
}

struct SharedState {
    bytes_written: AtomicU64,
    video_frames: AtomicU64,
    error: Mutex<Option<String>>,
}

/// Dedicated background disk/muxing thread writing crash-safe multi-track `fMP4` files.
pub struct RecordingWriter {
    path: PathBuf,
    started_at: Instant,
    video_tx: Option<mpsc::SyncSender<EncodedVideoPacket>>,
    audio_tx: Option<mpsc::SyncSender<EncodedAudioPacket>>,
    stop: Arc<AtomicBool>,
    shared: Arc<SharedState>,
    join: Option<JoinHandle<()>>,
}

impl RecordingWriter {
    pub fn start(
        path: PathBuf,
        codec: crate::VideoCodec,
        width: u32,
        height: u32,
        audio_track_count: usize,
    ) -> Result<(Self, mpsc::SyncSender<EncodedAudioPacket>)> {
        let track_count = audio_track_count.clamp(1, 4);
        // Default MPEG-4 AudioSpecificConfig for 48 kHz Stereo AAC-LC (`0x11 0x90`, or `0x12 0x10` for 44.1).
        let asc = audio_specific_config_48k_stereo();
        let tracks = (0..track_count)
            .map(|_| AudioTrackSpec {
                bitrate_bps: 192_000,
                audio_specific_config: asc.clone(),
            })
            .collect();

        let mut writer = Fmp4Writer::create(&path, codec, width, height, tracks)?;
        let (video_tx, video_rx) = mpsc::sync_channel::<EncodedVideoPacket>(360);
        let (audio_tx, audio_rx) = mpsc::sync_channel::<EncodedAudioPacket>(1024);
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(SharedState {
            bytes_written: AtomicU64::new(0),
            video_frames: AtomicU64::new(0),
            error: Mutex::new(None),
        });

        let stop_bg = Arc::clone(&stop);
        let shared_bg = Arc::clone(&shared);
        let path_log = path.clone();

        let join = thread::Builder::new()
            .name("zlive-fmp4-writer".to_string())
            .spawn(move || {
                zlive_gpu::set_current_thread_background_priority();
                info!(file = %path_log.display(), "Started crash-safe fMP4 recording writer");
                loop {
                    let mut did_work = false;
                    while let Ok(vpkt) = video_rx.try_recv() {
                        did_work = true;
                        let cts_offset_100ns = (vpkt.pts_100ns - vpkt.dts_100ns).max(0);
                        if let Err(err) = writer.push_video_frame(
                            &vpkt.annex_b,
                            vpkt.duration_100ns,
                            cts_offset_100ns,
                            vpkt.is_keyframe,
                        ) {
                            error!("fMP4 video write error: {err:#}");
                            if let Ok(mut g) = shared_bg.error.lock() {
                                *g = Some(format!("{err:#}"));
                            }
                            break;
                        }
                        shared_bg.video_frames.fetch_add(1, Ordering::Relaxed);
                        shared_bg
                            .bytes_written
                            .store(writer.bytes_written(), Ordering::Relaxed);
                    }

                    while let Ok(apkt) = audio_rx.try_recv() {
                        did_work = true;
                        if let Err(err) = writer.push_audio_frame(apkt.track_index, &apkt.data) {
                            warn!("fMP4 audio write error: {err:#}");
                        }
                        shared_bg
                            .bytes_written
                            .store(writer.bytes_written(), Ordering::Relaxed);
                    }

                    if stop_bg.load(Ordering::Relaxed) && !did_work {
                        break;
                    }
                    if !did_work {
                        thread::park_timeout(Duration::from_millis(20));
                    }
                }

                if let Err(err) = writer.finish() {
                    error!("fMP4 finish error: {err:#}");
                }
                shared_bg
                    .bytes_written
                    .store(writer.bytes_written(), Ordering::Relaxed);
                info!(
                    file = %path_log.display(),
                    bytes = writer.bytes_written(),
                    "Finished fMP4 recording"
                );
            })?;

        let handle = Self {
            path,
            started_at: Instant::now(),
            video_tx: Some(video_tx),
            audio_tx: Some(audio_tx.clone()),
            stop,
            shared,
            join: Some(join),
        };
        Ok((handle, audio_tx))
    }

    pub fn try_send_video(&self, pkt: EncodedVideoPacket) -> bool {
        if let Some(tx) = &self.video_tx {
            let ok = tx.try_send(pkt).is_ok();
            if ok && let Some(join) = &self.join {
                join.thread().unpark();
            }
            ok
        } else {
            false
        }
    }

    pub fn stats(&self) -> RecordingStats {
        RecordingStats {
            active: true,
            path: Some(self.path.clone()),
            elapsed_secs: self.started_at.elapsed().as_secs_f32(),
            bytes_written: self.shared.bytes_written.load(Ordering::Relaxed),
            video_frames: self.shared.video_frames.load(Ordering::Relaxed),
            last_error: self.shared.error.lock().ok().and_then(|g| g.clone()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RecordingWriter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.video_tx.take();
        self.audio_tx.take();
        if let Some(join) = self.join.take() {
            join.thread().unpark();
            let _ = join.join();
        }
    }
}

/// Generates a clean local-time gameplay recording path inside `output_dir`, e.g.
/// `Videos\ZLive\ZLive_2026-12-12_02-30-15.mp4` (or `_vertical.mp4` for 9:16).
pub fn next_recording_path(output_dir: &str, is_vertical: bool) -> PathBuf {
    let ts = local_timestamp_slug();
    let suffix = if is_vertical { "_vertical" } else { "" };
    Path::new(output_dir).join(format!("ZLive_{ts}{suffix}.mp4"))
}

fn local_timestamp_slug() -> String {
    // SAFETY: `GetLocalTime` fills a stack-local POD `SYSTEMTIME` struct.
    let st = unsafe { GetLocalTime() };
    if st.wYear >= 2000 {
        format!(
            "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        )
    } else {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("rec_{secs}")
    }
}

fn audio_specific_config_48k_stereo() -> Vec<u8> {
    // AudioObjectType = 2 (AAC-LC -> 5 bits: 00010), samplingFrequencyIndex = 3 (48kHz -> 4 bits: 0011),
    // channelConfiguration = AUDIO_CHANNELS (2 -> 4 bits: 0010), 3 trailing zero bits -> [0x11, 0x90]
    let ch = (AUDIO_CHANNELS as u8) & 0x0F;
    vec![0x11, 0x80 | (ch << 3)]
}
