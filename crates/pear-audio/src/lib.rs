//! Аудіо-рушій та модульний lock-free DSP-пайплайн для `pear-rs`.

pub mod decoder;
pub mod dsp;
pub mod error;
pub mod stream;

pub use decoder::{AudioStreamInfo, DecodeHint, DecodedPacket, SymphoniaDecoder, codec_registry};
pub use dsp::{
    CompressorConfig, CrossfadeConfig, DspCommand, DspPipeline, EQ_BAND_FREQUENCIES_HZ,
    EqualizerBank, EqualizerPreset, FftTapProducer, SilenceConfig, SpectrumAnalyzer,
    create_fft_tap,
};
pub use error::{AudioError, AudioResult};
pub use stream::{
    HttpRangeStream, ResolveUrlFuture, ResolvedStreamUrl, StreamBufferHandle, StreamConfig,
    StreamUrlResolver,
};
