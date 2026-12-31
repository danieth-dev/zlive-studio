use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use tracing::{debug, warn};
use windows::Media::SpeechSynthesis::SpeechSynthesizer;
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows_core::HSTRING;

use crate::aac::AUDIO_SAMPLE_RATE;

const MAX_PENDING_TTS_REQUESTS: usize = 16;
/// Maximum buffered synthesized audio (~15 seconds @ 48 kHz stereo) to bound RAM.
const MAX_TTS_PLAYBACK_SAMPLES: usize = AUDIO_SAMPLE_RATE as usize * 2 * 15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsVoiceInfo {
    pub id: String,
    pub display_name: String,
    pub language: String,
}

#[derive(Debug, Clone)]
pub struct TtsRequest {
    pub text: String,
    pub voice_id: Option<String>,
    pub rate: f32,
}

/// Thread-safe 48 kHz interleaved stereo f32 playback ring drained by `mixer_thread_loop`.
#[derive(Clone, Default)]
pub struct TtsPlaybackQueue {
    inner: Arc<Mutex<VecDeque<f32>>>,
}

impl TtsPlaybackQueue {
    pub fn push_stereo_48k(&self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let aligned = samples.len() & !1;
        if let Ok(mut guard) = self.inner.lock() {
            let room = MAX_TTS_PLAYBACK_SAMPLES.saturating_sub(guard.len()) & !1;
            let take = aligned.min(room);
            guard.extend(samples[..take].iter().copied());
        }
    }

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

    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.clear();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.inner.lock().map(|g| g.is_empty()).unwrap_or(true)
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|g| g.len()).unwrap_or(0)
    }
}

/// Extensible TTS synthesizer backend trait (allows adding cloud/neural providers later).
pub trait TtsBackend: Send {
    fn synthesize_to_stereo_48k(&mut self, req: &TtsRequest) -> Result<Vec<f32>>;
}

/// Native Windows 11 WinRT `SpeechSynthesizer` backend (offline, zero external dependencies).
pub struct WindowsTtsBackend {
    synth: SpeechSynthesizer,
}

impl WindowsTtsBackend {
    pub fn new() -> Result<Self> {
        let synth =
            SpeechSynthesizer::new().context("Failed to initialize Windows SpeechSynthesizer")?;
        Ok(Self { synth })
    }
}

impl TtsBackend for WindowsTtsBackend {
    fn synthesize_to_stereo_48k(&mut self, req: &TtsRequest) -> Result<Vec<f32>> {
        let text = req.text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }

        if let Some(target_id) = req.voice_id.as_deref().filter(|s| !s.is_empty())
            && let Ok(voices) = SpeechSynthesizer::AllVoices()
        {
            for voice in voices {
                if let Ok(id) = voice.Id()
                    && id.to_string_lossy() == target_id
                {
                    let _ = self.synth.SetVoice(&voice);
                    break;
                }
            }
        }

        if let Ok(opts) = self.synth.Options() {
            let _ = opts.SetSpeakingRate(req.rate.clamp(0.5, 2.0) as f64);
        }

        let stream = self
            .synth
            .SynthesizeTextToStreamAsync(&HSTRING::from(text))?
            .get()?;
        let size = stream.Size()? as u32;
        if size == 0 {
            return Ok(Vec::new());
        }

        let input = stream.GetInputStreamAt(0)?;
        let reader = DataReader::CreateDataReader(&input)?;
        reader.LoadAsync(size)?.get()?;
        let mut wav_bytes = vec![0u8; size as usize];
        reader.ReadBytes(&mut wav_bytes)?;

        decode_wav_to_stereo_48k(&wav_bytes)
    }
}

/// Enumerates all TTS voices installed on Windows 11 on an isolated MTA thread so the caller's
/// UI/STA thread (`winit` / `OleInitialize`) is never switched to `COINIT_MULTITHREADED`.
pub fn enumerate_windows_voices() -> Vec<TtsVoiceInfo> {
    thread::Builder::new()
        .name("zlive-tts-enum".to_string())
        .spawn(|| {
            // SAFETY: Initializes COM MTA on this short-lived worker thread only.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let Ok(voices) = SpeechSynthesizer::AllVoices() else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for v in voices {
                let Ok(id) = v.Id() else { continue };
                let Ok(name) = v.DisplayName() else { continue };
                let lang = v
                    .Language()
                    .map(|l| l.to_string_lossy())
                    .unwrap_or_default();
                out.push(TtsVoiceInfo {
                    id: id.to_string_lossy(),
                    display_name: name.to_string_lossy(),
                    language: lang,
                });
            }
            out
        })
        .ok()
        .and_then(|h| h.join().ok())
        .unwrap_or_default()
}

pub struct TtsEngine {
    stop: Arc<AtomicBool>,
    skip_current: Arc<AtomicBool>,
    requests: Arc<(Mutex<VecDeque<TtsRequest>>, Condvar)>,
    playback: TtsPlaybackQueue,
    join: Option<JoinHandle<()>>,
}

impl TtsEngine {
    pub fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let skip_current = Arc::new(AtomicBool::new(false));
        let requests = Arc::new((Mutex::new(VecDeque::with_capacity(MAX_PENDING_TTS_REQUESTS)), Condvar::new()));
        let playback = TtsPlaybackQueue::default();

        let stop_bg = Arc::clone(&stop);
        let skip_bg = Arc::clone(&skip_current);
        let reqs_bg = Arc::clone(&requests);
        let play_bg = playback.clone();

        let join = thread::Builder::new()
            .name("zlive-tts".to_string())
            .spawn(move || {
                tts_worker_loop(reqs_bg, play_bg, skip_bg, stop_bg);
            })
            .ok();

        Self {
            stop,
            skip_current,
            requests,
            playback,
            join,
        }
    }

    pub fn playback_queue(&self) -> TtsPlaybackQueue {
        self.playback.clone()
    }

    pub fn speak(&self, req: TtsRequest) {
        if req.text.trim().is_empty() {
            return;
        }
        let (lock, cv) = &*self.requests;
        if let Ok(mut q) = lock.lock() {
            if q.len() >= MAX_PENDING_TTS_REQUESTS {
                q.pop_front();
            }
            q.push_back(req);
            cv.notify_one();
        }
    }

    pub fn skip_current(&self) {
        self.skip_current.store(true, Ordering::Release);
        self.playback.clear();
    }

    pub fn clear_all(&self) {
        let (lock, _) = &*self.requests;
        if let Ok(mut q) = lock.lock() {
            q.clear();
        }
        self.skip_current.store(true, Ordering::Release);
        self.playback.clear();
    }
}

impl Drop for TtsEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let (_, cv) = &*self.requests;
        cv.notify_all();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn tts_worker_loop(
    requests: Arc<(Mutex<VecDeque<TtsRequest>>, Condvar)>,
    playback: TtsPlaybackQueue,
    skip_current: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    // SAFETY: Initializes COM MTA for WinRT `SpeechSynthesizer` on this dedicated worker thread.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let mut backend: Option<Box<dyn TtsBackend>> = match WindowsTtsBackend::new() {
        Ok(b) => Some(Box::new(b)),
        Err(err) => {
            warn!("Windows TTS backend unavailable: {err:#}");
            None
        }
    };

    let (lock, cv) = &*requests;
    while !stop.load(Ordering::Relaxed) {
        let req = {
            let Ok(mut guard) = lock.lock() else {
                break;
            };
            while guard.is_empty() && !stop.load(Ordering::Relaxed) {
                let res = cv.wait_timeout(guard, Duration::from_millis(250));
                guard = match res {
                    Ok((g, _)) => g,
                    Err(p) => p.into_inner().0,
                };
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
            guard.pop_front()
        };

        let Some(req) = req else {
            continue;
        };
        let Some(synth) = backend.as_mut() else {
            continue;
        };

        skip_current.store(false, Ordering::Release);
        match synth.synthesize_to_stereo_48k(&req) {
            Ok(samples) if !samples.is_empty() => {
                // Keep at least 0.5 s buffered ahead of the mixer so chunks never underrun (no pops),
                // while capping ahead-of-time buffering to ~1 s so skip_current remains instant.
                let chunk_len = AUDIO_SAMPLE_RATE as usize; // 0.5 s stereo
                let mut offset = 0;
                while offset < samples.len()
                    && !stop.load(Ordering::Relaxed)
                    && !skip_current.load(Ordering::Acquire)
                {
                    while playback.len() > chunk_len
                        && !stop.load(Ordering::Relaxed)
                        && !skip_current.load(Ordering::Acquire)
                    {
                        thread::sleep(Duration::from_millis(20));
                    }
                    if stop.load(Ordering::Relaxed) || skip_current.load(Ordering::Acquire) {
                        break;
                    }
                    let end = (offset + chunk_len).min(samples.len());
                    playback.push_stereo_48k(&samples[offset..end]);
                    offset = end;
                }
            }
            Ok(_) => {}
            Err(err) => {
                debug!("TTS synthesis failed: {err:#}");
            }
        }
    }
}

/// Decodes a RIFF/WAV byte slice (PCM 16-bit or IEEE float 32-bit, mono or stereo) and
/// resamples it via linear interpolation to 48,000 Hz interleaved stereo f32.
pub fn decode_wav_to_stereo_48k(wav: &[u8]) -> Result<Vec<f32>> {
    if wav.len() < 12 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err(anyhow!("Invalid RIFF/WAVE stream from TTS synthesizer"));
    }

    let mut pos = 12usize;
    let mut format_tag = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= wav.len() {
        let id = &wav[pos..pos + 4];
        let chunk_len = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into()?) as usize;
        pos += 8;
        let end = pos.saturating_add(chunk_len).min(wav.len());
        if id == b"fmt " && end - pos >= 16 {
            format_tag = u16::from_le_bytes(wav[pos..pos + 2].try_into()?);
            channels = u16::from_le_bytes(wav[pos + 2..pos + 4].try_into()?);
            sample_rate = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into()?);
            bits_per_sample = u16::from_le_bytes(wav[pos + 14..pos + 16].try_into()?);
        } else if id == b"data" {
            data_slice = Some(&wav[pos..end]);
            break;
        }
        pos = end + (chunk_len & 1);
    }

    let data = data_slice.ok_or_else(|| anyhow!("WAV missing data chunk"))?;
    if channels == 0 || sample_rate == 0 {
        return Err(anyhow!("Invalid WAV format header"));
    }

    let stereo_src: Vec<[f32; 2]> = match (format_tag, bits_per_sample) {
        (1, 16) => {
            let step = (channels as usize) * 2;
            data.chunks_exact(step)
                .map(|frm| {
                    let l = i16::from_le_bytes([frm[0], frm[1]]) as f32 / 32768.0;
                    let r = if channels >= 2 {
                        i16::from_le_bytes([frm[2], frm[3]]) as f32 / 32768.0
                    } else {
                        l
                    };
                    [l, r]
                })
                .collect()
        }
        (3, 32) => {
            let step = (channels as usize) * 4;
            data.chunks_exact(step)
                .map(|frm| {
                    let l = f32::from_le_bytes(frm[0..4].try_into().unwrap_or([0; 4]));
                    let r = if channels >= 2 {
                        f32::from_le_bytes(frm[4..8].try_into().unwrap_or([0; 4]))
                    } else {
                        l
                    };
                    [l, r]
                })
                .collect()
        }
        _ => {
            return Err(anyhow!(
                "Unsupported WAV format_tag={format_tag} bits={bits_per_sample}"
            ));
        }
    };

    if stereo_src.is_empty() {
        return Ok(Vec::new());
    }

    if sample_rate == AUDIO_SAMPLE_RATE {
        let mut out = Vec::with_capacity(stereo_src.len() * 2);
        for [l, r] in stereo_src {
            out.push(l);
            out.push(r);
        }
        return Ok(out);
    }

    let ratio = sample_rate as f64 / AUDIO_SAMPLE_RATE as f64;
    let out_frames = ((stereo_src.len() as f64) / ratio).ceil() as usize;
    let mut out = Vec::with_capacity(out_frames * 2);
    for i in 0..out_frames {
        let src_pos = i as f64 * ratio;
        let idx = (src_pos.floor() as usize).min(stereo_src.len() - 1);
        let next = (idx + 1).min(stereo_src.len() - 1);
        let frac = (src_pos - idx as f64) as f32;
        let l = stereo_src[idx][0] + (stereo_src[next][0] - stereo_src[idx][0]) * frac;
        let r = stereo_src[idx][1] + (stereo_src[next][1] - stereo_src[idx][1]) * frac;
        out.push(l);
        out.push(r);
    }

    // 5 ms fade-in / fade-out (240 frames @ 48 kHz) to prevent edge clicks.
    let fade_frames = 240usize.min(out_frames / 2);
    for i in 0..fade_frames {
        let g = i as f32 / fade_frames.max(1) as f32;
        out[i * 2] *= g;
        out[i * 2 + 1] *= g;
        let tail = out_frames - 1 - i;
        out[tail * 2] *= g;
        out[tail * 2 + 1] *= g;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_mono_16k_wav_to_stereo_48k() {
        // Minimal 16 kHz mono 16-bit PCM WAV with 4 samples
        let samples: [i16; 4] = [0, 16384, -16384, 0];
        let data_bytes = (samples.len() * 2) as u32;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&32000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for s in samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }

        let out = decode_wav_to_stereo_48k(&wav).expect("decode wav");
        // 4 samples @ 16kHz -> 12 stereo frames @ 48kHz = 24 f32 values
        assert_eq!(out.len(), 24);
        // L == R for mono source
        assert!((out[0] - out[1]).abs() < 1e-6);
    }
}
