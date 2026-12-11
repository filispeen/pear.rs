pub mod biquad;
pub mod dynamics;
pub mod fft_tap;

use flume::{Receiver, Sender};

pub use biquad::{EQ_BAND_FREQUENCIES_HZ, EqualizerBank, EqualizerPreset};
pub use dynamics::{
    AudioCompressor, CompressorConfig, CrossfadeConfig, SilenceConfig, SilenceDetector,
};
pub use fft_tap::{FFT_SIZE, FftTapProducer, SpectrumAnalyzer, create_fft_tap};

/// Commands for live DSP parameter updates without blocking the audio stream.
#[derive(Debug, Clone)]
pub enum DspCommand {
    SetVolume(f32),
    SetMuted(bool),
    SetExponentialVolume(bool),
    SetPlaybackSpeed(f32),
    SetEqEnabled(bool),
    SetEqPreset(EqualizerPreset),
    SetEqGains([f32; 10]),
    SetEqBandGain { band: usize, gain_db: f32 },
    SetCompressor(CompressorConfig),
    SetSilenceDetector(SilenceConfig),
    SetCrossfade(CrossfadeConfig),
    SetVisualizerEnabled(bool),
    ResetState,
}

/// Full modular DSP chain between the decoder and CPAL output:
/// `Gain/Volume, Speed/Resampler, Parametric EQ, Audio Compressor, Silence Detector, Crossfade, FFT Tap`.
pub struct DspPipeline {
    cmd_rx: Receiver<DspCommand>,
    channels: usize,
    output_sample_rate: u32,
    target_volume: f32,
    current_gain: f32,
    muted: bool,
    exponential_volume: bool,
    playback_speed: f32,
    resample_phase: f64,
    prev_frame: [f32; 2],
    has_prev_frame: bool,
    eq: EqualizerBank,
    compressor: AudioCompressor,
    silence: SilenceDetector,
    crossfade: CrossfadeConfig,
    fft_tap: FftTapProducer,
}

impl DspPipeline {
    /// Creates the DSP pipeline and returns `(DspPipeline, Sender<DspCommand>, SpectrumAnalyzer)`.
    #[must_use]
    pub fn new(
        output_sample_rate: u32,
        channels: usize,
        spectrum_bars: usize,
    ) -> (Self, Sender<DspCommand>, SpectrumAnalyzer) {
        let (cmd_tx, cmd_rx) = flume::unbounded();
        let (fft_tap, analyzer) = create_fft_tap(spectrum_bars);
        let sr = output_sample_rate.max(8_000);

        let pipeline = Self {
            cmd_rx,
            channels: channels.clamp(1, 2),
            output_sample_rate: sr,
            target_volume: 0.8,
            current_gain: 0.8,
            muted: false,
            exponential_volume: true,
            playback_speed: 1.0,
            resample_phase: 0.0,
            prev_frame: [0.0; 2],
            has_prev_frame: false,
            eq: EqualizerBank::new(sr),
            compressor: AudioCompressor::new(sr, CompressorConfig::default()),
            silence: SilenceDetector::new(sr, SilenceConfig::default()),
            crossfade: CrossfadeConfig::default(),
            fft_tap,
        };

        (pipeline, cmd_tx, analyzer)
    }

    /// Applies all queued DSP commands before processing the next PCM block.
    pub fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                DspCommand::SetVolume(vol) => {
                    self.target_volume = if vol.is_finite() {
                        vol.clamp(0.0, 1.0)
                    } else {
                        0.8
                    };
                }
                DspCommand::SetMuted(muted) => {
                    self.muted = muted;
                }
                DspCommand::SetExponentialVolume(enabled) => {
                    self.exponential_volume = enabled;
                }
                DspCommand::SetPlaybackSpeed(speed) => {
                    self.playback_speed = if speed.is_finite() {
                        speed.clamp(0.25, 4.0)
                    } else {
                        1.0
                    };
                }
                DspCommand::SetEqEnabled(enabled) => self.eq.set_enabled(enabled),
                DspCommand::SetEqPreset(preset) => self.eq.set_preset(preset),
                DspCommand::SetEqGains(gains) => self.eq.set_gains_db(gains),
                DspCommand::SetEqBandGain { band, gain_db } => {
                    self.eq.set_band_gain_db(band, gain_db);
                }
                DspCommand::SetCompressor(cfg) => self.compressor.set_config(cfg),
                DspCommand::SetSilenceDetector(cfg) => self.silence.set_config(cfg),
                DspCommand::SetCrossfade(cfg) => self.crossfade = cfg,
                DspCommand::SetVisualizerEnabled(enabled) => self.fft_tap.set_enabled(enabled),
                DspCommand::ResetState => self.reset_state(),
            }
        }
    }

    pub fn set_output_format(&mut self, sample_rate: u32, channels: usize) {
        self.output_sample_rate = sample_rate.max(8_000);
        self.channels = channels.clamp(1, 2);
        self.eq.set_sample_rate(self.output_sample_rate);
        self.compressor.set_sample_rate(self.output_sample_rate);
        self.silence.set_sample_rate(self.output_sample_rate);
    }

    pub fn reset_state(&mut self) {
        self.resample_phase = 0.0;
        self.prev_frame = [0.0; 2];
        self.has_prev_frame = false;
        self.eq.reset();
        self.compressor.reset();
        self.silence.reset();
    }

    #[must_use]
    pub const fn is_silent(&self) -> bool {
        self.silence.is_silent()
    }

    #[must_use]
    pub const fn playback_speed(&self) -> f32 {
        self.playback_speed
    }

    #[must_use]
    pub const fn crossfade_config(&self) -> CrossfadeConfig {
        self.crossfade
    }

    /// Runs a decoded block through the entire DSP chain into `out_buf` (reusable buffer).
    ///
    /// Returns `true` if the silence detector detected sustained silence in this block.
    pub fn process_block(
        &mut self,
        input: &[f32],
        input_channels: usize,
        input_sample_rate: u32,
        out_buf: &mut Vec<f32>,
    ) -> bool {
        self.drain_commands();
        out_buf.clear();

        if input.is_empty() || input_channels == 0 || input_sample_rate == 0 {
            return false;
        }

        // 1. Speed, sample-rate resampling, and channel adaptation into `out_buf`.
        self.resample_into(input, input_channels, input_sample_rate, out_buf);

        // 2. Parametric EQ (10-band biquad filters).
        self.eq.process_interleaved(out_buf, self.channels);

        // 3. Dynamic Audio Compressor.
        self.compressor.process_interleaved(out_buf, self.channels);

        // 4. Silence Detector (before final volume scaling so low volume is not treated as silence).
        let is_silent = self.silence.analyze(out_buf, self.channels);

        // 5. Gain / Volume with click-free ramp smoothing and optional exponential curve.
        self.apply_volume_ramp(out_buf);

        // 6. Lock-free FFT Tap for the visualizer.
        self.fft_tap.tap_interleaved(out_buf, self.channels);

        is_silent
    }

    fn target_linear_gain(&self) -> f32 {
        if self.muted || self.target_volume <= 0.0001 {
            return 0.0;
        }
        if self.exponential_volume {
            // Exponential curve with ~60 dB dynamic range (like PEAR Precise Volume).
            let v = self.target_volume;
            ((10.0_f32.powf(v * 2.0) - 1.0) / 99.0).clamp(0.0, 1.0)
        } else {
            self.target_volume
        }
    }

    fn apply_volume_ramp(&mut self, samples: &mut [f32]) {
        let target = self.target_linear_gain();
        let step = 1.0 / ((self.output_sample_rate as f32) * 0.015).max(1.0); // ~15 ms smooth ramp

        for frame in samples.chunks_mut(self.channels) {
            let diff = target - self.current_gain;
            if diff.abs() <= step {
                self.current_gain = target;
            } else {
                self.current_gain += diff.signum() * step;
            }
            for sample in frame.iter_mut() {
                let safe = if sample.is_finite() { *sample } else { 0.0 };
                *sample = (safe * self.current_gain).clamp(-1.0, 1.0);
            }
        }
    }

    fn resample_into(
        &mut self,
        input: &[f32],
        in_ch: usize,
        in_sr: u32,
        out_buf: &mut Vec<f32>,
    ) {
        let in_frames = input.len() / in_ch;
        if in_frames == 0 {
            return;
        }

        let sanitize = |s: f32| if s.is_finite() { s } else { 0.0 };
        let ratio = (f64::from(in_sr) * f64::from(self.playback_speed))
            / f64::from(self.output_sample_rate);

        // 1:1 fast path without interpolation (common case: 48 kHz at 1.0x).
        if (ratio - 1.0).abs() < 1e-6 && in_ch == self.channels {
            out_buf.extend(input.iter().copied().map(sanitize));
            let last_start = (in_frames - 1) * in_ch;
            self.prev_frame[0] = sanitize(input[last_start]);
            self.prev_frame[1] = if in_ch > 1 {
                sanitize(input[last_start + 1])
            } else {
                self.prev_frame[0]
            };
            self.has_prev_frame = true;
            return;
        }

        let read_frame = |idx: isize, prev: [f32; 2], has_prev: bool| -> [f32; 2] {
            if idx < 0 {
                if has_prev {
                    return prev;
                }
                let l = sanitize(input[0]);
                let r = if in_ch > 1 { sanitize(input[1]) } else { l };
                return [l, r];
            }
            let clamped = (idx as usize).min(in_frames - 1);
            let base = clamped * in_ch;
            let l = sanitize(input[base]);
            let r = if in_ch > 1 { sanitize(input[base + 1]) } else { l };
            [l, r]
        };

        let mut pos = self.resample_phase;
        let max_pos = in_frames as f64;
        while pos < max_pos {
            let idx = pos.floor() as isize;
            let frac = (pos - (idx as f64)) as f32;
            let f0 = read_frame(idx - 1, self.prev_frame, self.has_prev_frame);
            let f1 = read_frame(idx, self.prev_frame, self.has_prev_frame);
            let l = f0[0] + (f1[0] - f0[0]) * frac;
            let r = f0[1] + (f1[1] - f0[1]) * frac;

            if self.channels == 1 {
                out_buf.push((l + r) * 0.5);
            } else {
                out_buf.push(l);
                out_buf.push(r);
            }
            pos += ratio;
        }

        self.resample_phase = pos - max_pos;
        let last_start = (in_frames - 1) * in_ch;
        self.prev_frame[0] = sanitize(input[last_start]);
        self.prev_frame[1] = if in_ch > 1 {
            sanitize(input[last_start + 1])
        } else {
            self.prev_frame[0]
        };
        self.has_prev_frame = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_handles_speed_resampling_and_mute() {
        let (mut dsp, tx, _analyzer) = DspPipeline::new(48_000, 2, 16);
        assert!(tx.send(DspCommand::SetPlaybackSpeed(2.0)).is_ok());

        let input = vec![0.5_f32; 960 * 2];
        let mut out = Vec::with_capacity(2048);
        dsp.process_block(&input, 2, 48_000, &mut out);

        // At 2.0x speed, the output sample count is roughly halved.
        let out_frames = out.len() / 2;
        assert!((475..=485).contains(&out_frames), "unexpected out_frames: {out_frames}");

        // After Mute, the output signal smoothly ramps down to 0.
        assert!(tx.send(DspCommand::SetMuted(true)).is_ok());
        for _ in 0..4 {
            dsp.process_block(&input, 2, 48_000, &mut out);
        }
        let tail_max = out.iter().rev().take(64).fold(0.0_f32, |a, &b| a.max(b.abs()));
        assert!(tail_max < 1e-4, "expected muted tail near 0, got {tail_max}");
    }

    #[test]
    fn pipeline_is_resilient_to_nan_and_inf_commands_and_samples() {
        let (mut dsp, tx, _analyzer) = DspPipeline::new(48_000, 2, 16);
        assert!(tx.send(DspCommand::SetVolume(f32::NAN)).is_ok());
        assert!(tx.send(DspCommand::SetPlaybackSpeed(f32::INFINITY)).is_ok());
        assert!(tx.send(DspCommand::SetEqEnabled(true)).is_ok());
        assert!(tx.send(DspCommand::SetEqBandGain { band: 0, gain_db: f32::NAN }).is_ok());
        assert!(tx.send(DspCommand::SetCompressor(CompressorConfig {
            enabled: true,
            threshold_db: f32::NAN,
            ratio: f32::NAN,
            attack_ms: f32::INFINITY,
            release_ms: f32::NEG_INFINITY,
            makeup_gain_db: f32::NAN,
        })).is_ok());

        let input = vec![f32::NAN, f32::INFINITY, 0.4, -0.4, f32::NEG_INFINITY, 0.2, 0.1, -0.1];
        let mut out = Vec::new();
        dsp.process_block(&input, 2, 48_000, &mut out);

        assert_eq!(dsp.playback_speed(), 1.0);
        assert_eq!(out.len(), input.len());
        assert!(out.iter().all(|s| s.is_finite()));
    }
}
