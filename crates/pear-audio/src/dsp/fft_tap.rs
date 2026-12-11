use std::f32::consts::PI;
use std::sync::Arc;

use ringbuf::traits::{Consumer as _, Observer as _, Producer as _, Split as _};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

/// FFT window size (power of two for SIMD efficiency).
pub const FFT_SIZE: usize = 1024;

/// Lock-free producer in the hot DSP chain that feeds a mono mix to the visualizer.
pub struct FftTapProducer {
    producer: HeapProd<f32>,
    enabled: bool,
}

impl FftTapProducer {
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Copies a mono downmix of the current PCM block into the FFT ring buffer without blocking.
    /// If the visualizer falls behind, excess samples are dropped without blocking audio.
    pub fn tap_interleaved(&mut self, samples: &[f32], channels: usize) {
        if !self.enabled || channels == 0 {
            return;
        }
        let inv_ch = 1.0 / (channels as f32);
        for frame in samples.chunks(channels) {
            if self.producer.is_full() {
                break;
            }
            let sum: f32 = frame
                .iter()
                .map(|&s| if s.is_finite() { s } else { 0.0 })
                .sum();
            let mono = sum * inv_ch;
            let _ = self.producer.try_push(if mono.is_finite() { mono } else { 0.0 });
        }
    }
}

/// FFT stream consumer for the UI visualizer (runs off the real-time audio thread).
pub struct SpectrumAnalyzer {
    consumer: HeapCons<f32>,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    ring: Vec<f32>,
    scratch: Vec<Complex<f32>>,
    smoothed_bins: Vec<f32>,
}

impl SpectrumAnalyzer {
    fn new(consumer: HeapCons<f32>, bar_count: usize) -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);

        let window = (0..FFT_SIZE)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * (i as f32) / ((FFT_SIZE - 1) as f32)).cos()))
            .collect();

        Self {
            consumer,
            fft,
            window,
            ring: vec![0.0; FFT_SIZE],
            scratch: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            smoothed_bins: vec![0.0; bar_count.max(8)],
        }
    }

    /// Reads new samples, computes the FFT, and returns smoothed logarithmic bars in `0.0..=1.0`.
    pub fn update_spectrum(&mut self) -> &[f32] {
        let available = self.consumer.occupied_len();
        if available == 0 {
            for b in &mut self.smoothed_bins {
                *b = if *b * 0.82 < 0.005 { 0.0 } else { *b * 0.82 };
            }
            return &self.smoothed_bins;
        }

        // If more than FFT_SIZE samples accumulated, skip stale samples.
        let skip = available.saturating_sub(FFT_SIZE);
        if skip > 0 {
            self.consumer.skip(skip);
        }

        let to_read = self.consumer.occupied_len().min(FFT_SIZE);
        if to_read > 0 {
            self.ring.copy_within(to_read..FFT_SIZE, 0);
            let tail = &mut self.ring[FFT_SIZE - to_read..];
            let _ = self.consumer.pop_slice(tail);
        }

        for i in 0..FFT_SIZE {
            self.scratch[i] = Complex::new(self.ring[i] * self.window[i], 0.0);
        }
        self.fft.process(&mut self.scratch);

        let half = FFT_SIZE / 2;
        let bars = self.smoothed_bins.len();
        let norm = (FFT_SIZE as f32) * 0.5;

        for bar_idx in 0..bars {
            // Logarithmic frequency spacing for a musical spectrum.
            let t0 = (bar_idx as f32) / (bars as f32);
            let t1 = ((bar_idx + 1) as f32) / (bars as f32);
            let start = ((half as f32).powf(t0) as usize).clamp(1, half - 1);
            let end = ((half as f32).powf(t1) as usize).clamp(start + 1, half);

            let mut peak = 0.0_f32;
            for bin in &self.scratch[start..end] {
                let mag = bin.norm() / norm;
                peak = peak.max(mag);
            }
            let db = if peak <= 1e-5 {
                -80.0
            } else {
                20.0 * peak.log10()
            };
            let normalized = ((db + 65.0) / 65.0).clamp(0.0, 1.0);

            // Smooth attack and decay for a 120 FPS visualizer.
            let prev = self.smoothed_bins[bar_idx];
            self.smoothed_bins[bar_idx] = if normalized > prev {
                prev * 0.35 + normalized * 0.65
            } else {
                prev * 0.82 + normalized * 0.18
            };
        }

        &self.smoothed_bins
    }
}

/// Creates a lock-free `(FftTapProducer, SpectrumAnalyzer)` pair.
#[must_use]
pub fn create_fft_tap(bar_count: usize) -> (FftTapProducer, SpectrumAnalyzer) {
    let rb = HeapRb::<f32>::new(FFT_SIZE * 4);
    let (producer, consumer) = rb.split();
    (
        FftTapProducer {
            producer,
            enabled: false,
        },
        SpectrumAnalyzer::new(consumer, bar_count),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_tap_detects_sine_wave_energy() {
        let (mut tap, mut analyzer) = create_fft_tap(32);
        tap.set_enabled(true);

        let sr = 48_000.0_f32;
        let mut stereo = Vec::with_capacity(FFT_SIZE * 2);
        for i in 0..FFT_SIZE {
            let s = (2.0 * PI * 1_000.0 * (i as f32) / sr).sin() * 0.8;
            stereo.push(s);
            stereo.push(s);
        }

        tap.tap_interleaved(&stereo, 2);
        let bars = analyzer.update_spectrum();
        let max_bar = bars.iter().copied().fold(0.0_f32, f32::max);
        assert!(max_bar > 0.3, "expected clear spectrum peak, got {max_bar}");
    }

    #[test]
    fn spectrum_analyzer_decays_to_zero_without_new_samples() {
        let (mut tap, mut analyzer) = create_fft_tap(16);
        tap.set_enabled(true);

        let sr = 48_000.0_f32;
        let mut stereo = Vec::with_capacity(FFT_SIZE * 2);
        for i in 0..FFT_SIZE {
            let s = (2.0 * PI * 1_000.0 * (i as f32) / sr).sin() * 0.8;
            stereo.push(s);
            stereo.push(s);
        }

        tap.tap_interleaved(&stereo, 2);
        let initial_peak = analyzer
            .update_spectrum()
            .iter()
            .copied()
            .fold(0.0_f32, f32::max);
        assert!(initial_peak > 0.3);

        // Subsequent calls with no new samples should decay smoothly down to 0.0.
        let after_one = analyzer
            .update_spectrum()
            .iter()
            .copied()
            .fold(0.0_f32, f32::max);
        assert!(after_one < initial_peak);

        for _ in 0..40 {
            let _ = analyzer.update_spectrum();
        }
        let final_peak = analyzer
            .update_spectrum()
            .iter()
            .copied()
            .fold(0.0_f32, f32::max);
        assert_eq!(final_peak, 0.0);
    }
}
