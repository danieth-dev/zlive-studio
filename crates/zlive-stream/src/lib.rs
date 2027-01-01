#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
#![forbid(unsafe_code)]

pub mod amf0;
pub mod flv;
pub mod manager;
pub mod mock_server;
pub mod mpegts;
pub mod rtmp;
pub mod srt;
pub mod url;

pub use manager::{
    CanvasStreamSpec, DestinationConnectionState, DestinationRuntimeStats, MultistreamManager,
    StreamStartConfig, StreamStats,
};
pub use rtmp::{PublishMetadata, RtmpClient};
pub use srt::SrtClient;
pub use url::{ParsedRtmpUrl, ParsedSrtUrl, RtmpScheme, StreamTargetUrl};

/// Tests connectivity and measures handshake latency for either RTMP/RTMPS or SRT destinations.
pub fn test_destination_connection(
    dest: &zlive_core::DestinationConfig,
    meta: &PublishMetadata,
) -> anyhow::Result<std::time::Duration> {
    match StreamTargetUrl::parse_destination(dest)? {
        StreamTargetUrl::Rtmp(url) => RtmpClient::test_connection(&url, meta),
        StreamTargetUrl::Srt(url) => SrtClient::test_connection(&url),
    }
}
