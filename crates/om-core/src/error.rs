//! Common error type used across OpenMicro crates.

/// Errors that can occur in camera, control, image and document operations.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("not supported: {0}")]
    NotSupported(String),
    #[error("device not found: {0}")]
    DeviceNotFound(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("device busy: {0}")]
    Busy(String),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("{0}")]
    Other(String),
}

impl CoreError {
    pub fn other(msg: impl Into<String>) -> Self {
        CoreError::Other(msg.into())
    }

    pub fn not_supported(msg: impl Into<String>) -> Self {
        CoreError::NotSupported(msg.into())
    }
}

impl From<std::io::Error> for CoreError {
    fn from(value: std::io::Error) -> Self {
        CoreError::Io(value.to_string())
    }
}

pub type CoreResult<T> = Result<T, CoreError>;
