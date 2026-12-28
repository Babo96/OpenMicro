//! Error type returned by every fallible operation in `om-encode`.

use std::io;

/// Errors returned by recorder creation, frame submission and finalisation.
#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    /// Filesystem error while creating, writing or probing the output file.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// The [`crate::RecordConfig`] is self-contradictory (zero or odd
    /// dimensions, non-finite frame rate, zero bitrate, ...).
    #[error("invalid config: {0}")]
    InvalidConfig(String),

    /// A pushed frame cannot be encoded: dimensions do not match the recorder
    /// configuration, the pixel format is unsupported (only RGBA8 and NV12 are
    /// accepted) or the payload length is wrong.
    #[error("invalid frame: {0}")]
    InvalidFrame(String),

    /// The requested feature (codec, pixel format, platform backend) is not
    /// available in this build or on this platform.
    #[error("unsupported: {0}")]
    Unsupported(String),

    /// A platform hardware encoder could not be created or started. With
    /// [`crate::Acceleration::Auto`] the factory falls back to the software
    /// encoder when this happens during recorder creation.
    #[error("hardware encoder unavailable: {0}")]
    HardwareUnavailable(String),

    /// The encoder failed while compressing a frame or while draining.
    #[error("encoder error: {0}")]
    Encoder(String),

    /// The MP4 muxer failed.
    #[error("muxer error: {0}")]
    Muxer(String),
}
