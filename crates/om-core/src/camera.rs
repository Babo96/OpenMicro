//! Camera backend abstraction implemented per OS (AVFoundation, V4L2, Media Foundation)
//! and by the synthetic fake backend used for tests and UI development.

use crate::controls::{Control, ControlValue};
use crate::error::{CoreError, CoreResult};
use crate::frame::{Frame, PixelFormat};
use serde::{Deserialize, Serialize};

/// Receiver side of the frame channel handed to [`CameraDevice::start`].
pub type FrameSink = crossbeam_channel::Sender<Frame>;

/// Description of an enumerated camera.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraInfo {
    /// Stable identifier within a backend (e.g. AVFoundation uniqueID, V4L2 path,
    /// Media Foundation symbolic link, or fake id).
    pub id: String,
    /// Display name.
    pub name: String,
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    pub serial: Option<String>,
    /// Backend that produced this entry: "avfoundation", "v4l2", "msmf", "fake".
    pub backend: String,
}

impl CameraInfo {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        backend: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            vendor_id: None,
            product_id: None,
            serial: None,
            backend: backend.into(),
        }
    }
}

/// A capture format offered by a camera (without committing to a frame rate).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoFormat {
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormat,
    pub min_fps: f32,
    pub max_fps: f32,
}

impl VideoFormat {
    pub fn new(width: u32, height: u32, pixel_format: PixelFormat, fps: f32) -> Self {
        Self {
            width,
            height,
            pixel_format,
            min_fps: fps,
            max_fps: fps,
        }
    }
}

/// The format/frame rate actually configured on the device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamFormat {
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormat,
    pub fps: f32,
}

/// A camera backend: enumerates devices and opens them.
pub trait CameraBackend: Send + Sync {
    /// Short backend name, e.g. "fake", "avfoundation", "v4l2", "msmf".
    fn name(&self) -> &'static str;

    /// List currently available cameras.
    fn enumerate(&self) -> CoreResult<Vec<CameraInfo>>;

    /// Open a camera by its [`CameraInfo::id`].
    fn open(&self, id: &str) -> CoreResult<Box<dyn CameraDevice>>;
}

/// An open camera device.
///
/// Typical lifecycle: `formats()` → `configure()` → `start(sink)` → `stop()`.
pub trait CameraDevice: Send {
    fn info(&self) -> &CameraInfo;

    /// List supported capture formats.
    fn formats(&mut self) -> CoreResult<Vec<VideoFormat>>;

    /// Configure width/height/fps. The returned [`StreamFormat`] is what the device
    /// actually accepted (may differ in pixel format or fps).
    fn configure(&mut self, width: u32, height: u32, fps: f32) -> CoreResult<StreamFormat>;

    /// Format currently configured, if any.
    fn current_format(&self) -> Option<StreamFormat> {
        None
    }

    /// Start delivering frames into `sink`. Returns once streaming has been requested;
    /// frames arrive asynchronously. The backend must stop cleanly on `stop()` or drop.
    fn start(&mut self, sink: FrameSink) -> CoreResult<()>;

    /// Stop streaming and release capture resources (device remains open).
    fn stop(&mut self) -> CoreResult<()>;

    /// Probe and return controls available on this device (hardware controls; software
    /// controls are merged by a higher layer).
    fn controls(&mut self) -> CoreResult<Vec<Control>> {
        Ok(Vec::new())
    }

    /// Read the current value of a control reported by [`Self::controls`].
    fn get_control(&mut self, id: &str) -> CoreResult<ControlValue> {
        Err(CoreError::NotSupported(format!("control '{id}'")))
    }

    /// Write a new value for a control reported by [`Self::controls`].
    fn set_control(&mut self, _id: &str, _value: &ControlValue) -> CoreResult<()> {
        Err(CoreError::NotSupported("controls".into()))
    }
}
