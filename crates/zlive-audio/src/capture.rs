use std::collections::VecDeque;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use tracing::{debug, warn};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync, DEVICE_STATE,
    DEVICE_STATE_ACTIVE, IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    IMMDeviceEnumerator, MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture, eConsole, eRender,
};
use windows::Win32::Media::Multimedia::{
    KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT,
};
use zlive_core::MicInputRouting;

const WAVE_FORMAT_PCM_TAG: u32 = 1;
const WAVE_FORMAT_EXTENSIBLE_TAG: u32 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_PCM_GUID: windows_core::GUID =
    windows_core::GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemAlloc,
    CoTaskMemFree,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    GetCurrentProcessId, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows_core::{HRESULT, Interface, PCWSTR, implement, w};

use crate::aac::{AAC_FRAME_SAMPLES, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

/// Maximum buffered audio per channel (3 AAC blocks = 64.0 ms stereo @ 48 kHz) to guarantee
/// tight voice/video sync without allowing WASAPI clock drift to accumulate latency.
const MAX_RING_SAMPLES: usize = AAC_FRAME_SAMPLES * AUDIO_CHANNELS as usize * 3;

/// Power-of-two physical ring capacity (~170 ms stereo @ 48 kHz) so the single producer and
/// single consumer never overwrite each other while keeping latency capped at `MAX_RING_SAMPLES`.
const RING_CAP: usize = 16_384;
const RING_MASK: usize = RING_CAP - 1;

#[derive(Debug, Clone)]
pub enum CaptureTarget {
    Microphone { device_id: Option<String> },
    SystemLoopback { exclude_self: bool },
    ProcessLoopback { pid: u32, exe_name: String },
    GameGroup { exe_names: Vec<String> },
}

struct LockFreeRing {
    buf: Box<[AtomicU32]>,
    head: AtomicUsize,
    tail: AtomicUsize,
    last_l: AtomicU32,
    last_r: AtomicU32,
}

impl Default for LockFreeRing {
    fn default() -> Self {
        let mut v = Vec::with_capacity(RING_CAP);
        for _ in 0..RING_CAP {
            v.push(AtomicU32::new(0));
        }
        Self {
            buf: v.into_boxed_slice(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            last_l: AtomicU32::new(0),
            last_r: AtomicU32::new(0),
        }
    }
}

/// Lock-free SPSC bounded stereo f32 sample buffer filled by WASAPI capture and drained by the mixer.
#[derive(Clone, Default)]
pub struct SampleRing {
    inner: Arc<LockFreeRing>,
}

impl SampleRing {
    pub fn push_interleaved(&self, samples: &[f32]) {
        let cap = MAX_RING_SAMPLES & !1;
        let tail_slice = if samples.len() > cap {
            let start = (samples.len() - cap) & !1;
            &samples[start..]
        } else {
            samples
        };

        let head = self.inner.head.load(Ordering::Acquire);
        let tail = self.inner.tail.load(Ordering::Relaxed);
        let free = RING_CAP.saturating_sub(tail.wrapping_sub(head)) & !1;
        let n = tail_slice.len().min(free) & !1;

        for (i, &sample) in tail_slice[..n].iter().enumerate() {
            self.inner.buf[tail.wrapping_add(i) & RING_MASK]
                .store(sample.to_bits(), Ordering::Relaxed);
        }
        self.inner.tail.store(tail.wrapping_add(n), Ordering::Release);
    }

    pub fn push_silence(&self, stereo_frames: usize) {
        let count = stereo_frames * 2;
        let head = self.inner.head.load(Ordering::Acquire);
        let tail = self.inner.tail.load(Ordering::Relaxed);
        let free = RING_CAP.saturating_sub(tail.wrapping_sub(head)) & !1;
        let n = count.min(free) & !1;

        for i in 0..n {
            self.inner.buf[tail.wrapping_add(i) & RING_MASK].store(0, Ordering::Relaxed);
        }
        self.inner.tail.store(tail.wrapping_add(n), Ordering::Release);
    }

    /// Reads up to `out.len()` interleaved f32 stereo samples, smoothly decaying any underrun
    /// shortfall from the last sample to prevent audible clicks on WASAPI clock drift.
    pub fn pop_into(&self, out: &mut [f32]) {
        let cap = MAX_RING_SAMPLES & !1;
        let tail = self.inner.tail.load(Ordering::Acquire);
        let mut head = self.inner.head.load(Ordering::Relaxed);
        let mut avail = tail.wrapping_sub(head);

        if avail > cap {
            head = tail.wrapping_sub(cap);
            avail = cap;
        }

        let take = avail.min(out.len()) & !1;
        for (i, slot) in out.iter_mut().take(take).enumerate() {
            let bits = self.inner.buf[head.wrapping_add(i) & RING_MASK].load(Ordering::Relaxed);
            *slot = f32::from_bits(bits);
        }
        self.inner.head.store(head.wrapping_add(take), Ordering::Release);

        if take >= 2 {
            self.inner
                .last_l
                .store(out[take - 2].to_bits(), Ordering::Relaxed);
            self.inner
                .last_r
                .store(out[take - 1].to_bits(), Ordering::Relaxed);
        }
        if take < out.len() {
            let mut l = f32::from_bits(self.inner.last_l.load(Ordering::Relaxed));
            let mut r = f32::from_bits(self.inner.last_r.load(Ordering::Relaxed));
            for frame in out[take..].as_chunks_mut::<2>().0 {
                l *= 0.85;
                r *= 0.85;
                frame[0] = l;
                frame[1] = r;
            }
            self.inner.last_l.store(l.to_bits(), Ordering::Relaxed);
            self.inner.last_r.store(r.to_bits(), Ordering::Relaxed);
        }
    }
}

fn encode_routing(r: MicInputRouting) -> u8 {
    match r {
        MicInputRouting::Auto => 0,
        MicInputRouting::Input1 => 1,
        MicInputRouting::Input2 => 2,
        MicInputRouting::MonoSum => 3,
    }
}

fn decode_routing(v: u8) -> MicInputRouting {
    match v {
        1 => MicInputRouting::Input1,
        2 => MicInputRouting::Input2,
        3 => MicInputRouting::MonoSum,
        _ => MicInputRouting::Auto,
    }
}

pub struct WasapiCaptureHandle {
    stop: Arc<AtomicBool>,
    ring: SampleRing,
    mic_routing: Arc<AtomicU8>,
    join: Option<JoinHandle<()>>,
}

impl WasapiCaptureHandle {
    pub fn start(target: CaptureTarget) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let ring = SampleRing::default();
        let mic_routing = Arc::new(AtomicU8::new(0));
        let stop_bg = Arc::clone(&stop);
        let ring_bg = ring.clone();
        let routing_bg = Arc::clone(&mic_routing);

        let join = thread::Builder::new()
            .name("zlive-wasapi-cap".to_string())
            .spawn(move || {
                capture_thread_loop(target, ring_bg, routing_bg, stop_bg);
            })
            .ok();

        Self {
            stop,
            ring,
            mic_routing,
            join,
        }
    }

    pub fn ring(&self) -> &SampleRing {
        &self.ring
    }

    pub fn set_mic_routing(&self, routing: MicInputRouting) {
        self.mic_routing
            .store(encode_routing(routing), Ordering::Relaxed);
    }
}

impl Drop for WasapiCaptureHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn capture_thread_loop(
    target: CaptureTarget,
    ring: SampleRing,
    mic_routing: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
) {
    // SAFETY: Initializes COM MTA + MMCSS "Pro Audio" priority for this dedicated WASAPI thread.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut task_idx = 0u32;
        let mmcss_handle = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_idx).ok();

        while !stop.load(Ordering::Relaxed) {
            match run_capture_session(&target, &ring, &mic_routing, &stop) {
                Ok(()) => break,
                Err(err) => {
                    debug!("WASAPI capture session ({target:?}) ended/retrying: {err:#}");
                    for _ in 0..10 {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }

        if let Some(handle) = mmcss_handle {
            let _ = AvRevertMmThreadCharacteristics(handle);
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum SampleEncoding {
    Float32,
    Pcm16,
    Pcm24,
    Pcm32,
}

#[derive(Debug, Clone, Copy)]
struct NativeCaptureFormat {
    sample_rate: u32,
    channels: usize,
    block_align: usize,
    encoding: SampleEncoding,
}

unsafe fn detect_native_format(wfx: &WAVEFORMATEX) -> Result<NativeCaptureFormat> {
    let tag = wfx.wFormatTag as u32;
    let bits = wfx.wBitsPerSample;
    let encoding = if tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
        SampleEncoding::Float32
    } else if tag == WAVE_FORMAT_PCM_TAG {
        match bits {
            16 => SampleEncoding::Pcm16,
            24 => SampleEncoding::Pcm24,
            32 => SampleEncoding::Pcm32,
            _ => return Err(anyhow!("Unsupported PCM bit depth: {bits}")),
        }
    } else if tag == WAVE_FORMAT_EXTENSIBLE_TAG {
        // SAFETY: When wFormatTag == WAVE_FORMAT_EXTENSIBLE, wfx is the header of WAVEFORMATEXTENSIBLE.
        let ext = unsafe { &*(wfx as *const WAVEFORMATEX).cast::<WAVEFORMATEXTENSIBLE>() };
        let sub = ext.SubFormat;
        if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
            SampleEncoding::Float32
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM_GUID {
            match bits {
                16 => SampleEncoding::Pcm16,
                24 => SampleEncoding::Pcm24,
                32 => SampleEncoding::Pcm32,
                _ => return Err(anyhow!("Unsupported extensible PCM bit depth: {bits}")),
            }
        } else {
            return Err(anyhow!("Unsupported WAVEFORMATEXTENSIBLE SubFormat: {sub:?}"));
        }
    } else {
        return Err(anyhow!("Unsupported WAVEFORMATEX tag: {tag}, bits: {bits}"));
    };

    Ok(NativeCaptureFormat {
        sample_rate: wfx.nSamplesPerSec.max(8000),
        channels: (wfx.nChannels as usize).max(1),
        block_align: (wfx.nBlockAlign as usize).max((wfx.nChannels as usize).max(1) * (bits as usize / 8)),
        encoding,
    })
}

#[inline]
unsafe fn read_sample_f32(ptr: *const u8, encoding: SampleEncoding) -> f32 {
    // SAFETY: Caller guarantees `ptr` points within the valid WASAPI capture buffer for the frame's channel.
    unsafe {
        match encoding {
            SampleEncoding::Float32 => ptr.cast::<f32>().read_unaligned(),
            SampleEncoding::Pcm16 => (ptr.cast::<i16>().read_unaligned() as f32) / 32768.0,
            SampleEncoding::Pcm24 => {
                let b0 = *ptr as i32;
                let b1 = *ptr.add(1) as i32;
                let b2 = (*ptr.add(2) as i8) as i32;
                let val = (b2 << 16) | (b1 << 8) | b0;
                (val as f32) / 8_388_608.0
            }
            SampleEncoding::Pcm32 => (ptr.cast::<i32>().read_unaligned() as f32) / 2_147_483_648.0,
        }
    }
}

/// Converts raw WASAPI packet bytes (any channel count & PCM/Float format) into stereo interleaved f32.
unsafe fn convert_packet_to_stereo(
    data_ptr: *const u8,
    num_frames: usize,
    fmt: NativeCaptureFormat,
    routing: MicInputRouting,
    out_stereo: &mut Vec<f32>,
) {
    out_stereo.clear();
    out_stereo.reserve(num_frames * 2);
    let ch_count = fmt.channels;
    let bps = match fmt.encoding {
        SampleEncoding::Float32 | SampleEncoding::Pcm32 => 4usize,
        SampleEncoding::Pcm24 => 3usize,
        SampleEncoding::Pcm16 => 2usize,
    };

    for f in 0..num_frames {
        let frame_ptr = unsafe { data_ptr.add(f * fmt.block_align) };
        let c0 = unsafe { read_sample_f32(frame_ptr, fmt.encoding) };
        let c1 = if ch_count >= 2 {
            unsafe { read_sample_f32(frame_ptr.add(bps), fmt.encoding) }
        } else {
            c0
        };

        let (l, r) = match routing {
            MicInputRouting::Auto => (c0, c1),
            MicInputRouting::Input1 => (c0, c0),
            MicInputRouting::Input2 => (c1, c1),
            MicInputRouting::MonoSum => {
                if ch_count == 1 {
                    (c0, c0)
                } else if ch_count == 2 {
                    let m = (c0 + c1) * 0.5;
                    (m, m)
                } else {
                    let mut sum = 0.0f32;
                    for c in 0..ch_count {
                        sum += unsafe { read_sample_f32(frame_ptr.add(c * bps), fmt.encoding) };
                    }
                    let m = sum / ch_count as f32;
                    (m, m)
                }
            }
        };
        out_stereo.push(l);
        out_stereo.push(r);
    }
}

struct CaptureResampler {
    resampler: SincFixedIn<f32>,
    chunk_size: usize,
    pending_l: VecDeque<f32>,
    pending_r: VecDeque<f32>,
    in_buf: [Vec<f32>; 2],
    out_interleaved: Vec<f32>,
}

impl CaptureResampler {
    fn new(in_rate: u32, out_rate: u32) -> Result<Self> {
        let chunk_size = 480usize;
        let ratio = f64::from(out_rate) / f64::from(in_rate);
        let params = SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };
        let resampler = SincFixedIn::<f32>::new(ratio, 2.0, params, chunk_size, 2)
            .context("Failed to create SincFixedIn capture resampler")?;
        Ok(Self {
            resampler,
            chunk_size,
            pending_l: VecDeque::with_capacity(chunk_size * 2),
            pending_r: VecDeque::with_capacity(chunk_size * 2),
            in_buf: [vec![0.0f32; chunk_size], vec![0.0f32; chunk_size]],
            out_interleaved: Vec::with_capacity(chunk_size * 4),
        })
    }

    fn push_and_resample(&mut self, stereo_in: &[f32], ring: &SampleRing) {
        for frame in stereo_in.as_chunks::<2>().0 {
            self.pending_l.push_back(frame[0]);
            self.pending_r.push_back(frame[1]);
        }
        while self.pending_l.len() >= self.chunk_size {
            for i in 0..self.chunk_size {
                self.in_buf[0][i] = self.pending_l.pop_front().unwrap_or(0.0);
                self.in_buf[1][i] = self.pending_r.pop_front().unwrap_or(0.0);
            }
            if let Ok(out) = self.resampler.process(&self.in_buf, None)
                && out.len() >= 2
            {
                let frames = out[0].len().min(out[1].len());
                self.out_interleaved.clear();
                self.out_interleaved.reserve(frames * 2);
                for i in 0..frames {
                    self.out_interleaved.push(out[0][i]);
                    self.out_interleaved.push(out[1][i]);
                }
                ring.push_interleaved(&self.out_interleaved);
            }
        }
    }
}

unsafe fn run_capture_session(
    target: &CaptureTarget,
    ring: &SampleRing,
    mic_routing: &AtomicU8,
    stop: &AtomicBool,
) -> Result<()> {
    let is_mic = matches!(target, CaptureTarget::Microphone { .. });
    let (client, is_loopback, watched_pid) = match target {
        CaptureTarget::Microphone { device_id } => {
            let client = unsafe { open_capture_endpoint_client(device_id.as_deref())? };
            (client, false, None)
        }
        CaptureTarget::SystemLoopback { exclude_self } => {
            if *exclude_self {
                let self_pid = unsafe { GetCurrentProcessId() };
                match activate_process_loopback_client(self_pid, false) {
                    Ok(client) => (client, true, None),
                    Err(err) => {
                        debug!("Exclude-self process loopback unavailable ({err:#}), using standard system loopback");
                        let client = unsafe { open_default_endpoint_client(eRender)? };
                        (client, true, None)
                    }
                }
            } else {
                let client = unsafe { open_default_endpoint_client(eRender)? };
                (client, true, None)
            }
        }
        CaptureTarget::ProcessLoopback { pid, exe_name } => {
            let resolved_pid = resolve_live_pid(*pid, exe_name)
                .ok_or_else(|| anyhow!("target audio process '{exe_name}' not active yet"))?;
            let client = activate_process_loopback_client(resolved_pid, true)?;
            (client, true, Some(resolved_pid))
        }
        CaptureTarget::GameGroup { exe_names } => {
            let resolved_pid = crate::devices::resolve_live_game_pid(exe_names)
                .ok_or_else(|| anyhow!("no saved game audio process active yet"))?;
            let client = activate_process_loopback_client(resolved_pid, true)?;
            (client, true, Some(resolved_pid))
        }
    };

    // 40 ms shared buffer in 100-ns units
    let buffer_duration_100ns = 400_000i64;
    let native_fmt: NativeCaptureFormat;
    let mut resampler: Option<CaptureResampler> = None;

    // SAFETY: Standard WASAPI shared-mode event-driven initialization on validated IAudioClient.
    unsafe {
        if is_mic {
            let mix_ptr = client
                .GetMixFormat()
                .context("IAudioClient::GetMixFormat(mic) failed")?;
            let init_res = (|| -> Result<NativeCaptureFormat> {
                let fmt = detect_native_format(&*mix_ptr)?;
                debug!(
                    "Microphone native WASAPI mix format: {} Hz, {} ch, {:?}",
                    fmt.sample_rate, fmt.channels, fmt.encoding
                );
                client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        buffer_duration_100ns,
                        0,
                        mix_ptr,
                        None,
                    )
                    .context("IAudioClient::Initialize(mic native) failed")?;
                Ok(fmt)
            })();
            CoTaskMemFree(Some(mix_ptr.cast()));
            native_fmt = init_res?;
            if native_fmt.sample_rate != AUDIO_SAMPLE_RATE {
                resampler = Some(CaptureResampler::new(
                    native_fmt.sample_rate,
                    AUDIO_SAMPLE_RATE,
                )?);
            }
        } else {
            // Loopback / Process Loopback: 48 kHz stereo IEEE float via WASAPI AUTOCONVERTPCM.
            let wave_fmt = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
                nChannels: AUDIO_CHANNELS as u16,
                nSamplesPerSec: AUDIO_SAMPLE_RATE,
                nAvgBytesPerSec: AUDIO_SAMPLE_RATE * AUDIO_CHANNELS * 4,
                nBlockAlign: (AUDIO_CHANNELS * 4) as u16,
                wBitsPerSample: 32,
                cbSize: 0,
            };

            let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            if is_loopback {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            }
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    buffer_duration_100ns,
                    0,
                    &wave_fmt,
                    None,
                )
                .context("IAudioClient::Initialize failed")?;
            native_fmt = NativeCaptureFormat {
                sample_rate: AUDIO_SAMPLE_RATE,
                channels: AUDIO_CHANNELS as usize,
                block_align: (AUDIO_CHANNELS * 4) as usize,
                encoding: SampleEncoding::Float32,
            };
        }

        let event = CreateEventW(None, false, false, PCWSTR::null())
            .context("CreateEventW(WASAPI) failed")?;
        if let Err(err) = client.SetEventHandle(event) {
            let _ = CloseHandle(event);
            return Err(err).context("IAudioClient::SetEventHandle failed");
        }

        let capture: IAudioCaptureClient = match client.GetService() {
            Ok(c) => c,
            Err(err) => {
                let _ = CloseHandle(event);
                return Err(err).context("IAudioClient::GetService::<IAudioCaptureClient> failed");
            }
        };

        if let Err(err) = client.Start() {
            let _ = CloseHandle(event);
            return Err(err).context("IAudioClient::Start failed");
        }

        let proc_handle = watched_pid.and_then(|p| OpenProcess(PROCESS_SYNCHRONIZE, false, p).ok());
        let mut stereo_scratch: Vec<f32> = Vec::with_capacity(2048);
        let mut loop_result = Ok(());
        while !stop.load(Ordering::Relaxed) {
            let wait = WaitForSingleObject(event, 40);
            if wait != WAIT_OBJECT_0 {
                // If the target root process exited (e.g. Chrome/Spotify closed and reopened),
                // exit this session so `capture_thread_loop` re-attaches to the new PID.
                if let Some(h) = proc_handle
                    && WaitForSingleObject(h, 0) == WAIT_OBJECT_0
                {
                    loop_result = Err(anyhow!("target audio process exited; reattaching"));
                    break;
                }
                // Silent idle period on loopback devices is normal when no app plays audio.
                continue;
            }
            loop {
                let packet_frames = match capture.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(err) => {
                        loop_result = Err(err).context("GetNextPacketSize failed");
                        break;
                    }
                };
                if packet_frames == 0 {
                    break;
                }

                let mut data_ptr = std::ptr::null_mut::<u8>();
                let mut num_frames = 0u32;
                let mut pkt_flags = 0u32;
                if let Err(err) = capture.GetBuffer(
                    &mut data_ptr,
                    &mut num_frames,
                    &mut pkt_flags,
                    None,
                    None,
                ) {
                    loop_result = Err(err).context("IAudioCaptureClient::GetBuffer failed");
                    break;
                }

                if num_frames > 0 {
                    if (pkt_flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null() {
                        let out_frames = if native_fmt.sample_rate == AUDIO_SAMPLE_RATE {
                            num_frames as usize
                        } else {
                            ((num_frames as u64 * AUDIO_SAMPLE_RATE as u64)
                                / native_fmt.sample_rate as u64)
                                .max(1) as usize
                        };
                        ring.push_silence(out_frames);
                    } else {
                        let routing = if is_mic {
                            decode_routing(mic_routing.load(Ordering::Relaxed))
                        } else {
                            MicInputRouting::Auto
                        };
                        convert_packet_to_stereo(
                            data_ptr,
                            num_frames as usize,
                            native_fmt,
                            routing,
                            &mut stereo_scratch,
                        );
                        if let Some(rs) = resampler.as_mut() {
                            rs.push_and_resample(&stereo_scratch, ring);
                        } else {
                            ring.push_interleaved(&stereo_scratch);
                        }
                    }
                }

                if let Err(err) = capture.ReleaseBuffer(num_frames) {
                    loop_result = Err(err).context("ReleaseBuffer failed");
                    break;
                }
            }
            if loop_result.is_err() {
                break;
            }
        }

        let _ = client.Stop();
        if let Some(h) = proc_handle {
            let _ = CloseHandle(h);
        }
        let _ = CloseHandle(event);
        loop_result
    }
}

unsafe fn open_capture_endpoint_client(device_id: Option<&str>) -> Result<IAudioClient> {
    // SAFETY: Standard MMDeviceEnumerator activation of either a specific endpoint ID or default eCapture.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .context("CoCreateInstance(MMDeviceEnumerator) failed")?;
        if let Some(id) = device_id
            && !id.is_empty()
        {
            let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
            let device = enumerator
                .GetDevice(PCWSTR(wide.as_ptr()))
                .with_context(|| format!("Configured microphone '{id}' unavailable; waiting for reconnect"))?;
            let state = device.GetState().unwrap_or(DEVICE_STATE(0));
            if state != DEVICE_STATE_ACTIVE {
                return Err(anyhow!(
                    "Configured microphone '{id}' not active (state={state:?}); waiting for reconnect"
                ));
            }
            return device
                .Activate(CLSCTX_ALL, None)
                .context("IMMDevice::Activate::<IAudioClient> (selected mic) failed");
        }
        let device = enumerator
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .context("GetDefaultAudioEndpoint(eCapture) failed")?;
        device
            .Activate(CLSCTX_ALL, None)
            .context("IMMDevice::Activate::<IAudioClient> failed")
    }
}

unsafe fn open_default_endpoint_client(
    flow: windows::Win32::Media::Audio::EDataFlow,
) -> Result<IAudioClient> {
    // SAFETY: Standard MMDeviceEnumerator activation of default capture/render endpoint.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .context("CoCreateInstance(MMDeviceEnumerator) failed")?;
        let device = enumerator
            .GetDefaultAudioEndpoint(flow, eConsole)
            .context("GetDefaultAudioEndpoint failed")?;
        device
            .Activate(CLSCTX_ALL, None)
            .context("IMMDevice::Activate::<IAudioClient> failed")
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct LoopbackCompletionHandler {
    tx: Mutex<Option<mpsc::Sender<Result<IAudioClient>>>>,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for LoopbackCompletionHandler_Impl {
    fn ActivateCompleted(
        &self,
        activateoperation: windows::core::Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let res = (|| -> Result<IAudioClient> {
            let op = activateoperation
                .as_ref()
                .ok_or_else(|| anyhow!("ActivateCompleted received null operation"))?;
            let mut hr = HRESULT(0);
            let mut unk = None;
            // SAFETY: Reads activation result from completed COM async operation.
            unsafe {
                op.GetActivateResult(&mut hr, &mut unk)
                    .context("GetActivateResult failed")?;
            }
            if hr.is_err() {
                return Err(anyhow!("Process loopback activation failed: 0x{:08X}", hr.0 as u32));
            }
            let unk = unk.ok_or_else(|| anyhow!("Activated interface is null"))?;
            unk.cast::<IAudioClient>()
                .context("Activated object does not implement IAudioClient")
        })();

        if let Ok(mut slot) = self.tx.lock()
            && let Some(tx) = slot.take()
        {
            let _ = tx.send(res);
        }
        Ok(())
    }
}

/// Activates a Windows 10 2004+ / Windows 11 virtual WASAPI Process Loopback `IAudioClient`
/// capturing either ONLY `pid`'s process tree (`include_target = true`) or everything EXCEPT it (`false`).
pub fn activate_process_loopback_client(pid: u32, include_target: bool) -> Result<IAudioClient> {
    let mode = if include_target {
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
    } else {
        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
    };

    let activation_params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: mode,
            },
        },
    };

    let blob_size = size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>();
    // SAFETY: Packs AUDIOCLIENT_ACTIVATION_PARAMS into a COM VT_BLOB PROPVARIANT for ActivateAudioInterfaceAsync.
    let (tx, rx) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = LoopbackCompletionHandler {
        tx: Mutex::new(Some(tx)),
    }
    .into();

    unsafe {
        let blob_ptr = CoTaskMemAlloc(blob_size).cast::<u8>();
        if blob_ptr.is_null() {
            return Err(anyhow!("CoTaskMemAlloc failed for process loopback blob"));
        }
        std::ptr::copy_nonoverlapping(
            (&activation_params as *const AUDIOCLIENT_ACTIVATION_PARAMS).cast::<u8>(),
            blob_ptr,
            blob_size,
        );

        let mut propvar = PROPVARIANT::default();
        let inner = &mut propvar.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob.cbSize = blob_size as u32;
        inner.Anonymous.blob.pBlobData = blob_ptr;

        let op_res = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&propvar),
            &handler,
        );

        // Free our manually allocated blob memory cleanly after ActivateAudioInterfaceAsync copies it.
        CoTaskMemFree(Some(blob_ptr.cast()));
        std::mem::forget(propvar);

        let _op = op_res.context("ActivateAudioInterfaceAsync(PROCESS_LOOPBACK) failed")?;
    }

    match rx.recv_timeout(Duration::from_secs(3)) {
        Ok(res) => res,
        Err(err) => {
            warn!("ActivateAudioInterfaceAsync timed out: {err}");
            Err(anyhow!("Process loopback activation timed out"))
        }
    }
}

fn resolve_live_pid(pid_hint: u32, exe_name: &str) -> Option<u32> {
    if let Some(root_pid) = crate::devices::resolve_root_pid_for_exe(pid_hint, exe_name) {
        return Some(root_pid);
    }
    crate::devices::enumerate_audio_apps()
        .into_iter()
        .find(|a| a.exe_name.eq_ignore_ascii_case(exe_name))
        .map(|a| a.pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_ring_caps_latency_at_64ms_and_preserves_stereo_alignment() {
        let ring = SampleRing::default();
        assert_eq!(MAX_RING_SAMPLES, AAC_FRAME_SAMPLES * 2 * 3);

        // Push 200 ms of interleaved stereo audio -> ring must trim to 64 ms keeping L/R pairs aligned.
        let mut input = Vec::with_capacity(MAX_RING_SAMPLES * 4);
        for i in 0..(MAX_RING_SAMPLES * 2) {
            input.push(1.0); // L
            input.push(-1.0); // R
            let _ = i;
        }
        ring.push_interleaved(&input);

        let mut drained = vec![0.0f32; MAX_RING_SAMPLES + 128];
        ring.pop_into(&mut drained);
        // First MAX_RING_SAMPLES must be alternating (1.0, -1.0); remainder smoothly decays toward 0.0.
        assert_eq!(drained[0], 1.0);
        assert_eq!(drained[1], -1.0);
        assert_eq!(drained[MAX_RING_SAMPLES - 2], 1.0);
        assert_eq!(drained[MAX_RING_SAMPLES - 1], -1.0);
        assert!((drained[MAX_RING_SAMPLES] - 0.85).abs() < 1e-5);
        assert!(drained.last().copied().unwrap().abs() < 1e-3);
    }
}
