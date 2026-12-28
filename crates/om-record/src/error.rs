//! Error type shared by the recording primitives in this crate.

use std::io;

/// Errors returned by [`crate::ReplayBuffer`] consumers and
/// [`crate::MjpegAviWriter`].
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    /// Underlying filesystem or stream error (open, write, seek, flush, ...).
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// A frame is not usable for the requested recording: wrong pixel format,
    /// dimensions that do not match the stream, an empty payload or a payload
    /// that is not a JPEG bitstream.
    #[error("invalid frame: {0}")]
    InvalidFrame(String),

    /// The requested format, dimensions or output size cannot be represented
    /// by the writer (for example exceeding the 4 GiB AVI/RIFF size limit).
    #[error("unsupported: {0}")]
    Unsupported(String),
}
