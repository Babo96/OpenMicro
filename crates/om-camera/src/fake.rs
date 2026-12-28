//! Synthetic camera backend for tests, UI development and demos.
//!
//! Produces animated RGBA test-pattern frames and exposes a small set of fake
//! controls so the whole UI/session path can be exercised without hardware.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use om_core::camera::{
    CameraBackend, CameraDevice, CameraInfo, FrameSink, StreamFormat, VideoFormat,
};
use om_core::controls::{ids, groups, Control, ControlSource, ControlValue, MenuOption};
use om_core::error::{CoreError, CoreResult};
use om_core::frame::{Frame, PixelFormat};

const BACKEND: &str = "fake";

#[derive(Clone)]
struct FakeControlState {
    brightness: i64,
    contrast: i64,
    saturation: i64,
    power_line: i64,
    focus: i64,
}

impl Default for FakeControlState {
    fn default() -> Self {
        Self {
            brightness: 50,
            contrast: 50,
            saturation: 50,
            power_line: 1,
            focus: 50,
        }
    }
}

/// Fake camera backend with a single synthetic camera.
#[derive(Clone, Default)]
pub struct FakeBackend;

impl FakeBackend {
    pub fn new() -> Self {
        Self
    }

    pub const CAMERA_ID: &'static str = "fake-0";
}

impl CameraBackend for FakeBackend {
    fn name(&self) -> &'static str {
        BACKEND
    }

    fn enumerate(&self) -> CoreResult<Vec<CameraInfo>> {
        Ok(vec![CameraInfo::new(
            Self::CAMERA_ID,
            "Synthetic Test Camera",
            BACKEND,
        )])
    }

    fn open(&self, id: &str) -> CoreResult<Box<dyn CameraDevice>> {
        if id != Self::CAMERA_ID {
            return Err(CoreError::DeviceNotFound(format!(
                "fake camera '{id}' (expected '{}')",
                Self::CAMERA_ID
            )));
        }
        Ok(Box::new(FakeDevice::new()))
    }
}

pub struct FakeDevice {
    info: CameraInfo,
    format: StreamFormat,
    state: Arc<Mutex<FakeControlState>>,
    streaming: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl FakeDevice {
    pub fn new() -> Self {
        Self {
            info: CameraInfo::new(FakeBackend::CAMERA_ID, "Synthetic Test Camera", BACKEND),
            format: StreamFormat {
                width: 1280,
                height: 720,
                pixel_format: PixelFormat::Rgba8,
                fps: 30.0,
            },
            state: Arc::new(Mutex::new(FakeControlState::default())),
            streaming: Arc::new(AtomicBool::new(false)),
            worker: None,
        }
    }
}

impl Default for FakeDevice {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FakeDevice {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

impl CameraDevice for FakeDevice {
    fn info(&self) -> &CameraInfo {
        &self.info
    }

    fn formats(&mut self) -> CoreResult<Vec<VideoFormat>> {
        Ok(vec![
            VideoFormat::new(640, 360, PixelFormat::Rgba8, 30.0),
            VideoFormat::new(1280, 720, PixelFormat::Rgba8, 30.0),
            VideoFormat::new(1920, 1080, PixelFormat::Rgba8, 30.0),
        ])
    }

    fn configure(&mut self, width: u32, height: u32, fps: f32) -> CoreResult<StreamFormat> {
        if self.streaming.load(Ordering::Relaxed) {
            return Err(CoreError::Busy("cannot reconfigure while streaming".into()));
        }
        let supported = [(640, 360), (1280, 720), (1920, 1080)];
        let (w, h) = supported
            .iter()
            .copied()
            .find(|(w, h)| *w == width && *h == height)
            .ok_or_else(|| {
                CoreError::InvalidArgument(format!("fake camera does not support {width}x{height}"))
            })?;
        self.format = StreamFormat {
            width: w,
            height: h,
            pixel_format: PixelFormat::Rgba8,
            fps: if fps > 0.0 { fps.clamp(1.0, 30.0) } else { 30.0 },
        };
        Ok(self.format.clone())
    }

    fn current_format(&self) -> Option<StreamFormat> {
        Some(self.format.clone())
    }

    fn start(&mut self, sink: FrameSink) -> CoreResult<()> {
        if self.streaming.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let fmt = self.format.clone();
        let state = Arc::clone(&self.state);
        let streaming = Arc::clone(&self.streaming);
        let camera_id = self.info.id.clone();
        let frame_interval = Duration::from_secs_f64(1.0 / fmt.fps.max(1.0) as f64);

        let worker = std::thread::Builder::new()
            .name("om-fake-camera".into())
            .spawn(move || {
                let start = Instant::now();
                let mut seq: u64 = 0;
                while streaming.load(Ordering::Relaxed) {
                    let target = start + frame_interval * seq as u32;
                    let now = Instant::now();
                    if target > now {
                        std::thread::sleep(target - now);
                    }
                    if !streaming.load(Ordering::Relaxed) {
                        break;
                    }
                    let (brightness, _contrast, saturation) = {
                        let s = state.lock().unwrap();
                        (s.brightness, s.contrast, s.saturation)
                    };
                    let data = render_pattern(fmt.width, fmt.height, seq, brightness, saturation);
                    let ts = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0);
                    let frame = Frame::new(
                        camera_id.clone(),
                        seq,
                        ts,
                        fmt.width,
                        fmt.height,
                        PixelFormat::Rgba8,
                        data,
                    );
                    if sink.send(frame).is_err() {
                        break;
                    }
                    seq += 1;
                }
            })
            .map_err(|e| CoreError::Other(format!("failed to spawn fake camera thread: {e}")))?;
        self.worker = Some(worker);
        Ok(())
    }

    fn stop(&mut self) -> CoreResult<()> {
        self.streaming.store(false, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        Ok(())
    }

    fn controls(&mut self) -> CoreResult<Vec<Control>> {
        let s = self.state.lock().unwrap().clone();
        Ok(vec![
            Control::integer(
                ids::BRIGHTNESS,
                "Brightness",
                groups::IMAGE,
                ControlSource::Hardware,
                0,
                100,
                1,
                50,
                s.brightness,
            ),
            Control::integer(
                ids::CONTRAST,
                "Contrast",
                groups::IMAGE,
                ControlSource::Hardware,
                0,
                100,
                1,
                50,
                s.contrast,
            ),
            Control::integer(
                ids::SATURATION,
                "Saturation",
                groups::IMAGE,
                ControlSource::Hardware,
                0,
                100,
                1,
                50,
                s.saturation,
            ),
            Control::menu(
                ids::POWER_LINE_FREQUENCY,
                "Power Line Frequency",
                groups::EXPOSURE,
                ControlSource::Hardware,
                vec![
                    MenuOption::new(0, "Disabled"),
                    MenuOption::new(1, "50 Hz"),
                    MenuOption::new(2, "60 Hz"),
                ],
                1,
                s.power_line,
            ),
            Control::integer(
                ids::FOCUS,
                "Focus",
                groups::FOCUS,
                ControlSource::Hardware,
                0,
                100,
                1,
                50,
                s.focus,
            ),
        ])
    }

    fn get_control(&mut self, id: &str) -> CoreResult<ControlValue> {
        let s = self.state.lock().unwrap();
        match id {
            ids::BRIGHTNESS => Ok(ControlValue::Int(s.brightness)),
            ids::CONTRAST => Ok(ControlValue::Int(s.contrast)),
            ids::SATURATION => Ok(ControlValue::Int(s.saturation)),
            ids::POWER_LINE_FREQUENCY => Ok(ControlValue::Int(s.power_line)),
            ids::FOCUS => Ok(ControlValue::Int(s.focus)),
            other => Err(CoreError::NotSupported(format!("fake control '{other}'"))),
        }
    }

    fn set_control(&mut self, id: &str, value: &ControlValue) -> CoreResult<()> {
        let v = value
            .as_i64()
            .ok_or_else(|| CoreError::InvalidArgument(format!("control '{id}' expects an integer")))?;
        let mut s = self.state.lock().unwrap();
        match id {
            ids::BRIGHTNESS => s.brightness = v.clamp(0, 100),
            ids::CONTRAST => s.contrast = v.clamp(0, 100),
            ids::SATURATION => s.saturation = v.clamp(0, 100),
            ids::POWER_LINE_FREQUENCY => s.power_line = v.clamp(0, 2),
            ids::FOCUS => s.focus = v.clamp(0, 100),
            other => return Err(CoreError::NotSupported(format!("fake control '{other}'"))),
        }
        Ok(())
    }
}

/// Render a cheap animated RGBA test pattern:
/// dark slate background, SMPTE-ish bars, moving bright scan bar, colour patches and
/// a brightness-dependent gradient so control changes have a visible effect.
fn render_pattern(width: u32, height: u32, seq: u64, brightness: i64, saturation: i64) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut buf = vec![0u8; w * h * 4];
    let brightness_gain = 0.55 + (brightness.clamp(0, 100) as f32 / 100.0) * 0.9;
    let sat = saturation.clamp(0, 100) as f32 / 100.0;

    // moving vertical bar (bounces) and slow horizontal wave
    let bar_x = ((seq * 14) as usize) % w.max(1);
    let wave_y = (((seq * 3) % 97) as usize) * h.max(1) / 97;
    let bars = 8usize;

    for y in 0..h {
        let fy = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let fx = x as f32 / w.max(1) as f32;
            let idx = (y * w + x) * 4;

            // base vertical gradient + subtle grid checker
            let checker = if ((x / 64) + (y / 64)) % 2 == 0 { 18.0 } else { 8.0 };
            let mut r = 20.0 + fx * 30.0 + checker;
            let mut g = 22.0 + fy * 30.0 + checker;
            let mut b = 28.0 + (1.0 - fy) * 28.0 + checker;

            // colour bars across the top ~22% of the frame
            if y < h / 5 {
                let bar = (x * bars / w) % bars;
                let base: [f32; 3] = match bar {
                    0 => [200.0, 40.0, 40.0],
                    1 => [220.0, 150.0, 30.0],
                    2 => [220.0, 220.0, 40.0],
                    3 => [40.0, 180.0, 60.0],
                    4 => [40.0, 170.0, 200.0],
                    5 => [50.0, 70.0, 200.0],
                    6 => [150.0, 60.0, 190.0],
                    _ => [230.0, 230.0, 230.0],
                };
                r = base[0];
                g = base[1];
                b = base[2];
            }

            // greyscale ramp in the middle band (useful for checking contrast/gamma)
            if y >= h / 2 && y < h * 3 / 5 {
                let v = (fx * 255.0).clamp(0.0, 255.0);
                r = v;
                g = v;
                b = v;
            }

            // desaturate toward luma if saturation lowered
            let luma = 0.299 * r + 0.587 * g + 0.114 * b;
            r = luma + (r - luma) * sat;
            g = luma + (g - luma) * sat;
            b = luma + (b - luma) * sat;

            // moving scan bar + wave line
            let streak = if (x as isize - bar_x as isize).unsigned_abs() < (w / 220).max(3) {
                110.0
            } else {
                0.0
            };
            let wave = if (y as isize - wave_y as isize).unsigned_abs() < 3 {
                90.0
            } else {
                0.0
            };

            let r = ((r * brightness_gain) + streak).clamp(0.0, 255.0) as u8;
            let g = ((g * brightness_gain) + streak * 0.9 + wave).clamp(0.0, 255.0) as u8;
            let b = ((b * brightness_gain) + streak * 0.5 + wave * 0.4).clamp(0.0, 255.0) as u8;

            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = 255;

            // centre crosshair marker
            let cx = w / 2;
            let cy = h / 2;
            if (x == cx && y.abs_diff(cy) < 24) || (y == cy && x.abs_diff(cx) < 24) {
                buf[idx] = 235;
                buf[idx + 1] = 242;
                buf[idx + 2] = 107;
            }
        }
    }
    buf
}
