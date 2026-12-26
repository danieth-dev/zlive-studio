use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{NonNull, null_mut};

use anyhow::{Context, Result, anyhow};
use libloading::{Library, Symbol};
use rusty_nvenc::abi::*;
use tracing::info;
use windows::core::Interface;
use zlive_core::VideoCodec;
use zlive_gpu::{GpuContext, Nv12Surface};

use crate::{EncodedVideoPacket, RateControlMode, VideoEncoderConfig};

const SURFACE_POOL_LEN: usize = 3;

struct SurfaceSlot {
    registered: NV_ENC_REGISTERED_PTR,
    surface_ptr: usize,
    bitstream: NV_ENC_OUTPUT_PTR,
}

/// Zero-CUDA Direct3D 11 hardware encoder dynamically loading `nvEncodeAPI64.dll` (ABI 12.1).
/// Uses purely the dedicated NVENC silicon on NVIDIA GPUs so CUDA/3D game FPS stay untouched.
pub struct NvencDx11Encoder {
    _library: Library,
    fns: NV_ENCODE_API_FUNCTION_LIST,
    encoder: NonNull<c_void>,
    codec: VideoCodec,
    width: u32,
    height: u32,
    frame_duration_100ns: i64,
    sequence_headers: Vec<u8>,
    frame_counter: u32,
    slots: Vec<SurfaceSlot>,
    free_slots: VecDeque<usize>,
}

// SAFETY: `NvencDx11Encoder` owns all registered NVENC resources and is driven from a single worker thread.
unsafe impl Send for NvencDx11Encoder {}

impl NvencDx11Encoder {
    pub fn new(gpu: &GpuContext, cfg: &VideoEncoderConfig) -> Result<Self> {
        let library = load_nvenc_library()?;

        // SAFETY: Resolves official NVIDIA driver export `NvEncodeAPICreateInstance` and populates function table.
        let mut fns = NV_ENCODE_API_FUNCTION_LIST::ZERO;
        fns.version = NV_ENCODE_API_FUNCTION_LIST_VER;
        unsafe {
            let create_inst: Symbol<'_, NvEncodeAPICreateInstanceFn> = library
                .get(b"NvEncodeAPICreateInstance\0")
                .context("symbol NvEncodeAPICreateInstance missing in nvEncodeAPI64.dll")?;
            let status = create_inst(&mut fns);
            check_nvenc(status, null_mut(), &fns, "NvEncodeAPICreateInstance")?;
        }

        let open_fn = fns
            .nvEncOpenEncodeSessionEx
            .ok_or_else(|| anyhow!("nvEncOpenEncodeSessionEx missing"))?;

        let mut open_params = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS::ZERO;
        open_params.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
        open_params.deviceType = NV_ENC_DEVICE_TYPE_DIRECTX;
        open_params.device = gpu.device().as_raw();
        open_params.apiVersion = NVENCAPI_VERSION;

        let mut encoder_raw: *mut c_void = null_mut();
        // SAFETY: Opens a DX11-backed NVENC session directly on our shared `ID3D11Device` (zero CUDA).
        unsafe {
            let status = open_fn(&mut open_params, &mut encoder_raw);
            check_nvenc(status, null_mut(), &fns, "nvEncOpenEncodeSessionEx")?;
        }
        let encoder = NonNull::new(encoder_raw)
            .ok_or_else(|| anyhow!("nvEncOpenEncodeSessionEx returned null handle"))?;

        let mut instance = Self {
            _library: library,
            fns,
            encoder,
            codec: cfg.codec,
            width: (cfg.width & !1).max(2),
            height: (cfg.height & !1).max(2),
            frame_duration_100ns: 10_000_000 / cfg.fps.max(1) as i64,
            sequence_headers: Vec::new(),
            frame_counter: 0,
            slots: Vec::with_capacity(SURFACE_POOL_LEN),
            free_slots: (0..SURFACE_POOL_LEN).collect(),
        };

        instance.initialize_session(cfg)?;
        info!(
            codec = cfg.codec.label(),
            width = instance.width,
            height = instance.height,
            fps = cfg.fps,
            rate_control = ?cfg.rate_control,
            "Initialized zero-CUDA NVENC DX11 encoder"
        );
        Ok(instance)
    }

    pub fn backend_name(&self) -> &'static str {
        match self.codec {
            VideoCodec::H264 => "NVENC H.264 (DX11 Zero-Copy)",
            VideoCodec::Hevc => "NVENC HEVC (DX11 Zero-Copy)",
        }
    }

    pub fn sequence_headers_annex_b(&self) -> &[u8] {
        &self.sequence_headers
    }

    fn initialize_session(&mut self, cfg: &VideoEncoderConfig) -> Result<()> {
        let codec_guid = match cfg.codec {
            VideoCodec::H264 => NV_ENC_CODEC_H264_GUID,
            VideoCodec::Hevc => NV_ENC_CODEC_HEVC_GUID,
        };
        let profile_guid = match cfg.codec {
            VideoCodec::H264 => NV_ENC_H264_PROFILE_HIGH_GUID,
            VideoCodec::Hevc => NV_ENC_HEVC_PROFILE_MAIN_GUID,
        };
        let (preset_guid, tuning) = match cfg.rate_control {
            RateControlMode::Cbr { .. } => {
                (NV_ENC_PRESET_P4_GUID, NV_ENC_TUNING_INFO_LOW_LATENCY)
            }
            RateControlMode::Cqp { .. } => {
                // P5 (Slow / High Quality) runs strictly on dedicated NVENC silicon (0% CUDA)
                // for noticeably sharper fast-motion gameplay clips.
                (NV_ENC_PRESET_P5_GUID, NV_ENC_TUNING_INFO_HIGH_QUALITY)
            }
        };

        let get_preset_ex = self
            .fns
            .nvEncGetEncodePresetConfigEx
            .ok_or_else(|| anyhow!("nvEncGetEncodePresetConfigEx missing"))?;
        let mut preset_cfg = NV_ENC_PRESET_CONFIG::ZERO;
        preset_cfg.version = NV_ENC_PRESET_CONFIG_VER;
        preset_cfg.presetCfg.version = NV_ENC_CONFIG_VER;

        // SAFETY: Queries recommended preset config for P4 + Low-Latency / High-Quality.
        unsafe {
            let st = get_preset_ex(
                self.encoder.as_ptr(),
                codec_guid,
                preset_guid,
                tuning,
                &mut preset_cfg,
            );
            check_nvenc(st, self.encoder.as_ptr(), &self.fns, "nvEncGetEncodePresetConfigEx")?;
        }

        let gop_frames = cfg.fps.max(1) * cfg.keyframe_interval_secs.max(1);
        let mut enc_cfg = preset_cfg.presetCfg;
        enc_cfg.version = NV_ENC_CONFIG_VER;
        enc_cfg.profileGUID = profile_guid;
        enc_cfg.gopLength = gop_frames;
        // 0 B-frames (`frameIntervalP = 1`) -> zero lookahead CUDA overhead & instant live seek/stream.
        enc_cfg.frameIntervalP = 1;

        match cfg.rate_control {
            RateControlMode::Cbr { bitrate_kbps } => {
                let bps = bitrate_kbps.saturating_mul(1000);
                enc_cfg.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CBR;
                enc_cfg.rcParams.averageBitRate = bps;
                enc_cfg.rcParams.maxBitRate = bps;
                enc_cfg.rcParams.vbvBufferSize = bps;
                enc_cfg.rcParams.vbvInitialDelay = bps / 2;
                enc_cfg.rcParams.multiPass = NV_ENC_TWO_PASS_QUARTER_RESOLUTION;
                enc_cfg.rcParams.bitfields =
                    NV_ENC_RC_PARAMS::enableAQ.insert(enc_cfg.rcParams.bitfields, 1);
                enc_cfg.rcParams.bitfields =
                    NV_ENC_RC_PARAMS::aqStrength.insert(enc_cfg.rcParams.bitfields, 8);
            }
            RateControlMode::Cqp { qp } => {
                let q = (qp as u32).clamp(12, 34);
                enc_cfg.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CONSTQP;
                enc_cfg.rcParams.constQP = NV_ENC_QP {
                    qpInterP: q,
                    qpInterB: q,
                    qpIntra: q.saturating_sub(1).max(10),
                };
                // Spatial AQ (hardware NVENC, zero CUDA) sharpens dark gradients, smokes & fast flicks.
                enc_cfg.rcParams.multiPass = NV_ENC_MULTI_PASS_DISABLED;
                enc_cfg.rcParams.bitfields =
                    NV_ENC_RC_PARAMS::enableAQ.insert(enc_cfg.rcParams.bitfields, 1);
                enc_cfg.rcParams.bitfields =
                    NV_ENC_RC_PARAMS::aqStrength.insert(enc_cfg.rcParams.bitfields, 8);
            }
        }
        // Keep CUDA lookahead off so gameplay 3D performance stays uncontended.
        enc_cfg.rcParams.bitfields =
            NV_ENC_RC_PARAMS::enableLookahead.insert(enc_cfg.rcParams.bitfields, 0);
        enc_cfg.rcParams.bitfields =
            NV_ENC_RC_PARAMS::zeroReorderDelay.insert(enc_cfg.rcParams.bitfields, 1);

        // Configure explicit BT.709 Studio Range VUI tags + inline SPS/PPS on every IDR.
        // SAFETY: `codec_guid` determines which union variant matches `enc_cfg.encodeCodecConfig`.
        unsafe {
            match cfg.codec {
                VideoCodec::H264 => {
                    let h264 = &mut enc_cfg.encodeCodecConfig.h264Config;
                    h264.idrPeriod = gop_frames;
                    h264.bitfields = NV_ENC_CONFIG_H264::repeatSPSPPS.insert(h264.bitfields, 1);
                    h264.h264VUIParameters = bt709_vui_params();
                }
                VideoCodec::Hevc => {
                    let hevc = &mut enc_cfg.encodeCodecConfig.hevcConfig;
                    hevc.idrPeriod = gop_frames;
                    hevc.bitfields = NV_ENC_CONFIG_HEVC::repeatSPSPPS.insert(hevc.bitfields, 1);
                    hevc.hevcVUIParameters = bt709_vui_params();
                }
            }
        }

        let mut init = NV_ENC_INITIALIZE_PARAMS::ZERO;
        init.version = NV_ENC_INITIALIZE_PARAMS_VER;
        init.encodeGUID = codec_guid;
        init.presetGUID = preset_guid;
        init.encodeWidth = self.width;
        init.encodeHeight = self.height;
        init.darWidth = self.width;
        init.darHeight = self.height;
        init.frameRateNum = cfg.fps.max(1);
        init.frameRateDen = 1;
        init.enablePTD = 1;
        init.encodeConfig = &mut enc_cfg;
        init.tuningInfo = tuning;
        init.bufferFormat = NV_ENC_BUFFER_FORMAT_NV12;

        let init_fn = self
            .fns
            .nvEncInitializeEncoder
            .ok_or_else(|| anyhow!("nvEncInitializeEncoder missing"))?;
        // SAFETY: Initializes our NVENC session with valid `NV_ENC_INITIALIZE_PARAMS`.
        unsafe {
            let st = init_fn(self.encoder.as_ptr(), &mut init);
            check_nvenc(st, self.encoder.as_ptr(), &self.fns, "nvEncInitializeEncoder")?;
        }

        // Extract codec sequence headers (SPS/PPS or VPS/SPS/PPS) upfront for fMP4 `moov`.
        if let Some(get_seq_fn) = self.fns.nvEncGetSequenceParams {
            let mut buf = vec![0u8; NV_MAX_SEQ_HDR_LEN as usize];
            let mut out_size = 0u32;
            let mut payload = NV_ENC_SEQUENCE_PARAM_PAYLOAD::ZERO;
            payload.version = NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER;
            payload.inBufferSize = buf.len() as u32;
            payload.spsppsBuffer = buf.as_mut_ptr().cast::<c_void>();
            payload.outSPSPPSPayloadSize = &mut out_size;
            // SAFETY: Reads initial VPS/SPS/PPS headers into our stack-owned `buf`.
            unsafe {
                let st = get_seq_fn(self.encoder.as_ptr(), &mut payload);
                if st == NV_ENC_SUCCESS && out_size > 0 {
                    buf.truncate(out_size as usize);
                    self.sequence_headers = buf;
                }
            }
        }

        Ok(())
    }

    pub fn encode_surface(
        &mut self,
        surface: &Nv12Surface,
        pts_100ns: i64,
        force_idr: bool,
    ) -> Result<Option<EncodedVideoPacket>> {
        let ptr_key = surface.texture().as_raw() as usize;

        let slot_idx = if let Some(idx) = self.slots.iter().position(|s| s.surface_ptr == ptr_key) {
            idx
        } else {
            self.register_slot(surface)?
        };

        let map_fn = self
            .fns
            .nvEncMapInputResource
            .ok_or_else(|| anyhow!("nvEncMapInputResource missing"))?;
        let unmap_fn = self
            .fns
            .nvEncUnmapInputResource
            .ok_or_else(|| anyhow!("nvEncUnmapInputResource missing"))?;
        let encode_fn = self
            .fns
            .nvEncEncodePicture
            .ok_or_else(|| anyhow!("nvEncEncodePicture missing"))?;
        let lock_bs_fn = self
            .fns
            .nvEncLockBitstream
            .ok_or_else(|| anyhow!("nvEncLockBitstream missing"))?;
        let unlock_bs_fn = self
            .fns
            .nvEncUnlockBitstream
            .ok_or_else(|| anyhow!("nvEncUnlockBitstream missing"))?;

        let slot = &self.slots[slot_idx];
        let mut map_res = NV_ENC_MAP_INPUT_RESOURCE::ZERO;
        map_res.version = NV_ENC_MAP_INPUT_RESOURCE_VER;
        map_res.registeredResource = slot.registered;

        // SAFETY: Maps registered DX11 NV12 texture for encoding, runs hardware encode, locks output, then unmaps.
        unsafe {
            let st = map_fn(self.encoder.as_ptr(), &mut map_res);
            check_nvenc(st, self.encoder.as_ptr(), &self.fns, "nvEncMapInputResource")?;

            let mut pic = NV_ENC_PIC_PARAMS::ZERO;
            pic.version = NV_ENC_PIC_PARAMS_VER;
            pic.inputWidth = self.width;
            pic.inputHeight = self.height;
            pic.inputPitch = self.width;
            pic.frameIdx = self.frame_counter;
            self.frame_counter = self.frame_counter.wrapping_add(1);
            pic.inputTimeStamp = pts_100ns.max(0) as u64;
            pic.inputDuration = self.frame_duration_100ns.max(1) as u64;
            pic.inputBuffer = map_res.mappedResource;
            pic.outputBitstream = slot.bitstream;
            pic.bufferFmt = map_res.mappedBufferFmt;
            pic.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
            if force_idr {
                pic.encodePicFlags = NV_ENC_PIC_FLAG_FORCEIDR.0 | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS.0;
            }

            let enc_res = encode_fn(self.encoder.as_ptr(), &mut pic);
            if enc_res != NV_ENC_SUCCESS {
                let _ = unmap_fn(self.encoder.as_ptr(), map_res.mappedResource);
                check_nvenc(enc_res, self.encoder.as_ptr(), &self.fns, "nvEncEncodePicture")?;
            }

            let mut lock_bs = NV_ENC_LOCK_BITSTREAM::ZERO;
            lock_bs.version = NV_ENC_LOCK_BITSTREAM_VER;
            lock_bs.outputBitstream = slot.bitstream;

            let lock_res = lock_bs_fn(self.encoder.as_ptr(), &mut lock_bs);
            if lock_res != NV_ENC_SUCCESS {
                let _ = unmap_fn(self.encoder.as_ptr(), map_res.mappedResource);
                check_nvenc(lock_res, self.encoder.as_ptr(), &self.fns, "nvEncLockBitstream")?;
            }

            let size = lock_bs.bitstreamSizeInBytes as usize;
            let annex_b = if size > 0 && !lock_bs.bitstreamBufferPtr.is_null() {
                std::slice::from_raw_parts(lock_bs.bitstreamBufferPtr.cast::<u8>(), size).to_vec()
            } else {
                Vec::new()
            };
            let is_keyframe = matches!(
                lock_bs.pictureType,
                NV_ENC_PIC_TYPE_IDR | NV_ENC_PIC_TYPE_I
            );

            let _ = unlock_bs_fn(self.encoder.as_ptr(), slot.bitstream);
            let _ = unmap_fn(self.encoder.as_ptr(), map_res.mappedResource);

            if annex_b.is_empty() {
                return Ok(None);
            }

            Ok(Some(EncodedVideoPacket {
                codec: self.codec,
                pts_100ns,
                duration_100ns: self.frame_duration_100ns,
                is_keyframe,
                annex_b,
            }))
        }
    }

    fn register_slot(&mut self, surface: &Nv12Surface) -> Result<usize> {
        let reg_fn = self
            .fns
            .nvEncRegisterResource
            .ok_or_else(|| anyhow!("nvEncRegisterResource missing"))?;
        let create_bs_fn = self
            .fns
            .nvEncCreateBitstreamBuffer
            .ok_or_else(|| anyhow!("nvEncCreateBitstreamBuffer missing"))?;

        let ptr_raw = surface.texture().as_raw();
        let (sw, sh) = surface.dimensions();

        let mut reg = NV_ENC_REGISTER_RESOURCE::ZERO;
        reg.version = NV_ENC_REGISTER_RESOURCE_VER;
        reg.resourceType = NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
        reg.width = sw;
        reg.height = sh;
        reg.pitch = 0;
        reg.resourceToRegister = ptr_raw;
        reg.bufferFormat = NV_ENC_BUFFER_FORMAT_NV12;
        reg.bufferUsage = NV_ENC_INPUT_IMAGE;

        let mut bs = NV_ENC_CREATE_BITSTREAM_BUFFER::ZERO;
        bs.version = NV_ENC_CREATE_BITSTREAM_BUFFER_VER;

        // SAFETY: Registers a resident DX11 NV12 texture and allocates an NVENC output bitstream buffer.
        unsafe {
            let st = reg_fn(self.encoder.as_ptr(), &mut reg);
            check_nvenc(st, self.encoder.as_ptr(), &self.fns, "nvEncRegisterResource")?;

            let st2 = create_bs_fn(self.encoder.as_ptr(), &mut bs);
            if st2 != NV_ENC_SUCCESS {
                if let Some(unreg) = self.fns.nvEncUnregisterResource {
                    let _ = unreg(self.encoder.as_ptr(), reg.registeredResource);
                }
                check_nvenc(st2, self.encoder.as_ptr(), &self.fns, "nvEncCreateBitstreamBuffer")?;
            }
        }

        self.free_slots.pop_front();
        let idx = self.slots.len();
        self.slots.push(SurfaceSlot {
            registered: reg.registeredResource,
            surface_ptr: ptr_raw as usize,
            bitstream: bs.bitstreamBuffer,
        });
        Ok(idx)
    }
}

impl Drop for NvencDx11Encoder {
    fn drop(&mut self) {
        // SAFETY: Unregisters all resources, frees bitstream buffers, and destroys the NVENC session cleanly.
        unsafe {
            for slot in &self.slots {
                if let Some(unreg) = self.fns.nvEncUnregisterResource {
                    let _ = unreg(self.encoder.as_ptr(), slot.registered);
                }
                if let Some(destroy_bs) = self.fns.nvEncDestroyBitstreamBuffer {
                    let _ = destroy_bs(self.encoder.as_ptr(), slot.bitstream);
                }
            }
            if let Some(destroy) = self.fns.nvEncDestroyEncoder {
                let _ = destroy(self.encoder.as_ptr());
            }
        }
    }
}

fn bt709_vui_params() -> NV_ENC_CONFIG_H264_VUI_PARAMETERS {
    let mut vui = NV_ENC_CONFIG_H264_VUI_PARAMETERS::ZERO;
    vui.videoSignalTypePresentFlag = 1;
    vui.videoFormat = NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED;
    vui.videoFullRangeFlag = 0; // Studio range (16..235) matching `nv12.rs` shader
    vui.colourDescriptionPresentFlag = 1;
    vui.colourPrimaries = NV_ENC_VUI_COLOR_PRIMARIES_BT709;
    vui.transferCharacteristics = NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
    vui.colourMatrix = NV_ENC_VUI_MATRIX_COEFFS_BT709;
    vui
}

fn load_nvenc_library() -> Result<Library> {
    // SAFETY: Loads official NVIDIA driver DLL from standard system path or PATH.
    unsafe {
        if let Ok(lib) = Library::new(Path::new(r"C:\Windows\System32\nvEncodeAPI64.dll")) {
            return Ok(lib);
        }
        Library::new("nvEncodeAPI64.dll")
            .context("Could not load nvEncodeAPI64.dll (NVIDIA driver required for NVENC)")
    }
}

fn check_nvenc(
    status: NVENCSTATUS,
    encoder: *mut c_void,
    fns: &NV_ENCODE_API_FUNCTION_LIST,
    op: &str,
) -> Result<()> {
    if status == NV_ENC_SUCCESS {
        return Ok(());
    }
    let detail = if !encoder.is_null()
        && let Some(get_err) = fns.nvEncGetLastErrorString
    {
        // SAFETY: Driver returns static NUL-terminated error string pointer valid on this thread.
        unsafe {
            let ptr = get_err(encoder);
            if !ptr.is_null() {
                std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
            } else {
                String::new()
            }
        }
    } else {
        String::new()
    };
    if detail.is_empty() {
        Err(anyhow!("{op} failed with NVENC status {status:?}"))
    } else {
        Err(anyhow!("{op} failed ({status:?}): {detail}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zlive_core::CanvasKind;
    use zlive_gpu::{Compositor, Nv12Converter};

    #[test]
    fn nvenc_encodes_both_h264_cbr_and_hevc_cqp_zero_copy() {
        let gpu = GpuContext::new(None).expect("create GpuContext");
        let mut comp = Compositor::new(&gpu).expect("Compositor");
        let conv = Nv12Converter::new(&gpu).expect("Nv12Converter");
        let surf = Nv12Surface::new(gpu.device(), 1920, 1080).expect("NV12 surface");
        comp.render_canvas(&gpu, CanvasKind::Horizontal, &[]);
        conv.convert(&gpu, comp.horizontal_srv(), &surf);

        for (codec, rc) in [
            (VideoCodec::H264, RateControlMode::Cbr { bitrate_kbps: 6000 }),
            (VideoCodec::Hevc, RateControlMode::Cqp { qp: 19 }),
        ] {
            let cfg = VideoEncoderConfig {
                width: 1920,
                height: 1080,
                fps: 60,
                keyframe_interval_secs: 2,
                codec,
                rate_control: rc,
            };
            let mut enc = NvencDx11Encoder::new(&gpu, &cfg).expect("NVENC DX11 init");
            let mut got_idr = false;
            for f in 0..5 {
                let pkt = enc
                    .encode_surface(&surf, f * 166_667, f == 0)
                    .expect("encode frame")
                    .expect("zero-delay packet");
                if f == 0 {
                    assert!(pkt.is_keyframe, "frame 0 must be IDR");
                    match codec {
                        VideoCodec::H264 => {
                            assert!(
                                crate::nalu::build_avcc_from_annex_b(&pkt.annex_b).is_some(),
                                "NVENC H.264 IDR must yield valid avcC"
                            );
                        }
                        VideoCodec::Hevc => {
                            assert!(
                                crate::nalu::build_hvcc_from_annex_b(&pkt.annex_b).is_some(),
                                "NVENC HEVC IDR must yield valid hvcC"
                            );
                        }
                    }
                }
                if pkt.is_keyframe {
                    got_idr = true;
                }
                assert!(!pkt.annex_b.is_empty());
            }
            assert!(got_idr);
        }
    }
}
