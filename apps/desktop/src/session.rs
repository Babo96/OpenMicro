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
use om_image::{apply_adjustments, decode_frame, ImageAdjustments};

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
        self.rx = None;
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.stop();
            self.status = SessionStatus::Closed;
        }
        self.last_frame_at = None;
    }

    /// Stop everything (called on exit / drop).
    pub fn shutdown(&mut self) {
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
            match process_raw_frame(&raw, &self.adjustments) {
                Ok(frame) => {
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

    /// `~/Pictures/OpenMicro` (falls back to `./OpenMicro` if `HOME` is unset).
    pub fn snap_dir() -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join("Pictures").join("OpenMicro")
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
}

/// Decode a raw backend frame into RGBA8 and apply the software adjustments.
fn process_raw_frame(raw: &Frame, adjustments: &ImageAdjustments) -> Result<Frame, String> {
    let mut decoded = decode_frame(raw).map_err(|e| e.to_string())?;
    apply_adjustments(&mut decoded, adjustments);
    Ok(Frame::new(
        raw.camera_id.clone(),
        raw.seq,
        raw.timestamp_ns,
        decoded.width,
        decoded.height,
        PixelFormat::Rgba8,
        bytes::Bytes::from(decoded.rgba),
    ))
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
        let out = process_raw_frame(&raw, &ImageAdjustments::default()).expect("decode ok");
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
        let out = process_raw_frame(&raw, &adj).expect("decode ok");
        assert_eq!(out.format, PixelFormat::Rgba8);
        assert_eq!(out.data.len(), 16);
        assert_ne!(&out.data[..], &pixels);
        // Alpha is never modified by the pipeline.
        assert!(out.data.chunks_exact(4).all(|px| px[3] == 255));

        // Grayscale collapses every channel to the same luma value.
        let gray = ImageAdjustments { grayscale: true, ..Default::default() };
        let out = process_raw_frame(&raw, &gray).expect("decode ok");
        assert!(out.data.chunks_exact(4).all(|px| px[0] == px[1] && px[1] == px[2]));
    }

    #[test]
    fn process_raw_frame_decodes_nv12_to_rgba() {
        // 2x2 NV12: 4 luma bytes then interleaved UV.
        let nv12 = vec![16u8, 235, 100, 150, 128, 128];
        let raw = Frame::new("raw", 3, 0, 2, 2, PixelFormat::Nv12, nv12);
        let out = process_raw_frame(&raw, &ImageAdjustments::default()).expect("nv12 decode ok");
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
        let frame = process_raw_frame(&raw, &adj).expect("decode ok");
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
}
