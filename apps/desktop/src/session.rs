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

/// Preferred startup format (the fake camera offers 640×360, 1280×720, 1920×1080).
const PREFERRED_WIDTH: u32 = 1280;
const PREFERRED_HEIGHT: u32 = 720;
const PREFERRED_FPS: f32 = 30.0;
/// Small bounded channel keeps latency low; the UI drains everything each frame.
const CHANNEL_CAPACITY: usize = 4;
const FPS_WINDOW: Duration = Duration::from_millis(500);
const STALL_AFTER: Duration = Duration::from_millis(1500);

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
    rx: Option<Receiver<Frame>>,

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
            started_at: Instant::now(),
        };
        session.cameras = session.backend.enumerate().unwrap_or_default();
        if session.cameras.is_empty() {
            session.status = SessionStatus::Error("no cameras found".into());
            session.last_error = Some("No cameras found by the backend.".into());
            return session;
        }
        if let Err(e) = session.open_camera(0) {
            tracing::error!("failed to open camera: {e}");
        }
        session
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
        self.controls.clear();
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
        self.device = Some(dev);
        self.restart_pipeline()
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
        if let Some(frame) = newest {
            let n = drained as u64;
            self.frames_received = self.frames_received.saturating_add(n);
            self.frames_skipped = self.frames_skipped.saturating_add(n.saturating_sub(1));
            self.fps_window_count = self.fps_window_count.saturating_add(drained);
            self.last_frame_at = Some(now);
            self.latest = Some(Arc::new(frame));
            let elapsed = now.duration_since(self.fps_window_start);
            if elapsed >= FPS_WINDOW {
                self.fps = self.fps_window_count as f32 / elapsed.as_secs_f32();
                self.fps_window_start = now;
                self.fps_window_count = 0;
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
fn utc_stamp() -> String {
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
