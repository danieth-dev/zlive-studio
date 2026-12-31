use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use tracing::warn;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};

use crate::AUDIO_SAMPLE_RATE;

/// Lightweight on-demand WASAPI shared-mode stereo monitor output (CUE) to the user's
/// default Windows playback device (headphones). Only runs while at least one channel has CUE on.
pub struct WasapiMonitorOutput {
    tx: mpsc::SyncSender<Vec<f32>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl WasapiMonitorOutput {
    pub fn start() -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(16);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let join = thread::Builder::new()
            .name("zlive-audio-cue".to_string())
            .spawn(move || {
                if let Err(err) = run_monitor_loop(rx, stop_bg) {
                    warn!("WASAPI CUE monitor exited: {err}");
                }
            })
            .ok()?;

        Some(Self {
            tx,
            stop,
            join: Some(join),
        })
    }

    pub fn push_stereo_48k(&self, samples: &[f32]) {
        let _ = self.tx.try_send(samples.to_vec());
    }
}

impl Drop for WasapiMonitorOutput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn run_monitor_loop(rx: mpsc::Receiver<Vec<f32>>, stop: Arc<AtomicBool>) -> Result<(), String> {
    // SAFETY: Standard Win32 COM + WASAPI IAudioClient shared-mode render initialization.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let com_init = hr.is_ok();

        let res = (|| -> Result<(), String> {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))?;
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioClient: {e}"))?;

            let mix_ptr = client
                .GetMixFormat()
                .map_err(|e| format!("GetMixFormat: {e}"))?;
            let mix_fmt: WAVEFORMATEX = *mix_ptr;
            let out_rate = mix_fmt.nSamplesPerSec.max(8000);
            let out_ch = mix_fmt.nChannels.max(1) as usize;
            let is_float = mix_fmt.wBitsPerSample == 32;

            // 60 ms shared-mode buffer (600_000 in 100ns units) for glitch-free monitoring
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 600_000, 0, mix_ptr, None)
                .map_err(|e| format!("IAudioClient::Initialize: {e}"))?;
            CoTaskMemFree(Some(mix_ptr as *const _));

            let buf_frames = client
                .GetBufferSize()
                .map_err(|e| format!("GetBufferSize: {e}"))?;
            let render: IAudioRenderClient = client
                .GetService()
                .map_err(|e| format!("GetService IAudioRenderClient: {e}"))?;
            client
                .Start()
                .map_err(|e| format!("IAudioClient::Start: {e}"))?;

            let mut pending: Vec<f32> = Vec::with_capacity(4096);
            let mut mon_resampler = if out_rate != AUDIO_SAMPLE_RATE {
                let chunk_size = 512usize;
                let ratio = f64::from(out_rate) / f64::from(AUDIO_SAMPLE_RATE);
                let params = SincInterpolationParameters {
                    sinc_len: 64,
                    f_cutoff: 0.95,
                    interpolation: SincInterpolationType::Linear,
                    oversampling_factor: 64,
                    window: WindowFunction::BlackmanHarris2,
                };
                SincFixedIn::<f32>::new(ratio, 2.0, params, chunk_size, 2)
                    .ok()
                    .map(|rs| (rs, chunk_size, VecDeque::with_capacity(1024), VecDeque::with_capacity(1024)))
            } else {
                None
            };

            while !stop.load(Ordering::Relaxed) {
                match rx.recv_timeout(Duration::from_millis(12)) {
                    Ok(chunk) => {
                        if let Some((rs, chunk_size, pl, pr)) = mon_resampler.as_mut() {
                            for frame in chunk.as_chunks::<2>().0 {
                                pl.push_back(frame[0]);
                                pr.push_back(frame[1]);
                            }
                            while pl.len() >= *chunk_size {
                                let mut in_l = Vec::with_capacity(*chunk_size);
                                let mut in_r = Vec::with_capacity(*chunk_size);
                                for _ in 0..*chunk_size {
                                    in_l.push(pl.pop_front().unwrap_or(0.0));
                                    in_r.push(pr.pop_front().unwrap_or(0.0));
                                }
                                if let Ok(out) = rs.process(&[in_l, in_r], None)
                                    && out.len() >= 2
                                {
                                    let frames = out[0].len().min(out[1].len());
                                    for i in 0..frames {
                                        pending.push(out[0][i]);
                                        pending.push(out[1][i]);
                                    }
                                }
                            }
                        } else {
                            pending.extend_from_slice(&chunk);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }

                // Cap latency to ~90 ms by dropping oldest samples if render falls behind
                let max_samples = (out_rate as usize / 10) * 2;
                if pending.len() > max_samples {
                    let excess = pending.len() - max_samples;
                    pending.drain(..excess);
                }

                let padding = client.GetCurrentPadding().unwrap_or(0);
                let avail = buf_frames.saturating_sub(padding) as usize;
                let have_frames = pending.len() / 2;
                let to_write = avail.min(have_frames);
                if to_write > 0
                    && let Ok(ptr) = render.GetBuffer(to_write as u32)
                {
                    if is_float {
                        let dst = std::slice::from_raw_parts_mut(
                            ptr as *mut f32,
                            to_write * out_ch,
                        );
                        for f in 0..to_write {
                            let l = pending[f * 2];
                            let r = pending[f * 2 + 1];
                            if out_ch == 1 {
                                dst[f] = (l + r) * 0.5;
                            } else {
                                dst[f * out_ch] = l;
                                dst[f * out_ch + 1] = r;
                                for c in 2..out_ch {
                                    dst[f * out_ch + c] = 0.0;
                                }
                            }
                        }
                    } else {
                        let dst = std::slice::from_raw_parts_mut(
                            ptr as *mut i16,
                            to_write * out_ch,
                        );
                        for f in 0..to_write {
                            let l = (pending[f * 2].clamp(-1.0, 1.0) * 32767.0) as i16;
                            let r = (pending[f * 2 + 1].clamp(-1.0, 1.0) * 32767.0) as i16;
                            if out_ch == 1 {
                                dst[f] = ((l as i32 + r as i32) / 2) as i16;
                            } else {
                                dst[f * out_ch] = l;
                                dst[f * out_ch + 1] = r;
                                for c in 2..out_ch {
                                    dst[f * out_ch + c] = 0;
                                }
                            }
                        }
                    }
                    let _ = render.ReleaseBuffer(to_write as u32, 0);
                    pending.drain(..to_write * 2);
                }
            }

            let _ = client.Stop();
            Ok(())
        })();

        if com_init {
            CoUninitialize();
        }
        res
    }
}
