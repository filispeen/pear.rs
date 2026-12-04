use thiserror::Error;

/// Помилки підсистеми потокового аудіо, декодування, DSP та виводу.
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("помилка мережевого потоку аудіо: {0}")]
    Network(String),

    #[error("URL аудіопотоку застарів або недоступний (HTTP {status})")]
    StreamExpired { status: u16 },

    #[error("помилка декодування аудіо: {0}")]
    Decode(String),

    #[error("не знайдено підтримуваної аудіодоріжки в контейнері")]
    NoAudioTrack,

    #[error("помилка аудіопристрою виводу: {0}")]
    OutputDevice(String),

    #[error("некоректний параметр DSP: {0}")]
    InvalidDspParameter(String),

    #[error("аудіо-рушій зупинено")]
    EngineClosed,

    #[error("помилка вводу-виводу: {0}")]
    Io(#[from] std::io::Error),
}

/// Уніфікований результат операцій `pear-audio`.
pub type AudioResult<T> = Result<T, AudioError>;
