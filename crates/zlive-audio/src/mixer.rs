use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tracing::warn;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer,
    TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows::core::{PCWSTR, w};
use zlive_core::{AudioChannelConfig, AudioSourceKind};

use crate::aac::{
    AAC_FRAME_SAMPLES, AUDIO_SAMPLE_RATE, AacEncoder, EncodedAudioPacket,
};
use crate::capture::{CaptureTarget, WasapiCaptureHandle};
use crate::dsp::{ChannelDspState, DspTelemetry};
use crate::monitor::WasapiMonitorOutput;
use crate::tts::{TtsEngine, TtsPlaybackQueue, TtsRequest};

pub const MAX_RECORD_TRACKS: usize = 4;

#[derive(Debug, Clone, Copy)]
pub struct ChannelMeter {
    pub peak_l: f32,
    pub peak_r: f32,
    pub input_peak_db: f32,
    pub gate_open: bool,
    pub comp_gr_db: f32,
}

impl Default for ChannelMeter {
    fn default() -> Self {
        Self {
            peak_l: 0.0,
            peak_r: 0.0,
            input_peak_db: -120.0,
            gate_open: true,
            comp_gr_db: 0.0,
        }
    }
}

struct AtomicMeter {
    peak_l_bits: AtomicU32,
    peak_r_bits: AtomicU32,
    input_peak_db_bits: AtomicU32,
    gate_open: AtomicBool,
    comp_gr_db_bits: AtomicU32,
}

impl Default for AtomicMeter {
    fn default() -> Self {
        Self {
            peak_l_bits: AtomicU32::new(0),
            peak_r_bits: AtomicU32::new(0),
            input_peak_db_bits: AtomicU32::new((-120.0f32).to_bits()),
            gate_open: AtomicBool::new(true),
            comp_gr_db_bits: AtomicU32::new(0),
        }
    }
}

impl AtomicMeter {
    fn store(&self, l: f32, r: f32, tel: DspTelemetry) {
        self.peak_l_bits.store(l.to_bits(), Ordering::Relaxed);
        self.peak_r_bits.store(r.to_bits(), Ordering::Relaxed);
        self.input_peak_db_bits
            .store(tel.input_peak_db.to_bits(), Ordering::Relaxed);
        self.gate_open.store(tel.gate_open, Ordering::Relaxed);
        self.comp_gr_db_bits
            .store(tel.comp_gr_db.to_bits(), Ordering::Relaxed);
    }

    fn load(&self) -> ChannelMeter {
        ChannelMeter {
            peak_l: f32::from_bits(self.peak_l_bits.load(Ordering::Relaxed)),
            peak_r: f32::from_bits(self.peak_r_bits.load(Ordering::Relaxed)),
            input_peak_db: f32::from_bits(self.input_peak_db_bits.load(Ordering::Relaxed)),
            gate_open: self.gate_open.load(Ordering::Relaxed),
            comp_gr_db: f32::from_bits(self.comp_gr_db_bits.load(Ordering::Relaxed)),
        }
    }
}

/// Active multi-track AAC recording tap attached to `AudioEngine` while recording.
pub struct AudioRecordingTap {
    pub track_count: usize,
    pub bitrate_bps: u32,
    pub tx: mpsc::SyncSender<EncodedAudioPacket>,
}

/// Active live-streaming AAC tap attached to `AudioEngine` while multistreaming.
/// Mixes only channels with `stream_enabled == true` (track 0) and optionally a VOD-safe
/// mix excluding `vod_excluded == true` channels (track 1, for Twitch VOD Track).
pub struct AudioStreamTap {
    pub bitrate_bps: u32,
    pub vod_track_enabled: bool,
    pub tx: mpsc::SyncSender<EncodedAudioPacket>,
}

struct ActiveTap {
    encoders: Vec<AacEncoder>,
    tx: mpsc::SyncSender<EncodedAudioPacket>,
}

struct ActiveStreamTap {
    encoder: AacEncoder,
    vod_encoder: Option<AacEncoder>,
    tx: mpsc::SyncSender<EncodedAudioPacket>,
}

struct MixerThreadContext {
    configs: Arc<RwLock<Arc<Vec<AudioChannelConfig>>>>,
    config_version: Arc<AtomicU64>,
    meters: Arc<RwLock<HashMap<String, Arc<AtomicMeter>>>>,
    pending_tap: Arc<Mutex<Option<Option<AudioRecordingTap>>>>,
    pending_replay_tap: Arc<Mutex<Option<Option<AudioRecordingTap>>>>,
    pending_stream_tap: Arc<Mutex<Option<Option<AudioStreamTap>>>>,
    tts_queue: TtsPlaybackQueue,
    stop: Arc<AtomicBool>,
}

/// Real-time 48 kHz multi-bus audio engine mixing Microphone, System Loopback, and
/// WASAPI Per-Application Process Loopback channels into live VU meters + up to 4 independent
/// AAC tracks for crash-safe multi-track MP4 gameplay recording + an independent live stream bus.
pub struct AudioEngine {
    stop: Arc<AtomicBool>,
    configs: Arc<RwLock<Arc<Vec<AudioChannelConfig>>>>,
    config_version: Arc<AtomicU64>,
    meters: Arc<RwLock<HashMap<String, Arc<AtomicMeter>>>>,
    pending_tap: Arc<Mutex<Option<Option<AudioRecordingTap>>>>,
    pending_replay_tap: Arc<Mutex<Option<Option<AudioRecordingTap>>>>,
    pending_stream_tap: Arc<Mutex<Option<Option<AudioStreamTap>>>>,
    tts: Arc<TtsEngine>,
    join: Option<JoinHandle<()>>,
}

impl AudioEngine {
    pub fn start(initial_channels: Vec<AudioChannelConfig>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let configs = Arc::new(RwLock::new(Arc::new(initial_channels)));
        let config_version = Arc::new(AtomicU64::new(1));
        let meters = Arc::new(RwLock::new(HashMap::new()));
        let pending_tap = Arc::new(Mutex::new(None));
        let pending_replay_tap = Arc::new(Mutex::new(None));
        let pending_stream_tap = Arc::new(Mutex::new(None));
        let tts = Arc::new(TtsEngine::start());

        let ctx = MixerThreadContext {
            configs: Arc::clone(&configs),
            config_version: Arc::clone(&config_version),
            meters: Arc::clone(&meters),
            pending_tap: Arc::clone(&pending_tap),
            pending_replay_tap: Arc::clone(&pending_replay_tap),
            pending_stream_tap: Arc::clone(&pending_stream_tap),
            tts_queue: tts.playback_queue(),
            stop: Arc::clone(&stop),
        };

        let join = thread::Builder::new()
            .name("zlive-audio-mixer".to_string())
            .spawn(move || {
                mixer_thread_loop(ctx);
            })
            .ok();

        Self {
            stop,
            configs,
            config_version,
            meters,
            pending_tap,
            pending_replay_tap,
            pending_stream_tap,
            tts,
            join,
        }
    }

    pub fn speak_tts(&self, req: TtsRequest) {
        self.tts.speak(req);
    }

    pub fn skip_tts(&self) {
        self.tts.skip_current();
    }

    pub fn clear_tts(&self) {
        self.tts.clear_all();
    }

    pub fn update_channels(&self, channels: &[AudioChannelConfig]) {
        if let Ok(mut guard) = self.configs.write() {
            *guard = Arc::new(channels.to_vec());
            self.config_version.fetch_add(1, Ordering::Release);
        }
    }

    pub fn channel_meter(&self, channel_id: &str) -> ChannelMeter {
        if let Ok(guard) = self.meters.read()
            && let Some(m) = guard.get(channel_id)
        {
            return m.load();
        }
        ChannelMeter::default()
    }

    pub fn attach_recording_tap(&self, tap: AudioRecordingTap) {
        if let Ok(mut guard) = self.pending_tap.lock() {
            *guard = Some(Some(tap));
        }
    }

    pub fn detach_recording_tap(&self) {
        if let Ok(mut guard) = self.pending_tap.lock() {
            *guard = Some(None);
        }
    }

    pub fn attach_replay_tap(&self, tap: AudioRecordingTap) {
        if let Ok(mut guard) = self.pending_replay_tap.lock() {
            *guard = Some(Some(tap));
        }
    }

    pub fn detach_replay_tap(&self) {
        if let Ok(mut guard) = self.pending_replay_tap.lock() {
            *guard = Some(None);
        }
    }

    pub fn attach_stream_tap(&self, tap: AudioStreamTap) {
        if let Ok(mut guard) = self.pending_stream_tap.lock() {
            *guard = Some(Some(tap));
        }
    }

    pub fn detach_stream_tap(&self) {
        if let Ok(mut guard) = self.pending_stream_tap.lock() {
            *guard = Some(None);
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

enum ChannelInput {
    Wasapi(WasapiCaptureHandle),
    Tts(TtsPlaybackQueue),
}

struct LiveChannel {
    kind: AudioSourceKind,
    input: ChannelInput,
    meter: Arc<AtomicMeter>,
    dsp: ChannelDspState,
    pcm_buf: Vec<f32>,
    telemetry: DspTelemetry,
    smoothed_l: f32,
    smoothed_r: f32,
}

fn target_from_kind(kind: &AudioSourceKind) -> Option<CaptureTarget> {
    match kind {
        AudioSourceKind::Microphone { device_id } => Some(CaptureTarget::Microphone {
            device_id: device_id.clone(),
        }),
        AudioSourceKind::SystemAudio { exclude_self } => Some(CaptureTarget::SystemLoopback {
            exclude_self: *exclude_self,
        }),
        AudioSourceKind::Application {
            exe_name,
            pid_hint,
            ..
        } => Some(CaptureTarget::ProcessLoopback {
            pid: *pid_hint,
            exe_name: exe_name.clone(),
        }),
        AudioSourceKind::GameGroup { exe_names } => Some(CaptureTarget::GameGroup {
            exe_names: exe_names.clone(),
        }),
        AudioSourceKind::Tts => None,
    }
}

/// High-resolution waitable timer for exact 21.33 ms AAC tick pacing without OS-wide `timeBeginPeriod`.
struct AudioPacer {
    handle: HANDLE,
}

impl AudioPacer {
    fn new() -> Option<Self> {
        // SAFETY: Creates an anonymous high-resolution waitable timer owned by this mixer thread.
        unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
            .map(|handle| Self { handle })
        }
    }

    fn sleep(&self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
        let due_100ns = -((duration.as_nanos() / 100).max(1) as i64);
        // SAFETY: Sets relative waitable timer on our valid handle and waits until signaled.
        unsafe {
            if SetWaitableTimer(self.handle, &due_100ns, 0, None, None, false).is_ok() {
                let _ = WaitForSingleObject(self.handle, 200);
            } else {
                thread::sleep(duration);
            }
        }
    }
}

impl Drop for AudioPacer {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: Releases owned waitable timer handle.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

fn mixer_thread_loop(ctx: MixerThreadContext) {
    let MixerThreadContext {
        configs,
        config_version,
        meters,
        pending_tap,
        pending_replay_tap,
        pending_stream_tap,
        tts_queue,
        stop,
    } = ctx;
    // SAFETY: Raises mixer thread priority via Windows MMCSS "Pro Audio" so games never starve audio.
    let mmcss_handle = unsafe {
        let mut task_idx = 0u32;
        AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_idx).ok()
    };

    let mut live_channels: HashMap<String, LiveChannel> = HashMap::new();
    let mut snapshot: Arc<Vec<AudioChannelConfig>> = Arc::new(Vec::new());
    let mut cached_version: u64 = 0;
    let mut default_mic_id: Option<String> = None;
    let mut active_tap: Option<ActiveTap> = None;
    let mut active_replay_tap: Option<ActiveTap> = None;
    let mut active_stream_tap: Option<ActiveStreamTap> = None;
    let mut monitor_out: Option<WasapiMonitorOutput> = None;
    let pacer = AudioPacer::new();

    let mut track_buses = vec![vec![0.0f32; AAC_FRAME_SAMPLES * 2]; MAX_RECORD_TRACKS];
    let mut stream_bus = vec![0.0f32; AAC_FRAME_SAMPLES * 2];
    let mut vod_bus = vec![0.0f32; AAC_FRAME_SAMPLES * 2];
    let mut cue_bus = vec![0.0f32; AAC_FRAME_SAMPLES * 2];

    // Exact 1024-sample AAC block duration at 48 kHz = 21.333333 ms
    let block_duration = Duration::from_nanos((AAC_FRAME_SAMPLES as u64 * 1_000_000_000) / AUDIO_SAMPLE_RATE as u64);
    let mut next_tick = Instant::now() + block_duration;

    while !stop.load(Ordering::Relaxed) {
        // 1. Check recording tap attach/detach requests
        if let Ok(mut slot) = pending_tap.lock()
            && let Some(command) = slot.take()
        {
            if let Some(mut old_tap) = active_tap.take() {
                for enc in &mut old_tap.encoders {
                    if let Ok(pkts) = enc.flush() {
                        for p in pkts {
                            let _ = old_tap.tx.try_send(p);
                        }
                    }
                }
            }
            if let Some(new_tap) = command {
                let count = new_tap.track_count.clamp(1, MAX_RECORD_TRACKS);
                let mut encoders = Vec::with_capacity(count);
                for trk in 0..count {
                    match AacEncoder::new(trk, new_tap.bitrate_bps) {
                        Ok(enc) => encoders.push(enc),
                        Err(err) => {
                            warn!("Failed initializing AAC encoder for track {}: {err:#}", trk + 1);
                            break;
                        }
                    }
                }
                if !encoders.is_empty() {
                    active_tap = Some(ActiveTap {
                        encoders,
                        tx: new_tap.tx,
                    });
                }
            }
        }

        // 1a. Check replay buffer tap attach/detach requests
        if let Ok(mut slot) = pending_replay_tap.lock()
            && let Some(command) = slot.take()
        {
            if let Some(mut old_tap) = active_replay_tap.take() {
                for enc in &mut old_tap.encoders {
                    if let Ok(pkts) = enc.flush() {
                        for p in pkts {
                            let _ = old_tap.tx.try_send(p);
                        }
                    }
                }
            }
            if let Some(new_tap) = command {
                let count = new_tap.track_count.clamp(1, MAX_RECORD_TRACKS);
                let mut encoders = Vec::with_capacity(count);
                for trk in 0..count {
                    match AacEncoder::new(trk, new_tap.bitrate_bps) {
                        Ok(enc) => encoders.push(enc),
                        Err(err) => {
                            warn!(
                                "Failed initializing replay AAC encoder for track {}: {err:#}",
                                trk + 1
                            );
                            break;
                        }
                    }
                }
                if !encoders.is_empty() {
                    active_replay_tap = Some(ActiveTap {
                        encoders,
                        tx: new_tap.tx,
                    });
                }
            }
        }

        // 1b. Check live stream tap attach/detach requests
        if let Ok(mut slot) = pending_stream_tap.lock()
            && let Some(command) = slot.take()
        {
            if let Some(mut old_tap) = active_stream_tap.take() {
                if let Ok(pkts) = old_tap.encoder.flush() {
                    for p in pkts {
                        let _ = old_tap.tx.try_send(p);
                    }
                }
                if let Some(mut vod_enc) = old_tap.vod_encoder
                    && let Ok(pkts) = vod_enc.flush()
                {
                    for p in pkts {
                        let _ = old_tap.tx.try_send(p);
                    }
                }
            }
            if let Some(new_tap) = command {
                match AacEncoder::new(0, new_tap.bitrate_bps) {
                    Ok(encoder) => {
                        let vod_encoder = if new_tap.vod_track_enabled {
                            match AacEncoder::new(1, new_tap.bitrate_bps) {
                                Ok(enc) => Some(enc),
                                Err(err) => {
                                    warn!("Failed initializing Twitch VOD AAC encoder: {err:#}");
                                    None
                                }
                            }
                        } else {
                            None
                        };
                        active_stream_tap = Some(ActiveStreamTap {
                            encoder,
                            vod_encoder,
                            tx: new_tap.tx,
                        });
                    }
                    Err(err) => {
                        warn!("Failed initializing live stream AAC encoder: {err:#}");
                    }
                }
            }
        }

        // 2. Sync live WASAPI capture handles only when channel configuration changes
        let ver = config_version.load(Ordering::Acquire);
        if ver != cached_version
            && let Ok(guard) = configs.read()
        {
            snapshot = Arc::clone(&*guard);
            cached_version = ver;

            live_channels.retain(|id, _| snapshot.iter().any(|c| &c.id == id));
            for ch in snapshot.iter() {
                let needs_create = live_channels
                    .get(&ch.id)
                    .is_none_or(|lc| lc.kind != ch.kind);
                if needs_create {
                    let meter = Arc::new(AtomicMeter::default());
                    if let Ok(mut mguard) = meters.write() {
                        mguard.insert(ch.id.clone(), Arc::clone(&meter));
                    }
                    let input = match target_from_kind(&ch.kind) {
                        Some(target) => ChannelInput::Wasapi(WasapiCaptureHandle::start(target)),
                        None => ChannelInput::Tts(tts_queue.clone()),
                    };
                    live_channels.insert(
                        ch.id.clone(),
                        LiveChannel {
                            kind: ch.kind.clone(),
                            input,
                            meter,
                            dsp: ChannelDspState::default(),
                            pcm_buf: vec![0.0f32; AAC_FRAME_SAMPLES * 2],
                            telemetry: DspTelemetry::default(),
                            smoothed_l: 0.0,
                            smoothed_r: 0.0,
                        },
                    );
                }
            }
            default_mic_id = snapshot
                .iter()
                .find(|c| matches!(c.kind, AudioSourceKind::Microphone { .. }))
                .map(|c| c.id.clone());
        }

        // 3. Mix 1024 stereo frames: Pass 1 (Noise Gate + Compressor), Pass 2 (Sidechain Ducking + Fader + Buses + CUE)
        for bus in &mut track_buses {
            bus.fill(0.0);
        }
        stream_bus.fill(0.0);
        vod_bus.fill(0.0);
        cue_bus.fill(0.0);

        // Pass 1: pop PCM & apply primary FX (Noise Gate + Compressor), recording post-FX dB for sidechain
        for ch in snapshot.iter() {
            let Some(live) = live_channels.get_mut(&ch.id) else {
                continue;
            };
            match &live.input {
                ChannelInput::Wasapi(capture) => {
                    capture.set_mic_routing(ch.filters.input_routing);
                    capture.ring().pop_into(&mut live.pcm_buf);
                }
                ChannelInput::Tts(queue) => queue.pop_into(&mut live.pcm_buf),
            }
            live.telemetry = live.dsp.process_primary(&mut live.pcm_buf, &ch.filters);
        }

        // Pass 2: apply sidechain ducking, channel gain, VU meters, and route to buses + CUE monitor
        let mut any_cue = false;
        for ch in snapshot.iter() {
            let trigger_db = if ch.filters.duck_enabled {
                let tid = ch
                    .filters
                    .duck_trigger_channel_id
                    .as_deref()
                    .or(default_mic_id.as_deref());
                tid.filter(|&id| id != ch.id)
                    .and_then(|id| live_channels.get(id))
                    .map(|l| l.telemetry.post_fx_db)
            } else {
                None
            };

            let Some(live) = live_channels.get_mut(&ch.id) else {
                continue;
            };
            live.dsp
                .process_ducking(&mut live.pcm_buf, &ch.filters, trigger_db);

            let gain = if ch.muted {
                0.0
            } else {
                db_to_linear(ch.gain_db)
            };

            let (peak_l, peak_r) = apply_gain_and_measure(&mut live.pcm_buf, gain);
            // Fast attack, smooth studio release for responsive 60 Hz meters.
            live.smoothed_l = if peak_l > live.smoothed_l {
                peak_l
            } else {
                live.smoothed_l * 0.84
            };
            live.smoothed_r = if peak_r > live.smoothed_r {
                peak_r
            } else {
                live.smoothed_r * 0.84
            };
            live.meter.store(live.smoothed_l, live.smoothed_r, live.telemetry);

            if gain > 0.0 {
                mix_into_tracks(&live.pcm_buf, ch.record_tracks, &mut track_buses);
                if ch.stream_enabled {
                    mix_into_bus(&live.pcm_buf, &mut stream_bus);
                    if !ch.vod_excluded {
                        mix_into_bus(&live.pcm_buf, &mut vod_bus);
                    }
                }
                if ch.monitor_cue {
                    any_cue = true;
                    mix_into_bus(&live.pcm_buf, &mut cue_bus);
                }
            }
        }

        if any_cue {
            soft_limit_in_place(&mut cue_bus);
            if monitor_out.is_none() {
                monitor_out = WasapiMonitorOutput::start();
            }
            if let Some(mon) = monitor_out.as_ref() {
                mon.push_stereo_48k(&cue_bus);
            }
        } else if monitor_out.is_some() {
            monitor_out = None;
        }

        // 4. Soft-clip master/stem buses & encode active AAC recording + replay + live stream taps
        let max_tracks = active_tap
            .as_ref()
            .map_or(0, |t| t.encoders.len())
            .max(active_replay_tap.as_ref().map_or(0, |t| t.encoders.len()));
        for bus in track_buses.iter_mut().take(max_tracks) {
            soft_limit_in_place(bus);
        }
        if let Some(tap) = active_tap.as_mut() {
            for (trk_idx, enc) in tap.encoders.iter_mut().enumerate() {
                match enc.encode_f32(&track_buses[trk_idx]) {
                    Ok(pkts) => {
                        for p in pkts {
                            let _ = tap.tx.try_send(p);
                        }
                    }
                    Err(err) => warn!("AAC encode error on track {}: {err:#}", trk_idx + 1),
                }
            }
        }
        if let Some(rtap) = active_replay_tap.as_mut() {
            for (trk_idx, enc) in rtap.encoders.iter_mut().enumerate() {
                match enc.encode_f32(&track_buses[trk_idx]) {
                    Ok(pkts) => {
                        for p in pkts {
                            let _ = rtap.tx.try_send(p);
                        }
                    }
                    Err(err) => warn!("AAC replay encode error on track {}: {err:#}", trk_idx + 1),
                }
            }
        }

        if let Some(stap) = active_stream_tap.as_mut() {
            soft_limit_in_place(&mut stream_bus);
            match stap.encoder.encode_f32(&stream_bus) {
                Ok(pkts) => {
                    for p in pkts {
                        let _ = stap.tx.try_send(p);
                    }
                }
                Err(err) => warn!("AAC stream encode error: {err:#}"),
            }
            if let Some(vod_enc) = stap.vod_encoder.as_mut() {
                soft_limit_in_place(&mut vod_bus);
                match vod_enc.encode_f32(&vod_bus) {
                    Ok(pkts) => {
                        for p in pkts {
                            let _ = stap.tx.try_send(p);
                        }
                    }
                    Err(err) => warn!("AAC VOD track encode error: {err:#}"),
                }
            }
        }

        // 5. Drift-free high-res wait until next 21.333 ms AAC block boundary
        let now = Instant::now();
        if next_tick > now {
            let wait = next_tick - now;
            if let Some(p) = &pacer {
                p.sleep(wait);
            } else {
                thread::sleep(wait);
            }
        } else if now - next_tick > Duration::from_millis(100) {
            next_tick = now;
        }
        next_tick += block_duration;
    }

    if let Some(mut tap) = active_tap.take() {
        for enc in &mut tap.encoders {
            if let Ok(pkts) = enc.flush() {
                for p in pkts {
                    let _ = tap.tx.try_send(p);
                }
            }
        }
    }
    if let Some(mut rtap) = active_replay_tap.take() {
        for enc in &mut rtap.encoders {
            if let Ok(pkts) = enc.flush() {
                for p in pkts {
                    let _ = rtap.tx.try_send(p);
                }
            }
        }
    }
    if let Some(mut stap) = active_stream_tap.take() {
        if let Ok(pkts) = stap.encoder.flush() {
            for p in pkts {
                let _ = stap.tx.try_send(p);
            }
        }
        if let Some(mut vod_enc) = stap.vod_encoder
            && let Ok(pkts) = vod_enc.flush()
        {
            for p in pkts {
                let _ = stap.tx.try_send(p);
            }
        }
    }

    if let Some(handle) = mmcss_handle {
        // SAFETY: Reverts MMCSS registration created at top of thread.
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(handle);
        }
    }
}

pub fn db_to_linear(db: f32) -> f32 {
    if db <= -47.9 {
        0.0
    } else {
        10.0f32.powf(db / 20.0)
    }
}

pub fn apply_gain_and_measure(samples: &mut [f32], gain: f32) -> (f32, f32) {
    let mut peak_l = 0.0f32;
    let mut peak_r = 0.0f32;
    let (pairs, _) = samples.as_chunks_mut::<2>();
    for pair in pairs {
        pair[0] *= gain;
        pair[1] *= gain;
        peak_l = peak_l.max(pair[0].abs());
        peak_r = peak_r.max(pair[1].abs());
    }
    (peak_l.min(1.0), peak_r.min(1.0))
}

pub fn mix_into_tracks(src: &[f32], track_mask: u8, track_buses: &mut [Vec<f32>]) {
    for (trk, bus) in track_buses.iter_mut().enumerate() {
        if (track_mask & (1 << trk)) != 0 {
            mix_into_bus(src, bus);
        }
    }
}

pub fn mix_into_bus(src: &[f32], bus: &mut [f32]) {
    for (dst, &s) in bus.iter_mut().zip(src.iter()) {
        *dst += s;
    }
}

/// Musical soft-clip limiter preventing harsh digital distortion on loud gameplay peaks.
pub fn soft_limit_in_place(buf: &mut [f32]) {
    for s in buf.iter_mut() {
        let a = s.abs();
        if a > 0.90 {
            let sign = s.signum();
            let excess = a - 0.90;
            *s = sign * (0.90 + 0.095 * (excess / 0.095).tanh());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_track_routing_isolates_game_and_mic_stems() {
        let game = vec![0.4f32; 8];
        let mic = vec![0.25f32; 8];
        let mut buses = vec![vec![0.0f32; 8]; 4];

        // Track 1 (bit 0) = Master (game + mic), Track 2 (bit 1) = Game only, Track 3 (bit 2) = Mic only
        mix_into_tracks(&game, 0b0011, &mut buses);
        mix_into_tracks(&mic, 0b0101, &mut buses);

        assert!((buses[0][0] - 0.65).abs() < 1e-5);
        assert!((buses[1][0] - 0.40).abs() < 1e-5);
        assert!((buses[2][0] - 0.25).abs() < 1e-5);
        assert!((buses[3][0] - 0.00).abs() < 1e-5);
    }

    #[test]
    fn soft_limiter_keeps_peaks_below_unity() {
        let mut buf = vec![0.5, -0.5, 2.5, -4.0, 0.92];
        soft_limit_in_place(&mut buf);
        assert!((buf[0] - 0.5).abs() < 1e-6);
        assert!(buf[2] < 1.0 && buf[2] > 0.95);
        assert!(buf[3] > -1.0 && buf[3] < -0.95);
    }

    #[test]
    fn stream_bus_isolates_disabled_channels_from_live_mix() {
        let game = vec![0.35f32; 8];
        let spotify = vec![0.40f32; 8];
        let mut stream_bus = vec![0.0f32; 8];
        let mut record_buses = vec![vec![0.0f32; 8]; 4];

        // Game goes to stream + recording Track 1/2
        mix_into_tracks(&game, 0b0011, &mut record_buses);
        mix_into_bus(&game, &mut stream_bus);
        // Spotify goes ONLY to recording Track 4 (excluded from stream for DMCA safety)
        mix_into_tracks(&spotify, 0b1000, &mut record_buses);

        assert!((stream_bus[0] - 0.35).abs() < 1e-5);
        assert!((record_buses[3][0] - 0.40).abs() < 1e-5);
    }
}
