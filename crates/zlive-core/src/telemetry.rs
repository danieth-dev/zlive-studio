#[derive(Debug, Clone, Default)]
pub struct EngineTelemetry {
    pub gpu_name: String,
    pub gpu_vram_mb: u64,
    pub compositor_fps: f32,
    pub gpu_frame_ms: f32,
    pub preview_fps: f32,
    pub process_ram_mb: f32,
    pub dropped_frames: u64,
    pub active_nvenc_sessions: u32,
    pub stream_kbps: u32,
    pub record_kbps: u32,
    pub av1_supported: bool,
}
