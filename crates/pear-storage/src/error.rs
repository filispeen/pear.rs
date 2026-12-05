use thiserror::Error;

/// Errors for the local storage, SQLite, and disk cache subsystem.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("cover image processing error: {0}")]
    Image(#[from] image::ImageError),

    #[error("domain model error: {0}")]
    Core(#[from] pear_core::CoreError),

    #[error("failed to determine application system directories")]
    UnavailableDirectory,

    #[error("storage item not found: {0}")]
    NotFound(String),

    #[error("invalid stored data: {0}")]
    InvalidData(String),

    #[error("system secret store error: {0}")]
    Keyring(String),
}

/// Unified result type for `pear-storage` operations.
pub type StorageResult<T> = Result<T, StorageError>;
