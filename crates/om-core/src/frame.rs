//! Raw frame representation passed from camera backends to the pipeline.

use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// Pixel / compression format of the bytes in a [`Frame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelFormat {
    /// Compressed JPEG frame (UVC MJPEG stream).
    Mjpeg,
    /// YUV 4:2:0 semi-planar (Y plane then interleaved UV plane).
    Nv12,
    /// 8-bit RGBA, tightly packed.
    Rgba8,
    /// 8-bit BGR, tightly packed.
    Bgr24,
    /// Packed YUY2 / YUYV.
    Yuy2,
}

impl PixelFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            PixelFormat::Mjpeg => "mjpeg",
            PixelFormat::Nv12 => "nv12",
            PixelFormat::Rgba8 => "rgba8",
            PixelFormat::Bgr24 => "bgr24",
            PixelFormat::Yuy2 => "yuy2",
        }
    }

    /// True if the frame bytes are a compressed JPEG stream.
    pub fn is_compressed(self) -> bool {
        matches!(self, PixelFormat::Mjpeg)
    }
}

impl std::fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A single frame produced by a camera backend.
///
/// `data` layout depends on `format` and `width`/`height`; for MJPEG it is the
/// raw JPEG bitstream, for NV12 it is `width*height + width*height/2` bytes, etc.
#[derive(Clone, Debug)]
pub struct Frame {
    /// Backend-specific camera identifier (see [`crate::CameraInfo::id`]).
    pub camera_id: String,
    /// Monotonic frame counter from the backend.
    pub seq: u64,
    /// Capture timestamp in nanoseconds (monotonic clock where available).
    pub timestamp_ns: u64,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub data: Bytes,
}

impl Frame {
    pub fn new(
        camera_id: impl Into<String>,
        seq: u64,
        timestamp_ns: u64,
        width: u32,
        height: u32,
        format: PixelFormat,
        data: impl Into<Bytes>,
    ) -> Self {
        Self {
            camera_id: camera_id.into(),
            seq,
            timestamp_ns,
            width,
            height,
            format,
            data: data.into(),
        }
    }

    /// Approximate size of the frame payload in bytes.
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }
}
