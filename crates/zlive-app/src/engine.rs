use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::anyhow;
use tracing::{error, info, warn};
use zlive_audio::{
    AudioEngine, AudioRecordingTap, AudioStreamTap, MAX_RECORD_TRACKS,
    default_audio_specific_config,
};
use zlive_capture::{
    CaptureManager, DisplayInfo, WebcamInfo, WindowInfo, enumerate_displays, enumerate_webcams,
    enumerate_windows,
};
use zlive_core::{
    CanvasKind, DestinationConfig, EngineTelemetry, Layer,
    RecordMode, SourceKind, StudioConfig, VideoCodec, ViewportMode,
};
use zlive_encode::{
    HardwareVideoEncoder, RateControlMode, RecordingStats, RecordingWriter, ReplayBufferStats,
    ReplayBufferWriter, VideoEncoderConfig, next_clip_path, next_recording_path,
};
use zlive_gpu::{
    Compositor, DrawLayer, GpuContext, HighResFramePacer, Nv12Converter, Nv12Surface,
    query_process_ram_mb, set_current_thread_high_priority,
};
use zlive_stream::{
    CanvasStreamSpec, MultistreamManager, ParsedRtmpUrl, StreamStartConfig, StreamStats,
};

#[derive(Clone, Default)]
pub struct EngineSnapshot {
    pub telemetry: EngineTelemetry,
    pub recording_stats: RecordingStats,
    pub replay_stats: ReplayBufferStats,
    pub stream_stats: StreamStats,
    pub displays: Vec<DisplayInfo>,
    pub windows: Vec<WindowInfo>,
    pub webcams: Vec<WebcamInfo>,
    pub spouts: Vec<String>,
    pub layer_sizes: HashMap<String, [f32; 2]>,
    pub offline_layer_ids: HashSet<String>,
    pub status_banner: Option<String>,
    pub status_banner_seq: u64,
}

pub enum EngineCommand {
    UpdateScene {
        layers: Vec<Layer>,
        fps: u32,
        game_mode: bool,
        viewport_mode: ViewportMode,
    },
    TriggerFade {
        duration_ms: u32,
    },
    RefreshCaptures,
    ToggleRecording {
        config: Box<StudioConfig>,
    },
    StopRecording,
    ToggleReplayBuffer {
        config: Box<StudioConfig>,
    },
    StopReplayBuffer,
    SaveReplayClip {
        output_dir: String,
    },
    ToggleStreaming {
        config: Box<StudioConfig>,
    },
    StopStreaming,
    SyncStreamDestinations {
        destinations: Vec<DestinationConfig>,
    },
    ReconnectDestination {
        id: String,
    },
    SetWindowState {
        focused: bool,
        minimized: bool,
    },
}

/// Dedicated real-time 60.00 Hz video engine running WGC Capture, Dual HLSL Compositor,
/// GPU BGRA->NV12 conversion (16:9 + 9:16), NVENC DX11 encoding, fMP4 recording, and
/// RTMP/RTMPS multistream fan-out on its own thread paced by `HighResFramePacer`.
pub struct VideoEngineHandle {
    cmd_tx: mpsc::Sender<EngineCommand>,
    snapshot: Arc<RwLock<Arc<EngineSnapshot>>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl VideoEngineHandle {
    pub fn spawn(
        gpu: Arc<GpuContext>,
        compositor: Compositor,
        nv12_conv: Nv12Converter,
        nv12_h: [Nv12Surface; 4],
        nv12_v: [Nv12Surface; 4],
        audio_engine: Arc<AudioEngine>,
        initial_config: &StudioConfig,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let gpu_name = gpu.adapter_info().name.clone();
        let gpu_vram_mb = gpu.adapter_info().dedicated_vram_mb;
        let snapshot = Arc::new(RwLock::new(Arc::new(EngineSnapshot {
            telemetry: EngineTelemetry {
                gpu_name,
                gpu_vram_mb,
                compositor_fps: initial_config.stream_profile.fps as f32,
                process_ram_mb: query_process_ram_mb(),
                ..Default::default()
            },
            recording_stats: RecordingStats::default(),
            replay_stats: ReplayBufferStats::default(),
            stream_stats: StreamStats::default(),
            displays: enumerate_displays(),
            windows: enumerate_windows(),
            webcams: enumerate_webcams(),
            spouts: zlive_capture::enumerate_spout_senders(),
            layer_sizes: HashMap::new(),
            offline_layer_ids: HashSet::new(),
            status_banner: None,
            status_banner_seq: 0,
        })));

        let initial_layers = initial_config
            .active_scene()
            .map(|s| s.layers.clone())
            .unwrap_or_default();
        let initial_fps = initial_config.stream_profile.fps.clamp(30, 120);
        let initial_game_mode = initial_config.game_mode;
        let initial_viewport_mode = initial_config.viewport_mode;

        let stop_bg = Arc::clone(&stop);
        let snap_bg = Arc::clone(&snapshot);

        let join = thread::Builder::new()
            .name("zlive-engine".to_string())
            .spawn(move || {
                engine_thread_loop(
                    gpu,
                    compositor,
                    nv12_conv,
                    nv12_h,
                    nv12_v,
                    audio_engine,
                    initial_layers,
                    initial_fps,
                    initial_game_mode,
                    initial_viewport_mode,
                    cmd_rx,
                    snap_bg,
                    stop_bg,
                );
            })
            .ok();

        Self {
            cmd_tx,
            snapshot,
            stop,
            join,
        }
    }

    pub fn send(&self, cmd: EngineCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn snapshot(&self) -> Arc<EngineSnapshot> {
        self.snapshot
            .read()
            .map(|g| Arc::clone(&*g))
            .unwrap_or_default()
    }
}

impl Drop for VideoEngineHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.cmd_tx.send(EngineCommand::StopStreaming);
        let _ = self.cmd_tx.send(EngineCommand::StopRecording);
        let _ = self.cmd_tx.send(EngineCommand::StopReplayBuffer);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

enum ReplayVideoSource {
    Dedicated(HardwareVideoEncoder),
    /// Reuses encoded packets from `ActiveRecording` (zero extra NVENC session).
    SharedFromRecording,
}

struct WallClockPts {
    started_at: Instant,
    last_pts_100ns: i64,
    nominal_dur_100ns: i64,
}

impl WallClockPts {
    fn new(fps: u32) -> Self {
        Self {
            started_at: Instant::now(),
            last_pts_100ns: -1,
            nominal_dur_100ns: (10_000_000i64 / fps.max(1) as i64).max(1),
        }
    }

    /// Wall-clock-anchored video timestamps so compositor FPS drops never drift behind real-time 48 kHz audio.
    fn next(&mut self) -> (i64, i64) {
        let raw_pts = (self.started_at.elapsed().as_nanos() / 100) as i64;
        let pts = if self.last_pts_100ns < 0 {
            0
        } else {
            // Keep DTS/PTS strictly monotonic by >= 1 ms so FLV/RTMP millisecond timestamps never collide.
            raw_pts.max(self.last_pts_100ns + 10_000)
        };
        let dur = if self.last_pts_100ns < 0 {
            self.nominal_dur_100ns
        } else {
            (pts - self.last_pts_100ns).max(1)
        };
        self.last_pts_100ns = pts;
        (pts, dur)
    }
}

struct ActiveReplayBuffer {
    canvas: CanvasKind,
    video_source: ReplayVideoSource,
    writer: ReplayBufferWriter,
    pts_clock: WallClockPts,
    frame_index: u64,
    gop_frames: u64,
    force_idr_next: bool,
    fallback_enc_cfg: VideoEncoderConfig,
}

enum RecordingVideoSource {
    Dedicated(HardwareVideoEncoder),
    /// Reuses the matching canvas stream encoder's packets directly (zero extra NVENC session).
    SharedFromStream,
}

struct RecordingTrack {
    canvas: CanvasKind,
    video_source: RecordingVideoSource,
    writer: RecordingWriter,
    pts_clock: WallClockPts,
    frame_index: u64,
    gop_frames: u64,
    force_idr_next: bool,
    fallback_enc_cfg: VideoEncoderConfig,
}

struct ActiveRecording {
    tracks: Vec<RecordingTrack>,
}

impl ActiveRecording {
    fn saved_names(&self) -> String {
        self.tracks
            .iter()
            .filter_map(|t| t.writer.path().file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" + ")
    }

    fn stats(&self) -> RecordingStats {
        let mut combined = RecordingStats::default();
        for t in &self.tracks {
            let s = t.writer.stats();
            combined.active |= s.active;
            combined.elapsed_secs = combined.elapsed_secs.max(s.elapsed_secs);
            combined.bytes_written = combined.bytes_written.saturating_add(s.bytes_written);
            if combined.last_error.is_none() {
                combined.last_error = s.last_error;
            }
        }
        combined
    }
}

struct StreamEncoderSlot {
    encoder: HardwareVideoEncoder,
    codec: VideoCodec,
    force_idr_next: bool,
}

struct ActiveStreaming {
    manager: MultistreamManager,
    enc_h: Option<StreamEncoderSlot>,
    enc_v: Option<StreamEncoderSlot>,
    active_dests: HashMap<String, DestinationConfig>,
    fps: u32,
    keyframe_secs: u32,
    requested_codec: VideoCodec,
    h_bitrate: u32,
    v_bitrate: u32,
    pts_clock: WallClockPts,
    frame_index: u64,
    gop_frames: u64,
}

#[allow(clippy::too_many_arguments)]
fn engine_thread_loop(
    gpu: Arc<GpuContext>,
    mut compositor: Compositor,
    nv12_conv: Nv12Converter,
    nv12_h: [Nv12Surface; 4],
    nv12_v: [Nv12Surface; 4],
    audio_engine: Arc<AudioEngine>,
    mut layers: Vec<Layer>,
    mut target_fps: u32,
    mut game_mode: bool,
    mut viewport_mode: ViewportMode,
    cmd_rx: mpsc::Receiver<EngineCommand>,
    snapshot: Arc<RwLock<Arc<EngineSnapshot>>>,
    stop: Arc<AtomicBool>,
) {
    set_current_thread_high_priority();
    let mut captures = CaptureManager::new();
    let pacer = HighResFramePacer::new().ok();
    let mut recording: Option<ActiveRecording> = None;
    let mut replay: Option<ActiveReplayBuffer> = None;
    let mut streaming: Option<ActiveStreaming> = None;

    let mut nv12_h_index = 0usize;
    let mut nv12_v_index = 0usize;

    let gpu_name = gpu.adapter_info().name.clone();
    let gpu_vram_mb = gpu.adapter_info().dedicated_vram_mb;
    let mut last_tick_stats = Instant::now();
    let mut frames_in_window = 0u32;
    let mut gpu_ms_accum = 0.0f32;
    let mut last_fps_now = target_fps as f32;
    let mut last_avg_gpu_ms = 0.0f32;
    let mut prev_rec_bytes = 0u64;
    let mut last_record_kbps = 0u32;
    let mut dropped_recording_total = 0u64;
    let mut status_banner: Option<String> = None;
    let mut published_banner: Option<String> = None;
    let mut published_banner_seq = 0u64;
    let mut sizes_dirty = true;
    let mut window_focused = true;
    let mut window_minimized = false;
    let mut last_perf_log = Instant::now();
    let mut last_perf_mode = "";

    let frame_period =
        |fps: u32, active_pipeline: bool, gm: bool, minimized: bool| -> Duration {
            if active_pipeline {
                Duration::from_nanos(1_000_000_000 / fps.clamp(30, 120) as u64)
            } else if minimized {
                Duration::from_millis(250) // ~4 Hz idle when minimized without active outputs
            } else if gm {
                Duration::from_millis(100) // ~10 Hz low-GPU idle in Game Mode
            } else {
                Duration::from_nanos(1_000_000_000 / fps.clamp(30, 120) as u64)
            }
        };

    let mut next_tick = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        // 1. Drain UI commands
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                EngineCommand::UpdateScene {
                    layers: next_layers,
                    fps,
                    game_mode: gm,
                    viewport_mode: vm,
                } => {
                    layers = next_layers;
                    target_fps = fps.clamp(30, 120);
                    game_mode = gm;
                    viewport_mode = vm;
                    sizes_dirty = true;
                }
                EngineCommand::TriggerFade { duration_ms } => {
                    compositor.trigger_fade_transition(&gpu, duration_ms);
                }
                EngineCommand::RefreshCaptures => {
                    captures.request_refresh_sources();
                }
                EngineCommand::StopRecording => {
                    if let Some(rec) = recording.take() {
                        let fname = stop_recording_clean(&gpu, &audio_engine, rec, replay.as_mut());
                        prev_rec_bytes = 0;
                        last_record_kbps = 0;
                        status_banner = Some(format!("Guardado: {fname}"));
                    }
                }
                EngineCommand::ToggleRecording { config } => {
                    if let Some(rec) = recording.take() {
                        let fname = stop_recording_clean(&gpu, &audio_engine, rec, replay.as_mut());
                        prev_rec_bytes = 0;
                        last_record_kbps = 0;
                        status_banner = Some(format!("Guardado: {fname}"));
                    } else {
                        match start_recording(&gpu, &audio_engine, &config, streaming.as_mut()) {
                            Ok((rec, msg)) => {
                                status_banner = Some(msg);
                                prev_rec_bytes = 0;
                                recording = Some(rec);
                            }
                            Err(err) => {
                                error!("Could not start recording: {err:#}");
                                status_banner = Some(format!("Error al grabar: {err}"));
                            }
                        }
                    }
                }
                EngineCommand::StopReplayBuffer => {
                    if let Some(rb) = replay.take() {
                        audio_engine.detach_replay_tap();
                        drop(rb);
                        status_banner = Some("Replay Buffer detenido.".to_string());
                    }
                }
                EngineCommand::ToggleReplayBuffer { config } => {
                    if let Some(rb) = replay.take() {
                        audio_engine.detach_replay_tap();
                        drop(rb);
                        status_banner = Some("Replay Buffer detenido.".to_string());
                    } else {
                        match start_replay_buffer(&gpu, &audio_engine, &config, recording.as_mut())
                        {
                            Ok((rb, msg)) => {
                                status_banner = Some(msg);
                                replay = Some(rb);
                            }
                            Err(err) => {
                                error!("Could not start Replay Buffer: {err:#}");
                                status_banner = Some(format!("Error Búfer: {err}"));
                            }
                        }
                    }
                }
                EngineCommand::SaveReplayClip { output_dir } => {
                    if let Some(rb) = replay.as_ref() {
                        let clip_path =
                            next_clip_path(&output_dir, rb.canvas == CanvasKind::Vertical);
                        match rb.writer.save_clip(clip_path) {
                            Ok(()) => {
                                status_banner = Some("Guardando clip...".to_string());
                            }
                            Err(err) => {
                                status_banner = Some(format!("Error al guardar clip: {err}"));
                            }
                        }
                    }
                }
                EngineCommand::StopStreaming => {
                    if let Some(st) = streaming.take() {
                        stop_streaming_clean(&gpu, &audio_engine, st, recording.as_mut());
                        status_banner = Some("Directo finalizado.".to_string());
                    }
                }
                EngineCommand::ToggleStreaming { config } => {
                    if let Some(st) = streaming.take() {
                        stop_streaming_clean(&gpu, &audio_engine, st, recording.as_mut());
                        status_banner = Some("Directo finalizado.".to_string());
                    } else {
                        match start_streaming(&gpu, &audio_engine, &config) {
                            Ok((st, msg)) => {
                                status_banner = Some(msg);
                                streaming = Some(st);
                                if config.record_profile.replay_auto_on_stream && replay.is_none() {
                                    match start_replay_buffer(
                                        &gpu,
                                        &audio_engine,
                                        &config,
                                        recording.as_mut(),
                                    ) {
                                        Ok((rb, _)) => replay = Some(rb),
                                        Err(err) => {
                                            warn!("Auto-start Replay Buffer failed: {err:#}");
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                error!("Could not start streaming: {err:#}");
                                status_banner = Some(format!("Error directo: {err}"));
                            }
                        }
                    }
                }
                EngineCommand::SyncStreamDestinations { destinations } => {
                    if let Some(st) = streaming.as_mut()
                        && let Some(msg) = sync_live_destinations(&gpu, st, &destinations)
                    {
                        status_banner = Some(msg);
                    }
                }
                EngineCommand::ReconnectDestination { id } => {
                    if let Some(st) = streaming.as_mut() {
                        st.manager.reconnect_now(&id);
                        if let Some(dest) = st.active_dests.get(&id) {
                            status_banner = Some(format!("Reconectando {}...", dest.name));
                        }
                    }
                }
                EngineCommand::SetWindowState { focused, minimized } => {
                    if window_minimized && !minimized {
                        next_tick = Instant::now();
                    }
                    window_focused = focused;
                    window_minimized = minimized;
                }
            }
        }

        // 2. Capture (WGC) + Dual Composite (skip unused 9:16 when 16:9-only/Game Mode, and skip
        //    compositing altogether when minimized without active recording/replay/stream).
        let work_start = Instant::now();
        let active_pipeline = recording.is_some() || replay.is_some() || streaming.is_some();
        let need_v_nv12 = recording
            .as_ref()
            .is_some_and(|r| r.tracks.iter().any(|t| t.canvas == CanvasKind::Vertical))
            || replay
                .as_ref()
                .is_some_and(|r| r.canvas == CanvasKind::Vertical)
            || streaming.as_ref().is_some_and(|s| s.enc_v.is_some());
        let render_vertical =
            need_v_nv12 || (!game_mode && viewport_mode != ViewportMode::HorizontalOnly);
        if active_pipeline || !window_minimized {
            captures.sync_and_poll(&gpu, &layers);
            composite_scene(&gpu, &mut compositor, &captures, &layers, render_vertical);
        }

        let need_h_nv12 = recording
            .as_ref()
            .is_some_and(|r| r.tracks.iter().any(|t| t.canvas == CanvasKind::Horizontal))
            || replay
                .as_ref()
                .is_some_and(|r| r.canvas == CanvasKind::Horizontal)
            || streaming.as_ref().is_some_and(|s| s.enc_h.is_some());

        let h_surface = if need_h_nv12 {
            let surf = &nv12_h[nv12_h_index];
            nv12_h_index = (nv12_h_index + 1) % nv12_h.len();
            nv12_conv.convert(&gpu, compositor.horizontal_srv(), surf);
            Some(surf)
        } else {
            None
        };

        let v_surface = if need_v_nv12 {
            let surf = &nv12_v[nv12_v_index];
            nv12_v_index = (nv12_v_index + 1) % nv12_v.len();
            nv12_conv.convert(&gpu, compositor.vertical_srv(), surf);
            Some(surf)
        } else {
            None
        };

        // 2a. Stream Encoding (wall-clock-anchored timestamps + frame-counted aligned GOPs + 2 B-frames)
        let mut shared_h_stream_pkts: Vec<zlive_encode::EncodedVideoPacket> = Vec::new();
        let mut shared_v_stream_pkts: Vec<zlive_encode::EncodedVideoPacket> = Vec::new();
        if let Some(st) = streaming.as_mut() {
            let (pts_100ns, duration_100ns) = st.pts_clock.next();
            let gop_idr = st.frame_index % st.gop_frames == 0;
            let mut submitted_any = false;

            if let (Some(slot_h), Some(surf_h)) = (st.enc_h.as_mut(), h_surface) {
                let reconnected = st.manager.take_keyframe_request(CanvasKind::Horizontal);
                let force_idr = slot_h.force_idr_next || reconnected || gop_idr;
                slot_h.force_idr_next = false;
                match slot_h.encoder.encode_nv12_surface(
                    &gpu,
                    surf_h,
                    pts_100ns,
                    duration_100ns,
                    force_idr,
                ) {
                    Ok(pkts) => {
                        submitted_any = true;
                        for pkt in pkts {
                            st.manager.push_video(CanvasKind::Horizontal, &pkt);
                            shared_h_stream_pkts.push(pkt);
                        }
                    }
                    Err(err) => {
                        warn!("Horizontal stream NVENC error: {err:#}");
                        status_banner = Some(format!("Error encoder 16:9: {err}"));
                        slot_h.force_idr_next = true;
                    }
                }
            }

            if let (Some(slot_v), Some(surf_v)) = (st.enc_v.as_mut(), v_surface) {
                let reconnected = st.manager.take_keyframe_request(CanvasKind::Vertical);
                let force_idr = slot_v.force_idr_next || reconnected || gop_idr;
                slot_v.force_idr_next = false;
                match slot_v.encoder.encode_nv12_surface(
                    &gpu,
                    surf_v,
                    pts_100ns,
                    duration_100ns,
                    force_idr,
                ) {
                    Ok(pkts) => {
                        submitted_any = true;
                        for pkt in pkts {
                            st.manager.push_video(CanvasKind::Vertical, &pkt);
                            shared_v_stream_pkts.push(pkt);
                        }
                    }
                    Err(err) => {
                        warn!("Vertical stream NVENC error: {err:#}");
                        status_banner = Some(format!("Error encoder 9:16: {err}"));
                        slot_v.force_idr_next = true;
                    }
                }
            }

            if submitted_any {
                st.frame_index += 1;
            }
        }

        // 2b. Recording Encoding (True CFR 60.000 fps Dedicated CQP or Shared Eco bitstream)
        let mut shared_rec_pkts: Vec<zlive_encode::EncodedVideoPacket> = Vec::new();
        let replay_canvas = replay
            .as_ref()
            .filter(|r| matches!(r.video_source, ReplayVideoSource::SharedFromRecording))
            .map(|r| r.canvas);
        if let Some(rec) = recording.as_mut() {
            let mut opt_h_pkts = Some(shared_h_stream_pkts);
            let mut opt_v_pkts = Some(shared_v_stream_pkts);
            for track in &mut rec.tracks {
                let share_with_replay = replay_canvas == Some(track.canvas);
                match &mut track.video_source {
                    RecordingVideoSource::SharedFromStream => {
                        let stream_pkts = match track.canvas {
                            CanvasKind::Horizontal => opt_h_pkts.take().unwrap_or_default(),
                            CanvasKind::Vertical => opt_v_pkts.take().unwrap_or_default(),
                        };
                        for mut pkt in stream_pkts {
                            let (rec_dts, rec_dur) = track.pts_clock.next();
                            let cts = (pkt.pts_100ns - pkt.dts_100ns).max(0);
                            pkt.dts_100ns = rec_dts;
                            pkt.pts_100ns = rec_dts.saturating_add(cts);
                            pkt.duration_100ns = rec_dur;
                            track.frame_index += 1;
                            if share_with_replay {
                                shared_rec_pkts.push(pkt.clone());
                            }
                            if !track.writer.try_send_video(pkt) {
                                dropped_recording_total += 1;
                                if let Some(st) = streaming.as_mut() {
                                    let slot = match track.canvas {
                                        CanvasKind::Horizontal => st.enc_h.as_mut(),
                                        CanvasKind::Vertical => st.enc_v.as_mut(),
                                    };
                                    if let Some(s) = slot {
                                        s.force_idr_next = true;
                                    }
                                }
                            }
                        }
                    }
                    RecordingVideoSource::Dedicated(encoder) => {
                        let target_surf = match track.canvas {
                            CanvasKind::Horizontal => h_surface,
                            CanvasKind::Vertical => v_surface,
                        };
                        if let Some(surf) = target_surf {
                            let (pts_100ns, duration_100ns) = track.pts_clock.next();
                            let force_idr = track.force_idr_next
                                || (track.frame_index % track.gop_frames == 0);
                            track.force_idr_next = false;

                            match encoder.encode_nv12_surface(
                                &gpu,
                                surf,
                                pts_100ns,
                                duration_100ns,
                                force_idr,
                            ) {
                                Ok(pkts) => {
                                    track.frame_index += 1;
                                    for pkt in pkts {
                                        if share_with_replay {
                                            shared_rec_pkts.push(pkt.clone());
                                        }
                                        if !track.writer.try_send_video(pkt) {
                                            dropped_recording_total += 1;
                                            track.force_idr_next = true;
                                        }
                                    }
                                }
                                Err(err) => {
                                    warn!("NVENC recording encode error: {err:#}");
                                    status_banner = Some(format!("Error encoder: {err}"));
                                    track.force_idr_next = true;
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2c. RAM Replay Buffer (either shares Recording packets with 0 extra NVENC or runs Dedicated CQP)
        if let Some(rb) = replay.as_mut() {
            match &mut rb.video_source {
                ReplayVideoSource::SharedFromRecording => {
                    for pkt in shared_rec_pkts {
                        let _ = rb.writer.try_send_video(pkt);
                    }
                }
                ReplayVideoSource::Dedicated(encoder) => {
                    let target_surf = match rb.canvas {
                        CanvasKind::Horizontal => h_surface,
                        CanvasKind::Vertical => v_surface,
                    };
                    if let Some(surf) = target_surf {
                        let (pts_100ns, duration_100ns) = rb.pts_clock.next();
                        let force_idr =
                            rb.force_idr_next || (rb.frame_index % rb.gop_frames == 0);
                        rb.force_idr_next = false;

                        match encoder.encode_nv12_surface(
                            &gpu,
                            surf,
                            pts_100ns,
                            duration_100ns,
                            force_idr,
                        ) {
                            Ok(pkts) => {
                                rb.frame_index += 1;
                                for pkt in pkts {
                                    let _ = rb.writer.try_send_video(pkt);
                                }
                            }
                            Err(err) => {
                                warn!("NVENC replay buffer encode error: {err:#}");
                                rb.force_idr_next = true;
                            }
                        }
                    }
                }
            }
        }

        gpu_ms_accum += work_start.elapsed().as_secs_f32() * 1000.0;
        frames_in_window += 1;

        // 3. Publish live snapshot every ~250 ms (or right after command/scene/source updates)
        let sources_refreshed = captures.poll_async_refreshes();
        let stat_elapsed = last_tick_stats.elapsed();
        let window_ready = stat_elapsed >= Duration::from_millis(250);
        if window_ready || status_banner.is_some() || sizes_dirty || sources_refreshed {
            sizes_dirty = false;
            let rec_stats = recording
                .as_ref()
                .map(ActiveRecording::stats)
                .unwrap_or_default();
            let replay_stats = replay
                .as_ref()
                .map(|r| r.writer.stats())
                .unwrap_or_default();
            let stream_stats = streaming
                .as_ref()
                .map(|s| s.manager.stats())
                .unwrap_or_default();

            let (fps_now, avg_gpu_ms) = if window_ready {
                let secs = stat_elapsed.as_secs_f32().max(0.001);
                let count = frames_in_window.max(1);
                let f = frames_in_window as f32 / secs;
                let avg = gpu_ms_accum / count as f32;
                if rec_stats.active {
                    let delta = rec_stats.bytes_written.saturating_sub(prev_rec_bytes);
                    prev_rec_bytes = rec_stats.bytes_written;
                    last_record_kbps = ((delta as f64 * 8.0) / 1000.0 / secs as f64).round() as u32;
                } else {
                    prev_rec_bytes = 0;
                    last_record_kbps = 0;
                }
                frames_in_window = 0;
                gpu_ms_accum = 0.0;
                last_tick_stats = Instant::now();
                last_fps_now = f;
                last_avg_gpu_ms = avg;
                (f, avg)
            } else {
                (last_fps_now, last_avg_gpu_ms)
            };

            let active_sessions = recording.as_ref().map_or(0, |r| {
                r.tracks
                    .iter()
                    .filter(|t| matches!(t.video_source, RecordingVideoSource::Dedicated(_)))
                    .count() as u32
            }) + u32::from(matches!(
                replay.as_ref().map(|r| &r.video_source),
                Some(ReplayVideoSource::Dedicated(_))
            )) + streaming.as_ref().map_or(0, |s| {
                u32::from(s.enc_h.is_some()) + u32::from(s.enc_v.is_some())
            });

            let mut layer_sizes = HashMap::with_capacity(layers.len());
            let mut offline_layer_ids = HashSet::new();
            for layer in &layers {
                if let Some(sz) = captures.resolve_layer_size(&layer.kind) {
                    layer_sizes.insert(layer.id.clone(), sz);
                }
                let is_visible = layer.horizontal.visible || layer.vertical.visible;
                if is_visible
                    && !matches!(layer.kind, SourceKind::SolidColor { .. })
                    && captures.resolve_layer_texture(&layer.kind).0.is_none()
                {
                    offline_layer_ids.insert(layer.id.clone());
                }
            }

            let ram_mb = query_process_ram_mb();
            let perf_mode = if active_pipeline {
                "active"
            } else if window_minimized {
                "minimized_idle"
            } else if game_mode {
                "game_mode_10hz"
            } else {
                "preview_60hz"
            };
            if perf_mode != last_perf_mode || last_perf_log.elapsed() >= Duration::from_secs(10) {
                last_perf_mode = perf_mode;
                last_perf_log = Instant::now();
                info!(
                    target: "zlive_perf",
                    mode = perf_mode,
                    compositor_fps = format_args!("{fps_now:.1}"),
                    gpu_frame_ms = format_args!("{:.2}", avg_gpu_ms.min(99.9)),
                    ram_mb,
                    nvenc_sessions = active_sessions,
                    focused = window_focused,
                    minimized = window_minimized,
                    "Engine performance snapshot"
                );
            }

            if let Some(msg) = status_banner.take() {
                published_banner = Some(msg);
                published_banner_seq = published_banner_seq.wrapping_add(1);
            }

            let next_snap = Arc::new(EngineSnapshot {
                telemetry: EngineTelemetry {
                    gpu_name: gpu_name.clone(),
                    gpu_vram_mb,
                    compositor_fps: fps_now,
                    gpu_frame_ms: avg_gpu_ms.min(99.9),
                    process_ram_mb: ram_mb,
                    dropped_frames: dropped_recording_total + stream_stats.total_dropped_frames,
                    active_nvenc_sessions: active_sessions,
                    stream_kbps: stream_stats.total_kbps,
                    record_kbps: last_record_kbps,
                    ..Default::default()
                },
                recording_stats: rec_stats,
                replay_stats,
                stream_stats,
                displays: captures.displays().to_vec(),
                windows: captures.windows().to_vec(),
                webcams: captures.webcams().to_vec(),
                spouts: captures.spouts().to_vec(),
                layer_sizes,
                offline_layer_ids,
                status_banner: published_banner.clone(),
                status_banner_seq: published_banner_seq,
            });
            if let Ok(mut g) = snapshot.write() {
                *g = next_snap;
            }
        }

        // 4. Precision High-Res Waitable Timer pacing locked to exact target FPS phase grid
        let period = frame_period(
            target_fps,
            active_pipeline,
            game_mode,
            window_minimized,
        );
        next_tick += period;
        let now = Instant::now();
        if next_tick > now {
            let max_tick = now + period;
            if next_tick > max_tick {
                next_tick = max_tick;
            }
            let wait = next_tick - now;
            if let Some(p) = &pacer {
                p.sleep(wait);
            } else {
                thread::sleep(wait);
            }
        } else if now.saturating_duration_since(next_tick) > period * 2 {
            next_tick = now;
        }
    }

    if let Some(st) = streaming.take() {
        audio_engine.detach_stream_tap();
        drop(st);
    }
    if let Some(rec) = recording.take() {
        audio_engine.detach_recording_tap();
        drop(rec);
    }
}

fn stop_streaming_clean(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    mut streaming: ActiveStreaming,
    recording: Option<&mut ActiveRecording>,
) {
    let final_stats = streaming.manager.stats();
    let total_frames = streaming.frame_index;
    let total_reconnects: u32 = final_stats
        .destinations
        .iter()
        .map(|d| d.reconnect_attempts)
        .sum();
    info!(
        elapsed_secs = format!("{:.1}", final_stats.elapsed_secs),
        frames = total_frames,
        total_kbps = final_stats.total_kbps,
        dropped_frames = final_stats.total_dropped_frames,
        reconnects = total_reconnects,
        destinations = final_stats.total_count,
        "Finished multistreaming session"
    );
    for d in &final_stats.destinations {
        info!(
            dest = %d.name,
            canvas = ?d.canvas,
            state = ?d.state,
            bitrate_kbps = d.bitrate_kbps,
            rtt_ms = d.rtt_ms,
            dropped_frames = d.dropped_frames,
            reconnects = d.reconnect_attempts,
            "Stream destination summary"
        );
    }

    audio_engine.detach_stream_tap();
    // If Eco recording was sharing a stream encoder, seamlessly transfer ownership
    // of that live encoder into the recording so recording continues with 0 dropped frames!
    if let Some(rec) = recording {
        for track in &mut rec.tracks {
            if !matches!(track.video_source, RecordingVideoSource::SharedFromStream) {
                continue;
            }
            let taken_slot = match track.canvas {
                CanvasKind::Horizontal => streaming.enc_h.take(),
                CanvasKind::Vertical => streaming.enc_v.take(),
            };
            if let Some(slot) = taken_slot {
                track.video_source = RecordingVideoSource::Dedicated(slot.encoder);
                track.force_idr_next = true;
                info!(canvas = ?track.canvas, "Transferred stream encoder seamlessly to active Eco recording");
            } else if let Ok(fallback) = HardwareVideoEncoder::new(gpu, &track.fallback_enc_cfg) {
                track.video_source = RecordingVideoSource::Dedicated(fallback);
                track.force_idr_next = true;
            }
        }
    }
    drop(streaming);
}

fn create_stream_canvas_encoder(
    gpu: &GpuContext,
    canvas: CanvasKind,
    fps: u32,
    keyframe_secs: u32,
    requested_codec: VideoCodec,
    bitrate_kbps: u32,
) -> anyhow::Result<(StreamEncoderSlot, CanvasStreamSpec)> {
    let (width, height) = canvas.dimensions();
    let enc_cfg = VideoEncoderConfig {
        width,
        height,
        fps,
        keyframe_interval_secs: keyframe_secs,
        codec: requested_codec,
        rate_control: RateControlMode::Cbr { bitrate_kbps },
    };
    let encoder = HardwareVideoEncoder::new(gpu, &enc_cfg)?;
    let actual_codec = match &encoder {
        HardwareVideoEncoder::Nvenc(_) => requested_codec,
        HardwareVideoEncoder::MediaFoundation(_) => VideoCodec::H264,
    };
    let seq = encoder.sequence_headers_annex_b().to_vec();
    let spec = CanvasStreamSpec {
        codec: actual_codec,
        width,
        height,
        fps,
        bitrate_kbps,
        initial_seq_headers_annex_b: seq,
    };
    let slot = StreamEncoderSlot {
        encoder,
        codec: actual_codec,
        force_idr_next: true,
    };
    Ok((slot, spec))
}

fn destination_stream_params_equal(a: &DestinationConfig, b: &DestinationConfig) -> bool {
    a.name == b.name
        && a.platform == b.platform
        && a.canvas == b.canvas
        && a.server_url == b.server_url
        && a.stream_key == b.stream_key
        && a.twitch_bandwidth_test == b.twitch_bandwidth_test
}

fn sync_live_destinations(
    gpu: &GpuContext,
    st: &mut ActiveStreaming,
    destinations: &[DestinationConfig],
) -> Option<String> {
    let desired: HashMap<String, DestinationConfig> = destinations
        .iter()
        .filter(|d| d.enabled)
        .map(|d| (d.id.clone(), d.clone()))
        .collect();

    let mut last_msg: Option<String> = None;

    // 1. Stop destinations that were disabled or removed.
    let to_remove: Vec<String> = st
        .active_dests
        .keys()
        .filter(|id| !desired.contains_key(*id))
        .cloned()
        .collect();
    for id in to_remove {
        st.manager.remove_destination(&id);
        if let Some(prev) = st.active_dests.remove(&id) {
            info!(dest = %prev.name, "Hot-removed live destination");
            last_msg = Some(format!("Desconectado: {}", prev.name));
        }
    }

    // 2. Start or restart destinations that are newly enabled or had URL/key/canvas edited.
    for (id, dest) in desired {
        let unchanged = st
            .active_dests
            .get(&id)
            .is_some_and(|prev| destination_stream_params_equal(prev, &dest));
        if unchanged {
            continue;
        }

        if let Err(err) = ParsedRtmpUrl::parse_destination(&dest) {
            // If it was previously running and its key/URL became invalid, stop the old worker.
            if st.active_dests.remove(&id).is_some() {
                st.manager.remove_destination(&id);
            }
            warn!(dest = %dest.name, error = %err, "Invalid live destination config");
            last_msg = Some(format!("{}: {err}", dest.name));
            continue;
        }

        // Lazily initialize the missing canvas encoder on demand if live started single-canvas.
        match dest.canvas {
            CanvasKind::Horizontal if st.enc_h.is_none() => {
                match create_stream_canvas_encoder(
                    gpu,
                    CanvasKind::Horizontal,
                    st.fps,
                    st.keyframe_secs,
                    st.requested_codec,
                    st.h_bitrate,
                ) {
                    Ok((slot, spec)) => {
                        st.enc_h = Some(slot);
                        st.manager.register_canvas_spec(CanvasKind::Horizontal, spec);
                        info!("Lazily initialized 16:9 stream encoder while live");
                    }
                    Err(err) => {
                        error!(error = %err, "Failed to initialize 16:9 encoder while live");
                        last_msg = Some(format!("Error encoder 16:9: {err}"));
                        continue;
                    }
                }
            }
            CanvasKind::Vertical if st.enc_v.is_none() => {
                match create_stream_canvas_encoder(
                    gpu,
                    CanvasKind::Vertical,
                    st.fps,
                    st.keyframe_secs,
                    st.requested_codec,
                    st.v_bitrate,
                ) {
                    Ok((slot, spec)) => {
                        st.enc_v = Some(slot);
                        st.manager.register_canvas_spec(CanvasKind::Vertical, spec);
                        info!("Lazily initialized 9:16 stream encoder while live");
                    }
                    Err(err) => {
                        error!(error = %err, "Failed to initialize 9:16 encoder while live");
                        last_msg = Some(format!("Error encoder 9:16: {err}"));
                        continue;
                    }
                }
            }
            _ => {}
        }

        match st.manager.add_or_restart_destination(dest.clone()) {
            Ok(()) => {
                let verb = if st.active_dests.contains_key(&id) {
                    "Reconectando"
                } else {
                    "Conectando"
                };
                info!(dest = %dest.name, canvas = ?dest.canvas, "Hot-synced live destination");
                last_msg = Some(format!("{verb} {}...", dest.name));
                st.active_dests.insert(id, dest);
            }
            Err(err) => {
                warn!(dest = %dest.name, error = %err, "Failed to hot-add destination");
                last_msg = Some(format!("{}: {err}", dest.name));
            }
        }
    }

    last_msg
}

fn start_streaming(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    config: &StudioConfig,
) -> anyhow::Result<(ActiveStreaming, String)> {
    let enabled: Vec<_> = config
        .destinations
        .iter()
        .filter(|d| d.enabled)
        .cloned()
        .collect();
    if enabled.is_empty() {
        return Err(anyhow!("Activa al menos un multistream antes de iniciar el directo"));
    }

    // Validate every enabled destination URL & Stream Key upfront before creating NVENC sessions.
    for dest in &enabled {
        ParsedRtmpUrl::parse_destination(dest)
            .map_err(|e| anyhow!("{}: {e}", dest.name))?;
    }

    let need_h = enabled.iter().any(|d| d.canvas == CanvasKind::Horizontal);
    let need_v = enabled.iter().any(|d| d.canvas == CanvasKind::Vertical);

    let fps = config.stream_profile.fps.clamp(30, 120);
    let keyframe_secs = config.stream_profile.keyframe_interval_secs.clamp(1, 4);
    let requested_codec = config.stream_profile.codec;
    let h_bitrate = config.stream_profile.bitrate_kbps.clamp(1000, 30_000);
    let v_bitrate = config
        .stream_profile
        .vertical_bitrate_kbps
        .clamp(1000, 30_000);
    let audio_kbps = config.stream_profile.audio_bitrate_kbps.clamp(96, 192);

    let (enc_h, spec_h) = if need_h {
        let (slot, spec) = create_stream_canvas_encoder(
            gpu,
            CanvasKind::Horizontal,
            fps,
            keyframe_secs,
            requested_codec,
            h_bitrate,
        )?;
        (Some(slot), Some(spec))
    } else {
        (None, None)
    };

    let (enc_v, spec_v) = if need_v {
        let (slot, spec) = create_stream_canvas_encoder(
            gpu,
            CanvasKind::Vertical,
            fps,
            keyframe_secs,
            requested_codec,
            v_bitrate,
        )?;
        (Some(slot), Some(spec))
    } else {
        (None, None)
    };

    let vod_track_enabled = config
        .destinations
        .iter()
        .any(|d| d.platform == zlive_core::PlatformKind::Twitch);
    let dest_count = enabled.len();
    let active_dests: HashMap<String, DestinationConfig> = enabled
        .iter()
        .map(|d| (d.id.clone(), d.clone()))
        .collect();
    let (manager, audio_tx) = MultistreamManager::start(StreamStartConfig {
        destinations: enabled,
        horizontal: spec_h,
        vertical: spec_v,
        audio_bitrate_kbps: audio_kbps,
        audio_specific_config: default_audio_specific_config(),
        vod_track_enabled,
    })?;

    audio_engine.attach_stream_tap(AudioStreamTap {
        bitrate_bps: audio_kbps * 1000,
        vod_track_enabled,
        tx: audio_tx,
    });

    let layout_desc = match (enc_h.is_some(), enc_v.is_some()) {
        (true, true) => "16:9 + 9:16",
        (true, false) => "16:9",
        (false, true) => "9:16",
        (false, false) => "",
    };
    let banner = format!("Directo ({layout_desc}) · conectando {dest_count} multistream(s)...");
    info!(dest_count, layout_desc, "Started multistreaming pipeline");

    let gop_frames = (fps as u64 * keyframe_secs as u64).max(1);
    let st = ActiveStreaming {
        manager,
        enc_h,
        enc_v,
        active_dests,
        fps,
        keyframe_secs,
        requested_codec,
        h_bitrate,
        v_bitrate,
        pts_clock: WallClockPts::new(fps),
        frame_index: 0,
        gop_frames,
    };
    Ok((st, banner))
}

fn stop_recording_clean(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    rec: ActiveRecording,
    replay: Option<&mut ActiveReplayBuffer>,
) -> String {
    audio_engine.detach_recording_tap();
    let fname = rec.saved_names();
    drop(rec);
    promote_replay_if_shared(gpu, replay);
    fname
}

fn start_recording(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    config: &StudioConfig,
    mut streaming: Option<&mut ActiveStreaming>,
) -> anyhow::Result<(ActiveRecording, String)> {
    let fps = config.stream_profile.fps.clamp(30, 120);
    let (requested_codec, rate_control) = match config.record_profile.mode {
        RecordMode::IndependentCqp => (
            config.record_profile.codec,
            RateControlMode::Cqp {
                qp: config.record_profile.cqp,
            },
        ),
        RecordMode::SharedStreamEco => (
            config.stream_profile.codec,
            RateControlMode::Cbr {
                bitrate_kbps: config.stream_profile.bitrate_kbps,
            },
        ),
    };

    let canvases = config
        .record_profile
        .canvas_mode
        .canvases(config.viewport_mode);
    let keyframe_secs = 2u32; // Aligned 2.000s GOPs (120 frames @ 60fps): optimal clip quality + instant seeking + crash-safe flush
    let track_count = if config.record_profile.multi_track_audio {
        MAX_RECORD_TRACKS
    } else {
        1
    };
    let gop_frames = (fps as u64 * keyframe_secs as u64).max(1);

    let mut tracks = Vec::with_capacity(canvases.len());
    let mut audio_txs = Vec::with_capacity(canvases.len());
    let mut labels = Vec::with_capacity(canvases.len());

    for &canvas in canvases {
        let (width, height) = canvas.dimensions();
        let enc_cfg = VideoEncoderConfig {
            width,
            height,
            fps,
            keyframe_interval_secs: keyframe_secs,
            codec: requested_codec,
            rate_control,
        };
        let out_path = next_recording_path(
            &config.record_profile.output_dir,
            canvas == CanvasKind::Vertical,
        );

        let eco_slot = if config.record_profile.mode == RecordMode::SharedStreamEco {
            streaming.as_deref_mut().and_then(|st| match canvas {
                CanvasKind::Horizontal => st.enc_h.as_mut(),
                CanvasKind::Vertical => st.enc_v.as_mut(),
            })
        } else {
            None
        };
        let (video_source, actual_codec, backend) = if let Some(slot) = eco_slot {
            slot.force_idr_next = true;
            (
                RecordingVideoSource::SharedFromStream,
                slot.codec,
                "Modo Eco (Compartido con directo)",
            )
        } else {
            let encoder = HardwareVideoEncoder::new(gpu, &enc_cfg)?;
            let actual_codec = match &encoder {
                HardwareVideoEncoder::Nvenc(_) => requested_codec,
                HardwareVideoEncoder::MediaFoundation(_) => VideoCodec::H264,
            };
            let backend = encoder.backend_name();
            (
                RecordingVideoSource::Dedicated(encoder),
                actual_codec,
                backend,
            )
        };

        let (writer, audio_tx) = RecordingWriter::start(
            out_path.clone(),
            actual_codec,
            enc_cfg.width,
            enc_cfg.height,
            track_count,
        )?;
        info!(file = %out_path.display(), backend, canvas = ?canvas, "Started 60 Hz recording track");

        labels.push(format!("{backend} · {}", canvas.label()));
        audio_txs.push(audio_tx);
        tracks.push(RecordingTrack {
            canvas,
            video_source,
            writer,
            pts_clock: WallClockPts::new(fps),
            frame_index: 0,
            gop_frames,
            force_idr_next: true,
            fallback_enc_cfg: enc_cfg,
        });
    }

    let audio_tx = if audio_txs.len() == 1 {
        audio_txs.pop().expect("single track audio tx")
    } else {
        let (fanout_tx, fanout_rx) = std::sync::mpsc::sync_channel(256);
        let _ = std::thread::Builder::new()
            .name("zlive-audio-fanout".to_string())
            .spawn(move || {
                while let Ok(pkt) = fanout_rx.recv() {
                    for (idx, tx) in audio_txs.iter().enumerate() {
                        if idx + 1 == audio_txs.len() {
                            let _ = tx.try_send(pkt);
                            break;
                        }
                        let _ = tx.try_send(pkt.clone());
                    }
                }
            });
        fanout_tx
    };

    audio_engine.attach_recording_tap(AudioRecordingTap {
        track_count,
        bitrate_bps: 192_000,
        tx: audio_tx,
    });

    let rec = ActiveRecording { tracks };
    Ok((rec, format!("{} -> grabando...", labels.join(" + "))))
}

fn start_replay_buffer(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    config: &StudioConfig,
    recording: Option<&mut ActiveRecording>,
) -> anyhow::Result<(ActiveReplayBuffer, String)> {
    let fps = config.stream_profile.fps.clamp(30, 120);
    let target_secs = config.record_profile.replay_buffer_secs.clamp(15, 120);
    let keyframe_secs = 2u32;
    let requested_codec = config.record_profile.codec;
    let canvas = config
        .record_profile
        .canvas_mode
        .resolve_replay(config.viewport_mode);
    let (width, height) = canvas.dimensions();
    let enc_cfg = VideoEncoderConfig {
        width,
        height,
        fps,
        keyframe_interval_secs: keyframe_secs,
        codec: requested_codec,
        rate_control: RateControlMode::Cqp {
            qp: config.record_profile.cqp,
        },
    };
    let track_count = if config.record_profile.multi_track_audio {
        MAX_RECORD_TRACKS
    } else {
        1
    };

    // Share NVENC packets with an active recording track on the same canvas when available (0 extra NVENC session).
    let (video_source, actual_codec, msg) = if let Some(track) =
        recording.and_then(|r| r.tracks.iter_mut().find(|t| t.canvas == canvas))
    {
        track.force_idr_next = true;
        let rec_codec = track.fallback_enc_cfg.codec;
        (
            ReplayVideoSource::SharedFromRecording,
            rec_codec,
            format!("Búfer activo ({target_secs}s · compartido con grabación)"),
        )
    } else {
        let encoder = HardwareVideoEncoder::new(gpu, &enc_cfg)?;
        let actual_codec = match &encoder {
            HardwareVideoEncoder::Nvenc(_) => requested_codec,
            HardwareVideoEncoder::MediaFoundation(_) => VideoCodec::H264,
        };
        let backend = encoder.backend_name();
        (
            ReplayVideoSource::Dedicated(encoder),
            actual_codec,
            format!("Búfer activo ({target_secs}s · {backend})"),
        )
    };

    let (writer, audio_tx) = ReplayBufferWriter::start(
        target_secs,
        actual_codec,
        enc_cfg.width,
        enc_cfg.height,
        track_count,
    )?;

    audio_engine.attach_replay_tap(AudioRecordingTap {
        track_count,
        bitrate_bps: 192_000,
        tx: audio_tx,
    });

    let gop_frames = (fps as u64 * keyframe_secs as u64).max(1);
    let rb = ActiveReplayBuffer {
        canvas,
        video_source,
        writer,
        pts_clock: WallClockPts::new(fps),
        frame_index: 0,
        gop_frames,
        force_idr_next: true,
        fallback_enc_cfg: enc_cfg,
    };
    Ok((rb, msg))
}

fn promote_replay_if_shared(gpu: &GpuContext, replay: Option<&mut ActiveReplayBuffer>) {
    let Some(rb) = replay else {
        return;
    };
    if matches!(rb.video_source, ReplayVideoSource::SharedFromRecording) {
        match HardwareVideoEncoder::new(gpu, &rb.fallback_enc_cfg) {
            Ok(enc) => {
                rb.video_source = ReplayVideoSource::Dedicated(enc);
                rb.force_idr_next = true;
                info!("Promoted Replay Buffer to dedicated encoder after recording stopped");
            }
            Err(err) => {
                warn!("Could not promote Replay Buffer encoder: {err:#}");
            }
        }
    }
}

pub fn composite_scene(
    gpu: &GpuContext,
    compositor: &mut Compositor,
    captures: &CaptureManager,
    layers: &[Layer],
    render_vertical: bool,
) {
    let mut h_layers = Vec::with_capacity(layers.len());
    let mut v_layers = if render_vertical {
        Vec::with_capacity(layers.len())
    } else {
        Vec::new()
    };

    for layer in layers {
        let (srv, tex_size, use_alpha) = captures.resolve_layer_texture(&layer.kind);
        let solid_color = match layer.kind {
            SourceKind::SolidColor { color } => color,
            _ => [0.08, 0.09, 0.13, 1.0],
        };

        h_layers.push(DrawLayer {
            transform: layer.horizontal.clone(),
            solid_color,
            texture: srv,
            texture_size: tex_size,
            use_source_alpha: use_alpha,
        });
        if render_vertical {
            v_layers.push(DrawLayer {
                transform: layer.vertical.clone(),
                solid_color,
                texture: srv,
                texture_size: tex_size,
                use_source_alpha: use_alpha,
            });
        }
    }

    compositor.render_canvas(gpu, CanvasKind::Horizontal, &h_layers);
    if render_vertical {
        compositor.render_canvas(gpu, CanvasKind::Vertical, &v_layers);
    }
    gpu.flush();
}
