//! Focus stacking (EDF) workflow state.
//!
//! UI-independent: frame collection, the background stacking job, its progress
//! channel and PNG export helpers. The egui window lives in `focus_stack_ui.rs`.
//!
//! Frames can come from the live processed view (the currently displayed RGBA
//! frame) or from image files on disk. All frames in a stack must share one
//! size; up to [`MAX_STACK_FRAMES`] frames are kept. `start_stack` copies the
//! frames into a worker thread which runs `om_edf::focus_stack_with_progress`
//! and reports progress / the result over an `mpsc` channel drained by
//! [`FocusStackState::poll_processing`].

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Instant;

use om_edf::{AlignmentInfo, BlendMode, EdfConfig, RgbaImage};

/// Maximum number of frames kept in one focus stack.
pub const MAX_STACK_FRAMES: usize = 32;

/// Long side of a cached frame thumbnail, in pixels.
pub const FRAME_THUMB_MAX_DIM: u32 = 96;

/// Small RGBA thumbnail of a captured frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThumbData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Where a frame in the stack came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameSource {
    /// The live (processed) camera view.
    Live,
    /// An image file imported from disk.
    File(PathBuf),
}

impl FrameSource {
    /// Short human-readable label for tooltips.
    pub fn label(&self) -> String {
        match self {
            FrameSource::Live => "Live frame".into(),
            FrameSource::File(path) => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
        }
    }
}

/// One frame waiting to be stacked.
#[derive(Clone)]
pub struct StackFrame {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
    pub thumb: Option<ThumbData>,
    pub source: FrameSource,
}

/// Which preview the result area shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ResultView {
    #[default]
    Stacked,
    DepthMap,
}

/// Finished stack kept in memory for preview and export.
pub struct StackResult {
    /// Monotonic id; lets the UI cache its uploaded texture per result.
    pub serial: u64,
    pub image: RgbaImage,
    pub depth_map: RgbaImage,
    /// Raw winning frame index per pixel (kept for callers/tests; the window
    /// previews the scaled depth map instead).
    #[allow(dead_code)]
    pub frame_index_map: Vec<u8>,
    pub used_frames: usize,
    pub alignment: Vec<AlignmentInfo>,
    pub elapsed_ms: u128,
    pub blended: BlendMode,
}

impl StackResult {
    /// Number of frames that were actually registered to frame 0.
    pub fn aligned_count(&self) -> usize {
        self.alignment.iter().filter(|a| a.aligned).count()
    }

    pub fn width(&self) -> u32 {
        self.image.width
    }

    pub fn height(&self) -> u32 {
        self.image.height
    }

    /// Image shown for `view` (composite or depth map).
    pub fn image_for(&self, view: ResultView) -> &RgbaImage {
        match view {
            ResultView::Stacked => &self.image,
            ResultView::DepthMap => &self.depth_map,
        }
    }
}

/// Progress / completion messages sent from the worker thread.
enum StackEvent {
    Progress { done: usize, total: usize },
    Done(Result<StackDone, String>),
}

/// Payload of a successful background stack.
struct StackDone {
    image: RgbaImage,
    depth_map: RgbaImage,
    frame_index_map: Vec<u8>,
    used_frames: usize,
    alignment: Vec<AlignmentInfo>,
    elapsed_ms: u128,
    blended: BlendMode,
}

/// What [`FocusStackState::poll_processing`] observed this call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PollUpdate {
    /// Progress or result changed; the UI should repaint.
    pub changed: bool,
    /// Set once when the job finishes: `Ok((used_frames, elapsed_ms))` or the
    /// error message. Intended for toasts.
    pub just_finished: Option<Result<(usize, u128), String>>,
}

/// Focus stacking workflow state (no egui types).
pub struct FocusStackState {
    pub open: bool,
    pub frames: Vec<StackFrame>,
    /// Align frames (translation only) before blending. Default `true`.
    pub align: bool,
    /// Compositing strategy. Default [`BlendMode::Smooth`].
    pub blend: BlendMode,
    pub running: bool,
    /// `(done, total)` frames processed by the running job.
    pub progress: (usize, usize),
    pub result: Option<StackResult>,
    pub result_view: ResultView,
    /// Last error shown in the window (and toasted when a job fails).
    pub error: Option<String>,
    next_frame_id: u64,
    next_result_serial: u64,
    rx: Option<Receiver<StackEvent>>,
}

impl Default for FocusStackState {
    fn default() -> Self {
        Self {
            open: false,
            frames: Vec::new(),
            align: true,
            blend: BlendMode::Smooth,
            running: false,
            progress: (0, 0),
            result: None,
            result_view: ResultView::Stacked,
            error: None,
            next_frame_id: 1,
            next_result_serial: 1,
            rx: None,
        }
    }
}

impl FocusStackState {
    /// Number of frames currently in the stack.
    pub fn count(&self) -> usize {
        self.frames.len()
    }

    /// Common dimensions of the stack, if any frame has been added.
    pub fn dims(&self) -> Option<(u32, u32)> {
        self.frames.first().map(|f| (f.width, f.height))
    }

    /// Change the alignment option. Clears a stale result when it changes.
    pub fn set_align(&mut self, align: bool) {
        if self.align != align {
            self.align = align;
            self.invalidate_result();
        }
    }

    /// Change the blend mode. Clears a stale result when it changes.
    pub fn set_blend(&mut self, blend: BlendMode) {
        if self.blend != blend {
            self.blend = blend;
            self.invalidate_result();
        }
    }

    /// Drop the previous result (frames or options changed so it is stale).
    fn invalidate_result(&mut self) {
        if self.result.is_some() {
            self.result = None;
        }
        self.result_view = ResultView::Stacked;
        self.error = None;
    }

    /// Append an RGBA8 frame. Validates buffer length, matching dimensions and
    /// the frame cap. Returns the new frame's zero-based index.
    pub fn add_frame_from_rgba(
        &mut self,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        source: FrameSource,
    ) -> Result<usize, String> {
        if self.running {
            return Err("Wait for the current stack to finish before changing frames.".into());
        }
        if width == 0 || height == 0 {
            return Err(format!(
                "Frame has zero dimensions ({width}x{height})."
            ));
        }
        let expected = u64::from(width) * u64::from(height) * 4;
        if rgba.len() as u64 != expected {
            return Err(format!(
                "Frame buffer length {} does not match {width}x{height} RGBA ({expected} bytes).",
                rgba.len()
            ));
        }
        if let Some((cur_w, cur_h)) = self.dims() {
            if (cur_w, cur_h) != (width, height) {
                return Err(format!(
                    "All frames in a stack must have the same size (current stack: {cur_w}x{cur_h}, this frame: {width}x{height}). Clear the stack to start a new one."
                ));
            }
        }
        if self.frames.len() >= MAX_STACK_FRAMES {
            return Err(format!(
                "A focus stack can hold at most {MAX_STACK_FRAMES} frames. Clear the stack to start a new one."
            ));
        }
        let id = self.next_frame_id;
        self.next_frame_id += 1;
        let thumb = Some(make_thumb(width, height, &rgba));
        self.frames.push(StackFrame {
            id,
            width,
            height,
            rgba: Arc::new(rgba),
            thumb,
            source,
        });
        self.invalidate_result();
        Ok(self.frames.len() - 1)
    }

    /// Append the currently displayed camera frame (must be RGBA8).
    pub fn add_from_display(&mut self, frame: &om_core::Frame) -> Result<usize, String> {
        if frame.format != om_core::PixelFormat::Rgba8 {
            return Err(format!(
                "The displayed frame is {} (RGBA8 is required for focus stacking).",
                frame.format.as_str()
            ));
        }
        if frame.width == 0 || frame.height == 0 {
            return Err(format!(
                "Displayed frame has zero dimensions ({}x{}).",
                frame.width, frame.height
            ));
        }
        let data = frame.data.to_vec();
        self.add_frame_from_rgba(frame.width, frame.height, data, FrameSource::Live)
    }

    /// Decode image files and append them in order. A file that cannot be
    /// decoded is reported (other files still get a chance); a dimension
    /// mismatch stops the batch immediately.
    pub fn add_files(&mut self, paths: &[PathBuf]) -> Result<usize, String> {
        let mut added = 0usize;
        let mut first_err: Option<String> = None;
        for path in paths {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            match image::open(path) {
                Ok(decoded) => {
                    let rgba = decoded.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    match self.add_frame_from_rgba(
                        w,
                        h,
                        rgba.into_raw(),
                        FrameSource::File(path.clone()),
                    ) {
                        Ok(_) => added += 1,
                        Err(e) => {
                            if added > 0 {
                                return Err(format!(
                                    "Added {added} frame(s), then stopped: {e}"
                                ));
                            }
                            return Err(e);
                        }
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(format!("Could not read {name}: {e}"));
                    }
                }
            }
        }
        if let Some(err) = first_err {
            if added > 0 {
                Err(format!("Added {added} frame(s), but {err}"))
            } else {
                Err(err)
            }
        } else {
            Ok(added)
        }
    }

    /// Remove the most recently added frame. No-op while a stack is running.
    pub fn remove_last(&mut self) -> bool {
        if self.running {
            return false;
        }
        if self.frames.pop().is_some() {
            self.invalidate_result();
            true
        } else {
            false
        }
    }

    /// Remove all frames and results. No-op while a stack is running.
    pub fn clear(&mut self) {
        if self.running {
            return;
        }
        self.frames.clear();
        self.invalidate_result();
        self.progress = (0, 0);
    }

    /// Start stacking the collected frames in a background thread. Refuses when
    /// a job is already running or fewer than two frames are present.
    pub fn start_stack(&mut self) -> Result<(), String> {
        if self.running {
            return Err("A focus stack is already running.".into());
        }
        if self.frames.len() < 2 {
            return Err("Add at least two frames at different focus planes.".into());
        }
        let cfg = EdfConfig {
            align: self.align,
            blend: self.blend,
            ..EdfConfig::default()
        };
        let mut images = Vec::with_capacity(self.frames.len());
        for f in &self.frames {
            let img = RgbaImage::new(f.width, f.height, f.rgba.as_ref().clone())
                .map_err(|e| format!("Could not prepare frame: {e}"))?;
            images.push(img);
        }
        let total = images.len();
        let (tx, rx) = mpsc::channel::<StackEvent>();
        let handle = std::thread::Builder::new()
            .name("om-edf-stack".into())
            .spawn(move || {
                let started = Instant::now();
                let outcome = om_edf::focus_stack_with_progress(&images, &cfg, &|done, total| {
                    let _ = tx.send(StackEvent::Progress { done, total });
                });
                let elapsed_ms = started.elapsed().as_millis();
                let payload = outcome
                    .map(|r| StackDone {
                        image: r.image,
                        depth_map: r.depth_map,
                        frame_index_map: r.frame_index_map,
                        used_frames: r.used_frames,
                        alignment: r.alignment,
                        elapsed_ms,
                        blended: cfg.blend,
                    })
                    .map_err(|e| e.to_string());
                let _ = tx.send(StackEvent::Done(payload));
            });
        let handle = match handle {
            Ok(h) => h,
            Err(e) => return Err(format!("Could not start the stacking thread: {e}")),
        };
        // The thread is detached; we only join it implicitly by draining the
        // channel until `Done` (or the sender disconnects).
        drop(handle);
        self.rx = Some(rx);
        self.running = true;
        self.progress = (0, total);
        self.error = None;
        Ok(())
    }

    /// Drain background job events without blocking. Call once per UI frame.
    pub fn poll_processing(&mut self) -> PollUpdate {
        let mut update = PollUpdate::default();
        while let Some(rx) = self.rx.as_ref() {
            match rx.try_recv() {
                Ok(StackEvent::Progress { done, total }) => {
                    if self.progress != (done, total) {
                        self.progress = (done, total);
                        update.changed = true;
                    }
                }
                Ok(StackEvent::Done(payload)) => {
                    self.rx = None;
                    self.running = false;
                    update.changed = true;
                    match payload {
                        Ok(done) => {
                            self.progress = (done.used_frames, done.used_frames);
                            let serial = self.next_result_serial;
                            self.next_result_serial += 1;
                            let used = done.used_frames;
                            let elapsed = done.elapsed_ms;
                            self.result = Some(StackResult {
                                serial,
                                image: done.image,
                                depth_map: done.depth_map,
                                frame_index_map: done.frame_index_map,
                                used_frames: done.used_frames,
                                alignment: done.alignment,
                                elapsed_ms: done.elapsed_ms,
                                blended: done.blended,
                            });
                            self.result_view = ResultView::Stacked;
                            self.error = None;
                            update.just_finished = Some(Ok((used, elapsed)));
                        }
                        Err(msg) => {
                            self.error = Some(msg.clone());
                            update.just_finished = Some(Err(msg));
                        }
                    }
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.rx = None;
                    if self.running {
                        self.running = false;
                        let msg = "Focus stacking stopped unexpectedly (worker thread ended)."
                            .to_string();
                        self.error = Some(msg.clone());
                        update.changed = true;
                        update.just_finished = Some(Err(msg));
                    }
                    break;
                }
            }
        }
        update
    }
}

// ---------------------------------------------------------------------------
// Naming + export helpers
// ---------------------------------------------------------------------------

/// Which PNG export is being named / saved.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaveKind {
    Stack,
    Depth,
}

impl SaveKind {
    pub fn prefix(self) -> &'static str {
        match self {
            SaveKind::Stack => "focus_stack",
            SaveKind::Depth => "focus_stack_depth",
        }
    }

    /// Dialog title for Save-As.
    pub fn dialog_title(self) -> &'static str {
        match self {
            SaveKind::Stack => "Save focus stack PNG",
            SaveKind::Depth => "Save depth map PNG",
        }
    }
}

/// Default file name for a stack / depth export: `focus_stack_<slug>.png` or
/// `focus_stack_depth_<slug>.png` (`slug` is usually `YYYYMMDD_HHMMSS` UTC).
pub fn default_save_name(kind: SaveKind, slug: &str) -> String {
    format!("{}_{slug}.png", kind.prefix())
}

/// `dir/<default name>`, adding `_2`, `_3`, … when it already exists.
pub fn unique_save_path(dir: &Path, kind: SaveKind, slug: &str) -> PathBuf {
    crate::board_scan::unique_path(dir, &default_save_name(kind, slug))
}

/// Folder that Save-As dialogs start in: the active library root, so a saved
/// stack appears in Library → Images after a refresh.
pub fn default_save_dir() -> PathBuf {
    crate::library::library_root()
}

fn save_rgba_png(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    path: &Path,
) -> Result<(), String> {
    let img = image::RgbaImage::from_raw(width, height, rgba).ok_or_else(|| {
        format!(
            "Could not prepare {width}x{height} image for {}.",
            path.display()
        )
    })?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!("Could not create {}: {e}", parent.display())
            })?;
        }
    }
    img.save(path)
        .map_err(|e| format!("Could not save {}: {e}", path.display()))
}

/// Write the all-in-focus composite as an RGBA PNG.
pub fn save_result_png(result: &StackResult, path: &Path) -> Result<(), String> {
    save_rgba_png(
        result.image.width,
        result.image.height,
        result.image.rgba.clone(),
        path,
    )
}

/// Write the depth (focus-plane) map as an RGBA PNG.
pub fn save_depth_png(result: &StackResult, path: &Path) -> Result<(), String> {
    save_rgba_png(
        result.depth_map.width,
        result.depth_map.height,
        result.depth_map.rgba.clone(),
        path,
    )
}

// ---------------------------------------------------------------------------
// Thumbnail helper
// ---------------------------------------------------------------------------

/// Fit `(w, h)` inside `max_dim` on the long side, keeping aspect ratio.
fn fit_dims(w: u32, h: u32, max_dim: u32) -> (u32, u32) {
    let long = w.max(h);
    if long <= max_dim || long == 0 {
        return (w, h);
    }
    let s = max_dim as f64 / long as f64;
    (
        ((w as f64 * s).round() as u32).max(1),
        ((h as f64 * s).round() as u32).max(1),
    )
}

/// Area-averaged thumbnail so its long side is at most `max_dim`.
fn make_thumb(width: u32, height: u32, rgba: &[u8]) -> ThumbData {
    let (tw, th) = fit_dims(width, height, FRAME_THUMB_MAX_DIM);
    if (tw, th) == (width, height) {
        return ThumbData {
            width: tw,
            height: th,
            rgba: rgba.to_vec(),
        };
    }
    let sw = width as usize;
    let sh = height as usize;
    let sx = sw as f64 / tw as f64;
    let sy = sh as f64 / th as f64;
    let mut out = vec![0u8; tw as usize * th as usize * 4];
    for oy in 0..th as usize {
        let y0 = ((oy as f64 * sy).floor() as usize).min(sh.saturating_sub(1));
        let y1 = (((oy + 1) as f64 * sy).ceil() as usize).clamp(y0 + 1, sh);
        for ox in 0..tw as usize {
            let x0 = ((ox as f64 * sx).floor() as usize).min(sw.saturating_sub(1));
            let x1 = (((ox + 1) as f64 * sx).ceil() as usize).clamp(x0 + 1, sw);
            let mut sum = [0u64; 4];
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * sw + x) * 4;
                    for (c, acc) in sum.iter_mut().enumerate() {
                        *acc += rgba[i + c] as u64;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            let o = (oy * tw as usize + ox) * 4;
            for (c, acc) in sum.iter().enumerate() {
                out[o + c] = ((*acc + n / 2) / n) as u8;
            }
        }
    }
    ThumbData {
        width: tw,
        height: th,
        rgba: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::Frame;
    use std::time::{Duration, Instant as StdInstant};

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "om-focus-stack-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Separable box blur (clamped edges) on RGBA pixels.
    fn box_blur(w: u32, h: u32, src: &[u8], r: u32) -> Vec<u8> {
        let (w, h, r) = (w as usize, h as usize, r as i64);
        let mut tmp = vec![0u8; src.len()];
        let mut out = vec![0u8; src.len()];
        let n = (2 * r + 1) as u32;
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0u32; 4];
                for dx in -r..=r {
                    let sx = (x as i64 + dx).clamp(0, w as i64 - 1) as usize;
                    let i = (y * w + sx) * 4;
                    for c in 0..4 {
                        sum[c] += src[i + c] as u32;
                    }
                }
                let o = (y * w + x) * 4;
                for c in 0..4 {
                    tmp[o + c] = (sum[c] / n) as u8;
                }
            }
        }
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0u32; 4];
                for dy in -r..=r {
                    let sy = (y as i64 + dy).clamp(0, h as i64 - 1) as usize;
                    let i = (sy * w + x) * 4;
                    for c in 0..4 {
                        sum[c] += tmp[i + c] as u32;
                    }
                }
                let o = (y * w + x) * 4;
                for c in 0..4 {
                    out[o + c] = (sum[c] / n) as u8;
                }
            }
        }
        out
    }

    /// Synthetic frame: `bands` vertical bands; only band `sharp` is in focus
    /// (crisp checker), every other band is heavily blurred.
    fn band_frame(w: u32, h: u32, bands: u32, sharp: u32) -> Vec<u8> {
        // Common low-frequency gradient (survives blur, pins alignment to zero
        // shift) plus a 2-px checker whose contrast the blur removes.
        let mut crisp = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let wave = ((x as f32 * 0.23).sin() * (y as f32 * 0.19).cos()
                    + (x as f32 * 0.11 + y as f32 * 0.07).sin())
                    * 0.5;
                let base = 127.5 + 90.0 * wave;
                let delta: f32 = if (x + y) % 2 == 0 { 55.0 } else { -55.0 };
                let v = (base + delta).round().clamp(0.0, 255.0) as u8;
                let i = ((y * w + x) * 4) as usize;
                crisp[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let blurred = box_blur(w, h, &box_blur(w, h, &crisp, 4), 4);
        let mut out = blurred.clone();
        for y in 0..h {
            for x in 0..w {
                let band = ((x * bands) / w).min(bands - 1);
                if band == sharp {
                    let i = ((y * w + x) * 4) as usize;
                    out[i..i + 4].copy_from_slice(&crisp[i..i + 4]);
                }
            }
        }
        out
    }

    fn synthetic_display_frame(
        seq: u64,
        w: u32,
        h: u32,
        bands: u32,
        sharp: u32,
    ) -> Frame {
        let rgba = band_frame(w, h, bands, sharp);
        Frame::new(
            "fake",
            seq,
            seq * 1_000_000,
            w,
            h,
            om_core::PixelFormat::Rgba8,
            bytes::Bytes::from(rgba),
        )
    }

    fn majority_winner(result: &StackResult, x0: u32, x1: u32, y0: u32, y1: u32) -> u8 {
        let mut counts = [0usize; 4];
        for y in y0..y1 {
            for x in x0..x1 {
                let idx = result.frame_index_map[(y * result.width() + x) as usize] as usize;
                counts[idx.min(3)] += 1;
            }
        }
        let mut best = 0;
        for i in 1..4 {
            if counts[i] > counts[best] {
                best = i;
            }
        }
        best as u8
    }

    fn wait_for_result(state: &mut FocusStackState, timeout: Duration) -> PollUpdate {
        let deadline = StdInstant::now() + timeout;
        let mut finished: Option<PollUpdate> = None;
        while StdInstant::now() < deadline {
            let upd = state.poll_processing();
            if upd.just_finished.is_some() {
                finished = Some(upd);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let upd = finished.expect("stack job did not finish in time");
        assert!(!state.running, "state must stop running after completion");
        upd
    }

    #[test]
    fn add_from_display_validates_dims_and_builds_thumbs() {
        let mut st = FocusStackState::default();
        assert_eq!(st.count(), 0);
        assert_eq!(st.dims(), None);

        let f0 = synthetic_display_frame(1, 200, 100, 2, 0);
        let idx = st.add_from_display(&f0).unwrap();
        assert_eq!(idx, 0);
        assert_eq!(st.count(), 1);
        assert_eq!(st.dims(), Some((200, 100)));
        let thumb = st.frames[0].thumb.as_ref().expect("thumb built");
        assert_eq!(thumb.width.max(thumb.height), FRAME_THUMB_MAX_DIM);
        assert_eq!((thumb.width, thumb.height), (96, 48));
        assert_eq!(thumb.rgba.len(), 96 * 48 * 4);
        assert_eq!(st.frames[0].source, FrameSource::Live);

        // Same size is accepted.
        let f1 = synthetic_display_frame(2, 200, 100, 2, 1);
        assert_eq!(st.add_from_display(&f1).unwrap(), 1);
        assert_eq!(st.count(), 2);

        // Different size is rejected with the helpful message.
        let f2 = synthetic_display_frame(3, 120, 80, 2, 0);
        let err = st.add_from_display(&f2).unwrap_err();
        assert!(
            err.contains("same size") && err.contains("200x100") && err.contains("120x80"),
            "unexpected error: {err}"
        );
        assert_eq!(st.count(), 2);

        // Wrong pixel format is rejected.
        let mut bad = synthetic_display_frame(4, 200, 100, 2, 0);
        bad.format = om_core::PixelFormat::Bgr24;
        assert!(st.add_from_display(&bad).is_err());

        // Buffer length validation on the raw entry point.
        let err = st
            .add_frame_from_rgba(200, 100, vec![0u8; 10], FrameSource::Live)
            .unwrap_err();
        assert!(err.contains("does not match"), "unexpected error: {err}");
    }

    #[test]
    fn frame_cap_remove_last_and_clear() {
        let mut st = FocusStackState::default();
        for i in 0..MAX_STACK_FRAMES {
            st.add_frame_from_rgba(
                8,
                8,
                vec![(i * 4) as u8; 8 * 8 * 4],
                FrameSource::Live,
            )
            .unwrap();
        }
        assert_eq!(st.count(), MAX_STACK_FRAMES);
        let err = st
            .add_frame_from_rgba(8, 8, vec![0u8; 8 * 8 * 4], FrameSource::Live)
            .unwrap_err();
        assert!(err.contains(&MAX_STACK_FRAMES.to_string()), "unexpected: {err}");

        assert!(st.remove_last());
        assert_eq!(st.count(), MAX_STACK_FRAMES - 1);
        st.add_frame_from_rgba(8, 8, vec![0u8; 8 * 8 * 4], FrameSource::Live)
            .unwrap();
        assert_eq!(st.count(), MAX_STACK_FRAMES);

        st.clear();
        assert_eq!(st.count(), 0);
        assert_eq!(st.dims(), None);
        assert!(!st.remove_last());
    }

    #[test]
    fn add_files_decodes_pngs_and_reports_bad_files() {
        let dir = unique_temp_dir("files");
        let mut st = FocusStackState::default();

        // Write two same-size PNGs.
        let mut paths = Vec::new();
        for (i, sharp) in [0u32, 1].into_iter().enumerate() {
            let rgba = band_frame(64, 48, 2, sharp);
            let img = image::RgbaImage::from_raw(64, 48, rgba).unwrap();
            let p = dir.join(format!("frame_{i}.png"));
            img.save(&p).unwrap();
            paths.push(p);
        }
        assert_eq!(st.add_files(&paths).unwrap(), 2);
        assert_eq!(st.count(), 2);
        assert_eq!(st.dims(), Some((64, 48)));
        assert!(matches!(st.frames[0].source, FrameSource::File(_)));

        // Corrupt file alone is rejected with a useful message.
        let bad = dir.join("broken.png");
        std::fs::write(&bad, b"not a png at all").unwrap();
        let mut st2 = FocusStackState::default();
        let err = st2.add_files(std::slice::from_ref(&bad)).unwrap_err();
        assert!(err.contains("broken.png"), "unexpected error: {err}");
        assert_eq!(st2.count(), 0);

        // Mixed batch keeps the good file and reports the bad one.
        let mut st3 = FocusStackState::default();
        let err = st3.add_files(&[paths[0].clone(), bad.clone()]).unwrap_err();
        assert!(err.contains("Added 1"), "unexpected error: {err}");
        assert_eq!(st3.count(), 1);

        // Wrong-size file stops the batch.
        let other = dir.join("other.png");
        image::RgbaImage::from_raw(30, 20, vec![0u8; 30 * 20 * 4])
            .unwrap()
            .save(&other)
            .unwrap();
        let mut st4 = FocusStackState::default();
        let err = st4.add_files(&[paths[0].clone(), other]).unwrap_err();
        assert!(err.contains("same size") && err.contains("64x48"), "unexpected: {err}");
        assert_eq!(st4.count(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_requires_two_frames_and_refuses_while_running() {
        let mut st = FocusStackState::default();
        let msg = st.start_stack().unwrap_err();
        assert!(msg.contains("at least two frames"), "unexpected: {msg}");

        st.add_from_display(&synthetic_display_frame(1, 120, 80, 2, 0))
            .unwrap();
        let msg = st.start_stack().unwrap_err();
        assert!(msg.contains("at least two frames"), "unexpected: {msg}");

        st.add_from_display(&synthetic_display_frame(2, 120, 80, 2, 1))
            .unwrap();
        st.start_stack().unwrap();
        assert!(st.running);
        // Second start while the job is in flight is refused.
        let msg = st.start_stack().unwrap_err();
        assert!(msg.contains("already running"), "unexpected: {msg}");
        let upd = wait_for_result(&mut st, Duration::from_secs(10));
        assert!(upd.just_finished.unwrap().is_ok());
        assert!(st.result.is_some());
    }

    #[test]
    fn full_pipeline_three_bands_exports_and_library_scan() {
        let dir = unique_temp_dir("pipeline");
        let w = 120u32;
        let h = 80u32;
        let bands = 3u32;

        let mut st = FocusStackState::default();
        for i in 0..bands {
            let fr = synthetic_display_frame(i as u64 + 1, w, h, bands, i);
            st.add_from_display(&fr).unwrap();
        }
        assert_eq!(st.count(), 3);
        assert_eq!(st.dims(), Some((w, h)));
        st.start_stack().unwrap();

        let upd = wait_for_result(&mut st, Duration::from_secs(10));
        let (used, _ms) = upd.just_finished.unwrap().unwrap();
        assert_eq!(used, 3);
        assert!(st.error.is_none());

        let result = st.result.as_ref().expect("result present");
        assert_eq!((result.width(), result.height()), (w, h));
        assert_eq!(result.used_frames, 3);
        assert_eq!(result.alignment.len(), 3);
        assert_eq!((result.depth_map.width, result.depth_map.height), (w, h));
        assert_eq!(result.frame_index_map.len(), (w * h) as usize);
        assert_eq!(result.blended, BlendMode::Smooth);

        // Each band interior picks its own sharp frame.
        assert_eq!(majority_winner(result, 8, 32, 8, 72), 0);
        assert_eq!(majority_winner(result, 48, 72, 8, 72), 1);
        assert_eq!(majority_winner(result, 88, 112, 8, 72), 2);

        // Changing options clears the stale result.
        st.set_blend(BlendMode::Sharpest);
        assert!(st.result.is_none());

        // Re-run with Sharpest and verify the blend mode is recorded.
        st.start_stack().unwrap();
        let upd = wait_for_result(&mut st, Duration::from_secs(10));
        assert!(upd.just_finished.unwrap().is_ok());
        let result = st.result.as_ref().unwrap();
        assert_eq!(result.blended, BlendMode::Sharpest);

        // Export composite and depth map into a temp library root.
        let stack_path = unique_save_path(&dir, SaveKind::Stack, "20260102_030405");
        let depth_path = dir.join(default_save_name(SaveKind::Depth, "20260102_030405"));
        assert_eq!(
            stack_path.file_name().unwrap().to_string_lossy(),
            "focus_stack_20260102_030405.png"
        );
        assert_eq!(
            depth_path.file_name().unwrap().to_string_lossy(),
            "focus_stack_depth_20260102_030405.png"
        );
        save_result_png(result, &stack_path).unwrap();
        save_depth_png(result, &depth_path).unwrap();
        // A second export with the same slug gets a unique name.
        let again = unique_save_path(&dir, SaveKind::Stack, "20260102_030405");
        assert_ne!(again, stack_path);
        save_result_png(result, &again).unwrap();

        // Decode both exports.
        let decoded = image::open(&stack_path).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (w, h));
        assert_eq!(decoded.into_raw(), result.image.rgba);
        let depth = image::open(&depth_path).unwrap().to_rgba8();
        assert_eq!(depth.dimensions(), (w, h));
        assert!(
            depth.pixels().all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255),
            "depth map must be opaque grayscale"
        );

        // Library scan lists the saved stack under images.
        let index = crate::library::scan_library(&dir);
        let names: Vec<String> = index.images.iter().map(|e| e.name.clone()).collect();
        assert!(names.iter().any(|n| n == "focus_stack_20260102_030405.png"), "{names:?}");
        assert!(names.iter().any(|n| n == "focus_stack_depth_20260102_030405.png"));

        // Alignment disabled: frame 0 stays the identity reference, every
        // other frame reports aligned = false.
        st.set_align(false);
        st.start_stack().unwrap();
        wait_for_result(&mut st, Duration::from_secs(10));
        let result = st.result.as_ref().unwrap();
        assert_eq!(result.alignment.len(), 3);
        assert!(result.alignment[0].aligned);
        assert!(!result.alignment[1..].iter().any(|a| a.aligned));
        assert_eq!(result.aligned_count(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_save_name_formats() {
        assert_eq!(
            default_save_name(SaveKind::Stack, "20260102_030405"),
            "focus_stack_20260102_030405.png"
        );
        assert_eq!(
            default_save_name(SaveKind::Depth, "20260102_030405"),
            "focus_stack_depth_20260102_030405.png"
        );
    }
}
