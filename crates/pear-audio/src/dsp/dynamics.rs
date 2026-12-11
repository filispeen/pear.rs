use serde::{Deserialize, Serialize};

fn sanitize_param(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}

/// Dynamic audio compressor settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressorConfig {
    pub enabled: bool,
    /// Trigger threshold in dBFS (default `-18.0`).
    pub threshold_db: f32,
    /// Compression ratio (`1.0..=20.0`, default `4.0`).
    pub ratio: f32,
    /// Attack time in milliseconds.
    pub attack_ms: f32,
    /// Release time in milliseconds.
    pub release_ms: f32,
    /// Makeup gain in dB.
    pub makeup_gain_db: f32,
}

impl Default for CompressorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -18.0,
            ratio: 4.0,
            attack_ms: 10.0,
            release_ms: 120.0,
            makeup_gain_db: 2.0,
        }
    }
}

/// Dynamic audio compressor with a smoothed envelope follower and zero allocations.
#[derive(Debug, Clone)]
pub struct AudioCompressor {
    config: CompressorConfig,
    sample_rate: u32,
    envelope_db: f32,
    attack_coeff: f32,
    release_coeff: f32,
    makeup_linear: f32,
}

impl AudioCompressor {
    #[must_use]
    pub fn new(sample_rate: u32, config: CompressorConfig) -> Self {
        let mut comp = Self {
            config: CompressorConfig::default(),
            sample_rate: sample_rate.max(8_000),
            envelope_db: -96.0,
            attack_coeff: 0.0,
            release_coeff: 0.0,
            makeup_linear: 1.0,
        };
        comp.set_config(config);
        comp
    }

    pub fn set_config(&mut self, config: CompressorConfig) {
        let defaults = CompressorConfig::default();
        self.config = CompressorConfig {
            enabled: config.enabled,
            threshold_db: sanitize_param(config.threshold_db, defaults.threshold_db, -60.0, 0.0),
            ratio: sanitize_param(config.ratio, defaults.ratio, 1.0, 20.0),
            attack_ms: sanitize_param(config.attack_ms, defaults.attack_ms, 0.5, 250.0),
            release_ms: sanitize_param(config.release_ms, defaults.release_ms, 5.0, 2_000.0),
            makeup_gain_db: sanitize_param(
                config.makeup_gain_db,
                defaults.makeup_gain_db,
                -12.0,
                24.0,
            ),
        };
        self.recompute_coeffs();
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8_000);
        self.recompute_coeffs();
    }

    pub fn reset(&mut self) {
        self.envelope_db = -96.0;
    }

    pub fn process_interleaved(&mut self, samples: &mut [f32], channels: usize) {
        if !self.config.enabled || channels == 0 {
            return;
        }
        let inv_ratio = 1.0 / self.config.ratio;

        for frame in samples.chunks_mut(channels) {
            let mut peak = 0.0_f32;
            for sample in frame.iter_mut() {
                let safe = if sample.is_finite() { *sample } else { 0.0 };
                *sample = safe;
                peak = peak.max(safe.abs());
            }
            let level_db = linear_to_dbfs(peak);
            let coeff = if level_db > self.envelope_db {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            let next_env = coeff * self.envelope_db + (1.0 - coeff) * level_db;
            self.envelope_db = if next_env.is_finite() {
                next_env
            } else {
                -96.0
            };

            let over_db = (self.envelope_db - self.config.threshold_db).max(0.0);
            let gain_reduction_db = over_db * (1.0 - inv_ratio);
            let total_gain = dbfs_to_linear(-gain_reduction_db) * self.makeup_linear;

            for sample in frame.iter_mut() {
                let scaled = *sample * total_gain;
                *sample = if scaled.is_finite() {
                    scaled.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
        }
    }

    fn recompute_coeffs(&mut self) {
        let sr = self.sample_rate as f32;
        self.attack_coeff = (-1.0 / (0.001 * self.config.attack_ms * sr)).exp();
        self.release_coeff = (-1.0 / (0.001 * self.config.release_ms * sr)).exp();
        self.makeup_linear = dbfs_to_linear(self.config.makeup_gain_db);
    }
}

/// Silence detector settings (for the Skip Silences plugin).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SilenceConfig {
    pub enabled: bool,
    /// Silence threshold in dBFS (default `-45.0`).
    pub threshold_db: f32,
    /// Minimum silence duration (ms) before triggering.
    pub min_duration_ms: u32,
}

impl Default for SilenceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -45.0,
            min_duration_ms: 350,
        }
    }
}

/// Sustained silence detector based on block RMS level.
#[derive(Debug, Clone)]
pub struct SilenceDetector {
    config: SilenceConfig,
    sample_rate: u32,
    silent_frames: u64,
    is_silent: bool,
    last_rms_db: f32,
}

impl SilenceDetector {
    #[must_use]
    pub const fn new(sample_rate: u32, config: SilenceConfig) -> Self {
        let threshold_db = if config.threshold_db.is_finite() {
            config.threshold_db.clamp(-90.0, -5.0)
        } else {
            -45.0
        };
        let min_duration_ms = if config.min_duration_ms < 50 {
            50
        } else if config.min_duration_ms > 5_000 {
            5_000
        } else {
            config.min_duration_ms
        };
        Self {
            config: SilenceConfig {
                enabled: config.enabled,
                threshold_db,
                min_duration_ms,
            },
            sample_rate,
            silent_frames: 0,
            is_silent: false,
            last_rms_db: -96.0,
        }
    }

    pub fn set_config(&mut self, config: SilenceConfig) {
        let defaults = SilenceConfig::default();
        self.config = SilenceConfig {
            enabled: config.enabled,
            threshold_db: sanitize_param(config.threshold_db, defaults.threshold_db, -90.0, -5.0),
            min_duration_ms: config.min_duration_ms.clamp(50, 5_000),
        };
        if !self.config.enabled {
            self.reset();
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8_000);
    }

    pub fn reset(&mut self) {
        self.silent_frames = 0;
        self.is_silent = false;
        self.last_rms_db = -96.0;
    }

    /// Analyzes a PCM block and returns `true` if sustained silence is active.
    pub fn analyze(&mut self, samples: &[f32], channels: usize) -> bool {
        if !self.config.enabled || samples.is_empty() || channels == 0 {
            self.is_silent = false;
            return false;
        }
        let sum_sq: f32 = samples
            .iter()
            .map(|&s| {
                let safe = if s.is_finite() { s } else { 0.0 };
                safe * safe
            })
            .sum();
        let rms = (sum_sq / (samples.len() as f32)).sqrt();
        self.last_rms_db = linear_to_dbfs(rms);

        let frames = (samples.len() / channels) as u64;
        if self.last_rms_db < self.config.threshold_db {
            self.silent_frames = self.silent_frames.saturating_add(frames);
            let min_frames =
                (u64::from(self.sample_rate) * u64::from(self.config.min_duration_ms)) / 1_000;
            self.is_silent = self.silent_frames >= min_frames;
        } else {
            self.silent_frames = 0;
            self.is_silent = false;
        }
        self.is_silent
    }

    #[must_use]
    pub const fn is_silent(&self) -> bool {
        self.is_silent
    }

    #[must_use]
    pub const fn last_rms_db(&self) -> f32 {
        self.last_rms_db
    }
}

/// Smooth track crossfade settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CrossfadeConfig {
    pub enabled: bool,
    /// Crossfade duration in milliseconds (`1000..=12000`).
    pub duration_ms: u32,
}

impl Default for CrossfadeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            duration_ms: 4_000,
        }
    }
}

impl CrossfadeConfig {
    /// Computes equal-power `(fade_out, fade_in)` gains for progress `t` in `[0.0, 1.0]`.
    #[must_use]
    pub fn equal_power_gains(t: f32) -> (f32, f32) {
        let clamped = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let angle = clamped * std::f32::consts::FRAC_PI_2;
        (angle.cos(), angle.sin())
    }
}

#[inline]
#[must_use]
pub fn linear_to_dbfs(linear: f32) -> f32 {
    if !linear.is_finite() || linear <= 1e-5 {
        -100.0
    } else {
        20.0 * linear.log10()
    }
}

#[inline]
#[must_use]
pub fn dbfs_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        1.0
    } else {
        10.0_f32.powf(db / 20.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressor_attenuates_loud_signal() {
        let cfg = CompressorConfig {
            enabled: true,
            threshold_db: -20.0,
            ratio: 6.0,
            attack_ms: 1.0,
            release_ms: 50.0,
            makeup_gain_db: 0.0,
        };
        let mut comp = AudioCompressor::new(48_000, cfg);
        let mut buf = vec![0.9_f32; 4_096];
        comp.process_interleaved(&mut buf, 2);

        let tail_peak = buf
            .iter()
            .skip(2_048)
            .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
        assert!(tail_peak < 0.35, "expected compressed peak < 0.35, got {tail_peak}");
    }

    #[test]
    fn silence_detector_triggers_after_min_duration() {
        let cfg = SilenceConfig {
            enabled: true,
            threshold_db: -45.0,
            min_duration_ms: 100,
        };
        let mut det = SilenceDetector::new(48_000, cfg);
        let silent_block = vec![0.0_f32; 2_400 * 2]; // 50 ms stereo
        assert!(!det.analyze(&silent_block, 2));
        assert!(det.analyze(&silent_block, 2)); // 100 ms total

        let loud_block = vec![0.5_f32; 256];
        assert!(!det.analyze(&loud_block, 2));
    }

    #[test]
    fn equal_power_crossfade_preserves_energy() {
        let (out_mid, in_mid) = CrossfadeConfig::equal_power_gains(0.5);
        let power = out_mid * out_mid + in_mid * in_mid;
        assert!((power - 1.0).abs() < 1e-5);
    }

    #[test]
    fn dynamics_sanitize_nan_and_inf_parameters_and_samples() {
        let mut comp = AudioCompressor::new(
            48_000,
            CompressorConfig {
                enabled: true,
                threshold_db: f32::NAN,
                ratio: f32::INFINITY,
                attack_ms: f32::NAN,
                release_ms: f32::NEG_INFINITY,
                makeup_gain_db: f32::NAN,
            },
        );
        let mut buf = vec![f32::NAN, f32::INFINITY, 0.5, -0.5, f32::NEG_INFINITY, 0.25];
        comp.process_interleaved(&mut buf, 2);
        assert!(buf.iter().all(|s| s.is_finite()));

        let mut det = SilenceDetector::new(
            48_000,
            SilenceConfig {
                enabled: true,
                threshold_db: f32::NAN,
                min_duration_ms: 50,
            },
        );
        let _ = det.analyze(&[f32::NAN, f32::INFINITY, 0.0, 0.0], 2);
        assert!(det.last_rms_db().is_finite());

        let (fade_out, fade_in) = CrossfadeConfig::equal_power_gains(f32::NAN);
        assert!(fade_out.is_finite() && fade_in.is_finite());
    }
}
