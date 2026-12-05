use thiserror::Error;

#[derive(Debug, Error)]
pub enum SousouError {
    #[error("configuration error: {0}")]
    Config(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("index error: {0}")]
    Index(String),

    #[error("crawler error: {0}")]
    Crawler(String),

    #[error("safety sentinel blocked content: {0}")]
    SafetyBlocked(String),

    #[error("insufficient balance: required {required} cents, available {available} cents")]
    InsufficientBalance { required: i64, available: i64 },

    #[error("not found: {0}")]
    NotFound(String),

    #[error("internal error: {0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, SousouError>;
