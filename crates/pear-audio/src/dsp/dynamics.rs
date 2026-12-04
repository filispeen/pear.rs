use serde::{Deserialize, Serialize};

/// Налаштування динамічного аудіокомпресора.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressorConfig {
    pub enabled: bool,
    /// Поріг спрацьовування у dBFS (типово `-18.0`).
    pub threshold_db: f32,
    /// Ступінь стиснення (`1.0..=20.0`, типово `4.0`).
    pub ratio: f32,
    /// Час атаки в мілісекундах.
    pub attack_ms: f32,
    /// Час відновлення в мілісекундах.
    pub release_ms: f32,
    /// Компенсаційне підсилення у дБ.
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

/// Динамічний аудіокомпресор зі згладженим envelope follower без алокацій.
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
            config,
            sample_rate: sample_rate.max(8_000),
            envelope_db: -96.0,
            attack_coeff: 0.0,
            release_coeff: 0.0,
            makeup_linear: 1.0,
        };
        comp.recompute_coeffs();
        comp
    }

    pub fn set_config(&mut self, config: CompressorConfig) {
        self.config = CompressorConfig {
            enabled: config.enabled,
            threshold_db: config.threshold_db.clamp(-60.0, 0.0),
            ratio: config.ratio.clamp(1.0, 20.0),
            attack_ms: config.attack_ms.clamp(0.5, 250.0),
            release_ms: config.release_ms.clamp(5.0, 2_000.0),
            makeup_gain_db: config.makeup_gain_db.clamp(-12.0, 24.0),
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
            for &s in frame.iter() {
                peak = peak.max(s.abs());
            }
            let level_db = linear_to_dbfs(peak);
            let coeff = if level_db > self.envelope_db {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.envelope_db = coeff * self.envelope_db + (1.0 - coeff) * level_db;

            let over_db = (self.envelope_db - self.config.threshold_db).max(0.0);
            let gain_reduction_db = over_db * (1.0 - inv_ratio);
            let total_gain = dbfs_to_linear(-gain_reduction_db) * self.makeup_linear;

            for sample in frame.iter_mut() {
                *sample = (*sample * total_gain).clamp(-1.0, 1.0);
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

/// Налаштування детектора тиші (для плагіна Skip Silences).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SilenceConfig {
    pub enabled: bool,
    /// Поріг тиші у dBFS (типово `-45.0`).
    pub threshold_db: f32,
    /// Мінімальна тривалість тиші (мс) перед спрацюванням.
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

/// Детектор тривалої тиші за RMS рівнем блоку.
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
        Self {
            config,
            sample_rate,
            silent_frames: 0,
            is_silent: false,
            last_rms_db: -96.0,
        }
    }

    pub fn set_config(&mut self, config: SilenceConfig) {
        self.config = SilenceConfig {
            enabled: config.enabled,
            threshold_db: config.threshold_db.clamp(-90.0, -5.0),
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

    /// Аналізує блок PCM-семплів і повертає `true`, якщо активна тривала тиша.
    pub fn analyze(&mut self, samples: &[f32], channels: usize) -> bool {
        if !self.config.enabled || samples.is_empty() || channels == 0 {
            self.is_silent = false;
            return false;
        }
        let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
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

/// Налаштування плавного зведення треків (Crossfade).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CrossfadeConfig {
    pub enabled: bool,
    /// Тривалість зведення у мілісекундах (`1000..=12000`).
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
    /// Обчислює equal-power коефіцієнти `(fade_out, fade_in)` для прогресу `t ∈ [0.0, 1.0]`.
    #[must_use]
    pub fn equal_power_gains(t: f32) -> (f32, f32) {
        let clamped = t.clamp(0.0, 1.0);
        let angle = clamped * std::f32::consts::FRAC_PI_2;
        (angle.cos(), angle.sin())
    }
}

#[inline]
#[must_use]
pub fn linear_to_dbfs(linear: f32) -> f32 {
    if linear <= 1e-5 {
        -100.0
    } else {
        20.0 * linear.log10()
    }
}

#[inline]
#[must_use]
pub fn dbfs_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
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
        let silent_block = vec![0.0_f32; 2_400 * 2]; // 50 мс стерео
        assert!(!det.analyze(&silent_block, 2));
        assert!(det.analyze(&silent_block, 2)); // 100 мс сумарно

        let loud_block = vec![0.5_f32; 256];
        assert!(!det.analyze(&loud_block, 2));
    }

    #[test]
    fn equal_power_crossfade_preserves_energy() {
        let (out_mid, in_mid) = CrossfadeConfig::equal_power_gains(0.5);
        let power = out_mid * out_mid + in_mid * in_mid;
        assert!((power - 1.0).abs() < 1e-5);
    }
}
