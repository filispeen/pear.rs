//! Аудіо-рушій та модульний lock-free DSP-пайплайн для `pear-rs`.

pub mod dsp;
pub mod error;

pub use dsp::{
    CompressorConfig, CrossfadeConfig, DspCommand, DspPipeline, EQ_BAND_FREQUENCIES_HZ,
    EqualizerBank, EqualizerPreset, FftTapProducer, SilenceConfig, SpectrumAnalyzer,
    create_fft_tap,
};
pub use error::{AudioError, AudioResult};
