//! Linux V4L2 capture backend.
//!
//! - Enumeration scans `/dev/videoN`, opens each node non-blocking and checks
//!   `VIDIOC_QUERYCAP` for `V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING`. Metadata
//!   and output nodes are ignored, and a single failing node never aborts the scan.
//! - Formats are discovered with `VIDIOC_ENUM_FMT` / `VIDIOC_ENUM_FRAMESIZES` /
//!   `VIDIOC_ENUM_FRAMEINTERVALS`; MJPEG is preferred, YUYV is reported (and used)
//!   when a device has no MJPEG format.
//! - Capture uses mmap streaming (`VIDIOC_REQBUFS` / `VIDIOC_QUERYBUF` / `mmap` /
//!   `VIDIOC_QBUF`) and a dedicated worker thread that polls the device fd, dequeues
//!   buffers, copies the payload into a [`Bytes`] buffer and sends [`Frame`]s
//!   non-blocking into the sink.
//!
//! The V4L2 ABI is declared directly in this module (the ioctl numbers are derived
//! with the generic `_IOC` encoding) so the Linux build only needs `libc` and no
//! bindgen/libclang step when cross-compiling. The struct layouts and request
//! numbers are pinned by unit tests at the bottom of this file.

#![allow(non_camel_case_types)]
#![allow(dead_code)]

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use bytes::Bytes;
use om_core::camera::{
    CameraBackend, CameraDevice, CameraInfo, FrameSink, StreamFormat, VideoFormat,
};
use om_core::controls::{groups, ids, Control, ControlSource, ControlValue, MenuOption};
use om_core::error::{CoreError, CoreResult};
use om_core::frame::{Frame, PixelFormat};

const BACKEND: &str = "v4l2";

/// Number of mmap buffers requested in [`LinuxDevice::configure`].
const BUFFER_COUNT: u32 = 4;
/// Upper bound accepted from `VIDIOC_REQBUFS` (the kernel caps at 32).
const MAX_BUFFER_COUNT: u32 = 64;
/// `poll()` timeout in the capture worker; bounds how long `stop()` waits for the
/// worker to observe the stop flag.
const POLL_TIMEOUT_MS: libc::c_int = 200;
/// Defensive bound for the `index`-driven enumeration ioctls.
const MAX_ENUM_ENTRIES: u32 = 4096;
/// Defensive bound for menu entries queried with `VIDIOC_QUERYMENU`.
const MAX_CONTROL_MENU_ITEMS: u32 = 64;

// ---------------------------------------------------------------------------
// V4L2 ABI (uapi/linux/videodev2.h, linux/v4l2-controls.h)
// ---------------------------------------------------------------------------

// Buffer types (`enum v4l2_buf_type`).
const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;

// Memory types (`enum v4l2_memory`).
const V4L2_MEMORY_MMAP: u32 = 1;

// Field orders (`enum v4l2_field`).
const V4L2_FIELD_NONE: u32 = 1;

// Capabilities (`capabilities` / `device_caps`).
const V4L2_CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
const V4L2_CAP_STREAMING: u32 = 0x0400_0000;
const V4L2_CAP_DEVICE_CAPS: u32 = 0x8000_0000;

// Frame size / interval types.
const V4L2_FRMSIZE_TYPE_DISCRETE: u32 = 1;
const V4L2_FRMSIZE_TYPE_CONTINUOUS: u32 = 2;
const V4L2_FRMSIZE_TYPE_STEPWISE: u32 = 3;
const V4L2_FRMIVAL_TYPE_DISCRETE: u32 = 1;
const V4L2_FRMIVAL_TYPE_CONTINUOUS: u32 = 2;
const V4L2_FRMIVAL_TYPE_STEPWISE: u32 = 3;

// Buffer flags (`struct v4l2_buffer::flags`).
const V4L2_BUF_FLAG_TIMESTAMP_MASK: u32 = 0x0000_e000;
const V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC: u32 = 0x0000_2000;

// Control flags / types.
const V4L2_CTRL_FLAG_DISABLED: u32 = 0x0001;
const V4L2_CTRL_FLAG_READ_ONLY: u32 = 0x0004;
const V4L2_CTRL_FLAG_WRITE_ONLY: u32 = 0x0040;
const V4L2_CTRL_TYPE_INTEGER: u32 = 1;
const V4L2_CTRL_TYPE_BOOLEAN: u32 = 2;
const V4L2_CTRL_TYPE_MENU: u32 = 3;

// Control IDs (user class base 0x0098_0900, camera class base 0x009a_0900).
const V4L2_CID_BRIGHTNESS: u32 = 0x0098_0900;
const V4L2_CID_CONTRAST: u32 = 0x0098_0901;
const V4L2_CID_SATURATION: u32 = 0x0098_0902;
const V4L2_CID_HUE: u32 = 0x0098_0903;
const V4L2_CID_AUTO_WHITE_BALANCE: u32 = 0x0098_090c;
const V4L2_CID_GAMMA: u32 = 0x0098_0910;
const V4L2_CID_GAIN: u32 = 0x0098_0913;
const V4L2_CID_POWER_LINE_FREQUENCY: u32 = 0x0098_0918;
const V4L2_CID_WHITE_BALANCE_TEMPERATURE: u32 = 0x0098_091a;
const V4L2_CID_SHARPNESS: u32 = 0x0098_091b;
const V4L2_CID_BACKLIGHT_COMPENSATION: u32 = 0x0098_091c;
const V4L2_CID_EXPOSURE_AUTO: u32 = 0x009a_0901;
const V4L2_CID_EXPOSURE_ABSOLUTE: u32 = 0x009a_0902;
const V4L2_CID_FOCUS_ABSOLUTE: u32 = 0x009a_090a;
const V4L2_CID_FOCUS_AUTO: u32 = 0x009a_090c;

/// V4L2 four-character pixel format code.
const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

const V4L2_PIX_FMT_MJPEG: u32 = fourcc(b'M', b'J', b'P', b'G');
const V4L2_PIX_FMT_YUYV: u32 = fourcc(b'Y', b'U', b'Y', b'V');

// `_IOC` request encoding (asm-generic/ioctl.h as used by x86/x86_64/arm/arm64/riscv).
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;
const IOC_DIRSHIFT: u32 = 30;
const IOC_SIZESHIFT: u32 = IOC_DIRSHIFT - IOC_SIZEBITS;
const IOC_TYPESHIFT: u32 = IOC_SIZESHIFT - IOC_TYPEBITS;
const IOC_NRSHIFT: u32 = 0;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> u32 {
    ((dir & 0x3) << IOC_DIRSHIFT)
        | (((size as u32) & ((1 << IOC_SIZEBITS) - 1)) << IOC_SIZESHIFT)
        | ((ty as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
}

/// `_IOR(ty, nr, T)`: kernel writes to the user-supplied struct.
const fn ior<T>(ty: u8, nr: u8) -> u32 {
    ioc(IOC_READ, ty, nr, std::mem::size_of::<T>())
}

/// `_IOW(ty, nr, T)`: user writes to the kernel.
const fn iow<T>(ty: u8, nr: u8) -> u32 {
    ioc(IOC_WRITE, ty, nr, std::mem::size_of::<T>())
}

/// `_IOWR(ty, nr, T)`: bidirectional.
const fn iowr<T>(ty: u8, nr: u8) -> u32 {
    ioc(IOC_READ | IOC_WRITE, ty, nr, std::mem::size_of::<T>())
}

const VIDIOC_QUERYCAP: u32 = ior::<v4l2_capability>(b'V', 0);
const VIDIOC_ENUM_FMT: u32 = iowr::<v4l2_fmtdesc>(b'V', 2);
const VIDIOC_G_FMT: u32 = iowr::<v4l2_format>(b'V', 4);
const VIDIOC_S_FMT: u32 = iowr::<v4l2_format>(b'V', 5);
const VIDIOC_REQBUFS: u32 = iowr::<v4l2_requestbuffers>(b'V', 8);
const VIDIOC_QUERYBUF: u32 = iowr::<v4l2_buffer>(b'V', 9);
const VIDIOC_QBUF: u32 = iowr::<v4l2_buffer>(b'V', 15);
const VIDIOC_DQBUF: u32 = iowr::<v4l2_buffer>(b'V', 17);
const VIDIOC_STREAMON: u32 = iow::<libc::c_int>(b'V', 18);
const VIDIOC_STREAMOFF: u32 = iow::<libc::c_int>(b'V', 19);
const VIDIOC_G_PARM: u32 = iowr::<v4l2_streamparm>(b'V', 21);
const VIDIOC_S_PARM: u32 = iowr::<v4l2_streamparm>(b'V', 22);
const VIDIOC_G_CTRL: u32 = iowr::<v4l2_control>(b'V', 27);
const VIDIOC_S_CTRL: u32 = iowr::<v4l2_control>(b'V', 28);
const VIDIOC_QUERYCTRL: u32 = iowr::<v4l2_queryctrl>(b'V', 36);
const VIDIOC_QUERYMENU: u32 = iowr::<v4l2_querymenu>(b'V', 37);
const VIDIOC_ENUM_FRAMESIZES: u32 = iowr::<v4l2_frmsizeenum>(b'V', 74);
const VIDIOC_ENUM_FRAMEINTERVALS: u32 = iowr::<v4l2_frmivalenum>(b'V', 75);

#[repr(C)]
struct v4l2_capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
struct v4l2_fmtdesc {
    index: u32,
    type_: u32,
    flags: u32,
    description: [u8; 32],
    pixelformat: u32,
    mbus_code: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct v4l2_frmsize_discrete {
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct v4l2_frmsize_stepwise {
    min_width: u32,
    max_width: u32,
    step_width: u32,
    min_height: u32,
    max_height: u32,
    step_height: u32,
}

#[repr(C)]
union V4l2FrmSize {
    discrete: v4l2_frmsize_discrete,
    stepwise: v4l2_frmsize_stepwise,
    raw: [u32; 6],
}

#[repr(C)]
struct v4l2_frmsizeenum {
    index: u32,
    pixel_format: u32,
    type_: u32,
    size: V4l2FrmSize,
    reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct v4l2_fract {
    numerator: u32,
    denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct v4l2_frmival_stepwise {
    min: v4l2_fract,
    max: v4l2_fract,
    step: v4l2_fract,
}

#[repr(C)]
union V4l2FrmIval {
    discrete: v4l2_fract,
    stepwise: v4l2_frmival_stepwise,
    raw: [u32; 6],
}

#[repr(C)]
struct v4l2_frmivalenum {
    index: u32,
    pixel_format: u32,
    width: u32,
    height: u32,
    type_: u32,
    interval: V4l2FrmIval,
    reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct v4l2_pix_format {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

/// Matches the in-kernel union of `struct v4l2_format`: the real union is 8-byte
/// aligned because of pointer members (e.g. `v4l2_window`), which is why the
/// struct is 208 bytes on 64-bit Linux (`_IOC_SIZE(VIDIOC_S_FMT) == 0xd0`).
#[repr(C)]
union V4l2FormatUnion {
    pix: v4l2_pix_format,
    raw: [u8; 200],
    _align: [u64; 25],
}

#[repr(C)]
struct v4l2_format {
    type_: u32,
    fmt: V4l2FormatUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct v4l2_captureparm {
    capability: u32,
    capturemode: u32,
    timeperframe: v4l2_fract,
    extendedmode: u32,
    readbuffers: u32,
    reserved: [u32; 4],
}

#[repr(C)]
union V4l2StreamparmUnion {
    capture: v4l2_captureparm,
    raw: [u8; 200],
}

#[repr(C)]
struct v4l2_streamparm {
    type_: u32,
    parm: V4l2StreamparmUnion,
}

#[repr(C)]
struct v4l2_requestbuffers {
    count: u32,
    type_: u32,
    memory: u32,
    capabilities: u32,
    flags: u8,
    reserved: [u8; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct v4l2_timeval {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct v4l2_timecode {
    type_: u32,
    flags: u32,
    frames: u8,
    seconds: u8,
    minutes: u8,
    hours: u8,
    userbits: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
union V4l2BufferM {
    offset: u32,
    userptr: usize,
    fd: i32,
}

#[repr(C)]
struct v4l2_buffer {
    index: u32,
    type_: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    timestamp: v4l2_timeval,
    timecode: v4l2_timecode,
    sequence: u32,
    memory: u32,
    m: V4l2BufferM,
    length: u32,
    reserved2: u32,
    /// Union `{ __s32 request_fd; __u32 reserved; }` in the kernel header.
    request_fd: i32,
}

#[repr(C)]
struct v4l2_control {
    id: u32,
    value: i32,
}

#[repr(C)]
struct v4l2_queryctrl {
    id: u32,
    type_: u32,
    name: [u8; 32],
    minimum: i32,
    maximum: i32,
    step: i32,
    default_value: i32,
    flags: u32,
    reserved: [u32; 2],
}

/// The kernel header declares this struct `__attribute__((packed))`; on 64-bit
/// its size is 44 bytes (`_IOC_SIZE(VIDIOC_QUERYMENU) == 0x2c`).
#[repr(C, packed)]
struct v4l2_querymenu {
    id: u32,
    index: u32,
    name: [u8; 32],
    reserved: u32,
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// All-zero value for a plain-old-data V4L2 ABI struct.
fn zeroed<T>() -> T {
    // SAFETY: only called for `#[repr(C)]` structs made of integers/arrays whose
    // all-zero bit pattern is a valid value.
    unsafe { std::mem::zeroed() }
}

/// Run a V4L2 ioctl, retrying on `EINTR`.
fn ioctl<T>(fd: RawFd, request: u32, arg: &mut T) -> io::Result<()> {
    loop {
        // SAFETY: `arg` points to a live, properly aligned V4L2 ABI struct for the
        // duration of the call; the request number encodes the matching size.
        let rc = unsafe { libc::ioctl(fd, request as _, arg as *mut T) };
        if rc == -1 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        return Ok(());
    }
}

/// Convert a fixed-size C byte array (NUL-terminated) to a trimmed `String`.
fn c_array_to_string(bytes: &[u8]) -> String {
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..len]).trim().to_string()
}

/// Parse a sysfs hex attribute (e.g. `"0ac8\n"` or `"0x0ac8"`).
fn parse_hex_u16(raw: &str) -> Option<u16> {
    let s = raw.trim();
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if s.is_empty() {
        return None;
    }
    u32::from_str_radix(s, 16)
        .ok()
        .and_then(|v| u16::try_from(v).ok())
}

/// Convert a V4L2 frame interval (`numerator / denominator` seconds) to fps.
fn interval_to_fps(interval: v4l2_fract) -> Option<f32> {
    if interval.numerator == 0 || interval.denominator == 0 {
        return None;
    }
    let fps = f64::from(interval.denominator) / f64::from(interval.numerator);
    if fps.is_finite() && fps > 0.0 && fps <= f64::from(f32::MAX) {
        Some(fps as f32)
    } else {
        None
    }
}

/// Convert a requested fps to a `timeperframe` fraction (`1 / round(fps)`).
/// Returns `None` for non-finite or non-positive rates.
fn fps_to_fract(fps: f32) -> Option<v4l2_fract> {
    if !fps.is_finite() || fps <= 0.0 {
        return None;
    }
    // 1_000_000 fps is far beyond any V4L2 device; clamping keeps `denominator`
    // comfortably inside `u32` after rounding.
    let denominator = fps.round().clamp(1.0, 1_000_000.0) as u32;
    Some(v4l2_fract {
        numerator: 1,
        denominator,
    })
}

/// Map a V4L2 fourcc to the pixel formats this backend supports.
fn pixel_format_from_fourcc(fourcc: u32) -> Option<PixelFormat> {
    match fourcc {
        V4L2_PIX_FMT_MJPEG => Some(PixelFormat::Mjpeg),
        V4L2_PIX_FMT_YUYV => Some(PixelFormat::Yuy2),
        _ => None,
    }
}

/// Capability bits for this particular device node. Drivers that support
/// `V4L2_CAP_DEVICE_CAPS` report node-specific caps in `device_caps`; older
/// drivers only fill `capabilities`.
fn effective_caps(capabilities: u32, device_caps: u32) -> u32 {
    if capabilities & V4L2_CAP_DEVICE_CAPS != 0 {
        device_caps
    } else {
        capabilities
    }
}

/// True if the node is a mmap-streamable video capture node. Metadata, output and
/// read()-only nodes are rejected.
fn is_capture_device(capabilities: u32, device_caps: u32) -> bool {
    let caps = effective_caps(capabilities, device_caps);
    caps & V4L2_CAP_VIDEO_CAPTURE != 0 && caps & V4L2_CAP_STREAMING != 0
}

/// Choose the fourcc to request in `VIDIOC_S_FMT`: MJPEG when the device offers it
/// for the requested size, otherwise YUYV when that is the only option.
fn choose_fourcc(formats: &[VideoFormat], width: u32, height: u32) -> u32 {
    let has_exact = |pf: PixelFormat| {
        formats
            .iter()
            .any(|f| f.pixel_format == pf && f.width == width && f.height == height)
    };
    if has_exact(PixelFormat::Mjpeg) {
        return V4L2_PIX_FMT_MJPEG;
    }
    if has_exact(PixelFormat::Yuy2) {
        return V4L2_PIX_FMT_YUYV;
    }
    let has_any_mjpeg = formats.iter().any(|f| f.pixel_format == PixelFormat::Mjpeg);
    let has_any_yuy2 = formats.iter().any(|f| f.pixel_format == PixelFormat::Yuy2);
    if has_any_mjpeg || formats.is_empty() {
        V4L2_PIX_FMT_MJPEG
    } else if has_any_yuy2 {
        V4L2_PIX_FMT_YUYV
    } else {
        V4L2_PIX_FMT_MJPEG
    }
}

/// `(width, height, fourcc) -> (pixel_format, min_fps, max_fps)` accumulator used
/// while enumerating formats; entries with the same key are merged.
type FormatMap = BTreeMap<(u32, u32, u32), (PixelFormat, f32, f32)>;

fn merge_format(
    map: &mut FormatMap,
    width: u32,
    height: u32,
    fourcc: u32,
    pixel_format: PixelFormat,
    min_fps: f32,
    max_fps: f32,
) {
    match map.entry((width, height, fourcc)) {
        Entry::Vacant(slot) => {
            slot.insert((pixel_format, min_fps, max_fps));
        }
        Entry::Occupied(mut slot) => {
            let current = slot.get_mut();
            current.1 = current.1.min(min_fps);
            current.2 = current.2.max(max_fps);
        }
    }
}

/// Flatten the accumulator into `VideoFormat`s sorted by pixel count.
fn formats_from_map(map: FormatMap) -> Vec<VideoFormat> {
    let mut formats: Vec<VideoFormat> = map
        .into_iter()
        .map(
            |((width, height, _fourcc), (pixel_format, min_fps, max_fps))| VideoFormat {
                width,
                height,
                pixel_format,
                min_fps,
                max_fps,
            },
        )
        .collect();
    formats.sort_by_key(|f| {
        (
            f.width.saturating_mul(f.height),
            f.width,
            f.height,
            f.pixel_format.as_str(),
        )
    });
    formats
}

fn map_open_error(path: &str, err: io::Error) -> CoreError {
    match err.raw_os_error() {
        Some(libc::ENOENT) | Some(libc::ENODEV) | Some(libc::ENXIO) => {
            CoreError::DeviceNotFound(format!("V4L2 device '{path}'"))
        }
        Some(libc::EACCES) | Some(libc::EPERM) => CoreError::PermissionDenied(format!(
            "cannot open V4L2 device '{path}' (check 'video' group / udev permissions): {err}"
        )),
        Some(libc::EBUSY) => CoreError::Busy(format!("V4L2 device '{path}' is busy: {err}")),
        _ => CoreError::Io(format!("failed to open V4L2 device '{path}': {err}")),
    }
}

// ---------------------------------------------------------------------------
// Backend / device
// ---------------------------------------------------------------------------

/// V4L2 camera backend (`"v4l2"`).
#[derive(Clone, Copy, Debug, Default)]
pub struct LinuxBackend;

impl LinuxBackend {
    pub fn new() -> Self {
        Self
    }

    /// List capture formats of a device by opening it. Convenience wrapper around
    /// [`CameraBackend::open`] + [`CameraDevice::formats`].
    pub fn formats_for(&self, id: &str) -> CoreResult<Vec<VideoFormat>> {
        let mut device = LinuxDevice::open_path(id)?;
        device.formats()
    }
}

impl CameraBackend for LinuxBackend {
    fn name(&self) -> &'static str {
        BACKEND
    }

    fn enumerate(&self) -> CoreResult<Vec<CameraInfo>> {
        Ok(enumerate_devices())
    }

    fn open(&self, id: &str) -> CoreResult<Box<dyn CameraDevice>> {
        Ok(Box::new(LinuxDevice::open_path(id)?))
    }
}

/// An open V4L2 camera device.
pub struct LinuxDevice {
    info: CameraInfo,
    /// Kept open for the lifetime of the device; the capture worker holds a clone
    /// so the fd cannot be closed while the worker is using it.
    fd: Arc<OwnedFd>,
    current: Option<StreamFormat>,
    /// mmap'd buffers allocated by [`CameraDevice::configure`]. The worker holds a
    /// clone while streaming; the mappings are only unmapped after it is joined.
    buffers: Option<Arc<MappedBuffers>>,
    streaming: Option<Streaming>,
}

struct Streaming {
    handle: JoinHandle<()>,
    stop: Arc<AtomicBool>,
}

impl LinuxDevice {
    fn open_path(id: &str) -> CoreResult<Self> {
        let fd = open_device(id).map_err(|e| map_open_error(id, e))?;
        let raw_fd = fd.as_raw_fd();
        let cap = query_capability(raw_fd).map_err(|e| {
            if e.raw_os_error() == Some(libc::ENOTTY) {
                CoreError::NotSupported(format!("'{id}' is not a V4L2 device: {e}"))
            } else {
                CoreError::Io(format!("VIDIOC_QUERYCAP failed on '{id}': {e}"))
            }
        })?;
        if !is_capture_device(cap.capabilities, cap.device_caps) {
            return Err(CoreError::NotSupported(format!(
                "V4L2 device '{id}' is not a streaming video capture node"
            )));
        }
        let info = info_from_caps(id, &cap);
        Ok(Self {
            info,
            fd: Arc::new(fd),
            current: None,
            buffers: None,
            streaming: None,
        })
    }

    /// Release mmap'd buffers and free the driver's buffer queue. Must only be
    /// called when no capture worker is running (or after it has been joined).
    fn release_buffers(&mut self) {
        // Dropping our `Arc` unmaps the buffers; any remaining worker clone (there
        // should be none here) would keep them mapped until the worker exits.
        self.buffers = None;
        let _ = request_buffers(self.fd.as_raw_fd(), 0);
    }
}

impl Drop for LinuxDevice {
    fn drop(&mut self) {
        let _ = self.stop();
        // Ensure buffers/mappings are released before the fd is closed.
        self.release_buffers();
    }
}

impl CameraDevice for LinuxDevice {
    fn info(&self) -> &CameraInfo {
        &self.info
    }

    fn formats(&mut self) -> CoreResult<Vec<VideoFormat>> {
        Ok(enumerate_formats(self.fd.as_raw_fd()))
    }

    fn configure(&mut self, width: u32, height: u32, fps: f32) -> CoreResult<StreamFormat> {
        if self.streaming.is_some() {
            let finished = self
                .streaming
                .as_ref()
                .is_some_and(|s| s.handle.is_finished());
            if !finished {
                return Err(CoreError::Busy(
                    "cannot reconfigure while streaming; call stop() first".into(),
                ));
            }
            self.stop()?;
        }
        if width == 0 || height == 0 {
            return Err(CoreError::InvalidArgument(format!(
                "invalid V4L2 frame size {width}x{height}"
            )));
        }
        let fd = self.fd.as_raw_fd();
        let id = self.info.id.clone();

        // Reconfiguration: tear down buffers from a previous configure()/session.
        self.release_buffers();
        self.current = None;

        // 1. Pick a pixel format the device actually offers, then set the format.
        let supported = enumerate_formats(fd);
        let fourcc = choose_fourcc(&supported, width, height);
        let mut fmt: v4l2_format = zeroed();
        fmt.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        fmt.fmt.pix = v4l2_pix_format {
            width,
            height,
            pixelformat: fourcc,
            field: V4L2_FIELD_NONE,
            bytesperline: 0,
            sizeimage: 0,
            colorspace: 0,
            priv_: 0,
            flags: 0,
            ycbcr_enc: 0,
            quantization: 0,
            xfer_func: 0,
        };
        ioctl(fd, VIDIOC_S_FMT, &mut fmt).map_err(|e| match e.raw_os_error() {
            Some(libc::EINVAL) => CoreError::InvalidArgument(format!(
                "V4L2 device '{id}' rejected {width}x{height}: {e}"
            )),
            Some(libc::EBUSY) => CoreError::Busy(format!("V4L2 device '{id}' is busy: {e}")),
            Some(libc::EACCES) | Some(libc::EPERM) => {
                CoreError::PermissionDenied(format!("cannot configure V4L2 device '{id}': {e}"))
            }
            _ => CoreError::Io(format!("VIDIOC_S_FMT failed on '{id}': {e}")),
        })?;
        // SAFETY: `VIDIOC_S_FMT` just wrote the active `pix` union member.
        let pix = unsafe { fmt.fmt.pix };
        if pix.width == 0 || pix.height == 0 {
            return Err(CoreError::Io(format!(
                "V4L2 device '{id}' returned an empty frame size after VIDIOC_S_FMT"
            )));
        }
        let pixel_format = pixel_format_from_fourcc(pix.pixelformat).ok_or_else(|| {
            CoreError::NotSupported(format!(
                "V4L2 device '{id}' selected unsupported pixel format 0x{:08x}",
                pix.pixelformat
            ))
        })?;

        // 2. Frame interval. UVC (and most drivers) implement S_PARM with
        //    V4L2_CAP_TIMEPERFRAME; if it is unsupported we keep the requested
        //    rate unless G_PARM reports the driver's current interval.
        let requested_fps = if fps.is_finite() && fps > 0.0 {
            fps
        } else {
            30.0
        };
        let mut actual_fps = requested_fps;
        if let Some(timeperframe) = fps_to_fract(requested_fps) {
            let mut parm: v4l2_streamparm = zeroed();
            parm.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            parm.parm.capture = v4l2_captureparm {
                capability: 0,
                capturemode: 0,
                timeperframe,
                extendedmode: 0,
                readbuffers: 0,
                reserved: [0; 4],
            };
            match ioctl(fd, VIDIOC_S_PARM, &mut parm) {
                Ok(()) => {
                    // SAFETY: `VIDIOC_S_PARM` just filled the active `capture` member.
                    let timeperframe = unsafe { parm.parm.capture.timeperframe };
                    if let Some(actual) = interval_to_fps(timeperframe) {
                        actual_fps = actual;
                    }
                }
                Err(err) => {
                    tracing::debug!(
                        camera_id = %id,
                        error = %err,
                        "VIDIOC_S_PARM not supported; keeping requested frame rate"
                    );
                    let mut current: v4l2_streamparm = zeroed();
                    current.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
                    if ioctl(fd, VIDIOC_G_PARM, &mut current).is_ok() {
                        // SAFETY: `VIDIOC_G_PARM` just filled the active `capture` member.
                        let timeperframe = unsafe { current.parm.capture.timeperframe };
                        if let Some(actual) = interval_to_fps(timeperframe) {
                            actual_fps = actual;
                        }
                    }
                }
            }
        }

        // 3. Request mmap buffers, map them and queue them all.
        let count = request_buffers(fd, BUFFER_COUNT)
            .map_err(|e| CoreError::Io(format!("VIDIOC_REQBUFS failed on '{id}': {e}")))?;
        if count == 0 || count > MAX_BUFFER_COUNT {
            self.release_buffers();
            return Err(CoreError::Io(format!(
                "V4L2 device '{id}' returned an unusable buffer count ({count})"
            )));
        }
        let mappings = (|| -> io::Result<Vec<Mapping>> {
            let mut mappings = Vec::with_capacity(count as usize);
            for index in 0..count {
                let mut buf: v4l2_buffer = zeroed();
                buf.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
                buf.memory = V4L2_MEMORY_MMAP;
                buf.index = index;
                ioctl(fd, VIDIOC_QUERYBUF, &mut buf)?;
                let length = buf.length as usize;
                // SAFETY: for `V4L2_MEMORY_MMAP` the driver fills the `offset` member.
                let offset = unsafe { buf.m.offset };
                if length == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "zero-length V4L2 buffer",
                    ));
                }
                // SAFETY: the driver returned a valid length/offset for this mmap
                // buffer on an fd we own; the mapping is unmapped in `Mapping::drop`.
                let ptr = unsafe {
                    libc::mmap(
                        ptr::null_mut(),
                        length,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        fd,
                        offset as libc::off_t,
                    )
                };
                if ptr == libc::MAP_FAILED {
                    return Err(io::Error::last_os_error());
                }
                mappings.push(Mapping { ptr, len: length });
            }
            for index in 0..count {
                let mut buf: v4l2_buffer = zeroed();
                buf.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
                buf.memory = V4L2_MEMORY_MMAP;
                buf.index = index;
                ioctl(fd, VIDIOC_QBUF, &mut buf)?;
            }
            Ok(mappings)
        })();
        let mappings = match mappings {
            Ok(mappings) => mappings,
            Err(err) => {
                // The partial `mappings` vector has already been dropped (munmap);
                // now free the driver-side queue.
                self.release_buffers();
                return Err(CoreError::Io(format!(
                    "failed to map V4L2 buffers on '{id}': {err}"
                )));
            }
        };
        self.buffers = Some(Arc::new(MappedBuffers { mappings }));

        let stream = StreamFormat {
            width: pix.width,
            height: pix.height,
            pixel_format,
            fps: actual_fps,
        };
        self.current = Some(stream.clone());
        tracing::debug!(
            camera_id = %id,
            width = stream.width,
            height = stream.height,
            pixel_format = %stream.pixel_format,
            fps = stream.fps,
            buffers = count,
            "V4L2 capture configured"
        );
        Ok(stream)
    }

    fn current_format(&self) -> Option<StreamFormat> {
        self.current.clone()
    }

    fn start(&mut self, sink: FrameSink) -> CoreResult<()> {
        if self.streaming.is_some() {
            let finished = self
                .streaming
                .as_ref()
                .is_some_and(|s| s.handle.is_finished());
            if finished {
                self.stop()?;
            } else {
                return Err(CoreError::Busy("camera is already streaming".into()));
            }
        }
        let fmt = if self.buffers.is_none() {
            // `stop()` releases the buffers; transparently re-apply the last format.
            let last = self.current.clone().ok_or_else(|| {
                CoreError::InvalidArgument("no format configured; call configure() first".into())
            })?;
            self.configure(last.width, last.height, last.fps)?
        } else {
            self.current.clone().ok_or_else(|| {
                CoreError::InvalidArgument("no format configured; call configure() first".into())
            })?
        };
        let buffers = self.buffers.clone().ok_or_else(|| {
            CoreError::InvalidArgument("no buffers configured; call configure() first".into())
        })?;
        let fd = self.fd.as_raw_fd();
        let id = self.info.id.clone();

        // Start streaming before spawning the worker so failures are reported to
        // the caller instead of disappearing into the thread.
        streamon(fd).map_err(|e| match e.raw_os_error() {
            Some(libc::EBUSY) => CoreError::Busy(format!("cannot start streaming on '{id}': {e}")),
            _ => CoreError::Io(format!("VIDIOC_STREAMON failed on '{id}': {e}")),
        })?;

        let stop = Arc::new(AtomicBool::new(false));
        let worker_fd = Arc::clone(&self.fd);
        let worker_stop = Arc::clone(&stop);
        let camera_id = id.clone();
        let handle = match thread::Builder::new()
            .name("om-v4l2-capture".into())
            .spawn(move || capture_loop(camera_id, worker_fd, buffers, sink, worker_stop, fmt))
        {
            Ok(handle) => handle,
            Err(err) => {
                let _ = streamoff(fd);
                self.release_buffers();
                return Err(CoreError::Other(format!(
                    "failed to spawn V4L2 capture thread: {err}"
                )));
            }
        };
        self.streaming = Some(Streaming { handle, stop });
        tracing::debug!(camera_id = %id, "V4L2 capture started");
        Ok(())
    }

    fn stop(&mut self) -> CoreResult<()> {
        let Some(streaming) = self.streaming.take() else {
            return Ok(());
        };
        streaming.stop.store(true, Ordering::SeqCst);
        let result = streamoff(self.fd.as_raw_fd()).map_err(|e| {
            CoreError::Io(format!(
                "VIDIOC_STREAMOFF failed on '{}': {e}",
                self.info.id
            ))
        });
        // The worker may be blocked in poll() (bounded by POLL_TIMEOUT_MS) or in
        // DQBUF; join it before unmapping so it never touches freed memory.
        let _ = streaming.handle.join();
        self.release_buffers();
        result
    }

    fn controls(&mut self) -> CoreResult<Vec<Control>> {
        let fd = self.fd.as_raw_fd();
        let mut controls = Vec::new();
        for spec in CONTROL_SPECS {
            let Some(query) = query_ctrl(fd, spec.cid) else {
                continue;
            };
            let current = get_ctrl_raw(fd, spec.cid).unwrap_or(query.default_value);
            let readable = query.flags & V4L2_CTRL_FLAG_WRITE_ONLY == 0;
            let writable = query.flags & V4L2_CTRL_FLAG_READ_ONLY == 0;
            let mut control = match query.type_ {
                V4L2_CTRL_TYPE_INTEGER => {
                    let step = if query.step > 0 {
                        i64::from(query.step)
                    } else {
                        1
                    };
                    Control::integer(
                        spec.id,
                        spec.label,
                        spec.group,
                        ControlSource::Hardware,
                        i64::from(query.minimum),
                        i64::from(query.maximum),
                        step,
                        i64::from(query.default_value),
                        i64::from(current),
                    )
                }
                V4L2_CTRL_TYPE_BOOLEAN => Control::boolean(
                    spec.id,
                    spec.label,
                    spec.group,
                    ControlSource::Hardware,
                    query.default_value != 0,
                    current != 0,
                ),
                V4L2_CTRL_TYPE_MENU => {
                    let options = query_menu(fd, spec.cid, query.maximum);
                    if options.is_empty() {
                        continue;
                    }
                    let default = i64::from(query.default_value);
                    let value = i64::from(current);
                    let current_value = if options.iter().any(|o| o.value == value) {
                        value
                    } else {
                        default
                    };
                    Control::menu(
                        spec.id,
                        spec.label,
                        spec.group,
                        ControlSource::Hardware,
                        options,
                        default,
                        current_value,
                    )
                }
                _ => continue,
            };
            control.readable = readable;
            control.writable = writable;
            controls.push(control);
        }
        Ok(controls)
    }

    fn get_control(&mut self, id: &str) -> CoreResult<ControlValue> {
        let spec =
            find_spec(id).ok_or_else(|| CoreError::NotSupported(format!("V4L2 control '{id}'")))?;
        let fd = self.fd.as_raw_fd();
        let query = query_ctrl(fd, spec.cid)
            .ok_or_else(|| CoreError::NotSupported(format!("V4L2 control '{id}'")))?;
        let raw = get_ctrl_raw(fd, spec.cid)
            .map_err(|e| CoreError::Io(format!("VIDIOC_G_CTRL for '{id}' failed: {e}")))?;
        match query.type_ {
            V4L2_CTRL_TYPE_BOOLEAN => Ok(ControlValue::Bool(raw != 0)),
            V4L2_CTRL_TYPE_INTEGER | V4L2_CTRL_TYPE_MENU => Ok(ControlValue::Int(i64::from(raw))),
            _ => Err(CoreError::NotSupported(format!(
                "V4L2 control '{id}' has an unsupported type"
            ))),
        }
    }

    fn set_control(&mut self, id: &str, value: &ControlValue) -> CoreResult<()> {
        let spec =
            find_spec(id).ok_or_else(|| CoreError::NotSupported(format!("V4L2 control '{id}'")))?;
        let fd = self.fd.as_raw_fd();
        let query = query_ctrl(fd, spec.cid)
            .ok_or_else(|| CoreError::NotSupported(format!("V4L2 control '{id}'")))?;
        let raw = match query.type_ {
            V4L2_CTRL_TYPE_BOOLEAN => match value {
                ControlValue::Bool(b) => i32::from(*b),
                _ => {
                    return Err(CoreError::InvalidArgument(format!(
                        "control '{id}' expects a boolean"
                    )))
                }
            },
            V4L2_CTRL_TYPE_INTEGER | V4L2_CTRL_TYPE_MENU => {
                let v = value.as_i64().ok_or_else(|| {
                    CoreError::InvalidArgument(format!("control '{id}' expects an integer"))
                })?;
                if v < i64::from(query.minimum) || v > i64::from(query.maximum) {
                    return Err(CoreError::InvalidArgument(format!(
                        "control '{id}' value {v} outside {}..={}",
                        query.minimum, query.maximum
                    )));
                }
                v as i32
            }
            _ => {
                return Err(CoreError::NotSupported(format!(
                    "V4L2 control '{id}' has an unsupported type"
                )))
            }
        };
        let mut ctrl = v4l2_control {
            id: spec.cid,
            value: raw,
        };
        ioctl(fd, VIDIOC_S_CTRL, &mut ctrl)
            .map_err(|e| CoreError::Io(format!("VIDIOC_S_CTRL for '{id}' failed: {e}")))
    }
}

// ---------------------------------------------------------------------------
// mmap buffers and capture worker
// ---------------------------------------------------------------------------

/// One `mmap`'d V4L2 buffer. Unmapped in `Drop`.
struct Mapping {
    ptr: *mut c_void,
    len: usize,
}

impl Mapping {
    fn bytes(&self) -> &[u8] {
        // SAFETY: `ptr`/`len` come from a successful `mmap` of `len` bytes that
        // stays mapped until `Drop`; V4L2 writes the payload before DQBUF returns
        // and does not touch the buffer again until it is re-queued with QBUF.
        unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            // SAFETY: `ptr`/`len` are the values returned by the matching `mmap`.
            unsafe {
                libc::munmap(self.ptr, self.len);
            }
        }
    }
}

/// The set of buffers mapped by `configure()`. Shared with the capture worker via
/// `Arc`; `Drop` (last reference) unmaps them.
struct MappedBuffers {
    mappings: Vec<Mapping>,
}

// SAFETY: the mapping pointers are only read by the single capture worker while
// streaming, and the device only drops its `Arc` after the worker has been joined
// (see `LinuxDevice::stop`). `munmap` happens in `Drop` once no reference remains.
unsafe impl Send for MappedBuffers {}
unsafe impl Sync for MappedBuffers {}

fn request_buffers(fd: RawFd, count: u32) -> io::Result<u32> {
    let mut req: v4l2_requestbuffers = zeroed();
    req.count = count;
    req.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    req.memory = V4L2_MEMORY_MMAP;
    ioctl(fd, VIDIOC_REQBUFS, &mut req)?;
    Ok(req.count)
}

fn streamon(fd: RawFd) -> io::Result<()> {
    let mut type_: libc::c_int = V4L2_BUF_TYPE_VIDEO_CAPTURE as libc::c_int;
    ioctl(fd, VIDIOC_STREAMON, &mut type_)
}

fn streamoff(fd: RawFd) -> io::Result<()> {
    let mut type_: libc::c_int = V4L2_BUF_TYPE_VIDEO_CAPTURE as libc::c_int;
    ioctl(fd, VIDIOC_STREAMOFF, &mut type_)
}

fn monotonic_now_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: valid `timespec` out-pointer.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc == 0 && ts.tv_sec >= 0 && ts.tv_nsec >= 0 {
        (ts.tv_sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(ts.tv_nsec as u64)
    } else {
        0
    }
}

/// Timestamp for a dequeued buffer in nanoseconds. UVC timestamps are monotonic;
/// if the driver reports anything else we fall back to `CLOCK_MONOTONIC`.
fn buffer_timestamp_ns(buf: &v4l2_buffer) -> u64 {
    let ts = buf.timestamp;
    let is_monotonic =
        buf.flags & V4L2_BUF_FLAG_TIMESTAMP_MASK == V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC;
    if is_monotonic && ts.tv_sec >= 0 && ts.tv_usec >= 0 && (ts.tv_sec != 0 || ts.tv_usec != 0) {
        (ts.tv_sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add((ts.tv_usec as u64).saturating_mul(1_000))
    } else {
        monotonic_now_ns()
    }
}

/// Capture worker: polls the fd, dequeues buffers, emits [`Frame`]s and re-queues.
/// Exits when `stop` is set, the sink is disconnected, or a fatal fd error occurs.
fn capture_loop(
    camera_id: String,
    fd: Arc<OwnedFd>,
    buffers: Arc<MappedBuffers>,
    sink: FrameSink,
    stop: Arc<AtomicBool>,
    format: StreamFormat,
) {
    let raw_fd = fd.as_raw_fd();
    let mut seq: u64 = 0;
    'outer: while !stop.load(Ordering::Acquire) {
        let mut pfd = libc::pollfd {
            fd: raw_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid `pollfd` for the duration of the call.
        let rc = unsafe { libc::poll(&mut pfd, 1, POLL_TIMEOUT_MS) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            tracing::warn!(camera_id = %camera_id, error = %err, "V4L2 poll failed; stopping capture");
            break;
        }
        if rc == 0 {
            continue;
        }
        if pfd.revents & libc::POLLIN == 0
            && pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
        {
            tracing::warn!(
                camera_id = %camera_id,
                revents = pfd.revents,
                "V4L2 device reported an error; stopping capture"
            );
            break;
        }

        // Drain every buffer that is ready (at most one per queued buffer).
        loop {
            if stop.load(Ordering::Acquire) {
                break 'outer;
            }
            let mut buf: v4l2_buffer = zeroed();
            buf.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            buf.memory = V4L2_MEMORY_MMAP;
            if let Err(err) = ioctl(raw_fd, VIDIOC_DQBUF, &mut buf) {
                match err.raw_os_error() {
                    Some(libc::EAGAIN) => break,
                    Some(libc::EINTR) => continue,
                    _ => {
                        tracing::warn!(
                            camera_id = %camera_id,
                            error = %err,
                            "VIDIOC_DQBUF failed; stopping capture"
                        );
                        break 'outer;
                    }
                }
            }

            let index = buf.index as usize;
            let mut disconnected = false;
            if let Some(mapping) = buffers.mappings.get(index) {
                // MJPEG/YUYV payloads start at byte 0 of the buffer.
                let used = (buf.bytesused as usize).min(mapping.len);
                if used > 0 {
                    let timestamp_ns = buffer_timestamp_ns(&buf);
                    let data = Bytes::copy_from_slice(&mapping.bytes()[..used]);
                    let frame = Frame::new(
                        camera_id.clone(),
                        seq,
                        timestamp_ns,
                        format.width,
                        format.height,
                        format.pixel_format,
                        data,
                    );
                    seq = seq.wrapping_add(1);
                    match sink.try_send(frame) {
                        Ok(()) => {}
                        // Receiver is behind: drop this frame, like AVFoundation.
                        Err(crossbeam_channel::TrySendError::Full(_)) => {}
                        Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                            disconnected = true;
                        }
                    }
                }
            } else {
                tracing::warn!(
                    camera_id = %camera_id,
                    index,
                    "V4L2 returned an out-of-range buffer index"
                );
            }

            // Always hand the buffer back to the driver before leaving.
            let mut requeue: v4l2_buffer = zeroed();
            requeue.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            requeue.memory = V4L2_MEMORY_MMAP;
            requeue.index = buf.index;
            if let Err(err) = ioctl(raw_fd, VIDIOC_QBUF, &mut requeue) {
                tracing::warn!(
                    camera_id = %camera_id,
                    error = %err,
                    "VIDIOC_QBUF failed; stopping capture"
                );
                break 'outer;
            }
            if disconnected {
                stop.store(true, Ordering::SeqCst);
                break 'outer;
            }
        }
    }
    tracing::debug!(camera_id = %camera_id, frames = seq, "V4L2 capture worker stopped");
}

// ---------------------------------------------------------------------------
// Enumeration / metadata
// ---------------------------------------------------------------------------

fn open_device(path: &str) -> io::Result<OwnedFd> {
    // V4L2 capture fds are opened non-blocking so DQBUF returns EAGAIN instead of
    // sleeping; poll() handles waiting in the capture worker.
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    Ok(OwnedFd::from(file))
}

fn query_capability(fd: RawFd) -> io::Result<v4l2_capability> {
    let mut cap: v4l2_capability = zeroed();
    ioctl(fd, VIDIOC_QUERYCAP, &mut cap)?;
    Ok(cap)
}

fn info_from_caps(path: &str, cap: &v4l2_capability) -> CameraInfo {
    let card = c_array_to_string(&cap.card);
    let driver = c_array_to_string(&cap.driver);
    let name = if !card.is_empty() {
        card
    } else if !driver.is_empty() {
        driver
    } else {
        path.to_string()
    };
    let (vendor_id, product_id) = Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .map(sysfs_usb_ids)
        .unwrap_or((None, None));
    let mut info = CameraInfo::new(path, name, BACKEND);
    info.vendor_id = vendor_id;
    info.product_id = product_id;
    info
}

/// Read `idVendor` / `idProduct` from sysfs. `/sys/class/video4linux/videoN/device`
/// links to the USB interface; its parent directory is the USB device.
fn sysfs_usb_ids(video_name: &str) -> (Option<u16>, Option<u16>) {
    let read_attr = |attr: &str| -> Option<u16> {
        let path = format!("/sys/class/video4linux/{video_name}/device/../{attr}");
        let raw = fs::read_to_string(path).ok()?;
        parse_hex_u16(&raw)
    };
    (read_attr("idVendor"), read_attr("idProduct"))
}

/// Enumerate `/dev/videoN` nodes that are streaming capture devices. Errors on
/// individual nodes (permissions, busy, non-V4L2 nodes) only skip that node.
fn enumerate_devices() -> Vec<CameraInfo> {
    let mut nodes: Vec<(u32, String)> = Vec::new();
    match fs::read_dir("/dev") {
        Ok(dir) => {
            for entry in dir.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let Some(number) = name
                    .strip_prefix("video")
                    .and_then(|n| n.parse::<u32>().ok())
                else {
                    continue;
                };
                nodes.push((number, format!("/dev/{name}")));
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "cannot read /dev to enumerate V4L2 devices");
            return Vec::new();
        }
    }
    nodes.sort_by_key(|(number, _)| *number);
    nodes
        .into_iter()
        .filter_map(|(_, path)| probe_device(&path))
        .collect()
}

fn probe_device(path: &str) -> Option<CameraInfo> {
    let fd = match open_device(path) {
        Ok(fd) => fd,
        Err(err) => {
            tracing::debug!(path, error = %err, "skipping V4L2 node that cannot be opened");
            return None;
        }
    };
    let cap = match query_capability(fd.as_raw_fd()) {
        Ok(cap) => cap,
        Err(err) => {
            tracing::debug!(path, error = %err, "skipping node without VIDIOC_QUERYCAP");
            return None;
        }
    };
    if !is_capture_device(cap.capabilities, cap.device_caps) {
        tracing::debug!(
            path,
            capabilities = format_args!("0x{:08x}", cap.capabilities),
            device_caps = format_args!("0x{:08x}", cap.device_caps),
            "skipping non-capture V4L2 node"
        );
        return None;
    }
    Some(info_from_caps(path, &cap))
}

// ---------------------------------------------------------------------------
// Format enumeration
// ---------------------------------------------------------------------------

fn enumerate_formats(fd: RawFd) -> Vec<VideoFormat> {
    let mut merged: FormatMap = BTreeMap::new();
    for index in 0..MAX_ENUM_ENTRIES {
        let mut desc: v4l2_fmtdesc = zeroed();
        desc.index = index;
        desc.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        if ioctl(fd, VIDIOC_ENUM_FMT, &mut desc).is_err() {
            break;
        }
        let Some(pixel_format) = pixel_format_from_fourcc(desc.pixelformat) else {
            continue;
        };
        for (width, height) in enumerate_frame_sizes(fd, desc.pixelformat) {
            let Some((min_fps, max_fps)) = frame_rate_range(fd, desc.pixelformat, width, height)
            else {
                continue;
            };
            merge_format(
                &mut merged,
                width,
                height,
                desc.pixelformat,
                pixel_format,
                min_fps,
                max_fps,
            );
        }
    }
    formats_from_map(merged)
}

fn enumerate_frame_sizes(fd: RawFd, fourcc: u32) -> Vec<(u32, u32)> {
    let mut sizes = Vec::new();
    for index in 0..MAX_ENUM_ENTRIES {
        let mut size: v4l2_frmsizeenum = zeroed();
        size.index = index;
        size.pixel_format = fourcc;
        if ioctl(fd, VIDIOC_ENUM_FRAMESIZES, &mut size).is_err() {
            break;
        }
        match size.type_ {
            V4L2_FRMSIZE_TYPE_DISCRETE => {
                // SAFETY: `type_` selects the active union member.
                let discrete = unsafe { size.size.discrete };
                if discrete.width > 0 && discrete.height > 0 {
                    sizes.push((discrete.width, discrete.height));
                }
            }
            V4L2_FRMSIZE_TYPE_CONTINUOUS | V4L2_FRMSIZE_TYPE_STEPWISE => {
                // SAFETY: `type_` selects the active union member.
                let step = unsafe { size.size.stepwise };
                if step.min_width > 0 && step.min_height > 0 {
                    sizes.push((step.min_width, step.min_height));
                }
                if step.max_width > 0 && step.max_height > 0 {
                    sizes.push((step.max_width, step.max_height));
                }
                // Continuous/stepwise ranges are reported once, at index 0.
                break;
            }
            _ => break,
        }
    }
    sizes
}

/// Enumerate valid frame intervals for one size and return the fps range as
/// `(min_fps, max_fps)`. Returns `None` if the driver reports no usable interval.
fn frame_rate_range(fd: RawFd, fourcc: u32, width: u32, height: u32) -> Option<(f32, f32)> {
    let mut min_fps = f32::INFINITY;
    let mut max_fps = 0.0f32;
    for index in 0..MAX_ENUM_ENTRIES {
        let mut interval: v4l2_frmivalenum = zeroed();
        interval.index = index;
        interval.pixel_format = fourcc;
        interval.width = width;
        interval.height = height;
        if ioctl(fd, VIDIOC_ENUM_FRAMEINTERVALS, &mut interval).is_err() {
            break;
        }
        match interval.type_ {
            V4L2_FRMIVAL_TYPE_DISCRETE => {
                // SAFETY: `type_` selects the active union member.
                let frac = unsafe { interval.interval.discrete };
                if let Some(fps) = interval_to_fps(frac) {
                    min_fps = min_fps.min(fps);
                    max_fps = max_fps.max(fps);
                }
            }
            V4L2_FRMIVAL_TYPE_CONTINUOUS | V4L2_FRMIVAL_TYPE_STEPWISE => {
                // SAFETY: `type_` selects the active union member.
                let step = unsafe { interval.interval.stepwise };
                // `step.min` is the shortest interval (highest fps), `step.max`
                // the longest (lowest fps).
                if let Some(fps) = interval_to_fps(step.min) {
                    max_fps = max_fps.max(fps);
                }
                if let Some(fps) = interval_to_fps(step.max) {
                    min_fps = min_fps.min(fps);
                }
                // Continuous/stepwise ranges are reported once, at index 0.
                break;
            }
            _ => break,
        }
    }
    if max_fps > 0.0 && min_fps.is_finite() && min_fps > 0.0 {
        let (lo, hi) = if min_fps <= max_fps {
            (min_fps, max_fps)
        } else {
            (max_fps, min_fps)
        };
        Some((lo, hi))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Controls
// ---------------------------------------------------------------------------

/// Mapping from V4L2 control IDs to the canonical OpenMicro control IDs.
struct ControlSpec {
    cid: u32,
    id: &'static str,
    label: &'static str,
    group: &'static str,
}

const CONTROL_SPECS: &[ControlSpec] = &[
    ControlSpec {
        cid: V4L2_CID_BRIGHTNESS,
        id: ids::BRIGHTNESS,
        label: "Brightness",
        group: groups::IMAGE,
    },
    ControlSpec {
        cid: V4L2_CID_CONTRAST,
        id: ids::CONTRAST,
        label: "Contrast",
        group: groups::IMAGE,
    },
    ControlSpec {
        cid: V4L2_CID_SATURATION,
        id: ids::SATURATION,
        label: "Saturation",
        group: groups::IMAGE,
    },
    ControlSpec {
        cid: V4L2_CID_HUE,
        id: ids::HUE,
        label: "Hue",
        group: groups::IMAGE,
    },
    ControlSpec {
        cid: V4L2_CID_GAMMA,
        id: ids::GAMMA,
        label: "Gamma",
        group: groups::IMAGE,
    },
    ControlSpec {
        cid: V4L2_CID_SHARPNESS,
        id: ids::SHARPNESS,
        label: "Sharpness",
        group: groups::IMAGE,
    },
    ControlSpec {
        cid: V4L2_CID_WHITE_BALANCE_TEMPERATURE,
        id: ids::WHITE_BALANCE_TEMPERATURE,
        label: "White Balance Temperature",
        group: groups::WHITE_BALANCE,
    },
    ControlSpec {
        cid: V4L2_CID_AUTO_WHITE_BALANCE,
        id: ids::WHITE_BALANCE_AUTO,
        label: "Auto White Balance",
        group: groups::WHITE_BALANCE,
    },
    ControlSpec {
        cid: V4L2_CID_BACKLIGHT_COMPENSATION,
        id: ids::BACKLIGHT_COMPENSATION,
        label: "Backlight Compensation",
        group: groups::IMAGE,
    },
    ControlSpec {
        cid: V4L2_CID_GAIN,
        id: ids::GAIN,
        label: "Gain",
        group: groups::EXPOSURE,
    },
    ControlSpec {
        cid: V4L2_CID_EXPOSURE_ABSOLUTE,
        id: ids::EXPOSURE_TIME,
        label: "Exposure Time",
        group: groups::EXPOSURE,
    },
    ControlSpec {
        cid: V4L2_CID_EXPOSURE_AUTO,
        id: ids::EXPOSURE_AUTO,
        label: "Auto Exposure",
        group: groups::EXPOSURE,
    },
    ControlSpec {
        cid: V4L2_CID_POWER_LINE_FREQUENCY,
        id: ids::POWER_LINE_FREQUENCY,
        label: "Power Line Frequency",
        group: groups::EXPOSURE,
    },
    ControlSpec {
        cid: V4L2_CID_FOCUS_ABSOLUTE,
        id: ids::FOCUS,
        label: "Focus",
        group: groups::FOCUS,
    },
    ControlSpec {
        cid: V4L2_CID_FOCUS_AUTO,
        id: ids::FOCUS_AUTO,
        label: "Auto Focus",
        group: groups::FOCUS,
    },
];

fn find_spec(id: &str) -> Option<&'static ControlSpec> {
    CONTROL_SPECS.iter().find(|spec| spec.id == id)
}

fn query_ctrl(fd: RawFd, cid: u32) -> Option<v4l2_queryctrl> {
    let mut query: v4l2_queryctrl = zeroed();
    query.id = cid;
    if ioctl(fd, VIDIOC_QUERYCTRL, &mut query).is_err() {
        return None;
    }
    if query.flags & V4L2_CTRL_FLAG_DISABLED != 0 {
        return None;
    }
    Some(query)
}

fn get_ctrl_raw(fd: RawFd, cid: u32) -> io::Result<i32> {
    let mut ctrl = v4l2_control { id: cid, value: 0 };
    ioctl(fd, VIDIOC_G_CTRL, &mut ctrl)?;
    Ok(ctrl.value)
}

fn query_menu(fd: RawFd, cid: u32, max_index: i32) -> Vec<MenuOption> {
    if max_index < 0 {
        return Vec::new();
    }
    let end = (max_index as u32)
        .saturating_add(1)
        .min(MAX_CONTROL_MENU_ITEMS);
    let mut options = Vec::new();
    for index in 0..end {
        let mut menu: v4l2_querymenu = zeroed();
        menu.id = cid;
        menu.index = index;
        if ioctl(fd, VIDIOC_QUERYMENU, &mut menu).is_err() {
            continue;
        }
        // Copy the packed array out before taking a reference.
        let name_bytes = menu.name;
        let label = c_array_to_string(&name_bytes);
        if !label.is_empty() {
            options.push(MenuOption::new(i64::from(index), label));
        }
    }
    options
}

// ---------------------------------------------------------------------------
// Tests (Linux target only; the module is cfg(target_os = "linux"))
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_match_x86_64_linux_abi() {
        // Reference values from `linux-raw-sys` (x86_64/ioctl.rs), which mirrors
        // the kernel's asm-generic `_IOC` encoding.
        assert_eq!(VIDIOC_QUERYCAP, 2_154_321_408);
        assert_eq!(VIDIOC_ENUM_FMT, 3_225_441_794);
        assert_eq!(VIDIOC_G_FMT, 3_234_878_980);
        assert_eq!(VIDIOC_S_FMT, 3_234_878_981);
        assert_eq!(VIDIOC_REQBUFS, 3_222_558_216);
        assert_eq!(VIDIOC_QUERYBUF, 3_227_014_665);
        assert_eq!(VIDIOC_QBUF, 3_227_014_671);
        assert_eq!(VIDIOC_DQBUF, 3_227_014_673);
        assert_eq!(VIDIOC_STREAMON, 1_074_026_002);
        assert_eq!(VIDIOC_STREAMOFF, 1_074_026_003);
        assert_eq!(VIDIOC_G_PARM, 3_234_616_853);
        assert_eq!(VIDIOC_S_PARM, 3_234_616_854);
        assert_eq!(VIDIOC_G_CTRL, 3_221_771_803);
        assert_eq!(VIDIOC_S_CTRL, 3_221_771_804);
        assert_eq!(VIDIOC_QUERYCTRL, 3_225_703_972);
        assert_eq!(VIDIOC_QUERYMENU, 3_224_131_109);
        assert_eq!(VIDIOC_ENUM_FRAMESIZES, 3_224_131_146);
        assert_eq!(VIDIOC_ENUM_FRAMEINTERVALS, 3_224_655_435);
    }

    #[test]
    fn ffi_struct_sizes_match_linux_abi() {
        assert_eq!(std::mem::size_of::<v4l2_capability>(), 104);
        assert_eq!(std::mem::size_of::<v4l2_fmtdesc>(), 64);
        assert_eq!(std::mem::size_of::<v4l2_frmsizeenum>(), 44);
        assert_eq!(std::mem::size_of::<v4l2_frmivalenum>(), 52);
        assert_eq!(std::mem::size_of::<v4l2_pix_format>(), 48);
        assert_eq!(std::mem::size_of::<v4l2_format>(), 208);
        assert_eq!(std::mem::size_of::<v4l2_streamparm>(), 204);
        assert_eq!(std::mem::size_of::<v4l2_requestbuffers>(), 20);
        assert_eq!(std::mem::size_of::<v4l2_buffer>(), 88);
        assert_eq!(std::mem::size_of::<v4l2_control>(), 8);
        assert_eq!(std::mem::size_of::<v4l2_queryctrl>(), 68);
        assert_eq!(std::mem::size_of::<v4l2_querymenu>(), 44);
    }

    #[test]
    fn ffi_struct_offsets_match_linux_abi() {
        assert_eq!(std::mem::offset_of!(v4l2_capability, version), 80);
        assert_eq!(std::mem::offset_of!(v4l2_capability, capabilities), 84);
        assert_eq!(std::mem::offset_of!(v4l2_capability, device_caps), 88);
        assert_eq!(std::mem::offset_of!(v4l2_format, fmt), 8);
        assert_eq!(std::mem::offset_of!(v4l2_format, fmt.raw), 8);
        assert_eq!(std::mem::offset_of!(v4l2_streamparm, parm), 4);
        assert_eq!(std::mem::offset_of!(v4l2_buffer, timestamp), 24);
        assert_eq!(std::mem::offset_of!(v4l2_buffer, timecode), 40);
        assert_eq!(std::mem::offset_of!(v4l2_buffer, memory), 60);
        assert_eq!(std::mem::offset_of!(v4l2_buffer, m), 64);
        assert_eq!(std::mem::offset_of!(v4l2_buffer, length), 72);
        assert_eq!(std::mem::offset_of!(v4l2_buffer, request_fd), 80);
        assert_eq!(std::mem::offset_of!(v4l2_queryctrl, minimum), 40);
        assert_eq!(std::mem::offset_of!(v4l2_frmsizeenum, size), 12);
        assert_eq!(std::mem::offset_of!(v4l2_frmivalenum, interval), 20);
    }

    #[test]
    fn converts_frame_intervals_to_fps() {
        let fps = interval_to_fps(v4l2_fract {
            numerator: 1,
            denominator: 30,
        })
        .expect("30 fps");
        assert!((fps - 30.0).abs() < 1e-4);
        let fps = interval_to_fps(v4l2_fract {
            numerator: 1,
            denominator: 10,
        })
        .expect("10 fps");
        assert!((fps - 10.0).abs() < 1e-4);
        let fps = interval_to_fps(v4l2_fract {
            numerator: 1001,
            denominator: 30_000,
        })
        .expect("29.97 fps");
        assert!((fps - 29.970_03).abs() < 1e-3);
        assert!(interval_to_fps(v4l2_fract {
            numerator: 0,
            denominator: 30
        })
        .is_none());
        assert!(interval_to_fps(v4l2_fract {
            numerator: 1,
            denominator: 0
        })
        .is_none());
    }

    #[test]
    fn converts_fps_to_frame_interval() {
        let frac = fps_to_fract(30.0).expect("30 fps");
        assert_eq!((frac.numerator, frac.denominator), (1, 30));
        let frac = fps_to_fract(29.97).expect("29.97 fps");
        assert_eq!((frac.numerator, frac.denominator), (1, 30));
        let frac = fps_to_fract(15.0).expect("15 fps");
        assert_eq!((frac.numerator, frac.denominator), (1, 15));
        assert!(fps_to_fract(0.0).is_none());
        assert!(fps_to_fract(-30.0).is_none());
        assert!(fps_to_fract(f32::NAN).is_none());
        assert!(fps_to_fract(f32::INFINITY).is_none());
    }

    #[test]
    fn maps_pixel_format_fourccs() {
        assert_eq!(V4L2_PIX_FMT_MJPEG, 0x4750_4a4d);
        assert_eq!(V4L2_PIX_FMT_YUYV, 0x5659_5959);
        assert_eq!(
            pixel_format_from_fourcc(V4L2_PIX_FMT_MJPEG),
            Some(PixelFormat::Mjpeg)
        );
        assert_eq!(
            pixel_format_from_fourcc(V4L2_PIX_FMT_YUYV),
            Some(PixelFormat::Yuy2)
        );
        assert_eq!(
            pixel_format_from_fourcc(fourcc(b'N', b'V', b'1', b'2')),
            None
        );
        assert_eq!(pixel_format_from_fourcc(0), None);
    }

    #[test]
    fn filters_capture_capabilities() {
        // Plain UVC capture node without per-node caps.
        assert!(is_capture_device(
            V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING,
            0
        ));
        // UVC metadata node (VIDIOC_META_CAPTURE only).
        assert!(!is_capture_device(
            V4L2_CAP_DEVICE_CAPS | V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING | 0x0080_0000,
            0x0080_0000
        ));
        // Video output node.
        assert!(!is_capture_device(0x0000_0002 | V4L2_CAP_STREAMING, 0));
        // Read()-only capture node (no STREAMING): unusable for mmap capture.
        assert!(!is_capture_device(V4L2_CAP_VIDEO_CAPTURE, 0));
        // DEVICE_CAPS flag present: only device_caps counts.
        assert!(!is_capture_device(
            V4L2_CAP_DEVICE_CAPS | V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING,
            V4L2_CAP_VIDEO_CAPTURE
        ));
        assert!(is_capture_device(
            V4L2_CAP_DEVICE_CAPS | V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING,
            V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING
        ));
        assert_eq!(effective_caps(V4L2_CAP_DEVICE_CAPS | 0x1, 0x40), 0x40);
        assert_eq!(effective_caps(0x1 | 0x0400_0000, 0x0), 0x0400_0001);
    }

    #[test]
    fn parses_c_char_arrays() {
        let mut buf = [0u8; 32];
        buf[..10].copy_from_slice(b" USB Camera");
        buf[10] = b' ';
        assert_eq!(c_array_to_string(&buf), "USB Camera");
        assert_eq!(c_array_to_string(&[0u8; 32]), "");
        assert_eq!(c_array_to_string(b"g_webcam\0\0\0\0\0\0\0\0"), "g_webcam");
        assert_eq!(c_array_to_string(b"no nul terminator"), "no nul terminator");
    }

    #[test]
    fn parses_sysfs_hex_ids() {
        assert_eq!(parse_hex_u16("0ac8\n"), Some(0x0ac8));
        assert_eq!(parse_hex_u16("3420\r\n"), Some(0x3420));
        assert_eq!(parse_hex_u16("0x0AC8"), Some(0x0ac8));
        assert_eq!(parse_hex_u16("ffff"), Some(0xffff));
        assert_eq!(parse_hex_u16("10000"), None);
        assert_eq!(parse_hex_u16(""), None);
        assert_eq!(parse_hex_u16("zzzz"), None);
    }

    #[test]
    fn merges_and_sorts_formats() {
        let mut map: FormatMap = BTreeMap::new();
        merge_format(
            &mut map,
            1920,
            1080,
            V4L2_PIX_FMT_MJPEG,
            PixelFormat::Mjpeg,
            10.0,
            30.0,
        );
        merge_format(
            &mut map,
            640,
            480,
            V4L2_PIX_FMT_MJPEG,
            PixelFormat::Mjpeg,
            15.0,
            15.0,
        );
        merge_format(
            &mut map,
            320,
            240,
            V4L2_PIX_FMT_MJPEG,
            PixelFormat::Mjpeg,
            10.0,
            30.0,
        );
        // Duplicate (w, h, format): fps ranges must be merged, not duplicated.
        merge_format(
            &mut map,
            640,
            480,
            V4L2_PIX_FMT_MJPEG,
            PixelFormat::Mjpeg,
            10.0,
            30.0,
        );
        merge_format(
            &mut map,
            640,
            480,
            V4L2_PIX_FMT_MJPEG,
            PixelFormat::Mjpeg,
            5.0,
            20.0,
        );
        // Same size in another format stays a separate entry.
        merge_format(
            &mut map,
            640,
            480,
            V4L2_PIX_FMT_YUYV,
            PixelFormat::Yuy2,
            30.0,
            30.0,
        );

        let formats = formats_from_map(map);
        assert_eq!(formats.len(), 4);
        let sizes: Vec<(u32, u32, PixelFormat)> = formats
            .iter()
            .map(|f| (f.width, f.height, f.pixel_format))
            .collect();
        assert_eq!(
            sizes,
            vec![
                (320, 240, PixelFormat::Mjpeg),
                (640, 480, PixelFormat::Mjpeg),
                (640, 480, PixelFormat::Yuy2),
                (1920, 1080, PixelFormat::Mjpeg),
            ]
        );
        assert_eq!((formats[1].min_fps, formats[1].max_fps), (5.0, 30.0));
        assert_eq!((formats[0].min_fps, formats[0].max_fps), (10.0, 30.0));
        assert_eq!((formats[2].min_fps, formats[2].max_fps), (30.0, 30.0));
    }

    #[test]
    fn chooses_preferred_pixel_format() {
        let mjpeg = |w, h| VideoFormat::new(w, h, PixelFormat::Mjpeg, 30.0);
        let yuy2 = |w, h| VideoFormat::new(w, h, PixelFormat::Yuy2, 30.0);

        // MJPEG available for the requested size: always preferred.
        let formats = vec![mjpeg(640, 480), yuy2(640, 480)];
        assert_eq!(choose_fourcc(&formats, 640, 480), V4L2_PIX_FMT_MJPEG);
        // Only YUYV for the requested size.
        let formats = vec![mjpeg(1920, 1080), yuy2(640, 480)];
        assert_eq!(choose_fourcc(&formats, 640, 480), V4L2_PIX_FMT_YUYV);
        // Device has only YUYV at all.
        let formats = vec![yuy2(640, 480)];
        assert_eq!(choose_fourcc(&formats, 1280, 720), V4L2_PIX_FMT_YUYV);
        // Device has MJPEG (different size) and YUYV: prefer MJPEG.
        let formats = vec![mjpeg(1920, 1080), yuy2(640, 480)];
        assert_eq!(choose_fourcc(&formats, 1280, 720), V4L2_PIX_FMT_MJPEG);
        // Empty list falls back to MJPEG (driver decides in S_FMT).
        assert_eq!(choose_fourcc(&[], 640, 480), V4L2_PIX_FMT_MJPEG);
    }

    #[test]
    fn control_specs_are_unique() {
        for (i, a) in CONTROL_SPECS.iter().enumerate() {
            for b in &CONTROL_SPECS[i + 1..] {
                assert_ne!(a.cid, b.cid, "duplicate V4L2 CID for {}", a.id);
                assert_ne!(a.id, b.id, "duplicate OpenMicro control id {}", a.id);
                assert!(!a.id.is_empty());
                assert!(!a.label.is_empty());
                assert!(!a.group.is_empty());
            }
        }
        assert!(find_spec(ids::BRIGHTNESS).is_some());
        assert!(find_spec(ids::POWER_LINE_FREQUENCY).is_some());
        assert!(find_spec("does_not_exist").is_none());
    }

    #[test]
    fn control_cid_values_match_linux_uapi() {
        assert_eq!(V4L2_CID_BRIGHTNESS, 0x0098_0900);
        assert_eq!(V4L2_CID_CONTRAST, 0x0098_0901);
        assert_eq!(V4L2_CID_SATURATION, 0x0098_0902);
        assert_eq!(V4L2_CID_HUE, 0x0098_0903);
        assert_eq!(V4L2_CID_AUTO_WHITE_BALANCE, 0x0098_090c);
        assert_eq!(V4L2_CID_GAMMA, 0x0098_0910);
        assert_eq!(V4L2_CID_GAIN, 0x0098_0913);
        assert_eq!(V4L2_CID_POWER_LINE_FREQUENCY, 0x0098_0918);
        assert_eq!(V4L2_CID_WHITE_BALANCE_TEMPERATURE, 0x0098_091a);
        assert_eq!(V4L2_CID_SHARPNESS, 0x0098_091b);
        assert_eq!(V4L2_CID_BACKLIGHT_COMPENSATION, 0x0098_091c);
        assert_eq!(V4L2_CID_EXPOSURE_AUTO, 0x009a_0901);
        assert_eq!(V4L2_CID_EXPOSURE_ABSOLUTE, 0x009a_0902);
        assert_eq!(V4L2_CID_FOCUS_ABSOLUTE, 0x009a_090a);
        assert_eq!(V4L2_CID_FOCUS_AUTO, 0x009a_090c);
    }
}
