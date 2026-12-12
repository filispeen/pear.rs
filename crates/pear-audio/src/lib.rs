//! Audio engine and modular lock-free DSP pipeline for `pear-rs`.

pub mod decoder;
pub mod dsp;
pub mod engine;
pub mod error;
pub mod output;
pub mod sabr;
pub mod stream;

pub use decoder::{AudioStreamInfo, DecodeHint, DecodedPacket, SymphoniaDecoder, codec_registry};
pub use dsp::{
    CompressorConfig, CrossfadeConfig, DspCommand, DspPipeline, EQ_BAND_FREQUENCIES_HZ,
    EqualizerBank, EqualizerPreset, FftTapProducer, SilenceConfig, SpectrumAnalyzer,
    create_fft_tap,
};
pub use engine::{AudioEngine, AudioEngineConfig, AudioEngineEvent, AudioSource, PreparedTrack};
pub use error::{AudioError, AudioResult};
pub use output::{
    AudioOutputDevice, AudioSink, CpalAudioOutput, NullAudioSink, OutputFormat,
    list_output_devices,
};
pub use sabr::{SabrAudioStream, SabrStreamParams};
pub use stream::{
    HttpRangeStream, ResolveUrlFuture, ResolvedStreamUrl, StreamBufferHandle, StreamCancelToken,
    StreamConfig, StreamUrlResolver, effective_stream_user_agent,
};
