use std::ffi::c_void;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264EncoderMFT, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MF_VERSION,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
    MFSTARTUP_NOSOCKET, MFStartup, MFSampleExtension_CleanPoint, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::Interface;
use zlive_core::VideoCodec;
use zlive_gpu::{GpuContext, Nv12Surface};

use crate::{EncodedVideoPacket, RateControlMode, VideoEncoderConfig};

/// Universal Media Foundation H.264 MFT fallback for non-NVIDIA adapters (AMD/Intel/Software).
pub struct MfH264Encoder {
    mft: IMFTransform,
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
    frame_duration_100ns: i64,
    mft_provides_samples: bool,
    output_buf_size: u32,
}

// SAFETY: Owned exclusively by a single encoder worker thread.
unsafe impl Send for MfH264Encoder {}

impl MfH264Encoder {
    pub fn new(gpu: &GpuContext, cfg: &VideoEncoderConfig) -> Result<Self> {
        let width = (cfg.width & !1).max(2);
        let height = (cfg.height & !1).max(2);
        let fps = cfg.fps.max(1);
        let bitrate_bps = match cfg.rate_control {
            RateControlMode::Cbr { bitrate_kbps } => bitrate_kbps * 1000,
            RateControlMode::Cqp { .. } => 18_000_000,
        };

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };

        // SAFETY: Instantiates Microsoft Inbox H.264 MFT and staging NV12 readback texture.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).context("MFStartup(H264 MFT) failed")?;

            let mut staging = None;
            gpu.device()
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .context("CreateTexture2D(NV12 staging) failed")?;
            let staging = staging.ok_or_else(|| anyhow!("null NV12 staging texture"))?;

            let mft: IMFTransform =
                CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER)
                    .context("CoCreateInstance(CLSID_MSH264EncoderMFT) failed")?;

            let out_type: IMFMediaType = MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)?;
            out_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | (height as u64))?;
            out_type.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)?;
            out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, 100)?; // High Profile
            mft.SetOutputType(0, &out_type, 0)?;

            let in_type: IMFMediaType = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | (height as u64))?;
            in_type.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)?;
            in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &in_type, 0)?;

            if let Ok(codec_api) =
                mft.cast::<windows::Win32::Media::MediaFoundation::ICodecAPI>()
            {
                let v = VARIANT::from(true);
                let _ = codec_api.SetValue(
                    &windows::Win32::Media::MediaFoundation::CODECAPI_AVLowLatencyMode,
                    &v,
                );
            }

            let out_info = mft.GetOutputStreamInfo(0)?;
            let mft_provides_samples =
                (out_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            let output_buf_size = out_info.cbSize.max(512 * 1024);

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            Ok(Self {
                mft,
                staging,
                width,
                height,
                frame_duration_100ns: 10_000_000 / fps as i64,
                mft_provides_samples,
                output_buf_size,
            })
        }
    }

    pub fn encode_surface(
        &mut self,
        gpu: &GpuContext,
        surface: &Nv12Surface,
        pts_100ns: i64,
        _force_idr: bool,
    ) -> Result<Option<EncodedVideoPacket>> {
        let nv12_bytes_len = (self.width * self.height * 3) / 2;

        // SAFETY: Copies VRAM NV12 surface to staging, feeds MF H.264 MFT, and drains output.
        unsafe {
            gpu.context()
                .CopyResource(&self.staging, surface.texture());

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context()
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("Map(NV12 staging) failed")?;

            let buf: IMFMediaBuffer = MFCreateMemoryBuffer(nv12_bytes_len)?;
            let mut dst_ptr = std::ptr::null_mut::<u8>();
            buf.Lock(&mut dst_ptr, None, None)?;

            let pitch = mapped.RowPitch as usize;
            let w = self.width as usize;
            let h = self.height as usize;
            let src_ptr = mapped.pData.cast::<u8>();
            let total_rows = h + h / 2;
            for row in 0..total_rows {
                std::ptr::copy_nonoverlapping(src_ptr.add(row * pitch), dst_ptr.add(row * w), w);
            }

            buf.Unlock()?;
            gpu.context().Unmap(&self.staging, 0);
            buf.SetCurrentLength(nv12_bytes_len)?;

            let sample: IMFSample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(pts_100ns)?;
            sample.SetSampleDuration(self.frame_duration_100ns)?;

            self.mft.ProcessInput(0, &sample, 0)?;

            let out_sample = if self.mft_provides_samples {
                None
            } else {
                let s: IMFSample = MFCreateSample()?;
                let ob: IMFMediaBuffer = MFCreateMemoryBuffer(self.output_buf_size)?;
                s.AddBuffer(&ob)?;
                Some(s)
            };

            let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(out_sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let hr = self.mft.ProcessOutput(0, &mut out_buf, &mut status);
            let [MFT_OUTPUT_DATA_BUFFER {
                pSample: p_sample,
                pEvents: p_events,
                ..
            }] = out_buf;
            let produced = std::mem::ManuallyDrop::into_inner(p_sample);
            let _events = std::mem::ManuallyDrop::into_inner(p_events);

            match hr {
                Ok(()) => {
                    if let Some(s) = produced
                        && let Ok(contig) = s.ConvertToContiguousBuffer()
                    {
                        let mut ptr = std::ptr::null_mut::<u8>();
                        let mut len = 0u32;
                        contig.Lock(&mut ptr, None, Some(&mut len))?;
                        let annex_b: Arc<[u8]> =
                            Arc::from(std::slice::from_raw_parts(ptr, len as usize));
                        contig.Unlock()?;
                        let is_keyframe = s
                            .GetUINT32(&MFSampleExtension_CleanPoint)
                            .unwrap_or(0)
                            != 0;
                        return Ok(Some(EncodedVideoPacket {
                            codec: VideoCodec::H264,
                            pts_100ns,
                            dts_100ns: pts_100ns,
                            duration_100ns: self.frame_duration_100ns,
                            is_keyframe,
                            annex_b,
                        }));
                    }
                    Ok(None)
                }
                Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
                Err(err) => Err(anyhow!("MF H.264 ProcessOutput failed: {err:?}")),
            }
        }
    }
}

#[allow(dead_code)]
fn _ignore_unused(_: *mut c_void) {}
