use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tracing::{error, info, warn};
use zlive_audio::AudioEngine;
use zlive_capture::{
    CaptureManager, DisplayInfo, WebcamInfo, WindowInfo, enumerate_displays, enumerate_webcams,
    enumerate_windows,
};
use zlive_core::{
    CanvasKind, DestinationConfig, EngineTelemetry, Layer, ScaleFilter, SourceKind, StudioConfig,
    ViewportMode,
};
use zlive_encode::{RecordingStats, ReplayBufferStats, next_clip_path, nvenc_supports_av1};
use zlive_gpu::{
    Compositor, DrawLayer, GpuContext, HighResFramePacer, Nv12Converter, Nv12Surface, P010Surface,
    query_process_ram_mb, set_current_thread_high_priority,
};
use zlive_stream::StreamStats;

use crate::engine_outputs::{
    ActiveRecording, ActiveReplayBuffer, ActiveStreaming, RecordingVideoSource, ReplayVideoSource,
    start_recording, start_replay_buffer, start_streaming, stop_recording_clean,
    stop_streaming_clean, sync_live_destinations,
};

#[derive(Clone, Default)]
pub struct EngineSnapshot {
    pub telemetry: EngineTelemetry,
    pub recording_stats: RecordingStats,
    pub replay_stats: ReplayBufferStats,
    pub stream_stats: StreamStats,
    pub displays: Arc<[DisplayInfo]>,
    pub windows: Arc<[WindowInfo]>,
    pub webcams: Arc<[WebcamInfo]>,
    pub spouts: Arc<[String]>,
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
        scale_filter: ScaleFilter,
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
        let av1_supported = nvenc_supports_av1(&gpu);
        let snapshot = Arc::new(RwLock::new(Arc::new(EngineSnapshot {
            telemetry: EngineTelemetry {
                gpu_name,
                gpu_vram_mb,
                compositor_fps: initial_config.stream_profile.fps as f32,
                process_ram_mb: query_process_ram_mb(),
                av1_supported,
                ..Default::default()
            },
            recording_stats: RecordingStats::default(),
            replay_stats: ReplayBufferStats::default(),
            stream_stats: StreamStats::default(),
            displays: Arc::from(enumerate_displays()),
            windows: Arc::from(enumerate_windows()),
            webcams: Arc::from(enumerate_webcams()),
            spouts: Arc::from(zlive_capture::enumerate_spout_senders()),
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
        let initial_scale_filter = initial_config.scale_filter;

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
                    initial_scale_filter,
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
    initial_scale_filter: ScaleFilter,
    cmd_rx: mpsc::Receiver<EngineCommand>,
    snapshot: Arc<RwLock<Arc<EngineSnapshot>>>,
    stop: Arc<AtomicBool>,
) {
    set_current_thread_high_priority();
    compositor.set_scale_filter(initial_scale_filter);
    let mut captures = CaptureManager::new();
    let mut cached_displays: Arc<[DisplayInfo]> = Arc::from(captures.displays());
    let mut cached_windows: Arc<[WindowInfo]> = Arc::from(captures.windows());
    let mut cached_webcams: Arc<[WebcamInfo]> = Arc::from(captures.webcams());
    let mut cached_spouts: Arc<[String]> = Arc::from(captures.spouts());
    let pacer = HighResFramePacer::new().ok();
    let mut recording: Option<ActiveRecording> = None;
    let mut replay: Option<ActiveReplayBuffer> = None;
    let mut streaming: Option<ActiveStreaming> = None;

    let mut nv12_h_index = 0usize;
    let mut nv12_v_index = 0usize;
    let mut p010_h: Option<[P010Surface; 4]> = None;
    let mut p010_v: Option<[P010Surface; 4]> = None;
    let mut p010_h_index = 0usize;
    let mut p010_v_index = 0usize;

    let gpu_name = gpu.adapter_info().name.clone();
    let gpu_vram_mb = gpu.adapter_info().dedicated_vram_mb;
    let av1_supported = nvenc_supports_av1(&gpu);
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
                    scale_filter,
                } => {
                    layers = next_layers;
                    target_fps = fps.clamp(30, 120);
                    game_mode = gm;
                    viewport_mode = vm;
                    compositor.set_scale_filter(scale_filter);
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

        // 2. Capture (WGC) + Selective Dual Composite:
        //    - Skip any canvas not needed by active outputs or visible UI viewport.
        //    - Skip keyed-mutex preview publication when minimized, in Game Mode, or hidden by ViewportMode.
        let work_start = Instant::now();
        let active_pipeline = recording.is_some() || replay.is_some() || streaming.is_some();
        let need_h_p010 = recording.as_ref().is_some_and(|r| {
            r.tracks.iter().any(|t| {
                t.canvas == CanvasKind::Horizontal
                    && matches!(&t.video_source, RecordingVideoSource::Dedicated(e) if e.is_ten_bit())
            })
        }) || replay.as_ref().is_some_and(|r| {
            r.canvas == CanvasKind::Horizontal
                && matches!(&r.video_source, ReplayVideoSource::Dedicated(e) if e.is_ten_bit())
        });
        let need_v_p010 = recording.as_ref().is_some_and(|r| {
            r.tracks.iter().any(|t| {
                t.canvas == CanvasKind::Vertical
                    && matches!(&t.video_source, RecordingVideoSource::Dedicated(e) if e.is_ten_bit())
            })
        }) || replay.as_ref().is_some_and(|r| {
            r.canvas == CanvasKind::Vertical
                && matches!(&r.video_source, ReplayVideoSource::Dedicated(e) if e.is_ten_bit())
        });

        let need_h_nv12 = recording.as_ref().is_some_and(|r| {
            r.tracks.iter().any(|t| {
                t.canvas == CanvasKind::Horizontal
                    && matches!(&t.video_source, RecordingVideoSource::Dedicated(e) if !e.is_ten_bit())
            })
        }) || replay.as_ref().is_some_and(|r| {
            r.canvas == CanvasKind::Horizontal
                && matches!(&r.video_source, ReplayVideoSource::Dedicated(e) if !e.is_ten_bit())
        }) || streaming.as_ref().is_some_and(|s| s.enc_h.is_some());
        let need_v_nv12 = recording.as_ref().is_some_and(|r| {
            r.tracks.iter().any(|t| {
                t.canvas == CanvasKind::Vertical
                    && matches!(&t.video_source, RecordingVideoSource::Dedicated(e) if !e.is_ten_bit())
            })
        }) || replay.as_ref().is_some_and(|r| {
            r.canvas == CanvasKind::Vertical
                && matches!(&r.video_source, ReplayVideoSource::Dedicated(e) if !e.is_ten_bit())
        }) || streaming.as_ref().is_some_and(|s| s.enc_v.is_some());

        let ui_preview_visible = !window_minimized && !game_mode;
        let publish_h_preview = ui_preview_visible && viewport_mode != ViewportMode::VerticalOnly;
        let publish_v_preview = ui_preview_visible && viewport_mode != ViewportMode::HorizontalOnly;
        let render_horizontal = need_h_nv12 || need_h_p010 || publish_h_preview;
        let render_vertical = need_v_nv12 || need_v_p010 || publish_v_preview;

        if render_horizontal || render_vertical {
            captures.sync_and_poll(&gpu, &layers);
            composite_scene_selective(
                &gpu,
                &mut compositor,
                &captures,
                &layers,
                CompositePlan {
                    render_horizontal,
                    publish_horizontal_preview: publish_h_preview,
                    render_vertical,
                    publish_vertical_preview: publish_v_preview,
                },
            );
        }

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

        let h_p010_surface = if need_h_p010 {
            if p010_h.is_none() {
                let (w, h) = CanvasKind::Horizontal.dimensions();
                if let (Ok(s0), Ok(s1), Ok(s2), Ok(s3)) = (
                    P010Surface::new(gpu.device(), w, h),
                    P010Surface::new(gpu.device(), w, h),
                    P010Surface::new(gpu.device(), w, h),
                    P010Surface::new(gpu.device(), w, h),
                ) {
                    p010_h = Some([s0, s1, s2, s3]);
                }
            }
            p010_h.as_ref().map(|pool| {
                let surf = &pool[p010_h_index];
                p010_h_index = (p010_h_index + 1) % pool.len();
                nv12_conv.convert_p010(&gpu, compositor.horizontal_srv(), surf);
                surf
            })
        } else {
            None
        };

        let v_p010_surface = if need_v_p010 {
            if p010_v.is_none() {
                let (w, h) = CanvasKind::Vertical.dimensions();
                if let (Ok(s0), Ok(s1), Ok(s2), Ok(s3)) = (
                    P010Surface::new(gpu.device(), w, h),
                    P010Surface::new(gpu.device(), w, h),
                    P010Surface::new(gpu.device(), w, h),
                    P010Surface::new(gpu.device(), w, h),
                ) {
                    p010_v = Some([s0, s1, s2, s3]);
                }
            }
            p010_v.as_ref().map(|pool| {
                let surf = &pool[p010_v_index];
                p010_v_index = (p010_v_index + 1) % pool.len();
                nv12_conv.convert_p010(&gpu, compositor.vertical_srv(), surf);
                surf
            })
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
                        let enc_res = if encoder.is_ten_bit() {
                            let target_p010 = match track.canvas {
                                CanvasKind::Horizontal => h_p010_surface,
                                CanvasKind::Vertical => v_p010_surface,
                            };
                            target_p010.map(|surf| {
                                let (pts_100ns, duration_100ns) = track.pts_clock.next();
                                let force_idr = track.force_idr_next
                                    || (track.frame_index % track.gop_frames == 0);
                                track.force_idr_next = false;
                                encoder.encode_p010_surface(
                                    &gpu,
                                    surf,
                                    pts_100ns,
                                    duration_100ns,
                                    force_idr,
                                )
                            })
                        } else {
                            let target_surf = match track.canvas {
                                CanvasKind::Horizontal => h_surface,
                                CanvasKind::Vertical => v_surface,
                            };
                            target_surf.map(|surf| {
                                let (pts_100ns, duration_100ns) = track.pts_clock.next();
                                let force_idr = track.force_idr_next
                                    || (track.frame_index % track.gop_frames == 0);
                                track.force_idr_next = false;
                                encoder.encode_nv12_surface(
                                    &gpu,
                                    surf,
                                    pts_100ns,
                                    duration_100ns,
                                    force_idr,
                                )
                            })
                        };
                        if let Some(res) = enc_res {
                            match res {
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
                    let enc_res = if encoder.is_ten_bit() {
                        let target_p010 = match rb.canvas {
                            CanvasKind::Horizontal => h_p010_surface,
                            CanvasKind::Vertical => v_p010_surface,
                        };
                        target_p010.map(|surf| {
                            let (pts_100ns, duration_100ns) = rb.pts_clock.next();
                            let force_idr =
                                rb.force_idr_next || (rb.frame_index % rb.gop_frames == 0);
                            rb.force_idr_next = false;
                            encoder.encode_p010_surface(
                                &gpu,
                                surf,
                                pts_100ns,
                                duration_100ns,
                                force_idr,
                            )
                        })
                    } else {
                        let target_surf = match rb.canvas {
                            CanvasKind::Horizontal => h_surface,
                            CanvasKind::Vertical => v_surface,
                        };
                        target_surf.map(|surf| {
                            let (pts_100ns, duration_100ns) = rb.pts_clock.next();
                            let force_idr =
                                rb.force_idr_next || (rb.frame_index % rb.gop_frames == 0);
                            rb.force_idr_next = false;
                            encoder.encode_nv12_surface(
                                &gpu,
                                surf,
                                pts_100ns,
                                duration_100ns,
                                force_idr,
                            )
                        })
                    };
                    if let Some(res) = enc_res {
                        match res {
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
        if sources_refreshed {
            cached_displays = Arc::from(captures.displays());
            cached_windows = Arc::from(captures.windows());
            cached_webcams = Arc::from(captures.webcams());
            cached_spouts = Arc::from(captures.spouts());
        }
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
                    av1_supported,
                    ..Default::default()
                },
                recording_stats: rec_stats,
                replay_stats,
                stream_stats,
                displays: Arc::clone(&cached_displays),
                windows: Arc::clone(&cached_windows),
                webcams: Arc::clone(&cached_webcams),
                spouts: Arc::clone(&cached_spouts),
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

#[derive(Debug, Clone, Copy)]
struct CompositePlan {
    render_horizontal: bool,
    publish_horizontal_preview: bool,
    render_vertical: bool,
    publish_vertical_preview: bool,
}

pub fn composite_scene(
    gpu: &GpuContext,
    compositor: &mut Compositor,
    captures: &CaptureManager,
    layers: &[Layer],
    render_vertical: bool,
) {
    composite_scene_selective(
        gpu,
        compositor,
        captures,
        layers,
        CompositePlan {
            render_horizontal: true,
            publish_horizontal_preview: true,
            render_vertical,
            publish_vertical_preview: render_vertical,
        },
    );
}

fn composite_scene_selective(
    gpu: &GpuContext,
    compositor: &mut Compositor,
    captures: &CaptureManager,
    layers: &[Layer],
    plan: CompositePlan,
) {
    let mut h_layers = if plan.render_horizontal {
        Vec::with_capacity(layers.len())
    } else {
        Vec::new()
    };
    let mut v_layers = if plan.render_vertical {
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

        if plan.render_horizontal {
            h_layers.push(DrawLayer {
                transform: layer.horizontal.clone(),
                solid_color,
                texture: srv,
                texture_size: tex_size,
                use_source_alpha: use_alpha,
            });
        }
        if plan.render_vertical {
            v_layers.push(DrawLayer {
                transform: layer.vertical.clone(),
                solid_color,
                texture: srv,
                texture_size: tex_size,
                use_source_alpha: use_alpha,
            });
        }
    }

    if plan.render_horizontal {
        compositor.render_canvas_with_preview(
            gpu,
            CanvasKind::Horizontal,
            &h_layers,
            plan.publish_horizontal_preview,
        );
    }
    if plan.render_vertical {
        compositor.render_canvas_with_preview(
            gpu,
            CanvasKind::Vertical,
            &v_layers,
            plan.publish_vertical_preview,
        );
    }
    gpu.flush();
}
