use thiserror::Error;

/// Базові доменні помилки ядра `pear-core`.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("ідентифікатор треку не може бути порожнім")]
    EmptyTrackId,

    #[error("некоректний індекс у черзі: {index} (довжина черги: {len})")]
    InvalidQueueIndex { index: usize, len: usize },

    #[error("некоректна гучність: {0} (допустимий діапазон: 0.0..=1.0)")]
    InvalidVolume(f32),

    #[error("некоректна швидкість відтворення: {0} (допустимий діапазон: 0.25..=4.0)")]
    InvalidPlaybackSpeed(f32),

    #[error("шину подій закрито")]
    EventBusClosed,

    #[error("помилка JSON-серіалізації: {0}")]
    Json(#[from] serde_json::Error),

    #[error("помилка розбору TOML-конфігурації: {0}")]
    TomlDeserialize(#[from] toml::de::Error),

    #[error("помилка серіалізації TOML-конфігурації: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
}

/// Уніфікований тип результату для `pear-core`.
pub type CoreResult<T> = Result<T, CoreError>;