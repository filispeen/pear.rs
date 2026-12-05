//! Нативний провайдер YouTube Music (InnerTube) для `pear-rs` поверх `rustypipe`.

pub mod error;
pub mod provider;
pub mod rustypipe_client;
pub mod stream_select;

pub use error::{YtmError, YtmResult};
pub use provider::{LyricsResult, MoodCategory, YtmFuture, YtmProvider, YtmStreamUrlResolver};
pub use rustypipe_client::RustyPipeYtmProvider;
pub use stream_select::{
    AudioQuality, ResolvedAudioStream, StreamCandidate, select_best_audio_stream,
};
