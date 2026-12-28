//! Error types for UVC control transport and capability probing.

use om_core::controls::ControlValue;
use om_core::CoreError;

/// Low-level USB control-transfer error, classified so callers can tell a
/// STALL (unsupported request) from a timeout or an I/O failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// The device stalled the control pipe (`LIBUSB_ERROR_PIPE`): the request
    /// is not supported.
    #[error("control request stalled (pipe)")]
    Stall,
    /// The transfer timed out.
    #[error("control request timed out")]
    Timeout,
    /// The device is no longer present.
    #[error("device not found (disconnected)")]
    NoDevice,
    /// Access to the device was denied.
    #[error("access denied")]
    Access,
    /// Other I/O failure.
    #[error("I/O error: {0}")]
    Io(String),
    /// Any other libusb error.
    #[error("{0}")]
    Other(String),
}

impl TransportError {
    /// Map a `rusb` error to a classified transport error.
    pub fn from_rusb(err: rusb::Error) -> Self {
        match err {
            rusb::Error::Pipe => TransportError::Stall,
            rusb::Error::Timeout => TransportError::Timeout,
            rusb::Error::NoDevice => TransportError::NoDevice,
            rusb::Error::Access => TransportError::Access,
            rusb::Error::Busy => TransportError::Io("device busy".to_string()),
            rusb::Error::Io => TransportError::Io("libusb I/O error".to_string()),
            other => TransportError::Other(format!("libusb: {other}")),
        }
    }

    /// True if the device rejected the request with a STALL.
    pub fn is_stall(&self) -> bool {
        matches!(self, TransportError::Stall)
    }

    /// True if the transfer timed out.
    pub fn is_timeout(&self) -> bool {
        matches!(self, TransportError::Timeout)
    }

    /// True if a `SET_CUR` returning this error may still have been applied by
    /// the firmware (this camera's firmware times out on writes but applies
    /// them). Callers should read back the value to decide.
    pub fn may_have_applied_set(&self) -> bool {
        matches!(self, TransportError::Timeout | TransportError::Io(_))
    }
}

/// High-level control transport / probing errors.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CtrlError {
    /// A USB control transfer failed.
    #[error("USB transport error: {0}")]
    Transport(#[from] TransportError),
    /// A device matching the selector could not be found.
    #[error("device not found: {0}")]
    DeviceNotFound(String),
    /// Opening or initialising the device failed.
    #[error("failed to open device: {0}")]
    Open(String),
    /// The control was not discovered during probing.
    #[error("control not probed: {0} (call probe_controls first)")]
    UnknownControl(String),
    /// The control exists but cannot be written.
    #[error("control is not writable: {0}")]
    NotWritable(String),
    /// The supplied value has the wrong type or encoding.
    #[error("invalid value for {id}: {message}")]
    InvalidValue { id: String, message: String },
    /// A write was attempted and the read-back did not match the requested
    /// (clamped) value.
    #[error("SET verification failed for {id}: requested {requested:?}, read back {actual:?}")]
    VerifyFailed {
        id: String,
        requested: ControlValue,
        actual: ControlValue,
    },
    /// Descriptor parsing failed.
    #[error("descriptor error: {0}")]
    Descriptor(String),
    /// Any other control error.
    #[error("{0}")]
    Other(String),
}

impl From<om_uvc::UvcError> for CtrlError {
    fn from(err: om_uvc::UvcError) -> Self {
        CtrlError::Descriptor(err.to_string())
    }
}

impl From<CtrlError> for CoreError {
    fn from(err: CtrlError) -> Self {
        match err {
            CtrlError::DeviceNotFound(msg) => CoreError::DeviceNotFound(msg),
            CtrlError::UnknownControl(id) | CtrlError::NotWritable(id) => {
                CoreError::NotSupported(id)
            }
            CtrlError::Transport(TransportError::Access) => {
                CoreError::PermissionDenied(err.to_string())
            }
            CtrlError::Transport(TransportError::Stall) => CoreError::NotSupported(err.to_string()),
            CtrlError::InvalidValue { .. } | CtrlError::VerifyFailed { .. } => {
                CoreError::InvalidArgument(err.to_string())
            }
            other => CoreError::Io(other.to_string()),
        }
    }
}
