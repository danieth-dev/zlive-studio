use std::collections::VecDeque;
use std::f32::consts::PI;

use nnnoiseless::DenoiseState;
use zlive_core::AudioFilterConfig;

use crate::AUDIO_SAMPLE_RATE;

const RNNOISE_FRAME: usize = DenoiseState::FRAME_SIZE; // 480 samples @ 48 kHz

#[derive(Debug, Clone, Copy)]
pub struct DspTelemetry {
    pub post_fx_db: f32,
    pub input_peak_db: f32,
    pub gate_open: bool,
    pub comp_gr_db: f32,
}

impl Default for DspTelemetry {
    fn default() -> Self {
        Self {
            post_fx_db: -120.0,
            input_peak_db: -120.0,
            gate_open: true,
            comp_gr_db: 0.0,
        }
    }
}

/// Direct Form II Transposed stereo biquad filter (zero-allocation).
#[derive(Debug, Clone, Default)]
struct StereoBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
    cached_key: (u32, i32, i32),
}

impl StereoBiquad {
    fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    fn set_highpass(&mut self, freq_hz: f32, sr: f32) {
        let f = freq_hz.clamp(20.0, 400.0);
        let key = (1, (f * 10.0) as i32, 0);
        if self.cached_key == key {
            return;
        }
        self.cached_key = key;
        let w0 = 2.0 * PI * f / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * std::f32::consts::SQRT_2);
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 + cos_w0) * 0.5) / a0;
        self.b1 = -(1.0 + cos_w0) / a0;
        self.b2 = ((1.0 + cos_w0) * 0.5) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn set_low_shelf(&mut self, freq_hz: f32, gain_db: f32, sr: f32) {
        let g = gain_db.clamp(-12.0, 12.0);
        let key = (2, (freq_hz * 10.0) as i32, (g * 100.0) as i32);
        if self.cached_key == key {
            return;
        }
        self.cached_key = key;
        if g.abs() < 0.05 {
            self.set_bypass();
            return;
        }
        let a = 10.0f32.powf(g / 40.0);
        let w0 = 2.0 * PI * freq_hz / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() * 0.5 * ((a + 1.0 / a) * (1.0 / 0.9 - 1.0) + 2.0).max(0.01).sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        self.b0 = (a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0;
        self.b1 = (2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        self.b2 = (a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0;
        self.a1 = (-2.0 * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        self.a2 = ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
    }

    fn set_peaking(&mut self, freq_hz: f32, q: f32, gain_db: f32, sr: f32) {
        let f = freq_hz.clamp(150.0, 6000.0);
        let g = gain_db.clamp(-12.0, 12.0);
        let key = (3, (f * 10.0) as i32, (g * 100.0) as i32);
        if self.cached_key == key {
            return;
        }
        self.cached_key = key;
        if g.abs() < 0.05 {
            self.set_bypass();
            return;
        }
        let a = 10.0f32.powf(g / 40.0);
        let w0 = 2.0 * PI * f / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * cos_w0) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha / a) / a0;
    }

    fn set_high_shelf(&mut self, freq_hz: f32, gain_db: f32, sr: f32) {
        let g = gain_db.clamp(-12.0, 12.0);
        let key = (4, (freq_hz * 10.0) as i32, (g * 100.0) as i32);
        if self.cached_key == key {
            return;
        }
        self.cached_key = key;
        if g.abs() < 0.05 {
            self.set_bypass();
            return;
        }
        let a = 10.0f32.powf(g / 40.0);
        let w0 = 2.0 * PI * freq_hz / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() * 0.5 * ((a + 1.0 / a) * (1.0 / 0.9 - 1.0) + 2.0).max(0.01).sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        self.b0 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0;
        self.b1 = (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        self.b2 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0;
        self.a1 = (2.0 * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        self.a2 = ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
    }

    fn set_bypass(&mut self) {
        self.b0 = 1.0;
        self.b1 = 0.0;
        self.b2 = 0.0;
        self.a1 = 0.0;
        self.a2 = 0.0;
    }

    #[inline]
    fn process_in_place(&mut self, stereo_interleaved: &mut [f32]) {
        if self.b0 == 1.0 && self.b1 == 0.0 && self.b2 == 0.0 && self.a1 == 0.0 && self.a2 == 0.0 {
            return;
        }
        for frame in stereo_interleaved.as_chunks_mut::<2>().0 {
            let xl = frame[0];
            let yl = self.b0 * xl + self.z1_l;
            self.z1_l = self.b1 * xl - self.a1 * yl + self.z2_l;
            self.z2_l = self.b2 * xl - self.a2 * yl;
            frame[0] = yl;

            let xr = frame[1];
            let yr = self.b0 * xr + self.z1_r;
            self.z1_r = self.b1 * xr - self.a1 * yr + self.z2_r;
            self.z2_r = self.b2 * xr - self.a2 * yr;
            frame[1] = yr;
        }
    }
}

struct RnnoiseProcessor {
    state_l: Box<DenoiseState<'static>>,
    state_r: Box<DenoiseState<'static>>,
    in_l: VecDeque<f32>,
    in_r: VecDeque<f32>,
    out_l: VecDeque<f32>,
    out_r: VecDeque<f32>,
    dry_l: VecDeque<f32>,
    dry_r: VecDeque<f32>,
    scratch_in: [f32; RNNOISE_FRAME],
    scratch_out: [f32; RNNOISE_FRAME],
    active: bool,
}

impl Default for RnnoiseProcessor {
    fn default() -> Self {
        Self {
            state_l: DenoiseState::new(),
            state_r: DenoiseState::new(),
            in_l: VecDeque::with_capacity(RNNOISE_FRAME * 4),
            in_r: VecDeque::with_capacity(RNNOISE_FRAME * 4),
            out_l: VecDeque::with_capacity(RNNOISE_FRAME * 4),
            out_r: VecDeque::with_capacity(RNNOISE_FRAME * 4),
            dry_l: VecDeque::with_capacity(RNNOISE_FRAME * 4),
            dry_r: VecDeque::with_capacity(RNNOISE_FRAME * 4),
            scratch_in: [0.0; RNNOISE_FRAME],
            scratch_out: [0.0; RNNOISE_FRAME],
            active: false,
        }
    }
}

impl RnnoiseProcessor {
    fn reset(&mut self) {
        if self.active {
            self.in_l.clear();
            self.in_r.clear();
            self.out_l.clear();
            self.out_r.clear();
            self.dry_l.clear();
            self.dry_r.clear();
            self.active = false;
        }
    }

    fn process_in_place(&mut self, stereo_interleaved: &mut [f32], mix: f32) {
        if !self.active {
            self.in_l.clear();
            self.in_r.clear();
            self.out_l.clear();
            self.out_r.clear();
            self.dry_l.clear();
            self.dry_r.clear();
            // Pre-pad out by 1 frame (480) for framing, and dry by 2 frames (960) to match
            // out pre-pad (480) + DenoiseState 50%-overlap-add synthesis latency (480).
            self.out_l.resize(RNNOISE_FRAME, 0.0);
            self.out_r.resize(RNNOISE_FRAME, 0.0);
            self.dry_l.resize(RNNOISE_FRAME * 2, 0.0);
            self.dry_r.resize(RNNOISE_FRAME * 2, 0.0);
            self.active = true;
        }

        let wet = mix.clamp(0.0, 1.0);
        let dry = 1.0 - wet;

        for frame in stereo_interleaved.as_chunks::<2>().0 {
            self.in_l.push_back(frame[0] * 32767.0);
            self.in_r.push_back(frame[1] * 32767.0);
            self.dry_l.push_back(frame[0]);
            self.dry_r.push_back(frame[1]);
        }

        while self.in_l.len() >= RNNOISE_FRAME {
            for i in 0..RNNOISE_FRAME {
                self.scratch_in[i] = self.in_l.pop_front().unwrap_or(0.0);
            }
            self.state_l
                .process_frame(&mut self.scratch_out, &self.scratch_in);
            for &s in &self.scratch_out {
                self.out_l.push_back(s / 32767.0);
            }

            for i in 0..RNNOISE_FRAME {
                self.scratch_in[i] = self.in_r.pop_front().unwrap_or(0.0);
            }
            self.state_r
                .process_frame(&mut self.scratch_out, &self.scratch_in);
            for &s in &self.scratch_out {
                self.out_r.push_back(s / 32767.0);
            }
        }

        for frame in stereo_interleaved.as_chunks_mut::<2>().0 {
            let dl = self.out_l.pop_front().unwrap_or(0.0);
            let dr = self.out_r.pop_front().unwrap_or(0.0);
            let dry_s_l = self.dry_l.pop_front().unwrap_or(frame[0]);
            let dry_s_r = self.dry_r.pop_front().unwrap_or(frame[1]);
            frame[0] = dry_s_l * dry + dl * wet;
            frame[1] = dry_s_r * dry + dr * wet;
        }
    }
}

const MAX_SYNC_OFFSET_MS: f32 = 500.0;
const MAX_SYNC_DELAY_FRAMES: usize = (AUDIO_SAMPLE_RATE as usize * 500) / 1000 + 1;

/// Dynamic sibilance reducer: band-pass sidechain detector + 1-pole high-band attenuation.
#[derive(Debug, Clone, Default)]
struct DeesserState {
    det_b0: f32,
    det_b1: f32,
    det_b2: f32,
    det_a1: f32,
    det_a2: f32,
    det_z1: f32,
    det_z2: f32,
    lp_l: f32,
    lp_r: f32,
    env: f32,
    cached_freq_key: i32,
}

impl DeesserState {
    fn reset(&mut self) {
        self.det_z1 = 0.0;
        self.det_z2 = 0.0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.env = 0.0;
    }

    fn update_detector_coeffs(&mut self, freq_hz: f32, sr: f32) {
        let f = freq_hz.clamp(4500.0, 9000.0);
        let key = (f * 10.0) as i32;
        if self.cached_freq_key == key {
            return;
        }
        self.cached_freq_key = key;
        let w0 = 2.0 * PI * f / sr;
        let alpha = w0.sin() / (2.0 * 2.0); // Q = 2.0 band-pass
        let cos_w0 = w0.cos();
        let a0 = 1.0 + alpha;
        self.det_b0 = alpha / a0;
        self.det_b1 = 0.0;
        self.det_b2 = -alpha / a0;
        self.det_a1 = (-2.0 * cos_w0) / a0;
        self.det_a2 = (1.0 - alpha) / a0;
    }

    fn process_in_place(&mut self, stereo_interleaved: &mut [f32], cfg: &AudioFilterConfig, sr: f32) {
        let freq = cfg.deesser_freq_hz.clamp(4500.0, 9000.0);
        self.update_detector_coeffs(freq, sr);

        let xover_hz = (freq * 0.45).clamp(2000.0, 5000.0);
        let lp_coeff = (-2.0 * PI * xover_hz / sr).exp();
        let att = time_coeff(1.5, sr);
        let rel = time_coeff(40.0, sr);
        let thresh_db = cfg.deesser_threshold_db.clamp(-45.0, -6.0);
        let max_atten_db = cfg.deesser_amount_db.clamp(0.0, 15.0);

        for frame in stereo_interleaved.as_chunks_mut::<2>().0 {
            let mono = 0.5 * (frame[0] + frame[1]);
            let det = self.det_b0 * mono + self.det_z1;
            self.det_z1 = self.det_b1 * mono - self.det_a1 * det + self.det_z2;
            self.det_z2 = self.det_b2 * mono - self.det_a2 * det;

            let level = det.abs();
            let c = if level > self.env { att } else { rel };
            self.env = level + c * (self.env - level);

            let env_db = lin_to_db(self.env);
            let atten_db = if env_db > thresh_db {
                ((env_db - thresh_db) * 0.65).min(max_atten_db)
            } else {
                0.0
            };
            let high_gain = db_to_lin(-atten_db);

            self.lp_l = frame[0] + lp_coeff * (self.lp_l - frame[0]);
            self.lp_r = frame[1] + lp_coeff * (self.lp_r - frame[1]);
            let high_l = frame[0] - self.lp_l;
            let high_r = frame[1] - self.lp_r;
            frame[0] = self.lp_l + high_l * high_gain;
            frame[1] = self.lp_r + high_r * high_gain;
        }
    }
}

/// Zero-allocation circular stereo delay line (0..500 ms) for audio/video lip-sync alignment.
#[derive(Debug, Clone, Default)]
struct SyncDelayLine {
    buf: Vec<f32>,
    write_frame: usize,
    last_delay_frames: usize,
}

impl SyncDelayLine {
    fn reset(&mut self) {
        if !self.buf.is_empty() {
            self.buf.fill(0.0);
        }
        self.write_frame = 0;
        self.last_delay_frames = 0;
    }

    fn process_in_place(&mut self, stereo_interleaved: &mut [f32], delay_ms: f32, sr: f32) {
        let clamped_ms = delay_ms.clamp(0.0, MAX_SYNC_OFFSET_MS);
        let delay_frames = ((clamped_ms * 0.001 * sr).round() as usize).min(MAX_SYNC_DELAY_FRAMES - 1);
        if delay_frames == 0 {
            self.reset();
            return;
        }
        if self.buf.is_empty() {
            self.buf.resize(MAX_SYNC_DELAY_FRAMES * 2, 0.0);
        }
        if delay_frames != self.last_delay_frames {
            self.last_delay_frames = delay_frames;
        }

        let cap = MAX_SYNC_DELAY_FRAMES;
        for frame in stereo_interleaved.as_chunks_mut::<2>().0 {
            let w_idx = self.write_frame * 2;
            self.buf[w_idx] = frame[0];
            self.buf[w_idx + 1] = frame[1];

            let read_frame = (self.write_frame + cap - delay_frames) % cap;
            let r_idx = read_frame * 2;
            frame[0] = self.buf[r_idx];
            frame[1] = self.buf[r_idx + 1];

            self.write_frame = (self.write_frame + 1) % cap;
        }
    }
}

/// Real-time 48 kHz studio DSP state per channel:
/// Pre-Gain -> HPF -> RNNoise -> Noise Gate (with Hold) -> 3-Band EQ -> De-esser -> RMS Soft-Knee Compressor -> Limiter -> Sync Delay -> Sidechain Ducking.
pub struct ChannelDspState {
    hpf: StereoBiquad,
    rnnoise: RnnoiseProcessor,
    eq_low: StereoBiquad,
    eq_mid: StereoBiquad,
    eq_high: StereoBiquad,
    deesser: DeesserState,
    sync_delay: SyncDelayLine,
    gate_open: bool,
    gate_hold_left: usize,
    gate_gain: f32,
    comp_env_sq: f32,
    limiter_env: f32,
    duck_gain: f32,
}

impl Default for ChannelDspState {
    fn default() -> Self {
        Self {
            hpf: StereoBiquad::default(),
            rnnoise: RnnoiseProcessor::default(),
            eq_low: StereoBiquad::default(),
            eq_mid: StereoBiquad::default(),
            eq_high: StereoBiquad::default(),
            deesser: DeesserState::default(),
            sync_delay: SyncDelayLine::default(),
            gate_open: true,
            gate_hold_left: 0,
            gate_gain: 1.0,
            comp_env_sq: 0.0,
            limiter_env: 0.0,
            duck_gain: 1.0,
        }
    }
}

impl ChannelDspState {
    /// Pass 1: applies Pre-Gain -> HPF -> RNNoise -> Noise Gate -> 3-Band EQ -> Compressor -> Limiter
    /// in-place on interleaved stereo f32 PCM and returns live DSP telemetry.
    pub fn process_primary(&mut self, stereo_interleaved: &mut [f32], cfg: &AudioFilterConfig) -> DspTelemetry {
        let sr = AUDIO_SAMPLE_RATE as f32;

        // 1. Pre-Gain (Input Trim)
        if cfg.input_gain_db.abs() > 0.05 {
            let trim = db_to_lin(cfg.input_gain_db.clamp(-12.0, 24.0));
            for s in stereo_interleaved.iter_mut() {
                *s *= trim;
            }
        }

        let mut input_peak = 0.0f32;
        for &s in stereo_interleaved.iter() {
            input_peak = input_peak.max(s.abs());
        }
        let input_peak_db = lin_to_db(input_peak);

        // 2. High-Pass Filter (12 dB/oct Butterworth)
        if cfg.hpf_enabled {
            self.hpf.set_highpass(cfg.hpf_freq_hz, sr);
            self.hpf.process_in_place(stereo_interleaved);
        } else {
            self.hpf.reset();
        }

        // 3. RNNoise Spectral Denoiser
        if cfg.rnnoise_enabled {
            self.rnnoise.process_in_place(stereo_interleaved, cfg.rnnoise_mix);
        } else {
            self.rnnoise.reset();
        }

        // 4. Noise Gate (with Hold time & hysteresis)
        if cfg.gate_enabled {
            let open_lin = db_to_lin(cfg.gate_threshold_db.clamp(-80.0, -10.0));
            let close_lin = db_to_lin((cfg.gate_threshold_db - 4.0).clamp(-84.0, -14.0));
            let hold_samples = (cfg.gate_hold_ms.clamp(0.0, 500.0) * 0.001 * sr) as usize;
            let attack_coeff = time_coeff(3.0, sr);
            let release_coeff = time_coeff(cfg.gate_release_ms.clamp(20.0, 800.0), sr);

            for frame in stereo_interleaved.as_chunks_mut::<2>().0 {
                let level = frame[0].abs().max(frame[1].abs());
                if level >= open_lin {
                    self.gate_open = true;
                    self.gate_hold_left = hold_samples;
                } else if level < close_lin {
                    if self.gate_hold_left > 0 {
                        self.gate_hold_left -= 1;
                    } else {
                        self.gate_open = false;
                    }
                }
                let target = if self.gate_open { 1.0 } else { 0.0 };
                let coeff = if target > self.gate_gain {
                    attack_coeff
                } else {
                    release_coeff
                };
                self.gate_gain = target + coeff * (self.gate_gain - target);
                frame[0] *= self.gate_gain;
                frame[1] *= self.gate_gain;
            }
        } else {
            self.gate_open = true;
            self.gate_hold_left = 0;
            self.gate_gain = 1.0;
        }

        // 5. 3-Band EQ (Low Shelf 120 Hz, Mid Peaking, High Shelf 6 kHz)
        if cfg.eq_enabled {
            self.eq_low.set_low_shelf(120.0, cfg.eq_low_gain_db, sr);
            self.eq_mid
                .set_peaking(cfg.eq_mid_freq_hz, 1.0, cfg.eq_mid_gain_db, sr);
            self.eq_high.set_high_shelf(6000.0, cfg.eq_high_gain_db, sr);
            self.eq_low.process_in_place(stereo_interleaved);
            self.eq_mid.process_in_place(stereo_interleaved);
            self.eq_high.process_in_place(stereo_interleaved);
        } else {
            self.eq_low.reset();
            self.eq_mid.reset();
            self.eq_high.reset();
        }

        // 5b. Dynamic De-esser (4.5-9 kHz sibilance control)
        if cfg.deesser_enabled {
            self.deesser.process_in_place(stereo_interleaved, cfg, sr);
        } else {
            self.deesser.reset();
        }

        // 6. RMS + Soft-Knee Dynamic Compressor
        let mut max_gr_db = 0.0f32;
        if cfg.comp_enabled {
            let thresh_db = cfg.comp_threshold_db.clamp(-48.0, -2.0);
            let ratio = cfg.comp_ratio.clamp(1.0, 12.0);
            let knee_db = cfg.comp_knee_db.clamp(0.0, 12.0);
            let half_knee = knee_db * 0.5;
            let makeup = db_to_lin(cfg.comp_makeup_db.clamp(0.0, 18.0));
            let attack_coeff = time_coeff(cfg.comp_attack_ms.clamp(1.0, 80.0), sr);
            let release_coeff = time_coeff(cfg.comp_release_ms.clamp(20.0, 600.0), sr);

            for frame in stereo_interleaved.as_chunks_mut::<2>().0 {
                let sq = 0.5 * (frame[0] * frame[0] + frame[1] * frame[1]);
                let coeff = if sq > self.comp_env_sq {
                    attack_coeff
                } else {
                    release_coeff
                };
                self.comp_env_sq = sq + coeff * (self.comp_env_sq - sq);
                let env_rms = self.comp_env_sq.sqrt();
                let env_db = lin_to_db(env_rms);

                let gain_db = if knee_db > 0.1
                    && env_db > (thresh_db - half_knee)
                    && env_db < (thresh_db + half_knee)
                {
                    let x = env_db - thresh_db + half_knee;
                    -((1.0 - 1.0 / ratio) * x * x) / (2.0 * knee_db)
                } else if env_db >= (thresh_db + half_knee) {
                    let over = env_db - thresh_db;
                    -(over - (over / ratio))
                } else {
                    0.0
                };

                max_gr_db = max_gr_db.max(-gain_db);
                let g = db_to_lin(gain_db) * makeup;
                frame[0] *= g;
                frame[1] *= g;
            }
        } else {
            self.comp_env_sq = 0.0;
        }

        // 7. Per-Channel Peak Limiter
        if cfg.limiter_enabled {
            let ceiling = db_to_lin(cfg.limiter_ceiling_db.clamp(-6.0, 0.0));
            let att = time_coeff(0.5, sr);
            let rel = time_coeff(50.0, sr);
            for frame in stereo_interleaved.as_chunks_mut::<2>().0 {
                let peak = frame[0].abs().max(frame[1].abs());
                let coeff = if peak > self.limiter_env { att } else { rel };
                self.limiter_env = peak + coeff * (self.limiter_env - peak);
                if self.limiter_env > ceiling {
                    let g = ceiling / self.limiter_env;
                    frame[0] *= g;
                    frame[1] *= g;
                }
            }
        } else {
            self.limiter_env = 0.0;
        }

        // 8. Sync Offset Delay Line (0..500 ms)
        if cfg.sync_offset_ms > 0.5 {
            self.sync_delay
                .process_in_place(stereo_interleaved, cfg.sync_offset_ms, sr);
        } else {
            self.sync_delay.reset();
        }

        let mut peak = 0.0f32;
        for &s in stereo_interleaved.iter() {
            peak = peak.max(s.abs());
        }
        DspTelemetry {
            post_fx_db: lin_to_db(peak),
            input_peak_db,
            gate_open: self.gate_open,
            comp_gr_db: max_gr_db,
        }
    }

    /// Pass 2: applies Sidechain Ducking in-place driven by another channel's post-FX dBFS level.
    pub fn process_ducking(
        &mut self,
        stereo_interleaved: &mut [f32],
        cfg: &AudioFilterConfig,
        trigger_level_db: Option<f32>,
    ) {
        if !cfg.duck_enabled {
            self.duck_gain = 1.0;
            return;
        }
        let sr = AUDIO_SAMPLE_RATE as f32;
        let amount_db = cfg.duck_amount_db.clamp(-30.0, 0.0);
        // Smooth proportional ramp over a 6 dB knee above threshold.
        let target = match trigger_level_db {
            Some(lvl) if lvl >= cfg.duck_threshold_db => {
                let depth = ((lvl - cfg.duck_threshold_db) / 6.0).clamp(0.25, 1.0);
                db_to_lin(amount_db * depth)
            }
            _ => 1.0,
        };
        let attack_coeff = time_coeff(12.0, sr);
        let release_coeff = time_coeff(cfg.duck_release_ms.clamp(50.0, 1500.0), sr);

        for frame in stereo_interleaved.as_chunks_mut::<2>().0 {
            let coeff = if target < self.duck_gain {
                attack_coeff
            } else {
                release_coeff
            };
            self.duck_gain = target + coeff * (self.duck_gain - target);
            frame[0] *= self.duck_gain;
            frame[1] *= self.duck_gain;
        }
    }
}

#[inline]
fn db_to_lin(db: f32) -> f32 {
    10.0f32.powf(db / 20.0)
}

#[inline]
fn lin_to_db(lin: f32) -> f32 {
    if lin <= 1e-6 {
        -120.0
    } else {
        20.0 * lin.log10()
    }
}

#[inline]
fn time_coeff(ms: f32, sample_rate: f32) -> f32 {
    let samples = (ms * 0.001 * sample_rate).max(1.0);
    (-1.0 / samples).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_gate_silences_low_floor_and_passes_voice() {
        let mut dsp = ChannelDspState::default();
        let cfg = AudioFilterConfig {
            gate_enabled: true,
            gate_threshold_db: -40.0,
            gate_hold_ms: 0.0,
            gate_release_ms: 20.0,
            ..Default::default()
        };

        let mut noise = vec![0.001f32; 4800 * 2];
        dsp.process_primary(&mut noise, &cfg);
        let tail = noise.last().copied().unwrap().abs();
        assert!(tail < 0.0002, "expected gated noise < 0.0002, got {tail}");

        let mut voice = vec![0.25f32; 2048 * 2];
        let tel = dsp.process_primary(&mut voice, &cfg);
        assert!(tel.post_fx_db > -14.0, "expected voice level > -14 dB, got {}", tel.post_fx_db);
        assert!(tel.gate_open);
    }

    #[test]
    fn compressor_reduces_loud_peaks_according_to_ratio() {
        let mut dsp = ChannelDspState::default();
        let cfg = AudioFilterConfig {
            comp_enabled: true,
            comp_threshold_db: -20.0,
            comp_ratio: 4.0,
            comp_knee_db: 0.0,
            comp_makeup_db: 0.0,
            ..Default::default()
        };
        let mut loud = vec![0.631f32; 4800 * 2];
        let tel = dsp.process_primary(&mut loud, &cfg);
        let tail = loud.last().copied().unwrap().abs();
        assert!(
            tail < 0.22 && tail > 0.12,
            "expected compressed tail ~0.16, got {tail}"
        );
        assert!(tel.comp_gr_db > 9.0, "expected GR > 9 dB, got {}", tel.comp_gr_db);
    }

    #[test]
    fn sidechain_ducking_attenuates_when_mic_speaks_and_recovers() {
        let mut dsp = ChannelDspState::default();
        let cfg = AudioFilterConfig {
            duck_enabled: true,
            duck_amount_db: -12.0,
            duck_threshold_db: -35.0,
            duck_release_ms: 60.0,
            ..Default::default()
        };

        let mut game = vec![0.5f32; 4800 * 2];
        dsp.process_ducking(&mut game, &cfg, Some(-18.0));
        let ducked = game.last().copied().unwrap().abs();
        assert!(ducked < 0.16, "expected ducked game audio < 0.16, got {ducked}");

        let mut game_after = vec![0.5f32; 16_000 * 2];
        dsp.process_ducking(&mut game_after, &cfg, Some(-90.0));
        let recovered = game_after.last().copied().unwrap().abs();
        assert!(recovered > 0.45, "expected recovered game audio > 0.45, got {recovered}");
    }

    #[test]
    fn input_gain_boosts_weak_mic_before_gate() {
        let mut dsp = ChannelDspState::default();
        let cfg = AudioFilterConfig {
            input_gain_db: 18.0,
            gate_enabled: true,
            gate_threshold_db: -35.0,
            ..Default::default()
        };
        let mut weak_voice = vec![0.008f32; 1024 * 2];
        let tel = dsp.process_primary(&mut weak_voice, &cfg);
        assert!(
            tel.post_fx_db > -26.0 && tel.post_fx_db < -22.0,
            "expected boosted level ~-24 dB, got {}",
            tel.post_fx_db
        );
    }

    #[test]
    fn hpf_attenuates_subsonic_rumble() {
        let mut dsp = ChannelDspState::default();
        let cfg = AudioFilterConfig {
            hpf_enabled: true,
            hpf_freq_hz: 120.0,
            ..Default::default()
        };
        // 30 Hz sine wave should be strongly attenuated by 120 Hz 12dB/oct HPF.
        let mut rumble = Vec::with_capacity(4800 * 2);
        for i in 0..4800 {
            let s = (2.0 * PI * 30.0 * (i as f32) / 48_000.0).sin() * 0.5;
            rumble.push(s);
            rumble.push(s);
        }
        dsp.process_primary(&mut rumble, &cfg);
        let tail_peak = rumble[4000 * 2..].iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(tail_peak < 0.06, "expected 30 Hz rumble < 0.06, got {tail_peak}");
    }

    #[test]
    fn limiter_caps_peaks_at_ceiling() {
        let mut dsp = ChannelDspState::default();
        let cfg = AudioFilterConfig {
            limiter_enabled: true,
            limiter_ceiling_db: -3.0,
            ..Default::default()
        };
        let mut hot = vec![0.95f32; 2048 * 2];
        dsp.process_primary(&mut hot, &cfg);
        let tail = hot.last().copied().unwrap().abs();
        let ceiling = db_to_lin(-3.0);
        assert!(tail <= ceiling + 0.02, "expected limited tail <= {ceiling}, got {tail}");
    }

    #[test]
    fn rnnoise_processes_frames_without_nan() {
        let mut dsp = ChannelDspState::default();
        let cfg = AudioFilterConfig {
            rnnoise_enabled: true,
            rnnoise_mix: 1.0,
            ..Default::default()
        };
        let mut buf = vec![0.02f32; 1024 * 2];
        let tel = dsp.process_primary(&mut buf, &cfg);
        assert!(buf.iter().all(|s| s.is_finite()));
        assert!(tel.post_fx_db.is_finite());
    }

    #[test]
    fn rnnoise_dry_wet_mix_has_no_slapback_echo() {
        let mut proc = RnnoiseProcessor::default();
        // Feed a 300 Hz tone for 250 ms, then silence for 250 ms.
        // If dry & wet are aligned, there must be NO secondary echo burst after the tone stops.
        let mut tone = Vec::with_capacity(4800 * 2);
        for i in 0..4800 {
            let s = (2.0 * PI * 300.0 * (i as f32) / 48_000.0).sin() * 0.3;
            tone.push(s);
            tone.push(s);
        }
        proc.process_in_place(&mut tone, 0.7);

        let mut silence = vec![0.0f32; 4800 * 2];
        proc.process_in_place(&mut silence, 0.7);
        // After the 20 ms latency tail (first 1100 frames), remaining silence must be < 0.01.
        let late_peak = silence[1500 * 2..]
            .iter()
            .fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(late_peak < 0.01, "expected no late echo, got {late_peak}");

        // Also verify DenoiseState's own latency on a 300 Hz burst:
        let mut wet_only = RnnoiseProcessor::default();
        let mut dry_only = RnnoiseProcessor::default();
        let mut a = vec![0.0f32; 2048 * 2];
        for i in 1024..2048 {
            let s = (2.0 * PI * 300.0 * (i as f32) / 48_000.0).sin() * 0.3;
            a[i * 2] = s;
            a[i * 2 + 1] = s;
        }
        let mut b = a.clone();
        wet_only.process_in_place(&mut a, 1.0);
        dry_only.process_in_place(&mut b, 0.0);
        let first_wet = a.iter().position(|&x| x.abs() > 0.05).unwrap_or(0) / 2;
        let first_dry = b.iter().position(|&x| x.abs() > 0.05).unwrap_or(0) / 2;
        let diff = (first_wet as isize - first_dry as isize).abs();
        assert!(diff < 120, "dry/wet misalignment: first_wet={first_wet}, first_dry={first_dry}");
    }

    #[test]
    fn deesser_attenuates_high_frequency_sibilance() {
        let mut dsp = ChannelDspState::default();
        let cfg = AudioFilterConfig {
            deesser_enabled: true,
            deesser_freq_hz: 6500.0,
            deesser_threshold_db: -30.0,
            deesser_amount_db: 12.0,
            ..Default::default()
        };
        let mut sibilance = Vec::with_capacity(4800 * 2);
        for i in 0..4800 {
            let s = (2.0 * PI * 6500.0 * (i as f32) / 48_000.0).sin() * 0.4;
            sibilance.push(s);
            sibilance.push(s);
        }
        dsp.process_primary(&mut sibilance, &cfg);
        let tail_peak = sibilance[4000 * 2..].iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(tail_peak < 0.25, "expected de-essed sibilance < 0.25, got {tail_peak}");
    }

    #[test]
    fn sync_offset_delays_signal_by_requested_ms() {
        let mut dsp = ChannelDspState::default();
        let cfg = AudioFilterConfig {
            sync_offset_ms: 20.0, // 20 ms = 960 frames @ 48 kHz
            ..Default::default()
        };
        let mut impulse_block = vec![0.5f32; 1024 * 2];
        dsp.process_primary(&mut impulse_block, &cfg);
        // First 960 stereo frames (1920 samples) must be 0.0; sample 960*2 must be 0.5.
        assert_eq!(impulse_block[0], 0.0);
        assert_eq!(impulse_block[959 * 2], 0.0);
        assert_eq!(impulse_block[960 * 2], 0.5);
    }
}
