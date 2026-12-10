use thiserror::Error;

/// Error type for plugin registration, lifecycle, and settings validation.
#[derive(Debug, Error)]
pub enum PluginError {
    #[error("plugin '{0}' is not registered")]
    NotFound(String),

    #[error("invalid setting '{key}' for plugin '{plugin_id}': {reason}")]
    InvalidSetting {
        plugin_id: String,
        key: String,
        reason: String,
    },
}

/// Convenient result alias for `pear-plugins`.
pub type PluginResult<T> = Result<T, PluginError>;
