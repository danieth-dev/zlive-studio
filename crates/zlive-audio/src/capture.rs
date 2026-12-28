use std::collections::VecDeque;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use tracing::{debug, warn};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    IMMDeviceEnumerator, MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, eCapture, eConsole, eRender,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemAlloc,
    CoTaskMemFree,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    GetCurrentProcessId, WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows_core::{HRESULT, Interface, PCWSTR, implement, w};

use crate::aac::{AAC_FRAME_SAMPLES, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

/// Maximum buffered audio per channel (3 AAC blocks = 64.0 ms stereo @ 48 kHz) to guarantee
/// tight voice/video sync without allowing WASAPI clock drift to accumulate latency.
const MAX_RING_SAMPLES: usize = AAC_FRAME_SAMPLES * AUDIO_CHANNELS as usize * 3;

#[derive(Debug, Clone)]
pub enum CaptureTarget {
    Microphone { device_id: Option<String> },
    SystemLoopback { exclude_self: bool },
    ProcessLoopback { pid: u32, exe_name: String },
}

/// Shared bounded stereo f32 sample buffer filled by a WASAPI capture thread and drained by the mixer.
#[derive(Clone, Default)]
pub struct SampleRing {
    inner: Arc<Mutex<VecDeque<f32>>>,
}

impl SampleRing {
    pub fn push_interleaved(&self, samples: &[f32]) {
        let cap = MAX_RING_SAMPLES & !1;
        let tail = if samples.len() > cap {
            let start = (samples.len() - cap) & !1;
            &samples[start..]
        } else {
            samples
        };
        if let Ok(mut guard) = self.inner.lock() {
            if guard.len() + tail.len() > cap {
                let overflow = (guard.len() + tail.len()).saturating_sub(cap);
                let drop_count = (overflow + 1) & !1; // Keep L/R stereo alignment!
                let drain_n = drop_count.min(guard.len());
                guard.drain(..drain_n);
            }
            guard.extend(tail.iter().copied());
        }
    }

    pub fn push_silence(&self, stereo_frames: usize) {
        if let Ok(mut guard) = self.inner.lock() {
            let count = stereo_frames * 2;
            if guard.len() + count > MAX_RING_SAMPLES {
                let overflow = (guard.len() + count).saturating_sub(MAX_RING_SAMPLES);
                let drop_count = ((overflow + 1) & !1).min(guard.len());
                guard.drain(..drop_count);
            }
            let new_len = guard.len() + count;
            guard.resize(new_len, 0.0);
        }
    }

    /// Reads up to `out.len()` interleaved f32 stereo samples, zero-filling any shortfall.
    pub fn pop_into(&self, out: &mut [f32]) {
        out.fill(0.0);
        if let Ok(mut guard) = self.inner.lock() {
            let avail = guard.len().min(out.len()) & !1;
            for sample in out.iter_mut().take(avail) {
                if let Some(v) = guard.pop_front() {
                    *sample = v;
                }
            }
        }
    }
}

pub struct WasapiCaptureHandle {
    stop: Arc<AtomicBool>,
    ring: SampleRing,
    join: Option<JoinHandle<()>>,
}

impl WasapiCaptureHandle {
    pub fn start(target: CaptureTarget) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let ring = SampleRing::default();
        let stop_bg = Arc::clone(&stop);
        let ring_bg = ring.clone();

        let join = thread::Builder::new()
            .name("zlive-wasapi-cap".to_string())
            .spawn(move || {
                capture_thread_loop(target, ring_bg, stop_bg);
            })
            .ok();

        Self { stop, ring, join }
    }

    pub fn ring(&self) -> &SampleRing {
        &self.ring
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

fn capture_thread_loop(target: CaptureTarget, ring: SampleRing, stop: Arc<AtomicBool>) {
    // SAFETY: Initializes COM MTA + MMCSS "Pro Audio" priority for this dedicated WASAPI thread.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut task_idx = 0u32;
        let mmcss_handle = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_idx).ok();

        while !stop.load(Ordering::Relaxed) {
            match run_capture_session(&target, &ring, &stop) {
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

unsafe fn run_capture_session(
    target: &CaptureTarget,
    ring: &SampleRing,
    stop: &AtomicBool,
) -> Result<()> {
    let (client, is_loopback) = match target {
        CaptureTarget::Microphone { device_id } => {
            let client = unsafe { open_capture_endpoint_client(device_id.as_deref())? };
            (client, false)
        }
        CaptureTarget::SystemLoopback { exclude_self } => {
            if *exclude_self {
                let self_pid = unsafe { GetCurrentProcessId() };
                match activate_process_loopback_client(self_pid, false) {
                    Ok(client) => (client, true),
                    Err(err) => {
                        debug!("Exclude-self process loopback unavailable ({err:#}), using standard system loopback");
                        let client = unsafe { open_default_endpoint_client(eRender)? };
                        (client, true)
                    }
                }
            } else {
                let client = unsafe { open_default_endpoint_client(eRender)? };
                (client, true)
            }
        }
        CaptureTarget::ProcessLoopback { pid, exe_name } => {
            let resolved_pid = resolve_live_pid(*pid, exe_name)
                .ok_or_else(|| anyhow!("target audio process '{exe_name}' not active yet"))?;
            let client = activate_process_loopback_client(resolved_pid, true)?;
            (client, true)
        }
    };

    // Standard 48 kHz stereo IEEE float; WASAPI AUTOCONVERTPCM resamples any hardware format cleanly.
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

    // 40 ms shared buffer in 100-ns units
    let buffer_duration_100ns = 400_000i64;
    // SAFETY: Standard WASAPI shared-mode event-driven initialization on validated IAudioClient.
    unsafe {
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

        let mut loop_result = Ok(());
        while !stop.load(Ordering::Relaxed) {
            let wait = WaitForSingleObject(event, 40);
            if wait != WAIT_OBJECT_0 {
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
                        ring.push_silence(num_frames as usize);
                    } else {
                        let sample_count = (num_frames as usize) * (AUDIO_CHANNELS as usize);
                        let slice = std::slice::from_raw_parts(
                            data_ptr.cast::<f32>(),
                            sample_count,
                        );
                        ring.push_interleaved(slice);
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
            match enumerator.GetDevice(PCWSTR(wide.as_ptr())) {
                Ok(device) => {
                    return device
                        .Activate(CLSCTX_ALL, None)
                        .context("IMMDevice::Activate::<IAudioClient> (selected mic) failed");
                }
                Err(err) => {
                    warn!("Configured microphone '{id}' unavailable ({err:?}); falling back to default");
                }
            }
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
    if pid_hint != 0
        && crate::devices::query_exe_basename(pid_hint)
            .is_some_and(|name| name.eq_ignore_ascii_case(exe_name))
    {
        return Some(pid_hint);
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
        // First MAX_RING_SAMPLES must be alternating (1.0, -1.0); remainder zero-filled.
        assert_eq!(drained[0], 1.0);
        assert_eq!(drained[1], -1.0);
        assert_eq!(drained[MAX_RING_SAMPLES - 2], 1.0);
        assert_eq!(drained[MAX_RING_SAMPLES - 1], -1.0);
        assert_eq!(drained[MAX_RING_SAMPLES], 0.0);
    }
}
