use thiserror::Error;

/// Помилки підсистеми YouTube Music API (`pear-ytm`).
#[derive(Debug, Error)]
pub enum YtmError {
    #[error("помилка клієнта YouTube Music: {0}")]
    Client(String),

    #[error("для треку не знайдено жодного доступного аудіопотоку без DRM")]
    NoAudioStream,

    #[error("ресурс YouTube Music не знайдено: {0}")]
    NotFound(String),

    #[error("некоректний запит до YouTube Music: {0}")]
    InvalidQuery(String),

    #[error("для цієї дії потрібна авторизація в акаунті Google")]
    AuthRequired,
}

/// Уніфікований результат операцій `pear-ytm`.
pub type YtmResult<T> = Result<T, YtmError>;
