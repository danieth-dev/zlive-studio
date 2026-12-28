use std::collections::HashMap;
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
    CanvasKind, EngineTelemetry, HORIZONTAL_HEIGHT, HORIZONTAL_WIDTH, Layer, RecordMode,
    SourceKind, StudioConfig, VERTICAL_HEIGHT, VERTICAL_WIDTH, VideoCodec, ViewportMode,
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
    pub layer_sizes: HashMap<String, [f32; 2]>,
    pub status_banner: Option<String>,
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
}

/// Dedicated real-time 60.00 Hz video engine running WGC Capture, Dual HLSL Compositor,
/// GPU BGRA->NV12 conversion (16:9 + 9:16), NVENC DX11 encoding, fMP4 recording, and
/// RTMP/RTMPS multistream fan-out on its own thread paced by `HighResFramePacer`.
pub struct VideoEngineHandle {
    cmd_tx: mpsc::Sender<EngineCommand>,
    snapshot: Arc<RwLock<EngineSnapshot>>,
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
        let snapshot = Arc::new(RwLock::new(EngineSnapshot {
            telemetry: EngineTelemetry {
                gpu_name: gpu.adapter_info().name.clone(),
                gpu_vram_mb: gpu.adapter_info().dedicated_vram_mb,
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
            layer_sizes: HashMap::new(),
            status_banner: None,
        }));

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

    pub fn snapshot(&self) -> EngineSnapshot {
        self.snapshot
            .read()
            .map(|g| g.clone())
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

struct ActiveReplayBuffer {
    video_source: ReplayVideoSource,
    writer: ReplayBufferWriter,
    fps: u32,
    frame_index: u64,
    gop_frames: u64,
    force_idr_next: bool,
    fallback_enc_cfg: VideoEncoderConfig,
}

enum RecordingVideoSource {
    Dedicated(HardwareVideoEncoder),
    /// Reuses the Horizontal stream encoder's packets directly (zero extra NVENC session).
    SharedFromStream,
}

struct ActiveRecording {
    video_source: RecordingVideoSource,
    writer: RecordingWriter,
    fps: u32,
    frame_index: u64,
    gop_frames: u64,
    force_idr_next: bool,
    fallback_enc_cfg: VideoEncoderConfig,
}

impl ActiveRecording {
    fn cfr_pts_and_dur(fps: u32, frame_index: u64) -> (i64, i64) {
        let fps = fps.max(1) as u128;
        let pts = ((frame_index as u128 * 10_000_000) / fps) as i64;
        let next_pts = (((frame_index + 1) as u128 * 10_000_000) / fps) as i64;
        (pts, (next_pts - pts).max(1))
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
    fps: u32,
    frame_index: u64,
    gop_frames: u64,
}

impl ActiveStreaming {
    fn next_cfr_pts_and_dur(&self) -> (i64, i64) {
        let fps = self.fps.max(1) as u128;
        let pts = ((self.frame_index as u128 * 10_000_000) / fps) as i64;
        let next_pts = (((self.frame_index + 1) as u128 * 10_000_000) / fps) as i64;
        (pts, (next_pts - pts).max(1))
    }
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
    snapshot: Arc<RwLock<EngineSnapshot>>,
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

    let mut last_tick_stats = Instant::now();
    let mut frames_in_window = 0u32;
    let mut gpu_ms_accum = 0.0f32;
    let mut prev_rec_bytes = 0u64;
    let mut last_record_kbps = 0u32;
    let mut dropped_recording_total = 0u64;
    let mut status_banner: Option<String> = None;
    let mut sizes_dirty = true;

    let frame_period = |fps: u32, active_pipeline: bool, gm: bool| -> Duration {
        if active_pipeline || !gm {
            Duration::from_nanos(1_000_000_000 / fps.clamp(30, 120) as u64)
        } else {
            Duration::from_millis(100) // ~10 Hz low-GPU idle in Game Mode when neither streaming nor recording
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
                    captures.refresh_sources();
                    if let Ok(mut g) = snapshot.write() {
                        g.displays = captures.displays().to_vec();
                        g.windows = captures.windows().to_vec();
                        g.webcams = captures.webcams().to_vec();
                    }
                }
                EngineCommand::StopRecording => {
                    if let Some(rec) = recording.take() {
                        audio_engine.detach_recording_tap();
                        let fname = rec
                            .writer
                            .path()
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        drop(rec);
                        promote_replay_if_shared(&gpu, replay.as_mut());
                        prev_rec_bytes = 0;
                        last_record_kbps = 0;
                        status_banner = Some(format!("Guardado: {fname}"));
                    }
                }
                EngineCommand::ToggleRecording { config } => {
                    if let Some(rec) = recording.take() {
                        audio_engine.detach_recording_tap();
                        let fname = rec
                            .writer
                            .path()
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        drop(rec);
                        promote_replay_if_shared(&gpu, replay.as_mut());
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
                        let clip_path = next_clip_path(&output_dir);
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
            }
        }

        // 2. Capture (WGC) + Dual Composite (skip unused 9:16 when 16:9-only/Game Mode) + Zero-Copy NV12 + NVENC
        let work_start = Instant::now();
        let need_v_nv12 = streaming.as_ref().is_some_and(|s| s.enc_v.is_some());
        let render_vertical =
            need_v_nv12 || (!game_mode && viewport_mode != ViewportMode::HorizontalOnly);
        captures.sync_and_poll(&gpu, &layers);
        composite_scene(&gpu, &mut compositor, &captures, &layers, render_vertical);

        let need_h_nv12 = recording.is_some()
            || replay.is_some()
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

        // 2a. Stream Encoding (True-CFR integer clock + frame-counted aligned GOPs + 2 B-frames)
        let mut shared_h_stream_pkts: Vec<zlive_encode::EncodedVideoPacket> = Vec::new();
        if let Some(st) = streaming.as_mut() {
            let (pts_100ns, duration_100ns) = st.next_cfr_pts_and_dur();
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
        let replay_shares_rec = matches!(
            replay.as_ref().map(|r| &r.video_source),
            Some(ReplayVideoSource::SharedFromRecording)
        );
        if let Some(rec) = recording.as_mut() {
            match &mut rec.video_source {
                RecordingVideoSource::SharedFromStream => {
                    for mut pkt in shared_h_stream_pkts {
                        let (rec_dts, rec_dur) =
                            ActiveRecording::cfr_pts_and_dur(rec.fps, rec.frame_index);
                        let cts = (pkt.pts_100ns - pkt.dts_100ns).max(0);
                        pkt.dts_100ns = rec_dts;
                        pkt.pts_100ns = rec_dts.saturating_add(cts);
                        pkt.duration_100ns = rec_dur;
                        rec.frame_index += 1;
                        if replay_shares_rec {
                            shared_rec_pkts.push(pkt.clone());
                        }
                        if !rec.writer.try_send_video(pkt) {
                            dropped_recording_total += 1;
                            if let Some(st) = streaming.as_mut()
                                && let Some(slot_h) = st.enc_h.as_mut()
                            {
                                slot_h.force_idr_next = true;
                            }
                        }
                    }
                }
                RecordingVideoSource::Dedicated(encoder) => {
                    if let Some(surf_h) = h_surface {
                        let (pts_100ns, duration_100ns) =
                            ActiveRecording::cfr_pts_and_dur(rec.fps, rec.frame_index);
                        let force_idr =
                            rec.force_idr_next || (rec.frame_index % rec.gop_frames == 0);
                        rec.force_idr_next = false;

                        match encoder.encode_nv12_surface(
                            &gpu,
                            surf_h,
                            pts_100ns,
                            duration_100ns,
                            force_idr,
                        ) {
                            Ok(pkts) => {
                                rec.frame_index += 1;
                                for pkt in pkts {
                                    if replay_shares_rec {
                                        shared_rec_pkts.push(pkt.clone());
                                    }
                                    if !rec.writer.try_send_video(pkt) {
                                        dropped_recording_total += 1;
                                        rec.force_idr_next = true;
                                    }
                                }
                            }
                            Err(err) => {
                                warn!("NVENC recording encode error: {err:#}");
                                status_banner = Some(format!("Error encoder: {err}"));
                                rec.force_idr_next = true;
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
                    if let Some(surf_h) = h_surface {
                        let (pts_100ns, duration_100ns) =
                            ActiveRecording::cfr_pts_and_dur(rb.fps, rb.frame_index);
                        let force_idr =
                            rb.force_idr_next || (rb.frame_index % rb.gop_frames == 0);
                        rb.force_idr_next = false;

                        match encoder.encode_nv12_surface(
                            &gpu,
                            surf_h,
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

        // 3. Publish live snapshot every ~250 ms (or right after command/scene updates)
        let stat_elapsed = last_tick_stats.elapsed();
        let window_ready = stat_elapsed >= Duration::from_millis(250);
        if window_ready || status_banner.is_some() || sizes_dirty {
            sizes_dirty = false;
            let rec_stats = recording
                .as_ref()
                .map(|r| r.writer.stats())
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
                (f, avg)
            } else {
                snapshot
                    .read()
                    .map(|g| (g.telemetry.compositor_fps, g.telemetry.gpu_frame_ms))
                    .unwrap_or((target_fps as f32, 0.0))
            };

            let active_sessions = u32::from(matches!(
                recording.as_ref().map(|r| &r.video_source),
                Some(RecordingVideoSource::Dedicated(_))
            )) + u32::from(matches!(
                replay.as_ref().map(|r| &r.video_source),
                Some(ReplayVideoSource::Dedicated(_))
            )) + streaming.as_ref().map_or(0, |s| {
                u32::from(s.enc_h.is_some()) + u32::from(s.enc_v.is_some())
            });

            let mut layer_sizes = HashMap::with_capacity(layers.len());
            for layer in &layers {
                if let Some(sz) = captures.resolve_layer_size(&layer.kind) {
                    layer_sizes.insert(layer.id.clone(), sz);
                }
            }

            if let Ok(mut g) = snapshot.write() {
                g.telemetry.compositor_fps = fps_now;
                g.telemetry.gpu_frame_ms = avg_gpu_ms.min(99.9);
                g.telemetry.process_ram_mb = query_process_ram_mb();
                g.telemetry.dropped_frames =
                    dropped_recording_total + stream_stats.total_dropped_frames;
                g.telemetry.active_nvenc_sessions = active_sessions;
                g.telemetry.stream_kbps = stream_stats.total_kbps;
                g.telemetry.record_kbps = last_record_kbps;
                g.recording_stats = rec_stats;
                g.replay_stats = replay_stats;
                g.stream_stats = stream_stats;
                g.displays = captures.displays().to_vec();
                g.windows = captures.windows().to_vec();
                g.webcams = captures.webcams().to_vec();
                g.layer_sizes = layer_sizes;
                if let Some(msg) = status_banner.take() {
                    g.status_banner = Some(msg);
                }
            }
        }

        // 4. Precision High-Res Waitable Timer pacing locked to exact target FPS phase grid
        let active_pipeline = recording.is_some() || replay.is_some() || streaming.is_some();
        let period = frame_period(target_fps, active_pipeline, game_mode);
        next_tick += period;
        let now = Instant::now();
        if next_tick > now {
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
    // If Eco recording was sharing the Horizontal stream encoder, seamlessly transfer ownership
    // of that live encoder into the recording so recording continues with 0 dropped frames!
    if let Some(rec) = recording
        && matches!(rec.video_source, RecordingVideoSource::SharedFromStream)
    {
        if let Some(slot_h) = streaming.enc_h.take() {
            rec.video_source = RecordingVideoSource::Dedicated(slot_h.encoder);
            rec.force_idr_next = true;
            info!("Transferred Horizontal stream encoder seamlessly to active Eco recording");
        } else if let Ok(fallback) = HardwareVideoEncoder::new(gpu, &rec.fallback_enc_cfg) {
            rec.video_source = RecordingVideoSource::Dedicated(fallback);
            rec.force_idr_next = true;
        }
    }
    drop(streaming);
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
        let enc_cfg = VideoEncoderConfig {
            width: HORIZONTAL_WIDTH,
            height: HORIZONTAL_HEIGHT,
            fps,
            keyframe_interval_secs: keyframe_secs,
            codec: requested_codec,
            rate_control: RateControlMode::Cbr {
                bitrate_kbps: h_bitrate,
            },
        };
        let encoder = HardwareVideoEncoder::new(gpu, &enc_cfg)?;
        let actual_codec = match &encoder {
            HardwareVideoEncoder::Nvenc(_) => requested_codec,
            HardwareVideoEncoder::MediaFoundation(_) => VideoCodec::H264,
        };
        let seq = encoder.sequence_headers_annex_b().to_vec();
        let spec = CanvasStreamSpec {
            codec: actual_codec,
            width: HORIZONTAL_WIDTH,
            height: HORIZONTAL_HEIGHT,
            fps,
            bitrate_kbps: h_bitrate,
            initial_seq_headers_annex_b: seq,
        };
        let slot = StreamEncoderSlot {
            encoder,
            codec: actual_codec,
            force_idr_next: true,
        };
        (Some(slot), Some(spec))
    } else {
        (None, None)
    };

    let (enc_v, spec_v) = if need_v {
        let enc_cfg = VideoEncoderConfig {
            width: VERTICAL_WIDTH,
            height: VERTICAL_HEIGHT,
            fps,
            keyframe_interval_secs: keyframe_secs,
            codec: requested_codec,
            rate_control: RateControlMode::Cbr {
                bitrate_kbps: v_bitrate,
            },
        };
        let encoder = HardwareVideoEncoder::new(gpu, &enc_cfg)?;
        let actual_codec = match &encoder {
            HardwareVideoEncoder::Nvenc(_) => requested_codec,
            HardwareVideoEncoder::MediaFoundation(_) => VideoCodec::H264,
        };
        let seq = encoder.sequence_headers_annex_b().to_vec();
        let spec = CanvasStreamSpec {
            codec: actual_codec,
            width: VERTICAL_WIDTH,
            height: VERTICAL_HEIGHT,
            fps,
            bitrate_kbps: v_bitrate,
            initial_seq_headers_annex_b: seq,
        };
        let slot = StreamEncoderSlot {
            encoder,
            codec: actual_codec,
            force_idr_next: true,
        };
        (Some(slot), Some(spec))
    } else {
        (None, None)
    };

    let dest_count = enabled.len();
    let (manager, audio_tx) = MultistreamManager::start(StreamStartConfig {
        destinations: enabled,
        horizontal: spec_h,
        vertical: spec_v,
        audio_bitrate_kbps: audio_kbps,
        audio_specific_config: default_audio_specific_config(),
    })?;

    audio_engine.attach_stream_tap(AudioStreamTap {
        bitrate_bps: audio_kbps * 1000,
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
        fps,
        frame_index: 0,
        gop_frames,
    };
    Ok((st, banner))
}

fn start_recording(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    config: &StudioConfig,
    streaming: Option<&mut ActiveStreaming>,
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

    let keyframe_secs = 2u32; // Aligned 2.000s GOPs (120 frames @ 60fps): optimal clip quality + instant seeking + crash-safe flush
    let enc_cfg = VideoEncoderConfig {
        width: HORIZONTAL_WIDTH,
        height: HORIZONTAL_HEIGHT,
        fps,
        keyframe_interval_secs: keyframe_secs,
        codec: requested_codec,
        rate_control,
    };

    let track_count = if config.record_profile.multi_track_audio {
        MAX_RECORD_TRACKS
    } else {
        1
    };
    let out_path = next_recording_path(&config.record_profile.output_dir);

    // Zero-extra-NVENC-session Eco Mode: reuse the live Horizontal stream encoder if running!
    let (video_source, actual_codec, backend) =
        if config.record_profile.mode == RecordMode::SharedStreamEco
            && let Some(st) = streaming
            && let Some(slot_h) = st.enc_h.as_mut()
        {
            slot_h.force_idr_next = true;
            (
                RecordingVideoSource::SharedFromStream,
                slot_h.codec,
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

    audio_engine.attach_recording_tap(AudioRecordingTap {
        track_count,
        bitrate_bps: 192_000,
        tx: audio_tx,
    });

    info!(file = %out_path.display(), backend, "Started 60 Hz dedicated recording");

    let gop_frames = (fps as u64 * keyframe_secs as u64).max(1);
    let rec = ActiveRecording {
        video_source,
        writer,
        fps,
        frame_index: 0,
        gop_frames,
        force_idr_next: true,
        fallback_enc_cfg: enc_cfg,
    };
    Ok((rec, format!("{backend} -> grabando...")))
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
    let enc_cfg = VideoEncoderConfig {
        width: HORIZONTAL_WIDTH,
        height: HORIZONTAL_HEIGHT,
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

    // Share NVENC packets with an active recording when available (0 extra NVENC session).
    let (video_source, actual_codec, msg) = if let Some(rec) = recording {
        rec.force_idr_next = true;
        let rec_codec = rec.fallback_enc_cfg.codec;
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
        video_source,
        writer,
        fps,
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
            transform: layer.horizontal,
            solid_color,
            texture: srv,
            texture_size: tex_size,
            use_source_alpha: use_alpha,
        });
        if render_vertical {
            v_layers.push(DrawLayer {
                transform: layer.vertical,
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
