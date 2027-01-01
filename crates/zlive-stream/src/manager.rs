use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tracing::{info, warn};
use zlive_audio::EncodedAudioPacket;
use zlive_core::{CanvasKind, DestinationConfig, VideoCodec};
use zlive_encode::EncodedVideoPacket;

use crate::flv::{
    build_audio_frame, build_audio_multitrack_frame, build_audio_multitrack_sequence_header,
    build_audio_sequence_header, build_video_frame_from_annex_b,
    build_video_sequence_header_from_annex_b,
};
use crate::mpegts::MpegTsMuxer;
use crate::rtmp::{PublishMetadata, RtmpClient};
use crate::srt::SrtClient;
use crate::url::StreamTargetUrl;

/// Maximum queued video frames per destination before GOP-aware backpressure drops frames (1.0s @ 60fps).
/// Keeps live stream latency tightly bounded without accumulating silent delay on uplink hiccups.
const MAX_VIDEO_QUEUE: usize = 60;
/// Maximum queued audio frames per destination (~1.28s @ 48 kHz AAC).
const MAX_AUDIO_QUEUE: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestinationConnectionState {
    Idle,
    Connecting,
    Live,
    Reconnecting,
    Error,
}

#[derive(Debug, Clone)]
pub struct DestinationRuntimeStats {
    pub id: String,
    pub name: String,
    pub canvas: CanvasKind,
    pub state: DestinationConnectionState,
    pub bitrate_kbps: u32,
    pub dropped_frames: u64,
    pub rtt_ms: u32,
    pub queued_video_frames: u32,
    pub uptime_secs: f32,
    pub reconnect_attempts: u32,
    pub next_retry_secs: f32,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct StreamStats {
    pub active: bool,
    pub elapsed_secs: f32,
    pub total_kbps: u32,
    pub total_dropped_frames: u64,
    pub max_rtt_ms: u32,
    pub max_queued_video_frames: u32,
    pub live_count: usize,
    pub total_count: usize,
    pub destinations: Vec<DestinationRuntimeStats>,
}

impl StreamStats {
    pub fn destination(&self, id: &str) -> Option<&DestinationRuntimeStats> {
        self.destinations.iter().find(|d| d.id == id)
    }
}

#[derive(Debug, Clone)]
pub struct CanvasStreamSpec {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub initial_seq_headers_annex_b: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct StreamStartConfig {
    pub destinations: Vec<DestinationConfig>,
    pub horizontal: Option<CanvasStreamSpec>,
    pub vertical: Option<CanvasStreamSpec>,
    pub audio_bitrate_kbps: u32,
    pub audio_specific_config: Vec<u8>,
    pub vod_track_enabled: bool,
}

#[derive(Clone)]
enum QueuedPacket {
    Video {
        timestamp_ms: u32,
        pts_ms: u32,
        is_keyframe: bool,
        seq_header: Option<Arc<Vec<u8>>>,
        payload: Arc<Vec<u8>>,
        raw_annex_b: Arc<[u8]>,
    },
    Audio {
        timestamp_ms: u32,
        payload: Arc<Vec<u8>>,
        raw_aac: Arc<[u8]>,
    },
}

struct QueueInner {
    packets: VecDeque<QueuedPacket>,
    video_count: usize,
    audio_count: usize,
    wait_for_keyframe: bool,
    closed: bool,
}

struct PacketQueue {
    inner: Mutex<QueueInner>,
    cv: Condvar,
}

impl PacketQueue {
    fn new() -> Self {
        Self {
            inner: Mutex::new(QueueInner {
                packets: VecDeque::with_capacity(128),
                video_count: 0,
                audio_count: 0,
                wait_for_keyframe: false,
                closed: false,
            }),
            cv: Condvar::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_video(
        &self,
        timestamp_ms: u32,
        pts_ms: u32,
        is_keyframe: bool,
        seq_header: Option<Arc<Vec<u8>>>,
        payload: Arc<Vec<u8>>,
        raw_annex_b: Arc<[u8]>,
        dropped_counter: &AtomicU64,
    ) {
        let Ok(mut q) = self.inner.lock() else {
            return;
        };
        if q.closed {
            return;
        }
        if q.wait_for_keyframe && !is_keyframe {
            dropped_counter.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if is_keyframe {
            q.wait_for_keyframe = false;
        }

        if q.video_count >= MAX_VIDEO_QUEUE {
            // GOP-aware congestion drop: discard stale queued video frames cleanly so latency
            // never snowballs and healthy sibling destinations stay unaffected.
            let mut dropped = 0u64;
            if is_keyframe {
                q.packets.retain(|p| match p {
                    QueuedPacket::Video { .. } => {
                        dropped += 1;
                        false
                    }
                    QueuedPacket::Audio { .. } => true,
                });
                q.video_count = 0;
            } else {
                // Incoming frame is a P-frame while queue is saturated: drop it and wait for next IDR.
                q.wait_for_keyframe = true;
                dropped_counter.fetch_add(1, Ordering::Relaxed);
                return;
            }
            if dropped > 0 {
                dropped_counter.fetch_add(dropped, Ordering::Relaxed);
            }
        }

        q.packets.push_back(QueuedPacket::Video {
            timestamp_ms,
            pts_ms,
            is_keyframe,
            seq_header,
            payload,
            raw_annex_b,
        });
        q.video_count += 1;
        self.cv.notify_one();
    }

    fn push_audio(&self, timestamp_ms: u32, payload: Arc<Vec<u8>>, raw_aac: Arc<[u8]>) {
        let Ok(mut q) = self.inner.lock() else {
            return;
        };
        if q.closed {
            return;
        }
        if q.audio_count >= MAX_AUDIO_QUEUE {
            // Pop oldest audio packet to bound memory if destination is offline/reconnecting.
            if let Some(pos) = q
                .packets
                .iter()
                .position(|p| matches!(p, QueuedPacket::Audio { .. }))
            {
                q.packets.remove(pos);
                q.audio_count = q.audio_count.saturating_sub(1);
            }
        }
        q.packets.push_back(QueuedPacket::Audio {
            timestamp_ms,
            payload,
            raw_aac,
        });
        q.audio_count += 1;
        self.cv.notify_one();
    }

    fn clear_stale_media(&self) {
        if let Ok(mut q) = self.inner.lock() {
            q.packets.clear();
            q.video_count = 0;
            q.audio_count = 0;
            q.wait_for_keyframe = true;
        }
    }

    fn pop_wait(&self, timeout: Duration) -> Option<QueuedPacket> {
        let Ok(mut q) = self.inner.lock() else {
            return None;
        };
        if q.packets.is_empty() && !q.closed {
            let res = self.cv.wait_timeout(q, timeout);
            q = match res {
                Ok((guard, _)) => guard,
                Err(poison) => poison.into_inner().0,
            };
        }
        let pkt = q.packets.pop_front()?;
        match &pkt {
            QueuedPacket::Video { .. } => q.video_count = q.video_count.saturating_sub(1),
            QueuedPacket::Audio { .. } => q.audio_count = q.audio_count.saturating_sub(1),
        }
        Some(pkt)
    }

    fn queued_video_frames(&self) -> u32 {
        self.inner
            .lock()
            .map(|q| q.video_count as u32)
            .unwrap_or(0)
    }

    fn close(&self) {
        if let Ok(mut q) = self.inner.lock() {
            q.closed = true;
            q.packets.clear();
            q.video_count = 0;
            q.audio_count = 0;
        }
        self.cv.notify_all();
    }
}

struct SharedDestState {
    state: Mutex<DestinationConnectionState>,
    bitrate_kbps: AtomicU32,
    dropped_frames: AtomicU64,
    rtt_ms: AtomicU32,
    queued_video_frames: AtomicU32,
    reconnect_attempts: AtomicU32,
    connected_at: Mutex<Option<Instant>>,
    retry_at: Mutex<Option<Instant>>,
    last_error: Mutex<Option<String>>,
}

impl SharedDestState {
    fn new(initial: DestinationConnectionState) -> Self {
        Self {
            state: Mutex::new(initial),
            bitrate_kbps: AtomicU32::new(0),
            dropped_frames: AtomicU64::new(0),
            rtt_ms: AtomicU32::new(0),
            queued_video_frames: AtomicU32::new(0),
            reconnect_attempts: AtomicU32::new(0),
            connected_at: Mutex::new(None),
            retry_at: Mutex::new(None),
            last_error: Mutex::new(None),
        }
    }

    fn set_state(&self, st: DestinationConnectionState) {
        if let Ok(mut g) = self.state.lock() {
            *g = st;
        }
        if st == DestinationConnectionState::Live {
            if let Ok(mut g) = self.connected_at.lock() {
                *g = Some(Instant::now());
            }
            if let Ok(mut g) = self.retry_at.lock() {
                *g = None;
            }
        } else {
            if let Ok(mut g) = self.connected_at.lock() {
                *g = None;
            }
            self.bitrate_kbps.store(0, Ordering::Relaxed);
            self.rtt_ms.store(0, Ordering::Relaxed);
            self.queued_video_frames.store(0, Ordering::Relaxed);
        }
    }

    fn set_error(&self, msg: Option<String>) {
        if let Ok(mut g) = self.last_error.lock() {
            *g = msg;
        }
    }

    fn set_retry_at(&self, at: Option<Instant>) {
        if let Ok(mut g) = self.retry_at.lock() {
            *g = at;
        }
    }

    fn snapshot(&self, id: &str, name: &str, canvas: CanvasKind) -> DestinationRuntimeStats {
        let state = self
            .state
            .lock()
            .map(|g| *g)
            .unwrap_or(DestinationConnectionState::Idle);
        let uptime_secs = self
            .connected_at
            .lock()
            .ok()
            .and_then(|g| g.map(|t| t.elapsed().as_secs_f32()))
            .unwrap_or(0.0);
        let next_retry_secs = self
            .retry_at
            .lock()
            .ok()
            .and_then(|g| {
                g.map(|t| t.saturating_duration_since(Instant::now()).as_secs_f32())
            })
            .unwrap_or(0.0);
        let last_error = self.last_error.lock().ok().and_then(|g| g.clone());
        DestinationRuntimeStats {
            id: id.to_string(),
            name: name.to_string(),
            canvas,
            state,
            bitrate_kbps: self.bitrate_kbps.load(Ordering::Relaxed),
            dropped_frames: self.dropped_frames.load(Ordering::Relaxed),
            rtt_ms: self.rtt_ms.load(Ordering::Relaxed),
            queued_video_frames: self.queued_video_frames.load(Ordering::Relaxed),
            uptime_secs,
            reconnect_attempts: self.reconnect_attempts.load(Ordering::Relaxed),
            next_retry_secs,
            last_error,
        }
    }
}

struct DestinationWorker {
    id: String,
    name: String,
    canvas: CanvasKind,
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<u64>, Condvar)>,
    queue: Arc<PacketQueue>,
    shared: Arc<SharedDestState>,
    join: Option<JoinHandle<()>>,
}

impl DestinationWorker {
    fn signal_wake(&self) {
        let (lock, cv) = &*self.wake;
        if let Ok(mut epoch) = lock.lock() {
            *epoch = epoch.wrapping_add(1);
            cv.notify_all();
        }
    }

    fn signal_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.signal_wake();
    }
}

/// Resilient multistream orchestrator fanning out zero-copy `Arc` FLV packets from Horizontal
/// (`16:9`) and Vertical (`9:16`) encoders + 48 kHz AAC audio to independent RTMP/RTMPS workers.
type AudioQueueList = Arc<RwLock<Vec<(String, Arc<PacketQueue>, bool)>>>;

pub struct MultistreamManager {
    started_at: Instant,
    stop: Arc<AtomicBool>,
    workers: Vec<DestinationWorker>,
    audio_queues: AudioQueueList,
    audio_join: Option<JoinHandle<()>>,
    audio_tx_keep: Option<mpsc::SyncSender<EncodedAudioPacket>>,
    audio_seq_header: Arc<Vec<u8>>,
    vod_audio_seq_header: Arc<Vec<u8>>,
    audio_bitrate_kbps: u32,
    vod_track_enabled: bool,
    canvas_specs: HashMap<CanvasKind, CanvasStreamSpec>,
    video_seq_headers: HashMap<CanvasKind, Arc<Vec<u8>>>,
    canvas_codecs: HashMap<CanvasKind, VideoCodec>,
    keyframe_req_h: Arc<AtomicBool>,
    keyframe_req_v: Arc<AtomicBool>,
}

impl MultistreamManager {
    pub fn start(
        cfg: StreamStartConfig,
    ) -> anyhow::Result<(Self, mpsc::SyncSender<EncodedAudioPacket>)> {
        if cfg.destinations.is_empty() {
            return Err(anyhow::anyhow!(
                "No hay destinos activos para iniciar el directo"
            ));
        }

        let stop = Arc::new(AtomicBool::new(false));
        let keyframe_req_h = Arc::new(AtomicBool::new(true));
        let keyframe_req_v = Arc::new(AtomicBool::new(true));

        let mut canvas_specs = HashMap::new();
        let mut video_seq_headers = HashMap::new();
        let mut canvas_codecs = HashMap::new();
        if let Some(h) = &cfg.horizontal {
            canvas_specs.insert(CanvasKind::Horizontal, h.clone());
            canvas_codecs.insert(CanvasKind::Horizontal, h.codec);
            if let Some(seq) =
                build_video_sequence_header_from_annex_b(h.codec, &h.initial_seq_headers_annex_b)
            {
                video_seq_headers.insert(CanvasKind::Horizontal, Arc::new(seq));
            }
        }
        if let Some(v) = &cfg.vertical {
            canvas_specs.insert(CanvasKind::Vertical, v.clone());
            canvas_codecs.insert(CanvasKind::Vertical, v.codec);
            if let Some(seq) =
                build_video_sequence_header_from_annex_b(v.codec, &v.initial_seq_headers_annex_b)
            {
                video_seq_headers.insert(CanvasKind::Vertical, Arc::new(seq));
            }
        }

        let audio_seq_header = Arc::new(build_audio_sequence_header(&cfg.audio_specific_config));
        let vod_audio_seq_header = Arc::new(build_audio_multitrack_sequence_header(
            1,
            &cfg.audio_specific_config,
        ));
        let audio_queues: AudioQueueList =
            Arc::new(RwLock::new(Vec::with_capacity(cfg.destinations.len())));

        // Dedicated audio fan-out thread: packetizes each 21.33 ms AAC frame ONCE into an Arc
        // and broadcasts to all horizontal & vertical destinations without blocking the audio mixer.
        let (audio_tx, audio_rx) = mpsc::sync_channel::<EncodedAudioPacket>(512);
        let a_stop = Arc::clone(&stop);
        let a_queues = Arc::clone(&audio_queues);
        let audio_join = thread::Builder::new()
            .name("zlive-stream-audio".to_string())
            .spawn(move || {
                while !a_stop.load(Ordering::Relaxed) {
                    match audio_rx.recv_timeout(Duration::from_millis(25)) {
                        Ok(pkt) => {
                            let ts_ms = (pkt.pts_100ns.max(0) / 10_000) as u32;
                            if pkt.track_index == 0 {
                                let flv = Arc::new(build_audio_frame(&pkt.data));
                                let raw_aac: Arc<[u8]> = Arc::from(pkt.data.as_slice());
                                if let Ok(qs) = a_queues.read() {
                                    for (_, q, _) in qs.iter() {
                                        q.push_audio(ts_ms, Arc::clone(&flv), Arc::clone(&raw_aac));
                                    }
                                }
                            } else if pkt.track_index == 1 {
                                let flv = Arc::new(build_audio_multitrack_frame(1, &pkt.data));
                                let empty_aac: Arc<[u8]> = Arc::from([]);
                                if let Ok(qs) = a_queues.read() {
                                    for (_, q, vod_enabled) in qs.iter() {
                                        if *vod_enabled {
                                            q.push_audio(
                                                ts_ms,
                                                Arc::clone(&flv),
                                                Arc::clone(&empty_aac),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })?;

        let mut mgr = Self {
            started_at: Instant::now(),
            stop,
            workers: Vec::with_capacity(cfg.destinations.len()),
            audio_queues,
            audio_join: Some(audio_join),
            audio_tx_keep: Some(audio_tx.clone()),
            audio_seq_header,
            vod_audio_seq_header,
            audio_bitrate_kbps: cfg.audio_bitrate_kbps,
            vod_track_enabled: cfg.vod_track_enabled,
            canvas_specs,
            video_seq_headers,
            canvas_codecs,
            keyframe_req_h,
            keyframe_req_v,
        };

        for dest in cfg.destinations {
            mgr.add_or_restart_destination(dest)?;
        }

        Ok((mgr, audio_tx))
    }

    /// Registers an on-demand canvas encoder spec (e.g. Vertical `9:16` started mid-stream).
    pub fn register_canvas_spec(&mut self, canvas: CanvasKind, spec: CanvasStreamSpec) {
        self.canvas_codecs.insert(canvas, spec.codec);
        if let Some(seq) =
            build_video_sequence_header_from_annex_b(spec.codec, &spec.initial_seq_headers_annex_b)
        {
            self.video_seq_headers.insert(canvas, Arc::new(seq));
        }
        self.canvas_specs.insert(canvas, spec);
    }

    /// Hot-adds a new destination or restarts an existing one with updated URL/key/canvas
    /// without interrupting any other active destination.
    pub fn add_or_restart_destination(&mut self, dest: DestinationConfig) -> anyhow::Result<()> {
        self.remove_destination(&dest.id);

        let Some(spec) = self.canvas_specs.get(&dest.canvas).cloned() else {
            return Err(anyhow::anyhow!(
                "No hay encoder activo para el lienzo {:?}",
                dest.canvas
            ));
        };

        let dest_vod =
            self.vod_track_enabled && dest.platform == zlive_core::PlatformKind::Twitch;
        let queue = Arc::new(PacketQueue::new());
        if let Ok(mut qs) = self.audio_queues.write() {
            qs.push((dest.id.clone(), Arc::clone(&queue), dest_vod));
        }

        let shared = Arc::new(SharedDestState::new(DestinationConnectionState::Connecting));
        let kf_req = match dest.canvas {
            CanvasKind::Horizontal => Arc::clone(&self.keyframe_req_h),
            CanvasKind::Vertical => Arc::clone(&self.keyframe_req_v),
        };
        kf_req.store(true, Ordering::Release);

        let meta = PublishMetadata {
            width: spec.width,
            height: spec.height,
            fps: spec.fps,
            video_bitrate_kbps: spec.bitrate_kbps,
            audio_bitrate_kbps: self.audio_bitrate_kbps,
            codec: spec.codec,
            vod_track_enabled: dest_vod,
        };

        let w_stop = Arc::new(AtomicBool::new(false));
        let w_wake = Arc::new((Mutex::new(0u64), Condvar::new()));
        let w_queue = Arc::clone(&queue);
        let w_shared = Arc::clone(&shared);
        let w_stop_bg = Arc::clone(&w_stop);
        let w_wake_bg = Arc::clone(&w_wake);
        let w_audio_seq = Arc::clone(&self.audio_seq_header);
        let w_vod_audio_seq = if dest_vod {
            Some(Arc::clone(&self.vod_audio_seq_header))
        } else {
            None
        };
        let w_dest = dest.clone();

        let thread_name = format!(
            "zlive-rtmp-{}",
            dest.name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(12)
                .collect::<String>()
        );
        let join = thread::Builder::new().name(thread_name).spawn(move || {
            destination_worker_loop(
                w_dest,
                meta,
                w_audio_seq,
                w_vod_audio_seq,
                w_queue,
                w_shared,
                kf_req,
                w_stop_bg,
                w_wake_bg,
            );
        })?;

        self.workers.push(DestinationWorker {
            id: dest.id,
            name: dest.name,
            canvas: dest.canvas,
            stop: w_stop,
            wake: w_wake,
            queue,
            shared,
            join: Some(join),
        });
        Ok(())
    }

    /// Stops and removes a single destination mid-stream without blocking the UI thread.
    pub fn remove_destination(&mut self, id: &str) {
        if let Ok(mut qs) = self.audio_queues.write() {
            qs.retain(|(qid, _, _)| qid != id);
        }
        if let Some(pos) = self.workers.iter().position(|w| w.id == id) {
            let mut w = self.workers.remove(pos);
            w.signal_stop();
            if let Some(join) = w.join.take() {
                let _ = thread::Builder::new()
                    .name("zlive-rtmp-reap".to_string())
                    .spawn(move || {
                        let _ = join.join();
                    });
            }
        }
    }

    /// Immediately wakes a reconnecting destination so it retries right away without waiting for backoff.
    pub fn reconnect_now(&self, id: &str) {
        if let Some(w) = self.workers.iter().find(|w| w.id == id) {
            w.signal_wake();
        }
    }

    /// Packetizes one encoded video frame ONCE for `canvas` and fans out zero-copy `Arc` payloads
    /// to every destination bound to that canvas.
    pub fn push_video(&mut self, canvas: CanvasKind, pkt: &EncodedVideoPacket) {
        let codec = self
            .canvas_codecs
            .get(&canvas)
            .copied()
            .unwrap_or(pkt.codec);

        if pkt.is_keyframe
            && let Some(seq) = build_video_sequence_header_from_annex_b(codec, &pkt.annex_b)
        {
            self.video_seq_headers.insert(canvas, Arc::new(seq));
        }

        let cts_ms = ((pkt.pts_100ns - pkt.dts_100ns) / 10_000).clamp(0, 0x007F_FFFF) as i32;
        let Some(flv_frame) =
            build_video_frame_from_annex_b(codec, pkt.is_keyframe, cts_ms, &pkt.annex_b)
        else {
            return;
        };

        let ts_ms = (pkt.dts_100ns.max(0) / 10_000) as u32;
        let pts_ms = (pkt.pts_100ns.max(0) / 10_000) as u32;
        let payload = Arc::new(flv_frame);
        let seq_header = self.video_seq_headers.get(&canvas).cloned();

        for w in &self.workers {
            if w.canvas == canvas {
                w.queue.push_video(
                    ts_ms,
                    pts_ms,
                    pkt.is_keyframe,
                    seq_header.clone(),
                    Arc::clone(&payload),
                    Arc::clone(&pkt.annex_b),
                    &w.shared.dropped_frames,
                );
            }
        }
    }

    /// Returns true once whenever any destination on `canvas` newly connected/reconnected and needs
    /// an immediate IDR keyframe to go live with minimal latency.
    pub fn take_keyframe_request(&self, canvas: CanvasKind) -> bool {
        match canvas {
            CanvasKind::Horizontal => self.keyframe_req_h.swap(false, Ordering::AcqRel),
            CanvasKind::Vertical => self.keyframe_req_v.swap(false, Ordering::AcqRel),
        }
    }

    pub fn stats(&self) -> StreamStats {
        let mut dests = Vec::with_capacity(self.workers.len());
        let mut total_kbps = 0u32;
        let mut total_dropped = 0u64;
        let mut max_rtt_ms = 0u32;
        let mut max_queued_video_frames = 0u32;
        let mut live_count = 0usize;

        for w in &self.workers {
            let st = w.shared.snapshot(&w.id, &w.name, w.canvas);
            total_kbps = total_kbps.saturating_add(st.bitrate_kbps);
            total_dropped = total_dropped.saturating_add(st.dropped_frames);
            max_rtt_ms = max_rtt_ms.max(st.rtt_ms);
            max_queued_video_frames = max_queued_video_frames.max(st.queued_video_frames);
            if st.state == DestinationConnectionState::Live {
                live_count += 1;
            }
            dests.push(st);
        }

        StreamStats {
            active: true,
            elapsed_secs: self.started_at.elapsed().as_secs_f32(),
            total_kbps,
            total_dropped_frames: total_dropped,
            max_rtt_ms,
            max_queued_video_frames,
            live_count,
            total_count: self.workers.len(),
            destinations: dests,
        }
    }
}

impl Drop for MultistreamManager {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for w in &self.workers {
            w.signal_stop();
        }
        self.audio_tx_keep.take();
        for w in &self.workers {
            w.queue.close();
        }
        if let Some(join) = self.audio_join.take() {
            let _ = join.join();
        }
        for w in &mut self.workers {
            if let Some(join) = w.join.take() {
                let _ = join.join();
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn destination_worker_loop(
    dest: DestinationConfig,
    meta: PublishMetadata,
    audio_seq_header: Arc<Vec<u8>>,
    vod_audio_seq_header: Option<Arc<Vec<u8>>>,
    queue: Arc<PacketQueue>,
    shared: Arc<SharedDestState>,
    keyframe_req: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    wake_signal: Arc<(Mutex<u64>, Condvar)>,
) {
    let parsed = match StreamTargetUrl::parse_destination(&dest) {
        Ok(p) => p,
        Err(err) => {
            warn!(dest = %dest.name, "Invalid stream destination config: {err:#}");
            shared.set_error(Some(err.to_string()));
            shared.set_state(DestinationConnectionState::Error);
            return;
        }
    };

    let mut backoff_secs = 1u64;
    let mut attempt = 0u32;

    while !stop.load(Ordering::Relaxed) {
        if attempt == 0 {
            shared.set_state(DestinationConnectionState::Connecting);
        } else {
            shared.set_state(DestinationConnectionState::Reconnecting);
        }

        match &parsed {
            StreamTargetUrl::Rtmp(rtmp_url) => match RtmpClient::connect_and_publish(rtmp_url, &meta)
            {
                Ok(mut client) => {
                    info!(
                        dest = %dest.name,
                        canvas = ?dest.canvas,
                        tc_url = %rtmp_url.tc_url,
                        "RTMP destination live"
                    );
                    backoff_secs = 1;
                    attempt = 0;
                    shared.reconnect_attempts.store(0, Ordering::Relaxed);
                    shared.set_error(None);
                    shared.set_state(DestinationConnectionState::Live);

                    queue.clear_stale_media();
                    keyframe_req.store(true, Ordering::Release);

                    let session_res = run_live_session(
                        &mut client,
                        &audio_seq_header,
                        vod_audio_seq_header.as_deref().map(|v| v.as_slice()),
                        &queue,
                        &shared,
                        &stop,
                    );

                    if stop.load(Ordering::Relaxed) {
                        client.shutdown_graceful(&rtmp_url.stream_key);
                        break;
                    }

                    if let Err(err) = session_res {
                        warn!(dest = %dest.name, "RTMP session dropped: {err:#}");
                        shared.set_error(Some(err.to_string()));
                    }
                }
                Err(err) => {
                    warn!(dest = %dest.name, attempt, "RTMP connect failed: {err:#}");
                    shared.set_error(Some(err.to_string()));
                }
            },
            StreamTargetUrl::Srt(srt_url) => match SrtClient::connect(srt_url) {
                Ok(mut client) => {
                    info!(
                        dest = %dest.name,
                        canvas = ?dest.canvas,
                        host = %srt_url.host,
                        port = srt_url.port,
                        "SRT destination live"
                    );
                    backoff_secs = 1;
                    attempt = 0;
                    shared.reconnect_attempts.store(0, Ordering::Relaxed);
                    shared.set_error(None);
                    shared.set_state(DestinationConnectionState::Live);

                    queue.clear_stale_media();
                    keyframe_req.store(true, Ordering::Release);

                    let session_res =
                        run_srt_live_session(&mut client, meta.codec, &queue, &shared, &stop);

                    if stop.load(Ordering::Relaxed) {
                        client.shutdown();
                        break;
                    }

                    if let Err(err) = session_res {
                        warn!(dest = %dest.name, "SRT session dropped: {err:#}");
                        shared.set_error(Some(err.to_string()));
                    }
                }
                Err(err) => {
                    warn!(dest = %dest.name, attempt, "SRT connect failed: {err:#}");
                    shared.set_error(Some(err.to_string()));
                }
            },
        }

        if stop.load(Ordering::Relaxed) {
            break;
        }

        attempt = attempt.saturating_add(1);
        shared.reconnect_attempts.store(attempt, Ordering::Relaxed);
        let wait = Duration::from_secs(backoff_secs);
        shared.set_retry_at(Some(Instant::now() + wait));
        shared.set_state(DestinationConnectionState::Reconnecting);

        // Exponential backoff capped at 30 seconds; wakes immediately on stop or manual reconnect.
        let (lock, cv) = &*wake_signal;
        if let Ok(epoch) = lock.lock() {
            let start_epoch = *epoch;
            let (guard, _) = cv
                .wait_timeout_while(epoch, wait, |g| {
                    !stop.load(Ordering::Relaxed) && *g == start_epoch
                })
                .unwrap_or_else(|e| e.into_inner());
            if *guard != start_epoch && !stop.load(Ordering::Relaxed) {
                backoff_secs = 1;
                continue;
            }
        }
        backoff_secs = (backoff_secs * 2).min(30);
    }

    shared.set_state(DestinationConnectionState::Idle);
}

fn run_live_session(
    client: &mut RtmpClient,
    audio_seq_header: &[u8],
    vod_audio_seq_header: Option<&[u8]>,
    queue: &PacketQueue,
    shared: &SharedDestState,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let mut sent_video_seq = false;
    let mut sent_audio_seq = false;
    let mut base_ts_ms: Option<u32> = None;
    let mut last_poll = Instant::now();
    let mut last_ping = Instant::now();
    let mut bitrate_window: VecDeque<(Instant, usize)> = VecDeque::with_capacity(256);
    let mut window_bytes = 0usize;
    let mut last_bitrate_publish = Instant::now();

    shared.rtt_ms.store(client.rtt_ms(), Ordering::Relaxed);

    while !stop.load(Ordering::Relaxed) {
        if last_poll.elapsed() >= Duration::from_millis(100) {
            client.poll_control_messages()?;
            shared.rtt_ms.store(client.rtt_ms(), Ordering::Relaxed);
            shared
                .queued_video_frames
                .store(queue.queued_video_frames(), Ordering::Relaxed);
            last_poll = Instant::now();
        }
        if last_ping.elapsed() >= Duration::from_secs(5) {
            let _ = client.send_ping_request();
            last_ping = Instant::now();
        }

        let Some(pkt) = queue.pop_wait(Duration::from_millis(30)) else {
            continue;
        };

        let mut sent_bytes = 0usize;
        match pkt {
            QueuedPacket::Video {
                timestamp_ms,
                pts_ms: _,
                is_keyframe,
                seq_header,
                payload,
                raw_annex_b: _,
            } => {
                if !sent_video_seq {
                    if !is_keyframe {
                        continue;
                    }
                    let Some(seq) = seq_header else {
                        continue;
                    };
                    // Anchor session timeline to 0 on the very first keyframe sent on this socket.
                    base_ts_ms = Some(timestamp_ms);
                    sent_bytes += client.send_video(0, &seq)?;
                    sent_video_seq = true;
                    if !sent_audio_seq {
                        sent_bytes += client.send_audio(0, audio_seq_header)?;
                        if let Some(vod_seq) = vod_audio_seq_header {
                            sent_bytes += client.send_audio(0, vod_seq)?;
                        }
                        sent_audio_seq = true;
                    }
                }
                let rel_ts = timestamp_ms.saturating_sub(base_ts_ms.unwrap_or(0));
                sent_bytes += client.send_video(rel_ts, &payload)?;
            }
            QueuedPacket::Audio {
                timestamp_ms,
                payload,
                raw_aac: _,
            } => {
                // Hold audio until the first video keyframe anchors the session timeline.
                let Some(base) = base_ts_ms else {
                    continue;
                };
                if !sent_audio_seq {
                    sent_bytes += client.send_audio(0, audio_seq_header)?;
                    if let Some(vod_seq) = vod_audio_seq_header {
                        sent_bytes += client.send_audio(0, vod_seq)?;
                    }
                    sent_audio_seq = true;
                }
                let rel_ts = timestamp_ms.saturating_sub(base);
                sent_bytes += client.send_audio(rel_ts, &payload)?;
            }
        }

        if sent_bytes > 0 {
            let now = Instant::now();
            bitrate_window.push_back((now, sent_bytes));
            window_bytes += sent_bytes;
            let cutoff = now.checked_sub(Duration::from_secs(2)).unwrap_or(now);
            while let Some(&(t, b)) = bitrate_window.front() {
                if t < cutoff {
                    bitrate_window.pop_front();
                    window_bytes = window_bytes.saturating_sub(b);
                } else {
                    break;
                }
            }
            if last_bitrate_publish.elapsed() >= Duration::from_millis(250) {
                let span_secs = bitrate_window
                    .front()
                    .map(|(first_t, _)| now.duration_since(*first_t).as_secs_f64().max(0.25))
                    .unwrap_or(1.0);
                let kbps = ((window_bytes as f64 * 8.0) / 1000.0 / span_secs).round() as u32;
                shared.bitrate_kbps.store(kbps, Ordering::Relaxed);
                shared.rtt_ms.store(client.rtt_ms(), Ordering::Relaxed);
                shared
                    .queued_video_frames
                    .store(queue.queued_video_frames(), Ordering::Relaxed);
                last_bitrate_publish = now;
            }
        }
    }

    Ok(())
}

fn run_srt_live_session(
    client: &mut SrtClient,
    codec: VideoCodec,
    queue: &PacketQueue,
    shared: &SharedDestState,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let mut muxer = MpegTsMuxer::new(codec);
    let mut ts_buf = Vec::with_capacity(8192);
    let mut base_ts_ms: Option<u32> = None;
    let mut bitrate_window: VecDeque<(Instant, usize)> = VecDeque::with_capacity(128);
    let mut window_bytes = 0usize;
    let mut last_bitrate_publish = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        client.poll_control()?;

        let Some(pkt) = queue.pop_wait(Duration::from_millis(20)) else {
            continue;
        };

        let mut sent_bytes = 0usize;
        match pkt {
            QueuedPacket::Video {
                timestamp_ms,
                pts_ms,
                is_keyframe,
                raw_annex_b,
                ..
            } => {
                if base_ts_ms.is_none() {
                    if !is_keyframe {
                        continue;
                    }
                    base_ts_ms = Some(timestamp_ms);
                }
                let base = base_ts_ms.unwrap_or(0);
                let rel_dts = timestamp_ms.saturating_sub(base);
                let rel_pts = pts_ms.saturating_sub(base).max(rel_dts);
                ts_buf.clear();
                muxer.mux_video(rel_pts, rel_dts, is_keyframe, &raw_annex_b, &mut ts_buf);
                if !ts_buf.is_empty() {
                    client.send_mpegts_chunk(&ts_buf)?;
                    sent_bytes += ts_buf.len();
                }
            }
            QueuedPacket::Audio {
                timestamp_ms,
                raw_aac,
                ..
            } => {
                let Some(base) = base_ts_ms else {
                    continue;
                };
                if raw_aac.is_empty() {
                    continue;
                }
                let rel_ts = timestamp_ms.saturating_sub(base);
                ts_buf.clear();
                muxer.mux_audio(rel_ts, &raw_aac, &mut ts_buf);
                if !ts_buf.is_empty() {
                    client.send_mpegts_chunk(&ts_buf)?;
                    sent_bytes += ts_buf.len();
                }
            }
        }

        if sent_bytes > 0 {
            let now = Instant::now();
            bitrate_window.push_back((now, sent_bytes));
            window_bytes += sent_bytes;
            let cutoff = now.checked_sub(Duration::from_secs(2)).unwrap_or(now);
            while let Some(&(t, b)) = bitrate_window.front() {
                if t < cutoff {
                    bitrate_window.pop_front();
                    window_bytes = window_bytes.saturating_sub(b);
                } else {
                    break;
                }
            }
            if last_bitrate_publish.elapsed() >= Duration::from_millis(250) {
                let span_secs = bitrate_window
                    .front()
                    .map(|(first_t, _)| now.duration_since(*first_t).as_secs_f64().max(0.25))
                    .unwrap_or(1.0);
                let kbps = ((window_bytes as f64 * 8.0) / 1000.0 / span_secs).round() as u32;
                shared.bitrate_kbps.store(kbps, Ordering::Relaxed);
                shared.rtt_ms.store(client.rtt_ms(), Ordering::Relaxed);
                shared
                    .queued_video_frames
                    .store(queue.queued_video_frames(), Ordering::Relaxed);
                last_bitrate_publish = now;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ParsedRtmpUrl;
    use crate::mock_server::MockRtmpServer;
    use zlive_core::PlatformKind;

    fn sample_h264_idr() -> Vec<u8> {
        vec![
            0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x2A, // SPS
            0x00, 0x00, 0x00, 0x01, 0x68, 0xEE, 0x3C, 0x80, // PPS
            0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21, 0xAA, 0xBB, // IDR
        ]
    }

    fn sample_h264_pframe() -> Vec<u8> {
        vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9A, 0x22, 0x33, 0x44]
    }

    #[test]
    fn multistream_delivers_dual_16_9_and_9_16_and_auto_reconnects() {
        let server = MockRtmpServer::start().expect("start mock RTMP server");
        let url = server.rtmp_url("live");

        let dest_h = DestinationConfig {
            id: "h1".to_string(),
            name: "Twitch Mock".to_string(),
            platform: PlatformKind::Custom,
            canvas: CanvasKind::Horizontal,
            enabled: true,
            server_url: url.clone(),
            stream_key: "key_horizontal".to_string(),
            twitch_bandwidth_test: false,
            chat_channel: String::new(),
        };
        let dest_v = DestinationConfig {
            id: "v1".to_string(),
            name: "TikTok Mock".to_string(),
            platform: PlatformKind::Custom,
            canvas: CanvasKind::Vertical,
            enabled: true,
            server_url: url,
            stream_key: "key_vertical".to_string(),
            twitch_bandwidth_test: false,
            chat_channel: String::new(),
        };

        let cfg = StreamStartConfig {
            destinations: vec![dest_h, dest_v],
            horizontal: Some(CanvasStreamSpec {
                codec: VideoCodec::H264,
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_kbps: 6000,
                initial_seq_headers_annex_b: sample_h264_idr(),
            }),
            vertical: Some(CanvasStreamSpec {
                codec: VideoCodec::H264,
                width: 1080,
                height: 1920,
                fps: 60,
                bitrate_kbps: 4500,
                initial_seq_headers_annex_b: sample_h264_idr(),
            }),
            audio_bitrate_kbps: 160,
            audio_specific_config: vec![0x11, 0x90],
            vod_track_enabled: false,
        };

        let (mut mgr, audio_tx) = MultistreamManager::start(cfg).expect("start multistream");

        // Wait until both destinations reach Live
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if mgr.stats().live_count == 2 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(mgr.stats().live_count, 2, "both 16:9 and 9:16 must connect");
        assert!(
            mgr.stats().max_rtt_ms >= 1,
            "RTMP handshake must report live RTT in ms"
        );

        // Push 10 video frames on each canvas + 5 audio frames
        for i in 0..10i64 {
            let is_idr = i == 0 || mgr.take_keyframe_request(CanvasKind::Horizontal);
            mgr.push_video(
                CanvasKind::Horizontal,
                &EncodedVideoPacket {
                    codec: VideoCodec::H264,
                    pts_100ns: i * 166_667 + 333_334,
                    dts_100ns: i * 166_667,
                    duration_100ns: 166_667,
                    is_keyframe: is_idr,
                    annex_b: Arc::from(if is_idr {
                        sample_h264_idr()
                    } else {
                        sample_h264_pframe()
                    }),
                },
            );
            let is_idr_v = i == 0 || mgr.take_keyframe_request(CanvasKind::Vertical);
            mgr.push_video(
                CanvasKind::Vertical,
                &EncodedVideoPacket {
                    codec: VideoCodec::H264,
                    pts_100ns: i * 166_667 + 333_334,
                    dts_100ns: i * 166_667,
                    duration_100ns: 166_667,
                    is_keyframe: is_idr_v,
                    annex_b: Arc::from(if is_idr_v {
                        sample_h264_idr()
                    } else {
                        sample_h264_pframe()
                    }),
                },
            );
            let _ = audio_tx.try_send(EncodedAudioPacket {
                track_index: 0,
                pts_100ns: i * 213_333,
                duration_samples: 1024,
                data: vec![0x21, 0x10, 0x04, 0x55],
            });
            thread::sleep(Duration::from_millis(12));
        }

        thread::sleep(Duration::from_millis(100));
        let snap1 = server.snapshot();
        assert_eq!(snap1.published_keys.len(), 2);
        assert!(snap1.metadata_count >= 2);
        assert!(snap1.video_packets >= 16);
        assert!(snap1.audio_packets >= 6);

        // Simulate abrupt server disconnect on all active sockets -> verify automatic reconnect!
        server.drop_all_clients();
        let recon_deadline = Instant::now() + Duration::from_secs(4);
        let mut reconnected = false;
        let mut frame_i = 20i64;
        while Instant::now() < recon_deadline {
            let need_h = mgr.take_keyframe_request(CanvasKind::Horizontal);
            let need_v = mgr.take_keyframe_request(CanvasKind::Vertical);
            mgr.push_video(
                CanvasKind::Horizontal,
                &EncodedVideoPacket {
                    codec: VideoCodec::H264,
                    pts_100ns: frame_i * 166_667 + 333_334,
                    dts_100ns: frame_i * 166_667,
                    duration_100ns: 166_667,
                    is_keyframe: need_h || frame_i % 10 == 0,
                    annex_b: Arc::from(sample_h264_idr()),
                },
            );
            mgr.push_video(
                CanvasKind::Vertical,
                &EncodedVideoPacket {
                    codec: VideoCodec::H264,
                    pts_100ns: frame_i * 166_667 + 333_334,
                    dts_100ns: frame_i * 166_667,
                    duration_100ns: 166_667,
                    is_keyframe: need_v || frame_i % 10 == 0,
                    annex_b: Arc::from(sample_h264_idr()),
                },
            );
            frame_i += 1;
            if server.snapshot().total_connections >= 4 && mgr.stats().live_count == 2 {
                reconnected = true;
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        assert!(
            reconnected,
            "destinations must automatically reconnect after socket drop (conns={}, live={})",
            server.snapshot().total_connections,
            mgr.stats().live_count
        );

        let drop_start = Instant::now();
        drop(mgr);
        assert!(
            drop_start.elapsed() < Duration::from_secs(1),
            "multistream shutdown must be immediate (took {:?})",
            drop_start.elapsed()
        );
        assert!(
            server.snapshot().ping_responses >= 2,
            "clients must reply to server PingRequest without stalling"
        );
    }

    #[test]
    fn test_connection_verifies_handshake_and_measures_latency() {
        let server = MockRtmpServer::start().expect("start mock RTMP server");
        let dest = DestinationConfig {
            id: "probe1".to_string(),
            name: "Probe".to_string(),
            platform: PlatformKind::Custom,
            canvas: CanvasKind::Horizontal,
            enabled: true,
            server_url: server.rtmp_url("live"),
            stream_key: "probe_key".to_string(),
            twitch_bandwidth_test: false,
            chat_channel: String::new(),
        };
        let parsed = ParsedRtmpUrl::parse_destination(&dest).unwrap();
        let meta = PublishMetadata {
            width: 1920,
            height: 1080,
            fps: 60,
            video_bitrate_kbps: 6000,
            audio_bitrate_kbps: 160,
            codec: VideoCodec::H264,
            vod_track_enabled: false,
        };
        let elapsed = RtmpClient::test_connection(&parsed, &meta).expect("test_connection succeeds");
        assert!(elapsed < Duration::from_secs(3));
        assert_eq!(server.snapshot().published_keys.len(), 1);
    }

    #[test]
    fn hot_swap_adds_restarts_and_removes_without_interrupting_live_destinations() {
        let server = MockRtmpServer::start().expect("start mock RTMP server");
        let dest_h = DestinationConfig {
            id: "twitch_h".to_string(),
            name: "Twitch".to_string(),
            platform: PlatformKind::Twitch,
            canvas: CanvasKind::Horizontal,
            enabled: true,
            server_url: server.rtmp_url("app"),
            stream_key: "key_h_1".to_string(),
            twitch_bandwidth_test: false,
            chat_channel: String::new(),
        };
        let (mut mgr, _audio_tx) = MultistreamManager::start(StreamStartConfig {
            destinations: vec![dest_h],
            horizontal: Some(CanvasStreamSpec {
                codec: VideoCodec::H264,
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_kbps: 6000,
                initial_seq_headers_annex_b: sample_h264_idr(),
            }),
            vertical: None,
            audio_bitrate_kbps: 160,
            audio_specific_config: vec![0x11, 0x90],
            vod_track_enabled: false,
        })
        .expect("start single-canvas manager");

        // Wait for d1 (Horizontal) to go Live
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            mgr.push_video(
                CanvasKind::Horizontal,
                &EncodedVideoPacket {
                    codec: VideoCodec::H264,
                    pts_100ns: 0,
                    dts_100ns: 0,
                    duration_100ns: 166_667,
                    is_keyframe: true,
                    annex_b: Arc::from(sample_h264_idr()),
                },
            );
            if mgr.stats().live_count == 1 {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(mgr.stats().live_count, 1, "initial destination must be live");
        assert_eq!(server.snapshot().total_connections, 1);

        // Lazily register Vertical canvas spec and hot-add a Vertical destination
        mgr.register_canvas_spec(
            CanvasKind::Vertical,
            CanvasStreamSpec {
                codec: VideoCodec::H264,
                width: 1080,
                height: 1920,
                fps: 60,
                bitrate_kbps: 4500,
                initial_seq_headers_annex_b: sample_h264_idr(),
            },
        );
        let dest_v = DestinationConfig {
            id: "restream_v".to_string(),
            name: "Restream".to_string(),
            platform: PlatformKind::Custom,
            canvas: CanvasKind::Vertical,
            enabled: true,
            server_url: server.rtmp_url("live"),
            stream_key: "key_v_1".to_string(),
            twitch_bandwidth_test: false,
            chat_channel: String::new(),
        };
        mgr.add_or_restart_destination(dest_v.clone())
            .expect("hot-add vertical destination");

        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            mgr.push_video(
                CanvasKind::Vertical,
                &EncodedVideoPacket {
                    codec: VideoCodec::H264,
                    pts_100ns: 166_667,
                    dts_100ns: 166_667,
                    duration_100ns: 166_667,
                    is_keyframe: true,
                    annex_b: Arc::from(sample_h264_idr()),
                },
            );
            if mgr.stats().live_count == 2 {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let st = mgr.stats();
        assert_eq!(st.live_count, 2, "both destinations must be live after hot-add");
        assert_eq!(
            st.destination("twitch_h").unwrap().reconnect_attempts,
            0,
            "existing horizontal destination must not reconnect"
        );
        assert_eq!(server.snapshot().total_connections, 2);

        // Hot-restart dest_v with a new stream key (simulating editing key while live)
        let mut dest_v2 = dest_v;
        dest_v2.stream_key = "key_v_2".to_string();
        mgr.add_or_restart_destination(dest_v2)
            .expect("hot-restart vertical destination");

        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if server
                .snapshot()
                .published_keys
                .iter()
                .any(|k| k == "key_v_2")
            {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            server
                .snapshot()
                .published_keys
                .iter()
                .any(|k| k == "key_v_2"),
            "updated key must publish on hot-restart"
        );
        assert_eq!(
            mgr.stats().destination("twitch_h").unwrap().state,
            DestinationConnectionState::Live,
            "twitch_h must remain live during dest_v restart"
        );

        // Hot-remove dest_v and verify twitch_h stays live
        mgr.remove_destination("restream_v");
        let st_after = mgr.stats();
        assert_eq!(st_after.total_count, 1);
        assert_eq!(st_after.live_count, 1);
        assert_eq!(
            st_after.destination("twitch_h").unwrap().state,
            DestinationConnectionState::Live
        );
        drop(mgr);
    }

    #[test]
    fn multistream_delivers_srt_mpegts_packets() {
        let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        server
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();

        let received_ts = Arc::new(AtomicU32::new(0));
        let received_ts_bg = Arc::clone(&received_ts);

        let srv_join = thread::spawn(move || {
            let mut buf = [0u8; 1500];
            let mut handshakes = 0u32;
            while handshakes < 2 {
                let Ok((n, peer)) = server.recv_from(&mut buf) else {
                    break;
                };
                if n >= 64 && (buf[0] & 0x80) != 0 {
                    let htype = u32::from_be_bytes([buf[36], buf[37], buf[38], buf[39]]);
                    let mut resp = vec![0u8; 64];
                    resp[0] = 0x80; // Control Handshake
                    resp[12..16].copy_from_slice(&0x5A4C_0001u32.to_be_bytes());
                    resp[16..20].copy_from_slice(&5u32.to_be_bytes());
                    resp[36..40].copy_from_slice(&htype.to_be_bytes());
                    resp[40..44].copy_from_slice(&0xABCD_0001u32.to_be_bytes());
                    resp[44..48].copy_from_slice(&0x1234_5678u32.to_be_bytes());
                    server.send_to(&resp, peer).unwrap();
                    handshakes += 1;
                }
            }
            for _ in 0..20 {
                let Ok((n, _)) = server.recv_from(&mut buf) else {
                    break;
                };
                if n > 16 && (buf[0] & 0x80) == 0 && buf[16] == 0x47 {
                    received_ts_bg.fetch_add(1, Ordering::Relaxed);
                    if received_ts_bg.load(Ordering::Relaxed) >= 2 {
                        break;
                    }
                }
            }
        });

        let dest = DestinationConfig {
            id: "srt1".to_string(),
            name: "SRT Local".to_string(),
            platform: PlatformKind::Custom,
            canvas: CanvasKind::Horizontal,
            enabled: true,
            server_url: format!("srt://127.0.0.1:{port}?latency=80"),
            stream_key: "live_srt".to_string(),
            twitch_bandwidth_test: false,
            chat_channel: String::new(),
        };

        let (mut mgr, audio_tx) = MultistreamManager::start(StreamStartConfig {
            destinations: vec![dest],
            horizontal: Some(CanvasStreamSpec {
                codec: VideoCodec::H264,
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_kbps: 6000,
                initial_seq_headers_annex_b: sample_h264_idr(),
            }),
            vertical: None,
            audio_bitrate_kbps: 160,
            audio_specific_config: vec![0x11, 0x90],
            vod_track_enabled: false,
        })
        .expect("start SRT MultistreamManager");

        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if mgr.stats().live_count == 1 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(mgr.stats().live_count, 1);

        let idr = EncodedVideoPacket {
            codec: VideoCodec::H264,
            pts_100ns: 0,
            dts_100ns: 0,
            duration_100ns: 166_667,
            is_keyframe: true,
            annex_b: Arc::from(sample_h264_idr()),
        };
        mgr.push_video(CanvasKind::Horizontal, &idr);
        let pframe = EncodedVideoPacket {
            codec: VideoCodec::H264,
            pts_100ns: 166_667,
            dts_100ns: 166_667,
            duration_100ns: 166_667,
            is_keyframe: false,
            annex_b: Arc::from(sample_h264_pframe()),
        };
        mgr.push_video(CanvasKind::Horizontal, &pframe);
        let _ = audio_tx.send(EncodedAudioPacket {
            track_index: 0,
            pts_100ns: 0,
            duration_samples: 1024,
            data: vec![0x21, 0x10, 0x04],
        });

        let wait_ts = Instant::now();
        while wait_ts.elapsed() < Duration::from_secs(3) {
            if received_ts.load(Ordering::Relaxed) >= 2 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            received_ts.load(Ordering::Relaxed) >= 2,
            "expected at least 2 MPEG-TS SRT datagrams"
        );
        drop(mgr);
        let _ = srv_join.join();
    }
}
