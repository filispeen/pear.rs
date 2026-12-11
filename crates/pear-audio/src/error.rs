use thiserror::Error;

use crate::stream::ResolvedStreamUrl;

/// Errors for the audio streaming, decoding, DSP, and output subsystem.
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("audio network stream error: {0}")]
    Network(String),

    #[error("audio stream URL expired or unavailable (HTTP {status})")]
    StreamExpired { status: u16 },

    #[error("audio stream cancelled")]
    Cancelled,

    #[error("audio stream format changed during URL refresh")]
    StreamFormatChanged {
        old_mime: Option<String>,
        fresh: Box<ResolvedStreamUrl>,
    },

    #[error("audio decoding error: {0}")]
    Decode(String),

    #[error("no supported audio track found in container")]
    NoAudioTrack,

    #[error("audio output device error: {0}")]
    OutputDevice(String),

    #[error("invalid DSP parameter: {0}")]
    InvalidDspParameter(String),

    #[error("audio engine is stopped")]
    EngineClosed,

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Unified result type for `pear-audio` operations.
pub type AudioResult<T> = Result<T, AudioError>;
