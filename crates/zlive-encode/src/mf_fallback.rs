use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264EncoderMFT, IMFActivate, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType,
    IMFSample, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE,
    MF_VERSION, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSTARTUP_NOSOCKET, MFStartup,
    MFSampleExtension_CleanPoint, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_AV1,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};
use zlive_core::VideoCodec;
use zlive_gpu::{GpuContext, Nv12Surface};

use crate::{EncodedVideoPacket, RateControlMode, VideoEncoderConfig};

enum MfInputSurface {
    /// Zero-copy DX11 VRAM path for hardware MFTs (AMD AMF / Intel QSV).
    Dx11Vram {
        _dxgi_manager: IMFDXGIDeviceManager,
        vram_tex: ID3D11Texture2D,
    },
    /// CPU staging fallback when only software/inbox MFT is available.
    CpuStaging(ID3D11Texture2D),
}

/// Media Foundation hardware-first encoder for non-NVIDIA adapters (AMD/Intel) with
/// zero-copy DX11 (`IMFDXGIDeviceManager`) + HEVC/AV1 MFT discovery and software fallback.
pub struct MfH264Encoder {
    mft: IMFTransform,
    codec: VideoCodec,
    input_surface: MfInputSurface,
    width: u32,
    height: u32,
    frame_duration_100ns: i64,
    mft_provides_samples: bool,
    output_buf_size: u32,
}

// SAFETY: Owned exclusively by a single encoder worker thread.
unsafe impl Send for MfH264Encoder {}

fn codec_order(requested: VideoCodec) -> &'static [VideoCodec] {
    match requested {
        VideoCodec::Av1 => &[VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264],
        VideoCodec::Hevc => &[VideoCodec::Hevc, VideoCodec::H264],
        VideoCodec::H264 => &[VideoCodec::H264],
    }
}

fn codec_mf_subtype(codec: VideoCodec) -> GUID {
    match codec {
        VideoCodec::H264 => MFVideoFormat_H264,
        VideoCodec::Hevc => MFVideoFormat_HEVC,
        VideoCodec::Av1 => MFVideoFormat_AV1,
    }
}

unsafe fn find_hardware_mft(codec: VideoCodec) -> Option<IMFTransform> {
    let out_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: codec_mf_subtype(codec),
    };
    let mut activates_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;

    // SAFETY: Enumerates hardware video encoder MFTs matching `codec` and frees COM activation list.
    unsafe {
        if MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&out_info),
            &mut activates_ptr,
            &mut count,
        )
        .is_err()
            || activates_ptr.is_null()
            || count == 0
        {
            if !activates_ptr.is_null() {
                CoTaskMemFree(Some(activates_ptr.cast()));
            }
            return None;
        }

        let mut chosen: Option<IMFTransform> = None;
        let slice = std::slice::from_raw_parts_mut(activates_ptr, count as usize);
        for item in slice.iter_mut() {
            if chosen.is_none()
                && let Some(act) = item.as_ref()
                && let Ok(mft) = act.ActivateObject::<IMFTransform>()
            {
                chosen = Some(mft);
            }
            std::ptr::drop_in_place(item);
        }
        CoTaskMemFree(Some(activates_ptr.cast()));
        chosen
    }
}

unsafe fn configure_mft(
    mft: &IMFTransform,
    codec: VideoCodec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
) -> Result<()> {
    // SAFETY: Configures output compressed media type and NV12 input media type on `mft`.
    unsafe {
        let out_type: IMFMediaType = MFCreateMediaType()?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &codec_mf_subtype(codec))?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)?;
        out_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | (height as u64))?;
        out_type.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)?;
        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        if codec == VideoCodec::H264 {
            out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, 100)?; // High Profile
        }
        mft.SetOutputType(0, &out_type, 0)?;

        let in_type: IMFMediaType = MFCreateMediaType()?;
        in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        in_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | (height as u64))?;
        in_type.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)?;
        in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mft.SetInputType(0, &in_type, 0)?;

        if let Ok(codec_api) = mft.cast::<windows::Win32::Media::MediaFoundation::ICodecAPI>() {
            let v = VARIANT::from(true);
            let _ = codec_api.SetValue(
                &windows::Win32::Media::MediaFoundation::CODECAPI_AVLowLatencyMode,
                &v,
            );
        }
        Ok(())
    }
}

impl MfH264Encoder {
    pub fn new(gpu: &GpuContext, cfg: &VideoEncoderConfig) -> Result<Self> {
        let width = (cfg.width & !1).max(2);
        let height = (cfg.height & !1).max(2);
        let fps = cfg.fps.max(1);
        let bitrate_bps = match cfg.rate_control {
            RateControlMode::Cbr { bitrate_kbps } => bitrate_kbps * 1000,
            RateControlMode::Cqp { .. } => 18_000_000,
        };

        // SAFETY: Initializes Media Foundation, discovers hardware MFTs (with DX11 zero-copy),
        // and falls back to Microsoft inbox H.264 MFT if no hardware MFT is available.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).context("MFStartup(MFT) failed")?;

            let mut selected: Option<(IMFTransform, VideoCodec, bool)> = None;
            for &candidate in codec_order(cfg.codec) {
                if let Some(mft) = find_hardware_mft(candidate) {
                    // Attach DXGI Device Manager before media-type negotiation when supported.
                    let mut dxgi_mgr: Option<IMFDXGIDeviceManager> = None;
                    let mut reset_token = 0u32;
                    let has_d3d = MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_mgr).is_ok()
                        && dxgi_mgr.as_ref().is_some_and(|mgr| {
                            mgr.ResetDevice(gpu.device(), reset_token).is_ok()
                                && mft
                                    .ProcessMessage(
                                        MFT_MESSAGE_SET_D3D_MANAGER,
                                        mgr.as_raw() as usize,
                                    )
                                    .is_ok()
                        });

                    if configure_mft(&mft, candidate, width, height, fps, bitrate_bps).is_ok() {
                        selected = Some((mft, candidate, has_d3d));
                        break;
                    }
                }
            }

            let (mft, actual_codec, try_dx11) = if let Some(found) = selected {
                found
            } else {
                let mft: IMFTransform =
                    CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER)
                        .context("CoCreateInstance(CLSID_MSH264EncoderMFT) failed")?;
                configure_mft(&mft, VideoCodec::H264, width, height, fps, bitrate_bps)?;
                (mft, VideoCodec::H264, false)
            };

            let input_surface = if try_dx11 {
                let mut dxgi_mgr: Option<IMFDXGIDeviceManager> = None;
                let mut reset_token = 0u32;
                let mut ok_mgr = None;
                if MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_mgr).is_ok()
                    && let Some(mgr) = dxgi_mgr
                    && mgr.ResetDevice(gpu.device(), reset_token).is_ok()
                    && mft
                        .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)
                        .is_ok()
                {
                    ok_mgr = Some(mgr);
                }

                if let Some(dxgi_manager) = ok_mgr {
                    let vram_desc = D3D11_TEXTURE2D_DESC {
                        Width: width,
                        Height: height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0)
                            as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    };
                    let mut vram_tex = None;
                    gpu.device()
                        .CreateTexture2D(&vram_desc, None, Some(&mut vram_tex))
                        .context("CreateTexture2D(MF NV12 VRAM) failed")?;
                    let vram_tex = vram_tex.ok_or_else(|| anyhow!("null MF NV12 VRAM texture"))?;
                    MfInputSurface::Dx11Vram {
                        _dxgi_manager: dxgi_manager,
                        vram_tex,
                    }
                } else {
                    Self::create_staging_surface(gpu, width, height)?
                }
            } else {
                Self::create_staging_surface(gpu, width, height)?
            };

            let out_info = mft.GetOutputStreamInfo(0)?;
            let mft_provides_samples =
                (out_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            let output_buf_size = out_info.cbSize.max(512 * 1024);

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            Ok(Self {
                mft,
                codec: actual_codec,
                input_surface,
                width,
                height,
                frame_duration_100ns: 10_000_000 / fps as i64,
                mft_provides_samples,
                output_buf_size,
            })
        }
    }

    fn create_staging_surface(
        gpu: &GpuContext,
        width: u32,
        height: u32,
    ) -> Result<MfInputSurface> {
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
        // SAFETY: Allocates staging NV12 readback texture on `gpu.device()`.
        unsafe {
            let mut staging = None;
            gpu.device()
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .context("CreateTexture2D(NV12 staging) failed")?;
            let staging = staging.ok_or_else(|| anyhow!("null NV12 staging texture"))?;
            Ok(MfInputSurface::CpuStaging(staging))
        }
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    pub fn backend_name(&self) -> &'static str {
        match (&self.input_surface, self.codec) {
            (MfInputSurface::Dx11Vram { .. }, VideoCodec::Av1) => {
                "MediaFoundation AV1 (DX11 Zero-Copy)"
            }
            (MfInputSurface::Dx11Vram { .. }, VideoCodec::Hevc) => {
                "MediaFoundation HEVC (DX11 Zero-Copy)"
            }
            (MfInputSurface::Dx11Vram { .. }, VideoCodec::H264) => {
                "MediaFoundation H.264 (DX11 Zero-Copy)"
            }
            (MfInputSurface::CpuStaging(_), VideoCodec::Av1) => "MediaFoundation AV1",
            (MfInputSurface::CpuStaging(_), VideoCodec::Hevc) => "MediaFoundation HEVC",
            (MfInputSurface::CpuStaging(_), VideoCodec::H264) => "MediaFoundation H.264",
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

        // SAFETY: Submits NV12 texture via DX11 zero-copy or CPU staging fallback, then drains MFT.
        unsafe {
            let sample: IMFSample = MFCreateSample()?;
            match &self.input_surface {
                MfInputSurface::Dx11Vram {
                    _dxgi_manager: _,
                    vram_tex,
                } => {
                    gpu.context().CopyResource(vram_tex, surface.texture());
                    let buf: IMFMediaBuffer =
                        MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, vram_tex, 0, false)?;
                    let _ = buf.SetCurrentLength(nv12_bytes_len);
                    sample.AddBuffer(&buf)?;
                }
                MfInputSurface::CpuStaging(staging) => {
                    gpu.context().CopyResource(staging, surface.texture());

                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    gpu.context()
                        .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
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
                        std::ptr::copy_nonoverlapping(
                            src_ptr.add(row * pitch),
                            dst_ptr.add(row * w),
                            w,
                        );
                    }

                    buf.Unlock()?;
                    gpu.context().Unmap(staging, 0);
                    buf.SetCurrentLength(nv12_bytes_len)?;
                    sample.AddBuffer(&buf)?;
                }
            }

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
                            codec: self.codec,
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
                Err(err) => Err(anyhow!("MF ProcessOutput failed: {err:?}")),
            }
        }
    }
}
