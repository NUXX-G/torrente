use std::io;

/// Errors returned by the SAM client.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot reach the SAM bridge: {0}")]
    Io(#[from] io::Error),
    #[error("SAM bridge does not support a compatible protocol version (need 3.1–3.3)")]
    NoVersion,
    #[error("SAM error {result}: {message}")]
    Sam { result: String, message: String },
    #[error("unexpected SAM reply: {0}")]
    Protocol(String),
    #[error("SAM operation timed out")]
    Timeout,
    #[error("the SAM session is closed")]
    SessionClosed,
    #[error("invalid I2P destination or key")]
    InvalidKey,
}

impl Error {
    /// Returns the SAM `RESULT=` code if this is a protocol-level error.
    pub fn result_code(&self) -> Option<&str> {
        match self {
            Error::Sam { result, .. } => Some(result),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
