#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod canvas_view;
mod dock;
mod engine;
mod engine_outputs;
mod icons;
mod studio_ui;
mod theme;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tracing::{error, info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Icon, Window, WindowAttributes, WindowId};
use zlive_audio::{
    AudioAppInfo, AudioDeviceInfo, AudioEngine, TtsRequest, enumerate_audio_apps,
    enumerate_microphones, enumerate_windows_voices,
};
use zlive_capture::{CaptureManager, enumerate_displays};
use zlive_core::{
    AudioChannelConfig, AudioFilterConfig, AudioSourceKind, CanvasKind, DestinationConfig,
    HORIZONTAL_HEIGHT, HORIZONTAL_WIDTH, HotkeyAction, PlatformKind, RecordMode, StudioConfig,
    TtsMode, UndoStack, VERTICAL_HEIGHT, VERTICAL_WIDTH, WindowState, load_or_default,
    log_file_path, logs_dir, save_atomic,
};
use zlive_gpu::{
    Compositor, EguiD3D11Painter, GlobalHotkeyManager, GpuContext, Nv12Converter, Nv12Surface,
    OffscreenRenderTarget, SingleInstanceGuard, SwapChainPresenter, attach_parent_console,
    enumerate_adapters, play_hotkey_cue, query_process_ram_mb,
};
use zlive_mcp::{
    McpAction, McpAudioApp, McpAudioChannel, McpLayer, McpScene, McpServerHandle, McpStateSnapshot,
    McpTelemetry, ObsWsServerHandle,
};
use zlive_stream::mock_server::MockRtmpServer;

use crate::engine::{EngineCommand, VideoEngineHandle, composite_scene};
use crate::studio_ui::StudioUiState;

const WINDOW_TITLE: &str = "ZLive Studio";
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Clone)]
struct RotatingFileWriter {
    file: Option<Arc<Mutex<File>>>,
    mirror_stderr: bool,
}

struct WriterGuard {
    file: Option<Arc<Mutex<File>>>,
    mirror_stderr: bool,
}

impl Write for WriterGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(f) = &self.file
            && let Ok(mut guard) = f.lock()
        {
            let _ = guard.write_all(buf);
        }
        if self.mirror_stderr {
            let _ = io::stderr().write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(f) = &self.file
            && let Ok(mut guard) = f.lock()
        {
            let _ = guard.flush();
        }
        if self.mirror_stderr {
            let _ = io::stderr().flush();
        }
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RotatingFileWriter {
    type Writer = WriterGuard;

    fn make_writer(&'a self) -> Self::Writer {
        WriterGuard {
            file: self.file.clone(),
            mirror_stderr: self.mirror_stderr,
        }
    }
}

fn init_logging(is_selftest: bool) {
    let dir = logs_dir();
    let _ = fs::create_dir_all(&dir);
    let log_path = log_file_path();
    let prev_path = dir.join("zlive.prev.log");

    if let Ok(meta) = fs::metadata(&log_path)
        && meta.len() >= MAX_LOG_BYTES
    {
        let _ = fs::remove_file(&prev_path);
        let _ = fs::rename(&log_path, &prev_path);
    }

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok()
        .map(|f| Arc::new(Mutex::new(f)));

    let mirror_stderr = cfg!(debug_assertions) || is_selftest;
    let writer = RotatingFileWriter {
        file,
        mirror_stderr,
    };

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_ansi(false)
        .with_writer(writer)
        .init();
}

fn load_window_icon() -> Option<Icon> {
    let bytes = include_bytes!("../../../assets/zlive-64.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let selftest_mode = if args.iter().any(|a| a == "--selftest") {
        Some(SelftestMode::Compositor)
    } else if args.iter().any(|a| a == "--selftest-record") {
        Some(SelftestMode::Record)
    } else if args.iter().any(|a| a == "--selftest-stream") {
        Some(SelftestMode::Stream)
    } else if args.iter().any(|a| a == "--selftest-ui") {
        Some(SelftestMode::Ui)
    } else {
        None
    };

    if selftest_mode.is_some() {
        attach_parent_console();
    }

    init_logging(selftest_mode.is_some());

    if let Some(mode) = selftest_mode {
        let res = run_selftest(mode);
        let _ = io::Write::flush(&mut io::stdout());
        return res;
    }

    let Some(_instance_guard) =
        SingleInstanceGuard::acquire("Local\\ZLiveStudioSingleInstance", WINDOW_TITLE)
    else {
        return Ok(());
    };

    info!("Starting ZLive Studio v{}", env!("CARGO_PKG_VERSION"));
    let event_loop = EventLoop::new().context("creating winit event loop")?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = ZLiveApp::new()?;
    event_loop
        .run_app(&mut app)
        .context("running ZLive application")?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelftestMode {
    Compositor,
    Record,
    Stream,
    Ui,
}

/// Hardware & zero-copy pipeline verification suite runnable on the user's real machine.
fn run_selftest(mode: SelftestMode) -> Result<()> {
    println!("=== ZLive Clean-Room Selftest ===");
    let adapters = enumerate_adapters()?;
    println!("DXGI Adapters detected ({}):", adapters.len());
    for a in &adapters {
        println!(
            "  [{}] {} | VRAM: {} MB | software={}",
            a.index, a.name, a.dedicated_vram_mb, a.is_software
        );
    }

    let gpu = GpuContext::new(None)?;
    println!(
        "Selected GPU: {} ({} MB VRAM)",
        gpu.adapter_info().name,
        gpu.adapter_info().dedicated_vram_mb
    );

    let mut captures = CaptureManager::new();
    println!("Displays detected ({}):", captures.displays().len());
    for d in captures.displays() {
        println!("  {} -> {} ({}x{})", d.device_name, d.label, d.width, d.height);
    }

    let (dev, label) = captures.primary_display();
    let cfg = StudioConfig::default_studio(dev, label);
    let active_layers = cfg
        .active_scene()
        .map(|s| s.layers.clone())
        .unwrap_or_default();

    let mut compositor = Compositor::new(&gpu)?;
    let _painter = EguiD3D11Painter::new(&gpu)?;
    let nv12_conv = Nv12Converter::new(&gpu)?;
    let nv12_h = [
        Nv12Surface::new(gpu.device(), HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?,
        Nv12Surface::new(gpu.device(), HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?,
        Nv12Surface::new(gpu.device(), HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?,
        Nv12Surface::new(gpu.device(), HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?,
    ];
    let nv12_v = [
        Nv12Surface::new(gpu.device(), VERTICAL_WIDTH, VERTICAL_HEIGHT)?,
        Nv12Surface::new(gpu.device(), VERTICAL_WIDTH, VERTICAL_HEIGHT)?,
        Nv12Surface::new(gpu.device(), VERTICAL_WIDTH, VERTICAL_HEIGHT)?,
        Nv12Surface::new(gpu.device(), VERTICAL_WIDTH, VERTICAL_HEIGHT)?,
    ];

    let warmup_start = Instant::now();
    let mut live_srv_ready = false;
    while warmup_start.elapsed() < Duration::from_millis(1200) {
        captures.sync_and_poll(&gpu, &active_layers);
        if active_layers
            .iter()
            .any(|l| captures.resolve_layer_texture(&l.kind).0.is_some())
        {
            live_srv_ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    println!("WGC zero-copy VRAM capture live: {live_srv_ready}");

    match mode {
        SelftestMode::Record => {
            let args: Vec<String> = std::env::args().collect();
            let keep_mp4 = args
                .windows(2)
                .find(|w| w[0] == "--keep-mp4")
                .map(|w| std::path::PathBuf::from(&w[1]));

            let audio = Arc::new(AudioEngine::start(cfg.audio_channels.clone()));
            let mut engine_gpu = Arc::new(gpu);
            let ui_gpu = GpuContext::new(Some(engine_gpu.adapter_info().luid))?;
            let shared = compositor.shared_handles()?;
            let _shared_h = ui_gpu.open_shared_bgra_srv(shared.0)?;
            let _shared_v = ui_gpu.open_shared_bgra_srv(shared.1)?;

            drop(captures);
            let mut rec_cfg = cfg.clone();
            rec_cfg.game_mode = true; // Simulate real gameplay recording with Vertical skipped
            rec_cfg.record_profile.output_dir =
                std::env::temp_dir().to_string_lossy().into_owned();
            let engine = VideoEngineHandle::spawn(
                Arc::clone(&engine_gpu),
                compositor,
                nv12_conv,
                nv12_h,
                nv12_v,
                Arc::clone(&audio),
                &rec_cfg,
            );
            std::thread::sleep(Duration::from_millis(300));
            engine.send(EngineCommand::ToggleRecording {
                config: Box::new(rec_cfg),
            });
            std::thread::sleep(Duration::from_millis(4500));
            let snap_mid = engine.snapshot();
            engine.send(EngineCommand::StopRecording);
            std::thread::sleep(Duration::from_millis(350));
            let rec_file = snap_mid.recording_stats.path.clone();
            let frames_written = snap_mid.recording_stats.video_frames;
            drop(engine);
            let _keep = Arc::get_mut(&mut engine_gpu);

            let recorded_path =
                rec_file.ok_or_else(|| anyhow!("selftest recording path missing"))?;
            let file_bytes = std::fs::metadata(&recorded_path)
                .map(|m| m.len())
                .unwrap_or(0);
            let raw = std::fs::read(&recorded_path)?;
            assert!(
                raw.windows(4).any(|w| w == b"stss"),
                "Hybrid MP4 must contain standard stss keyframe seek table on clean finish"
            );
            assert!(
                raw.windows(4).any(|w| w == b"co64"),
                "Hybrid MP4 must contain 64-bit co64 chunk offset table"
            );
            assert!(
                raw.windows(4).any(|w| w == b"colr"),
                "MP4 must contain BT.709 colr box"
            );
            assert_eq!(
                snap_mid.telemetry.dropped_frames, 0,
                "expected 0 dropped frames during recording"
            );
            println!(
                "Real VideoEngineHandle 4.5s Hybrid MP4 True-CFR recording -> {} ({file_bytes} bytes, ~{frames_written} video frames, stss=true, co64=true, colr=true, fps={:.1}, gpu={:.2}ms, drop={})",
                recorded_path.display(),
                snap_mid.telemetry.compositor_fps,
                snap_mid.telemetry.gpu_frame_ms,
                snap_mid.telemetry.dropped_frames
            );
            assert!(
                file_bytes > 50_000,
                "recorded MP4 unexpectedly tiny ({file_bytes} bytes)"
            );
            if let Some(dest) = keep_mp4 {
                if let Some(parent) = dest.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                std::fs::copy(&recorded_path, &dest)?;
                println!("Kept proof MP4 at: {}", dest.display());
            }
            let _ = std::fs::remove_file(&recorded_path);
        }
        SelftestMode::Stream => {
            let server = MockRtmpServer::start()?;
            let url = server.rtmp_url("live");
            let audio = Arc::new(AudioEngine::start(cfg.audio_channels.clone()));
            let engine_gpu = Arc::new(gpu);
            drop(captures);

            let mut stream_cfg = cfg.clone();
            stream_cfg.record_profile.mode = RecordMode::SharedStreamEco;
            stream_cfg.record_profile.output_dir =
                std::env::temp_dir().to_string_lossy().into_owned();
            stream_cfg.destinations = vec![
                DestinationConfig {
                    id: "selftest-h".to_string(),
                    name: "Local 16:9".to_string(),
                    platform: PlatformKind::Custom,
                    canvas: CanvasKind::Horizontal,
                    enabled: true,
                    server_url: url.clone(),
                    stream_key: "selftest_horizontal".to_string(),
                    chat_channel: String::new(),
                    twitch_bandwidth_test: false,
                },
                DestinationConfig {
                    id: "selftest-v".to_string(),
                    name: "Local 9:16".to_string(),
                    platform: PlatformKind::Custom,
                    canvas: CanvasKind::Vertical,
                    enabled: true,
                    server_url: url,
                    stream_key: "selftest_vertical".to_string(),
                    chat_channel: String::new(),
                    twitch_bandwidth_test: false,
                },
            ];

            let engine = VideoEngineHandle::spawn(
                Arc::clone(&engine_gpu),
                compositor,
                nv12_conv,
                nv12_h,
                nv12_v,
                Arc::clone(&audio),
                &stream_cfg,
            );
            std::thread::sleep(Duration::from_millis(300));
            engine.send(EngineCommand::ToggleStreaming {
                config: Box::new(stream_cfg.clone()),
            });
            std::thread::sleep(Duration::from_millis(1200));
            // Also start Shared Eco recording alongside dual 16:9 + 9:16 stream (should stay at 2 NVENC sessions!)
            engine.send(EngineCommand::ToggleRecording {
                config: Box::new(stream_cfg),
            });
            std::thread::sleep(Duration::from_millis(1000));

            let snap_live = engine.snapshot();
            assert_eq!(
                snap_live.stream_stats.live_count, 2,
                "expected 2 live RTMP streams (16:9 + 9:16)"
            );
            assert_eq!(
                snap_live.telemetry.active_nvenc_sessions, 2,
                "Shared Eco recording must reuse Horizontal NVENC session (expected 2 total sessions, got {})",
                snap_live.telemetry.active_nvenc_sessions
            );

            // Force drop all RTMP sockets and confirm automatic reconnection!
            server.drop_all_clients();
            let recon_deadline = Instant::now() + Duration::from_secs(4);
            let mut reconnected = false;
            while Instant::now() < recon_deadline {
                if server.snapshot().total_connections >= 4
                    && engine.snapshot().stream_stats.live_count == 2
                {
                    reconnected = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(reconnected, "dual RTMP streams must auto-reconnect after drop");

            let rec_file = engine.snapshot().recording_stats.path.clone();
            engine.send(EngineCommand::StopStreaming);
            std::thread::sleep(Duration::from_millis(400));
            engine.send(EngineCommand::StopRecording);
            std::thread::sleep(Duration::from_millis(300));
            drop(engine);

            let srv_snap = server.snapshot();
            println!(
                "Dual 16:9 + 9:16 Hardware Multistream + Eco Rec -> conns={}, video_pkts={}, audio_pkts={}, pings={}, kbps={} | fps={:.1}",
                srv_snap.total_connections,
                srv_snap.video_packets,
                srv_snap.audio_packets,
                srv_snap.ping_responses,
                snap_live.stream_stats.total_kbps,
                snap_live.telemetry.compositor_fps
            );
            assert!(srv_snap.video_packets >= 100, "expected >= 100 RTMP video packets");
            assert!(srv_snap.audio_packets >= 40, "expected >= 40 RTMP audio packets");
            assert!(srv_snap.ping_responses >= 2, "expected RTMP PingResponse replies");
            if let Some(p) = rec_file {
                let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                println!("Simultaneous Eco recording after stream handover: {} ({sz} bytes)", p.display());
                assert!(sz > 20_000, "Eco recording too small ({sz} bytes)");
                let _ = std::fs::remove_file(p);
            }
        }
        SelftestMode::Ui => {
            let args: Vec<String> = std::env::args().collect();
            let out_dir = args
                .windows(2)
                .find(|w| w[0] == "--out-dir")
                .map(|w| std::path::PathBuf::from(&w[1]))
                .unwrap_or_else(std::env::temp_dir);
            std::fs::create_dir_all(&out_dir)?;

            // Populate real WGC textures into the dual compositor
            for _ in 0..5 {
                captures.sync_and_poll(&gpu, &active_layers);
                composite_scene(&gpu, &mut compositor, &captures, &active_layers, true);
                std::thread::sleep(Duration::from_millis(16));
            }

            let offscreen = OffscreenRenderTarget::new(&gpu, 1600, 900)?;
            let mut painter = EguiD3D11Painter::new(&gpu)?;
            let shared = compositor.shared_handles()?;
            let h_srv = gpu.open_shared_bgra_srv(shared.0)?;
            let v_srv = gpu.open_shared_bgra_srv(shared.1)?;
            painter.register_user_texture(0, h_srv);
            painter.register_user_texture(1, v_srv);

            let egui_ctx = egui::Context::default();
            theme::apply_studio_theme(&egui_ctx);

            let audio = AudioEngine::start(cfg.audio_channels.clone());
            let mut ui_cfg = cfg.clone();
            let mut history = UndoStack::new(32);
            let mut ui_state = StudioUiState::from_config(&ui_cfg);
            let displays = captures.displays().to_vec();
            let windows = captures.windows().to_vec();
            let layer_sizes = std::collections::HashMap::new();
            let offline_layer_ids = std::collections::HashSet::new();
            let rec_stats = zlive_encode::RecordingStats::default();
            let stream_stats = zlive_stream::StreamStats::default();
            let telem = zlive_core::EngineTelemetry {
                gpu_name: gpu.adapter_info().name.clone(),
                gpu_vram_mb: gpu.adapter_info().dedicated_vram_mb,
                compositor_fps: 60.0,
                gpu_frame_ms: 0.24,
                process_ram_mb: query_process_ram_mb(),
                ..Default::default()
            };

            let sim_time = std::cell::Cell::new(0.0f64);
            let render_frame = |painter: &mut EguiD3D11Painter,
                                    ui_state: &mut StudioUiState,
                                    ui_cfg: &mut StudioConfig,
                                    history: &mut UndoStack<StudioConfig>,
                                    events: Vec<egui::Event>,
                                    save_path: Option<&std::path::Path>|
             -> Result<()> {
                let t = sim_time.get() + 0.25;
                sim_time.set(t);
                let raw_input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::Vec2::new(1600.0, 900.0),
                    )),
                    time: Some(t),
                    events,
                    ..Default::default()
                };
                let replay_stats = zlive_encode::ReplayBufferStats::default();
                let mut chat_mgr = zlive_chat::ChatManager::new();
                let mut full_output = egui_ctx.run_ui(raw_input, |ui| {
                    let _ = ui_state.render(
                        ui,
                        ui_cfg,
                        history,
                        &displays,
                        &windows,
                        &[],
                        &[],
                        &layer_sizes,
                        &offline_layer_ids,
                        &audio,
                        &[],
                        &[],
                        &rec_stats,
                        &replay_stats,
                        &stream_stats,
                        &telem,
                        &mut chat_mgr,
                    );
                });
                let primitives = egui_ctx
                    .tessellate(full_output.shapes, full_output.pixels_per_point);
                offscreen.begin_frame(&gpu, theme::CLEAR_COLOR_RGBA);
                painter.paint(
                    &gpu,
                    offscreen.size(),
                    1.0,
                    &primitives,
                    &mut full_output.textures_delta,
                );
                gpu.flush();
                if let Some(p) = save_path {
                    let rgba = offscreen.readback_rgba(&gpu)?;
                    let img = image::RgbaImage::from_raw(1600, 900, rgba)
                        .ok_or_else(|| anyhow!("failed constructing RgbaImage"))?;
                    img.save(p)?;
                    println!("Saved UI proof screenshot: {}", p.display());
                }
                Ok(())
            };

            // Proof 1: Default Meld x OBS Obsidian Crimson 2.0 layout (single X, calm red scarcity, precision faders)
            for _ in 0..3 {
                render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![], None)?;
            }
            render_frame(
                &mut painter,
                &mut ui_state,
                &mut ui_cfg,
                &mut history,
                vec![],
                Some(&out_dir.join("proof_1_meld_obs_default.png")),
            )?;

            // Proof 2: Layer selected on canvas (crimson handles, active Inspector drawer)
            if let Some(first_layer) = ui_cfg
                .active_scene()
                .and_then(|s| s.layers.last())
                .map(|l| l.id.clone())
            {
                ui_state.selected_layer_id = Some(first_layer);
                ui_state.inspector_open = true;
            }
            for _ in 0..2 {
                render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![], None)?;
            }
            render_frame(
                &mut painter,
                &mut ui_state,
                &mut ui_cfg,
                &mut history,
                vec![],
                Some(&out_dir.join("proof_2_canvas_selected_and_inspector.png")),
            )?;

            // Proof 3: Active LIVE (2 destinations) + Recording + OBS 31 Vertical Console Audio Mixer
            ui_state.audio_mixer_vertical = true;
            let mut live_cfg = ui_cfg.clone();
            let mut live_dests = Vec::new();
            for (i, d) in live_cfg.destinations.iter_mut().enumerate() {
                if i < 2 {
                    d.enabled = true;
                    d.stream_key = "selftest_key".to_string();
                    live_dests.push(zlive_stream::DestinationRuntimeStats {
                        id: d.id.clone(),
                        name: d.name.clone(),
                        canvas: d.canvas,
                        state: zlive_stream::DestinationConnectionState::Live,
                        bitrate_kbps: if i == 0 { 6000 } else { 4500 },
                        dropped_frames: 0,
                        rtt_ms: if i == 0 { 24 } else { 31 },
                        queued_video_frames: 0,
                        uptime_secs: 862.0,
                        reconnect_attempts: 0,
                        next_retry_secs: 0.0,
                        last_error: None,
                    });
                }
            }
            let live_rec_stats = zlive_encode::RecordingStats {
                active: true,
                elapsed_secs: 862.0,
                bytes_written: 883_425_280,
                video_frames: 51_720,
                ..Default::default()
            };
            let live_stream_stats = zlive_stream::StreamStats {
                active: true,
                elapsed_secs: 862.0,
                live_count: 2,
                total_count: 2,
                total_kbps: 10500,
                total_dropped_frames: 0,
                max_rtt_ms: 31,
                max_queued_video_frames: 0,
                destinations: live_dests,
            };
            let live_telem = zlive_core::EngineTelemetry {
                active_nvenc_sessions: 3,
                stream_kbps: 10500,
                ..telem.clone()
            };
            for frame_i in 0..2 {
                let t = sim_time.get() + 0.25;
                sim_time.set(t);
                let raw_input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::Vec2::new(1600.0, 900.0),
                    )),
                    time: Some(t),
                    events: vec![],
                    ..Default::default()
                };
                let live_replay_stats = zlive_encode::ReplayBufferStats {
                    active: true,
                    target_secs: 30,
                    buffered_secs: 30.0,
                    ram_bytes: 84 * 1024 * 1024,
                    saving: false,
                    clips_saved: 1,
                    last_clip_path: None,
                    last_clip_summary: Some("Clip guardado · 30s · 84.2 MB".to_string()),
                    last_error: None,
                };
                let mut live_chat_mgr = zlive_chat::ChatManager::new();
                let mut full_output = egui_ctx.run_ui(raw_input, |ui| {
                    let _ = ui_state.render(
                        ui,
                        &mut live_cfg,
                        &mut history,
                        &displays,
                        &windows,
                        &[],
                        &[],
                        &layer_sizes,
                        &offline_layer_ids,
                        &audio,
                        &[],
                        &[],
                        &live_rec_stats,
                        &live_replay_stats,
                        &live_stream_stats,
                        &live_telem,
                        &mut live_chat_mgr,
                    );
                });
                let primitives = egui_ctx
                    .tessellate(full_output.shapes, full_output.pixels_per_point);
                offscreen.begin_frame(&gpu, theme::CLEAR_COLOR_RGBA);
                painter.paint(
                    &gpu,
                    offscreen.size(),
                    1.0,
                    &primitives,
                    &mut full_output.textures_delta,
                );
                gpu.flush();
                if frame_i == 1 {
                    let rgba = offscreen.readback_rgba(&gpu)?;
                    let img = image::RgbaImage::from_raw(1600, 900, rgba)
                        .ok_or_else(|| anyhow!("failed constructing RgbaImage"))?;
                    let p = out_dir.join("proof_3_live_and_vertical_mixer.png");
                    img.save(&p)?;
                    println!("Saved UI proof screenshot: {}", p.display());
                }
            }
            ui_state.audio_mixer_vertical = false;

            // Proof 4: Tabbed Ajustes de ZLive modal (Stream tab active, zero cutoff)
            ui_state.dock_state = dock::default_dock_state();
            ui_state.show_settings = true;
            ui_state.settings_tab = studio_ui::SettingsTab::Stream;
            for _ in 0..2 {
                render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![], None)?;
            }
            render_frame(
                &mut painter,
                &mut ui_state,
                &mut ui_cfg,
                &mut history,
                vec![],
                Some(&out_dir.join("proof_4_settings_modal_tabs.png")),
            )?;
            ui_state.show_settings = false;

            // Proof 6: Meld-style floating Add Source popover anchored next to Fuentes '+'
            ui_state.show_add_source_modal = true;
            for _ in 0..2 {
                render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![], None)?;
            }
            render_frame(
                &mut painter,
                &mut ui_state,
                &mut ui_cfg,
                &mut history,
                vec![],
                Some(&out_dir.join("proof_6_add_source_popover.png")),
            )?;
            ui_state.show_add_source_modal = false;

            // Proof 5: Drag left separator wider + undock Escenas as a floating window
            for _ in 0..2 {
                render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![], None)?;
            }
            let scenes_r = ui_state.last_pane_rects[&dock::StudioPane::Scenes];
            let vp_r = ui_state.last_pane_rects[&dock::StudioPane::Viewport];
            let sep_x = (scenes_r.right() + vp_r.left()) * 0.5;
            let sep_y = scenes_r.center().y;
            let ptr = egui::Event::PointerMoved;
            let btn = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![ptr(egui::pos2(sep_x, sep_y))], None)?;
            render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![btn(egui::pos2(sep_x, sep_y), true)], None)?;
            render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![ptr(egui::pos2(sep_x + 60.0, sep_y))], None)?;
            render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![ptr(egui::pos2(sep_x + 120.0, sep_y))], None)?;
            render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![btn(egui::pos2(sep_x + 120.0, sep_y), false)], None)?;
            render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![], None)?;

            dock::float_pane(
                &mut ui_state.dock_state,
                dock::StudioPane::Scenes,
                egui::Rect::from_min_size(egui::pos2(440.0, 120.0), egui::vec2(290.0, 260.0)),
            );
            for _ in 0..3 {
                render_frame(&mut painter, &mut ui_state, &mut ui_cfg, &mut history, vec![], None)?;
            }
            render_frame(
                &mut painter,
                &mut ui_state,
                &mut ui_cfg,
                &mut history,
                vec![],
                Some(&out_dir.join("proof_5_floating_dock_resized.png")),
            )?;

            drop(audio);
        }
        SelftestMode::Compositor => {
            let frames = 120u32;
            let bench_start = Instant::now();
            for _ in 0..frames {
                captures.sync_and_poll(&gpu, &active_layers);
                composite_scene(&gpu, &mut compositor, &captures, &active_layers, true);
            }
            let avg_ms = bench_start.elapsed().as_secs_f64() * 1000.0 / frames as f64;
            println!(
                "Dual-canvas HLSL compositor ({frames} frames, 1920x1080 + 1080x1920): avg {:.3} ms/frame",
                avg_ms
            );
        }
    }

    println!("Process Working Set RAM: {:.1} MB", query_process_ram_mb());
    println!("=== Selftest PASSED ===");
    Ok(())
}

struct GpuSurfaceState {
    window: Arc<Window>,
    swap_chain: SwapChainPresenter,
    egui_state: egui_winit::State,
    egui_ctx: egui::Context,
    painter: EguiD3D11Painter,
    preview_h: zlive_gpu::SharedPreviewTexture,
    preview_v: zlive_gpu::SharedPreviewTexture,
}

struct ZLiveApp {
    ui_gpu: Arc<GpuContext>,
    shared_handles: (usize, usize),
    engine: VideoEngineHandle,
    audio_engine: Arc<AudioEngine>,
    hotkeys: GlobalHotkeyManager,
    audio_apps: Vec<AudioAppInfo>,
    microphones: Vec<AudioDeviceInfo>,
    audio_apps_tx: mpsc::Sender<Vec<AudioAppInfo>>,
    audio_apps_rx: mpsc::Receiver<Vec<AudioAppInfo>>,
    audio_apps_refreshing: Arc<AtomicBool>,
    microphones_tx: mpsc::Sender<Vec<AudioDeviceInfo>>,
    microphones_rx: mpsc::Receiver<Vec<AudioDeviceInfo>>,
    microphones_refreshing: Arc<AtomicBool>,
    config_save_tx: Option<mpsc::Sender<StudioConfig>>,
    config_save_join: Option<JoinHandle<()>>,
    config: StudioConfig,
    history: UndoStack<StudioConfig>,
    ui_state: StudioUiState,
    last_seen_banner_seq: u64,
    surface: Option<GpuSurfaceState>,
    last_ui_tick: Instant,
    config_dirty_since: Option<Instant>,
    window_focused: bool,
    window_minimized: bool,
    force_exit: bool,
    mcp_state: Arc<RwLock<McpStateSnapshot>>,
    mcp_action_tx: mpsc::Sender<McpAction>,
    mcp_action_rx: mpsc::Receiver<McpAction>,
    mcp_server: Option<McpServerHandle>,
    obs_ws_server: Option<ObsWsServerHandle>,
    last_mcp_sync: Instant,
    chat_manager: zlive_chat::ChatManager,
    last_tts_spoken_at: Option<Instant>,
}

impl ZLiveApp {
    fn new() -> Result<Self> {
        let displays = enumerate_displays();
        let (dev, label) = if let Some(d) = displays.first() {
            (d.device_name.as_str(), d.label.as_str())
        } else {
            (r"\\.\DISPLAY1", "Monitor 1 (1920x1080)")
        };
        let config = load_or_default(dev, label);

        // Separate D3D11 devices on the SAME RTX 2060 adapter:
        // - `engine_gpu` runs WGC + Compositor + NV12 + NVENC completely lock-free.
        // - `ui_gpu` runs egui + SwapChain and reads Compositor textures via DXGI shared VRAM handles.
        let engine_gpu = Arc::new(GpuContext::new(config.preferred_gpu_luid)?);
        let ui_gpu = Arc::new(GpuContext::new(Some(engine_gpu.adapter_info().luid))?);

        let compositor = Compositor::new(&engine_gpu)?;
        let shared_handles = compositor.shared_handles()?;
        let nv12_conv = Nv12Converter::new(&engine_gpu)?;
        let nv12_h = [
            Nv12Surface::new(engine_gpu.device(), HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?,
            Nv12Surface::new(engine_gpu.device(), HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?,
            Nv12Surface::new(engine_gpu.device(), HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?,
            Nv12Surface::new(engine_gpu.device(), HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?,
        ];
        let nv12_v = [
            Nv12Surface::new(engine_gpu.device(), VERTICAL_WIDTH, VERTICAL_HEIGHT)?,
            Nv12Surface::new(engine_gpu.device(), VERTICAL_WIDTH, VERTICAL_HEIGHT)?,
            Nv12Surface::new(engine_gpu.device(), VERTICAL_WIDTH, VERTICAL_HEIGHT)?,
            Nv12Surface::new(engine_gpu.device(), VERTICAL_WIDTH, VERTICAL_HEIGHT)?,
        ];

        let audio_engine = Arc::new(AudioEngine::start(config.audio_channels.clone()));
        let hotkeys = GlobalHotkeyManager::start(config.hotkeys.clone());
        let audio_apps = enumerate_audio_apps();
        let microphones = enumerate_microphones();
        let (audio_apps_tx, audio_apps_rx) = mpsc::channel();
        let (microphones_tx, microphones_rx) = mpsc::channel();
        let (config_save_tx, config_save_rx) = mpsc::channel::<StudioConfig>();
        let config_save_join = thread::Builder::new()
            .name("zlive-cfg-save".to_string())
            .spawn(move || {
                while let Ok(mut latest) = config_save_rx.recv() {
                    // Coalesce burst edits into a single atomic disk write.
                    while let Ok(newer) = config_save_rx.try_recv() {
                        latest = newer;
                    }
                    if let Err(err) = save_atomic(&latest) {
                        warn!("Auto-saving studio config failed: {err:#}");
                    }
                }
            })
            .ok();

        let engine = VideoEngineHandle::spawn(
            engine_gpu,
            compositor,
            nv12_conv,
            nv12_h,
            nv12_v,
            Arc::clone(&audio_engine),
            &config,
        );

        let mcp_state = Arc::new(RwLock::new(McpStateSnapshot {
            logs_dir: Some(logs_dir()),
            ..Default::default()
        }));
        let (mcp_action_tx, mcp_action_rx) = mpsc::channel();

        let mut ui_state = StudioUiState::from_config(&config);
        ui_state.tts_voices = enumerate_windows_voices();
        let mut app = Self {
            ui_gpu,
            shared_handles,
            engine,
            audio_engine,
            hotkeys,
            audio_apps,
            microphones,
            audio_apps_tx,
            audio_apps_rx,
            audio_apps_refreshing: Arc::new(AtomicBool::new(false)),
            microphones_tx,
            microphones_rx,
            microphones_refreshing: Arc::new(AtomicBool::new(false)),
            config_save_tx: Some(config_save_tx),
            config_save_join,
            ui_state,
            last_seen_banner_seq: 0,
            config,
            history: UndoStack::new(64),
            surface: None,
            last_ui_tick: Instant::now(),
            config_dirty_since: None,
            window_focused: true,
            window_minimized: false,
            force_exit: false,
            mcp_state,
            mcp_action_tx,
            mcp_action_rx,
            mcp_server: None,
            obs_ws_server: None,
            last_mcp_sync: Instant::now(),
            chat_manager: zlive_chat::ChatManager::new(),
            last_tts_spoken_at: None,
        };
        app.sync_mcp_server();
        app.sync_mcp_state();
        Ok(app)
    }

    fn init_surface(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let mut attrs = WindowAttributes::default()
            .with_title(WINDOW_TITLE)
            .with_min_inner_size(LogicalSize::new(1080.0, 680.0));

        if let Some(icon) = load_window_icon() {
            attrs = attrs.with_window_icon(Some(icon));
        }

        if let Some(ws) = self.config.window_state {
            let w = ws.width.clamp(1080, 3840) as f64;
            let h = ws.height.clamp(680, 2160) as f64;
            attrs = attrs.with_inner_size(LogicalSize::new(w, h));
            if let (Some(x), Some(y)) = (ws.x, ws.y)
                && (-3200..=7680).contains(&x)
                && (-1800..=4320).contains(&y)
            {
                attrs = attrs.with_position(PhysicalPosition::new(x, y));
            }
            if ws.maximized {
                attrs = attrs.with_maximized(true);
            }
        } else {
            attrs = attrs.with_inner_size(LogicalSize::new(1440.0, 860.0));
        }

        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .context("creating main ZLive window")?,
        );

        let handle = window
            .window_handle()
            .context("querying raw window handle")?;
        let hwnd_raw = match handle.as_raw() {
            RawWindowHandle::Win32(h) => h.hwnd.get(),
            _ => return Err(anyhow!("expected Win32 HWND")),
        };

        let size = window.inner_size();
        let swap_chain = SwapChainPresenter::new_from_hwnd_raw(
            &self.ui_gpu,
            hwnd_raw,
            size.width.max(1),
            size.height.max(1),
        )?;

        let mut painter = EguiD3D11Painter::new(&self.ui_gpu)?;
        let preview_h = self.ui_gpu.open_shared_preview(self.shared_handles.0)?;
        let preview_v = self.ui_gpu.open_shared_preview(self.shared_handles.1)?;
        painter.register_user_texture(0, preview_h.srv().clone());
        painter.register_user_texture(1, preview_v.srv().clone());

        let egui_ctx = egui::Context::default();
        theme::apply_studio_theme(&egui_ctx);
        let viewport_id = egui_ctx.viewport_id();
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            viewport_id,
            &*window,
            Some(window.scale_factor() as f32),
            None,
            Some(8192),
        );

        self.surface = Some(GpuSurfaceState {
            window,
            swap_chain,
            egui_state,
            egui_ctx,
            painter,
            preview_h,
            preview_v,
        });
        Ok(())
    }

    fn ui_interval(&self) -> Duration {
        if self.config.game_mode {
            Duration::from_millis(125) // ~8 Hz in Game Mode
        } else {
            Duration::from_millis(16) // 60 Hz while visible
        }
    }

    fn render_ui_frame(&mut self) {
        self.last_ui_tick = Instant::now();
        self.process_global_hotkeys();
        self.poll_async_audio_refreshes();
        let snap = self.engine.snapshot();
        if snap.status_banner_seq != self.last_seen_banner_seq {
            self.last_seen_banner_seq = snap.status_banner_seq;
            if let Some(msg) = &snap.status_banner {
                let tone = if msg.starts_with("Guardado:") || msg.contains("guardado") {
                    studio_ui::ToastTone::Success
                } else {
                    studio_ui::ToastTone::Info
                };
                self.ui_state.push_toast(msg.clone(), tone, false);
            }
        }

        self.chat_manager.sync_destinations(&self.config.destinations);
        let mut new_chat_msgs = Vec::new();
        self.chat_manager
            .poll_events_into(self.config.chat_sidebar_open, &mut new_chat_msgs);
        for msg in &new_chat_msgs {
            self.maybe_speak_chat_message(msg);
        }

        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        let raw_input = surface.egui_state.take_egui_input(&surface.window);
        let mut signals = studio_ui::UiSignals::default();

        let mut full_output = surface.egui_ctx.run_ui(raw_input, |ui| {
            signals = self.ui_state.render(
                ui,
                &mut self.config,
                &mut self.history,
                &snap.displays,
                &snap.windows,
                &snap.webcams,
                &snap.spouts,
                &snap.layer_sizes,
                &snap.offline_layer_ids,
                &self.audio_engine,
                &self.audio_apps,
                &self.microphones,
                &snap.recording_stats,
                &snap.replay_stats,
                &snap.stream_stats,
                &snap.telemetry,
                &mut self.chat_manager,
            );
        });

        surface
            .egui_state
            .handle_platform_output(&surface.window, full_output.platform_output);

        let primitives = surface
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        let screen_size = surface.swap_chain.size();
        surface.preview_h.sync(&self.ui_gpu);
        surface.preview_v.sync(&self.ui_gpu);
        surface
            .swap_chain
            .begin_frame(&self.ui_gpu, theme::CLEAR_COLOR_RGBA);
        surface.painter.paint(
            &self.ui_gpu,
            screen_size,
            full_output.pixels_per_point,
            &primitives,
            &mut full_output.textures_delta,
        );
        surface.swap_chain.present(!self.config.game_mode);

        self.apply_ui_signals(signals);
    }

    fn process_global_hotkeys(&mut self) {
        let events = self.hotkeys.poll_events();
        if events.is_empty() {
            return;
        }
        let sound = self.config.hotkeys.sound_feedback;
        for action in events {
            match action {
                HotkeyAction::SaveClip => {
                    self.engine.send(EngineCommand::SaveReplayClip {
                        output_dir: self.config.record_profile.output_dir.clone(),
                    });
                    if sound {
                        play_hotkey_cue(true);
                    }
                }
                HotkeyAction::ToggleMuteMic => {
                    if let Some(mic) = self
                        .config
                        .audio_channels
                        .iter_mut()
                        .find(|c| matches!(c.kind, AudioSourceKind::Microphone { .. }))
                    {
                        mic.muted = !mic.muted;
                        let muted_now = mic.muted;
                        self.audio_engine.update_channels(&self.config.audio_channels);
                        self.config_dirty_since = Some(Instant::now());
                        self.ui_state.push_toast(
                            if muted_now {
                                "Micrófono silenciado (atajo)"
                            } else {
                                "Micrófono activado (atajo)"
                            },
                            if muted_now {
                                studio_ui::ToastTone::Warning
                            } else {
                                studio_ui::ToastTone::Success
                            },
                            false,
                        );
                        if sound {
                            play_hotkey_cue(!muted_now);
                        }
                    }
                }
                HotkeyAction::ToggleRecording => {
                    self.engine.send(EngineCommand::ToggleRecording {
                        config: Box::new(self.config.clone()),
                    });
                    if sound {
                        play_hotkey_cue(true);
                    }
                }
                HotkeyAction::ToggleStreaming => {
                    self.engine.send(EngineCommand::ToggleStreaming {
                        config: Box::new(self.config.clone()),
                    });
                }
                HotkeyAction::NextScene => {
                    if self.config.scenes.len() >= 2 {
                        let cur_idx = self
                            .config
                            .scenes
                            .iter()
                            .position(|s| s.id == self.config.active_scene_id)
                            .unwrap_or(0);
                        let next_idx = (cur_idx + 1) % self.config.scenes.len();
                        let next_id = self.config.scenes[next_idx].id.clone();
                        let next_name = self.config.scenes[next_idx].name.clone();
                        self.config.active_scene_id = next_id;
                        let layers = self.config.scenes[next_idx].layers.clone();
                        self.engine.send(EngineCommand::TriggerFade {
                            duration_ms: self.config.transition_ms,
                        });
                        self.engine.send(EngineCommand::UpdateScene {
                            layers,
                            fps: self.config.stream_profile.fps,
                            game_mode: self.config.game_mode,
                            viewport_mode: self.config.viewport_mode,
                            scale_filter: self.config.scale_filter,
                        });
                        self.config_dirty_since = Some(Instant::now());
                        self.ui_state.push_toast(
                            format!("Escena: {next_name}"),
                            studio_ui::ToastTone::Info,
                            false,
                        );
                    }
                }
                HotkeyAction::ToggleReplayBuffer => {
                    self.engine.send(EngineCommand::ToggleReplayBuffer {
                        config: Box::new(self.config.clone()),
                    });
                    if sound {
                        play_hotkey_cue(true);
                    }
                }
            }
        }
    }

    fn apply_ui_signals(&mut self, signals: studio_ui::UiSignals) {
        if signals.confirm_force_close {
            self.force_exit = true;
            self.ui_state.show_close_confirm = false;
        }
        if let Some(fade_ms) = signals.scene_switched_fade_ms {
            self.engine
                .send(EngineCommand::TriggerFade { duration_ms: fade_ms });
        }
        if signals.refresh_capture_sources {
            self.engine.send(EngineCommand::RefreshCaptures);
        }
        if signals.refresh_audio_apps {
            self.request_refresh_audio_apps();
        }
        if signals.refresh_audio_devices {
            self.request_refresh_microphones();
        }
        if signals.audio_channels_dirty {
            self.audio_engine.update_channels(&self.config.audio_channels);
        }
        if signals.hotkeys_dirty {
            self.hotkeys.update(self.config.hotkeys.clone());
        }
        if signals.toggle_recording {
            self.engine.send(EngineCommand::ToggleRecording {
                config: Box::new(self.config.clone()),
            });
        }
        if signals.toggle_replay_buffer {
            self.engine.send(EngineCommand::ToggleReplayBuffer {
                config: Box::new(self.config.clone()),
            });
        }
        if signals.save_replay_clip {
            self.engine.send(EngineCommand::SaveReplayClip {
                output_dir: self.config.record_profile.output_dir.clone(),
            });
        }
        if signals.skip_tts {
            self.audio_engine.skip_tts();
        }
        if let Some(text) = signals.test_tts {
            if self.ensure_tts_audio_channel() {
                self.audio_engine.update_channels(&self.config.audio_channels);
                self.config_dirty_since = Some(Instant::now());
            }
            self.audio_engine.speak_tts(TtsRequest {
                text,
                voice_id: self.config.tts.voice_id.clone(),
                rate: self.config.tts.rate,
            });
        }
        if signals.toggle_streaming {
            self.engine.send(EngineCommand::ToggleStreaming {
                config: Box::new(self.config.clone()),
            });
        }
        if signals.sync_stream_destinations {
            self.engine.send(EngineCommand::SyncStreamDestinations {
                destinations: self.config.destinations.clone(),
            });
        }
        if let Some(dest_id) = signals.reconnect_dest_id {
            self.engine
                .send(EngineCommand::ReconnectDestination { id: dest_id });
        }
        if signals.open_recordings_folder {
            let dir = std::path::Path::new(&self.config.record_profile.output_dir);
            let _ = std::fs::create_dir_all(dir);
            let _ = std::process::Command::new("explorer").arg(dir).spawn();
        }
        if signals.open_logs_folder {
            let dir = logs_dir();
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::process::Command::new("explorer").arg(&dir).spawn();
        }
        if signals.config_dirty {
            let layers = self
                .config
                .active_scene()
                .map(|s| s.layers.clone())
                .unwrap_or_default();
            self.engine.send(EngineCommand::UpdateScene {
                layers,
                fps: self.config.stream_profile.fps,
                game_mode: self.config.game_mode,
                viewport_mode: self.config.viewport_mode,
                scale_filter: self.config.scale_filter,
            });
            self.sync_mcp_server();
            self.sync_mcp_state();
            self.config_dirty_since = Some(Instant::now());
        }
        if let Some(since) = self.config_dirty_since
            && since.elapsed() >= Duration::from_millis(600)
        {
            if let Some(tx) = &self.config_save_tx {
                let _ = tx.send(self.config.clone());
            } else if let Err(err) = save_atomic(&self.config) {
                warn!("Auto-saving studio config failed: {err:#}");
            }
            self.config_dirty_since = None;
        }
    }

    fn request_refresh_audio_apps(&self) {
        if self
            .audio_apps_refreshing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let tx = self.audio_apps_tx.clone();
        let flag = Arc::clone(&self.audio_apps_refreshing);
        let spawned = thread::Builder::new()
            .name("zlive-audio-apps".to_string())
            .spawn(move || {
                let apps = enumerate_audio_apps();
                let _ = tx.send(apps);
                flag.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.audio_apps_refreshing.store(false, Ordering::Release);
        }
    }

    fn request_refresh_microphones(&self) {
        if self
            .microphones_refreshing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let tx = self.microphones_tx.clone();
        let flag = Arc::clone(&self.microphones_refreshing);
        let spawned = thread::Builder::new()
            .name("zlive-audio-mics".to_string())
            .spawn(move || {
                let mics = enumerate_microphones();
                let _ = tx.send(mics);
                flag.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.microphones_refreshing.store(false, Ordering::Release);
        }
    }

    fn poll_async_audio_refreshes(&mut self) -> bool {
        let mut updated = false;
        while let Ok(apps) = self.audio_apps_rx.try_recv() {
            self.audio_apps = apps;
            updated = true;
        }
        while let Ok(mics) = self.microphones_rx.try_recv() {
            self.microphones = mics;
            updated = true;
        }
        updated
    }

    fn flush_and_save_final_config(&mut self) {
        // Stop background saver cleanly first so there is zero race on `studio.json.tmp`.
        self.config_save_tx = None;
        if let Some(join) = self.config_save_join.take() {
            let _ = join.join();
        }
        if let Err(err) = save_atomic(&self.config) {
            warn!("Final config save failed: {err:#}");
        }
    }
}

impl ApplicationHandler for ZLiveApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.surface.is_none() {
            if let Err(err) = self.init_surface(event_loop) {
                error!("Fatal initializing ZLive D3D11 window: {err:#}");
                event_loop.exit();
            } else {
                info!("ZLive Studio window ready");
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if let Some(surface) = self.surface.as_mut() {
            let resp = surface.egui_state.on_window_event(&surface.window, &event);
            if resp.repaint && !matches!(event, WindowEvent::CursorMoved { .. }) {
                surface.window.request_redraw();
            }
        }

        match event {
            WindowEvent::CloseRequested => {
                self.process_global_hotkeys();
        let snap = self.engine.snapshot();
                if (snap.stream_stats.active || snap.recording_stats.active) && !self.force_exit {
                    self.ui_state.show_close_confirm = true;
                    if let Some(surface) = self.surface.as_ref() {
                        surface.window.request_redraw();
                    }
                    return;
                }
                self.capture_window_state();
                self.engine.send(EngineCommand::StopStreaming);
                self.engine.send(EngineCommand::StopRecording);
                self.flush_and_save_final_config();
                event_loop.exit();
            }
            WindowEvent::Focused(focused) => {
                self.window_focused = focused;
                self.engine.send(EngineCommand::SetWindowState {
                    focused,
                    minimized: self.window_minimized,
                });
                if focused && let Some(surface) = self.surface.as_ref() {
                    surface.window.request_redraw();
                }
            }
            WindowEvent::Moved(_) => {
                self.capture_window_state();
            }
            WindowEvent::Resized(size) => {
                self.capture_window_state();
                if size.width > 0
                    && size.height > 0
                    && let Some(surface) = self.surface.as_mut()
                {
                    let res = surface
                        .swap_chain
                        .resize(&self.ui_gpu, size.width, size.height);
                    if let Err(err) = res {
                        warn!("SwapChain resize error: {err:#}");
                    }
                    surface.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_ui_frame();
                if self.force_exit {
                    self.capture_window_state();
                    self.engine.send(EngineCommand::StopStreaming);
                    self.engine.send(EngineCommand::StopRecording);
                    self.flush_and_save_final_config();
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.force_exit {
            self.capture_window_state();
            self.engine.send(EngineCommand::StopStreaming);
            self.engine.send(EngineCommand::StopRecording);
            self.flush_and_save_final_config();
            event_loop.exit();
            return;
        }
        let now = Instant::now();
        let ui_iv = self.ui_interval();
        let minimized = self
            .surface
            .as_ref()
            .and_then(|s| s.window.is_minimized())
            .unwrap_or(false);
        if minimized != self.window_minimized {
            self.window_minimized = minimized;
            self.engine.send(EngineCommand::SetWindowState {
                focused: self.window_focused,
                minimized,
            });
        }
        let audio_updated = self.poll_async_audio_refreshes();
        if audio_updated && (self.config.mcp_enabled || self.config.obs_ws_enabled) {
            self.sync_mcp_state();
        }
        self.drain_mcp_actions();
        if (self.config.mcp_enabled || self.config.obs_ws_enabled)
            && self.last_mcp_sync.elapsed() >= Duration::from_millis(500)
        {
            self.sync_mcp_telemetry();
        }
        if !minimized
            && (audio_updated || now.duration_since(self.last_ui_tick) >= ui_iv)
            && let Some(surface) = self.surface.as_ref()
        {
            surface.window.request_redraw();
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.last_ui_tick + ui_iv));
    }
}

impl ZLiveApp {
    fn sync_mcp_server(&mut self) {
        if self.config.mcp_enabled {
            let needs_start = self
                .mcp_server
                .as_ref()
                .is_none_or(|s| s.addr().port() != self.config.mcp_port);
            if needs_start {
                self.mcp_server = None;
                match McpServerHandle::start(
                    self.config.mcp_port,
                    Arc::clone(&self.mcp_state),
                    self.mcp_action_tx.clone(),
                ) {
                    Ok(handle) => {
                        self.mcp_server = Some(handle);
                    }
                    Err(err) => {
                        warn!("Could not start local MCP server: {err:#}");
                        self.config.mcp_enabled = false;
                        self.ui_state.push_toast(
                            format!(
                                "No se pudo iniciar servidor MCP en 127.0.0.1:{}",
                                self.config.mcp_port
                            ),
                            studio_ui::ToastTone::Warning,
                            false,
                        );
                    }
                }
            }
        } else if self.mcp_server.is_some() {
            self.mcp_server = None;
        }

        if self.config.obs_ws_enabled {
            let needs_start = self
                .obs_ws_server
                .as_ref()
                .is_none_or(|s| s.addr().port() != self.config.obs_ws_port);
            if needs_start {
                self.obs_ws_server = None;
                match ObsWsServerHandle::start(
                    self.config.obs_ws_port,
                    Arc::clone(&self.mcp_state),
                    self.mcp_action_tx.clone(),
                ) {
                    Ok(handle) => {
                        self.obs_ws_server = Some(handle);
                    }
                    Err(err) => {
                        warn!("Could not start OBS WebSocket bridge: {err:#}");
                        self.config.obs_ws_enabled = false;
                        self.ui_state.push_toast(
                            format!(
                                "No se pudo iniciar puente OBS WebSocket en 127.0.0.1:{}",
                                self.config.obs_ws_port
                            ),
                            studio_ui::ToastTone::Warning,
                            false,
                        );
                    }
                }
            }
        } else if self.obs_ws_server.is_some() {
            self.obs_ws_server = None;
        }
    }

    fn sync_mcp_telemetry(&mut self) {
        self.last_mcp_sync = Instant::now();
        let snap = self.engine.snapshot();
        if let Ok(mut guard) = self.mcp_state.write() {
            guard.telemetry = McpTelemetry {
                compositor_fps: snap.telemetry.compositor_fps,
                gpu_frame_ms: snap.telemetry.gpu_frame_ms,
                process_ram_mb: snap.telemetry.process_ram_mb,
                active_nvenc_sessions: snap.telemetry.active_nvenc_sessions,
                stream_kbps: snap.telemetry.stream_kbps,
                record_kbps: snap.telemetry.record_kbps,
                dropped_frames: snap.telemetry.dropped_frames,
                gpu_name: snap.telemetry.gpu_name.clone(),
                gpu_vram_mb: snap.telemetry.gpu_vram_mb,
                recording_active: snap.recording_stats.active,
                replay_active: snap.replay_stats.active,
                stream_active: snap.stream_stats.active,
                game_mode: self.config.game_mode,
            };
        }
    }

    fn sync_mcp_state(&mut self) {
        self.last_mcp_sync = Instant::now();
        let snap = self.engine.snapshot();
        let next = McpStateSnapshot {
            telemetry: McpTelemetry {
                compositor_fps: snap.telemetry.compositor_fps,
                gpu_frame_ms: snap.telemetry.gpu_frame_ms,
                process_ram_mb: snap.telemetry.process_ram_mb,
                active_nvenc_sessions: snap.telemetry.active_nvenc_sessions,
                stream_kbps: snap.telemetry.stream_kbps,
                record_kbps: snap.telemetry.record_kbps,
                dropped_frames: snap.telemetry.dropped_frames,
                gpu_name: snap.telemetry.gpu_name.clone(),
                gpu_vram_mb: snap.telemetry.gpu_vram_mb,
                recording_active: snap.recording_stats.active,
                replay_active: snap.replay_stats.active,
                stream_active: snap.stream_stats.active,
                game_mode: self.config.game_mode,
            },
            active_scene_id: self.config.active_scene_id.clone(),
            scenes: self
                .config
                .scenes
                .iter()
                .map(|s| McpScene {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    layers: s
                        .layers
                        .iter()
                        .map(|l| McpLayer {
                            id: l.id.clone(),
                            name: l.name.clone(),
                            horizontal_visible: l.horizontal.visible,
                            vertical_visible: l.vertical.visible,
                        })
                        .collect(),
                })
                .collect(),
            audio_channels: self
                .config
                .audio_channels
                .iter()
                .map(|c| McpAudioChannel {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    gain_db: c.gain_db,
                    muted: c.muted,
                })
                .collect(),
            audio_apps: self
                .audio_apps
                .iter()
                .map(|a| McpAudioApp {
                    display_name: a.display_name.clone(),
                    exe_name: a.exe_name.clone(),
                    has_audio_session: a.has_audio_session,
                })
                .collect(),
            logs_dir: Some(logs_dir()),
        };
        if let Ok(mut guard) = self.mcp_state.write() {
            *guard = next;
        }
    }

    fn drain_mcp_actions(&mut self) {
        let mut config_dirty = false;
        let mut audio_dirty = false;
        let mut request_redraw = false;

        while let Ok(action) = self.mcp_action_rx.try_recv() {
            match action {
                McpAction::SwitchScene { scene_id_or_name } => {
                    if let Some(scene) = self.config.scenes.iter().find(|s| {
                        s.id == scene_id_or_name || s.name.eq_ignore_ascii_case(&scene_id_or_name)
                    }) {
                        self.config.active_scene_id = scene.id.clone();
                        self.engine.send(EngineCommand::TriggerFade {
                            duration_ms: self.config.transition_ms,
                        });
                        config_dirty = true;
                        request_redraw = true;
                    }
                }
                McpAction::SetLayerVisibility { layer_id, visible } => {
                    for scene in &mut self.config.scenes {
                        if let Some(layer) = scene.layers.iter_mut().find(|l| l.id == layer_id) {
                            layer.horizontal.visible = visible;
                            layer.vertical.visible = visible;
                            config_dirty = true;
                            request_redraw = true;
                            break;
                        }
                    }
                }
                McpAction::TriggerFade { duration_ms } => {
                    self.engine.send(EngineCommand::TriggerFade {
                        duration_ms: duration_ms.unwrap_or(self.config.transition_ms),
                    });
                }
                McpAction::SaveReplayClip => {
                    self.engine.send(EngineCommand::SaveReplayClip {
                        output_dir: self.config.record_profile.output_dir.clone(),
                    });
                }
                McpAction::SetGameMode { enabled } => {
                    self.config.game_mode = enabled;
                    config_dirty = true;
                    request_redraw = true;
                }
                McpAction::SetAudioChannel {
                    channel_id_or_name,
                    muted,
                    gain_db,
                } => {
                    if let Some(ch) = self.config.audio_channels.iter_mut().find(|c| {
                        c.id == channel_id_or_name
                            || c.name.eq_ignore_ascii_case(&channel_id_or_name)
                    }) {
                        if let Some(m) = muted {
                            ch.muted = m;
                        }
                        if let Some(g) = gain_db {
                            ch.gain_db = g.clamp(-60.0, 12.0);
                        }
                        audio_dirty = true;
                        config_dirty = true;
                        request_redraw = true;
                    }
                }
                McpAction::RefreshAudioApps => {
                    self.request_refresh_audio_apps();
                }
                McpAction::SpeakTts {
                    text,
                    voice_id,
                    rate,
                } => {
                    if self.ensure_tts_audio_channel() {
                        audio_dirty = true;
                        config_dirty = true;
                        request_redraw = true;
                    }
                    self.audio_engine.speak_tts(TtsRequest {
                        text,
                        voice_id: voice_id.or_else(|| self.config.tts.voice_id.clone()),
                        rate: rate.unwrap_or(self.config.tts.rate),
                    });
                }
                McpAction::SkipTts => {
                    self.audio_engine.skip_tts();
                }
            }
        }

        if audio_dirty {
            self.audio_engine.update_channels(&self.config.audio_channels);
        }
        if config_dirty {
            let layers = self
                .config
                .active_scene()
                .map(|s| s.layers.clone())
                .unwrap_or_default();
            self.engine.send(EngineCommand::UpdateScene {
                layers,
                fps: self.config.stream_profile.fps,
                game_mode: self.config.game_mode,
                viewport_mode: self.config.viewport_mode,
                scale_filter: self.config.scale_filter,
            });
            self.config_dirty_since = Some(Instant::now());
            self.sync_mcp_state();
        }
        if request_redraw && let Some(surface) = self.surface.as_ref() {
            surface.window.request_redraw();
        }
    }

    fn capture_window_state(&mut self) {
        let Some(surface) = self.surface.as_ref() else {
            return;
        };
        if surface.window.is_minimized().unwrap_or(false) {
            return;
        }
        let maximized = surface.window.is_maximized();
        let mut ws = self.config.window_state.unwrap_or(WindowState {
            width: 1440,
            height: 860,
            x: None,
            y: None,
            maximized: false,
        });
        ws.maximized = maximized;
        if !maximized {
            let logical = surface
                .window
                .inner_size()
                .to_logical::<u32>(surface.window.scale_factor());
            if logical.width >= 600 && logical.height >= 400 {
                ws.width = logical.width.clamp(1080, 3840);
                ws.height = logical.height.clamp(680, 2160);
            }
            if let Ok(pos) = surface.window.outer_position()
                && (-3200..=7680).contains(&pos.x)
                && (-1800..=4320).contains(&pos.y)
            {
                ws.x = Some(pos.x);
                ws.y = Some(pos.y);
            }
        }
        if self.config.window_state != Some(ws) {
            self.config.window_state = Some(ws);
            self.config_dirty_since = Some(Instant::now());
        }
    }

    fn ensure_tts_audio_channel(&mut self) -> bool {
        if self
            .config
            .audio_channels
            .iter()
            .any(|c| matches!(c.kind, AudioSourceKind::Tts))
        {
            return false;
        }
        self.config.audio_channels.push(AudioChannelConfig {
            id: uuid::Uuid::new_v4().to_string(),
            name: "Chat TTS".to_string(),
            kind: AudioSourceKind::Tts,
            gain_db: 0.0,
            muted: false,
            stream_enabled: true,
            record_tracks: 0b0011,
            filters: AudioFilterConfig::default(),
            monitor_cue: true,
            vod_excluded: false,
        });
        true
    }

    fn maybe_speak_chat_message(&mut self, msg: &zlive_chat::ChatMessage) {
        let tts = &self.config.tts;
        if !tts.enabled {
            return;
        }
        if tts.ignore_bots {
            let author_lc = msg.author.to_ascii_lowercase();
            if matches!(
                author_lc.as_str(),
                "nightbot" | "streamelements" | "streamlabs" | "moobot" | "fossabot" | "botrix"
            ) {
                return;
            }
        }
        let raw_text = msg.text.trim();
        if raw_text.is_empty() {
            return;
        }
        if tts.ignore_links
            && (raw_text.contains("http://") || raw_text.contains("https://"))
        {
            return;
        }

        let body = match tts.mode {
            TtsMode::AllMessages => raw_text,
            TtsMode::CommandOnly => {
                let prefix = tts.command_prefix.trim();
                if prefix.is_empty() {
                    return;
                }
                let Some(rest) = raw_text.strip_prefix(prefix) else {
                    return;
                };
                if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                    return;
                }
                let trimmed = rest.trim();
                if trimmed.is_empty() {
                    return;
                }
                trimmed
            }
        };

        if tts.cooldown_secs > 0
            && let Some(last) = self.last_tts_spoken_at
            && last.elapsed() < Duration::from_secs(tts.cooldown_secs as u64)
        {
            return;
        }

        let max_chars = tts.max_chars.clamp(40, 300);
        let clipped: String = body.chars().take(max_chars).collect();
        let spoken = if tts.read_author {
            format!("{} dice: {}", msg.author, clipped)
        } else {
            clipped
        };

        if self.ensure_tts_audio_channel() {
            self.audio_engine.update_channels(&self.config.audio_channels);
            self.config_dirty_since = Some(Instant::now());
        }
        self.last_tts_spoken_at = Some(Instant::now());
        self.audio_engine.speak_tts(TtsRequest {
            text: spoken,
            voice_id: self.config.tts.voice_id.clone(),
            rate: self.config.tts.rate,
        });
    }
}
