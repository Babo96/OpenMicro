//! Camera session: owns the backend/device, the frame channel, the live texture
//! and the measured frame rate. UI code only talks to this type.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{bounded, Receiver};
use eframe::egui::{ColorImage, Context, TextureFilter, TextureHandle, TextureOptions, TextureWrapMode};
use om_camera::FakeBackend;
use om_core::camera::{CameraBackend, CameraDevice, CameraInfo, StreamFormat, VideoFormat};
use om_core::controls::{Control, ControlValue};
use om_core::frame::{Frame, PixelFormat};
use om_core::orientation::ImageOrientation;
use om_encode::{EncodeError, RecorderInfo, RecordingSummary, VideoRecorder};
use om_image::{apply_adjustments, decode_frame, ImageAdjustments};

use crate::recording::{self, FramePacer, RecordOptions, RecordingState};

/// Where a hardware control is written: the capture backend device or the
/// libusb UVC control transport (macOS).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ControlRoute {
    Device,
    Uvc,
}

/// Preferred startup format (the fake camera offers 640×360, 1280×720, 1920×1080).
const PREFERRED_WIDTH: u32 = 1280;
const PREFERRED_HEIGHT: u32 = 720;
const PREFERRED_FPS: f32 = 30.0;
/// Small bounded channel keeps latency low; the UI drains everything each frame.
const CHANNEL_CAPACITY: usize = 4;
const FPS_WINDOW: Duration = Duration::from_millis(500);
const STALL_AFTER: Duration = Duration::from_millis(1500);
/// Minimum gap between repeated decode-error log lines.
const DECODE_LOG_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq)]
pub enum SessionStatus {
    /// Frames are arriving.
    Live,
    /// Streaming was requested but no frame arrived for `STALL_AFTER`.
    NoFrames,
    /// Streaming is intentionally stopped.
    Closed,
    /// Open/configure/start failed.
    Error(String),
}

impl SessionStatus {
    pub fn label(&self) -> String {
        match self {
            SessionStatus::Live => "Live".into(),
            SessionStatus::NoFrames => "No frames".into(),
            SessionStatus::Closed => "Stopped".into(),
            SessionStatus::Error(e) => format!("Error: {e}"),
        }
    }
}

pub struct CameraSession {
    backend: Box<dyn CameraBackend>,
    pub backend_name: String,
    pub cameras: Vec<CameraInfo>,
    pub camera_index: usize,
    device: Option<Box<dyn CameraDevice>>,
    pub formats: Vec<VideoFormat>,
    pub format_index: usize,
    pub stream: Option<StreamFormat>,
    pub controls: Vec<Control>,
    /// Route for each entry in `controls` (same length / order).
    control_routes: Vec<ControlRoute>,
    /// libusb UVC control transport opened on macOS (None on failure / other OSes).
    uvc: Option<om_ctrl::UvcControlTransport>,
    /// Software adjustments applied to every decoded frame.
    pub adjustments: ImageAdjustments,
    /// Camera rotation / mirroring applied after adjustments to every frame
    /// (live view, snapshots, metrics and recording all see the oriented image).
    pub orientation: ImageOrientation,
    /// Raw decoded frame dimensions before orientation (last good frame).
    pub last_raw_dims: Option<(u32, u32)>,
    rx: Option<Receiver<Frame>>,

    /// Pixel format of the newest raw frame from the backend (for diagnostics).
    pub last_raw_format: Option<PixelFormat>,
    last_decode_error_at: Option<Instant>,
    last_stats_log_at: Option<Instant>,

    /// Latest frame drained from the channel (may be newer than the texture while frozen).
    pub latest: Option<Arc<Frame>>,
    /// Frame currently shown on the canvas (matches the uploaded texture).
    pub displayed: Option<Arc<Frame>>,
    pub texture: Option<TextureHandle>,
    pub tex_size: [usize; 2],
    uploaded_key: Option<(u64, u64)>,

    pub frames_received: u64,
    pub frames_skipped: u64,
    pub fps: f32,
    fps_window_start: Instant,
    fps_window_count: u32,

    pub status: SessionStatus,
    pub last_error: Option<String>,
    last_frame_at: Option<Instant>,
    pub started_at: Instant,

    // Recording (om-encode; see recording.rs for options/pacing/naming).
    recorder: Option<Box<dyn VideoRecorder>>,
    recording: Option<RecordingState>,
    pacer: FramePacer,
    last_recording_error: Option<String>,
    /// Summary of the most recently finished recording, set by every
    /// successful `stop_recording` (including automatic stops). Consume with
    /// [`CameraSession::take_last_summary`] to toast it once.
    last_recording_summary: Option<RecordingSummary>,
    /// Override for the output directory (tests / headless); `None` uses
    /// `~/Pictures/OpenMicro/recordings`.
    recording_dir: Option<PathBuf>,
}

impl CameraSession {
    /// Open the fake backend and start its first camera at the preferred format.
    /// Errors are captured in `status`/`last_error` — this never panics.
    pub fn start_fake() -> Self {
        let backend: Box<dyn CameraBackend> = Box::new(FakeBackend::new());
        Self::start_with_backend(backend)
    }

    /// Select a backend from `OPENMICRO_BACKEND`:
    /// - `fake` → [`FakeBackend`];
    /// - unset / `auto` → on macOS [`om_camera::MacOsBackend`] when it enumerates
    ///   at least one camera, otherwise the fake backend; other OSes → fake.
    /// Never panics; selection problems are logged and fall back to the fake.
    pub fn start_auto() -> Self {
        let requested = std::env::var("OPENMICRO_BACKEND").unwrap_or_default();
        let mode = requested.trim().to_ascii_lowercase();
        match mode.as_str() {
            "fake" => {
                tracing::info!("OPENMICRO_BACKEND=fake: using synthetic camera backend");
                return Self::start_fake();
            }
            "" | "auto" => {}
            other => {
                tracing::warn!(
                    value = other,
                    "unknown OPENMICRO_BACKEND value; using auto selection"
                );
            }
        }

        #[cfg(target_os = "macos")]
        {
            let backend = om_camera::MacOsBackend::new();
            match backend.enumerate() {
                Ok(cameras) if !cameras.is_empty() => {
                    tracing::info!(count = cameras.len(), "macOS camera backend available");
                    return Self::start_with_backend(Box::new(backend));
                }
                Ok(_) => {
                    tracing::warn!(
                        "macOS backend found no cameras; falling back to the fake backend"
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "macOS backend enumeration failed; falling back to the fake backend"
                    );
                }
            }
            Self::start_fake()
        }

        #[cfg(not(target_os = "macos"))]
        {
            tracing::info!("no real capture backend on this OS yet; using the fake backend");
            Self::start_fake()
        }
    }

    /// Start with an explicit backend, preferring a camera named like a USB/UVC
    /// device, and open it at the preferred format. Never panics.
    pub fn start_with_backend(backend: Box<dyn CameraBackend>) -> Self {
        let mut session = Self {
            backend_name: backend.name().to_string(),
            backend,
            cameras: Vec::new(),
            camera_index: 0,
            device: None,
            formats: Vec::new(),
            format_index: 0,
            stream: None,
            controls: Vec::new(),
            control_routes: Vec::new(),
            uvc: None,
            adjustments: ImageAdjustments::default(),
            orientation: ImageOrientation::IDENTITY,
            last_raw_dims: None,
            rx: None,
            latest: None,
            displayed: None,
            texture: None,
            tex_size: [0, 0],
            uploaded_key: None,
            frames_received: 0,
            frames_skipped: 0,
            fps: 0.0,
            fps_window_start: Instant::now(),
            fps_window_count: 0,
            status: SessionStatus::Closed,
            last_error: None,
            last_frame_at: None,
            last_raw_format: None,
            last_decode_error_at: None,
            last_stats_log_at: None,
            started_at: Instant::now(),
            recorder: None,
            recording: None,
            pacer: FramePacer::new(PREFERRED_FPS),
            last_recording_error: None,
            last_recording_summary: None,
            recording_dir: None,
        };
        match session.backend.enumerate() {
            Ok(list) => session.cameras = list,
            Err(e) => {
                let msg = format!("could not enumerate cameras: {e}");
                tracing::error!("{msg}");
                session.status = SessionStatus::Error(msg.clone());
                session.last_error = Some(msg);
                return session;
            }
        }
        if session.cameras.is_empty() {
            session.status = SessionStatus::Error("no cameras found".into());
            session.last_error = Some("No cameras found by the backend.".into());
            return session;
        }
        let index = session.preferred_camera_index();
        if let Err(e) = session.open_camera(index) {
            tracing::error!("failed to open camera: {e}");
        }
        session
    }

    /// Prefer a camera whose name mentions USB or UVC, else the first one.
    fn preferred_camera_index(&self) -> usize {
        self.cameras
            .iter()
            .position(|c| {
                let name = c.name.to_ascii_lowercase();
                name.contains("usb") || name.contains("uvc")
            })
            .unwrap_or(0)
    }

    /// Re-enumerate cameras without disturbing the open device. Returns the count.
    pub fn rescan(&mut self) -> usize {
        match self.backend.enumerate() {
            Ok(list) => {
                self.cameras = list;
                self.cameras.len()
            }
            Err(e) => {
                self.last_error = Some(e.to_string());
                self.cameras.len()
            }
        }
    }

    /// Open the camera at `index`, pick a sensible format and start streaming.
    pub fn open_camera(&mut self, index: usize) -> Result<(), String> {
        self.stop_streaming();
        self.device = None; // drop joins the old worker thread
        self.uvc = None; // drop any previous UVC control transport
        self.controls.clear();
        self.control_routes.clear();
        self.formats.clear();
        self.format_index = 0;
        self.stream = None;
        self.clear_frames();

        let Some(info) = self.cameras.get(index).cloned() else {
            let msg = "no camera at that index".to_string();
            self.status = SessionStatus::Error(msg.clone());
            self.last_error = Some(msg.clone());
            return Err(msg);
        };
        self.camera_index = index;

        let mut dev = match self.backend.open(&info.id) {
            Ok(d) => d,
            Err(e) => {
                let msg = format!("could not open {}: {e}", info.name);
                self.status = SessionStatus::Error(msg.clone());
                self.last_error = Some(msg.clone());
                return Err(msg);
            }
        };
        self.formats = dev.formats().unwrap_or_default();
        self.format_index = self.preferred_format_index();
        let target = self
            .formats
            .get(self.format_index)
            .cloned()
            .unwrap_or_else(|| {
                VideoFormat::new(PREFERRED_WIDTH, PREFERRED_HEIGHT, PixelFormat::Rgba8, PREFERRED_FPS)
            });
        let fps = if target.max_fps > 0.0 { target.max_fps } else { PREFERRED_FPS };
        let stream = match dev.configure(target.width, target.height, fps) {
            Ok(s) => s,
            Err(e) => {
                let msg = format!("could not configure {}×{}: {e}", target.width, target.height);
                self.status = SessionStatus::Error(msg.clone());
                self.last_error = Some(msg.clone());
                return Err(msg);
            }
        };
        self.stream = Some(stream);
        self.controls = dev.controls().unwrap_or_default();
        self.control_routes = vec![ControlRoute::Device; self.controls.len()];
        self.device = Some(dev);
        // Merge in hardware controls reachable over the UVC transport (macOS).
        self.attach_uvc_controls(&info);
        self.restart_pipeline()
    }

    /// Open the libusb UVC control transport for this camera and append any
    /// controls the device backend did not already provide. Streaming continues
    /// even if the transport cannot be opened.
    #[cfg(target_os = "macos")]
    fn attach_uvc_controls(&mut self, info: &CameraInfo) {
        let (Some(vendor_id), Some(product_id)) = (info.vendor_id, info.product_id) else {
            tracing::info!(
                camera = %info.name,
                "camera has no USB vendor/product id; skipping UVC control probe"
            );
            return;
        };
        let selector = om_ctrl::DeviceSelector {
            vendor_id: Some(vendor_id),
            product_id: Some(product_id),
            interface: None,
            timeout_ms: 500,
        };
        match om_ctrl::UvcControlTransport::open(&selector) {
            Ok(transport) => {
                let probed = transport.probe_controls();
                let mut added = 0usize;
                for control in probed {
                    if self.controls.iter().any(|existing| existing.id == control.id) {
                        continue;
                    }
                    self.controls.push(control);
                    self.control_routes.push(ControlRoute::Uvc);
                    added += 1;
                }
                tracing::info!(
                    camera = %info.name,
                    vid = format_args!("{vendor_id:04x}"),
                    pid = format_args!("{product_id:04x}"),
                    added,
                    total = self.controls.len(),
                    "UVC hardware controls probed"
                );
                self.uvc = Some(transport);
            }
            Err(e) => {
                tracing::warn!(
                    camera = %info.name,
                    error = %e,
                    "UVC control transport unavailable; continuing without UVC controls"
                );
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn attach_uvc_controls(&mut self, _info: &CameraInfo) {}

    /// True when a UVC control transport is open for the current camera.
    pub fn has_uvc_transport(&self) -> bool {
        self.uvc.is_some()
    }

    fn preferred_format_index(&self) -> usize {
        let exact = self
            .formats
            .iter()
            .position(|f| f.width == PREFERRED_WIDTH && f.height == PREFERRED_HEIGHT);
        if let Some(i) = exact {
            return i;
        }
        if let Some(i) = self
            .formats
            .iter()
            .position(|f| (f.width, f.height) == (640, 360))
        {
            return i;
        }
        0
    }

    /// Stop streaming and release capture resources but keep the device open.
    pub fn stop_streaming(&mut self) {
        self.finish_recording_quietly("stopping the stream");
        self.rx = None;
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.stop();
            self.status = SessionStatus::Closed;
        }
        self.last_frame_at = None;
    }

    /// Stop everything (called on exit / drop).
    pub fn shutdown(&mut self) {
        self.finish_recording_quietly("shutting down");
        self.rx = None;
        self.uvc = None;
        if let Some(mut dev) = self.device.take() {
            let _ = dev.stop();
        }
        self.status = SessionStatus::Closed;
    }

    /// Switch to `formats[index]` (by the `formats()` index): stop, configure and
    /// restart the stream. Keeps the previous format running if the device refuses.
    pub fn select_format(&mut self, index: usize) -> Result<(), String> {
        let Some(target) = self.formats.get(index).cloned() else {
            return Err("unknown format".into());
        };
        // A format change invalidates the encoder configuration; finalise the
        // current clip first (best effort) so nothing is left half-written.
        self.finish_recording_quietly("switching format");
        let Some(dev) = self.device.as_mut() else {
            return Err("no camera open".into());
        };
        let _ = dev.stop();
        self.rx = None;
        let fps = if target.max_fps > 0.0 { target.max_fps } else { PREFERRED_FPS };
        match dev.configure(target.width, target.height, fps) {
            Ok(stream) => {
                self.format_index = index;
                self.stream = Some(stream);
                self.clear_frames();
                self.restart_pipeline()
            }
            Err(e) => {
                let msg = format!(
                    "Could not switch to {}×{}: {e}",
                    target.width, target.height
                );
                // Resume streaming with whatever the device still has configured.
                let _ = self.restart_pipeline();
                Err(msg)
            }
        }
    }

    /// (Re)start the device worker feeding a fresh bounded channel.
    fn restart_pipeline(&mut self) -> Result<(), String> {
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.stop();
        }
        self.rx = None;
        let Some(dev) = self.device.as_mut() else {
            self.status = SessionStatus::Closed;
            return Err("no camera open".into());
        };
        let (tx, rx) = bounded(CHANNEL_CAPACITY);
        match dev.start(tx) {
            Ok(()) => {
                self.rx = Some(rx);
                self.clear_frames();
                self.last_frame_at = Some(Instant::now());
                self.status = SessionStatus::Live;
                self.last_error = None;
                Ok(())
            }
            Err(e) => {
                let msg = format!("could not start streaming: {e}");
                self.status = SessionStatus::Error(msg.clone());
                self.last_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    fn clear_frames(&mut self) {
        self.last_raw_dims = None;
        self.latest = None;
        self.last_raw_format = None;
        self.last_decode_error_at = None;
        self.displayed = None;
        self.texture = None;
        self.tex_size = [0, 0];
        self.uploaded_key = None;
        self.frames_received = 0;
        self.frames_skipped = 0;
        self.fps = 0.0;
        self.fps_window_count = 0;
        self.fps_window_start = Instant::now();
    }

    /// Drain the channel, keeping only the newest frame, and update fps / stall state.
    /// The newest raw frame is decoded to RGBA8 and run through the software
    /// adjustments before it becomes `latest`.
    pub fn poll_frames(&mut self) {
        let now = Instant::now();
        let mut newest: Option<Frame> = None;
        let mut drained: u32 = 0;
        {
            if let Some(rx) = self.rx.as_ref() {
                for frame in rx.try_iter() {
                    drained += 1;
                    newest = Some(frame);
                }
            }
        }
        if let Some(raw) = newest {
            let n = drained as u64;
            self.frames_received = self.frames_received.saturating_add(n);
            self.frames_skipped = self.frames_skipped.saturating_add(n.saturating_sub(1));
            self.fps_window_count = self.fps_window_count.saturating_add(drained);
            self.last_frame_at = Some(now);
            self.last_raw_format = Some(raw.format);
            match process_raw_frame(&raw, &self.adjustments, self.orientation) {
                Ok((frame, raw_dims)) => {
                    self.last_raw_dims = Some(raw_dims);
                    // Feed the processed frame the user sees into the active
                    // recording (paced to the configured fps).
                    self.push_recording_frame(&frame, now);
                    self.latest = Some(Arc::new(frame));
                    if matches!(self.status, SessionStatus::Error(_)) {
                        // Only decode errors are recovered here; open/start
                        // errors are cleared by restart_pipeline.
                        self.status = SessionStatus::Live;
                    }
                    if self
                        .last_error
                        .as_deref()
                        .is_some_and(|e| e.starts_with("frame decode failed"))
                    {
                        self.last_error = None;
                    }
                }
                Err(e) => {
                    let rate_limited = self
                        .last_decode_error_at
                        .map(|t| now.duration_since(t) >= DECODE_LOG_INTERVAL)
                        .unwrap_or(true);
                    if rate_limited {
                        tracing::warn!(
                            format = %raw.format,
                            width = raw.width,
                            height = raw.height,
                            "frame decode failed: {e}"
                        );
                        self.last_decode_error_at = Some(now);
                    }
                    self.last_error = Some(format!("frame decode failed: {e}"));
                }
            }
            let elapsed = now.duration_since(self.fps_window_start);
            if elapsed >= FPS_WINDOW {
                self.fps = self.fps_window_count as f32 / elapsed.as_secs_f32();
                self.fps_window_start = now;
                self.fps_window_count = 0;
                let due = self
                    .last_stats_log_at
                    .map(|t| now.duration_since(t) >= Duration::from_secs(5))
                    .unwrap_or(true);
                if due {
                    self.last_stats_log_at = Some(now);
                    tracing::info!(
                        fps = format_args!("{:.1}", self.fps),
                        frames = self.frames_received,
                        skipped = self.frames_skipped,
                        raw = raw.format.as_str(),
                        "stream stats"
                    );
                }
            }
            if self.status == SessionStatus::NoFrames {
                self.status = SessionStatus::Live;
            }
        } else if self.status == SessionStatus::Live {
            let stalled = self
                .last_frame_at
                .map(|t| now.duration_since(t) > STALL_AFTER)
                .unwrap_or(false);
            if stalled {
                self.status = SessionStatus::NoFrames;
                self.fps = 0.0;
            }
        }
    }

    /// Upload the newest frame as an sRGB texture unless it is already displayed.
    /// Returns `true` when a new frame was uploaded.
    pub fn upload(&mut self, ctx: &Context, nearest: bool) -> bool {
        let Some(frame) = self.latest.clone() else {
            return false;
        };
        let key = (frame.seq, frame.timestamp_ns);
        if self.uploaded_key == Some(key) {
            return false;
        }
        if frame.format != PixelFormat::Rgba8 {
            return false;
        }
        let w = frame.width as usize;
        let h = frame.height as usize;
        let Some(need) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
            return false;
        };
        if w == 0 || h == 0 || frame.data.len() < need {
            return false;
        }
        let image = ColorImage::from_rgba_unmultiplied([w, h], &frame.data[..need]);
        let options = TextureOptions {
            // Pixelated magnification when inspecting individual pixels at high zoom.
            magnification: if nearest {
                TextureFilter::Nearest
            } else {
                TextureFilter::Linear
            },
            minification: TextureFilter::Linear,
            wrap_mode: TextureWrapMode::ClampToEdge,
            mipmap_mode: None,
        };
        match self.texture.as_mut() {
            Some(tex) if self.tex_size == [w, h] => tex.set(image, options),
            _ => {
                self.texture = Some(ctx.load_texture("om-live-frame", image, options));
                self.tex_size = [w, h];
            }
        }
        self.uploaded_key = Some(key);
        self.displayed = Some(frame);
        true
    }

    /// Write a new value to a hardware control and read it back.
    pub fn set_control(&mut self, index: usize, value: ControlValue) -> Result<(), String> {
        let Some(ctrl) = self.controls.get(index).cloned() else {
            return Err("unknown control".into());
        };
        let route = self
            .control_routes
            .get(index)
            .copied()
            .unwrap_or(ControlRoute::Device);
        match route {
            ControlRoute::Device => {
                let Some(dev) = self.device.as_mut() else {
                    return Err("camera not open".into());
                };
                match dev.set_control(&ctrl.id, &value) {
                    Ok(()) => {
                        let actual = dev.get_control(&ctrl.id).unwrap_or(value);
                        if let Some(c) = self.controls.get_mut(index) {
                            c.current = c.kind.clamp(actual);
                        }
                        Ok(())
                    }
                    Err(e) => Err(format!("{} failed: {e}", ctrl.label)),
                }
            }
            ControlRoute::Uvc => {
                let Some(uvc) = self.uvc.as_ref() else {
                    return Err("UVC control transport not available".into());
                };
                match uvc.set(&ctrl.id, &value) {
                    Ok(()) => {
                        let actual = uvc.get(&ctrl.id).unwrap_or(value);
                        if let Some(c) = self.controls.get_mut(index) {
                            c.current = c.kind.clamp(actual);
                        }
                        Ok(())
                    }
                    Err(e) => Err(format!("{} failed: {e}", ctrl.label)),
                }
            }
        }
    }

    pub fn control_by_id(&self, id: &str) -> Option<&Control> {
        self.controls.iter().find(|c| c.id == id)
    }

    /// Human-readable summary for the instrument strip / status bar.
    pub fn format_summary(&self) -> String {
        match &self.stream {
            Some(s) => format!(
                "{}×{} @ {} fps",
                s.width,
                s.height,
                format_fps(s.fps)
            ),
            None => "no format".into(),
        }
    }

    pub fn format_label(&self) -> String {
        match &self.stream {
            Some(s) => format!(
                "{}×{} · {} fps · {}",
                s.width,
                s.height,
                format_fps(s.fps),
                s.pixel_format.as_str().to_uppercase()
            ),
            None => "no format".into(),
        }
    }

    pub fn camera_name(&self) -> String {
        self.cameras
            .get(self.camera_index)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "No camera".into())
    }

    pub fn uptime(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// Active library folder: snaps, finished board sides, alignment exports
    /// and recordings are all written under it. Resolved by
    /// [`crate::library::library_root`]: `OPENMICRO_LIBRARY_DIR` env override >
    /// persisted Settings library folder > `~/Pictures/OpenMicro`.
    pub fn snap_dir() -> PathBuf {
        crate::library::library_root()
    }

    /// Save an RGBA8 frame as `snap_YYYYMMDD_HHMMSS.png` in `dir` (created if needed).
    /// The timestamp is UTC; a numeric suffix is appended if the name already exists.
    pub fn save_snap(frame: &Frame, dir: &Path) -> Result<PathBuf, String> {
        if frame.format != PixelFormat::Rgba8 {
            return Err(format!(
                "saving {} frames is not supported yet",
                frame.format
            ));
        }
        let (w, h) = (frame.width as usize, frame.height as usize);
        let Some(need) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
            return Err("invalid frame dimensions".into());
        };
        if w == 0 || h == 0 || frame.data.len() < need {
            return Err("frame buffer is shorter than its dimensions".into());
        }
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        let stamp = utc_stamp();
        let mut path = dir.join(format!("snap_{stamp}.png"));
        let mut n = 1;
        while path.exists() {
            path = dir.join(format!("snap_{stamp}_{n}.png"));
            n += 1;
        }
        let image = image::RgbaImage::from_raw(frame.width, frame.height, frame.data[..need].to_vec())
            .ok_or_else(|| "could not wrap the frame as an RGBA image".to_string())?;
        image
            .save(&path)
            .map_err(|e| format!("could not write {}: {e}", path.display()))?;
        Ok(path)
    }

    // -----------------------------------------------------------------------
    // Recording (om-encode)
    // -----------------------------------------------------------------------

    /// The recording in progress, if any.
    pub fn recording(&self) -> Option<&RecordingState> {
        self.recording.as_ref()
    }

    /// Error that stopped the last recording (encoder failure during
    /// `poll_frames`), to be surfaced once as a UI toast.
    pub fn last_recording_error(&self) -> Option<&str> {
        self.last_recording_error.as_deref()
    }

    /// Take (and clear) the pending recording error for the UI toast.
    pub fn take_recording_error(&mut self) -> Option<String> {
        self.last_recording_error.take()
    }

    /// Take the summary of the most recently finished recording (cleared once
    /// read). Every successful [`CameraSession::stop_recording`] sets it.
    pub fn take_last_summary(&mut self) -> Option<RecordingSummary> {
        self.last_recording_summary.take()
    }

    /// Override where recordings are written (`None` restores the default
    /// `~/Pictures/OpenMicro/recordings`). Intended for tests/headless use.
    #[allow(dead_code)]
    pub fn set_recording_dir(&mut self, dir: Option<PathBuf>) {
        self.recording_dir = dir;
    }

    /// Directory new recordings are written to.
    pub fn recording_output_dir(&self) -> PathBuf {
        self.recording_dir
            .clone()
            .unwrap_or_else(recording::recordings_dir)
    }

    /// Set the camera orientation (rotation in 90° steps + mirroring). Takes
    /// effect on the next processed frame; objects stored in image coordinates
    /// must be transformed by the caller (see `OpenMicroApp::set_orientation`).
    pub fn set_orientation(&mut self, orientation: ImageOrientation) {
        self.orientation = orientation.normalized();
    }

    /// Raw decoded frame dimensions (before orientation), or the configured
    /// stream size if no frame has been decoded yet.
    pub fn raw_dims(&self) -> Option<(u32, u32)> {
        self.last_raw_dims
            .or_else(|| self.stream.as_ref().map(|s| (s.width, s.height)))
    }

    /// Start recording the processed live frames to an MP4 under
    /// `~/Pictures/OpenMicro/recordings/rec_<UTC>.mp4`.
    ///
    /// Requires a live session with a configured stream format. Uses
    /// [`om_encode::create_recorder`] with the codec / acceleration / bitrate
    /// preset from `opts`, at the live resolution and frame rate.
    pub fn start_recording(&mut self, opts: RecordOptions) -> Result<PathBuf, String> {
        if self.recording.is_some() || self.recorder.is_some() {
            return Err("A recording is already in progress.".into());
        }
        let Some(stream) = self.stream.clone() else {
            return Err("Cannot record: no live stream format — open a camera first.".into());
        };
        if self.status != SessionStatus::Live || self.device.is_none() || self.rx.is_none() {
            return Err(format!(
                "Cannot record: the camera is not live ({}).",
                self.status.label()
            ));
        }
        let (rec_w, rec_h) = self.orientation.output_size(stream.width, stream.height);
        let config = opts.to_config(rec_w, rec_h, stream.fps)?;
        let dir = self.recording_output_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        let stamp = utc_stamp();
        let path = recording::unique_recording_path(&dir, &stamp);

        let recorder = om_encode::create_recorder(&path, &config).map_err(|e| {
            let msg = describe_start_error(&e, opts, &config);
            tracing::warn!(
                path = %path.display(),
                codec = %config.codec,
                acceleration = ?config.acceleration,
                error = %e,
                "could not start recording"
            );
            msg
        })?;
        let info: RecorderInfo = recorder.info().clone();
        let started_at = Instant::now();
        tracing::info!(
            path = %path.display(),
            backend = %info.backend,
            hardware = info.hardware,
            codec = %info.codec,
            width = config.width,
            height = config.height,
            fps = format_args!("{:.2}", config.fps),
            bitrate_bps = config.bitrate_bps,
            keyframe_interval_s = config.keyframe_interval_s,
            acceleration = ?config.acceleration,
            "recording started"
        );
        self.pacer = FramePacer::new(config.fps);
        self.recording = Some(RecordingState {
            active: true,
            started_at,
            path: path.clone(),
            info,
            frames_pushed: 0,
            frames_dropped: 0,
        });
        self.recorder = Some(recorder);
        self.last_recording_error = None;
        Ok(path)
    }

    /// Stop the active recording, finalise the MP4 (this can block briefly
    /// while the encoder flushes) and return what was written.
    pub fn stop_recording(&mut self) -> Result<RecordingSummary, String> {
        let Some(recorder) = self.recorder.take() else {
            self.recording = None;
            return Err("Not recording.".into());
        };
        let state = self.recording.take();
        let path = state
            .as_ref()
            .map(|s| s.path.clone())
            .unwrap_or_else(|| PathBuf::from("?"));
        let (pushed, dropped, elapsed_ms) = state
            .as_ref()
            .map(|s| {
                (
                    s.frames_pushed,
                    s.frames_dropped,
                    s.started_at.elapsed().as_millis() as u64,
                )
            })
            .unwrap_or((0, 0, 0));
        let flush_started = Instant::now();
        let result = recorder
            .finish()
            .map_err(|e| format!("Could not finalise {}: {e}", path.display()));
        let flush_ms = flush_started.elapsed().as_millis() as u64;
        match &result {
            Ok(summary) => {
                tracing::info!(
                    path = %summary.info.path.display(),
                    backend = %summary.info.backend,
                    hardware = summary.info.hardware,
                    codec = %summary.info.codec,
                    frames_written = summary.frames_written,
                    frames_pushed = pushed,
                    frames_dropped = dropped,
                    bytes_written = summary.bytes_written,
                    duration_s = format_args!("{:.2}", summary.duration_s),
                    wall_ms = elapsed_ms,
                    flush_ms,
                    "recording saved"
                );
                self.last_recording_summary = Some(summary.clone());
            }
            Err(e) => {
                tracing::error!(
                    path = %path.display(),
                    frames_pushed = pushed,
                    frames_dropped = dropped,
                    error = %e,
                    "recording finalisation failed"
                );
            }
        }
        result
    }

    /// Best-effort finalisation used when the stream is stopped, the camera or
    /// format changes, or the session shuts down. Errors are logged, never
    /// returned; a successful summary stays available via
    /// [`CameraSession::take_last_summary`].
    fn finish_recording_quietly(&mut self, reason: &str) {
        if self.recorder.is_none() {
            self.recording = None;
            return;
        }
        tracing::info!(reason, "finalising active recording before {reason}");
        if let Err(e) = self.stop_recording() {
            tracing::warn!(reason, "recording could not be finalised: {e}");
        }
    }

    /// Push one processed RGBA8 frame into the active recorder if the pacing
    /// schedule accepts it. An encoder error stops the recording safely and
    /// stores the message for the UI ([`CameraSession::take_recording_error`]).
    fn push_recording_frame(&mut self, frame: &Frame, now: Instant) {
        if self.recording.is_none() {
            return;
        }
        if !self.pacer.accept(now) {
            if let Some(state) = self.recording.as_mut() {
                state.frames_dropped = state.frames_dropped.saturating_add(1);
            }
            return;
        }
        let failure = match (self.recorder.as_mut(), self.recording.as_mut()) {
            (Some(recorder), Some(state)) => match recorder.push_frame(frame) {
                Ok(()) => {
                    state.frames_pushed = state.frames_pushed.saturating_add(1);
                    None
                }
                Err(e) => Some((e.to_string(), state.path.clone())),
            },
            _ => None,
        };
        let Some((msg, path)) = failure else {
            return;
        };
        tracing::error!(
            path = %path.display(),
            error = %msg,
            "video encoder rejected a frame; stopping recording"
        );
        let partial = self.recorder.take().and_then(|rec| match rec.finish() {
            Ok(summary) => Some(summary),
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "partial recording could not be finalised after encoder error"
                );
                None
            }
        });
        if let Some(summary) = &partial {
            tracing::warn!(
                path = %summary.info.path.display(),
                frames_written = summary.frames_written,
                bytes_written = summary.bytes_written,
                "partial recording kept after encoder error"
            );
            self.last_recording_summary = Some(summary.clone());
        }
        self.recording = None;
        self.last_recording_error = Some(format!(
            "Encoder error while writing {}: {msg}",
            path.display()
        ));
    }
}

/// Turn an `om_encode` creation error into an actionable UI message.
fn describe_start_error(
    err: &EncodeError,
    opts: RecordOptions,
    config: &om_encode::RecordConfig,
) -> String {
    match err {
        EncodeError::HardwareUnavailable(detail) => match opts.acceleration {
            om_encode::Acceleration::HardwareOnly => format!(
                "Hardware {} encoder unavailable ({detail}). Switch acceleration to Auto or SW, or choose H.264.",
                recording::codec_short(config.codec)
            ),
            om_encode::Acceleration::Auto if config.codec == om_encode::VideoCodec::Hevc => format!(
                "HEVC needs a hardware encoder, which is unavailable ({detail}). Choose H.264 or SW acceleration."
            ),
            _ => format!("Hardware encoder unavailable: {detail}"),
        },
        EncodeError::Unsupported(detail) => format!(
            "Unsupported recording configuration ({} / {:?}): {detail}",
            recording::codec_short(config.codec),
            opts.acceleration
        ),
        other => format!("Could not start recording: {other}"),
    }
}

/// Decode a raw backend frame into RGBA8 and apply the software adjustments.
fn process_raw_frame(
    raw: &Frame,
    adjustments: &ImageAdjustments,
    orientation: ImageOrientation,
) -> Result<(Frame, (u32, u32)), String> {
    let mut decoded = decode_frame(raw).map_err(|e| e.to_string())?;
    apply_adjustments(&mut decoded, adjustments);
    let raw_dims = (decoded.width, decoded.height);
    let (width, height, rgba) = if orientation.is_identity() {
        (decoded.width, decoded.height, decoded.rgba)
    } else {
        let (buf, w, h) = orientation.apply_rgba(decoded.width, decoded.height, &decoded.rgba);
        (w, h, buf)
    };
    let frame = Frame::new(
        raw.camera_id.clone(),
        raw.seq,
        raw.timestamp_ns,
        width,
        height,
        PixelFormat::Rgba8,
        bytes::Bytes::from(rgba),
    );
    Ok((frame, raw_dims))
}

impl Drop for CameraSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn format_fps(fps: f32) -> String {
    if (fps - fps.round()).abs() < 0.05 {
        format!("{}", fps.round() as i64)
    } else {
        format!("{fps:.1}")
    }
}

/// `YYYYMMDD_HHMMSS` in UTC, derived from the Unix clock without extra crates.
pub(crate) fn utc_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    utc_stamp_from_secs(secs)
}

/// `YYYYMMDD_HHMMSS` in UTC for a Unix timestamp in seconds.
pub(crate) fn utc_stamp_from_secs(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 → (year, month, day).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_conversion() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_723), (2026, 9, 27));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
    }

    fn rgba_frame(seq: u64, pixels: [u8; 16]) -> Frame {
        Frame::new(
            "raw",
            seq,
            1,
            2,
            2,
            PixelFormat::Rgba8,
            bytes::Bytes::copy_from_slice(&pixels),
        )
    }

    #[test]
    fn process_raw_frame_identity_is_exact_noop() {
        let pixels = [
            255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let raw = rgba_frame(1, pixels);
        let out = process_raw_frame(&raw, &ImageAdjustments::default(), ImageOrientation::IDENTITY).expect("decode ok").0;
        assert_eq!(out.format, PixelFormat::Rgba8);
        assert_eq!((out.width, out.height), (2, 2));
        assert_eq!(out.seq, 1);
        assert_eq!(out.camera_id, "raw");
        assert_eq!(&out.data[..], &pixels);
    }

    #[test]
    fn process_raw_frame_applies_adjustments() {
        let pixels = [
            100u8, 100, 100, 255, 120, 130, 140, 255, 60, 70, 80, 255, 200, 180, 160, 255,
        ];
        let raw = rgba_frame(2, pixels);
        let adj = ImageAdjustments {
            brightness: 40.0,
            contrast: 25.0,
            saturation: 150.0,
            sharpness: 30.0,
            ..Default::default()
        };
        let out = process_raw_frame(&raw, &adj, ImageOrientation::IDENTITY).expect("decode ok").0;
        assert_eq!(out.format, PixelFormat::Rgba8);
        assert_eq!(out.data.len(), 16);
        assert_ne!(&out.data[..], &pixels);
        // Alpha is never modified by the pipeline.
        assert!(out.data.chunks_exact(4).all(|px| px[3] == 255));

        // Grayscale collapses every channel to the same luma value.
        let gray = ImageAdjustments { grayscale: true, ..Default::default() };
        let out = process_raw_frame(&raw, &gray, ImageOrientation::IDENTITY).expect("decode ok").0;
        assert!(out.data.chunks_exact(4).all(|px| px[0] == px[1] && px[1] == px[2]));
    }

    #[test]
    fn process_raw_frame_decodes_nv12_to_rgba() {
        // 2x2 NV12: 4 luma bytes then interleaved UV.
        let nv12 = vec![16u8, 235, 100, 150, 128, 128];
        let raw = Frame::new("raw", 3, 0, 2, 2, PixelFormat::Nv12, nv12);
        let out = process_raw_frame(&raw, &ImageAdjustments::default(), ImageOrientation::IDENTITY).expect("nv12 decode ok").0;
        assert_eq!(out.format, PixelFormat::Rgba8);
        assert_eq!(out.data.len(), 16);
        assert!(out.data.chunks_exact(4).all(|px| px[3] == 255));
        assert_ne!(out.data[0], out.data[8], "dark and bright pixels should differ");
    }

    #[test]
    fn save_snap_saves_processed_frame() {
        let dir = std::env::temp_dir().join(format!("om-snap-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let raw = rgba_frame(
            4,
            [10, 20, 30, 255, 200, 100, 50, 255, 0, 0, 0, 255, 255, 255, 255, 255],
        );
        let adj = ImageAdjustments { invert: true, ..Default::default() };
        let frame = process_raw_frame(&raw, &adj, ImageOrientation::IDENTITY).expect("decode ok").0;
        let path = CameraSession::save_snap(&frame, &dir).expect("processed snap should save");
        let img = image::open(&path).expect("png decodes");
        assert_eq!((img.width(), img.height()), (2, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fake_session_streams_processed_rgba_frames() {
        let mut session = CameraSession::start_fake();
        assert_eq!(session.backend_name, "fake");
        assert_eq!(session.controls.len(), session.control_routes.len());
        assert!(session
            .control_routes
            .iter()
            .all(|r| *r == ControlRoute::Device));
        assert_eq!(session.adjustments, ImageAdjustments::default());

        let deadline = Instant::now() + Duration::from_secs(3);
        while session.latest.is_none() && Instant::now() < deadline {
            session.poll_frames();
            std::thread::sleep(Duration::from_millis(10));
        }
        let first = session.latest.clone().expect("fake frame should arrive");
        assert_eq!(first.format, PixelFormat::Rgba8);
        assert_eq!((first.width, first.height), (1280, 720));
        assert!(first.data.len() >= 1280 * 720 * 4);

        // Edits to the live adjustment struct are reflected in the next frame.
        session.adjustments.grayscale = true;
        let seq_before = first.seq;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut changed = None;
        while Instant::now() < deadline {
            session.poll_frames();
            if let Some(f) = session.latest.as_ref() {
                if f.seq > seq_before {
                    changed = Some(f.clone());
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let second = changed.expect("a newer processed frame should arrive");
        assert_ne!(
            first.data[..4096],
            second.data[..4096],
            "grayscale adjustment should change pixels"
        );
        session.shutdown();
    }

    #[test]
    fn save_snap_writes_a_png() {
        let dir = std::env::temp_dir().join(format!("om-snap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let frame = Frame::new(
            "fake",
            7,
            0,
            2,
            2,
            PixelFormat::Rgba8,
            vec![255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255],
        );
        let path = CameraSession::save_snap(&frame, &dir).expect("snap should save");
        assert!(path.exists());
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("snap_") && name.ends_with(".png"), "unexpected name {name}");
        let decoded = image::open(&path).expect("saved png should decode");
        assert_eq!((decoded.width(), decoded.height()), (2, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_rec_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "om-rec-{tag}-{}-{}",
            std::process::id(),
            utc_stamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn wait_for_live_frame(session: &mut CameraSession, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            session.poll_frames();
            if session.status == SessionStatus::Live && session.latest.is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn poll_for(session: &mut CameraSession, dur: Duration) {
        let start = Instant::now();
        while start.elapsed() < dur {
            session.poll_frames();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn find_tool(name: &str) -> Option<PathBuf> {
        if let Ok(path) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path) {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
            let candidate = Path::new(dir).join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    #[derive(Debug, Default)]
    struct Probe {
        codec_name: String,
        width: u32,
        height: u32,
        frames: Option<u64>,
    }

    /// `ffprobe -v error -select_streams v:0 -show_entries
    /// stream=codec_name,width,height,nb_frames -of default=nw=1` (plus a
    /// decoded frame count). Returns `None` when ffprobe is not installed.
    fn probe(path: &Path) -> Option<Probe> {
        let ffprobe = find_tool("ffprobe")?;
        let output = std::process::Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-count_frames",
                "-show_entries",
                "stream=codec_name,width,height,nb_frames,nb_read_frames",
                "-of",
                "default=nw=1",
            ])
            .arg(path)
            .output()
            .ok()?;
        assert!(
            output.status.success(),
            "ffprobe failed on {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8_lossy(&output.stdout);
        let mut p = Probe::default();
        let mut nb_frames = None;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key {
                "codec_name" => p.codec_name = value.to_string(),
                "width" => p.width = value.parse().unwrap_or(0),
                "height" => p.height = value.parse().unwrap_or(0),
                "nb_read_frames" => p.frames = value.parse().ok(),
                "nb_frames" => nb_frames = value.parse().ok(),
                _ => {}
            }
        }
        if p.frames.is_none() {
            p.frames = nb_frames;
        }
        Some(p)
    }

    #[test]
    fn recording_state_transitions_with_fake_session() {
        let dir = temp_rec_dir("transitions");
        let mut session = CameraSession::start_fake();
        session.set_recording_dir(Some(dir.clone()));
        assert!(session.recording().is_none());
        assert!(session.stop_recording().is_err(), "nothing to stop yet");

        assert!(wait_for_live_frame(&mut session, Duration::from_secs(3)));
        let opts = RecordOptions {
            acceleration: om_encode::Acceleration::SoftwareOnly,
            ..RecordOptions::default()
        };
        let path = session.start_recording(opts).expect("start recording");
        assert!(path.starts_with(&dir), "path {} not in {}", path.display(), dir.display());
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("rec_") && name.ends_with(".mp4"), "name {name}");

        // State is active and a second start is refused.
        {
            let state = session.recording().expect("recording state");
            assert!(state.active);
            assert_eq!(state.path, path);
            assert_eq!(state.info.codec, om_encode::VideoCodec::H264);
            assert!(!state.info.hardware);
            assert_eq!(state.frames_pushed, 0);
        }
        assert!(session.start_recording(RecordOptions::default()).is_err());
        assert!(session.last_recording_error().is_none());

        poll_for(&mut session, Duration::from_millis(400));
        let pushed_before = session.recording().unwrap().frames_pushed;
        assert!(pushed_before > 0, "frames should be pushed while recording");

        let summary = session.stop_recording().expect("stop recording");
        assert!(session.recording().is_none());
        assert!(session.last_recording_error().is_none());
        assert_eq!(summary.frames_written, pushed_before);
        assert!(summary.bytes_written > 0);
        assert!(path.exists());
        assert_eq!(session.take_last_summary().as_ref(), Some(&summary));
        assert!(session.take_last_summary().is_none(), "summary is taken once");
        assert!(session.stop_recording().is_err(), "already stopped");

        // A second recording gets a distinct name (collision suffix).
        let path2 = session.start_recording(opts).expect("second recording");
        assert_ne!(path2, path);
        poll_for(&mut session, Duration::from_millis(200));
        let summary2 = session.stop_recording().expect("stop second recording");
        let _ = session.take_last_summary();
        assert!(path2.exists(), "second recording file should exist after stop");
        assert!(summary2.frames_written > 0);

        session.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_requires_live_session_and_even_dimensions() {
        // No stream at all: construct a session whose camera failed to open.
        let mut session = CameraSession::start_with_backend(Box::new(FailingBackend));
        assert!(session.recording().is_none());
        let err = session
            .start_recording(RecordOptions::default())
            .expect_err("must refuse without a live stream");
        assert!(err.contains("live") || err.contains("format"), "message: {err}");

        // Even-dimension guard at the option level.
        let err = RecordOptions::default()
            .to_config(1280, 721, 30.0)
            .expect_err("odd height must be rejected");
        assert!(err.contains("even"), "message: {err}");
    }

    struct FailingBackend;
    impl CameraBackend for FailingBackend {
        fn name(&self) -> &'static str {
            "failing"
        }
        fn enumerate(&self) -> om_core::error::CoreResult<Vec<CameraInfo>> {
            Err(om_core::CoreError::Other("simulated failure".into()))
        }
        fn open(
            &self,
            id: &str,
        ) -> om_core::error::CoreResult<Box<dyn CameraDevice>> {
            Err(om_core::CoreError::Other(format!("no device {id}")))
        }
    }

    #[test]
    fn auto_stops_recording_on_format_change() {
        let dir = temp_rec_dir("fmtchange");
        let mut session = CameraSession::start_fake();
        session.set_recording_dir(Some(dir.clone()));
        assert!(wait_for_live_frame(&mut session, Duration::from_secs(3)));
        let path = session
            .start_recording(RecordOptions::default())
            .expect("start recording");
        poll_for(&mut session, Duration::from_millis(300));
        // Switch to another format (fake offers 640x360, 1280x720, 1920x1080).
        let target = session
            .formats
            .iter()
            .position(|f| (f.width, f.height) != (1280, 720))
            .expect("another format");
        let target_dims = (
            session.formats[target].width,
            session.formats[target].height,
        );
        session.select_format(target).expect("format change");
        assert!(
            session.recording().is_none(),
            "format change must finalise the recording first"
        );
        let summary = session
            .take_last_summary()
            .expect("auto-stop leaves a summary");
        assert_eq!(summary.info.path, path);
        assert!(summary.frames_written > 0);
        assert!(path.exists());
        assert_eq!(session.stream.as_ref().map(|s| (s.width, s.height)), Some(target_dims));

        // Format change while not recording leaves no summary behind.
        let _ = session.take_last_summary();
        session.open_camera(0).expect("reopen camera");
        assert!(session.take_last_summary().is_none());
        session.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// End-to-end: fake camera → 1280×720@30 → real recorder → MP4 checked with
    /// ffprobe (skipped if ffprobe is not installed).
    #[test]
    fn fake_session_records_h264_auto_mp4() {
        let dir = temp_rec_dir("auto-h264");
        let mut session = CameraSession::start_fake();
        session.set_recording_dir(Some(dir.clone()));
        assert!(wait_for_live_frame(&mut session, Duration::from_secs(3)));
        assert_eq!(session.stream.as_ref().map(|s| (s.width, s.height)), Some((1280, 720)));

        let opts = RecordOptions::default();
        assert_eq!(opts.codec, om_encode::VideoCodec::H264);
        assert_eq!(opts.acceleration, om_encode::Acceleration::Auto);
        let path = session.start_recording(opts).expect("start auto H.264 recording");
        let info = session.recording().unwrap().info.clone();
        eprintln!(
            "[record-ui] Auto H.264: backend={:?} hardware={} codec={} container={}",
            info.backend, info.hardware, info.codec, info.container
        );
        assert!(!info.backend.is_empty());
        assert_eq!(info.codec, om_encode::VideoCodec::H264);
        assert_eq!(info.container, "mp4");
        #[cfg(target_os = "macos")]
        assert!(
            info.backend == "AVAssetWriter/VideoToolbox" || info.backend == "openh264",
            "unexpected backend {}",
            info.backend
        );

        let wall = Duration::from_millis(1500);
        let start = Instant::now();
        poll_for(&mut session, wall);
        let elapsed = start.elapsed().as_secs_f64();
        let state = session.recording().expect("still recording").clone();
        eprintln!(
            "[record-ui] Auto H.264 after {:.2}s: pushed={} dropped={}",
            elapsed, state.frames_pushed, state.frames_dropped
        );
        assert!(
            state.frames_dropped > 0 || state.frames_pushed <= 48,
            "pacing should cap frames near 30 fps (pushed={}, dropped={})",
            state.frames_pushed,
            state.frames_dropped
        );

        let summary = session.stop_recording().expect("finalise recording");
        let _ = session.take_last_summary();
        eprintln!(
            "[record-ui] Auto H.264 summary: frames_written={} bytes={} duration_s={:.2}",
            summary.frames_written, summary.bytes_written, summary.duration_s
        );
        // Lower bound kept lenient: CI/parallel compile load can starve frame delivery.
        assert!(summary.frames_written >= 10, "too few frames: {}", summary.frames_written);
        assert!(
            summary.frames_written <= 48,
            "pacing failed, wrote {} frames in {:.2}s",
            summary.frames_written,
            elapsed
        );
        assert!(path.exists(), "output file missing");
        let len = std::fs::metadata(&path).expect("metadata").len();
        assert_eq!(len, summary.bytes_written);
        assert!(len > 10_000, "file only {len} bytes");

        if let Some(probe) = probe(&path) {
            eprintln!("[record-ui] ffprobe Auto H.264: {probe:?}");
            assert_eq!(probe.codec_name, "h264");
            assert_eq!((probe.width, probe.height), (1280, 720));
            if let Some(frames) = probe.frames {
                let diff = frames.abs_diff(summary.frames_written);
                assert!(
                    diff <= 2,
                    "ffprobe frames {frames} vs written {}",
                    summary.frames_written
                );
            }
        } else {
            eprintln!("[record-ui] ffprobe not installed; skipping container validation");
        }

        session.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fake_session_records_h264_software_only_mp4() {
        let dir = temp_rec_dir("sw-h264");
        let mut session = CameraSession::start_fake();
        session.set_recording_dir(Some(dir.clone()));
        assert!(wait_for_live_frame(&mut session, Duration::from_secs(3)));
        let opts = RecordOptions {
            acceleration: om_encode::Acceleration::SoftwareOnly,
            ..RecordOptions::default()
        };
        let path = session.start_recording(opts).expect("start software recording");
        let info = session.recording().unwrap().info.clone();
        eprintln!(
            "[record-ui] SoftwareOnly H.264: backend={:?} hardware={}",
            info.backend, info.hardware
        );
        assert_eq!(info.backend, "openh264");
        assert!(!info.hardware);
        // Wait until at least 12 frames have been paced/pushed (up to 5 s) instead
        // of a fixed wall-clock sleep: under heavy CI load the fake stream or
        // software encoder can briefly lag and deliver fewer frames.
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5)
            && session
                .recording()
                .map(|r| r.frames_pushed)
                .unwrap_or(0)
                < 12
        {
            poll_for(&mut session, Duration::from_millis(50));
        }
        let summary = session.stop_recording().expect("finalise software recording");
        let _ = session.take_last_summary();
        eprintln!(
            "[record-ui] SoftwareOnly summary: frames_written={} bytes={} duration_s={:.2}",
            summary.frames_written, summary.bytes_written, summary.duration_s
        );
        assert!(!summary.info.hardware);
        assert_eq!(summary.info.backend, "openh264");
        // Software encoding (and CI load) can slow frame delivery; keep bounds loose
        // enough to be stable while still verifying pacing and non-trivial output.
        assert!(summary.frames_written >= 12, "too few frames: {}", summary.frames_written);
        assert!(summary.frames_written <= 60, "pacing failed: {} frames in ~1.5s", summary.frames_written);
        let len = std::fs::metadata(&path).expect("metadata").len();
        assert!(len > 10_000, "file only {len} bytes");
        if let Some(probe) = probe(&path) {
            eprintln!("[record-ui] ffprobe SoftwareOnly: {probe:?}");
            assert_eq!(probe.codec_name, "h264");
            assert_eq!((probe.width, probe.height), (1280, 720));
            if let Some(frames) = probe.frames {
                assert!(frames.abs_diff(summary.frames_written) <= 2);
            }
        } else {
            eprintln!("[record-ui] ffprobe not installed; skipping container validation");
        }
        session.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hardware_only_and_hevc_errors_are_graceful() {
        let dir = temp_rec_dir("hw-only");
        let mut session = CameraSession::start_fake();
        session.set_recording_dir(Some(dir.clone()));
        assert!(wait_for_live_frame(&mut session, Duration::from_secs(3)));

        // HardwareOnly H.264: either a real hardware recording, or a clear error.
        let hw_opts = RecordOptions {
            acceleration: om_encode::Acceleration::HardwareOnly,
            ..RecordOptions::default()
        };
        match session.start_recording(hw_opts) {
            Ok(path) => {
                let info = session.recording().unwrap().info.clone();
                eprintln!(
                    "[record-ui] HardwareOnly H.264: backend={:?} hardware={}",
                    info.backend, info.hardware
                );
                assert!(info.hardware, "HardwareOnly must yield a hardware recorder");
                poll_for(&mut session, Duration::from_millis(1200));
                let summary = session.stop_recording().expect("stop hardware recording");
                let _ = session.take_last_summary();
                assert!(summary.frames_written >= 5, "too few frames: {}", summary.frames_written);
                assert!(path.exists());
                assert!(std::fs::metadata(&path).unwrap().len() > 10_000);
            }
            Err(e) => {
                eprintln!("[record-ui] HardwareOnly H.264 unavailable (graceful): {e}");
                assert!(e.contains("Hardware") || e.contains("hardware"), "message: {e}");
                assert!(session.recording().is_none());
                assert!(session.last_recording_error().is_none());
            }
        }

        // HardwareOnly HEVC: hardware recording if supported, else a clear
        // error mentioning HEVC/hardware with the session left usable.
        let hevc_opts = RecordOptions {
            codec: om_encode::VideoCodec::Hevc,
            acceleration: om_encode::Acceleration::HardwareOnly,
            ..RecordOptions::default()
        };
        match session.start_recording(hevc_opts) {
            Ok(path) => {
                let info = session.recording().unwrap().info.clone();
                eprintln!(
                    "[record-ui] HardwareOnly HEVC: backend={:?} hardware={}",
                    info.backend, info.hardware
                );
                assert_eq!(info.codec, om_encode::VideoCodec::Hevc);
                assert!(info.hardware);
                poll_for(&mut session, Duration::from_millis(1200));
                let summary = session.stop_recording().expect("stop HEVC recording");
                let _ = session.take_last_summary();
                assert!(summary.frames_written >= 5, "too few frames: {}", summary.frames_written);
                assert!(path.exists());
            }
            Err(e) => {
                eprintln!("[record-ui] HardwareOnly HEVC unavailable (graceful): {e}");
                assert!(e.contains("HEVC") || e.contains("hardware"), "message: {e}");
                assert!(session.recording().is_none());
            }
        }

        // SoftwareOnly + HEVC can never work (openh264 is H.264-only) and must
        // fail cleanly without leaving the session in a recording state.
        let bad = RecordOptions {
            codec: om_encode::VideoCodec::Hevc,
            acceleration: om_encode::Acceleration::SoftwareOnly,
            ..RecordOptions::default()
        };
        let err = session
            .start_recording(bad)
            .expect_err("software HEVC is unsupported");
        eprintln!("[record-ui] SoftwareOnly HEVC (graceful): {err}");
        assert!(err.contains("Unsupported") || err.to_lowercase().contains("hevc"), "message: {err}");
        assert!(session.recording().is_none());
        assert!(session.recorder.is_none());

        // The session still records normally afterwards.
        let ok_path = session
            .start_recording(RecordOptions {
                acceleration: om_encode::Acceleration::SoftwareOnly,
                ..RecordOptions::default()
            })
            .expect("session still usable after errors");
        poll_for(&mut session, Duration::from_millis(250));
        let summary = session.stop_recording().expect("stop recovery recording");
        let _ = session.take_last_summary();
        assert!(summary.frames_written > 0);
        assert!(ok_path.exists());

        session.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
