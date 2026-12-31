#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
#![forbid(unsafe_code)]

pub mod amf0;
pub mod flv;
pub mod manager;
pub mod mock_server;
pub mod rtmp;
pub mod url;

pub use manager::{
    CanvasStreamSpec, DestinationConnectionState, DestinationRuntimeStats, MultistreamManager,
    StreamStartConfig, StreamStats,
};
pub use rtmp::{PublishMetadata, RtmpClient};
pub use url::{ParsedRtmpUrl, RtmpScheme};
