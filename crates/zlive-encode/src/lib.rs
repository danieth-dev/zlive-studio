#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
pub mod fmp4;
pub mod mf_fallback;
pub mod nalu;
pub mod nvenc;
pub mod recorder;
pub mod replay;

pub use fmp4::Fmp4Writer;
pub use nvenc::{NvencDx11Encoder, nvenc_supports_av1};
pub use recorder::{RecordingStats, RecordingWriter, next_recording_path};
pub use replay::{ReplayBufferStats, ReplayBufferWriter, next_clip_path};
pub use zlive_core::VideoCodec;

use std::fmt;
use std::sync::Arc;

use anyhow::Result;
use zlive_gpu::{GpuContext, Nv12Surface, P010Surface};

/// Typed hardware/software encoder error allowing callers to distinguish recoverable
/// GPU session limits or device-lost events from generic I/O or initialization failures.
#[derive(Debug)]
pub enum EncodeError {
    NvencOutOfSessions { detail: String },
    DeviceLost { detail: String },
    NvencUnavailable { status: String, detail: String },
    Other(anyhow::Error),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NvencOutOfSessions { detail } => {
                write!(f, "NVENC session limit or memory exhausted: {detail}")
            }
            Self::DeviceLost { detail } => {
                write!(f, "D3D11/NVENC device lost: {detail}")
            }
            Self::NvencUnavailable { status, detail } => {
                if detail.is_empty() {
                    write!(f, "NVENC error ({status})")
                } else {
                    write!(f, "NVENC error ({status}): {detail}")
                }
            }
            Self::Other(err) => write!(f, "{err:#}"),
        }
    }
}

impl std::error::Error for EncodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Other(err) => Some(err.as_ref()),
            _ => None,
        }
    }
}

impl From<anyhow::Error> for EncodeError {
    fn from(err: anyhow::Error) -> Self {
        Self::Other(err)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateControlMode {
    Cbr { bitrate_kbps: u32 },
    Cqp { qp: u8 },
}

#[derive(Debug, Clone)]
pub struct VideoEncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub keyframe_interval_secs: u32,
    pub codec: VideoCodec,
    pub rate_control: RateControlMode,
    pub quality_preset: zlive_core::EncoderQualityPreset,
    pub ten_bit: bool,
}

#[derive(Debug, Clone)]
pub struct EncodedVideoPacket {
    pub codec: VideoCodec,
    pub pts_100ns: i64,
    pub dts_100ns: i64,
    pub duration_100ns: i64,
    pub is_keyframe: bool,
    /// Annex-B bitstream from NVENC/MFT (shared zero-copy across recording/replay).
    pub annex_b: Arc<[u8]>,
}

/// Unified hardware video encoder preferring zero-CUDA Direct3D 11 NVENC on NVIDIA GPUs
/// and falling back to Media Foundation H.264 MFT on other adapters.
pub enum HardwareVideoEncoder {
    Nvenc(Box<NvencDx11Encoder>),
    MediaFoundation(mf_fallback::MfH264Encoder),
}

impl HardwareVideoEncoder {
    pub fn new(gpu: &GpuContext, cfg: &VideoEncoderConfig) -> std::result::Result<Self, EncodeError> {
        match NvencDx11Encoder::new(gpu, cfg) {
            Ok(enc) => Ok(Self::Nvenc(Box::new(enc))),
            Err(nv_err) => {
                if cfg.codec == VideoCodec::Av1 {
                    tracing::warn!(
                        "NVENC AV1 unavailable ({nv_err:#}); trying NVENC HEVC fallback"
                    );
                    let mut hevc_cfg = cfg.clone();
                    hevc_cfg.codec = VideoCodec::Hevc;
                    if let Ok(hevc_enc) = NvencDx11Encoder::new(gpu, &hevc_cfg) {
                        return Ok(Self::Nvenc(Box::new(hevc_enc)));
                    }
                }
                if cfg.codec == VideoCodec::Hevc || cfg.codec == VideoCodec::Av1 {
                    tracing::warn!(
                        "NVENC HEVC/AV1 unavailable ({nv_err:#}); trying H.264 Media Foundation fallback"
                    );
                } else {
                    tracing::warn!(
                        "NVENC unavailable ({nv_err:#}); trying Media Foundation H.264 fallback"
                    );
                }
                let mf = mf_fallback::MfH264Encoder::new(gpu, cfg)?;
                Ok(Self::MediaFoundation(mf))
            }
        }
    }

    pub fn actual_codec(&self) -> VideoCodec {
        match self {
            Self::Nvenc(n) => n.codec(),
            Self::MediaFoundation(m) => m.codec(),
        }
    }

    pub fn backend_name(&self) -> &'static str {
        match self {
            Self::Nvenc(n) => n.backend_name(),
            Self::MediaFoundation(m) => m.backend_name(),
        }
    }

    pub fn is_ten_bit(&self) -> bool {
        match self {
            Self::Nvenc(n) => n.is_ten_bit(),
            Self::MediaFoundation(_) => false,
        }
    }

    pub fn sequence_headers_annex_b(&self) -> &[u8] {
        match self {
            Self::Nvenc(n) => n.sequence_headers_annex_b(),
            Self::MediaFoundation(_) => &[],
        }
    }

    pub fn encode_p010_surface(
        &mut self,
        _gpu: &GpuContext,
        surface: &P010Surface,
        pts_100ns: i64,
        duration_100ns: i64,
        force_idr: bool,
    ) -> Result<Vec<EncodedVideoPacket>> {
        let mut pkts = match self {
            Self::Nvenc(n) => n.encode_p010_surface(surface, pts_100ns, force_idr)?,
            Self::MediaFoundation(_) => {
                return Err(anyhow::anyhow!(
                    "10-bit P010 encoding requires NVENC hardware encoder"
                ));
            }
        };
        if duration_100ns > 0 {
            for pkt in &mut pkts {
                pkt.duration_100ns = duration_100ns;
            }
        }
        Ok(pkts)
    }

    pub fn encode_nv12_surface(
        &mut self,
        gpu: &GpuContext,
        surface: &Nv12Surface,
        pts_100ns: i64,
        duration_100ns: i64,
        force_idr: bool,
    ) -> Result<Vec<EncodedVideoPacket>> {
        let mut pkts = match self {
            Self::Nvenc(n) => n.encode_surface(surface, pts_100ns, force_idr)?,
            Self::MediaFoundation(m) => m
                .encode_surface(gpu, surface, pts_100ns, force_idr)?
                .into_iter()
                .collect(),
        };
        if duration_100ns > 0 {
            for pkt in &mut pkts {
                pkt.duration_100ns = duration_100ns;
            }
        }
        Ok(pkts)
    }
}
