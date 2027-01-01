#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
pub mod compositor;
pub mod device;
pub mod effects;
pub mod egui_painter;
pub mod hotkeys;
pub mod nv12;
pub mod platform;
pub mod tray;

pub use compositor::{Compositor, DrawLayer};
pub use device::{
    GpuAdapterInfo, GpuContext, HighResFramePacer, SharedPreviewTexture, enumerate_adapters,
    query_process_ram_mb,
};
pub use effects::EffectPipeline;
pub use egui_painter::{
    EguiD3D11Painter, OffscreenRenderTarget, SwapChainPresenter, TEXTURE_ID_HORIZONTAL,
    TEXTURE_ID_VERTICAL,
};
pub use hotkeys::{GlobalHotkeyManager, play_hotkey_cue};
pub use nv12::{Nv12Converter, Nv12Surface, P010Surface};
pub use platform::{
    SingleInstanceGuard, attach_parent_console, set_current_thread_background_priority,
    set_current_thread_high_priority, set_tcp_send_buffer_size,
};
pub use tray::{TrayCommand, TrayIcon, TrayMenuState};
