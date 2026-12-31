#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
#![forbid(unsafe_code)]

pub mod history;
pub mod model;
pub mod persistence;
pub mod telemetry;

pub use history::UndoStack;
pub use model::*;
pub use persistence::{
    config_dir, config_path, load_or_default, log_file_path, logs_dir, save_atomic,
};
pub use telemetry::EngineTelemetry;
