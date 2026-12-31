#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
pub mod enumerate;
pub mod image_source;
pub mod manager;
pub mod spout2;
pub mod text_source;
pub mod webcam;
pub mod wgc;

pub use enumerate::{DisplayInfo, WindowInfo, enumerate_displays, enumerate_windows};
pub use image_source::{GpuImage, probe_image_dimensions};
pub use manager::CaptureManager;
pub use spout2::{SpoutReceiver, enumerate_spout_senders};
pub use webcam::{WebcamCapture, WebcamInfo, enumerate_webcams};
pub use wgc::WgcCapture;
