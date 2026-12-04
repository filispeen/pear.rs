use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

/// Стандартні 10 частотних смуг графічного еквалайзера (Гц).
pub const EQ_BAND_FREQUENCIES_HZ: [f64; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0,
];

/// Вбудовані пресети 10-смугового еквалайзера.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EqualizerPreset {
    #[default]
    Flat,
    BassBoost,
    Vocal,
    Rock,
    Electronic,
}

impl EqualizerPreset {
    /// Підсилення по кожній із 10 смуг у дБ (діапазон `-12.0..=+12.0`).
    #[must_use]
    pub const fn gains_db(self) -> [f32; 10] {
        match self {
            Self::Flat => [0.0; 10],
            Self::BassBoost => [6.0, 5.0, 4.0, 2.0, 0.5, 0.0, 0.0, 0.5, 1.0, 1.0],
            Self::Vocal => [-2.0, -1.5, -0.5, 1.0, 3.0, 4.0, 3.5, 2.0, 0.5, -0.5],
            Self::Rock => [4.5, 3.5, 1.5, -0.5, -1.0, 0.5, 2.5, 3.5, 4.0, 3.5],
            Self::Electronic => [5.0, 4.0, 2.0, 0.0, -1.0, 0.5, 2.0, 3.0, 4.0, 4.5],
        }
    }
}

/// Двополюсний IIR biquad-фільтр (Direct Form II Transposed, коефіцієнти в `f64`).
#[derive(Debug, Clone, Copy)]
struct BiquadFilter {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: [f64; 2],
    z2: [f64; 2],
}

impl BiquadFilter {
    const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: [0.0; 2],
            z2: [0.0; 2],
        }
    }

    /// Розрахунок коефіцієнтів peaking EQ за формулами RBJ Audio EQ Cookbook.
    fn configure_peaking(&mut self, sample_rate: f64, freq_hz: f64, q: f64, gain_db: f64) {
        if gain_db.abs() < 0.01 || sample_rate <= 0.0 || freq_hz >= sample_rate * 0.49 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }

        let a = 10.0_f64.powf(gain_db / 40.0);
        let omega = 2.0 * PI * freq_hz / sample_rate;
        let sin_w = omega.sin();
        let cos_w = omega.cos();
        let alpha = sin_w / (2.0 * q.max(0.1));

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w;
        let a2 = 1.0 - alpha / a;

        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    #[inline]
    fn process_sample(&mut self, channel: usize, input: f32) -> f32 {
        let ch = channel.min(1);
        let x = f64::from(input);
        let y = self.b0 * x + self.z1[ch];
        self.z1[ch] = self.b1 * x - self.a1 * y + self.z2[ch];
        self.z2[ch] = self.b2 * x - self.a2 * y;
        y as f32
    }

    fn reset_state(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
    }
}

/// 10-смуговий графічний еквалайзер без динамічних алокацій у гарячому циклі.
#[derive(Debug, Clone)]
pub struct EqualizerBank {
    enabled: bool,
    sample_rate: u32,
    gains_db: [f32; 10],
    filters: [BiquadFilter; 10],
}

impl EqualizerBank {
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let mut bank = Self {
            enabled: false,
            sample_rate: sample_rate.max(8_000),
            gains_db: [0.0; 10],
            filters: [BiquadFilter::identity(); 10],
        };
        bank.recompute_coefficients();
        bank
    }

    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.reset();
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let clamped = sample_rate.max(8_000);
        if self.sample_rate != clamped {
            self.sample_rate = clamped;
            self.recompute_coefficients();
            self.reset();
        }
    }

    pub fn set_preset(&mut self, preset: EqualizerPreset) {
        self.set_gains_db(preset.gains_db());
    }

    pub fn set_gains_db(&mut self, gains_db: [f32; 10]) {
        for (dst, src) in self.gains_db.iter_mut().zip(gains_db) {
            *dst = src.clamp(-12.0, 12.0);
        }
        self.recompute_coefficients();
    }

    pub fn set_band_gain_db(&mut self, band: usize, gain_db: f32) {
        if let Some(slot) = self.gains_db.get_mut(band) {
            *slot = gain_db.clamp(-12.0, 12.0);
            if let (Some(filter), Some(&freq)) =
                (self.filters.get_mut(band), EQ_BAND_FREQUENCIES_HZ.get(band))
            {
                filter.configure_peaking(f64::from(self.sample_rate), freq, 1.41, f64::from(*slot));
            }
        }
    }

    #[must_use]
    pub const fn gains_db(&self) -> &[f32; 10] {
        &self.gains_db
    }

    /// Обробляє interleaved PCM буфер (стерео або моно) на місці без алокацій.
    pub fn process_interleaved(&mut self, samples: &mut [f32], channels: usize) {
        if !self.enabled || channels == 0 {
            return;
        }
        for frame in samples.chunks_mut(channels) {
            for (ch, sample) in frame.iter_mut().enumerate().take(2) {
                let mut value = *sample;
                for filter in &mut self.filters {
                    value = filter.process_sample(ch, value);
                }
                *sample = value;
            }
        }
    }

    pub fn reset(&mut self) {
        for filter in &mut self.filters {
            filter.reset_state();
        }
    }

    fn recompute_coefficients(&mut self) {
        let sr = f64::from(self.sample_rate);
        for (idx, filter) in self.filters.iter_mut().enumerate() {
            let freq = EQ_BAND_FREQUENCIES_HZ[idx];
            let gain = f64::from(self.gains_db[idx]);
            filter.configure_peaking(sr, freq, 1.41, gain);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_equalizer_is_transparent() {
        let mut eq = EqualizerBank::new(48_000);
        eq.set_enabled(true);
        eq.set_preset(EqualizerPreset::Flat);

        let original = vec![0.25_f32, -0.5, 0.75, -0.125];
        let mut buf = original.clone();
        eq.process_interleaved(&mut buf, 2);

        for (a, b) in original.iter().zip(&buf) {
            assert!((a - b).abs() < 1e-6);
        }
    }

    #[test]
    fn bass_boost_amplifies_low_frequency_sine() {
        let sr = 48_000_u32;
        let mut eq = EqualizerBank::new(sr);
        eq.set_enabled(true);
        eq.set_band_gain_db(1, 9.0); // 62 Гц +9 дБ

        let frames = 4_096;
        let mut buf = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (2.0 * std::f32::consts::PI * 62.0 * (i as f32) / (sr as f32)).sin() * 0.2;
            buf.push(s);
            buf.push(s);
        }

        let input_rms: f32 =
            (buf.iter().skip(2_048).map(|s| s * s).sum::<f32>() / (buf.len() - 2_048) as f32).sqrt();
        eq.process_interleaved(&mut buf, 2);
        let output_rms: f32 =
            (buf.iter().skip(2_048).map(|s| s * s).sum::<f32>() / (buf.len() - 2_048) as f32).sqrt();

        assert!(output_rms > input_rms * 2.0);
    }
}
