use zlive_core::AudioFilterConfig;

use crate::AUDIO_SAMPLE_RATE;

/// Zero-allocation per-channel real-time 48 kHz studio DSP state
/// (Noise Gate + Dynamic Compressor + Sidechain Ducking).
#[derive(Debug, Clone)]
pub struct ChannelDspState {
    gate_open: bool,
    gate_gain: f32,
    comp_env: f32,
    duck_gain: f32,
}

impl Default for ChannelDspState {
    fn default() -> Self {
        Self {
            gate_open: false,
            gate_gain: 1.0,
            comp_env: 0.0,
            duck_gain: 1.0,
        }
    }
}

impl ChannelDspState {
    /// Pass 1: applies Noise Gate + Compressor in-place on interleaved stereo f32 PCM
    /// and returns the channel's post-FX peak level in dBFS (used as sidechain trigger).
    pub fn process_primary(&mut self, stereo_interleaved: &mut [f32], cfg: &AudioFilterConfig) -> f32 {
        let sr = AUDIO_SAMPLE_RATE as f32;

        if cfg.gate_enabled {
            let open_lin = db_to_lin(cfg.gate_threshold_db.clamp(-80.0, -10.0));
            // 4 dB hysteresis prevents rapid chattering near the threshold.
            let close_lin = db_to_lin((cfg.gate_threshold_db - 4.0).clamp(-84.0, -14.0));
            let attack_coeff = time_coeff(3.0, sr);
            let release_coeff = time_coeff(cfg.gate_release_ms.clamp(20.0, 800.0), sr);

            for frame in stereo_interleaved.as_chunks_mut::<2>().0 {
                let level = frame[0].abs().max(frame[1].abs());
                if level >= open_lin {
                    self.gate_open = true;
                } else if level < close_lin {
                    self.gate_open = false;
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
            self.gate_gain = 1.0;
        }

        if cfg.comp_enabled {
            let thresh_db = cfg.comp_threshold_db.clamp(-48.0, -2.0);
            let ratio = cfg.comp_ratio.clamp(1.0, 12.0);
            let makeup = db_to_lin(cfg.comp_makeup_db.clamp(0.0, 18.0));
            let attack_coeff = time_coeff(6.0, sr);
            let release_coeff = time_coeff(90.0, sr);

            for frame in stereo_interleaved.as_chunks_mut::<2>().0 {
                let level = frame[0].abs().max(frame[1].abs());
                let coeff = if level > self.comp_env {
                    attack_coeff
                } else {
                    release_coeff
                };
                self.comp_env = level + coeff * (self.comp_env - level);
                let env_db = lin_to_db(self.comp_env);
                let gain_db = if env_db > thresh_db {
                    let over = env_db - thresh_db;
                    -(over - (over / ratio))
                } else {
                    0.0
                };
                let g = db_to_lin(gain_db) * makeup;
                frame[0] *= g;
                frame[1] *= g;
            }
        } else {
            self.comp_env = 0.0;
        }

        let mut peak = 0.0f32;
        for &s in stereo_interleaved.iter() {
            peak = peak.max(s.abs());
        }
        lin_to_db(peak)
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
        let triggered = trigger_level_db.is_some_and(|lvl| lvl >= cfg.duck_threshold_db);
        let target = if triggered {
            db_to_lin(cfg.duck_amount_db.clamp(-30.0, 0.0))
        } else {
            1.0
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
            gate_release_ms: 20.0,
            ..Default::default()
        };

        // Low noise floor (-60 dB = 0.001) should be gated near zero after release.
        let mut noise = vec![0.001f32; 4800 * 2];
        dsp.process_primary(&mut noise, &cfg);
        let tail = noise.last().copied().unwrap().abs();
        assert!(tail < 0.0002, "expected gated noise < 0.0002, got {tail}");

        // Strong voice (-12 dB = 0.25) should open the gate cleanly.
        let mut voice = vec![0.25f32; 2048 * 2];
        let lvl = dsp.process_primary(&mut voice, &cfg);
        assert!(lvl > -14.0, "expected voice level > -14 dB, got {lvl}");
    }

    #[test]
    fn compressor_reduces_loud_peaks_according_to_ratio() {
        let mut dsp = ChannelDspState::default();
        let cfg = AudioFilterConfig {
            comp_enabled: true,
            comp_threshold_db: -20.0,
            comp_ratio: 4.0,
            comp_makeup_db: 0.0,
            ..Default::default()
        };
        // -4 dB input (~0.631) is 16 dB over -20 dB threshold -> should compress by ~12 dB to ~-16 dB (~0.158).
        let mut loud = vec![0.631f32; 4800 * 2];
        dsp.process_primary(&mut loud, &cfg);
        let tail = loud.last().copied().unwrap().abs();
        assert!(
            tail < 0.22 && tail > 0.12,
            "expected compressed tail ~0.16, got {tail}"
        );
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

        // Mic active at -18 dB -> game audio (0.5) should duck by -12 dB (~0.125).
        let mut game = vec![0.5f32; 4800 * 2];
        dsp.process_ducking(&mut game, &cfg, Some(-18.0));
        let ducked = game.last().copied().unwrap().abs();
        assert!(
            ducked < 0.16,
            "expected ducked game audio < 0.16, got {ducked}"
        );

        // Mic silent at -90 dB -> game audio should recover smoothly toward 0.5.
        let mut game_after = vec![0.5f32; 16_000 * 2];
        dsp.process_ducking(&mut game_after, &cfg, Some(-90.0));
        let recovered = game_after.last().copied().unwrap().abs();
        assert!(
            recovered > 0.45,
            "expected recovered game audio > 0.45, got {recovered}"
        );
    }
}
