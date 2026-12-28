//! macOS AVFoundation capture backend.
//!
//! - Enumeration uses `AVCaptureDeviceDiscoverySession` (no camera permission needed).
//! - Capture uses `AVCaptureSession` + `AVCaptureVideoDataOutput` configured for
//!   NV12 (`420v`) and a delegate object defined with [`objc2::define_class!`] that
//!   runs on a dedicated serial dispatch queue.
//! - Hardware image controls are out of scope here (they are handled by the UVC
//!   transport in `om-ctrl`); [`MacOsDevice::controls`] returns an empty list.

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use om_core::camera::{
    CameraBackend, CameraDevice, CameraInfo, FrameSink, StreamFormat, VideoFormat,
};
use om_core::error::{CoreError, CoreResult};
use om_core::frame::{Frame, PixelFormat};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceDiscoverySession,
    AVCaptureDeviceFormat, AVCaptureDeviceInput, AVCaptureDevicePosition, AVCaptureDeviceType,
    AVCaptureDeviceTypeBuiltInWideAngleCamera, AVCaptureDeviceTypeContinuityCamera,
    AVCaptureDeviceTypeDeskViewCamera, AVCaptureDeviceTypeExternal, AVCaptureOutput,
    AVCaptureSession, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVFrameRateRange, AVMediaTypeVideo,
};
use objc2_core_media::{
    CMTime, CMVideoFormatDescriptionGetDimensions, CMSampleBuffer,
};
use objc2_core_video::{
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, CVImageBuffer,
};
use objc2_foundation::{ns_string, NSArray, NSDictionary, NSNumber, NSString};

const BACKEND: &str = "avfoundation";

/// NV12 video-range four-character code (`'420v'`).
const FOURCC_420V: u32 = 0x3432_3076;
/// NV12 full-range four-character code (`'420f'`).
const FOURCC_420F: u32 = 0x3432_3066;

/// How long `open()` waits for the user to answer a camera permission prompt.
const PERMISSION_TIMEOUT: Duration = Duration::from_secs(10);

/// Wrapper making an Objective-C object usable in `Send` state.
///
/// The AVFoundation objects we keep (devices, sessions, outputs) are thread-safe
/// reference-counted objects; we only access them from the owning `MacOsDevice`.
struct SendRetained<T>(Retained<T>);

// SAFETY: see above; access is serialized through `&mut MacOsDevice` / the
// session's own internal locking.
unsafe impl<T> Send for SendRetained<T> {}

/// AVFoundation camera backend (`"avfoundation"`).
#[derive(Clone, Copy, Debug, Default)]
pub struct MacOsBackend;

impl MacOsBackend {
    pub fn new() -> Self {
        Self
    }

    /// Model identifier string for a device (e.g.
    /// `"UVC Camera VendorID_2760 ProductID_13344"`). Does not require camera
    /// permission and does not open the device.
    pub fn model_id(&self, id: &str) -> CoreResult<String> {
        let device = lookup_device(id)?;
        Ok(unsafe { device.modelID() }.to_string())
    }

    /// List capture formats of a device without opening it (no camera
    /// permission required; `AVCaptureDevice.formats` is public metadata).
    pub fn formats_for(&self, id: &str) -> CoreResult<Vec<VideoFormat>> {
        let device = lookup_device(id)?;
        Ok(device_formats(&device))
    }
}

impl CameraBackend for MacOsBackend {
    fn name(&self) -> &'static str {
        BACKEND
    }

    fn enumerate(&self) -> CoreResult<Vec<CameraInfo>> {
        Ok(discover_devices()
            .iter()
            .map(|device| info_from_device(device))
            .collect())
    }

    fn open(&self, id: &str) -> CoreResult<Box<dyn CameraDevice>> {
        let device = lookup_device(id)?;
        // Enumeration must work without permission, but actually opening the
        // device (and especially starting a session) requires authorization.
        ensure_video_authorized()?;
        let info = info_from_device(&device);
        Ok(Box::new(MacOsDevice {
            info,
            device: SendRetained(device),
            current: None,
            streaming: None,
        }))
    }
}

/// An open AVFoundation camera device.
pub struct MacOsDevice {
    info: CameraInfo,
    device: SendRetained<AVCaptureDevice>,
    current: Option<StreamFormat>,
    streaming: Option<Streaming>,
}

// SAFETY: `Streaming` only holds thread-safe Objective-C objects plus a
// dispatch queue and the delegate (whose ivars are `Send + Sync`).
unsafe impl Send for MacOsDevice {}

impl Drop for MacOsDevice {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

impl CameraDevice for MacOsDevice {
    fn info(&self) -> &CameraInfo {
        &self.info
    }

    fn formats(&mut self) -> CoreResult<Vec<VideoFormat>> {
        Ok(device_formats(&self.device.0))
    }

    fn configure(&mut self, width: u32, height: u32, fps: f32) -> CoreResult<StreamFormat> {
        if self.streaming.is_some() {
            return Err(CoreError::Busy(
                "cannot reconfigure while streaming; call stop() first".into(),
            ));
        }
        let (format, ranges) = find_format(&self.device.0, width, height).ok_or_else(|| {
            CoreError::InvalidArgument(format!(
                "camera '{}' does not support {width}x{height} (NV12)",
                self.info.id
            ))
        })?;
        let requested = if fps.is_finite() && fps > 0.0 {
            fps
        } else {
            ranges.iter().map(|r| r.max_fps).fold(0.0f32, f32::max)
        };
        let (duration, actual_fps) = choose_frame_duration(&ranges, requested);
        apply_device_format(&self.device.0, &format, duration).map_err(|e| {
            CoreError::Other(format!("failed to configure camera '{}': {e}", self.info.id))
        })?;
        let stream = StreamFormat {
            width,
            height,
            pixel_format: PixelFormat::Nv12,
            fps: actual_fps,
        };
        self.current = Some(stream.clone());
        Ok(stream)
    }

    fn current_format(&self) -> Option<StreamFormat> {
        self.current.clone()
    }

    fn start(&mut self, sink: FrameSink) -> CoreResult<()> {
        if self.streaming.is_some() {
            return Err(CoreError::Busy("camera is already streaming".into()));
        }
        let fmt = self.current.clone().ok_or_else(|| {
            CoreError::InvalidArgument("no format configured; call configure() first".into())
        })?;

        let (format, ranges) = find_format(&self.device.0, fmt.width, fmt.height).ok_or_else(|| {
            CoreError::InvalidArgument(format!(
                "camera '{}' no longer offers {}x{} (NV12)",
                self.info.id, fmt.width, fmt.height
            ))
        })?;
        let (duration, _) = choose_frame_duration(&ranges, fmt.fps);
        let media_type = unsafe {
            AVMediaTypeVideo
                .ok_or_else(|| CoreError::Other("AVMediaTypeVideo unavailable".into()))?
        };

        unsafe {
            // Hold the device configuration lock for the whole session setup:
            // releasing it before `startRunning()` lets the session reset the
            // device to its default preset format, and setting the format only
            // after start races with the session's own configuration. This is
            // the same ordering ffmpeg's avfoundation input uses.
            self.device.0.lockForConfiguration().map_err(|e| {
                CoreError::Busy(format!(
                    "failed to lock camera '{}' for configuration: {}",
                    self.info.id,
                    e.localizedDescription()
                ))
            })?;
            let _lock = ConfigLock(&self.device.0);

            self.device.0.setActiveFormat(&format);
            self.device.0.setActiveVideoMinFrameDuration(duration);
            self.device.0.setActiveVideoMaxFrameDuration(duration);

            let session = AVCaptureSession::new();

            let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&self.device.0)
                .map_err(|e| {
                    CoreError::Busy(format!(
                        "failed to create camera input for '{}': {}",
                        self.info.id,
                        e.localizedDescription()
                    ))
                })?;
            if !session.canAddInput(&input) {
                return Err(CoreError::Busy(format!(
                    "capture session rejected input for '{}'",
                    self.info.id
                )));
            }
            session.addInput(&input);

            let output = AVCaptureVideoDataOutput::new();
            // kCVPixelBufferPixelFormatTypeKey == "PixelFormatType".
            let key = ns_string!("PixelFormatType");
            let value: Retained<AnyObject> = Retained::cast_unchecked(NSNumber::new_u32(
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            ));
            let settings: Retained<NSDictionary<NSString, AnyObject>> =
                NSDictionary::from_slices(&[key], &[&*value]);
            output.setVideoSettings(Some(&settings));
            output.setAlwaysDiscardsLateVideoFrames(true);

            let queue = DispatchQueue::new("om-camera.avfoundation.frames", None);
            let shared = Arc::new(DelegateShared {
                camera_id: self.info.id.clone(),
                sink,
                seq: AtomicU64::new(0),
                stop: AtomicBool::new(false),
            });
            let delegate = CaptureDelegate::new(Arc::clone(&shared));
            let proto: &ProtocolObject<dyn AVCaptureVideoDataOutputSampleBufferDelegate> =
                ProtocolObject::from_ref(&*delegate);
            output.setSampleBufferDelegate_queue(Some(proto), Some(&queue));

            if !session.canAddOutput(&output) {
                return Err(CoreError::Busy(format!(
                    "capture session rejected video data output for '{}'",
                    self.info.id
                )));
            }
            session.addOutput(&output);

            session.startRunning();

            // On macOS the frame pacing of an output is also governed by its
            // AVCaptureConnection. Setting it while the device lock is still held
            // keeps the session from resetting the device format we chose above.
            if let Some(connection) = output.connectionWithMediaType(media_type) {
                #[allow(deprecated)]
                {
                    if connection.isVideoMinFrameDurationSupported() {
                        connection.setVideoMinFrameDuration(duration);
                    }
                    if connection.isVideoMaxFrameDurationSupported() {
                        connection.setVideoMaxFrameDuration(duration);
                    }
                }
            }

            tracing::debug!(
                camera_id = %self.info.id,
                width = fmt.width,
                height = fmt.height,
                fps = fmt.fps,
                "AVFoundation capture session started"
            );

            self.streaming = Some(Streaming {
                session,
                output,
                queue,
                delegate,
                shared,
            });
        }
        Ok(())
    }

    fn stop(&mut self) -> CoreResult<()> {
        // Dropping `Streaming` stops the session and detaches the delegate.
        if let Some(mut streaming) = self.streaming.take() {
            streaming.shutdown();
        }
        Ok(())
    }

    // Hardware controls are handled by the separate UVC transport; defaults from
    // the trait return an empty control list.
}

/// Active capture resources. Fields drop after `shutdown()` has stopped the session.
struct Streaming {
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    #[allow(dead_code)]
    queue: dispatch2::DispatchRetained<DispatchQueue>,
    #[allow(dead_code)]
    delegate: Retained<CaptureDelegate>,
    #[allow(dead_code)]
    shared: Arc<DelegateShared>,
}

impl Streaming {
    /// Stop the session and detach the delegate. Idempotent; also called from `Drop`.
    fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        unsafe {
            self.session.stopRunning();
            self.output.setSampleBufferDelegate_queue(None, None);
            self.session.removeOutput(&self.output);
        }
    }
}

impl Drop for Streaming {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// Delegate
// ---------------------------------------------------------------------------

struct DelegateShared {
    camera_id: String,
    sink: FrameSink,
    seq: AtomicU64,
    stop: AtomicBool,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; `CaptureDelegate` does
    // not implement `Drop` and only stores `Arc<DelegateShared>`.
    #[unsafe(super(NSObject))]
    #[name = "OmCameraAvfSampleBufferDelegate"]
    #[ivars = Arc<DelegateShared>]
    struct CaptureDelegate;

    unsafe impl NSObjectProtocol for CaptureDelegate {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for CaptureDelegate {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn handle_sample_buffer(
            &self,
            _output: &AVCaptureOutput,
            sample_buffer: &CMSampleBuffer,
            _connection: &AVCaptureConnection,
        ) {
            let shared = self.ivars();
            if shared.stop.load(Ordering::Relaxed) {
                return;
            }
            autoreleasepool(|_| {
                let Some(image) = (unsafe { sample_buffer.image_buffer() }) else {
                    return;
                };
                let Some((width, height, data)) = copy_pixel_buffer(&image) else {
                    return;
                };
                let ts = frame_timestamp_ns(sample_buffer);
                let seq = shared.seq.fetch_add(1, Ordering::Relaxed);
                let frame = Frame::new(
                    shared.camera_id.clone(),
                    seq,
                    ts,
                    width,
                    height,
                    PixelFormat::Nv12,
                    data,
                );
                match shared.sink.try_send(frame) {
                    Ok(()) => {}
                    Err(crossbeam_channel::TrySendError::Full(_)) => {
                        // Receiver is behind; drop this frame like AVFoundation would.
                    }
                    Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                        shared.stop.store(true, Ordering::SeqCst);
                    }
                }
            });
        }
    }
);

impl CaptureDelegate {
    fn new(shared: Arc<DelegateShared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        // SAFETY: `init` on NSObject just returns self.
        unsafe { msg_send![super(this), init] }
    }
}

// ---------------------------------------------------------------------------
// Device discovery / metadata
// ---------------------------------------------------------------------------

fn discovery_device_types() -> [&'static AVCaptureDeviceType; 4] {
    unsafe {
        [
            AVCaptureDeviceTypeExternal,
            AVCaptureDeviceTypeBuiltInWideAngleCamera,
            AVCaptureDeviceTypeContinuityCamera,
            AVCaptureDeviceTypeDeskViewCamera,
        ]
    }
}

fn discover_devices() -> Vec<Retained<AVCaptureDevice>> {
    unsafe {
        let Some(media_type) = AVMediaTypeVideo else {
            return Vec::new();
        };
        let types = discovery_device_types();
        let device_types = NSArray::from_slice(&types);
        let session = AVCaptureDeviceDiscoverySession::discoverySessionWithDeviceTypes_mediaType_position(
            &device_types,
            Some(media_type),
            AVCaptureDevicePosition::Unspecified,
        );
        session.devices().iter().collect()
    }
}

fn lookup_device(id: &str) -> CoreResult<Retained<AVCaptureDevice>> {
    let ns_id = NSString::from_str(id);
    match unsafe { AVCaptureDevice::deviceWithUniqueID(&ns_id) } {
        Some(device) => Ok(device),
        None => Err(CoreError::DeviceNotFound(format!(
            "AVFoundation camera '{id}'"
        ))),
    }
}

fn info_from_device(device: &AVCaptureDevice) -> CameraInfo {
    let unique_id = unsafe { device.uniqueID() }.to_string();
    let name = unsafe { device.localizedName() }.to_string();
    let model = unsafe { device.modelID() }.to_string();
    let (vendor_id, product_id) = parse_model_ids(&model);
    let mut info = CameraInfo::new(unique_id, name, BACKEND);
    info.vendor_id = vendor_id;
    info.product_id = product_id;
    info
}

/// Parse Apple's `"… VendorID_2760 ProductID_13344"` model identifier.
fn parse_model_ids(model: &str) -> (Option<u16>, Option<u16>) {
    fn find_number(model: &str, key: &str) -> Option<u16> {
        let start = model.find(key)? + key.len();
        let digits: String = model[start..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if digits.is_empty() {
            return None;
        }
        digits.parse::<u32>().ok().and_then(|v| u16::try_from(v).ok())
    }
    (
        find_number(model, "VendorID_"),
        find_number(model, "ProductID_"),
    )
}

/// Ensure the process may capture video. If permission has not been decided yet,
/// request it and wait (bounded) for the user's answer.
fn ensure_video_authorized() -> CoreResult<()> {
    let media_type = unsafe {
        AVMediaTypeVideo.ok_or_else(|| CoreError::Other("AVMediaTypeVideo unavailable".into()))?
    };
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media_type) };
    if status == AVAuthorizationStatus::Authorized {
        return Ok(());
    }
    if status == AVAuthorizationStatus::Denied || status == AVAuthorizationStatus::Restricted {
        return Err(CoreError::PermissionDenied(
            "camera access is denied in System Settings > Privacy & Security > Camera".into(),
        ));
    }
    if status != AVAuthorizationStatus::NotDetermined {
        return Err(CoreError::PermissionDenied(format!(
            "unknown camera authorization status ({})",
            status.0
        )));
    }

    let (tx, rx) = mpsc::channel::<bool>();
    let handler = RcBlock::new(move |granted: Bool| {
        let _ = tx.send(granted.as_bool());
    });
    unsafe {
        AVCaptureDevice::requestAccessForMediaType_completionHandler(media_type, &handler);
    }
    match rx.recv_timeout(PERMISSION_TIMEOUT) {
        Ok(true) => Ok(()),
        Ok(false) => Err(CoreError::PermissionDenied(
            "camera access was denied by the user".into(),
        )),
        Err(_) => Err(CoreError::PermissionDenied(
            "timed out waiting for camera permission prompt".into(),
        )),
    }
}

// ---------------------------------------------------------------------------
// Formats
// ---------------------------------------------------------------------------

/// One `AVFrameRateRange` reported by a format. Most UVC cameras expose a list
/// of discrete ranges (`min_fps == max_fps`), and AVFoundation rejects durations
/// that are not exactly one of the supported values for a discrete range.
#[derive(Clone, Copy, Debug)]
struct RateRange {
    min_fps: f32,
    max_fps: f32,
    /// Reciprocal of `max_fps` (shortest supported frame duration).
    min_duration: CMTime,
    /// Reciprocal of `min_fps` (longest supported frame duration).
    max_duration: CMTime,
}

/// Information extracted from one `AVCaptureDeviceFormat`, only for NV12
/// (`420v` / `420f`) formats.
struct FormatInfo {
    format: Retained<AVCaptureDeviceFormat>,
    width: u32,
    height: u32,
    subtype: u32,
    ranges: Vec<RateRange>,
}

fn format_info(format: Retained<AVCaptureDeviceFormat>) -> Option<FormatInfo> {
    let desc = unsafe { format.formatDescription() };
    let subtype = unsafe { desc.media_sub_type() };
    if subtype != FOURCC_420V && subtype != FOURCC_420F {
        return None;
    }
    let dims = unsafe { CMVideoFormatDescriptionGetDimensions(&desc) };
    if dims.width <= 0 || dims.height <= 0 {
        return None;
    }
    let ns_ranges = unsafe { format.videoSupportedFrameRateRanges() };
    let mut ranges = Vec::new();
    for range in ns_ranges.iter() {
        let r: &AVFrameRateRange = &range;
        let (min_fps, max_fps, min_duration, max_duration) = unsafe {
            (
                r.minFrameRate() as f32,
                r.maxFrameRate() as f32,
                r.minFrameDuration(),
                r.maxFrameDuration(),
            )
        };
        if !min_fps.is_finite() || !max_fps.is_finite() || max_fps <= 0.0 {
            continue;
        }
        let min_fps = min_fps.max(0.0).min(max_fps);
        let mut rr = RateRange {
            min_fps,
            max_fps,
            min_duration,
            max_duration,
        };
        // Fall back to computed reciprocals if AVFoundation returned unusable times.
        if unsafe { rr.min_duration.seconds() } <= 0.0 {
            rr.min_duration = frame_duration(max_fps);
        }
        if unsafe { rr.max_duration.seconds() } <= 0.0 {
            rr.max_duration = frame_duration(min_fps);
        }
        ranges.push(rr);
    }
    if ranges.is_empty() {
        return None;
    }
    Some(FormatInfo {
        format,
        width: dims.width as u32,
        height: dims.height as u32,
        subtype,
        ranges,
    })
}

impl FormatInfo {
    fn min_fps(&self) -> f32 {
        self.ranges.iter().map(|r| r.min_fps).fold(f32::INFINITY, f32::min)
    }

    fn max_fps(&self) -> f32 {
        self.ranges.iter().map(|r| r.max_fps).fold(0.0f32, f32::max)
    }
}

fn device_formats(device: &AVCaptureDevice) -> Vec<VideoFormat> {
    // (width, height) -> (subtype, min_fps, max_fps); prefers 420v over 420f.
    let mut map: BTreeMap<(u32, u32), (u32, f32, f32)> = BTreeMap::new();
    for format in unsafe { device.formats() }.iter() {
        let Some(info) = format_info(format) else {
            continue;
        };
        let min_fps = info.min_fps();
        let max_fps = info.max_fps();
        match map.entry((info.width, info.height)) {
            Entry::Vacant(slot) => {
                slot.insert((info.subtype, min_fps, max_fps));
            }
            Entry::Occupied(mut slot) => {
                let cur = slot.get_mut();
                if cur.0 == info.subtype {
                    cur.1 = cur.1.min(min_fps);
                    cur.2 = cur.2.max(max_fps);
                } else if info.subtype == FOURCC_420V {
                    *cur = (info.subtype, min_fps, max_fps);
                }
            }
        }
    }
    map.into_iter()
        .map(|((width, height), (_, min_fps, max_fps))| VideoFormat {
            width,
            height,
            pixel_format: PixelFormat::Nv12,
            min_fps,
            max_fps,
        })
        .collect()
}

fn find_format(
    device: &AVCaptureDevice,
    width: u32,
    height: u32,
) -> Option<(Retained<AVCaptureDeviceFormat>, Vec<RateRange>)> {
    let mut best: Option<FormatInfo> = None;
    for format in unsafe { device.formats() }.iter() {
        let Some(info) = format_info(format) else {
            continue;
        };
        if info.width != width || info.height != height {
            continue;
        }
        let better = match &best {
            None => true,
            Some(cur) => cur.subtype != FOURCC_420V && info.subtype == FOURCC_420V,
        };
        if better {
            best = Some(info);
            if best.as_ref().is_some_and(|b| b.subtype == FOURCC_420V) {
                break;
            }
        }
    }
    best.map(|info| (info.format, info.ranges))
}

/// Frame duration for `fps` with a fine timescale so fractional rates work.
fn frame_duration(fps: f32) -> CMTime {
    let fps = if fps.is_finite() && fps > 0.0 { fps } else { 30.0 };
    let seconds = 1.0 / f64::from(fps);
    // Preferred timescale 60_000_000 gives exact durations for 30/15/10/60 fps.
    unsafe { CMTime::with_seconds(seconds, 60_000_000) }
}

/// Pick a frame duration that AVFoundation accepts for the given format ranges.
///
/// UVC cameras typically advertise discrete frame rates (e.g. 30.00003, 15.000015
/// and 10 fps for the connected microscope) and reject approximated durations, so
/// for discrete ranges we use the exact `CMTime` reported by `AVFrameRateRange`.
/// Unsupported requested rates snap to the nearest allowed rate.
fn choose_frame_duration(ranges: &[RateRange], requested: f32) -> (CMTime, f32) {
    let requested = if requested.is_finite() && requested > 0.0 {
        requested
    } else {
        ranges.iter().map(|r| r.max_fps).fold(0.0f32, f32::max)
    };
    const EPS: f32 = 0.01;
    // 1. Requested rate lies inside one of the ranges.
    for r in ranges {
        if requested + EPS >= r.min_fps && requested <= r.max_fps + EPS {
            let target = requested.clamp(r.min_fps, r.max_fps);
            return duration_in_range(r, target);
        }
    }
    // 2. Snap to the nearest allowed rate across all ranges.
    let mut best: Option<(f32, CMTime, f32)> = None;
    for r in ranges {
        let target = requested.clamp(r.min_fps, r.max_fps);
        let distance = (target - requested).abs();
        if best.as_ref().is_none_or(|(d, _, _)| distance < *d) {
            let (duration, actual) = duration_in_range(r, target);
            best = Some((distance, duration, actual));
        }
    }
    best.map(|(_, duration, actual)| (duration, actual))
        .unwrap_or_else(|| {
            let d = frame_duration(30.0);
            (d, 30.0)
        })
}

fn duration_in_range(r: &RateRange, target: f32) -> (CMTime, f32) {
    let discrete = (r.max_fps - r.min_fps).abs() < 0.01;
    let duration = if discrete || (target - r.min_fps).abs() < 1e-3 {
        r.min_duration
    } else if (target - r.max_fps).abs() < 1e-3 {
        r.max_duration
    } else {
        unsafe { CMTime::with_seconds(1.0 / f64::from(target), 60_000_000) }
    };
    let seconds = unsafe { duration.seconds() };
    let actual = if seconds > 0.0 {
        (1.0 / seconds) as f32
    } else {
        target
    };
    (duration, actual)
}

/// RAII guard that unlocks an `AVCaptureDevice` when dropped.
struct ConfigLock<'a>(&'a AVCaptureDevice);

impl Drop for ConfigLock<'_> {
    fn drop(&mut self) {
        unsafe { self.0.unlockForConfiguration() };
    }
}

fn apply_device_format(
    device: &AVCaptureDevice,
    format: &AVCaptureDeviceFormat,
    duration: CMTime,
) -> Result<(), String> {
    unsafe {
        device
            .lockForConfiguration()
            .map_err(|e| format!("lockForConfiguration failed: {}", e.localizedDescription()))?;
        device.setActiveFormat(format);
        device.setActiveVideoMinFrameDuration(duration);
        device.setActiveVideoMaxFrameDuration(duration);
        device.unlockForConfiguration();
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Frame conversion (CVPixelBuffer -> contiguous NV12)
// ---------------------------------------------------------------------------

/// Copy an NV12 `CVPixelBuffer` into tightly packed NV12 bytes
/// (`width * height` Y bytes followed by `(width & !1) * ceil(height / 2)` UV bytes).
///
/// Returns `(width, height, data)` or `None` if the buffer is not 2-plane NV12
/// or locking fails.
fn copy_pixel_buffer(image: &CVImageBuffer) -> Option<(u32, u32, Vec<u8>)> {
    let pb: &CVPixelBuffer = image;
    let pixel_format = CVPixelBufferGetPixelFormatType(pb);
    if pixel_format != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        && pixel_format != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
    {
        return None;
    }
    if CVPixelBufferGetPlaneCount(pb) < 2 {
        return None;
    }
    let width = CVPixelBufferGetWidth(pb);
    let height = CVPixelBufferGetHeight(pb);
    if width == 0 || height == 0 {
        return None;
    }
    // kCVReturnSuccess == 0
    if unsafe { CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return None;
    }
    let result = (|| {
        let y_ptr = CVPixelBufferGetBaseAddressOfPlane(pb, 0).cast::<u8>();
        let uv_ptr = CVPixelBufferGetBaseAddressOfPlane(pb, 1).cast::<u8>();
        if y_ptr.is_null() || uv_ptr.is_null() {
            return None;
        }
        let y_stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0);
        let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 1);
        let uv_rows = height.div_ceil(2);
        let uv_row_bytes = width.div_ceil(2) * 2;
        if y_stride < width || uv_stride < uv_row_bytes {
            return None;
        }
        let y_len = y_stride.checked_mul(height)?;
        let uv_len = uv_stride.checked_mul(uv_rows)?;
        // SAFETY: the base address is valid and locked for `y_len`/`uv_len` bytes.
        let y = unsafe { std::slice::from_raw_parts(y_ptr, y_len) };
        let uv = unsafe { std::slice::from_raw_parts(uv_ptr, uv_len) };
        let data = pack_nv12(y, y_stride, uv, uv_stride, width, height)?;
        Some((width as u32, height as u32, data))
    })();
    unsafe { CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) };
    result
}

/// Pack strided NV12 planes into a contiguous buffer (Y rows, then UV rows).
///
/// `y`, `y_stride`, `uv`, `uv_stride`, `width` and `height` are in bytes for the
/// Y plane and rows for the UV plane respectively. Returns `None` if the input
/// slices are too small.
fn pack_nv12(
    y: &[u8],
    y_stride: usize,
    uv: &[u8],
    uv_stride: usize,
    width: usize,
    height: usize,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let uv_row_bytes = width.div_ceil(2) * 2;
    let uv_rows = height.div_ceil(2);
    if y_stride < width || uv_stride < uv_row_bytes {
        return None;
    }
    if y.len() < y_stride.checked_mul(height)? || uv.len() < uv_stride.checked_mul(uv_rows)? {
        return None;
    }
    let mut out = Vec::with_capacity(width * height + uv_row_bytes * uv_rows);
    for row in 0..height {
        let start = row * y_stride;
        out.extend_from_slice(&y[start..start + width]);
    }
    for row in 0..uv_rows {
        let start = row * uv_stride;
        out.extend_from_slice(&uv[start..start + uv_row_bytes]);
    }
    Some(out)
}

fn frame_timestamp_ns(sample_buffer: &CMSampleBuffer) -> u64 {
    let pts = unsafe { sample_buffer.presentation_time_stamp() };
    let seconds = unsafe { pts.seconds() };
    if seconds.is_finite() && seconds >= 0.0 {
        let ns = seconds * 1e9;
        if ns < u64::MAX as f64 {
            return ns as u64;
        }
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vendor_and_product_from_model_id() {
        let (vendor, product) =
            parse_model_ids("UVC Camera VendorID_2760 ProductID_13344");
        assert_eq!(vendor, Some(2760));
        assert_eq!(product, Some(13344));

        let (vendor, product) = parse_model_ids("FaceTime HD Camera (Built-in)");
        assert_eq!(vendor, None);
        assert_eq!(product, None);

        let (vendor, product) = parse_model_ids("Thing VendorID_12 ProductID_99999");
        assert_eq!(vendor, Some(12));
        assert_eq!(product, None);

        let (vendor, product) = parse_model_ids("Thing VendorID_ ProductID_65535");
        assert_eq!(vendor, None);
        assert_eq!(product, Some(65535));
    }

    #[test]
    fn packs_nv12_with_row_padding() {
        // 4x2 image, Y stride 8 (padded), UV stride 8 (padded).
        let y = [
            1u8, 2, 3, 4, 99, 99, 99, 99, //
            5, 6, 7, 8, 99, 99, 99, 99,
        ];
        let uv = [
            10u8, 11, 12, 13, 88, 88, 88, 88, //
            14, 15, 16, 17, 88, 88, 88, 88,
        ];
        // 4x2 image: UV plane has only ceil(2 / 2) = 1 row.
        let packed = pack_nv12(&y, 8, &uv, 8, 4, 2).expect("packed");
        assert_eq!(packed, vec![1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13]);

        // 3x3 odd dimensions: UV row bytes rounded to 4, 2 UV rows.
        let y = vec![7u8; 4 * 3];
        let uv = vec![9u8; 4 * 2];
        let packed = pack_nv12(&y, 4, &uv, 4, 3, 3).expect("packed odd");
        assert_eq!(packed.len(), 3 * 3 + 4 * 2);

        // Too-small slices are rejected.
        assert!(pack_nv12(&[0u8; 4], 4, &[0u8; 4], 4, 4, 2).is_none());
        assert!(pack_nv12(&[0u8; 4], 2, &[0u8; 4], 4, 4, 1).is_none());
        assert!(pack_nv12(&[], 0, &[], 0, 0, 0).is_none());
    }
}
