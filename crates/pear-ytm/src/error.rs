use thiserror::Error;

/// Errors for the YouTube Music API subsystem (`pear-ytm`).
#[derive(Debug, Error)]
pub enum YtmError {
    #[error("YouTube Music client error: {0}")]
    Client(String),

    #[error("no DRM-free audio stream found for track")]
    NoAudioStream,

    #[error("YouTube Music resource not found: {0}")]
    NotFound(String),

    #[error("invalid YouTube Music request: {0}")]
    InvalidQuery(String),

    #[error("Google account authentication is required for this action")]
    AuthRequired,
}

/// Unified result type for `pear-ytm` operations.
pub type YtmResult<T> = Result<T, YtmError>;
