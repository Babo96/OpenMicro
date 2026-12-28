//! OpenMicro shared domain types.
//!
//! This crate is UI- and platform-agnostic. Every other crate depends on it.

pub mod camera;
pub mod controls;
pub mod error;
pub mod frame;
pub mod orientation;

pub use camera::{CameraBackend, CameraDevice, CameraInfo, FrameSink, StreamFormat, VideoFormat};
pub use controls::{
    Control, ControlKind, ControlSource, ControlValue, MenuOption,
};
pub use error::{CoreError, CoreResult};
pub use frame::{Frame, PixelFormat};
pub use orientation::ImageOrientation;
