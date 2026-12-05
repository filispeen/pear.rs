use thiserror::Error;

/// Core domain errors for `pear-core`.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("track ID cannot be empty")]
    EmptyTrackId,

    #[error("invalid queue index: {index} (queue length: {len})")]
    InvalidQueueIndex { index: usize, len: usize },

    #[error("invalid volume: {0} (valid range: 0.0..=1.0)")]
    InvalidVolume(f32),

    #[error("invalid playback speed: {0} (valid range: 0.25..=4.0)")]
    InvalidPlaybackSpeed(f32),

    #[error("event bus is closed")]
    EventBusClosed,

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("TOML configuration parse error: {0}")]
    TomlDeserialize(#[from] toml::de::Error),

    #[error("TOML configuration serialization error: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
}

/// Unified result type for `pear-core`.
pub type CoreResult<T> = Result<T, CoreError>;