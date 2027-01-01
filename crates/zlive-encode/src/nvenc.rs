use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{NonNull, null_mut};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use libloading::{Library, Symbol};
use rusty_nvenc::abi::*;
use tracing::info;
use windows::core::Interface;
use zlive_core::{EncoderQualityPreset, VideoCodec};
use zlive_gpu::{GpuContext, Nv12Surface, P010Surface};

use crate::{EncodeError, EncodedVideoPacket, RateControlMode, VideoEncoderConfig};

const SURFACE_POOL_LEN: usize = 4;

struct SurfaceSlot {
    registered: NV_ENC_REGISTERED_PTR,
    surface_ptr: usize,
    bitstream: NV_ENC_OUTPUT_PTR,
}

struct PendingNvencOutput {
    mapped_resource: NV_ENC_INPUT_PTR,
    bitstream: NV_ENC_OUTPUT_PTR,
}

/// Zero-CUDA Direct3D 11 hardware encoder dynamically loading `nvEncodeAPI64.dll` (ABI 12.1).
/// Uses purely the dedicated NVENC silicon on NVIDIA GPUs so CUDA/3D game FPS stay untouched.
pub struct NvencDx11Encoder {
    _library: Library,
    fns: NV_ENCODE_API_FUNCTION_LIST,
    encoder: NonNull<c_void>,
    codec: VideoCodec,
    ten_bit: bool,
    width: u32,
    height: u32,
    frame_duration_100ns: i64,
    b_frames: u32,
    sequence_headers: Vec<u8>,
    frame_counter: u32,
    slots: Vec<SurfaceSlot>,
    pending_outputs: VecDeque<PendingNvencOutput>,
    submitted_pts: VecDeque<i64>,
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

        let b_frames = match (cfg.codec, cfg.rate_control) {
            (VideoCodec::Av1, _) => 0,
            (_, RateControlMode::Cbr { .. }) => 2,
            (_, RateControlMode::Cqp { .. }) => 0,
        };
        let ten_bit = cfg.ten_bit && matches!(cfg.codec, VideoCodec::Hevc | VideoCodec::Av1);
        let mut instance = Self {
            _library: library,
            fns,
            encoder,
            codec: cfg.codec,
            ten_bit,
            width: (cfg.width & !1).max(2),
            height: (cfg.height & !1).max(2),
            frame_duration_100ns: 10_000_000 / cfg.fps.max(1) as i64,
            b_frames,
            sequence_headers: Vec::new(),
            frame_counter: 0,
            slots: Vec::with_capacity(SURFACE_POOL_LEN),
            pending_outputs: VecDeque::with_capacity(SURFACE_POOL_LEN),
            submitted_pts: VecDeque::with_capacity(SURFACE_POOL_LEN + 2),
        };

        instance.initialize_session(cfg)?;
        info!(
            codec = cfg.codec.label(),
            width = instance.width,
            height = instance.height,
            fps = cfg.fps,
            b_frames = instance.b_frames,
            rate_control = ?cfg.rate_control,
            "Initialized zero-CUDA NVENC DX11 encoder"
        );
        Ok(instance)
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    pub fn is_ten_bit(&self) -> bool {
        self.ten_bit
    }

    pub fn backend_name(&self) -> &'static str {
        match (self.codec, self.ten_bit) {
            (VideoCodec::H264, _) => "NVENC H.264 (DX11 Zero-Copy)",
            (VideoCodec::Hevc, true) => "NVENC HEVC 10-bit (DX11 Zero-Copy)",
            (VideoCodec::Hevc, false) => "NVENC HEVC (DX11 Zero-Copy)",
            (VideoCodec::Av1, true) => "NVENC AV1 10-bit (DX11 Zero-Copy)",
            (VideoCodec::Av1, false) => "NVENC AV1 (DX11 Zero-Copy)",
        }
    }

    pub fn sequence_headers_annex_b(&self) -> &[u8] {
        &self.sequence_headers
    }

    fn initialize_session(&mut self, cfg: &VideoEncoderConfig) -> Result<()> {
        let codec_guid = match cfg.codec {
            VideoCodec::H264 => NV_ENC_CODEC_H264_GUID,
            VideoCodec::Hevc => NV_ENC_CODEC_HEVC_GUID,
            VideoCodec::Av1 => NV_ENC_CODEC_AV1_GUID,
        };
        let profile_guid = match (cfg.codec, self.ten_bit) {
            (VideoCodec::H264, _) => NV_ENC_H264_PROFILE_HIGH_GUID,
            (VideoCodec::Hevc, true) => NV_ENC_HEVC_PROFILE_MAIN10_GUID,
            (VideoCodec::Hevc, false) => NV_ENC_HEVC_PROFILE_MAIN_GUID,
            (VideoCodec::Av1, _) => NV_ENC_AV1_PROFILE_MAIN_GUID,
        };
        // P5 (Balanced) or P6 (MaxQuality) runs strictly on dedicated NVENC silicon (0% CUDA)
        // for both CBR streaming (with 2 B-frames) and CQP gameplay recording.
        let (preset_guid, multipass) = match cfg.quality_preset {
            EncoderQualityPreset::Balanced => {
                (NV_ENC_PRESET_P5_GUID, NV_ENC_TWO_PASS_QUARTER_RESOLUTION)
            }
            EncoderQualityPreset::MaxQuality => {
                (NV_ENC_PRESET_P6_GUID, NV_ENC_TWO_PASS_FULL_RESOLUTION)
            }
        };
        let tuning = NV_ENC_TUNING_INFO_HIGH_QUALITY;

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
        // Live CBR streaming uses 2 B-frames (`frameIntervalP = 3`) for ~15-25% higher visual
        // quality at the same bitrate across all platforms; CQP recording stays at 0 B-frames.
        enc_cfg.frameIntervalP = (self.b_frames + 1) as i32;

        match cfg.rate_control {
            RateControlMode::Cbr { bitrate_kbps } => {
                let bps = bitrate_kbps.saturating_mul(1000);
                enc_cfg.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CBR;
                enc_cfg.rcParams.averageBitRate = bps;
                enc_cfg.rcParams.maxBitRate = bps;
                enc_cfg.rcParams.vbvBufferSize = bps;
                enc_cfg.rcParams.vbvInitialDelay = bps / 2;
                enc_cfg.rcParams.multiPass = multipass;
                enc_cfg.rcParams.bitfields =
                    NV_ENC_RC_PARAMS::enableAQ.insert(enc_cfg.rcParams.bitfields, 1);
                enc_cfg.rcParams.bitfields =
                    NV_ENC_RC_PARAMS::aqStrength.insert(enc_cfg.rcParams.bitfields, 8);
            }
            RateControlMode::Cqp { qp } => {
                if cfg.codec == VideoCodec::Av1 {
                    // AV1 quantizer index runs 0..=255 (map 14..=26 slider scale -> ~70..=130).
                    let q = ((qp as u32) * 5).clamp(40, 180);
                    enc_cfg.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CONSTQP;
                    enc_cfg.rcParams.constQP = NV_ENC_QP {
                        qpInterP: q,
                        qpInterB: q,
                        qpIntra: q.saturating_sub(8).max(32),
                    };
                } else {
                    let q = (qp as u32).clamp(12, 34);
                    enc_cfg.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CONSTQP;
                    enc_cfg.rcParams.constQP = NV_ENC_QP {
                        qpInterP: q,
                        qpInterB: q,
                        qpIntra: q.saturating_sub(1).max(10),
                    };
                }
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
        enc_cfg.rcParams.bitfields = NV_ENC_RC_PARAMS::zeroReorderDelay.insert(
            enc_cfg.rcParams.bitfields,
            u32::from(self.b_frames == 0),
        );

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
                    if self.ten_bit {
                        hevc.bitfields =
                            NV_ENC_CONFIG_HEVC::pixelBitDepthMinus8.insert(hevc.bitfields, 2);
                    }
                    hevc.hevcVUIParameters = bt709_vui_params();
                }
                VideoCodec::Av1 => {
                    let av1 = &mut enc_cfg.encodeCodecConfig.av1Config;
                    av1.idrPeriod = gop_frames;
                    av1.bitfields = NV_ENC_CONFIG_AV1::outputAnnexBFormat.insert(av1.bitfields, 0);
                    av1.bitfields = NV_ENC_CONFIG_AV1::repeatSeqHdr.insert(av1.bitfields, 1);
                    av1.bitfields = NV_ENC_CONFIG_AV1::chromaFormatIDC.insert(av1.bitfields, 1);
                    let depth_minus8 = if self.ten_bit { 2 } else { 0 };
                    av1.bitfields = NV_ENC_CONFIG_AV1::inputPixelBitDepthMinus8
                        .insert(av1.bitfields, depth_minus8);
                    av1.bitfields =
                        NV_ENC_CONFIG_AV1::pixelBitDepthMinus8.insert(av1.bitfields, depth_minus8);
                    av1.colorPrimaries = NV_ENC_VUI_COLOR_PRIMARIES_BT709;
                    av1.transferCharacteristics = NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
                    av1.matrixCoefficients = NV_ENC_VUI_MATRIX_COEFFS_BT709;
                    av1.colorRange = 0;
                    av1.chromaSamplePosition = 1;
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
        init.bufferFormat = if self.ten_bit {
            NV_ENC_BUFFER_FORMAT_YUV420_10BIT
        } else {
            NV_ENC_BUFFER_FORMAT_NV12
        };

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
    ) -> Result<Vec<EncodedVideoPacket>> {
        self.encode_texture(
            surface.texture().as_raw(),
            surface.dimensions(),
            pts_100ns,
            force_idr,
        )
    }

    pub fn encode_p010_surface(
        &mut self,
        surface: &P010Surface,
        pts_100ns: i64,
        force_idr: bool,
    ) -> Result<Vec<EncodedVideoPacket>> {
        self.encode_texture(
            surface.texture().as_raw(),
            surface.dimensions(),
            pts_100ns,
            force_idr,
        )
    }

    fn encode_texture(
        &mut self,
        ptr_raw: *mut c_void,
        dims: (u32, u32),
        pts_100ns: i64,
        force_idr: bool,
    ) -> Result<Vec<EncodedVideoPacket>> {
        let ptr_key = ptr_raw as usize;

        let slot_idx = if let Some(idx) = self.slots.iter().position(|s| s.surface_ptr == ptr_key) {
            idx
        } else {
            self.register_slot(ptr_raw, dims)?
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

        // Shift input PTS by `+b_frames * frame_duration` so reordered output `pts >= dts >= 0`
        // ALWAYS, guaranteeing non-negative FLV 24-bit CTS and ISO BMFF `ctts` offsets.
        let base_pts = pts_100ns.max(0);
        let reorder_offset = self.b_frames as i64 * self.frame_duration_100ns;
        let shifted_pts = base_pts.saturating_add(reorder_offset);

        // SAFETY: Maps registered DX11 NV12 texture for encoding, runs hardware encode, and drains
        // all ready bitstreams in FIFO order (handling `NV_ENC_ERR_NEED_MORE_INPUT` for B-frames).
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
            pic.inputTimeStamp = shifted_pts as u64;
            pic.inputDuration = self.frame_duration_100ns.max(1) as u64;
            pic.inputBuffer = map_res.mappedResource;
            pic.outputBitstream = slot.bitstream;
            pic.bufferFmt = map_res.mappedBufferFmt;
            pic.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
            if force_idr {
                pic.encodePicFlags = NV_ENC_PIC_FLAG_FORCEIDR.0 | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS.0;
            }

            let enc_res = encode_fn(self.encoder.as_ptr(), &mut pic);
            if enc_res == NV_ENC_ERR_NEED_MORE_INPUT {
                self.submitted_pts.push_back(base_pts);
                self.pending_outputs.push_back(PendingNvencOutput {
                    mapped_resource: map_res.mappedResource,
                    bitstream: slot.bitstream,
                });
                return Ok(Vec::new());
            }
            if enc_res != NV_ENC_SUCCESS {
                let _ = unmap_fn(self.encoder.as_ptr(), map_res.mappedResource);
                check_nvenc(enc_res, self.encoder.as_ptr(), &self.fns, "nvEncEncodePicture")?;
            }

            self.submitted_pts.push_back(base_pts);
            self.pending_outputs.push_back(PendingNvencOutput {
                mapped_resource: map_res.mappedResource,
                bitstream: slot.bitstream,
            });

            let mut out_packets = Vec::with_capacity(self.pending_outputs.len());
            let mut to_unmap = Vec::with_capacity(self.pending_outputs.len());
            while let Some(pending) = self.pending_outputs.pop_front() {
                let mut lock_bs = NV_ENC_LOCK_BITSTREAM::ZERO;
                lock_bs.version = NV_ENC_LOCK_BITSTREAM_VER;
                lock_bs.outputBitstream = pending.bitstream;

                let lock_res = lock_bs_fn(self.encoder.as_ptr(), &mut lock_bs);
                if lock_res != NV_ENC_SUCCESS {
                    let _ = unmap_fn(self.encoder.as_ptr(), pending.mapped_resource);
                    for &res in &to_unmap {
                        let _ = unmap_fn(self.encoder.as_ptr(), res);
                    }
                    check_nvenc(lock_res, self.encoder.as_ptr(), &self.fns, "nvEncLockBitstream")?;
                }

                let size = lock_bs.bitstreamSizeInBytes as usize;
                let annex_b: Arc<[u8]> = if size > 0 && !lock_bs.bitstreamBufferPtr.is_null() {
                    Arc::from(std::slice::from_raw_parts(
                        lock_bs.bitstreamBufferPtr.cast::<u8>(),
                        size,
                    ))
                } else {
                    Arc::from([])
                };
                let is_keyframe = matches!(
                    lock_bs.pictureType,
                    NV_ENC_PIC_TYPE_IDR | NV_ENC_PIC_TYPE_I
                );
                let out_dts = self.submitted_pts.pop_front().unwrap_or(base_pts);
                let out_pts = (lock_bs.outputTimeStamp as i64).max(out_dts);

                let _ = unlock_bs_fn(self.encoder.as_ptr(), pending.bitstream);
                to_unmap.push(pending.mapped_resource);

                if !annex_b.is_empty() {
                    out_packets.push(EncodedVideoPacket {
                        codec: self.codec,
                        pts_100ns: out_pts,
                        dts_100ns: out_dts,
                        duration_100ns: self.frame_duration_100ns,
                        is_keyframe,
                        annex_b,
                    });
                }
            }
            for res in to_unmap {
                let _ = unmap_fn(self.encoder.as_ptr(), res);
            }

            Ok(out_packets)
        }
    }

    fn register_slot(&mut self, ptr_raw: *mut c_void, (sw, sh): (u32, u32)) -> Result<usize> {
        let reg_fn = self
            .fns
            .nvEncRegisterResource
            .ok_or_else(|| anyhow!("nvEncRegisterResource missing"))?;
        let create_bs_fn = self
            .fns
            .nvEncCreateBitstreamBuffer
            .ok_or_else(|| anyhow!("nvEncCreateBitstreamBuffer missing"))?;

        let mut reg = NV_ENC_REGISTER_RESOURCE::ZERO;
        reg.version = NV_ENC_REGISTER_RESOURCE_VER;
        reg.resourceType = NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
        reg.width = sw;
        reg.height = sh;
        reg.pitch = 0;
        reg.resourceToRegister = ptr_raw;
        reg.bufferFormat = if self.ten_bit {
            NV_ENC_BUFFER_FORMAT_YUV420_10BIT
        } else {
            NV_ENC_BUFFER_FORMAT_NV12
        };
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
        // SAFETY: Flushes any buffered B-frames with `NV_ENC_PIC_FLAG_EOS` so the NVIDIA driver
        // never deadlocks on teardown, then unmaps, unregisters, frees bitstreams, and destroys.
        unsafe {
            if !self.pending_outputs.is_empty() {
                if let Some(encode_fn) = self.fns.nvEncEncodePicture {
                    let mut eos = NV_ENC_PIC_PARAMS::ZERO;
                    eos.version = NV_ENC_PIC_PARAMS_VER;
                    eos.encodePicFlags = NV_ENC_PIC_FLAG_EOS.0;
                    let _ = encode_fn(self.encoder.as_ptr(), &mut eos);
                }
                let mut to_unmap = Vec::with_capacity(self.pending_outputs.len());
                while let Some(pending) = self.pending_outputs.pop_front() {
                    if let (Some(lock_bs_fn), Some(unlock_bs_fn)) =
                        (self.fns.nvEncLockBitstream, self.fns.nvEncUnlockBitstream)
                    {
                        let mut lock_bs = NV_ENC_LOCK_BITSTREAM::ZERO;
                        lock_bs.version = NV_ENC_LOCK_BITSTREAM_VER;
                        lock_bs.outputBitstream = pending.bitstream;
                        if lock_bs_fn(self.encoder.as_ptr(), &mut lock_bs) == NV_ENC_SUCCESS {
                            let _ = unlock_bs_fn(self.encoder.as_ptr(), pending.bitstream);
                        }
                    }
                    to_unmap.push(pending.mapped_resource);
                }
                if let Some(unmap) = self.fns.nvEncUnmapInputResource {
                    for res in to_unmap {
                        let _ = unmap(self.encoder.as_ptr(), res);
                    }
                }
            }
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

/// Probes whether the active NVIDIA GPU supports hardware AV1 NVENC encoding (RTX 40+).
pub fn nvenc_supports_av1(gpu: &GpuContext) -> bool {
    let Ok(library) = load_nvenc_library() else {
        return false;
    };
    let mut fns = NV_ENCODE_API_FUNCTION_LIST::ZERO;
    fns.version = NV_ENCODE_API_FUNCTION_LIST_VER;
    // SAFETY: Queries NVENC encode GUIDs on a temporary DX11 session and destroys it immediately.
    unsafe {
        let Ok(create_inst) = library.get::<NvEncodeAPICreateInstanceFn>(b"NvEncodeAPICreateInstance\0") else {
            return false;
        };
        if create_inst(&mut fns) != NV_ENC_SUCCESS {
            return false;
        }
        let (Some(open_fn), Some(destroy_fn), Some(count_fn), Some(guids_fn)) = (
            fns.nvEncOpenEncodeSessionEx,
            fns.nvEncDestroyEncoder,
            fns.nvEncGetEncodeGUIDCount,
            fns.nvEncGetEncodeGUIDs,
        ) else {
            return false;
        };
        let mut open_params = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS::ZERO;
        open_params.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
        open_params.deviceType = NV_ENC_DEVICE_TYPE_DIRECTX;
        open_params.device = gpu.device().as_raw();
        open_params.apiVersion = NVENCAPI_VERSION;
        let mut enc: *mut c_void = null_mut();
        if open_fn(&mut open_params, &mut enc) != NV_ENC_SUCCESS || enc.is_null() {
            return false;
        }
        let mut count = 0u32;
        let mut supported = false;
        if count_fn(enc, &mut count) == NV_ENC_SUCCESS && count > 0 {
            let mut guids = vec![GUID::ZERO; count as usize];
            let mut written = 0u32;
            if guids_fn(enc, guids.as_mut_ptr(), count, &mut written) == NV_ENC_SUCCESS {
                supported = guids[..written as usize].contains(&NV_ENC_CODEC_AV1_GUID);
            }
        }
        let _ = destroy_fn(enc);
        supported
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
) -> std::result::Result<(), EncodeError> {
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
    let status_str = format!("{op}: {status:?}");
    if status == NV_ENC_ERR_OUT_OF_MEMORY || status == NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY {
        return Err(EncodeError::NvencOutOfSessions { detail });
    }
    if status == NV_ENC_ERR_DEVICE_NOT_EXIST {
        return Err(EncodeError::DeviceLost { detail });
    }
    Err(EncodeError::NvencUnavailable {
        status: status_str,
        detail,
    })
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
        let surfs = [
            Nv12Surface::new(gpu.device(), 1920, 1080).expect("NV12 surface 0"),
            Nv12Surface::new(gpu.device(), 1920, 1080).expect("NV12 surface 1"),
            Nv12Surface::new(gpu.device(), 1920, 1080).expect("NV12 surface 2"),
            Nv12Surface::new(gpu.device(), 1920, 1080).expect("NV12 surface 3"),
        ];
        comp.render_canvas(&gpu, CanvasKind::Horizontal, &[]);
        for s in &surfs {
            conv.convert(&gpu, comp.horizontal_srv(), s);
        }

        for (codec, rc, expect_bframes) in [
            (
                VideoCodec::H264,
                RateControlMode::Cbr { bitrate_kbps: 6000 },
                true,
            ),
            (
                VideoCodec::Hevc,
                RateControlMode::Cbr { bitrate_kbps: 6000 },
                true,
            ),
            (VideoCodec::Hevc, RateControlMode::Cqp { qp: 19 }, false),
        ] {
            let cfg = VideoEncoderConfig {
                width: 1920,
                height: 1080,
                fps: 60,
                keyframe_interval_secs: 2,
                codec,
                rate_control: rc,
                quality_preset: EncoderQualityPreset::Balanced,
                ten_bit: false,
            };
            let mut enc = NvencDx11Encoder::new(&gpu, &cfg).expect("NVENC DX11 init");
            let mut got_idr = false;
            let mut saw_positive_cts = false;
            let mut total_pkts = 0usize;
            let mut prev_dts = -1i64;
            for f in 0..12i64 {
                let pkts = enc
                    .encode_surface(&surfs[(f as usize) % surfs.len()], f * 166_667, f == 0)
                    .expect("encode frame");
                for pkt in pkts {
                    assert!(
                        pkt.dts_100ns > prev_dts,
                        "DTS must be strictly monotonic ({} <= {})",
                        pkt.dts_100ns,
                        prev_dts
                    );
                    assert!(
                        pkt.pts_100ns >= pkt.dts_100ns,
                        "PTS ({}) must be >= DTS ({})",
                        pkt.pts_100ns,
                        pkt.dts_100ns
                    );
                    prev_dts = pkt.dts_100ns;
                    if pkt.pts_100ns > pkt.dts_100ns {
                        saw_positive_cts = true;
                    }
                    if total_pkts == 0 {
                        assert!(pkt.is_keyframe, "first emitted packet must be IDR");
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
                            VideoCodec::Av1 => {
                                assert!(
                                    crate::nalu::build_av1c_from_obus(&pkt.annex_b).is_some(),
                                    "NVENC AV1 keyframe must yield valid av1C"
                                );
                            }
                        }
                    }
                    if pkt.is_keyframe {
                        got_idr = true;
                    }
                    assert!(!pkt.annex_b.is_empty());
                    total_pkts += 1;
                }
            }
            assert!(got_idr);
            assert!(total_pkts >= 9, "expected at least 9 emitted packets, got {total_pkts}");
        assert_eq!(
            saw_positive_cts, expect_bframes,
            "B-frame CTS mismatch for {codec:?} {rc:?}"
        );
        }
    }

    #[test]
    fn nvenc_encodes_hevc_10bit_p010_zero_copy() {
        let gpu = GpuContext::new(None).expect("create GpuContext");
        let cfg = VideoEncoderConfig {
            width: 1920,
            height: 1080,
            fps: 60,
            keyframe_interval_secs: 2,
            codec: VideoCodec::Hevc,
            rate_control: RateControlMode::Cqp { qp: 19 },
            quality_preset: EncoderQualityPreset::Balanced,
            ten_bit: true,
        };
        let mut enc = NvencDx11Encoder::new(&gpu, &cfg).expect("NVENC 10-bit HEVC init");
        assert_eq!(enc.backend_name(), "NVENC HEVC 10-bit (DX11 Zero-Copy)");
        let p010 = P010Surface::new(gpu.device(), 1920, 1080).expect("P010 surface");
        let pkts = enc.encode_p010_surface(&p010, 0, true).expect("encode P010");
        assert!(!pkts.is_empty());
        assert!(pkts[0].is_keyframe);
    }
}
