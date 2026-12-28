//! Windows Media Foundation capture backend (`"msmf"`) with DirectShow controls.
//!
//! - **Enumeration** uses `MFEnumDeviceSources` for `MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID`
//!   and reports each `IMFActivate`'s friendly name and symbolic link. The symbolic link is
//!   the [`om_core::CameraInfo::id`].
//! - **Capture** activates the matching `IMFMediaSource`, wraps it in an `IMFSourceReader`
//!   (with video processing enabled so Media Foundation inserts the MJPEG decoder and a
//!   colour converter) and asks the reader for NV12 at the requested size/frame rate. A
//!   dedicated worker thread blocks in `ReadSample`, copies the NV12 planes into a tightly
//!   packed [`Bytes`] buffer and pushes [`om_core::Frame`]s non-blocking into the sink.
//! - **Hardware controls** are probed lazily through DirectShow (`IAMVideoProcAmp` /
//!   `IAMCameraControl` on the matching video input filter). See [`DsControls`] for the
//!   caveats of combining DirectShow control access with a Media Foundation stream.
//! - **COM / Media Foundation lifetime**: every entry point calls `CoInitializeEx(MTA)` for
//!   the calling thread (COM is per-thread and idempotent). `MFStartup` is process-global
//!   and executed exactly once via `OnceLock`; `MFShutdown` is intentionally never called
//!   (see [`ensure_mf`]).
//!
//! The Media Foundation, COM and DirectShow calls in this module follow the documented
//! Windows API contracts, but this backend was written on macOS and is **not runtime
//! tested** against Windows hardware or the Media Foundation runtime.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use bytes::Bytes;
use om_core::camera::{
    CameraBackend, CameraDevice, CameraInfo, FrameSink, StreamFormat, VideoFormat,
};
use om_core::controls::{groups, ids, Control, ControlSource, ControlValue};
use om_core::error::{CoreError, CoreResult};
use om_core::frame::{Frame, PixelFormat};
use windows::core::{w, GUID, HRESULT, Interface};
use windows::Win32::Foundation::{E_ACCESSDENIED, E_INVALIDARG};
use windows::Win32::Media::DirectShow::{
    CameraControlProperty, CameraControl_Exposure, CameraControl_Flags_Manual, CameraControl_Focus,
    CameraControl_Pan, CameraControl_Tilt, CameraControl_Zoom, IAMCameraControl, IAMVideoProcAmp,
    IBaseFilter, ICreateDevEnum, VideoProcAmpProperty, VideoProcAmp_BacklightCompensation,
    VideoProcAmp_Brightness, VideoProcAmp_Contrast, VideoProcAmp_Flags_Manual, VideoProcAmp_Gain,
    VideoProcAmp_Gamma, VideoProcAmp_Hue, VideoProcAmp_Saturation, VideoProcAmp_Sharpness,
    VideoProcAmp_WhiteBalance,
};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFActivate, IMFAttributes, IMFMediaBuffer, IMFMediaSource, IMFSample,
    IMFSourceReader, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFStartup, MFVideoFormat_MJPG,
    MFVideoFormat_NV12, MFVideoFormat_RGB24, MFVideoFormat_RGB32, MFVideoFormat_UYVY,
    MFVideoFormat_YUY2, MFVideoInterlace_Progressive, MFMediaType_Video,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_SOURCE_READERF_STREAMTICK,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, CLSID_SystemDeviceEnum, CLSID_VideoInputDeviceCategory,
    MFSTARTUP_LITE, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NOT_FOUND,
    MF_E_NO_MORE_TYPES, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::IPropertyBag;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IBindCtx, IEnumMoniker, IMoniker,
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Variant::{VariantClear, VariantInit, VARIANT, VT_BSTR};

use crate::msmf_helpers::{
    device_paths_match, fps_from_packed, frame_rate_to_packed, frame_size_from_packed,
    frame_size_to_packed, friendly_names_match, nv12_pitch, nv12_size, pack_nv12, pack_pair,
    utf16_to_string, DEFAULT_FPS,
};

const BACKEND: &str = "msmf";

/// Stream index for the first video stream (MF encodes it as `(DWORD)-4`).
const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// Defensive upper bound for `GetNativeMediaType` enumeration.
const MAX_NATIVE_TYPES: u32 = 512;

// Raw HRESULTs that are not exposed as named constants in the generated
// Media Foundation / DirectShow bindings we use, or that come from Win32.
const VFW_E_ALREADY_CONNECTED: u32 = 0x8004_0204;
const VFW_E_NOT_STOPPED: u32 = 0x8004_0208;
const HRESULT_ERROR_FILE_NOT_FOUND: u32 = 0x8007_0002;
const HRESULT_ERROR_ACCESS_DENIED: u32 = 0x8007_0005;
const HRESULT_ERROR_SHARING_VIOLATION: u32 = 0x8007_0020;
const HRESULT_ERROR_BUSY: u32 = 0x8007_00AA;
const HRESULT_ERROR_DEVICE_NOT_CONNECTED: u32 = 0x8007_0490;
const HRESULT_ERROR_DEVICE_IN_USE: u32 = 0x8007_0430;

// ---------------------------------------------------------------------------
// COM / Media Foundation lifetime
// ---------------------------------------------------------------------------

/// Initialise COM (multithreaded apartment) for the calling thread and Media
/// Foundation once per process.
///
/// * `CoInitializeEx` is per-thread, so it is called on every entry point. It is
///   idempotent; `S_FALSE` (already initialised) and `RPC_E_CHANGED_MODE` (the
///   thread already lives in an STA) are both fine because the Media Foundation
///   and DirectShow objects we use are free-threaded and COM marshals calls.
/// * `MFStartup(MF_VERSION, MFSTARTUP_LITE)` is process-global and guarded by a
///   `OnceLock`, so it runs exactly once and `enumerate()`/`open()` can be called
///   from any number of devices/threads.
/// * `MFShutdown` is deliberately **never** called: it is easy to race it against
///   still-outstanding COM objects or worker threads, and process teardown
///   releases everything anyway. `WindowsDevice::drop` shuts its own media source
///   down; the platform startup stays in place for the life of the process.
///
/// A failed `MFStartup` is remembered and returned to all later callers.
fn ensure_mf() -> CoreResult<()> {
    static MF_INIT: OnceLock<Result<(), String>> = OnceLock::new();
    init_thread_com();
    match MF_INIT.get_or_init(|| {
        // SAFETY: `MFStartup` takes only plain integers and has no aliasing rules.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
            .map_err(|err| format!("MFStartup failed: {err}"))
    }) {
        Ok(()) => Ok(()),
        Err(message) => Err(CoreError::Other(message.clone())),
    }
}

/// Initialise COM in the multithreaded apartment for the calling thread.
fn init_thread_com() {
    // SAFETY: no pointers involved. Failure codes (e.g. RPC_E_CHANGED_MODE for a
    // thread already in an STA, or RPC_E_TOO_LATE from the MTA after an STA on
    // the same thread) do not prevent using the free-threaded MF/DS objects.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
}

/// Wrapper asserting that a contained COM interface may be moved across threads.
///
/// Media Foundation media sources / source readers and DirectShow KsProxy
/// filters are free-threaded interfaces created and used in the multithreaded
/// apartment. `WindowsDevice` only touches them via `&mut self`, and the capture
/// worker shares the source reader with `stop()` only for the documented pair of
/// a blocking `ReadSample` and an interrupting `Flush` (which Media Foundation
/// explicitly supports). `windows`-rs interface wrappers are `!Send` by default,
/// so the property is asserted here rather than storing raw pointers.
struct SendCom<T>(T);

// SAFETY: see the type-level comment; `T` is always a free-threaded COM interface
// created and used from the MTA.
unsafe impl<T> Send for SendCom<T> {}
unsafe impl<T> Sync for SendCom<T> {}

// ---------------------------------------------------------------------------
// Error mapping
// ---------------------------------------------------------------------------

fn hresult_raw(code: HRESULT) -> u32 {
    code.0 as u32
}

fn is_busy_hresult(code: HRESULT) -> bool {
    matches!(
        hresult_raw(code),
        VFW_E_ALREADY_CONNECTED
            | VFW_E_NOT_STOPPED
            | HRESULT_ERROR_SHARING_VIOLATION
            | HRESULT_ERROR_BUSY
            | HRESULT_ERROR_DEVICE_IN_USE
    )
}

fn map_open_error(id: &str, err: windows::core::Error) -> CoreError {
    let code = err.code();
    let raw = hresult_raw(code);
    if code == E_ACCESSDENIED || raw == HRESULT_ERROR_ACCESS_DENIED {
        CoreError::PermissionDenied(format!(
            "cannot open MSMF camera '{id}': {err} (check Windows camera privacy settings)"
        ))
    } else if code == MF_E_NOT_FOUND
        || raw == HRESULT_ERROR_FILE_NOT_FOUND
        || raw == HRESULT_ERROR_DEVICE_NOT_CONNECTED
    {
        CoreError::DeviceNotFound(format!("MSMF camera '{id}': {err}"))
    } else if is_busy_hresult(code) {
        CoreError::Busy(format!("MSMF camera '{id}' is busy: {err}"))
    } else {
        CoreError::Other(format!("cannot open MSMF camera '{id}': {err}"))
    }
}

fn map_configure_error(err: &windows::core::Error, width: u32, height: u32, fps: f32) -> CoreError {
    let code = err.code();
    if code == MF_E_INVALIDMEDIATYPE || code == E_INVALIDARG || code == MF_E_INVALIDSTREAMNUMBER {
        CoreError::InvalidArgument(format!(
            "MSMF camera does not support {width}x{height} @ {fps:.2} fps NV12: {err}"
        ))
    } else if code == E_ACCESSDENIED {
        CoreError::PermissionDenied(format!(
            "MSMF camera access denied while configuring {width}x{height}: {err}"
        ))
    } else if is_busy_hresult(code) {
        CoreError::Busy(format!("MSMF camera is busy while configuring: {err}"))
    } else {
        CoreError::Other(format!(
            "MSMF SetCurrentMediaType({width}x{height} @ {fps:.2} fps) failed: {err}"
        ))
    }
}

// ---------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------

/// Media Foundation camera backend (`"msmf"`).
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    pub fn new() -> Self {
        Self
    }

    /// List capture formats of a device by opening it. Convenience wrapper
    /// around [`CameraBackend::open`] + [`CameraDevice::formats`].
    pub fn formats_for(&self, id: &str) -> CoreResult<Vec<VideoFormat>> {
        self.open(id)?.formats()
    }
}

impl CameraBackend for WindowsBackend {
    fn name(&self) -> &'static str {
        BACKEND
    }

    fn enumerate(&self) -> CoreResult<Vec<CameraInfo>> {
        ensure_mf()?;
        let activates = enumerate_activates()?;
        let mut cameras = Vec::with_capacity(activates.len());
        for activate in &activates {
            let Some(id) =
                attribute_string(activate, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)
            else {
                tracing::debug!("skipping MSMF video device without a symbolic link");
                continue;
            };
            if id.is_empty() {
                continue;
            }
            let name = attribute_string(activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| id.clone());
            // vendor_id/product_id/serial are not reliably available from the
            // device-source attributes; leave them as None.
            cameras.push(CameraInfo::new(id, name, BACKEND));
        }
        Ok(cameras)
    }

    fn open(&self, id: &str) -> CoreResult<Box<dyn CameraDevice>> {
        Ok(Box::new(WindowsDevice::open(id)?))
    }
}

/// Enumerate video capture device activations (requires [`ensure_mf`]).
fn enumerate_activates() -> CoreResult<Vec<IMFActivate>> {
    // SAFETY: all out-pointers are valid for the duration of their calls; the
    // array returned by MFEnumDeviceSources is released with CoTaskMemFree after
    // cloning (AddRef) the entries we keep.
    unsafe {
        let mut attributes: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attributes, 1)
            .map_err(|err| CoreError::Other(format!("MFCreateAttributes failed: {err}")))?;
        let attributes = attributes
            .ok_or_else(|| CoreError::Other("MFCreateAttributes returned null".into()))?;
        attributes
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .map_err(|err| {
                CoreError::Other(format!("cannot initialise MSMF device enumeration: {err}"))
            })?;

        let mut array: *mut Option<IMFActivate> = ptr::null_mut();
        let mut count: u32 = 0;
        MFEnumDeviceSources(&attributes, &mut array, &mut count)
            .map_err(|err| CoreError::Other(format!("MFEnumDeviceSources failed: {err}")))?;

        if array.is_null() || count == 0 {
            if !array.is_null() {
                CoTaskMemFree(Some(array as *const c_void));
            }
            return Ok(Vec::new());
        }
        let entries = std::slice::from_raw_parts(array, count as usize);
        let activates: Vec<IMFActivate> = entries.iter().filter_map(|entry| entry.clone()).collect();
        CoTaskMemFree(Some(array as *const c_void));
        Ok(activates)
    }
}

/// Read a UTF-16 string attribute (e.g. an `IMFActivate` device property).
fn attribute_string(attributes: &IMFAttributes, key: &GUID) -> Option<String> {
    // SAFETY: `attributes` is a live COM interface; `buf` lives across GetString.
    unsafe {
        let len = attributes.GetStringLength(key).ok()? as usize;
        if len == 0 {
            return Some(String::new());
        }
        // One extra unit for the NUL terminator (whether GetStringLength counts it
        // or not); `utf16_to_string` stops at the first NUL either way.
        let mut buf = vec![0u16; len + 1];
        let mut written: u32 = 0;
        attributes
            .GetString(key, &mut buf, Some(&mut written))
            .ok()?;
        let used = (written as usize).min(buf.len());
        Some(utf16_to_string(&buf[..used]))
    }
}

// ---------------------------------------------------------------------------
// Device
// ---------------------------------------------------------------------------

/// An open Media Foundation camera device.
pub struct WindowsDevice {
    info: CameraInfo,
    /// The activation that created `source`; kept alive so its `ShutdownObject`
    /// can be called on drop.
    activate: SendCom<IMFActivate>,
    source: SendCom<IMFMediaSource>,
    /// Created in `open`; stays alive for the device lifetime (the worker thread
    /// holds a clone of the `Arc` while streaming).
    reader: Option<Arc<SendCom<IMFSourceReader>>>,
    current: Option<StreamFormat>,
    streaming: Option<Streaming>,
    /// DirectShow control interfaces, probed lazily on first use.
    controls: Option<SendCom<DsControls>>,
    controls_probed: bool,
}

struct Streaming {
    handle: JoinHandle<()>,
    stop: Arc<AtomicBool>,
    /// Kept here so `stop()` can call `Flush` to unblock the worker's `ReadSample`.
    reader: Arc<SendCom<IMFSourceReader>>,
}

impl WindowsDevice {
    fn open(id: &str) -> CoreResult<Self> {
        ensure_mf()?;
        let activates = enumerate_activates()?;

        let mut matched: Option<IMFActivate> = None;
        for activate in &activates {
            let link =
                attribute_string(activate, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK);
            if link.as_deref() == Some(id) {
                matched = Some(activate.clone());
                break;
            }
        }
        let activate = matched
            .ok_or_else(|| CoreError::DeviceNotFound(format!("MSMF camera '{id}'")))?;
        let name = attribute_string(&activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| id.to_string());
        let info = CameraInfo::new(id, name, BACKEND);

        // SAFETY: `activate` is a live IMFActivate from MFEnumDeviceSources; the
        // returned IMFMediaSource is owned by us until ShutdownObject on drop.
        let source: IMFMediaSource =
            unsafe { activate.ActivateObject() }.map_err(|err| map_open_error(id, err))?;

        let reader = match create_reader(&source) {
            Ok(reader) => reader,
            Err(err) => {
                // SAFETY: `activate`/`source` are live; shutting down releases the device.
                unsafe {
                    let _ = activate.ShutdownObject();
                    let _ = source.Shutdown();
                }
                return Err(err);
            }
        };

        Ok(Self {
            info,
            activate: SendCom(activate),
            source: SendCom(source),
            reader: Some(Arc::new(SendCom(reader))),
            current: None,
            streaming: None,
            controls: None,
            controls_probed: false,
        })
    }

    fn source_reader(&self) -> Option<&Arc<SendCom<IMFSourceReader>>> {
        self.reader.as_ref()
    }

    fn is_streaming(&self) -> bool {
        self.streaming
            .as_ref()
            .is_some_and(|streaming| !streaming.handle.is_finished())
    }

    /// Probe DirectShow controls once, lazily. Failures are remembered and leave
    /// `controls` as `None` (no hardware controls).
    fn probe_controls(&mut self) {
        if self.controls_probed {
            return;
        }
        self.controls_probed = true;
        ensure_mf().ok();
        init_thread_com();
        // SAFETY: `open_dshow_controls` only creates COM objects in this MTA and
        // does not build a capture graph.
        let ds = unsafe { open_dshow_controls(&self.info.id, &self.info.name) };
        if ds.is_some() {
            self.controls = ds.map(SendCom);
        } else {
            tracing::debug!(camera_id = %self.info.id, "no DirectShow controls available for MSMF camera");
        }
    }
}

impl Drop for WindowsDevice {
    fn drop(&mut self) {
        let _ = self.stop();
        // Release the source reader before shutting the media source down.
        self.reader = None;
        // SAFETY: `activate` is the live IMFActivate that created `source`.
        // ShutdownObject shuts down the activated media source; if it fails (or
        // the activate does not own the object any more) shut the source down
        // directly. The interfaces are released when the fields drop.
        unsafe {
            if self.activate.0.ShutdownObject().is_err() {
                let _ = self.source.0.Shutdown();
            }
        }
    }
}

impl CameraDevice for WindowsDevice {
    fn info(&self) -> &CameraInfo {
        &self.info
    }

    fn formats(&mut self) -> CoreResult<Vec<VideoFormat>> {
        let reader = self
            .source_reader()
            .ok_or_else(|| CoreError::Other("MSMF source reader is not available".into()))?;
        Ok(enumerate_formats(&reader.0))
    }

    fn configure(&mut self, width: u32, height: u32, fps: f32) -> CoreResult<StreamFormat> {
        if self.is_streaming() {
            return Err(CoreError::Busy(
                "cannot reconfigure while streaming; call stop() first".into(),
            ));
        }
        let reader = self
            .source_reader()
            .ok_or_else(|| CoreError::Other("MSMF source reader is not available".into()))?
            .clone();
        let format = apply_format(&reader.0, width, height, fps)?;
        self.current = Some(format.clone());
        tracing::debug!(
            camera_id = %self.info.id,
            width = format.width,
            height = format.height,
            fps = format.fps,
            "MSMF capture configured"
        );
        Ok(format)
    }

    fn current_format(&self) -> Option<StreamFormat> {
        self.current.clone()
    }

    fn start(&mut self, sink: FrameSink) -> CoreResult<()> {
        if let Some(streaming) = &self.streaming {
            if !streaming.handle.is_finished() {
                return Err(CoreError::Busy("camera is already streaming".into()));
            }
            self.stop()?;
        }
        let requested = self.current.clone().ok_or_else(|| {
            CoreError::InvalidArgument("no format configured; call configure() first".into())
        })?;
        let reader = self
            .source_reader()
            .ok_or_else(|| CoreError::Other("MSMF source reader is not available".into()))?
            .clone();

        // (Re-)apply the output media type before every start. Besides making
        // start() self-contained this re-arms the stream after a previous stop()
        // flushed the reader.
        let format = apply_format(&reader.0, requested.width, requested.height, requested.fps)?;
        self.current = Some(format.clone());

        let stop = Arc::new(AtomicBool::new(false));
        let worker_reader = Arc::clone(&reader);
        let worker_stop = Arc::clone(&stop);
        let camera_id = self.info.id.clone();
        let handle = thread::Builder::new()
            .name("om-msmf-capture".into())
            .spawn(move || capture_loop(camera_id, worker_reader, sink, worker_stop, format))
            .map_err(|err| CoreError::Other(format!("failed to spawn MSMF capture thread: {err}")))?;
        self.streaming = Some(Streaming {
            handle,
            stop,
            reader,
        });
        tracing::debug!(camera_id = %self.info.id, "MSMF capture started");
        Ok(())
    }

    fn stop(&mut self) -> CoreResult<()> {
        let Some(streaming) = self.streaming.take() else {
            return Ok(());
        };
        streaming.stop.store(true, Ordering::SeqCst);
        // `Flush` is Media Foundation's documented way to unblock a worker that
        // is waiting inside `ReadSample`; the stop flag makes it exit the loop.
        let flush = unsafe { streaming.reader.0.Flush(STREAM) };
        if let Err(err) = &flush {
            tracing::debug!(camera_id = %self.info.id, error = %err, "IMFSourceReader::Flush failed during stop");
        }
        let _ = streaming.handle.join();
        tracing::debug!(camera_id = %self.info.id, "MSMF capture stopped");
        Ok(())
    }

    fn controls(&mut self) -> CoreResult<Vec<Control>> {
        self.probe_controls();
        Ok(self
            .controls
            .as_ref()
            .map(|controls| controls.0.controls())
            .unwrap_or_default())
    }

    fn get_control(&mut self, id: &str) -> CoreResult<ControlValue> {
        self.probe_controls();
        let Some(controls) = self.controls.as_ref() else {
            return Err(CoreError::NotSupported(format!("MSMF control '{id}'")));
        };
        controls.0.get(id)
    }

    fn set_control(&mut self, id: &str, value: &ControlValue) -> CoreResult<()> {
        self.probe_controls();
        let Some(controls) = self.controls.as_ref() else {
            return Err(CoreError::NotSupported(format!("MSMF control '{id}'")));
        };
        controls.0.set(id, value)
    }
}

// ---------------------------------------------------------------------------
// Source reader, format enumeration and configuration
// ---------------------------------------------------------------------------

/// Create the `IMFSourceReader` for an activated media source with video
/// processing enabled, so the reader can decode MJPEG and convert/scale to NV12.
fn create_reader(source: &IMFMediaSource) -> CoreResult<IMFSourceReader> {
    // SAFETY: `source` is live; `attributes` outlives the creation call.
    unsafe {
        let mut attributes: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attributes, 2)
            .map_err(|err| CoreError::Other(format!("MFCreateAttributes failed: {err}")))?;
        if let Some(attributes) = &attributes {
            // Both the legacy and the modern attribute are set; modern Windows
            // prefers advanced video processing, the legacy one is a harmless
            // fallback for older runtimes.
            attributes
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .map_err(|err| {
                    CoreError::Other(format!("cannot enable MSMF video processing: {err}"))
                })?;
            attributes
                .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
                .map_err(|err| {
                    CoreError::Other(format!("cannot enable MSMF advanced video processing: {err}"))
                })?;
        }
        MFCreateSourceReaderFromMediaSource(source, attributes.as_ref()).map_err(|err| {
            map_open_error("<source reader>", err)
        })
    }
}

/// Native video subtypes that we can turn into NV12 through Media Foundation.
///
/// MJPEG is decoded by the MJPEG decoder MFT; NV12/YUY2/UYVY/RGB are converted
/// by the video processor MFT when the native type is not already NV12.
fn is_convertible_subtype(subtype: &GUID) -> bool {
    [
        MFVideoFormat_MJPG,
        MFVideoFormat_NV12,
        MFVideoFormat_YUY2,
        MFVideoFormat_UYVY,
        MFVideoFormat_RGB32,
        MFVideoFormat_RGB24,
    ]
    .contains(subtype)
}

/// Enumerate the native video media types of stream 0 and fold them into
/// [`VideoFormat`]s (one entry per resolution, reporting NV12 because that is
/// what [`apply_format`] asks Media Foundation to deliver).
///
/// Frame rates are merged per resolution: `min_fps` is the lowest rate seen and
/// `max_fps` the highest (a type without a usable rate is treated as
/// [`DEFAULT_FPS`]). Formats are sorted by ascending pixel count.
fn enumerate_formats(reader: &IMFSourceReader) -> Vec<VideoFormat> {
    // (width, height) -> (min_fps, max_fps)
    let mut merged: BTreeMap<(u32, u32), (f32, f32)> = BTreeMap::new();
    for index in 0..MAX_NATIVE_TYPES {
        // SAFETY: `reader` is live; the loop stops when MF reports no more types.
        let media_type = match unsafe { reader.GetNativeMediaType(STREAM, index) } {
            Ok(media_type) => media_type,
            Err(err) => {
                let code = err.code();
                if code != MF_E_NO_MORE_TYPES && code != MF_E_INVALIDSTREAMNUMBER {
                    tracing::debug!(index, error = %err, "GetNativeMediaType stopped early");
                }
                break;
            }
        };
        // SAFETY: attribute getters on a live IMFMediaType; missing attributes
        // are reported as errors and the type is skipped.
        let Ok(size_attr) = (unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) }) else {
            continue;
        };
        let (width, height) = frame_size_from_packed(size_attr);
        // NV12 output requires even dimensions; odd native sizes are not usable.
        if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
            continue;
        }
        let Ok(subtype) = (unsafe { media_type.GetGUID(&MF_MT_SUBTYPE) }) else {
            continue;
        };
        if !is_convertible_subtype(&subtype) {
            continue;
        }
        let fps = unsafe { media_type.GetUINT64(&MF_MT_FRAME_RATE) }
            .ok()
            .and_then(fps_from_packed)
            .unwrap_or(DEFAULT_FPS);
        let entry = merged.entry((width, height)).or_insert((fps, fps));
        entry.0 = entry.0.min(fps);
        entry.1 = entry.1.max(fps);
    }

    let mut formats: Vec<VideoFormat> = merged
        .into_iter()
        .map(|((width, height), (min_fps, max_fps))| VideoFormat {
            width,
            height,
            pixel_format: PixelFormat::Nv12,
            min_fps,
            max_fps,
        })
        .collect();
    formats.sort_by_key(|f| (f.width.saturating_mul(f.height), f.width, f.height));
    formats
}

/// Configure the source reader to deliver NV12 at the requested size and rate.
///
/// The reader was created with video processing enabled, so Media Foundation
/// inserts the MJPEG decoder and the video processor MFT as needed. The request
/// is first made with an explicit frame rate; if the device/pipeline rejects
/// that (e.g. an unsupported rate), it is retried without a frame rate so the
/// pipeline negotiates its native rate. The returned [`StreamFormat`] reflects
/// what Media Foundation actually selected (read back via `GetCurrentMediaType`).
fn apply_format(
    reader: &IMFSourceReader,
    width: u32,
    height: u32,
    fps: f32,
) -> CoreResult<StreamFormat> {
    if width == 0 || height == 0 {
        return Err(CoreError::InvalidArgument(format!(
            "invalid MSMF frame size {width}x{height}"
        )));
    }
    if width % 2 != 0 || height % 2 != 0 {
        return Err(CoreError::InvalidArgument(format!(
            "MSMF NV12 output requires non-zero even dimensions, got {width}x{height}"
        )));
    }
    let requested_fps = if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        DEFAULT_FPS
    };

    // SAFETY: every interface is live; the media type is fully initialised before
    // it is handed to SetCurrentMediaType.
    unsafe {
        let set = |with_fps: bool| -> windows::core::Result<()> {
            let media_type = MFCreateMediaType()?;
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            media_type.SetUINT64(&MF_MT_FRAME_SIZE, frame_size_to_packed(width, height))?;
            media_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_pair(1, 1))?;
            media_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            if with_fps {
                media_type.SetUINT64(&MF_MT_FRAME_RATE, frame_rate_to_packed(requested_fps))?;
            }
            reader.SetCurrentMediaType(STREAM, None, &media_type)
        };

        if let Err(first_err) = set(true) {
            tracing::debug!(
                width,
                height,
                fps = requested_fps,
                error = %first_err,
                "MSMF rejected NV12 with an explicit frame rate; retrying without one"
            );
            if let Err(err) = set(false) {
                return Err(map_configure_error(&err, width, height, requested_fps));
            }
        }

        let mut format = StreamFormat {
            width,
            height,
            pixel_format: PixelFormat::Nv12,
            fps: requested_fps,
        };
        if let Ok(current) = reader.GetCurrentMediaType(STREAM) {
            if let Ok(size) = current.GetUINT64(&MF_MT_FRAME_SIZE) {
                let (w, h) = frame_size_from_packed(size);
                if w > 0 && h > 0 {
                    format.width = w;
                    format.height = h;
                }
            }
            if let Ok(rate) = current.GetUINT64(&MF_MT_FRAME_RATE) {
                if let Some(actual) = fps_from_packed(rate) {
                    format.fps = actual;
                }
            }
        }
        Ok(format)
    }
}

// ---------------------------------------------------------------------------
// Capture worker
// ---------------------------------------------------------------------------

/// Monotonic fallback clock in nanoseconds (process-relative; `std::time::Instant`
/// uses `QueryPerformanceCounter` on Windows).
fn monotonic_now_ns() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed();
    elapsed.as_nanos().min(u128::from(u64::MAX)) as u64
}

/// Default row stride of the reader's current NV12 output type.
fn current_nv12_pitch(reader: &IMFSourceReader, width: u32) -> usize {
    // SAFETY: attribute getters on live objects; errors fall back to tight rows.
    unsafe {
        let Ok(media_type) = reader.GetCurrentMediaType(STREAM) else {
            return width as usize;
        };
        let stride = media_type
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|value| value as i32)
            .unwrap_or(0);
        nv12_pitch(width, stride)
    }
}

/// Copy one NV12 sample into a tightly packed buffer.
///
/// Prefers the 2D path (`IMF2DBuffer::Lock2D`) for strided buffers and otherwise
/// copies from the contiguous buffer, honouring `pitch`.
///
/// # Safety
/// `sample` must be a live `IMFSample` holding a single NV12 buffer matching
/// `width`x`height`.
unsafe fn copy_nv12_sample(
    sample: &IMFSample,
    width: u32,
    height: u32,
    pitch: usize,
) -> Result<Vec<u8>, String> {
    let expected = nv12_size(width, height);
    let buffer: IMFMediaBuffer = sample
        .GetBufferByIndex(0)
        .map_err(|err| format!("sample has no media buffer: {err}"))?;

    // Strided (2D) NV12 buffers: copy row by row with the real pitch.
    if let Ok(buffer_2d) = buffer.cast::<IMF2DBuffer>() {
        if let Ok(contiguous) = buffer_2d.IsContiguousFormat() {
            if !contiguous.as_bool() {
                return copy_nv12_2d(&buffer_2d, width, height);
            }
        }
    }

    // Contiguous buffer: copy rows honouring the stride of the media type.
    let mut data: *mut u8 = ptr::null_mut();
    let mut length: u32 = 0;
    buffer
        .Lock(&mut data, None, Some(&mut length))
        .map_err(|err| format!("IMFMediaBuffer::Lock failed: {err}"))?;
    let copied = (|| {
        if data.is_null() {
            return Err("media buffer returned a null pointer".to_string());
        }
        let len = length as usize;
        if len < expected {
            return Err(format!(
                "NV12 buffer too small: {len} bytes, need at least {expected}"
            ));
        }
        // SAFETY: Lock guarantees at least `length` readable bytes at `data`
        // until Unlock (called right below, on every path).
        let slice = std::slice::from_raw_parts(data, len);
        pack_nv12(slice, width, height, pitch).ok_or_else(|| {
            format!("cannot repack NV12 buffer ({len} bytes, pitch {pitch})")
        })
    })();
    let _ = buffer.Unlock();
    copied
}

/// Copy an NV12 2D buffer (possibly with padding and a negative/bottom-up pitch)
/// into a tightly packed buffer of `width`x`height`.
///
/// # Safety
/// `buffer` must be a live `IMF2DBuffer` holding NV12 data for `width`x`height`.
unsafe fn copy_nv12_2d(
    buffer: &IMF2DBuffer,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    let w = width as usize;
    let h = height as usize;
    let mut scanline0: *mut u8 = ptr::null_mut();
    let mut pitch: i32 = 0;
    buffer
        .Lock2D(&mut scanline0, &mut pitch)
        .map_err(|err| format!("IMF2DBuffer::Lock2D failed: {err}"))?;
    let result = (|| {
        if scanline0.is_null() {
            return Err("Lock2D returned a null scanline".to_string());
        }
        let pitch = pitch as isize;
        if pitch.unsigned_abs() < w {
            return Err(format!(
                "NV12 2D pitch {pitch} is smaller than the row width {w}"
            ));
        }
        let total_rows = h + h / 2;
        let mut out = Vec::with_capacity(nv12_size(width, height));
        for row in 0..total_rows {
            // SAFETY: Lock2D guarantees `total_rows` rows of at least `w` bytes at
            // `scanline0 + row * pitch` until Unlock2D (called below on all paths).
            let row_start = scanline0.offset(row as isize * pitch);
            out.extend_from_slice(std::slice::from_raw_parts(row_start, w));
        }
        Ok(out)
    })();
    let _ = buffer.Unlock2D();
    result
}

/// Capture worker: blocks in `ReadSample`, copies samples into NV12 [`Frame`]s
/// and pushes them into `sink`. Exits when `stop` is set, the sink disconnects,
/// or the stream reports an error / end of stream.
fn capture_loop(
    camera_id: String,
    reader: Arc<SendCom<IMFSourceReader>>,
    sink: FrameSink,
    stop: Arc<AtomicBool>,
    format: StreamFormat,
) {
    // COM is per-thread: initialise the worker thread before calling into MF.
    init_thread_com();
    let reader = &reader.0;
    let width = format.width;
    let height = format.height;
    let expected = nv12_size(width, height);
    let pitch = current_nv12_pitch(reader, width);
    let mut seq: u64 = 0;
    tracing::debug!(camera_id = %camera_id, width, height, pitch, "MSMF capture worker started");

    while !stop.load(Ordering::Acquire) {
        let mut actual_stream: u32 = 0;
        let mut flags: u32 = 0;
        let mut timestamp_100ns: i64 = 0;
        let mut sample: Option<IMFSample> = None;

        // SAFETY: `reader` is live; all out-pointers are valid for the call. A
        // blocking ReadSample returns when a sample/flag arrives, on error, or
        // when stop() calls Flush().
        let read = unsafe {
            reader.ReadSample(
                STREAM,
                0,
                Some(&mut actual_stream),
                Some(&mut flags),
                Some(&mut timestamp_100ns),
                Some(&mut sample),
            )
        };
        if let Err(err) = read {
            if stop.load(Ordering::Acquire) {
                break; // woken up by Flush() during stop()
            }
            tracing::warn!(camera_id = %camera_id, error = %err, "MSMF ReadSample failed; stopping capture");
            stop.store(true, Ordering::SeqCst);
            break;
        }
        if stop.load(Ordering::Acquire) {
            break;
        }

        let end_of_stream = flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0;
        let error_flag = flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0;
        let type_changed = flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0;
        let stream_tick = flags & MF_SOURCE_READERF_STREAMTICK.0 as u32 != 0;

        if type_changed {
            // We only ever select NV12 for this stream; a type change at runtime
            // is unexpected. Keep using the configured dimensions and log it.
            tracing::debug!(camera_id = %camera_id, "MSMF reported a media type change while streaming");
        }
        if error_flag {
            tracing::warn!(
                camera_id = %camera_id,
                flags = format_args!("0x{flags:08x}"),
                "MSMF stream reported an error; stopping capture"
            );
            stop.store(true, Ordering::SeqCst);
            break;
        }
        if end_of_stream {
            tracing::debug!(camera_id = %camera_id, "MSMF reported end of stream");
            stop.store(true, Ordering::SeqCst);
            break;
        }
        let Some(sample) = sample else {
            // STREAMTICK: a stream tick without a sample (stream gap) - just wait
            // for the next sample. A null sample without flags is also ignored
            // rather than treated as an error.
            let _ = stream_tick;
            continue;
        };

        // SAFETY: `sample` comes from our NV12-configured reader on stream 0.
        let data = match unsafe { copy_nv12_sample(&sample, width, height, pitch) } {
            Ok(data) => data,
            Err(message) => {
                tracing::warn!(camera_id = %camera_id, error = %message, "discarding MSMF sample");
                continue;
            }
        };
        debug_assert_eq!(data.len(), expected);

        // Sample times are in 100 ns units; fall back to a monotonic clock when
        // the source does not provide one.
        let timestamp_ns = if timestamp_100ns > 0 {
            (timestamp_100ns as u64).saturating_mul(100)
        } else {
            monotonic_now_ns()
        };
        let frame = Frame::new(
            camera_id.clone(),
            seq,
            timestamp_ns,
            width,
            height,
            PixelFormat::Nv12,
            Bytes::from(data),
        );
        seq = seq.wrapping_add(1);
        match sink.try_send(frame) {
            Ok(()) => {}
            // Receiver is behind: drop this frame (same policy as the other backends).
            Err(crossbeam_channel::TrySendError::Full(_)) => {}
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                stop.store(true, Ordering::SeqCst);
                break;
            }
        }
    }
    tracing::debug!(camera_id = %camera_id, frames = seq, "MSMF capture worker stopped");
}

// ---------------------------------------------------------------------------
// Hardware controls via DirectShow (IAMVideoProcAmp / IAMCameraControl)
// ---------------------------------------------------------------------------
//
// Generic UVC processing-unit / camera-terminal controls are most reliably
// reachable on Windows through the KS proxy filter's DirectShow interfaces.
// The Media Foundation route (IKsControl on the media source) is the planned
// long-term replacement; this implementation uses the DirectShow fallback.
//
// Caveats (documented, not runtime-verified here):
// * Only the matching DirectShow video-input filter is instantiated; no pins
//   are connected and no capture graph is built. On most drivers the KS proxy
//   filter only acquires the device when its pins become active, so KSPROPERTY
//   requests travel to the driver while Media Foundation streams. Some drivers
//   may open the device exclusively at filter creation; in that case creating
//   the filter fails while streaming and we simply report no controls.
// * Controls are probed lazily (first `controls()`/`get_control()`/`set_control()`
//   call) and only integer properties are exposed; auto-mode toggles
//   (`*_AUTO` control ids) are not implemented yet. Writing a property uses the
//   Manual flag, which switches auto-capable properties (exposure, white
//   balance, focus) to manual mode.

#[derive(Clone, Copy, Debug)]
enum ControlTarget {
    VideoProcAmp(VideoProcAmpProperty),
    CameraControl(CameraControlProperty),
}

struct VpaSpec {
    prop: VideoProcAmpProperty,
    id: &'static str,
    label: &'static str,
    group: &'static str,
}

/// VideoProcAmp (UVC processing unit) properties mapped to canonical control ids.
///
/// `VideoProcAmp_ColorEnable` (0/1) is skipped: the control table is integer-only
/// and om-core has no canonical boolean id for it.
const VPA_SPECS: &[VpaSpec] = &[
    VpaSpec { prop: VideoProcAmp_Brightness, id: ids::BRIGHTNESS, label: "Brightness", group: groups::IMAGE },
    VpaSpec { prop: VideoProcAmp_Contrast, id: ids::CONTRAST, label: "Contrast", group: groups::IMAGE },
    VpaSpec { prop: VideoProcAmp_Hue, id: ids::HUE, label: "Hue", group: groups::IMAGE },
    VpaSpec { prop: VideoProcAmp_Saturation, id: ids::SATURATION, label: "Saturation", group: groups::IMAGE },
    VpaSpec { prop: VideoProcAmp_Sharpness, id: ids::SHARPNESS, label: "Sharpness", group: groups::IMAGE },
    VpaSpec { prop: VideoProcAmp_Gamma, id: ids::GAMMA, label: "Gamma", group: groups::IMAGE },
    VpaSpec { prop: VideoProcAmp_WhiteBalance, id: ids::WHITE_BALANCE_TEMPERATURE, label: "White Balance Temperature", group: groups::WHITE_BALANCE },
    VpaSpec { prop: VideoProcAmp_BacklightCompensation, id: ids::BACKLIGHT_COMPENSATION, label: "Backlight Compensation", group: groups::IMAGE },
    VpaSpec { prop: VideoProcAmp_Gain, id: ids::GAIN, label: "Gain", group: groups::EXPOSURE },
];

struct CcSpec {
    prop: CameraControlProperty,
    id: &'static str,
    label: &'static str,
    group: &'static str,
}

/// CameraControl (UVC camera terminal) properties mapped to canonical control ids.
///
/// `CameraControl_Iris` and `CameraControl_Roll` have no canonical om-core id and
/// are intentionally not exposed.
const CC_SPECS: &[CcSpec] = &[
    CcSpec { prop: CameraControl_Exposure, id: ids::EXPOSURE_TIME, label: "Exposure", group: groups::EXPOSURE },
    CcSpec { prop: CameraControl_Focus, id: ids::FOCUS, label: "Focus", group: groups::FOCUS },
    CcSpec { prop: CameraControl_Zoom, id: ids::ZOOM, label: "Zoom", group: groups::FOCUS },
    CcSpec { prop: CameraControl_Pan, id: ids::PAN, label: "Pan", group: groups::MISC },
    CcSpec { prop: CameraControl_Tilt, id: ids::TILT, label: "Tilt", group: groups::MISC },
];

struct ControlEntry {
    id: &'static str,
    label: &'static str,
    group: &'static str,
    target: ControlTarget,
    min: i32,
    max: i32,
    step: i32,
    default: i32,
}

/// DirectShow camera filter exposing `IAMVideoProcAmp` / `IAMCameraControl`.
///
/// The filter is kept alive (`_filter`) for as long as the device is open so the
/// interfaces stay valid; dropping `DsControls` releases it.
struct DsControls {
    _filter: IBaseFilter,
    video_proc_amp: Option<IAMVideoProcAmp>,
    camera_control: Option<IAMCameraControl>,
    entries: Vec<ControlEntry>,
}

impl DsControls {
    /// Read a property value. `flags` receives the auto/manual flag, which we do
    /// not expose yet.
    ///
    /// # Safety
    /// The DirectShow interfaces must still be alive (guaranteed by `&self`).
    unsafe fn get_raw(&self, target: ControlTarget) -> Option<i32> {
        let mut value: i32 = 0;
        let mut flags: i32 = 0;
        match target {
            ControlTarget::VideoProcAmp(prop) => {
                self.video_proc_amp
                    .as_ref()?
                    .Get(prop.0, &mut value, &mut flags)
                    .ok()?;
            }
            ControlTarget::CameraControl(prop) => {
                self.camera_control
                    .as_ref()?
                    .Get(prop.0, &mut value, &mut flags)
                    .ok()?;
            }
        }
        Some(value)
    }

    /// Write a property value in manual mode.
    ///
    /// # Safety
    /// The DirectShow interfaces must still be alive (guaranteed by `&self`).
    unsafe fn set_raw(&self, target: ControlTarget, value: i32) -> CoreResult<()> {
        match target {
            ControlTarget::VideoProcAmp(prop) => {
                let vpa = self.video_proc_amp.as_ref().ok_or_else(|| {
                    CoreError::NotSupported("MSMF VideoProcAmp control is not available".into())
                })?;
                vpa.Set(prop.0, value, VideoProcAmp_Flags_Manual.0)
                    .map_err(|err| map_control_error("set", prop.0, &err))
            }
            ControlTarget::CameraControl(prop) => {
                let cc = self.camera_control.as_ref().ok_or_else(|| {
                    CoreError::NotSupported("MSMF CameraControl control is not available".into())
                })?;
                cc.Set(prop.0, value, CameraControl_Flags_Manual.0)
                    .map_err(|err| map_control_error("set", prop.0, &err))
            }
        }
    }

    fn controls(&self) -> Vec<Control> {
        let mut controls = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            // Report the live value, falling back to the default on read failure.
            let current = unsafe { self.get_raw(entry.target) }.unwrap_or(entry.default);
            controls.push(Control::integer(
                entry.id,
                entry.label,
                entry.group,
                ControlSource::Hardware,
                i64::from(entry.min),
                i64::from(entry.max),
                i64::from(entry.step.max(1)),
                i64::from(entry.default),
                i64::from(current),
            ));
        }
        controls
    }

    fn get(&self, id: &str) -> CoreResult<ControlValue> {
        let entry = self.find(id)?;
        let value = unsafe { self.get_raw(entry.target) }
            .ok_or_else(|| CoreError::Io(format!("reading MSMF control '{id}' failed")))?;
        Ok(ControlValue::Int(i64::from(value)))
    }

    fn set(&self, id: &str, value: &ControlValue) -> CoreResult<()> {
        let entry = self.find(id)?;
        let raw = value.as_i64().ok_or_else(|| {
            CoreError::InvalidArgument(format!("control '{id}' expects an integer"))
        })?;
        if raw < i64::from(entry.min) || raw > i64::from(entry.max) {
            return Err(CoreError::InvalidArgument(format!(
                "control '{id}' value {raw} outside {}..={}",
                entry.min, entry.max
            )));
        }
        unsafe { self.set_raw(entry.target, raw as i32)? };
        // Read back: the camera may clamp or quantize the value.
        match unsafe { self.get_raw(entry.target) } {
            Some(read_back) if read_back != raw as i32 => {
                tracing::debug!(
                    control = id,
                    requested = raw,
                    actual = read_back,
                    "MSMF control was adjusted by the camera"
                );
            }
            None => tracing::debug!(control = id, "MSMF control read-back failed after set"),
            _ => {}
        }
        Ok(())
    }

    fn find(&self, id: &str) -> CoreResult<&ControlEntry> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| CoreError::NotSupported(format!("MSMF control '{id}'")))
    }
}

fn map_control_error(action: &str, property: i32, err: &windows::core::Error) -> CoreError {
    if err.code() == E_ACCESSDENIED {
        CoreError::PermissionDenied(format!(
            "cannot {action} DirectShow control {property}: {err}"
        ))
    } else if is_busy_hresult(err.code()) {
        CoreError::Busy(format!(
            "cannot {action} DirectShow control {property}: {err}"
        ))
    } else {
        CoreError::Other(format!(
            "cannot {action} DirectShow control {property}: {err}"
        ))
    }
}

/// Query `IAMVideoProcAmp::GetRange` / `Get` for one property. Returns `None`
/// when the property is unsupported (`GetRange` fails, reports no capability
/// flags, or `Get` fails).
///
/// # Safety
/// `vpa` must be a live `IAMVideoProcAmp`.
unsafe fn probe_vpa(vpa: &IAMVideoProcAmp, prop: VideoProcAmpProperty) -> Option<(i32, i32, i32, i32)> {
    let mut min: i32 = 0;
    let mut max: i32 = 0;
    let mut step: i32 = 0;
    let mut default: i32 = 0;
    let mut caps: i32 = 0;
    vpa.GetRange(prop.0, &mut min, &mut max, &mut step, &mut default, &mut caps)
        .ok()?;
    if caps == 0 || max < min {
        return None;
    }
    let mut value: i32 = 0;
    let mut flags: i32 = 0;
    vpa.Get(prop.0, &mut value, &mut flags).ok()?;
    Some((min, max, step, default))
}

/// Query `IAMCameraControl::GetRange` / `Get` for one property.
///
/// # Safety
/// `cc` must be a live `IAMCameraControl`.
unsafe fn probe_cc(
    cc: &IAMCameraControl,
    prop: CameraControlProperty,
) -> Option<(i32, i32, i32, i32)> {
    let mut min: i32 = 0;
    let mut max: i32 = 0;
    let mut step: i32 = 0;
    let mut default: i32 = 0;
    let mut caps: i32 = 0;
    cc.GetRange(prop.0, &mut min, &mut max, &mut step, &mut default, &mut caps)
        .ok()?;
    if caps == 0 || max < min {
        return None;
    }
    let mut value: i32 = 0;
    let mut flags: i32 = 0;
    cc.Get(prop.0, &mut value, &mut flags).ok()?;
    Some((min, max, step, default))
}

/// Probe the control interfaces of a DirectShow filter and build the registry.
///
/// # Safety
/// `filter` must be a live DirectShow filter; the returned value keeps it alive.
unsafe fn controls_from_filter(filter: IBaseFilter) -> Option<DsControls> {
    let video_proc_amp: Option<IAMVideoProcAmp> = filter.cast().ok();
    let camera_control: Option<IAMCameraControl> = filter.cast().ok();
    if video_proc_amp.is_none() && camera_control.is_none() {
        return None;
    }
    let mut entries = Vec::new();
    if let Some(vpa) = &video_proc_amp {
        for spec in VPA_SPECS {
            if let Some((min, max, step, default)) = probe_vpa(vpa, spec.prop) {
                entries.push(ControlEntry {
                    id: spec.id,
                    label: spec.label,
                    group: spec.group,
                    target: ControlTarget::VideoProcAmp(spec.prop),
                    min,
                    max,
                    step,
                    default,
                });
            }
        }
    }
    if let Some(cc) = &camera_control {
        for spec in CC_SPECS {
            if let Some((min, max, step, default)) = probe_cc(cc, spec.prop) {
                entries.push(ControlEntry {
                    id: spec.id,
                    label: spec.label,
                    group: spec.group,
                    target: ControlTarget::CameraControl(spec.prop),
                    min,
                    max,
                    step,
                    default,
                });
            }
        }
    }
    tracing::debug!(controls = entries.len(), "DirectShow controls probed");
    Some(DsControls {
        _filter: filter,
        video_proc_amp,
        camera_control,
        entries,
    })
}

/// Read the moniker's display name (e.g. `@device:pnp:\\?\usb#vid_...#...`) and
/// free the COM-allocated buffer.
///
/// # Safety
/// `moniker` must be a live `IMoniker`.
unsafe fn moniker_display_name(moniker: &IMoniker) -> Option<String> {
    let name = moniker.GetDisplayName(None, None).ok()?;
    let text = if name.is_null() {
        None
    } else {
        name.to_string().ok()
    };
    CoTaskMemFree(Some(name.0 as *const c_void));
    text
}

/// Read the `FriendlyName` property from a device moniker's property bag.
///
/// # Safety
/// `moniker` must be a live `IMoniker`.
unsafe fn moniker_friendly_name(moniker: &IMoniker) -> Option<String> {
    let bag: windows::core::Result<IPropertyBag> =
        moniker.BindToStorage(None::<&IBindCtx>, None::<&IMoniker>);
    let bag = bag.ok()?;
    let mut variant: VARIANT = VariantInit();
    let name = if bag.Read(w!("FriendlyName"), &mut variant, None).is_ok() {
        let vt = variant.Anonymous.Anonymous.vt;
        if vt == VT_BSTR {
            let bstr = &variant.Anonymous.Anonymous.Anonymous.bstrVal;
            Some(String::from_utf16_lossy(bstr))
        } else {
            None
        }
    } else {
        None
    };
    let _ = VariantClear(&mut variant);
    name
}

/// Enumerate DirectShow video input devices, find the filter that belongs to the
/// opened Media Foundation camera and probe its controls.
///
/// Matching prefers the device-instance path of the moniker's display name
/// (`@device:pnp:...`), which shares the instance portion with the Media
/// Foundation symbolic link even though the trailing interface-class GUID
/// differs. As a fallback the moniker's `FriendlyName` property is compared with
/// the camera's friendly name (only after no device matched by path).
///
/// Returns `None` when no filter matches, binding fails, or the filter exposes no
/// control interfaces. Never fails capture: callers treat `None` as "no controls".
///
/// # Safety
/// Creates COM objects on the calling thread; requires COM to be initialised
/// (done by [`ensure_mf`] / [`init_thread_com`]).
unsafe fn open_dshow_controls(symbolic_link: &str, friendly_name: &str) -> Option<DsControls> {
    let device_enum: ICreateDevEnum =
        CoCreateInstance(&CLSID_SystemDeviceEnum, None, CLSCTX_INPROC_SERVER).ok()?;
    let mut enumerator: Option<IEnumMoniker> = None;
    // S_FALSE (empty category) is Ok(()) with a null enumerator.
    device_enum
        .CreateClassEnumerator(&CLSID_VideoInputDeviceCategory, &mut enumerator, 0)
        .ok()?;
    let enumerator = enumerator?;

    let mut by_name: Vec<(IMoniker, String)> = Vec::new();
    loop {
        let mut fetched: u32 = 0;
        let mut moniker: [Option<IMoniker>; 1] = [None];
        let hr = enumerator.Next(&mut moniker, Some(&mut fetched));
        if hr.is_err() || fetched == 0 {
            break;
        }
        let Some(moniker) = moniker[0].take() else {
            break;
        };

        // 1. Device-instance path match against the MF symbolic link.
        if let Some(display_name) = moniker_display_name(&moniker) {
            if device_paths_match(symbolic_link, &display_name) {
                let bound: windows::core::Result<IBaseFilter> =
                    moniker.BindToObject(None::<&IBindCtx>, None::<&IMoniker>);
                if let Ok(filter) = bound {
                    if let Some(controls) = controls_from_filter(filter) {
                        return Some(controls);
                    }
                }
                // The path uniquely identifies our camera; do not fall through to
                // a same-named different device.
                tracing::debug!(
                    camera = %symbolic_link,
                    "matching DirectShow filter could not be bound or exposes no control interfaces"
                );
                return None;
            }
        }

        // 2. Collect friendly names for the fallback pass.
        if let Some(name) = moniker_friendly_name(&moniker) {
            by_name.push((moniker, name));
        }
    }

    for (moniker, name) in &by_name {
        if !friendly_names_match(friendly_name, name) {
            continue;
        }
        let bound: windows::core::Result<IBaseFilter> =
            moniker.BindToObject(None::<&IBindCtx>, None::<&IMoniker>);
        if let Ok(filter) = bound {
            if let Some(controls) = controls_from_filter(filter) {
                return Some(controls);
            }
        }
    }
    None
}
