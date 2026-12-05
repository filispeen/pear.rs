use thiserror::Error;

/// Помилки підсистеми локального сховища, SQLite та дискового кешу.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("помилка SQLite: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("помилка файлової системи: {0}")]
    Io(#[from] std::io::Error),

    #[error("помилка серіалізації JSON: {0}")]
    Json(#[from] serde_json::Error),

    #[error("помилка обробки зображення обкладинки: {0}")]
    Image(#[from] image::ImageError),

    #[error("помилка доменної моделі: {0}")]
    Core(#[from] pear_core::CoreError),

    #[error("не вдалося визначити системні каталоги застосунку")]
    UnavailableDirectory,

    #[error("об'єкт сховища не знайдено: {0}")]
    NotFound(String),

    #[error("некоректні збережені дані: {0}")]
    InvalidData(String),

    #[error("помилка системного сховища секретів: {0}")]
    Keyring(String),
}

/// Уніфікований результат операцій `pear-storage`.
pub type StorageResult<T> = Result<T, StorageError>;
