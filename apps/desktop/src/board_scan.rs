//! Board Scan (tile stitching) and two-sided front/back alignment state.
//!
//! Everything in this module is UI-independent so the whole workflow can be
//! tested headless:
//!
//! * [`BoardSide`] / [`SideScan`] — one independent `om_stitch::StitchSession`
//!   per board side, with friendly error mapping, cached preview and cached
//!   full-resolution composite.
//! * [`BoardScanState`] — the two sides, the active side, mode/auto-capture
//!   flags and a live overlap hint derived from phase correlation between the
//!   last accepted tile and the current live frame.
//! * [`TwoSidedState`] — the front/back composites, the registration
//!   transform (`om_align::MirrorTransform`), auto / manual alignment, nudges,
//!   a cached overlay preview and PNG/JSON exports.
//!
//! UI painting lives in `board_scan_ui.rs`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use om_align::{
    align_sides, apply_manual_pairs, detect_holes, overlay, warp_image, AlignConfig, AlignError,
    AlignMethod, AlignmentMethod, AlignmentResult, DetectedHole, HoleDetectionConfig,
    MirrorTransform, RgbaImage as AlignImage,
};
use om_core::frame::{Frame, PixelFormat};
use om_stitch::{
    phase_correlation_shift, RgbaImage as StitchImage, StitchConfig, StitchError, StitchSession,
    TilePlacement,
};
use serde::{Deserialize, Serialize};

use crate::library::{self, LibraryBoardRef};

/// Long side of the mosaic preview shown in the Board Scan panel.
pub const PANEL_PREVIEW_MAX_DIM: u32 = 1024;
/// Long side of the overlay preview in the two-sided alignment window.
pub const ALIGN_PREVIEW_MAX_DIM: u32 = 1400;
/// Long side of the raw side images uploaded as textures for manual picking.
pub const PANE_TEXTURE_MAX_DIM: u32 = 1200;
/// Minimum interval between two live overlap estimates.
pub const OVERLAP_ESTIMATE_INTERVAL_S: f64 = 0.4;
/// Minimum interval between two live preview feature-match attempts.
pub const PREVIEW_MATCH_INTERVAL_S: f64 = 0.18;
/// A failed preview match keeps the previous match for this long so the ghost
/// does not flicker while the board is moving.
pub const PREVIEW_MATCH_GRACE_S: f64 = 0.55;
/// Default opacity of the translucent live ghost over the scan preview.
pub const PREVIEW_OPACITY_DEFAULT: f32 = 0.45;
/// Allowed range for the live ghost opacity.
pub const PREVIEW_OPACITY_MIN: f32 = 0.15;
pub const PREVIEW_OPACITY_MAX: f32 = 0.85;
/// How long a moved, steady scene must stay still before auto-capture fires.
pub const AUTO_STABLE_S: f64 = 0.8;
/// Cyan X-ray tint used for the aligned back side (overlay + exports).
pub const BACK_TINT: [u8; 3] = [0x5A, 0xD1, 0xE6];

const OVERLAP_WORK_DIM: u32 = 320;
/// Minimum overlap (fraction of the smaller tile) that is likely to stitch.
const OVERLAP_MIN_FRACTION: f32 = 0.12;
/// Above this fraction the view is essentially the last tile again.
const OVERLAP_COVERED_FRACTION: f32 = 0.94;
const OVERLAP_MIN_NCC: f32 = 0.30;
const OVERLAP_MIN_PEAK_RATIO: f32 = 1.10;

/// Mean absolute gray-level difference (0..255) that counts as "the board
/// moved" relative to the last accepted tile.
const AUTO_MOVE_DIFF: f32 = 6.0;
/// Frame-to-frame mean absolute difference below which the scene is "steady".
const AUTO_STILL_DIFF: f32 = 2.5;
/// A failed auto-capture is not retried until the scene changed by at least
/// this much relative to the attempted frame.
const AUTO_RETRY_DIFF: f32 = 3.0;
const AUTO_THUMB_SIDE: u32 = 32;

// ---------------------------------------------------------------------------
// Friendly error text
// ---------------------------------------------------------------------------

/// Map an `om-stitch` error to an actionable, user-facing sentence.
pub fn friendly_stitch_error(e: &StitchError) -> String {
    match e {
        StitchError::NoOverlap | StitchError::Unreliable { .. } => {
            "No overlap found — move the board so it overlaps the previous tile (~30–50%) and shows new area. If the background is fixed while only the board moves, make the board fill more of the frame.".into()
        }
        StitchError::NoMovement => {
            "No movement detected — this view matches the previous tile and isn't sharper. Move the board to a new overlapping area (~30–50%), or refocus and capture again to upgrade sharpness if the new view is sharper. If the camera is frozen, press Space to unfreeze.".into()
        }
        StitchError::TooFewFeatures(_) => {
            "Not enough texture/detail to match — add light or overlap more of the board.".into()
        }
        StitchError::TooMuchRotationOrScale => {
            "Too much rotation/zoom change — keep rotation under ~15° and don't change zoom."
                .into()
        }
        StitchError::CanvasTooLarge { w, h } => format!(
            "Mosaic canvas would be {w}×{h} px — over the size limit. Reset this side or undo tiles."
        ),
        StitchError::NoTiles => "No tiles captured yet — capture a first tile.".into(),
        StitchError::InvalidImage(msg) => format!("This frame can't be used as a tile ({msg})."),
        StitchError::UnsafeTransform => {
            "The last tile placement was unstable — undo the last tile and try a different overlap."
                .into()
        }
        StitchError::Io(msg) => format!("Stitching failed: {msg}"),
    }
}

/// Toast title + detail for an accepted Board Scan tile. Pure so the
/// sharpness-upgrade / phase-correlation wording is unit-tested.
pub fn capture_report(side: BoardSide, n: usize, p: &TilePlacement) -> (String, String) {
    if p.index == 0 {
        (
            format!("{} side · first tile captured", side.label()),
            "Move the board ~30–50% and capture the next tile (F7).".into(),
        )
    } else if p.method == om_stitch::AlignmentMethod::SharpnessUpgrade {
        (
            format!("{} side · sharper tile {n} merged", side.label()),
            "Same-position capture upgraded the stitch with sharper pixels.".into(),
        )
    } else {
        let method = match p.method {
            om_stitch::AlignmentMethod::PhaseCorrelation => " · phase correlation",
            om_stitch::AlignmentMethod::SharpnessUpgrade => " · sharpness upgrade",
            _ => "",
        };
        (
            format!("{} side · tile {n} stitched", side.label()),
            format!(
                "conf {:.2} · overlap {:.0}% · rot {:.1}°{method}",
                p.confidence,
                p.overlap_fraction * 100.0,
                p.rotation_deg
            ),
        )
    }
}

/// Map an `om-align` error to an actionable, user-facing sentence.
pub fn friendly_align_error(e: &AlignError) -> String {
    match e {
        AlignError::ImageTooSmall => "The composite is too small to align.".into(),
        AlignError::MaskNotFound => {
            "Could not find the board outline — try Holes or Manual pick.".into()
        }
        AlignError::NotEnoughFeatures => {
            "Not enough matching holes/features — try another method or Manual pick.".into()
        }
        AlignError::LowConfidence { best } => match best {
            Some(b) => format!(
                "Alignment confidence too low (best {b:.2}) — try another method or Manual pick."
            ),
            None => "Alignment confidence too low — try another method or Manual pick.".into(),
        },
        AlignError::DegeneratePoints => {
            "The picked points are coincident or collinear — pick more spread-out holes.".into()
        }
        AlignError::SingularTransform => {
            "The alignment transform is singular — pick points further apart.".into()
        }
        AlignError::InvalidInput(m) => format!("Invalid alignment input: {m}"),
    }
}

// ---------------------------------------------------------------------------
// Frames -> engine images
// ---------------------------------------------------------------------------

/// Validate an RGBA8 [`Frame`] and copy it into an `om_stitch::RgbaImage`.
pub fn frame_to_stitch_image(frame: &Frame) -> Result<StitchImage, String> {
    if frame.format != PixelFormat::Rgba8 {
        return Err(friendly_stitch_error(&StitchError::InvalidImage(format!(
            "frame format {} is not RGBA8",
            frame.format
        ))));
    }
    let need = frame.width as u64 * frame.height as u64 * 4;
    if frame.width == 0 || frame.height == 0 || frame.data.len() as u64 != need {
        return Err(friendly_stitch_error(&StitchError::InvalidImage(format!(
            "frame buffer is {} bytes for {}×{} RGBA",
            frame.data.len(),
            frame.width,
            frame.height
        ))));
    }
    StitchImage::new(
        frame.width,
        frame.height,
        frame.data[..need as usize].to_vec(),
    )
    .map_err(|e| friendly_stitch_error(&e))
}

/// Convert an `om_stitch::RgbaImage` into the `om_align` image type.
pub fn stitch_to_align_image(img: StitchImage) -> Result<AlignImage, String> {
    AlignImage::from_rgba(img.width, img.height, img.rgba)
        .map_err(|e| format!("invalid mosaic image: {e}"))
}

// ---------------------------------------------------------------------------
// Board side + per-side state
// ---------------------------------------------------------------------------

/// Which side of the board is being scanned.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum BoardSide {
    Front,
    Back,
}

impl BoardSide {
    pub const ALL: [BoardSide; 2] = [BoardSide::Front, BoardSide::Back];

    pub fn index(self) -> usize {
        match self {
            BoardSide::Front => 0,
            BoardSide::Back => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BoardSide::Front => "Front",
            BoardSide::Back => "Back",
        }
    }

    pub fn lower(self) -> &'static str {
        match self {
            BoardSide::Front => "front",
            BoardSide::Back => "back",
        }
    }
}

/// State of one side of the board: its stitch session plus caches.
pub struct SideScan {
    pub session: StitchSession,
    pub last_placement: Option<TilePlacement>,
    pub last_error: Option<String>,
    /// Cached panel preview (`render_preview(PANEL_PREVIEW_MAX_DIM)`).
    pub preview: Option<StitchImage>,
    pub preview_dirty: bool,
    /// Bumped every time `preview` is (re)built; texture cache key.
    pub preview_version: u64,
    /// Bumped on every tile change; cache key for composites / alignment.
    pub generation: u64,
    composite: Option<StitchImage>,
    composite_generation: u64,
    /// PNG written by "Finish side".
    pub finished_path: Option<PathBuf>,
}

impl Default for SideScan {
    fn default() -> Self {
        Self::new()
    }
}

impl SideScan {
    pub fn new() -> Self {
        Self {
            session: StitchSession::new(StitchConfig::default()),
            last_placement: None,
            last_error: None,
            preview: None,
            preview_dirty: false,
            preview_version: 0,
            generation: 0,
            composite: None,
            composite_generation: u64::MAX,
            finished_path: None,
        }
    }

    pub fn tile_count(&self) -> usize {
        self.session.tile_count()
    }

    /// Register a captured frame as the next tile of this side.
    ///
    /// On error the session, preview and placement are left untouched and
    /// `last_error` holds the friendly message.
    pub fn capture(&mut self, frame: &Frame) -> Result<TilePlacement, String> {
        let image = match frame_to_stitch_image(frame) {
            Ok(img) => img,
            Err(msg) => {
                self.last_error = Some(msg.clone());
                return Err(msg);
            }
        };
        match self.session.add_tile(image) {
            Ok(p) => {
                self.last_placement = Some(p.clone());
                self.last_error = None;
                self.preview_dirty = true;
                self.generation = self.generation.wrapping_add(1);
                self.composite = None;
                self.finished_path = None;
                Ok(p)
            }
            Err(e) => {
                let msg = friendly_stitch_error(&e);
                self.last_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    /// Remove the most recent tile. Returns `false` when the side is empty.
    pub fn undo_last(&mut self) -> bool {
        if self.session.remove_last() {
            self.last_placement = self.session.placements().last().cloned();
            self.last_error = None;
            self.preview_dirty = true;
            self.generation = self.generation.wrapping_add(1);
            self.composite = None;
            self.finished_path = None;
            true
        } else {
            false
        }
    }

    /// Forget all tiles of this side.
    pub fn reset(&mut self) {
        self.session.reset();
        self.last_placement = None;
        self.last_error = None;
        self.preview = None;
        self.preview_dirty = false;
        self.preview_version = self.preview_version.wrapping_add(1);
        self.generation = self.generation.wrapping_add(1);
        self.composite = None;
        self.finished_path = None;
    }

    /// Rebuild the cached panel preview when tiles changed since the last call.
    pub fn ensure_preview(&mut self) {
        if !self.preview_dirty {
            return;
        }
        self.preview_dirty = false;
        self.preview_version = self.preview_version.wrapping_add(1);
        if self.session.tile_count() == 0 {
            self.preview = None;
            return;
        }
        match self.session.render_preview(PANEL_PREVIEW_MAX_DIM) {
            Ok(img) => self.preview = Some(img),
            Err(e) => {
                self.preview = None;
                self.last_error = Some(friendly_stitch_error(&e));
            }
        }
    }

    /// Take the cached full-resolution composite when it is still valid.
    fn take_cached_composite(&mut self) -> Option<StitchImage> {
        if let Some(c) = self.composite.take() {
            if self.composite_generation == self.generation {
                return Some(c);
            }
        }
        None
    }

    fn cache_composite(&mut self, img: StitchImage) {
        self.composite_generation = self.generation;
        self.composite = Some(img);
    }
}

// ---------------------------------------------------------------------------
// Live overlap estimate
// ---------------------------------------------------------------------------

/// Hint about how the current live view overlaps the last accepted tile.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlapEstimate {
    /// Shift of the live view relative to the last tile in working pixels
    /// (positive = the live content moved right/down).
    pub shift_px: [f32; 2],
    /// Approximate overlap of the two tile rectangles, fraction of the smaller
    /// tile's area.
    pub overlap_fraction: f32,
    /// True when capturing now is likely to succeed and adds new area.
    pub ready: bool,
    /// Short user-facing hint.
    pub hint: String,
    /// Phase-correlation normalised cross-correlation of the estimate.
    pub ncc: f32,
}

/// Nearest-neighbour downscale to grayscale RGBA (for phase correlation).
fn gray_work(img: &StitchImage, max_dim: u32) -> StitchImage {
    let long = img.width.max(img.height).max(1);
    let step = long.div_ceil(max_dim.max(1)).max(1);
    let w = img.width.div_ceil(step).max(1);
    let h = img.height.div_ceil(step).max(1);
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    let sw = img.width as usize;
    for oy in 0..h {
        let sy = ((oy * step) as usize).min(img.height as usize - 1);
        for ox in 0..w {
            let sx = ((ox * step) as usize).min(sw - 1);
            let i = (sy * sw + sx) * 4;
            let l = ((img.rgba[i] as u32 * 77 + img.rgba[i + 1] as u32 * 150 + img.rgba[i + 2] as u32 * 29)
                >> 8) as u8;
            let o = ((oy * w + ox) as usize) * 4;
            rgba[o] = l;
            rgba[o + 1] = l;
            rgba[o + 2] = l;
            rgba[o + 3] = 255;
        }
    }
    StitchImage {
        width: w,
        height: h,
        rgba,
    }
}

/// Estimate how `live` overlaps `tile` using phase correlation on small
/// grayscale working images. Returns `None` when the estimate is not reliable.
pub fn estimate_live_overlap(tile: &StitchImage, live: &Frame) -> Option<OverlapEstimate> {
    let live_img = frame_to_stitch_image(live).ok()?;
    let a = gray_work(tile, OVERLAP_WORK_DIM);
    let b = gray_work(&live_img, OVERLAP_WORK_DIM);
    if a.width < 32 || a.height < 32 || b.width < 32 || b.height < 32 {
        return None;
    }
    let est = phase_correlation_shift(&a, &b).ok()?;
    if !est.shift_x.is_finite() || !est.shift_y.is_finite() {
        return None;
    }
    if est.ncc < OVERLAP_MIN_NCC || est.peak_ratio < OVERLAP_MIN_PEAK_RATIO {
        return None;
    }
    // Content at b(x, y) corresponds to a(x - shift_x, y - shift_y), so the
    // live view's rectangle starts at (-shift_x, -shift_y) in a's frame.
    let (aw, ah) = (a.width as f64, a.height as f64);
    let (bw, bh) = (b.width as f64, b.height as f64);
    let x0 = -est.shift_x;
    let y0 = -est.shift_y;
    let ix = (aw.min(x0 + bw) - 0.0f64.max(x0)).max(0.0);
    let iy = (ah.min(y0 + bh) - 0.0f64.max(y0)).max(0.0);
    let min_area = (aw * ah).min(bw * bh);
    let fraction = if min_area > 0.0 {
        ((ix * iy) / min_area).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

    let (ready, hint) = if fraction > OVERLAP_COVERED_FRACTION {
        (false, "Already covered — pan further to a new area".to_string())
    } else if fraction >= OVERLAP_MIN_FRACTION {
        (
            true,
            format!("Overlap est. {:.0}% — ready", fraction * 100.0),
        )
    } else {
        (
            false,
            "Move to overlap the previous tile (~30–50%)".to_string(),
        )
    };
    Some(OverlapEstimate {
        shift_px: [est.shift_x as f32, est.shift_y as f32],
        overlap_fraction: fraction,
        ready,
        hint,
        ncc: est.ncc,
    })
}

// ---------------------------------------------------------------------------
// Board Scan state
// ---------------------------------------------------------------------------

#[derive(Default)]
struct AutoCapture {
    /// Thumbnail of the last accepted tile (reference for "did the board move").
    ref_thumb: Option<Vec<u8>>,
    prev_thumb: Option<Vec<u8>>,
    last_attempt: Option<Vec<u8>>,
    stable_since: Option<f64>,
}

/// Live registration of the current camera frame against the active side's
/// stitched tiles (Preview mode).
#[derive(Clone, Debug, PartialEq)]
pub struct LivePreviewMatch {
    /// Live frame tile pixel-centre coords -> session mosaic canvas coords
    /// (same frame as `TilePlacement::transform`).
    pub transform: om_stitch::Mat3,
    pub matched_with: usize,
    pub inliers: usize,
    pub confidence: f32,
    pub overlap_fraction: f32,
    pub method: om_stitch::AlignmentMethod,
    /// Active side generation when the match was made.
    pub generation: u64,
    /// Time of the last successful match (seconds).
    pub matched_at: f64,
}

/// Map a point through a 3×3 affine transform.
pub fn map_preview_point(transform: &om_stitch::Mat3, p: [f64; 2]) -> [f64; 2] {
    let m = transform;
    [
        m[0][0] * p[0] + m[0][1] * p[1] + m[0][2],
        m[1][0] * p[0] + m[1][1] * p[1] + m[1][2],
    ]
}

/// Map a live-frame pixel-centre point into the rendered scan preview image
/// (pixel-centre coordinates): apply `transform` (canvas coords), subtract the
/// session's `canvas_origin`, then scale the full canvas to the preview dims.
pub fn live_to_preview_point(
    live_p: [f64; 2],
    transform: &om_stitch::Mat3,
    origin: (i64, i64),
    full_canvas: (u32, u32),
    preview_dims: [u32; 2],
) -> [f32; 2] {
    let c = map_preview_point(transform, live_p);
    let x = c[0] - origin.0 as f64;
    let y = c[1] - origin.1 as f64;
    let sx = if full_canvas.0 > 0 {
        preview_dims[0] as f64 / full_canvas.0 as f64
    } else {
        1.0
    };
    let sy = if full_canvas.1 > 0 {
        preview_dims[1] as f64 / full_canvas.1 as f64
    } else {
        1.0
    };
    [(x * sx) as f32, (y * sy) as f32]
}

/// Four preview-image corner points of the live frame footprint, in the order
/// top-left, top-right, bottom-right, bottom-left of the live frame.
pub fn preview_match_footprint(
    transform: &om_stitch::Mat3,
    live_dims: [u32; 2],
    origin: (i64, i64),
    full_canvas: (u32, u32),
    preview_dims: [u32; 2],
) -> [[f32; 2]; 4] {
    let w = live_dims[0] as f64;
    let h = live_dims[1] as f64;
    [
        live_to_preview_point([-0.5, -0.5], transform, origin, full_canvas, preview_dims),
        live_to_preview_point([w - 0.5, -0.5], transform, origin, full_canvas, preview_dims),
        live_to_preview_point([w - 0.5, h - 0.5], transform, origin, full_canvas, preview_dims),
        live_to_preview_point([-0.5, h - 0.5], transform, origin, full_canvas, preview_dims),
    ]
}

/// Board Scan workflow state: two independent sides, live overlap hint and
/// optional auto-capture.
pub struct BoardScanState {
    pub sides: [SideScan; 2],
    pub active_side: BoardSide,
    pub mode_active: bool,
    pub auto_capture: bool,
    pub overlap_estimate: Option<OverlapEstimate>,
    /// Preview mode: main canvas shows the stitched scan with the live camera
    /// as a translucent ghost attached via live feature matching.
    pub preview_mode: bool,
    /// Opacity of the live ghost layer (clamped to
    /// [`PREVIEW_OPACITY_MIN`]..=[`PREVIEW_OPACITY_MAX`]).
    pub preview_opacity: f32,
    /// Latest live registration against the active side (Preview mode).
    pub preview_match: Option<LivePreviewMatch>,
    /// Stable id of the board manifest for the current scan session. Created on
    /// demand when a side is finished / aligned and reset when a fresh scan
    /// (both sides empty) starts a new tile.
    pub board_id: Option<String>,
    last_overlap_at: Option<f64>,
    last_preview_attempt: Option<f64>,
    last_preview_success: Option<f64>,
    auto: AutoCapture,
}

impl Default for BoardScanState {
    fn default() -> Self {
        Self::new()
    }
}

impl BoardScanState {
    pub fn new() -> Self {
        Self {
            sides: [SideScan::new(), SideScan::new()],
            active_side: BoardSide::Front,
            mode_active: false,
            auto_capture: false,
            overlap_estimate: None,
            preview_mode: false,
            preview_opacity: PREVIEW_OPACITY_DEFAULT,
            preview_match: None,
            board_id: None,
            last_overlap_at: None,
            last_preview_attempt: None,
            last_preview_success: None,
            auto: AutoCapture::default(),
        }
    }

    /// Drop the live preview match and its throttle/grace timestamps.
    pub fn clear_preview_match(&mut self) {
        self.preview_match = None;
        self.last_preview_attempt = None;
        self.last_preview_success = None;
    }

    /// Enable or disable Preview mode. Turning it on when Board Scan is not
    /// active is ignored; any change clears the current match and timers so
    /// the next tick re-matches from scratch.
    pub fn set_preview_mode(&mut self, on: bool) {
        let on = on && self.mode_active;
        if self.preview_mode != on {
            self.preview_mode = on;
            self.overlap_estimate = None;
            self.last_overlap_at = None;
            self.clear_preview_match();
        }
    }

    /// Toggle Preview mode.
    #[allow(dead_code)] // API symmetry / tests; the UI uses a checkbox.
    pub fn toggle_preview_mode(&mut self) {
        self.set_preview_mode(!self.preview_mode);
    }

    /// Set the live ghost opacity (clamped).
    pub fn set_preview_opacity(&mut self, opacity: f32) {
        self.preview_opacity = if opacity.is_finite() {
            opacity.clamp(PREVIEW_OPACITY_MIN, PREVIEW_OPACITY_MAX)
        } else {
            PREVIEW_OPACITY_DEFAULT
        };
    }

    /// The current preview match when it still belongs to the active side's
    /// current tiles (generation matches).
    pub fn valid_preview_match(&self) -> Option<&LivePreviewMatch> {
        let generation = self.active().generation;
        self.preview_match
            .as_ref()
            .filter(|m| m.generation == generation)
    }

    /// Board id for this scan session, created on demand (`boards_dir` is only
    /// checked for name collisions).
    pub fn ensure_board_id(&mut self, boards_dir: &Path) -> String {
        self.board_id
            .get_or_insert_with(|| library::new_board_id(boards_dir))
            .clone()
    }

    /// `true` when neither side has any tiles.
    pub fn is_empty(&self) -> bool {
        self.sides[0].tile_count() == 0 && self.sides[1].tile_count() == 0
    }

    pub fn side(&self, side: BoardSide) -> &SideScan {
        &self.sides[side.index()]
    }

    pub fn side_mut(&mut self, side: BoardSide) -> &mut SideScan {
        &mut self.sides[side.index()]
    }

    pub fn active(&self) -> &SideScan {
        self.side(self.active_side)
    }

    pub fn tile_count(&self, side: BoardSide) -> usize {
        self.side(side).tile_count()
    }

    /// Enter Board Scan mode (keeps existing tiles).
    pub fn enter_mode(&mut self) {
        self.mode_active = true;
        self.preview_mode = false;
        self.overlap_estimate = None;
        self.last_overlap_at = None;
        self.clear_preview_match();
        self.auto.prev_thumb = None;
        self.auto.stable_since = None;
        self.auto.last_attempt = None;
    }

    /// Leave Board Scan mode (keeps tiles, transforms and saved paths).
    pub fn exit_mode(&mut self) {
        self.mode_active = false;
        self.auto_capture = false;
        self.preview_mode = false;
        self.overlap_estimate = None;
        self.last_overlap_at = None;
        self.clear_preview_match();
        self.auto.prev_thumb = None;
        self.auto.stable_since = None;
    }

    /// Capture the frame as the next tile of the active side.
    pub fn capture_tile(&mut self, frame: &Frame) -> Result<TilePlacement, String> {
        // A fresh scan (no tiles on either side) starts a new board record.
        if self.is_empty() {
            self.board_id = None;
        }
        let idx = self.active_side.index();
        let res = self.sides[idx].capture(frame);
        let thumb = frame_thumb(frame);
        match &res {
            Ok(_) => {
                self.overlap_estimate = None;
                self.last_overlap_at = None;
                self.clear_preview_match();
                self.auto.last_attempt = thumb.clone();
                self.auto.ref_thumb = thumb.clone();
                self.auto.prev_thumb = thumb;
                self.auto.stable_since = None;
            }
            Err(_) => {
                // Remember what we tried so auto-capture does not spam the
                // same rejected scene; wait for it to move.
                self.auto.last_attempt = thumb;
                self.auto.stable_since = None;
            }
        }
        res
    }

    pub fn undo_last(&mut self) -> bool {
        let idx = self.active_side.index();
        let ok = self.sides[idx].undo_last();
        if ok {
            self.overlap_estimate = None;
            self.last_overlap_at = None;
            self.clear_preview_match();
            self.auto.ref_thumb = None;
            self.auto.stable_since = None;
            self.auto.last_attempt = None;
        }
        ok
    }

    pub fn reset_side(&mut self) {
        let idx = self.active_side.index();
        self.sides[idx].reset();
        self.overlap_estimate = None;
        self.last_overlap_at = None;
        self.clear_preview_match();
        self.auto.ref_thumb = None;
        self.auto.prev_thumb = None;
        self.auto.stable_since = None;
        self.auto.last_attempt = None;
    }

    pub fn set_active_side(&mut self, side: BoardSide) {
        if self.active_side != side {
            self.active_side = side;
            self.overlap_estimate = None;
            self.last_overlap_at = None;
            self.clear_preview_match();
            self.auto.prev_thumb = None;
            self.auto.stable_since = None;
            self.auto.last_attempt = None;
        }
    }

    /// Rebuild the active side's cached preview when it is dirty.
    pub fn ensure_preview(&mut self) {
        let idx = self.active_side.index();
        self.sides[idx].ensure_preview();
    }

    /// Full-resolution composite of one side.
    pub fn composite(&self, side: BoardSide) -> Result<StitchImage, String> {
        self.side(side)
            .session
            .render()
            .map_err(|e| friendly_stitch_error(&e))
    }

    /// Full-resolution composite of one side, reusing the cached composite
    /// when it is still valid (consumes the cache).
    pub fn side_composite(&mut self, side: BoardSide) -> Result<StitchImage, String> {
        if let Some(cached) = self.side_mut(side).take_cached_composite() {
            return Ok(cached);
        }
        let res = self.composite(side);
        if let Err(msg) = &res {
            let s = self.side_mut(side);
            s.last_error = Some(msg.clone());
        }
        res
    }

    /// `true` when both sides have at least one tile.
    pub fn both_ready(&self) -> bool {
        self.sides[0].tile_count() > 0 && self.sides[1].tile_count() > 0
    }

    /// Render a side's composite, save it as `board_<side>_<slug>.png` in
    /// `dir`, and mark the side as finished. (The UI uses the Save-As dialog +
    /// [`BoardScanState::finish_side_to`]; this slug-named variant is kept for
    /// tests and non-UI callers.)
    #[allow(dead_code)]
    pub fn finish_side(&mut self, side: BoardSide, dir: &Path, slug: &str) -> Result<PathBuf, String> {
        let path = unique_path(dir, &format!("board_{}_{slug}.png", side.lower()));
        self.finish_side_to(side, &path)
    }

    /// Render a side's composite into exactly `path` (parent directories are
    /// created) and mark the side as finished. No name de-duplication is done —
    /// this is the path-explicit entry point behind the Save-As dialog.
    pub fn finish_side_to(&mut self, side: BoardSide, path: &Path) -> Result<PathBuf, String> {
        let img = self.side_composite(side)?;
        let (w, h) = (img.width, img.height);
        let rgba = img.rgba.clone();
        save_rgba_png(w, h, rgba, path)?;
        let s = self.side_mut(side);
        s.cache_composite(img);
        s.finished_path = Some(path.to_path_buf());
        Ok(path.to_path_buf())
    }

    /// Recompute the overlap hint from the current live frame (no throttle).
    /// Clears the hint when there is no tile on the active side.
    pub fn overlap_estimate(&mut self, live_frame: &Frame) {
        let idx = self.active_side.index();
        let Some(last_tile) = self.sides[idx].session.tiles().last() else {
            self.overlap_estimate = None;
            return;
        };
        self.overlap_estimate = estimate_live_overlap(&last_tile.image, live_frame);
    }

    /// Throttled variant used by the app loop: updates at most every
    /// [`OVERLAP_ESTIMATE_INTERVAL_S`] while Board Scan is active.
    pub fn maybe_update_overlap(&mut self, live_frame: &Frame, now: f64) {
        if !self.mode_active {
            self.overlap_estimate = None;
            self.last_overlap_at = None;
            return;
        }
        let idx = self.active_side.index();
        if self.sides[idx].tile_count() == 0 {
            self.overlap_estimate = None;
            return;
        }
        if let Some(t) = self.last_overlap_at {
            if now - t < OVERLAP_ESTIMATE_INTERVAL_S && now >= t {
                return;
            }
        }
        self.last_overlap_at = Some(now);
        self.overlap_estimate(live_frame);
    }

    /// Throttled live feature match used by Preview mode: register the current
    /// live frame against the active side's tiles for the translucent ghost.
    ///
    /// * Inactive when the mode is off or the active side has no tiles (the
    ///   match is cleared).
    /// * Attempts run at most every [`PREVIEW_MATCH_INTERVAL_S`]; the first
    ///   attempt after a clear/reset is immediate.
    /// * A failed attempt keeps a fresh previous match for
    ///   [`PREVIEW_MATCH_GRACE_S`] so the ghost does not flicker while the
    ///   board is moving, then clears it. Match failures are normal and never
    ///   touch `last_error`.
    pub fn maybe_update_preview_match(&mut self, live_frame: &Frame, now: f64) {
        if !self.mode_active || !self.preview_mode {
            self.clear_preview_match();
            return;
        }
        let idx = self.active_side.index();
        if self.sides[idx].tile_count() == 0 {
            self.clear_preview_match();
            return;
        }
        if let Some(t) = self.last_preview_attempt {
            if now - t < PREVIEW_MATCH_INTERVAL_S && now >= t {
                return;
            }
        }
        self.last_preview_attempt = Some(now);
        let res = match frame_to_stitch_image(live_frame) {
            Ok(image) => self.sides[idx].session.match_preview(&image),
            Err(_) => {
                // Invalid live frame behaves like a failed match.
                self.preview_match_failed(now);
                return;
            }
        };
        match res {
            Ok(m) => {
                let generation = self.sides[idx].generation;
                self.preview_match = Some(LivePreviewMatch {
                    transform: m.transform,
                    matched_with: m.matched_with,
                    inliers: m.inliers,
                    confidence: m.confidence,
                    overlap_fraction: m.overlap_fraction,
                    method: m.method,
                    generation,
                    matched_at: now,
                });
                self.last_preview_success = Some(now);
            }
            Err(_) => self.preview_match_failed(now),
        }
    }

    fn preview_match_failed(&mut self, now: f64) {
        let generation = self.sides[self.active_side.index()].generation;
        let fresh = self.preview_match.as_ref().is_some_and(|m| m.generation == generation)
            && self
                .last_preview_success
                .is_some_and(|t| now >= t && now - t <= PREVIEW_MATCH_GRACE_S);
        if !fresh {
            self.preview_match = None;
        }
    }

    /// Auto-capture tick, called once per frame with the displayed frame and
    /// the current time in seconds.
    ///
    /// Fires when auto-capture is enabled, the scene differs enough from the
    /// last accepted tile, and it has then stayed steady for
    /// [`AUTO_STABLE_S`]. A rejected scene is not retried until it changes.
    pub fn auto_tick(&mut self, frame: &Frame, now: f64) -> Option<Result<TilePlacement, String>> {
        if !self.mode_active || !self.auto_capture {
            self.auto.prev_thumb = None;
            self.auto.stable_since = None;
            return None;
        }
        let thumb = frame_thumb(frame)?;
        let idx = self.active_side.index();
        let has_tiles = self.sides[idx].tile_count() > 0;
        let moved = if !has_tiles {
            true
        } else {
            match &self.auto.ref_thumb {
                Some(r) => mean_abs_diff(r, &thumb) > AUTO_MOVE_DIFF,
                None => true,
            }
        };
        let moving = self
            .auto
            .prev_thumb
            .as_ref()
            .is_some_and(|p| mean_abs_diff(p, &thumb) > AUTO_STILL_DIFF);
        self.auto.prev_thumb = Some(thumb.clone());
        if moving || !moved {
            self.auto.stable_since = None;
            return None;
        }
        let stable_since = *self.auto.stable_since.get_or_insert(now);
        if now - stable_since < AUTO_STABLE_S {
            return None;
        }
        if let Some(last) = &self.auto.last_attempt {
            if mean_abs_diff(last, &thumb) < AUTO_RETRY_DIFF {
                return None;
            }
        }
        self.auto.last_attempt = Some(thumb);
        self.auto.stable_since = None;
        Some(self.capture_tile(frame))
    }
}

/// 32×32 grayscale thumbnail used for auto-capture motion checks.
fn frame_thumb(frame: &Frame) -> Option<Vec<u8>> {
    if frame.format != PixelFormat::Rgba8 {
        return None;
    }
    let need = frame.width as u64 * frame.height as u64 * 4;
    if frame.width < AUTO_THUMB_SIDE
        || frame.height < AUTO_THUMB_SIDE
        || frame.data.len() as u64 != need
    {
        return None;
    }
    let n = AUTO_THUMB_SIDE;
    let mut out = vec![0u8; (n * n) as usize];
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    for ty in 0..n {
        for tx in 0..n {
            // Box average over the corresponding source cell.
            let x0 = (tx as usize * sw) / n as usize;
            let x1 = (((tx + 1) as usize * sw) / n as usize).max(x0 + 1).min(sw);
            let y0 = (ty as usize * sh) / n as usize;
            let y1 = (((ty + 1) as usize * sh) / n as usize).max(y0 + 1).min(sh);
            let mut sum = 0u64;
            let mut count = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * sw + x) * 4;
                    sum += (frame.data[i] as u64 * 77
                        + frame.data[i + 1] as u64 * 150
                        + frame.data[i + 2] as u64 * 29)
                        >> 8;
                    count += 1;
                }
            }
            out[(ty * n + tx) as usize] = if count > 0 { (sum / count) as u8 } else { 0 };
        }
    }
    Some(out)
}

fn mean_abs_diff(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return f32::INFINITY;
    }
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(x, y)| x.abs_diff(*y) as u64)
        .sum();
    sum as f32 / a.len() as f32
}

// ---------------------------------------------------------------------------
// Two-sided alignment state
// ---------------------------------------------------------------------------

/// Compact, serialisable summary of an alignment result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlignSummary {
    /// `Shape` | `Holes` | `Combined` | `Manual`.
    pub method: String,
    pub confidence: f32,
    pub inliers: usize,
    pub residual_rms_px: f64,
    pub rotation_deg: f64,
    pub scale: f64,
    pub mirrored: bool,
    pub notes: Vec<String>,
}

impl AlignSummary {
    pub fn from_result(r: &AlignmentResult) -> Self {
        Self {
            method: method_label(r.method).to_string(),
            confidence: r.confidence,
            inliers: r.inliers,
            residual_rms_px: r.residual_rms_px,
            rotation_deg: r.transform.rotation_deg,
            scale: r.transform.scale,
            mirrored: r.transform.mirrored,
            notes: r.notes.clone(),
        }
    }

    /// One-line summary used in the window header and the panel status.
    pub fn line(&self) -> String {
        format!(
            "{} · conf {:.2} · {} inlier{} · RMS {:.2} px · rot {:.1}° · scale ×{:.3}",
            self.method,
            self.confidence,
            self.inliers,
            if self.inliers == 1 { "" } else { "s" },
            self.residual_rms_px,
            self.rotation_deg,
            self.scale
        )
    }
}

pub fn method_label(m: AlignmentMethod) -> &'static str {
    match m {
        AlignmentMethod::Shape => "Shape",
        AlignmentMethod::Holes => "Holes",
        AlignmentMethod::Combined => "Combined",
        AlignmentMethod::Manual => "Manual",
    }
}

/// Requested auto-alignment strategy label.
pub fn align_request_label(m: AlignMethod) -> &'static str {
    match m {
        AlignMethod::Auto => "Auto",
        AlignMethod::Shape => "Shape",
        AlignMethod::Holes => "Holes",
        AlignMethod::Combined => "Combined",
        AlignMethod::Manual => "Manual",
    }
}

/// One manually picked front/back correspondence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ManualPair {
    pub front: [f64; 2],
    pub back: [f64; 2],
}

/// Manual point-pair picking state (full-resolution image coordinates).
#[derive(Clone, Debug, Default)]
pub struct ManualPickState {
    /// Whether the manual pick panes replace the overlay preview.
    pub active: bool,
    pub front_pts: Vec<[f64; 2]>,
    pub back_pts: Vec<[f64; 2]>,
    /// Detected holes of the front composite (for snapping / drawing).
    pub front_holes: Vec<DetectedHole>,
    pub back_holes: Vec<DetectedHole>,
    /// Front point clicked and waiting for its back counterpart.
    pub pending_front: Option<[f64; 2]>,
    /// Back point clicked first and waiting for its front counterpart.
    pub pending_back: Option<[f64; 2]>,
    pub error: Option<String>,
    /// Zoom / pan of the raw Front pane (manual pick mode).
    pub front_view: PaneView,
    /// Zoom / pan of the raw Back pane (manual pick mode, independent).
    pub back_view: PaneView,
}

impl ManualPickState {
    pub fn pair_count(&self) -> usize {
        self.front_pts.len().min(self.back_pts.len())
    }

    pub fn has_pending(&self) -> bool {
        self.pending_front.is_some() || self.pending_back.is_some()
    }

    /// `true` when at least two pairs exist and no click is pending.
    pub fn ready(&self) -> bool {
        self.pair_count() >= 2 && !self.has_pending()
    }

    pub fn pairs(&self) -> Vec<ManualPair> {
        self.front_pts
            .iter()
            .zip(self.back_pts.iter())
            .map(|(&front, &back)| ManualPair { front, back })
            .collect()
    }

    /// Remove the most recent complete pair (and any pending click).
    pub fn undo_pair(&mut self) -> bool {
        self.pending_front = None;
        self.pending_back = None;
        self.error = None;
        let removed = self.front_pts.pop().is_some();
        self.back_pts.pop();
        removed
    }

    pub fn clear_pairs(&mut self) {
        self.front_pts.clear();
        self.back_pts.clear();
        self.pending_front = None;
        self.pending_back = None;
        self.error = None;
    }

    /// Register a click on the Front pane. Returns `true` when it completed a
    /// pair with a pending Back click.
    pub fn click_front(&mut self, pt: [f64; 2]) -> bool {
        self.error = None;
        if let Some(back) = self.pending_back.take() {
            self.front_pts.push(pt);
            self.back_pts.push(back);
            true
        } else {
            self.pending_front = Some(pt);
            false
        }
    }

    /// Register a click on the Back pane. Returns `true` when it completed a
    /// pair with a pending Front click.
    pub fn click_back(&mut self, pt: [f64; 2]) -> bool {
        self.error = None;
        if let Some(front) = self.pending_front.take() {
            self.front_pts.push(front);
            self.back_pts.push(pt);
            true
        } else {
            self.pending_back = Some(pt);
            false
        }
    }

    /// Snap `pt` (full-res image coordinates) to the nearest detected hole
    /// within `max_dist` (full-res pixels), otherwise return `pt` unchanged.
    pub fn snap_hole(holes: &[DetectedHole], pt: [f64; 2], max_dist: f64) -> [f64; 2] {
        let mut best: Option<(f64, [f64; 2])> = None;
        for h in holes {
            let dx = h.position[0] - pt[0];
            let dy = h.position[1] - pt[1];
            let d = (dx * dx + dy * dy).sqrt();
            if d <= max_dist && best.map_or(true, |(bd, _)| d < bd) {
                best = Some((d, h.position));
            }
        }
        best.map_or(pt, |(_, p)| p)
    }

    /// Short instruction / progress line for the manual section.
    pub fn status_hint(&self) -> String {
        if self.pending_front.is_some() {
            "Pending point on Front — now click the matching point on the Back pane.".into()
        } else if self.pending_back.is_some() {
            "Pending point on Back — now click the matching point on the Front pane.".into()
        } else if self.pair_count() == 0 {
            "Click a hole (or feature) on Front, then the matching one on Back.".into()
        } else if self.pair_count() < 2 {
            "1 pair — add at least one more pair spread across the board.".into()
        } else {
            format!(
                "{} pairs — add more or Apply manual alignment ({} more improves accuracy).",
                self.pair_count(),
                if self.pair_count() >= 3 { "another" } else { "one" }
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Manual-pane view transform (zoom / pan of the raw Front / Back panes)
// ---------------------------------------------------------------------------

/// Maximum zoom of a manual-pick pane relative to its fit scale.
pub const PANE_MAX_ZOOM: f32 = 16.0;
/// Inset (logical px) between the pane edge and the fitted image.
pub const PANE_PAD: f32 = 6.0;
/// Pointer travel (logical px) above which a press counts as a pan, not a pick.
pub const PANE_CLICK_SLOP_PX: f32 = 4.0;

/// Zoom + pan of one raw manual-pick pane. `zoom_rel` is relative to the fit
/// scale (1.0 = fit, clamped to `1.0..=PANE_MAX_ZOOM`); `pan` is the offset of
/// the image centre from the pane centre in logical points. Image-space pair
/// coordinates are never affected — this only changes how the pane is drawn and
/// how clicks are mapped back to full-resolution coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneView {
    pub zoom_rel: f32,
    pub pan: [f32; 2],
    /// When true the view follows the fit (zoom 1×, pan 0) and ignores the
    /// stored zoom/pan until the user zooms or pans again.
    pub fit: bool,
}

impl Default for PaneView {
    fn default() -> Self {
        Self {
            zoom_rel: 1.0,
            pan: [0.0, 0.0],
            fit: true,
        }
    }
}

impl PaneView {
    /// Fit the whole image in the pane (zoom 1×, centred).
    pub fn fit() -> Self {
        Self::default()
    }

    /// Reset to fit in place.
    pub fn reset_fit(&mut self) {
        *self = Self::default();
    }

    /// Effective zoom (1× while in fit mode).
    pub fn effective_zoom(&self) -> f32 {
        if self.fit {
            1.0
        } else {
            pane_clamp_zoom(self.zoom_rel)
        }
    }

    /// Effective pan (zero while in fit mode), clamped to the pane.
    pub fn effective_pan(&self, img_w: u32, img_h: u32, fit_scale: f32) -> [f32; 2] {
        if self.fit {
            [0.0, 0.0]
        } else {
            pane_clamp_pan(
                img_w,
                img_h,
                fit_scale,
                pane_clamp_zoom(self.zoom_rel),
                self.pan,
            )
        }
    }
}

/// Screen-space placement of a pane image: `screen = origin + image_px * scale`,
/// where `scale` is logical points per full-resolution image pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneTransform {
    pub origin: [f32; 2],
    pub scale: f32,
}

/// Clamp a zoom factor relative to fit into `1.0..=PANE_MAX_ZOOM`.
pub fn pane_clamp_zoom(zoom_rel: f32) -> f32 {
    if zoom_rel.is_finite() {
        zoom_rel.clamp(1.0, PANE_MAX_ZOOM)
    } else {
        1.0
    }
}

/// Logical points per full-resolution image pixel at fit scale inside `area_w ×
/// area_h` (pane size in logical points), leaving [`PANE_PAD`] on each side.
pub fn pane_fit_scale(area_w: f32, area_h: f32, img_w: u32, img_h: u32) -> f32 {
    let aw = (area_w - 2.0 * PANE_PAD).max(1.0);
    let ah = (area_h - 2.0 * PANE_PAD).max(1.0);
    (aw / img_w.max(1) as f32)
        .min(ah / img_h.max(1) as f32)
        .max(1e-4)
}

/// Clamp `pan` so the zoomed image still covers its fitted footprint: the image
/// can never be dragged out of the pane. At fit zoom the pan is always zero.
pub fn pane_clamp_pan(
    img_w: u32,
    img_h: u32,
    fit_scale: f32,
    zoom_rel: f32,
    pan: [f32; 2],
) -> [f32; 2] {
    let z = pane_clamp_zoom(zoom_rel);
    let iw = img_w.max(1) as f32;
    let ih = img_h.max(1) as f32;
    // Half of the extra size the image gains when zooming from fit to `z`.
    let max_x = (iw * fit_scale * (z - 1.0) * 0.5).max(0.0);
    let max_y = (ih * fit_scale * (z - 1.0) * 0.5).max(0.0);
    [pan[0].clamp(-max_x, max_x), pan[1].clamp(-max_y, max_y)]
}

/// Resolve the screen placement of the image for the pane `area` (`[x, y, w,
/// h]` in logical points), image dimensions and view.
pub fn pane_transform(area: [f32; 4], img_w: u32, img_h: u32, view: &PaneView) -> PaneTransform {
    let fit_scale = pane_fit_scale(area[2], area[3], img_w, img_h);
    let z = view.effective_zoom();
    let pan = view.effective_pan(img_w, img_h, fit_scale);
    let scale = fit_scale * z;
    let cx = area[0] + area[2] * 0.5 + pan[0];
    let cy = area[1] + area[3] * 0.5 + pan[1];
    PaneTransform {
        origin: [
            cx - img_w.max(1) as f32 * scale * 0.5,
            cy - img_h.max(1) as f32 * scale * 0.5,
        ],
        scale,
    }
}

/// Image pixel (continuous full-resolution coordinates) → pane logical point.
pub fn pane_image_to_screen(t: &PaneTransform, pt: [f64; 2]) -> [f32; 2] {
    [
        t.origin[0] + pt[0] as f32 * t.scale,
        t.origin[1] + pt[1] as f32 * t.scale,
    ]
}

/// Pane logical point → image pixel (continuous full-resolution coordinates).
/// Inverse of [`pane_image_to_screen`]; no clamping or snapping is applied.
pub fn pane_screen_to_image(t: &PaneTransform, pos: [f32; 2]) -> [f64; 2] {
    [
        ((pos[0] - t.origin[0]) / t.scale) as f64,
        ((pos[1] - t.origin[1]) / t.scale) as f64,
    ]
}

/// Zoom by `zoom_factor` about `cursor` (pane logical point), keeping the image
/// point under the cursor fixed (unless the pan clamp at the image edge binds).
pub fn pane_zoom_about(
    area: [f32; 4],
    img_w: u32,
    img_h: u32,
    view: &PaneView,
    cursor: [f32; 2],
    zoom_factor: f32,
) -> PaneView {
    let fit_scale = pane_fit_scale(area[2], area[3], img_w, img_h);
    let cur_z = view.effective_zoom();
    let cur_pan = view.effective_pan(img_w, img_h, fit_scale);
    let new_z = pane_clamp_zoom(cur_z * if zoom_factor.is_finite() { zoom_factor } else { 1.0 });
    let cx = area[0] + area[2] * 0.5;
    let cy = area[1] + area[3] * 0.5;
    let ratio = new_z / cur_z;
    let new_pan = [
        (cursor[0] - cx) - ((cursor[0] - cx) - cur_pan[0]) * ratio,
        (cursor[1] - cy) - ((cursor[1] - cy) - cur_pan[1]) * ratio,
    ];
    let pan = pane_clamp_pan(img_w, img_h, fit_scale, new_z, new_pan);
    let fit = new_z <= 1.0 + 1e-6 && pan[0] == 0.0 && pan[1] == 0.0;
    PaneView {
        zoom_rel: new_z,
        pan,
        fit,
    }
}

/// Pan by `delta` (logical points), clamped so the image stays in the pane.
pub fn pane_pan_by(
    area: [f32; 4],
    img_w: u32,
    img_h: u32,
    view: &PaneView,
    delta: [f32; 2],
) -> PaneView {
    let fit_scale = pane_fit_scale(area[2], area[3], img_w, img_h);
    let z = view.effective_zoom();
    let base = view.effective_pan(img_w, img_h, fit_scale);
    let pan = pane_clamp_pan(
        img_w,
        img_h,
        fit_scale,
        z,
        [base[0] + delta[0], base[1] + delta[1]],
    );
    let fit = z <= 1.0 + 1e-6 && pan[0] == 0.0 && pan[1] == 0.0;
    PaneView {
        zoom_rel: z,
        pan,
        fit,
    }
}

/// `true` when a press that started at `press_origin` and was released at
/// `release` moved less than `slop` logical points → treat it as a pick click
/// rather than a pan drag.
pub fn is_pick_click(press_origin: [f32; 2], release: [f32; 2], slop: f32) -> bool {
    let dx = release[0] - press_origin[0];
    let dy = release[1] - press_origin[1];
    (dx * dx + dy * dy).sqrt() <= slop.max(0.0)
}

/// Pick-snap tolerance in full-resolution image pixels for a pane at `scale`
/// logical points per image pixel: 12 screen points (zoom makes picking finer).
pub fn pane_snap_tolerance_img(scale: f32) -> f64 {
    12.0 / scale.max(1e-4) as f64
}

/// Cache key for the overlay preview (front/back content, transform, opacity).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PreviewKey {
    pub generation: u64,
    pub transform: [u64; 6],
    pub opacity_milli: u32,
}

/// Persisted alignment sidecar (JSON).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedAlignment {
    pub front_size: [u32; 2],
    pub back_size: [u32; 2],
    /// Back pixel -> front pixel mirrored similarity.
    pub transform: MirrorTransform,
    pub summary: AlignSummary,
    /// True when the user nudged the transform after the last fit.
    pub adjusted: bool,
    pub manual_pairs: Vec<ManualPair>,
}

/// Front/back registration state for the two-sided alignment window.
pub struct TwoSidedState {
    /// Whether the alignment window is shown.
    pub open: bool,
    pub front: Option<AlignImage>,
    pub back: Option<AlignImage>,
    pub transform: Option<MirrorTransform>,
    pub summary: Option<AlignSummary>,
    pub result: Option<AlignmentResult>,
    /// Last alignment error (friendly text), cleared on success.
    pub status_error: Option<String>,
    /// Back tint opacity of the overlay preview, `0..=1`.
    pub opacity: f32,
    /// True when the transform was nudged / flipped after the last fit.
    pub adjusted: bool,
    pub manual: ManualPickState,
    /// Bumped whenever the front/back composites are replaced.
    pub generation: u64,
    /// Board Scan side generations the composites were built from.
    pub front_source: u64,
    pub back_source: u64,
    /// Last exported file (shown in the window).
    pub last_export: Option<PathBuf>,
    /// Library board this window was opened for (Board Scan session or a
    /// Library board); alignment changes / exports are persisted to its
    /// manifest.
    pub library_board: Option<LibraryBoardRef>,
    /// Bumped whenever the saved alignment (transform / summary) changes.
    pub alignment_rev: u64,
    preview: Option<AlignImage>,
    preview_valid_key: Option<PreviewKey>,
    /// Downscaled front/back used by every preview rebuild (costly downscale
    /// only runs once per composite generation, so dragging the opacity
    /// slider or nudging the transform stays responsive).
    preview_base: Option<(u64, AlignImage, AlignImage)>,
}

impl Default for TwoSidedState {
    fn default() -> Self {
        Self {
            open: false,
            front: None,
            back: None,
            transform: None,
            summary: None,
            result: None,
            status_error: None,
            opacity: 0.5,
            adjusted: false,
            manual: ManualPickState::default(),
            generation: 0,
            front_source: u64::MAX,
            back_source: u64::MAX,
            last_export: None,
            library_board: None,
            alignment_rev: 0,
            preview: None,
            preview_valid_key: None,
            preview_base: None,
        }
    }
}

impl TwoSidedState {
    /// Store new front/back composites, detect holes for manual picking and
    /// reset the transform to the default mirrored identity guess.
    pub fn prepare(&mut self, front: AlignImage, back: AlignImage, front_source: u64, back_source: u64) {
        self.generation = self.generation.wrapping_add(1);
        let hole_cfg = HoleDetectionConfig::default();
        let front_holes = detect_holes(&front, &hole_cfg);
        let back_holes = detect_holes(&back, &hole_cfg);
        self.manual = ManualPickState {
            active: false,
            front_pts: Vec::new(),
            back_pts: Vec::new(),
            front_holes,
            back_holes,
            pending_front: None,
            pending_back: None,
            error: None,
            front_view: PaneView::default(),
            back_view: PaneView::default(),
        };
        self.transform = Some(MirrorTransform::identity_mirrored(front.width as f64));
        self.front = Some(front);
        self.back = Some(back);
        self.summary = None;
        self.result = None;
        self.status_error = None;
        self.adjusted = false;
        self.preview = None;
        self.preview_valid_key = None;
        self.preview_base = None;
        self.front_source = front_source;
        self.back_source = back_source;
        self.alignment_rev = self.alignment_rev.wrapping_add(1);
    }

    /// Preload a saved library alignment (transform + summary) into the
    /// window. Returns `false` when the saved matrix is invalid.
    pub fn load_alignment(&mut self, saved: &library::SavedAlignment) -> bool {
        let Ok(transform) = saved.transform() else {
            return false;
        };
        self.transform = Some(transform);
        self.summary = Some(AlignSummary {
            method: saved.method.clone(),
            confidence: saved.confidence,
            inliers: saved.inliers,
            residual_rms_px: saved.residual_rms_px,
            rotation_deg: saved.rotation_deg,
            scale: saved.scale,
            mirrored: saved.mirrored,
            notes: saved.notes.clone(),
        });
        self.result = None;
        self.status_error = None;
        self.adjusted = false;
        self.manual.error = None;
        self.preview = None;
        self.preview_valid_key = None;
        self.alignment_rev = self.alignment_rev.wrapping_add(1);
        true
    }

    /// Current alignment in the manifest shape, if there is one.
    pub fn library_alignment(&self) -> Option<library::SavedAlignment> {
        let t = self.transform.as_ref()?;
        let s = self.summary.as_ref()?;
        Some(library::SavedAlignment {
            matrix: t.matrix,
            rotation_deg: t.rotation_deg,
            scale: t.scale,
            translation: [t.matrix[0][2], t.matrix[1][2]],
            mirrored: t.mirrored,
            method: s.method.clone(),
            confidence: s.confidence,
            inliers: s.inliers,
            residual_rms_px: s.residual_rms_px,
            notes: s.notes.clone(),
            saved_utc: utc_slug(),
        })
    }

    /// True when the stored composites were built from these board generations.
    pub fn matches_sources(&self, front_source: u64, back_source: u64) -> bool {
        self.front.is_some()
            && self.back.is_some()
            && self.front_source == front_source
            && self.back_source == back_source
    }

    pub fn set_opacity(&mut self, opacity: f32) {
        self.opacity = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            0.5
        };
    }

    fn front_width(&self) -> Option<f64> {
        self.front.as_ref().map(|f| f.width as f64)
    }

    /// Reset the transform to the flipped-about-centre guess.
    pub fn reset_transform(&mut self) {
        let Some(w) = self.front_width() else {
            return;
        };
        self.transform = Some(MirrorTransform::identity_mirrored(w));
        self.summary = None;
        self.result = None;
        self.status_error = None;
        self.adjusted = false;
        self.manual.error = None;
        self.alignment_rev = self.alignment_rev.wrapping_add(1);
    }

    /// Run automatic alignment with the requested strategy.
    pub fn auto_align(&mut self, method: AlignMethod) -> Result<AlignmentResult, String> {
        let (front, back) = match (&self.front, &self.back) {
            (Some(f), Some(b)) => (f, b),
            _ => {
                let msg = "Both sides need a scanned composite first.".to_string();
                self.status_error = Some(msg.clone());
                return Err(msg);
            }
        };
        let cfg = AlignConfig::with_method(method);
        match align_sides(front, back, &cfg) {
            Ok(res) => {
                self.transform = Some(res.transform.clone());
                self.summary = Some(AlignSummary::from_result(&res));
                self.result = Some(res.clone());
                self.status_error = None;
                self.adjusted = false;
                self.manual.error = None;
                self.alignment_rev = self.alignment_rev.wrapping_add(1);
                Ok(res)
            }
            Err(e) => {
                let msg = friendly_align_error(&e);
                self.status_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    /// Fit a mirrored similarity to the manually picked point pairs.
    pub fn apply_manual(&mut self) -> Result<AlignmentResult, String> {
        if self.front.is_none() || self.back.is_none() {
            let msg = "Both sides need a scanned composite first.".to_string();
            self.status_error = Some(msg.clone());
            return Err(msg);
        }
        match apply_manual_pairs(&self.manual.front_pts, &self.manual.back_pts, true) {
            Ok(res) => {
                self.transform = Some(res.transform.clone());
                self.summary = Some(AlignSummary::from_result(&res));
                self.result = Some(res.clone());
                self.status_error = None;
                self.manual.error = None;
                self.adjusted = false;
                self.alignment_rev = self.alignment_rev.wrapping_add(1);
                Ok(res)
            }
            Err(e) => {
                let msg = friendly_align_error(&e);
                self.manual.error = Some(msg.clone());
                self.status_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    /// Rotate the aligned back side about the front image centre by
    /// `delta_deg` (positive = clockwise on screen).
    pub fn nudge_rotate(&mut self, delta_deg: f64) {
        if !delta_deg.is_finite() || delta_deg == 0.0 {
            return;
        }
        let (Some(t), Some(w)) = (self.transform.clone(), self.front_width()) else {
            return;
        };
        let Some(h) = self.front.as_ref().map(|f| f.height as f64) else {
            return;
        };
        let cx = w * 0.5;
        let cy = h * 0.5;
        let th = delta_deg.to_radians();
        let (sin, cos) = th.sin_cos();
        let tx = cx - (cos * cx - sin * cy);
        let ty = cy - (sin * cx + cos * cy);
        let rot = MirrorTransform::from_params(delta_deg, 1.0, (tx, ty), false);
        self.transform = Some(rot.compose(&t));
        self.adjusted = true;
        self.alignment_rev = self.alignment_rev.wrapping_add(1);
    }

    /// Mirror the aligned back side horizontally about the front image centre.
    pub fn flip_h(&mut self) {
        let (Some(t), Some(w)) = (self.transform.clone(), self.front_width()) else {
            return;
        };
        if let Ok(f) = MirrorTransform::from_matrix([[-1.0, 0.0, w], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]) {
            self.transform = Some(f.compose(&t));
            self.adjusted = true;
            self.alignment_rev = self.alignment_rev.wrapping_add(1);
        }
    }

    /// Combined nudge helper: rotate about the centre, then optionally flip H.
    pub fn nudge(&mut self, rotate_deg: f64, flip_h: bool) {
        self.nudge_rotate(rotate_deg);
        if flip_h {
            self.flip_h();
        }
    }

    /// Cache key describing the current preview inputs.
    pub fn preview_key(&self) -> Option<PreviewKey> {
        let t = self.transform.as_ref()?;
        self.front.as_ref()?;
        self.back.as_ref()?;
        let m = &t.matrix;
        Some(PreviewKey {
            generation: self.generation,
            transform: [
                m[0][0].to_bits(),
                m[0][1].to_bits(),
                m[0][2].to_bits(),
                m[1][0].to_bits(),
                m[1][1].to_bits(),
                m[1][2].to_bits(),
            ],
            opacity_milli: (self.opacity.clamp(0.0, 1.0) * 1000.0).round() as u32,
        })
    }

    /// Rebuild the cached overlay preview when any input changed.
    pub fn ensure_preview(&mut self) -> Result<(), String> {
        let Some(key) = self.preview_key() else {
            return Err("No front/back composite or transform yet.".into());
        };
        if self.preview_valid_key == Some(key) && self.preview.is_some() {
            return Ok(());
        }
        if self.preview_base.as_ref().map(|(g, _, _)| *g) != Some(self.generation) {
            let (front, back) = (
                self.front.as_ref().expect("checked by preview_key"),
                self.back.as_ref().expect("checked by preview_key"),
            );
            let f_p = downscale_rgba(front, ALIGN_PREVIEW_MAX_DIM);
            let b_p = downscale_rgba(back, ALIGN_PREVIEW_MAX_DIM);
            self.preview_base = Some((self.generation, f_p, b_p));
        }
        let (front_dims, back_dims) = {
            let front = self.front.as_ref().expect("checked by preview_key");
            let back = self.back.as_ref().expect("checked by preview_key");
            ((front.width, front.height), (back.width, back.height))
        };
        let img = {
            let (_, f_p, b_p) = self.preview_base.as_ref().expect("built above");
            let t = self.transform.as_ref().expect("checked by preview_key");
            build_preview_scaled(f_p, b_p, t, front_dims, back_dims, self.opacity)
        };
        self.preview = Some(img);
        self.preview_valid_key = Some(key);
        Ok(())
    }

    pub fn cached_preview(&self) -> Option<&AlignImage> {
        self.preview.as_ref()
    }

    /// True when a preview matching the current inputs is cached.
    pub fn preview_is_current(&self) -> bool {
        match self.preview_key() {
            Some(key) => self.preview_valid_key == Some(key) && self.preview.is_some(),
            None => false,
        }
    }

    /// Short status line for the Board Scan panel.
    pub fn status_line(&self) -> String {
        match (&self.summary, &self.front) {
            (Some(s), _) => format!(
                "Front ↔ Back: aligned ({}, conf {:.2})",
                s.method, s.confidence
            ),
            (None, Some(_)) => "Front ↔ Back: not aligned yet".into(),
            (None, None) => "Front ↔ Back: not aligned yet — open the alignment window".into(),
        }
    }

    /// Full-resolution overlay export: aligned back (tinted cyan) over front.
    /// (The UI uses [`TwoSidedState::export_overlay_to_path`].)
    #[allow(dead_code)]
    pub fn export_overlay(&mut self, dir: &Path, slug: &str) -> Result<PathBuf, String> {
        let path = unique_path(dir, &format!("board_overlay_{slug}.png"));
        self.export_overlay_to_path(&path)
    }

    /// Overlay export written to exactly `path` (path-explicit entry point
    /// behind the Save-As dialog). Creates parent directories.
    pub fn export_overlay_to_path(&mut self, path: &Path) -> Result<PathBuf, String> {
        let (Some(front), Some(back), Some(t)) =
            (&self.front, &self.back, self.transform.as_ref())
        else {
            return Err("No front/back composite or transform yet.".into());
        };
        export_overlay_to(front, back, t, self.opacity, path)?;
        self.last_export = Some(path.to_path_buf());
        Ok(path.to_path_buf())
    }

    /// Full-resolution aligned back in the front frame (transparent elsewhere).
    /// (The UI uses [`TwoSidedState::export_aligned_back_to_path`].)
    #[allow(dead_code)]
    pub fn export_aligned_back(&mut self, dir: &Path, slug: &str) -> Result<PathBuf, String> {
        let path = unique_path(dir, &format!("board_back_aligned_{slug}.png"));
        self.export_aligned_back_to_path(&path)
    }

    /// Aligned-back export written to exactly `path` (path-explicit entry
    /// point behind the Save-As dialog). Creates parent directories.
    pub fn export_aligned_back_to_path(&mut self, path: &Path) -> Result<PathBuf, String> {
        let (Some(front), Some(back), Some(t)) =
            (&self.front, &self.back, self.transform.as_ref())
        else {
            return Err("No front/back composite or transform yet.".into());
        };
        export_aligned_back_to(back, t, front.width, front.height, path)?;
        self.last_export = Some(path.to_path_buf());
        Ok(path.to_path_buf())
    }

    /// Save the transform + summary as a JSON sidecar.
    /// (The UI uses [`TwoSidedState::save_alignment_json_to_path`].)
    #[allow(dead_code)]
    pub fn save_alignment_json(&mut self, dir: &Path, slug: &str) -> Result<PathBuf, String> {
        let path = unique_path(dir, &format!("board_alignment_{slug}.json"));
        self.save_alignment_json_to_path(&path)
    }

    /// Alignment JSON sidecar written to exactly `path` (path-explicit entry
    /// point behind the Save-As dialog). Creates parent directories.
    pub fn save_alignment_json_to_path(&mut self, path: &Path) -> Result<PathBuf, String> {
        let (Some(front), Some(back), Some(t), Some(summary)) = (
            &self.front,
            &self.back,
            self.transform.as_ref(),
            self.summary.as_ref(),
        ) else {
            return Err("Align the sides first — nothing to save yet.".into());
        };
        let saved = SavedAlignment {
            front_size: [front.width, front.height],
            back_size: [back.width, back.height],
            transform: t.clone(),
            summary: summary.clone(),
            adjusted: self.adjusted,
            manual_pairs: self.manual.pairs(),
        };
        let json = serde_json::to_string_pretty(&saved)
            .map_err(|e| format!("could not serialise alignment: {e}"))?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
            }
        }
        std::fs::write(path, json)
            .map_err(|e| format!("could not write {}: {e}", path.display()))?;
        self.last_export = Some(path.to_path_buf());
        Ok(path.to_path_buf())
    }
}

// ---------------------------------------------------------------------------
// Image helpers: preview, downscale, export, paths
// ---------------------------------------------------------------------------

/// Downscaled dimensions whose long side is at most `max_dim` (aspect kept,
/// never upscales, never zero).
pub fn fit_dims(w: u32, h: u32, max_dim: u32) -> (u32, u32) {
    let w = w.max(1);
    let h = h.max(1);
    let long = w.max(h);
    let max_dim = max_dim.max(1);
    if long <= max_dim {
        return (w, h);
    }
    let s = max_dim as f64 / long as f64;
    (
        ((w as f64 * s).round() as u32).max(1),
        ((h as f64 * s).round() as u32).max(1),
    )
}

/// Box/area downscale of an RGBA image so its long side is at most `max_dim`.
/// Returns a clone when the image already fits.
pub fn downscale_rgba(img: &AlignImage, max_dim: u32) -> AlignImage {
    let (pw, ph) = fit_dims(img.width, img.height, max_dim);
    if (pw, ph) == (img.width, img.height) {
        return img.clone();
    }
    let sw = img.width as usize;
    let sh = img.height as usize;
    let sx = sw as f64 / pw as f64;
    let sy = sh as f64 / ph as f64;
    let mut out = vec![0u8; pw as usize * ph as usize * 4];
    for oy in 0..ph as usize {
        let y0 = (oy as f64 * sy).floor() as usize;
        let y1 = (((oy + 1) as f64 * sy).ceil() as usize).clamp(y0 + 1, sh);
        for ox in 0..pw as usize {
            let x0 = (ox as f64 * sx).floor() as usize;
            let x1 = (((ox + 1) as f64 * sx).ceil() as usize).clamp(x0 + 1, sw);
            let mut sum = [0u64; 4];
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * sw + x) * 4;
                    for (c, acc) in sum.iter_mut().enumerate() {
                        *acc += img.rgba[i + c] as u64;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            let o = (oy * pw as usize + ox) * 4;
            for (c, acc) in sum.iter().enumerate() {
                out[o + c] = ((*acc + n / 2) / n) as u8;
            }
        }
    }
    AlignImage {
        width: pw,
        height: ph,
        rgba: out,
    }
}

/// Transform for the downscaled preview space: `T_p = S_front · T · S_back⁻¹`.
#[allow(clippy::too_many_arguments)]
pub fn preview_transform(
    t: &MirrorTransform,
    full_front: (u32, u32),
    preview_front: (u32, u32),
    full_back: (u32, u32),
    preview_back: (u32, u32),
) -> Result<MirrorTransform, AlignError> {
    let vx = preview_front.0 as f64 / full_front.0.max(1) as f64;
    let vy = preview_front.1 as f64 / full_front.1.max(1) as f64;
    // Preview coordinates are `x_p = (preview / full) * x_full`; `S_back^-1`
    // therefore scales by `full_back / preview_back`.
    let ux = full_back.0 as f64 / preview_back.0.max(1) as f64;
    let uy = full_back.1 as f64 / preview_back.1.max(1) as f64;
    let m = &t.matrix;
    let out = [
        [vx * m[0][0] * ux, vx * m[0][1] * uy, vx * m[0][2]],
        [vy * m[1][0] * ux, vy * m[1][1] * uy, vy * m[1][2]],
        [0.0, 0.0, 1.0],
    ];
    MirrorTransform::from_matrix(out)
}

/// Build the overlay preview (front + aligned back tinted cyan) from already
/// downscaled composites; the transform is mapped into preview space using the
/// full-resolution dimensions.
pub fn build_preview_scaled(
    front_p: &AlignImage,
    back_p: &AlignImage,
    transform: &MirrorTransform,
    front_full: (u32, u32),
    back_full: (u32, u32),
    opacity: f32,
) -> AlignImage {
    let t_p = preview_transform(
        transform,
        front_full,
        (front_p.width, front_p.height),
        back_full,
        (back_p.width, back_p.height),
    )
    .unwrap_or_else(|_| transform.clone());
    let warped = warp_image(back_p, &t_p, front_p.width, front_p.height);
    overlay(front_p, &warped, opacity, Some(BACK_TINT))
}

/// Build the overlay preview (front + aligned back tinted cyan) at a
/// downscaled size (long side at most [`ALIGN_PREVIEW_MAX_DIM`]).
///
/// Convenience entry point for tests/tools; the window uses the cached
/// two-step path ([`TwoSidedState::ensure_preview`], which keeps the
/// downscaled composites between opacity / nudge changes).
#[allow(dead_code)]
pub fn build_preview(
    front: &AlignImage,
    back: &AlignImage,
    transform: &MirrorTransform,
    opacity: f32,
) -> AlignImage {
    let f_p = downscale_rgba(front, ALIGN_PREVIEW_MAX_DIM);
    let b_p = downscale_rgba(back, ALIGN_PREVIEW_MAX_DIM);
    build_preview_scaled(
        &f_p,
        &b_p,
        transform,
        (front.width, front.height),
        (back.width, back.height),
        opacity,
    )
}

/// Library boards directory (`<library root>/boards`, i.e.
/// `~/Pictures/OpenMicro/boards` unless `OPENMICRO_LIBRARY_DIR` is set).
pub fn boards_dir() -> PathBuf {
    library::boards_dir_in(&library::library_root())
}

static LIBRARY_SOURCE_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Unique composite-source token for images prepared from library files (kept
/// apart from Board Scan side generations so `matches_sources` never confuses
/// the two).
pub fn library_source_token() -> u64 {
    (1u64 << 48) | LIBRARY_SOURCE_TOKEN.fetch_add(1, Ordering::Relaxed)
}

/// Persist the two-sided window's current alignment on its library board
/// manifest (or clear the saved alignment when the transform was reset).
/// `synced_rev` tracks the last `alignment_rev` written. Returns `Ok(true)`
/// when the manifest was written.
pub fn sync_alignment_to_library(
    two: &TwoSidedState,
    synced_rev: &mut u64,
) -> Result<bool, String> {
    let Some(lref) = &two.library_board else {
        return Ok(false);
    };
    if *synced_rev == two.alignment_rev {
        return Ok(false);
    }
    *synced_rev = two.alignment_rev;
    match two.library_alignment() {
        Some(saved) => {
            library::save_alignment_record(&lref.root, &lref.board_id, &saved)?;
        }
        None => {
            library::clear_alignment(&lref.root, &lref.board_id)?;
        }
    }
    Ok(true)
}

/// Record an export path on the library board manifest the window was opened
/// for (no-op when not opened for a library board).
pub fn record_library_export(
    two: &TwoSidedState,
    aligned_back_png: Option<&Path>,
    overlay_png: Option<&Path>,
) -> Result<bool, String> {
    let Some(lref) = &two.library_board else {
        return Ok(false);
    };
    library::set_export_paths(&lref.root, &lref.board_id, aligned_back_png, overlay_png)?;
    Ok(true)
}

/// UTC timestamp slug `YYYYMMDD_HHMMSS` for exported file names.
pub fn utc_slug() -> String {
    crate::session::utc_stamp()
}

/// `dir/name`, or `dir/<stem>_2.<ext>`, `_3`, … when the file already exists.
#[allow(dead_code)]
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let mut path = dir.join(name);
    if !path.exists() {
        return path;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s, Some(e)),
        None => (name, None),
    };
    for n in 2..10_000u32 {
        let candidate = match ext {
            Some(e) => format!("{stem}_{n}.{e}"),
            None => format!("{stem}_{n}"),
        };
        path = dir.join(candidate);
        if !path.exists() {
            return path;
        }
    }
    path
}

/// Give `path` the extension `ext` (without the dot) when it has none, so a
/// Save-As dialog result like `my_board` still becomes `my_board.png`.
pub fn ensure_extension(mut path: PathBuf, ext: &str) -> PathBuf {
    let ext = ext.trim_start_matches('.');
    if !ext.is_empty() && path.extension().is_none() {
        path.set_extension(ext);
    }
    path
}

/// Write tightly packed RGBA8 bytes as a PNG, creating parent directories.
pub fn save_rgba_png(width: u32, height: u32, rgba: Vec<u8>, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
        }
    }
    let buf = image::RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| "could not wrap the image for PNG export".to_string())?;
    buf.save(path)
        .map_err(|e| format!("could not write {}: {e}", path.display()))
}

/// Full-resolution overlay (aligned back tinted cyan, `opacity`) written to `path`.
pub fn export_overlay_to(
    front: &AlignImage,
    back: &AlignImage,
    transform: &MirrorTransform,
    opacity: f32,
    path: &Path,
) -> Result<(), String> {
    let warped = warp_image(back, transform, front.width, front.height);
    let out = overlay(front, &warped, opacity, Some(BACK_TINT));
    save_rgba_png(out.width, out.height, out.rgba, path)
}

/// Full-resolution aligned back warped into a `front_w × front_h` frame.
pub fn export_aligned_back_to(
    back: &AlignImage,
    transform: &MirrorTransform,
    front_w: u32,
    front_h: u32,
    path: &Path,
) -> Result<(), String> {
    let warped = warp_image(back, transform, front_w, front_h);
    save_rgba_png(warped.width, warped.height, warped.rgba, path)
}

/// Clean (untinted) front view written to `path`.
pub fn export_front_to(front: &AlignImage, path: &Path) -> Result<(), String> {
    save_rgba_png(front.width, front.height, front.rgba.clone(), path)
}

/// Store the two-sided window's clean views on its Library board: the raw
/// (untinted, unwarped) front and back composites are saved as
/// `boards/<board_id>_front.png` / `boards/<board_id>_back.png` and registered
/// as the board's sides, so Library's Front / Back tabs show the natural images
/// while the Aligned tab applies the overlay/tint at view time.
///
/// This also repairs boards whose side images were previously overlay or
/// aligned-back exports. The alignment transform itself is saved separately by
/// [`sync_alignment_to_library`].
pub fn store_board_views_in_library(
    two: &TwoSidedState,
    root: &Path,
    board_id: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let front = two
        .front
        .as_ref()
        .ok_or_else(|| "No front image in the alignment window.".to_string())?;
    let back = two
        .back
        .as_ref()
        .ok_or_else(|| "No back image in the alignment window.".to_string())?;
    let boards = library::boards_dir_in(root);
    std::fs::create_dir_all(&boards)
        .map_err(|e| format!("could not create {}: {e}", boards.display()))?;
    let front_path = boards.join(format!("{board_id}_front.png"));
    let back_path = boards.join(format!("{board_id}_back.png"));
    save_rgba_png(front.width, front.height, front.rgba.clone(), &front_path)?;
    save_rgba_png(back.width, back.height, back.rgba.clone(), &back_path)?;
    library::upsert_board_side(
        root,
        board_id,
        BoardSide::Front,
        &front_path,
        front.width,
        front.height,
    )?;
    library::upsert_board_side(
        root,
        board_id,
        BoardSide::Back,
        &back_path,
        back.width,
        back.height,
    )?;
    Ok((front_path, back_path))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use om_align::synth::{generate, SynthSpec};

    fn frame_from_stitch(img: &StitchImage) -> Frame {
        Frame::new(
            "test",
            1,
            1,
            img.width,
            img.height,
            PixelFormat::Rgba8,
            Bytes::copy_from_slice(&img.rgba),
        )
    }

    fn flat_frame(w: u32, h: u32, level: u8) -> Frame {
        Frame::new(
            "test",
            1,
            1,
            w,
            h,
            PixelFormat::Rgba8,
            Bytes::from(vec![level; (w * h * 4) as usize]),
        )
    }

    /// Four overlapping tiles cropped from a synthetic PCB (50% horizontal step).
    fn synthetic_tiles() -> Vec<Frame> {
        let board = om_stitch::synthetic::generate_pcb(1200, 700, 0xB0A2D);
        let (tw, th) = (480, 340);
        [240.0, 480.0, 720.0, 960.0]
            .iter()
            .map(|&cx| {
                let tile =
                    om_stitch::synthetic::crop_tile(&board, cx, 350.0, tw, th, 0.0, 1.0, 1.0);
                frame_from_stitch(&tile)
            })
            .collect()
    }

    #[test]
    fn error_mapping_is_actionable() {
        let msg = |e: StitchError| friendly_stitch_error(&e);
        assert!(msg(StitchError::NoOverlap).contains("No overlap found"));
        assert!(msg(StitchError::Unreliable {
            confidence: 0.1,
            inliers: 2
        })
        .contains("No overlap found"));
        assert!(msg(StitchError::TooFewFeatures("x".into())).contains("texture"));
        assert!(msg(StitchError::TooMuchRotationOrScale).contains("rotation"));
        let nomove = msg(StitchError::NoMovement);
        assert!(
            nomove.contains("No movement detected")
                && nomove.contains("sharper")
                && nomove.contains("frozen")
        );
        let canvas = msg(StitchError::CanvasTooLarge { w: 9000, h: 9000 });
        assert!(canvas.contains("9000×9000") && canvas.contains("size limit"));
        assert!(msg(StitchError::NoTiles).contains("No tiles"));
        assert!(msg(StitchError::InvalidImage("tiny".into())).contains("can't be used as a tile"));
        assert!(msg(StitchError::UnsafeTransform).contains("unstable"));
        assert!(msg(StitchError::Io("disk".into())).contains("Stitching failed"));
    }

    #[test]
    fn capture_stitch_undo_reset() {
        let mut st = BoardScanState::new();
        assert!(!st.both_ready());
        let tiles = synthetic_tiles();
        let mut last_canvas = (0, 0);
        for (i, frame) in tiles.iter().enumerate() {
            let p = st
                .capture_tile(frame)
                .unwrap_or_else(|e| panic!("tile {i} failed: {e}"));
            assert_eq!(p.index, i);
            assert_eq!(st.tile_count(BoardSide::Front), i + 1);
            assert!(st.side(BoardSide::Front).last_error.is_none());
            let canvas = st.side(BoardSide::Front).session.canvas_size();
            assert!(
                canvas.0 >= last_canvas.0 && canvas.1 >= last_canvas.1,
                "canvas should grow: {canvas:?} vs {last_canvas:?}"
            );
            last_canvas = canvas;
        }
        // Overlap reported for later tiles is plausible (some real overlap).
        let last = st.side(BoardSide::Front).last_placement.clone().unwrap();
        assert!(last.confidence > 0.3, "confidence {}", last.confidence);

        // Preview is built on demand and cached.
        st.ensure_preview();
        let side = st.side(BoardSide::Front);
        let pv = side.preview.as_ref().expect("preview built");
        assert!(pv.width.max(pv.height) <= PANEL_PREVIEW_MAX_DIM);
        let version = side.preview_version;
        st.ensure_preview();
        assert_eq!(st.side(BoardSide::Front).preview_version, version);

        // Full composite grows with the tile count.
        let composite = st.composite(BoardSide::Front).unwrap();
        assert!(composite.width > 1000 && composite.height >= 340);
        assert!(composite.rgba.chunks_exact(4).any(|px| px[3] == 255));

        // Unrelated tile: rejected with a friendly message, state unchanged.
        let other_board = om_stitch::synthetic::generate_pcb(480, 340, 0xDEAD_BEEF);
        let other = frame_from_stitch(&other_board);
        let before_canvas = st.side(BoardSide::Front).session.canvas_size();
        let before_placement = st.side(BoardSide::Front).last_placement.clone();
        let err = st.capture_tile(&other).expect_err("unrelated tile must fail");
        assert!(!err.is_empty());
        let side = st.side(BoardSide::Front);
        assert_eq!(side.tile_count(), 4);
        assert_eq!(side.session.canvas_size(), before_canvas);
        assert_eq!(side.last_placement, before_placement);
        assert_eq!(side.last_error.as_deref(), Some(err.as_str()));
        assert!(!side.preview_dirty, "failed capture must not dirty the preview");
        assert!(side.finished_path.is_none());

        // Undo removes the last tile and invalidates the preview.
        assert!(st.undo_last());
        let side = st.side(BoardSide::Front);
        assert_eq!(side.tile_count(), 3);
        assert_eq!(side.last_placement.as_ref().map(|p| p.index), Some(2));
        assert!(side.preview_dirty);
        assert!(side.last_error.is_none());
        st.ensure_preview();
        assert!(st.side(BoardSide::Front).preview.is_some());

        // Reset clears the side completely.
        st.reset_side();
        st.ensure_preview();
        let side = st.side(BoardSide::Front);
        assert_eq!(side.tile_count(), 0);
        assert!(side.last_placement.is_none());
        assert!(side.preview.is_none());
        assert!(side.last_error.is_none());
        assert!(!st.undo_last());
        assert!(!st.both_ready());
    }

    #[test]
    fn first_tile_is_always_accepted_and_bad_frames_are_rejected() {
        let mut st = BoardScanState::new();
        let p = st
            .capture_tile(&flat_frame(480, 340, 128))
            .expect("first tile is identity");
        assert_eq!(p.index, 0);
        assert!(p.method == om_stitch::AlignmentMethod::Identity);

        // Flat frame for the second tile has no features -> friendly error.
        let err = st.capture_tile(&flat_frame(480, 340, 128)).unwrap_err();
        assert!(err.contains("texture") || err.contains("No overlap"), "{err}");
        assert_eq!(st.tile_count(BoardSide::Front), 1);

        // Non-RGBA8 frames are rejected without touching the session.
        let mut bad = flat_frame(480, 340, 128);
        bad.format = PixelFormat::Mjpeg;
        let err = st.capture_tile(&bad).unwrap_err();
        assert!(err.contains("can't be used as a tile"), "{err}");
        assert_eq!(st.tile_count(BoardSide::Front), 1);

        // Wrong buffer length is rejected too.
        let mut short = flat_frame(480, 340, 128);
        short.data = Bytes::from(vec![0u8; 16]);
        assert!(st.capture_tile(&short).is_err());
        assert_eq!(st.tile_count(BoardSide::Front), 1);
    }

    #[test]
    fn sides_are_independent_and_both_ready_tracks_them() {
        let mut st = BoardScanState::new();
        let tiles = synthetic_tiles();
        st.capture_tile(&tiles[0]).unwrap();
        assert_eq!(st.tile_count(BoardSide::Front), 1);
        assert_eq!(st.tile_count(BoardSide::Back), 0);
        assert!(!st.both_ready());
        st.set_active_side(BoardSide::Back);
        assert_eq!(st.active_side, BoardSide::Back);
        st.capture_tile(&tiles[1]).unwrap();
        assert_eq!(st.tile_count(BoardSide::Back), 1);
        assert_eq!(st.tile_count(BoardSide::Front), 1);
        assert!(st.both_ready());
        // Resetting the back leaves the front untouched.
        st.reset_side();
        assert_eq!(st.tile_count(BoardSide::Back), 0);
        assert_eq!(st.tile_count(BoardSide::Front), 1);
        assert!(!st.both_ready());
    }

    #[test]
    fn live_overlap_estimate_tracks_shift() {
        // Tile covering board x 300..900, y 250..650 (640×400).
        let board = om_stitch::synthetic::generate_pcb(1600, 900, 0x51A7);
        let mut st = BoardScanState::new();
        let first = om_stitch::synthetic::crop_tile(&board, 300.0, 450.0, 600, 400, 0.0, 1.0, 1.0);
        st.capture_tile(&frame_from_stitch(&first)).unwrap();

        // Live view shifted right by 360 px of the 600 px tile (60% step ->
        // 40% overlap of the 600 px width, 100% in height).
        let shifted = om_stitch::synthetic::crop_tile(&board, 660.0, 450.0, 600, 400, 0.0, 1.0, 1.0);
        st.overlap_estimate(&frame_from_stitch(&shifted));
        let est = st.overlap_estimate.clone().expect("estimate for shifted view");
        assert!(
            (est.overlap_fraction - 0.4).abs() < 0.08,
            "overlap {} hint {}",
            est.overlap_fraction,
            est.hint
        );
        assert!(est.ready, "hint: {}", est.hint);
        assert!(est.hint.contains("ready"));

        // No overlap: far away area -> hint not ready (or no estimate at all).
        let far = om_stitch::synthetic::crop_tile(&board, 1400.0, 700.0, 600, 400, 0.0, 1.0, 1.0);
        st.overlap_estimate(&frame_from_stitch(&far));
        match &st.overlap_estimate {
            Some(e) => {
                assert!(!e.ready, "far view must not be ready: {:?}", e);
                assert!(e.overlap_fraction < OVERLAP_MIN_FRACTION);
            }
            None => {} // low correlation -> gracefully no estimate
        }

        // Throttle: an immediate second call inside the interval keeps the value.
        let mut st2 = BoardScanState::new();
        st2.mode_active = true;
        st2.capture_tile(&frame_from_stitch(&first)).unwrap();
        st2.maybe_update_overlap(&frame_from_stitch(&shifted), 10.0);
        let first_est = st2.overlap_estimate.clone();
        assert!(first_est.is_some());
        st2.maybe_update_overlap(&frame_from_stitch(&far), 10.1);
        assert_eq!(st2.overlap_estimate, first_est, "throttled inside 400 ms");
        st2.maybe_update_overlap(&frame_from_stitch(&far), 10.5);
        assert_ne!(st2.overlap_estimate, first_est, "updated after 400 ms");

        // No tiles -> no estimate.
        let mut empty = BoardScanState::new();
        empty.mode_active = true;
        empty.overlap_estimate(&frame_from_stitch(&shifted));
        assert!(empty.overlap_estimate.is_none());
    }

    #[test]
    fn auto_capture_waits_for_movement_and_stability() {
        let board = om_stitch::synthetic::generate_pcb(1400, 800, 0xA170);
        let tile_a = om_stitch::synthetic::crop_tile(&board, 300.0, 400.0, 520, 360, 0.0, 1.0, 1.0);
        let tile_b = om_stitch::synthetic::crop_tile(&board, 520.0, 400.0, 520, 360, 0.0, 1.0, 1.0);
        let fa = frame_from_stitch(&tile_a);
        let fb = frame_from_stitch(&tile_b);

        let mut st = BoardScanState::new();
        st.enter_mode();
        // Disabled: nothing happens.
        assert!(st.auto_tick(&fa, 0.0).is_none());
        st.auto_capture = true;
        // First tile: scene steady for < 0.8 s -> nothing yet.
        assert!(st.auto_tick(&fa, 0.0).is_none());
        assert!(st.auto_tick(&fa, 0.4).is_none());
        // Steady for 0.8 s -> fires.
        let res = st.auto_tick(&fa, 0.9).expect("first auto capture");
        assert!(res.is_ok(), "{res:?}");
        assert_eq!(st.tile_count(BoardSide::Front), 1);
        // Same scene again: unchanged vs the accepted tile -> no capture.
        assert!(st.auto_tick(&fa, 1.5).is_none());
        assert!(st.auto_tick(&fa, 2.5).is_none());
        // Move to the next overlapping area; the first moved frame resets the
        // steady timer, then it must stay steady for 0.8 s.
        assert!(st.auto_tick(&fb, 3.0).is_none());
        assert!(st.auto_tick(&fb, 3.4).is_none());
        assert!(st.auto_tick(&fb, 3.9).is_none(), "only 0.5 s steady");
        let res = st.auto_tick(&fb, 4.3).expect("second auto capture");
        assert!(res.is_ok(), "{res:?}");
        assert_eq!(st.tile_count(BoardSide::Front), 2);

        // A rejected scene is not retried until the picture changes.
        let other = frame_from_stitch(&om_stitch::synthetic::generate_pcb(520, 360, 0xBAD));
        assert!(st.auto_tick(&other, 5.0).is_none());
        assert!(st.auto_tick(&other, 5.4).is_none());
        assert!(st.auto_tick(&other, 5.9).is_none());
        let res = st.auto_tick(&other, 6.4).expect("first attempt on new scene");
        assert!(res.is_err());
        // Still the same rejected scene -> no repeated attempts.
        assert!(st.auto_tick(&other, 7.8).is_none());
        assert!(st.auto_tick(&other, 9.2).is_none());
        assert_eq!(st.tile_count(BoardSide::Front), 2);
    }

    #[test]
    fn preview_transform_maps_full_res_points_to_preview_space() {
        let t = MirrorTransform::from_params(17.0, 1.04, (310.0, -40.0), true);
        let full_f = (2000u32, 1400u32);
        let full_b = (2300u32, 1800u32);
        let pf = fit_dims(full_f.0, full_f.1, 1000);
        let pb = fit_dims(full_b.0, full_b.1, 1000);
        let tp = preview_transform(&t, full_f, pf, full_b, pb).unwrap();
        // A back point maps to a front point; scaling both by the preview
        // factors must agree with applying the preview transform.
        let bp = [1234.0, 567.0];
        let fp = t.apply(bp);
        let expect = [
            fp[0] * pf.0 as f64 / full_f.0 as f64,
            fp[1] * pf.1 as f64 / full_f.1 as f64,
        ];
        let bp_p = [
            bp[0] * pb.0 as f64 / full_b.0 as f64,
            bp[1] * pb.1 as f64 / full_b.1 as f64,
        ];
        let got = tp.apply(bp_p);
        assert!((got[0] - expect[0]).abs() < 1e-6, "{got:?} vs {expect:?}");
        assert!((got[1] - expect[1]).abs() < 1e-6, "{got:?} vs {expect:?}");
        assert!(tp.mirrored);
    }

    /// Ground-truth hole pairs `(back, front)` from the synthetic generator.
    fn hole_probe(pair: &om_align::synth::SynthPair) -> Vec<([f64; 2], [f64; 2])> {
        pair.back_holes
            .iter()
            .zip(pair.front_holes.iter())
            .map(|(b, f)| (b.position, f.position))
            .collect()
    }

    fn small_synth() -> om_align::synth::SynthPair {
        let spec = SynthSpec {
            front_size: (1200, 860),
            back_size: (1360, 1040),
            board_margin: 120,
            corner_radius: 40.0,
            hole_count: 12,
            rotation_deg: 23.0,
            scale: 1.02,
            ..SynthSpec::default()
        };
        generate(&spec)
    }

    #[test]
    fn two_sided_auto_manual_nudge_and_exports() {
        let pair = small_synth();
        let truth = pair.ground_truth.clone();
        let front = AlignImage::from_rgba(pair.front.width, pair.front.height, pair.front.rgba.clone()).unwrap();
        let back = AlignImage::from_rgba(pair.back.width, pair.back.height, pair.back.rgba.clone()).unwrap();
        let (fw, fh) = (front.width, front.height);
        let (bw, bh) = (back.width, back.height);

        let mut two = TwoSidedState::default();
        two.prepare(front.clone(), back.clone(), 7, 9);
        assert!(two.matches_sources(7, 9));
        assert!(!two.matches_sources(8, 9));
        // Initial guess: mirrored identity about the front centre.
        let t0 = two.transform.clone().unwrap();
        assert!(t0.mirrored && t0.rotation_deg == 0.0);
        assert!(!two.manual.front_holes.is_empty(), "holes detected on front");
        assert!(two.status_line().contains("not aligned"));

        // Auto (combined shape + holes) finds the ground truth.
        let res = two.auto_align(AlignMethod::Auto).expect("auto align");
        assert!(res.confidence > 0.8, "confidence {}", res.confidence);
        let fitted = two.transform.clone().unwrap();
        assert!(fitted.mirrored);
        assert!(
            (fitted.rotation_deg - truth.rotation_deg).abs() < 2.0,
            "rotation {} vs truth {}",
            fitted.rotation_deg,
            truth.rotation_deg
        );
        assert!((fitted.scale - truth.scale).abs() < 0.05);
        // Ground-truth hole centres map onto each other under the fit.
        let probe = hole_probe(&pair);
        for (b, f) in &probe {
            let q = fitted.apply(*b);
            let err = ((q[0] - f[0]).powi(2) + (q[1] - f[1]).powi(2)).sqrt();
            assert!(err < 12.0, "hole mapping error {err:.1} px");
        }
        let summary = two.summary.clone().unwrap();
        assert!(summary.confidence > 0.8);
        assert!(summary.line().contains("conf"));
        assert!(two.status_line().contains("aligned"));
        assert!(two.status_error.is_none());

        // Preview is downscaled and cached.
        two.ensure_preview().unwrap();
        let pv = two.cached_preview().unwrap().clone();
        assert_eq!(pv.width, fit_dims(fw, fh, ALIGN_PREVIEW_MAX_DIM).0);
        assert_eq!(pv.height, fit_dims(fw, fh, ALIGN_PREVIEW_MAX_DIM).1);
        assert!(pv.width <= ALIGN_PREVIEW_MAX_DIM && pv.height <= ALIGN_PREVIEW_MAX_DIM);
        assert!(two.preview_is_current());
        let key = two.preview_key().unwrap();
        // Opacity changes invalidate the cached preview.
        two.set_opacity(0.9);
        assert_ne!(two.preview_key().unwrap(), key);
        assert!(!two.preview_is_current());
        two.ensure_preview().unwrap();
        assert!(two.preview_is_current());
        two.set_opacity(0.5);

        // Nudges change the transform sensibly.
        let before = two.transform.clone().unwrap();
        two.nudge_rotate(1.0);
        let rotated = two.transform.clone().unwrap();
        let c = [fw as f64 * 0.5, fh as f64 * 0.5];
        let p = [321.0, 432.0];
        let bp = before.apply(p);
        let rp = rotated.apply(p);
        let d = ((rp[0] - bp[0]).powi(2) + (rp[1] - bp[1]).powi(2)).sqrt();
        let radius = ((bp[0] - c[0]).powi(2) + (bp[1] - c[1]).powi(2)).sqrt();
        assert!((d - radius * 1.0_f64.to_radians()).abs() < 1e-3, "d={d} r={radius}");
        // The centre stays fixed.
        let cc = rotated.apply(before.invert().unwrap().apply(c));
        assert!((cc[0] - c[0]).abs() < 1e-6 && (cc[1] - c[1]).abs() < 1e-6);
        assert!(two.adjusted);

        two.nudge(-1.0, false);
        let back_to = two.transform.clone().unwrap();
        assert!((back_to.rotation_deg - before.rotation_deg).abs() < 1e-6);

        two.nudge(0.0, true);
        let flipped = two.transform.clone().unwrap();
        assert_ne!(flipped.mirrored, before.mirrored);
        // Flipping twice is the identity.
        two.flip_h();
        let twice = two.transform.clone().unwrap();
        for row in 0..2 {
            for col in 0..3 {
                assert!((twice.matrix[row][col] - before.matrix[row][col]).abs() < 1e-6);
            }
        }
        two.reset_transform();
        assert!(two.summary.is_none());
        assert_eq!(two.transform.clone().unwrap().rotation_deg, 0.0);
        assert!(!two.adjusted);

        // Manual alignment from ground-truth-corresponding hole pairs.
        let n = probe.len().min(3);
        for (b, f) in probe.iter().take(n) {
            assert!(!two.manual.click_front(*f), "front click is pending");
            assert!(two.manual.click_back(*b), "back click completes the pair");
        }
        assert_eq!(two.manual.pair_count(), n);
        assert!(two.manual.ready());
        let mres = two.apply_manual().expect("manual align");
        assert!(mres.confidence > 0.95, "manual confidence {}", mres.confidence);
        assert_eq!(two.summary.as_ref().unwrap().method, "Manual");
        let mfit = two.transform.clone().unwrap();
        let q = mfit.apply(probe[0].0);
        assert!((q[0] - probe[0].1[0]).abs() < 1e-3 && (q[1] - probe[0].1[1]).abs() < 1e-3);

        // Pending flow: back-first click then front click; undo / clear.
        two.manual.clear_pairs();
        assert!(!two.manual.click_back([10.0, 20.0]));
        assert!(two.manual.has_pending());
        assert!(!two.manual.ready());
        assert!(two.manual.click_front([30.0, 40.0]));
        assert_eq!(two.manual.pairs(), vec![ManualPair { front: [30.0, 40.0], back: [10.0, 20.0] }]);
        assert!(two.manual.undo_pair());
        assert_eq!(two.manual.pair_count(), 0);

        // Applying with too few / degenerate pairs surfaces an error.
        two.manual.click_front([100.0, 100.0]);
        two.manual.click_back([100.0, 100.0]);
        two.manual.click_front([100.0, 100.0]);
        two.manual.click_back([100.0, 100.0]);
        let err = two.apply_manual().unwrap_err();
        assert!(err.contains("coincident") || err.contains("collinear"), "{err}");
        assert!(two.manual.error.is_some());
        assert!(two.status_error.is_some());

        // Snap helper: near hole snaps, far point stays.
        let holes = vec![
            DetectedHole {
                position: [50.0, 60.0],
                radius: 5.0,
                kind: om_align::HoleKind::Via,
                confidence: 0.9,
            },
            DetectedHole {
                position: [200.0, 60.0],
                radius: 5.0,
                kind: om_align::HoleKind::Via,
                confidence: 0.9,
            },
        ];
        assert_eq!(ManualPickState::snap_hole(&holes, [54.0, 63.0], 10.0), [50.0, 60.0]);
        assert_eq!(ManualPickState::snap_hole(&holes, [54.0, 63.0], 3.0), [54.0, 63.0]);

        // Exports write readable PNG / JSON files with unique names.
        let dir = std::env::temp_dir().join(format!(
            "om-board-export-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        two.set_opacity(0.5);
        let overlay_path = two.export_overlay(&dir, "testslug").unwrap();
        assert_eq!(overlay_path.file_name().unwrap(), "board_overlay_testslug.png");
        let decoded = image::open(&overlay_path).expect("overlay PNG readable").to_rgba8();
        assert_eq!((decoded.width(), decoded.height()), (fw, fh));
        // Second export does not overwrite the first.
        let overlay_path2 = two.export_overlay(&dir, "testslug").unwrap();
        assert_ne!(overlay_path, overlay_path2);
        assert!(overlay_path.exists() && overlay_path2.exists());

        let aligned_path = two.export_aligned_back(&dir, "testslug").unwrap();
        assert_eq!(aligned_path.file_name().unwrap(), "board_back_aligned_testslug.png");
        let decoded = image::open(&aligned_path).expect("aligned back readable").to_rgba8();
        assert_eq!((decoded.width(), decoded.height()), (fw, fh));
        assert!(decoded.pixels().any(|p| p.0[3] == 255), "aligned back covers the board");
        assert!(decoded.pixels().any(|p| p.0[3] == 0), "outside the board is transparent");

        let json_path = two.save_alignment_json(&dir, "testslug").unwrap();
        let text = std::fs::read_to_string(&json_path).unwrap();
        let parsed: SavedAlignment = serde_json::from_str(&text).expect("valid alignment JSON");
        assert_eq!(parsed.front_size, [fw, fh]);
        assert_eq!(parsed.back_size, [bw, bh]);
        assert_eq!(parsed.summary.method, "Manual");
        assert!(parsed.transform.mirrored);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn align_error_mapping_is_actionable() {
        assert!(friendly_align_error(&AlignError::MaskNotFound).contains("Manual pick"));
        assert!(friendly_align_error(&AlignError::NotEnoughFeatures).contains("Manual pick"));
        assert!(friendly_align_error(&AlignError::LowConfidence { best: Some(0.2) }).contains("0.2"));
        assert!(friendly_align_error(&AlignError::ImageTooSmall).contains("too small"));
        assert!(friendly_align_error(&AlignError::DegeneratePoints).contains("collinear"));
        assert!(friendly_align_error(&AlignError::SingularTransform).contains("singular"));
        assert!(friendly_align_error(&AlignError::InvalidInput("x".into())).contains("x"));
    }

    #[test]
    fn side_export_and_unique_paths() {
        let dir = std::env::temp_dir().join(format!(
            "om-board-side-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let mut st = BoardScanState::new();
        let tiles = synthetic_tiles();
        st.capture_tile(&tiles[0]).unwrap();
        st.capture_tile(&tiles[1]).unwrap();
        let p1 = st.finish_side(BoardSide::Front, &dir, "20260102_030405").unwrap();
        assert_eq!(p1.file_name().unwrap(), "board_front_20260102_030405.png");
        assert!(st.side(BoardSide::Front).finished_path.is_some());
        let img = image::open(&p1).expect("side PNG readable").to_rgba8();
        let (cw, ch) = st.side(BoardSide::Front).session.canvas_size();
        assert_eq!((img.width(), img.height()), (cw, ch));

        // Finishing again with the same slug uses a fresh name.
        let p2 = st.finish_side(BoardSide::Front, &dir, "20260102_030405").unwrap();
        assert_ne!(p1, p2);
        // Capturing another tile clears the finished marker.
        st.capture_tile(&tiles[2]).unwrap();
        assert!(st.side(BoardSide::Front).finished_path.is_none());

        // Empty side cannot be finished.
        assert!(st.finish_side(BoardSide::Back, &dir, "x").is_err());

        // downscale_rgba keeps aspect and fits the limit.
        let small = downscale_rgba(&AlignImage::filled(400, 200, [10, 20, 30, 255]).unwrap(), 100);
        assert_eq!((small.width, small.height), (100, 50));
        assert_eq!(small.rgba[0..4], [10, 20, 30, 255]);
        // fit_dims edge cases.
        assert_eq!(fit_dims(0, 0, 100), (1, 1));
        assert_eq!(fit_dims(50, 40, 100), (50, 40));
        assert_eq!(fit_dims(200, 100, 100), (100, 50));
        assert_eq!(fit_dims(100, 300, 150), (50, 150));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -----------------------------------------------------------------------
    // Library glue tests (board manifests)
    // -----------------------------------------------------------------------

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "om-board-glue-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("boards")).unwrap();
        dir
    }

    fn write_test_png(path: &Path, w: u32, h: u32, seed: u8) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let mut img = image::RgbaImage::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgba([
                (x * 7 + seed as u32) as u8,
                (y * 5) as u8,
                seed,
                255,
            ]);
        }
        img.save(path).unwrap();
    }

    fn matrix_close(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> bool {
        a.iter().flatten().zip(b.iter().flatten()).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    #[test]
    fn board_id_lifecycle_across_sides_and_fresh_scans() {
        let tmp = temp_root("boardid");
        let boards = tmp.join("boards");
        let tiles = synthetic_tiles();
        let mut st = BoardScanState::new();
        assert!(st.is_empty());
        st.board_id = Some("stale-id".into());
        // First tile of a fresh scan clears any previous board id.
        st.capture_tile(&tiles[0]).unwrap();
        assert!(st.board_id.is_none());
        let id = st.ensure_board_id(&boards);
        assert!(id.starts_with("board_"), "generated id: {id}");
        assert_eq!(st.ensure_board_id(&boards), id, "stable once created");
        // More tiles on the same side and the other side keep the id.
        st.capture_tile(&tiles[1]).unwrap();
        st.set_active_side(BoardSide::Back);
        assert_eq!(st.board_id.as_deref(), Some(id.as_str()));
        st.capture_tile(&tiles[0]).unwrap();
        assert_eq!(st.board_id.as_deref(), Some(id.as_str()));
        // Resetting the back side (emptying the board) and capturing again
        // starts a fresh board.
        st.reset_side();
        assert!(!st.is_empty(), "front tiles still present");
        st.set_active_side(BoardSide::Front);
        st.reset_side();
        assert!(st.is_empty());
        st.capture_tile(&tiles[0]).unwrap();
        assert!(st.board_id.is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn finish_side_upserts_into_library_manifest() {
        let root = temp_root("finish");
        let boards = root.join("boards");
        let tiles = synthetic_tiles();
        let mut st = BoardScanState::new();
        let id = st.ensure_board_id(&boards);
        // Front side: finish -> upsert (this mirrors `board_scan_finish_side`).
        st.capture_tile(&tiles[0]).unwrap();
        st.capture_tile(&tiles[1]).unwrap();
        let front = st.finish_side(BoardSide::Front, &boards, "20260102_030405").unwrap();
        let (fw, fh) = image::image_dimensions(&front).unwrap();
        let rec = library::upsert_board_side(&root, &id, BoardSide::Front, &front, fw, fh).unwrap();
        assert_eq!(rec.front.as_ref().unwrap().path, "boards/board_front_20260102_030405.png");
        assert_eq!((rec.front.as_ref().unwrap().width, rec.front.as_ref().unwrap().height), (fw, fh));
        assert!(rec.back.is_none());
        // Back side: same board id, now both sides are recorded.
        st.set_active_side(BoardSide::Back);
        st.capture_tile(&tiles[0]).unwrap();
        let back = st.finish_side(BoardSide::Back, &boards, "20260102_030405").unwrap();
        let (bw, bh) = image::image_dimensions(&back).unwrap();
        let rec = library::upsert_board_side(&root, &id, BoardSide::Back, &back, bw, bh).unwrap();
        assert_eq!(rec.sides_label(), "Front + Back");
        assert_eq!(rec.back.as_ref().unwrap().path, "boards/board_back_20260102_030405.png");
        assert!(rec.alignment.is_none());

        // Library immediately lists the board and hides the side images.
        let idx = library::scan_library(&root);
        assert_eq!(idx.boards.len(), 1);
        assert_eq!(idx.boards[0].id, id);
        assert_eq!(idx.boards[0].sides_label(), "Front + Back");
        assert!(idx.images.is_empty(), "side PNGs are referenced by the manifest");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn two_sided_sync_persists_alignment_and_exports_to_manifest() {
        let root = temp_root("sync");
        let id = "board_20261228_120000_ab12";
        // A manifest with both sides already recorded.
        write_test_png(&root.join("boards/front.png"), 120, 80, 1);
        write_test_png(&root.join("boards/back.png"), 120, 80, 9);
        library::upsert_board_side(&root, id, BoardSide::Front, &root.join("boards/front.png"), 120, 80).unwrap();
        library::upsert_board_side(&root, id, BoardSide::Back, &root.join("boards/back.png"), 120, 80).unwrap();

        let front = AlignImage::filled(120, 80, [40, 80, 120, 255]).unwrap();
        let back = AlignImage::filled(120, 80, [20, 60, 100, 255]).unwrap();
        let mut two = TwoSidedState::default();
        two.prepare(front, back, library_source_token(), library_source_token());
        two.library_board = Some(LibraryBoardRef {
            root: root.clone(),
            board_id: id.to_string(),
        });
        assert!(!two.matches_sources(1, 2), "library source tokens differ from scan generations");
        let mut synced = two.alignment_rev;
        // Opening the window does not write anything by itself.
        assert!(!sync_alignment_to_library(&two, &mut synced).unwrap());
        assert!(library::load_board_record(&root.join("boards"), id).unwrap().alignment.is_none());

        // Manual alignment -> sync writes the transform + summary.
        two.manual.front_pts = vec![[10.0, 10.0], [100.0, 15.0], [50.0, 60.0]];
        two.manual.back_pts = vec![[110.0, 10.0], [20.0, 15.0], [70.0, 60.0]];
        let res = two.apply_manual().unwrap();
        assert_eq!(two.library_alignment().unwrap().method, "Manual");
        assert!(sync_alignment_to_library(&two, &mut synced).unwrap());
        assert!(!sync_alignment_to_library(&two, &mut synced).unwrap(), "no change -> no write");
        let rec = library::load_board_record(&root.join("boards"), id).unwrap();
        let al = rec.alignment.as_ref().expect("alignment saved in manifest");
        assert!(
            matrix_close(&al.matrix, &two.transform.as_ref().unwrap().matrix),
            "saved matrix matches the applied transform (JSON round-trips to within 1 ulp)"
        );
        assert_eq!(al.method, "Manual");
        assert_eq!(al.inliers, res.inliers);
        assert!((al.confidence - res.confidence).abs() < 1e-6);
        assert!((al.residual_rms_px - res.residual_rms_px).abs() < 1e-9);
        assert_eq!(
            al.translation,
            [
                two.transform.as_ref().unwrap().matrix[0][2],
                two.transform.as_ref().unwrap().matrix[1][2]
            ]
        );
        assert!(al.transform().unwrap().matrix == al.matrix);

        // Nudge -> the updated matrix is persisted.
        two.nudge(0.5, true);
        assert!(sync_alignment_to_library(&two, &mut synced).unwrap());
        let rec = library::load_board_record(&root.join("boards"), id).unwrap();
        assert!(
            matrix_close(
                &rec.alignment.as_ref().unwrap().matrix,
                &two.transform.as_ref().unwrap().matrix
            ),
            "nudged matrix persisted"
        );
        assert!(
            !matrix_close(
                &rec.alignment.as_ref().unwrap().matrix,
                &MirrorTransform::identity_mirrored(120.0).matrix
            ),
            "nudge changed the saved matrix"
        );

        // Exports recorded on the manifest.
        let aligned = two.export_aligned_back(&root.join("boards"), "20261228_120500").unwrap();
        let overlay = two.export_overlay(&root.join("boards"), "20261228_120500").unwrap();
        assert!(record_library_export(&two, Some(&aligned), None).unwrap());
        assert!(record_library_export(&two, None, Some(&overlay)).unwrap());
        assert!(two.export_aligned_back(&root.join("boards"), "x").unwrap().is_file());
        let rec = library::load_board_record(&root.join("boards"), id).unwrap();
        assert_eq!(rec.aligned_back_png.as_deref(), Some("boards/board_back_aligned_20261228_120500.png"));
        assert_eq!(rec.overlay_png.as_deref(), Some("boards/board_overlay_20261228_120500.png"));
        assert!(library::resolve_path(&root, rec.aligned_back_png.as_deref().unwrap()).is_file());
        // Export files are not side images, so the library lists them as images.
        let idx = library::scan_library(&root);
        let names: Vec<&str> = idx.images.iter().map(|i| i.name.as_str()).collect();
        assert!(names.contains(&"board_back_aligned_20261228_120500.png"));
        assert!(names.contains(&"board_overlay_20261228_120500.png"));
        assert!(!names.contains(&"front.png") && !names.contains(&"back.png"));

        // Reset transform -> summary is gone -> manifest alignment cleared.
        two.reset_transform();
        assert!(two.library_alignment().is_none());
        assert!(sync_alignment_to_library(&two, &mut synced).unwrap());
        let rec = library::load_board_record(&root.join("boards"), id).unwrap();
        assert!(rec.alignment.is_none());
        assert_eq!(rec.sides_label(), "Front + Back", "sides and exports kept");
        assert!(rec.overlay_png.is_some());

        // A window not opened for a board writes nothing.
        let mut orphan = TwoSidedState::default();
        let mut rev = 0;
        assert!(!sync_alignment_to_library(&orphan, &mut rev).unwrap());
        assert!(!record_library_export(&orphan, Some(&aligned), None).unwrap());
        orphan.library_board = None;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn two_sided_preloads_saved_library_alignment() {
        let saved = library::SavedAlignment {
            matrix: MirrorTransform::from_params(12.0, 1.03, (88.0, -4.0), true).matrix,
            rotation_deg: 12.0,
            scale: 1.03,
            translation: [88.0, -4.0],
            mirrored: true,
            method: "Combined".into(),
            confidence: 0.97,
            inliers: 11,
            residual_rms_px: 0.42,
            notes: vec!["loaded from manifest".into()],
            saved_utc: "20261228_120000".into(),
        };
        let mut two = TwoSidedState::default();
        two.prepare(
            AlignImage::filled(120, 80, [1, 2, 3, 255]).unwrap(),
            AlignImage::filled(120, 80, [4, 5, 6, 255]).unwrap(),
            library_source_token(),
            library_source_token(),
        );
        assert!(two.summary.is_none());
        let rev_before = two.alignment_rev;
        assert!(two.load_alignment(&saved));
        assert!(two.alignment_rev > rev_before, "loading counts as an alignment change");
        assert_eq!(two.transform.as_ref().unwrap().matrix, saved.matrix);
        let s = two.summary.as_ref().unwrap();
        assert_eq!(s.method, "Combined");
        assert!((s.confidence - 0.97).abs() < 1e-6);
        assert_eq!(s.inliers, 11);
        assert!((s.residual_rms_px - 0.42).abs() < 1e-9);
        assert_eq!(s.notes, vec!["loaded from manifest".to_string()]);
        assert!(two.status_line().contains("aligned"));
        assert!(two.status_error.is_none());
        // Round-trips back to the manifest shape.
        let back = two.library_alignment().unwrap();
        assert_eq!(back.matrix, saved.matrix);
        assert_eq!(back.method, "Combined");
        assert_eq!(back.translation, saved.translation);
        assert!((back.scale - 1.03).abs() < 1e-9);
        // Invalid (singular) saved matrix is rejected.
        let bad = library::SavedAlignment {
            matrix: [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            ..saved.clone()
        };
        let mut other = TwoSidedState::default();
        other.prepare(
            AlignImage::filled(40, 40, [1, 2, 3, 255]).unwrap(),
            AlignImage::filled(40, 40, [4, 5, 6, 255]).unwrap(),
            1,
            2,
        );
        assert!(!other.load_alignment(&bad));
        assert!(other.summary.is_none());
    }

    // -----------------------------------------------------------------------
    // Save-As (explicit chosen path) helpers
    // -----------------------------------------------------------------------

    #[test]
    fn finish_side_to_explicit_path_and_manifest_paths() {
        let root = temp_root("choosepath");
        let outside = temp_root("chooseoutside");
        let tiles = synthetic_tiles();
        let mut st = BoardScanState::new();
        let id = st.ensure_board_id(&root.join("boards"));
        st.capture_tile(&tiles[0]).unwrap();
        st.capture_tile(&tiles[1]).unwrap();

        // Chosen path INSIDE the library root (nested folder, custom name).
        let chosen = root.join("exports").join("my_front_scan.png");
        let out = st.finish_side_to(BoardSide::Front, &chosen).unwrap();
        assert_eq!(out, chosen, "written to exactly the chosen path");
        assert!(chosen.is_file());
        assert_eq!(
            st.side(BoardSide::Front).finished_path.as_deref(),
            Some(chosen.as_path())
        );
        let (cw, ch) = st.side(BoardSide::Front).session.canvas_size();
        let (w, h) = image::image_dimensions(&chosen).unwrap();
        assert_eq!((w, h), (cw, ch));
        let rec = library::upsert_board_side(&root, &id, BoardSide::Front, &chosen, w, h).unwrap();
        assert_eq!(
            rec.front.as_ref().unwrap().path,
            "exports/my_front_scan.png",
            "inside the library root -> stored relative to root"
        );
        assert!(library::resolve_path(&root, &rec.front.as_ref().unwrap().path).is_file());

        // Chosen path OUTSIDE the library root.
        st.set_active_side(BoardSide::Back);
        st.capture_tile(&tiles[0]).unwrap();
        let chosen_back = outside.join("custom folder").join("my_board_back.png");
        let out_back = st.finish_side_to(BoardSide::Back, &chosen_back).unwrap();
        assert_eq!(out_back, chosen_back);
        assert!(chosen_back.is_file(), "parent folders created at the chosen location");
        let (bw, bh) = image::image_dimensions(&chosen_back).unwrap();
        let rec =
            library::upsert_board_side(&root, &id, BoardSide::Back, &chosen_back, bw, bh).unwrap();
        let stored_back = rec.back.as_ref().unwrap().path.clone();
        assert!(
            Path::new(&stored_back).is_absolute(),
            "outside the library root -> stored absolute: {stored_back}"
        );
        assert_eq!(library::resolve_path(&root, &stored_back), library::absolutize(&chosen_back));

        // The Library still shows the board with both chosen files resolvable.
        let idx = library::scan_library(&root);
        assert_eq!(idx.boards.len(), 1);
        let b = &idx.boards[0];
        assert_eq!(b.sides_label(), "Front + Back");
        assert!(library::resolve_path(&root, &b.front.as_ref().unwrap().path).is_file());
        assert!(library::resolve_path(&root, &b.back.as_ref().unwrap().path).is_file());
        let names: Vec<&str> = idx.images.iter().map(|i| i.name.as_str()).collect();
        assert!(
            !names.contains(&"my_front_scan.png"),
            "the chosen front PNG is referenced as a side image, so it is not listed again: {names:?}"
        );
        assert!(!names.contains(&"my_board_back.png"), "file outside the root is not part of the index");

        // The default (dialog-less) helper still keeps the old slug naming and
        // unique collision suffix.
        let p1 = st.finish_side(BoardSide::Front, &root.join("boards"), "20260102_030405").unwrap();
        assert_eq!(p1.file_name().unwrap(), "board_front_20260102_030405.png");
        assert_eq!(st.side(BoardSide::Front).finished_path.as_deref(), Some(p1.as_path()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn two_sided_exports_to_chosen_paths_and_manifest_paths() {
        let root = temp_root("exports");
        let outside = temp_root("exports_out");
        let id = "board_20261228_121500_c0de";
        write_test_png(&root.join("boards/front.png"), 120, 80, 1);
        write_test_png(&root.join("boards/back.png"), 120, 80, 9);
        library::upsert_board_side(&root, id, BoardSide::Front, &root.join("boards/front.png"), 120, 80).unwrap();
        library::upsert_board_side(&root, id, BoardSide::Back, &root.join("boards/back.png"), 120, 80).unwrap();

        let mut two = TwoSidedState::default();
        two.prepare(
            AlignImage::filled(120, 80, [40, 80, 120, 255]).unwrap(),
            AlignImage::filled(120, 80, [20, 60, 100, 255]).unwrap(),
            1,
            2,
        );
        two.library_board = Some(LibraryBoardRef {
            root: root.clone(),
            board_id: id.to_string(),
        });
        two.manual.front_pts = vec![[10.0, 10.0], [100.0, 15.0], [50.0, 60.0]];
        two.manual.back_pts = vec![[110.0, 10.0], [20.0, 15.0], [70.0, 60.0]];
        two.apply_manual().unwrap();
        let mut synced = two.alignment_rev;
        sync_alignment_to_library(&two, &mut synced).unwrap();

        // Chosen paths: aligned back inside the library root, overlay + JSON
        // in a user-chosen folder outside it. All with custom names.
        let aligned = root.join("exports").join("front_frame_back.png");
        let overlay = outside.join("picked").join("overlay_final.png");
        let json = outside.join("picked").join("alignment_info.json");
        assert_eq!(two.export_aligned_back_to_path(&aligned).unwrap(), aligned);
        assert_eq!(two.export_overlay_to_path(&overlay).unwrap(), overlay);
        assert_eq!(two.save_alignment_json_to_path(&json).unwrap(), json);
        assert!(aligned.is_file() && overlay.is_file() && json.is_file());
        assert_eq!(two.last_export.as_deref(), Some(json.as_path()));
        assert!(
            !root.join("exports").join("front_frame_back_2.png").exists(),
            "explicit path is not renamed or suffixed"
        );
        assert_eq!(image::image_dimensions(&aligned).unwrap(), (120, 80));
        assert_eq!(image::image_dimensions(&overlay).unwrap(), (120, 80));
        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&json).unwrap()).unwrap();
        assert!(parsed.get("transform").is_some());
        assert!(parsed.get("summary").is_some());

        // Manifest records the actual saved paths: relative inside root,
        // absolute outside.
        assert!(record_library_export(&two, Some(&aligned), Some(&overlay)).unwrap());
        let rec = library::load_board_record(&root.join("boards"), id).unwrap();
        assert_eq!(
            rec.aligned_back_png.as_deref(),
            Some("exports/front_frame_back.png"),
            "inside library root -> relative"
        );
        let stored_overlay = rec.overlay_png.clone().unwrap();
        assert!(
            Path::new(&stored_overlay).is_absolute(),
            "outside library root -> absolute: {stored_overlay}"
        );
        assert_eq!(library::resolve_path(&root, &stored_overlay), library::absolutize(&overlay));
        assert!(library::resolve_path(&root, &stored_overlay).is_file());
        assert!(library::resolve_path(&root, rec.aligned_back_png.as_deref().unwrap()).is_file());

        // Library still lists the board; the inside-root export is an image,
        // the outside overlay is not part of the index, side PNGs are excluded.
        let idx = library::scan_library(&root);
        assert_eq!(idx.boards.len(), 1);
        assert_eq!(idx.boards[0].sides_label(), "Front + Back");
        let names: Vec<&str> = idx.images.iter().map(|i| i.name.as_str()).collect();
        assert!(names.contains(&"front_frame_back.png"));
        assert!(!names.contains(&"overlay_final.png"));
        assert!(!names.contains(&"front.png") && !names.contains(&"back.png"));

        // Extension helper: only appends when the chosen name has none.
        assert_eq!(
            crate::board_scan::ensure_extension(PathBuf::from("/tmp/x/my_board"), "png"),
            PathBuf::from("/tmp/x/my_board.png")
        );
        assert_eq!(
            crate::board_scan::ensure_extension(PathBuf::from("/tmp/x/my_board.png"), "png"),
            PathBuf::from("/tmp/x/my_board.png")
        );
        assert_eq!(
            crate::board_scan::ensure_extension(PathBuf::from("/tmp/x/notes.v2"), "json"),
            PathBuf::from("/tmp/x/notes.v2"),
            "existing extension kept"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn pane_view_transform_helpers_and_zoom_snap() {
        use super::{
            is_pick_click, pane_clamp_zoom, pane_fit_scale, pane_image_to_screen, pane_pan_by,
            pane_screen_to_image, pane_snap_tolerance_img, pane_transform, pane_zoom_about,
            PaneView, PANE_CLICK_SLOP_PX, PANE_MAX_ZOOM,
        };
        let area = [0.0, 0.0, 600.0, 400.0];
        let (iw, ih) = (1200u32, 800u32);
        let fit = PaneView::fit();
        let fs = pane_fit_scale(area[2], area[3], iw, ih);
        let expect_fs = ((600.0 - 12.0) / 1200.0_f32).min((400.0 - 12.0) / 800.0);
        assert!((fs - expect_fs).abs() < 1e-5, "fit scale: {fs} vs {expect_fs}");
        assert!(
            (pane_fit_scale(400.0, 300.0, 100, 1000) - (300.0 - 12.0) / 1000.0).abs() < 1e-5,
            "fit scale limited by height"
        );
        let t0 = pane_transform(area, iw, ih, &fit);
        assert!((t0.scale - fs).abs() < 1e-6);
        // Fit centres the image in the pane.
        assert!((t0.origin[0] - (300.0 - 1200.0 * fs * 0.5)).abs() < 1e-3);
        assert!((t0.origin[1] - (200.0 - 800.0 * fs * 0.5)).abs() < 1e-3);

        // screen <-> image roundtrip.
        for p in [[0.0, 0.0], [123.25, 77.5], [1200.0, 800.0]] {
            let sp = pane_image_to_screen(&t0, p);
            let back = pane_screen_to_image(&t0, sp);
            assert!(
                (back[0] - p[0]).abs() < 1e-2 && (back[1] - p[1]).abs() < 1e-2,
                "roundtrip {p:?} -> {back:?}"
            );
        }

        // Zoom about the cursor keeps the image point under the cursor fixed.
        let cursor = [332.0, 214.0];
        let before = pane_screen_to_image(&t0, cursor);
        let v1 = pane_zoom_about(area, iw, ih, &fit, cursor, 2.5);
        assert!(!v1.fit && (v1.zoom_rel - 2.5).abs() < 1e-5);
        let t1 = pane_transform(area, iw, ih, &v1);
        assert!((t1.scale - fs * 2.5).abs() < 1e-4);
        let after = pane_screen_to_image(&t1, cursor);
        assert!(
            (after[0] - before[0]).abs() < 1e-3 && (after[1] - before[1]).abs() < 1e-3,
            "cursor anchor moved: {before:?} -> {after:?}"
        );
        // A second zoom from the already zoomed view also anchors the cursor.
        let cursor2 = [410.0, 260.0];
        let before2 = pane_screen_to_image(&t1, cursor2);
        let v2 = pane_zoom_about(area, iw, ih, &v1, cursor2, 1.6);
        let t2 = pane_transform(area, iw, ih, &v2);
        let after2 = pane_screen_to_image(&t2, cursor2);
        assert!(
            (after2[0] - before2[0]).abs() < 1e-3 && (after2[1] - before2[1]).abs() < 1e-3,
            "second zoom anchor moved: {before2:?} -> {after2:?}"
        );

        // Zoom clamps to [1x (fit), PANE_MAX_ZOOM].
        assert_eq!(pane_clamp_zoom(0.2), 1.0);
        assert_eq!(pane_clamp_zoom(99.0), PANE_MAX_ZOOM);
        assert_eq!(
            pane_zoom_about(area, iw, ih, &fit, cursor, 1000.0).zoom_rel,
            PANE_MAX_ZOOM
        );
        let v_out = pane_zoom_about(area, iw, ih, &v1, cursor, 0.001);
        assert_eq!(v_out.zoom_rel, 1.0);
        assert_eq!(v_out.pan, [0.0, 0.0]);
        assert!(v_out.fit, "zooming back to 1x returns to fit");

        // Pan at fit zoom does nothing; zoomed pan is applied and clamped.
        let panned_fit = pane_pan_by(area, iw, ih, &fit, [120.0, -80.0]);
        assert_eq!(panned_fit.pan, [0.0, 0.0]);
        let v4 = pane_zoom_about(area, iw, ih, &fit, [300.0, 200.0], 4.0);
        let moved = pane_pan_by(area, iw, ih, &v4, [-40.0, 25.0]);
        assert!(
            (moved.pan[0] + 40.0).abs() < 1e-3 && (moved.pan[1] - 25.0).abs() < 1e-3,
            "drag delta pans: {:?}",
            moved.pan
        );
        assert!(!moved.fit);
        let clamped = pane_pan_by(area, iw, ih, &v4, [10_000.0, -10_000.0]);
        let fit_w = iw as f32 * fs;
        let fit_h = ih as f32 * fs;
        assert!(
            (clamped.pan[0] - fit_w * (4.0 - 1.0) * 0.5).abs() < 1e-2,
            "pan x clamped: {:?}",
            clamped.pan
        );
        assert!((clamped.pan[1] + fit_h * (4.0 - 1.0) * 0.5).abs() < 1e-2);
        // The clamped view still covers the fitted image footprint: the image
        // can never be lost completely.
        let tc = pane_transform(area, iw, ih, &clamped);
        let tl = pane_image_to_screen(&tc, [0.0, 0.0]);
        let br = pane_image_to_screen(&tc, [iw as f64, ih as f64]);
        let fit_left = 300.0 - fit_w * 0.5;
        let fit_top = 200.0 - fit_h * 0.5;
        assert!(tl[0] <= fit_left + 1e-2 && tl[1] <= fit_top + 1e-2);
        assert!(br[0] >= fit_left + fit_w - 1e-2 && br[1] >= fit_top + fit_h - 1e-2);

        // Click vs drag threshold (~4 px).
        assert!(is_pick_click(
            [100.0, 100.0],
            [102.0, 102.5],
            PANE_CLICK_SLOP_PX
        ));
        assert!(
            is_pick_click([100.0, 100.0], [104.0, 100.0], PANE_CLICK_SLOP_PX),
            "exactly at slop still a click"
        );
        assert!(!is_pick_click(
            [100.0, 100.0],
            [104.5, 100.0],
            PANE_CLICK_SLOP_PX
        ));
        assert!(!is_pick_click(
            [100.0, 100.0],
            [95.0, 100.0],
            PANE_CLICK_SLOP_PX
        ));

        // Snap tolerance stays ~12 screen px -> shrinks in image pixels when
        // zoomed, so high zoom picks the right hole precisely.
        let holes = vec![
            om_align::DetectedHole {
                position: [500.0, 400.0],
                radius: 6.0,
                kind: om_align::HoleKind::Via,
                confidence: 1.0,
            },
            om_align::DetectedHole {
                position: [540.0, 400.0],
                radius: 6.0,
                kind: om_align::HoleKind::Via,
                confidence: 1.0,
            },
        ];
        let t_fit = pane_transform(area, iw, ih, &fit);
        let click_img = [510.0, 400.0];
        let sp_fit = pane_image_to_screen(&t_fit, click_img);
        let raw_fit = pane_screen_to_image(&t_fit, [sp_fit[0], sp_fit[1]]);
        let tol_fit = pane_snap_tolerance_img(t_fit.scale);
        assert!((tol_fit - 12.0 / fs as f64).abs() < 1e-4);
        assert_eq!(
            ManualPickState::snap_hole(&holes, raw_fit, tol_fit),
            holes[0].position,
            "at fit, 10 image px from hole A is inside the ~24 px tolerance"
        );
        let v8 = pane_zoom_about(area, iw, ih, &fit, [300.0, 200.0], 8.0);
        let t8 = pane_transform(area, iw, ih, &v8);
        assert!((t8.scale - fs * 8.0).abs() < 1e-4);
        let tol8 = pane_snap_tolerance_img(t8.scale);
        assert!((tol8 - 12.0 / (fs as f64 * 8.0)).abs() < 1e-4);
        let sp8 = pane_image_to_screen(&t8, click_img);
        let raw8 = pane_screen_to_image(&t8, [sp8[0], sp8[1]]);
        assert_eq!(
            ManualPickState::snap_hole(&holes, raw8, tol8),
            raw8,
            "at 8x the same point is outside the ~3 image px tolerance"
        );
        // A click 2 image px from hole B (~8 screen px at 8x) snaps to B.
        let near_b = [538.0, 400.0];
        let sp_b = pane_image_to_screen(&t8, near_b);
        let raw_b = pane_screen_to_image(&t8, [sp_b[0], sp_b[1]]);
        assert_eq!(
            ManualPickState::snap_hole(&holes, raw_b, tol8),
            holes[1].position,
            "zoomed click snaps to the nearby hole"
        );
        // A click right on hole A at 8x still snaps to A.
        let on_a = pane_image_to_screen(&t8, [500.5, 400.0]);
        let raw_a = pane_screen_to_image(&t8, [on_a[0], on_a[1]]);
        assert_eq!(
            ManualPickState::snap_hole(&holes, raw_a, tol8),
            holes[0].position
        );

        // Default view is fit; prepare() resets both pane views; zoom/pan
        // state lives per pane inside ManualPickState.
        let def = PaneView::default();
        assert!(def.fit && def.zoom_rel == 1.0 && def.pan == [0.0, 0.0]);
        let mut two = TwoSidedState::default();
        two.manual.front_view = v4;
        two.manual.back_view = v8;
        two.prepare(
            AlignImage::filled(40, 40, [10, 20, 30, 255]).unwrap(),
            AlignImage::filled(40, 40, [40, 50, 60, 255]).unwrap(),
            1,
            2,
        );
        assert!(
            two.manual.front_view.fit && two.manual.back_view.fit,
            "prepare resets pane views to fit"
        );
    }

    #[test]
    fn store_views_in_library_writes_clean_sides_and_exports_are_untinted() {
        let root = temp_root("storeviews");
        let id = "board_20261228_130000_beef";
        let front = AlignImage::filled(40, 30, [30, 120, 40, 255]).unwrap();
        let back = AlignImage::filled(40, 30, [200, 90, 30, 255]).unwrap();
        let mut two = TwoSidedState::default();
        two.prepare(front, back, 1, 2);

        let (fp, bp) = store_board_views_in_library(&two, &root, id).unwrap();
        assert!(fp.is_file() && bp.is_file());
        let rec = library::load_board_record(&library::boards_dir_in(&root), id).unwrap();
        assert!(rec.front.is_some() && rec.back.is_some());
        assert_eq!(rec.front.as_ref().unwrap().width, 40);
        assert_eq!(rec.back.as_ref().unwrap().height, 30);

        // Saved back side is the raw (untinted) back: orange-ish, no cyan.
        let saved = image::open(&bp).unwrap().to_rgba8();
        let px = *saved.get_pixel(10, 10);
        assert!(px[0] > 150 && px[1] < 120 && px[2] < 70, "back side tinted? {px:?}");

        // Clean aligned-back export: natural colours (not cyan).
        let aligned_path = root.join("aligned.png");
        let t = om_align::MirrorTransform::identity_mirrored(40.0);
        export_aligned_back_to(two.back.as_ref().unwrap(), &t, 40, 30, &aligned_path).unwrap();
        let al = image::open(&aligned_path).unwrap().to_rgba8();
        let ap = *al
            .pixels()
            .find(|p| p[3] > 200)
            .expect("some opaque pixel in aligned back");
        assert!(ap[0] > 150 && ap[2] < 70, "aligned back should be natural colour, got {ap:?}");

        // Clean front export: natural front colour.
        let front_path = root.join("front.png");
        export_front_to(two.front.as_ref().unwrap(), &front_path).unwrap();
        let fr = image::open(&front_path).unwrap().to_rgba8();
        let fpix = *fr.get_pixel(5, 5);
        assert!(fpix[1] > 100 && fpix[0] < 60, "front export colour changed: {fpix:?}");

        // Overlay preview export is cyan tinted by design.
        let overlay_path = root.join("overlay.png");
        export_overlay_to(
            two.front.as_ref().unwrap(),
            two.back.as_ref().unwrap(),
            &t,
            1.0,
            &overlay_path,
        )
        .unwrap();
        let ov = image::open(&overlay_path).unwrap().to_rgba8();
        let p = *ov.get_pixel(20, 15);
        assert!(p[3] > 200 && p[2] > p[0], "overlay preview should be cyan tinted, got {p:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    // -----------------------------------------------------------------------
    // Board Scan Preview mode (live ghost + feature match)
    // -----------------------------------------------------------------------

    const PREVIEW_TILE: (u32, u32) = (400, 300);

    fn preview_board() -> StitchImage {
        om_stitch::synthetic::generate_pcb(900, 600, 0xB0A2D)
    }

    fn preview_crop(board: &StitchImage, cx: f64, cy: f64) -> Frame {
        let (w, h) = PREVIEW_TILE;
        let tile = om_stitch::synthetic::crop_tile(board, cx, cy, w, h, 0.0, 1.0, 1.0);
        frame_from_stitch(&tile)
    }

    /// Board Scan with one tile (board centre 300,300) and Preview mode on.
    fn preview_state() -> (BoardScanState, StitchImage) {
        let board = preview_board();
        let mut st = BoardScanState::new();
        st.enter_mode();
        st.capture_tile(&preview_crop(&board, 300.0, 300.0)).unwrap();
        st.set_preview_mode(true);
        (st, board)
    }

    #[test]
    fn preview_mode_defaults_and_state_transitions() {
        let mut st = BoardScanState::new();
        assert!(!st.preview_mode);
        assert!(!st.mode_active);
        assert!(st.preview_match.is_none());
        assert!((st.preview_opacity - PREVIEW_OPACITY_DEFAULT).abs() < 1e-6);
        // Ignored while Board Scan is not active.
        st.set_preview_mode(true);
        assert!(!st.preview_mode);
        st.enter_mode();
        st.set_preview_mode(true);
        assert!(st.preview_mode);
        // Opacity clamps.
        st.set_preview_opacity(99.0);
        assert!((st.preview_opacity - PREVIEW_OPACITY_MAX).abs() < 1e-6);
        st.set_preview_opacity(-5.0);
        assert!((st.preview_opacity - PREVIEW_OPACITY_MIN).abs() < 1e-6);
        st.set_preview_opacity(f32::NAN);
        assert!((st.preview_opacity - PREVIEW_OPACITY_DEFAULT).abs() < 1e-6);
        // Toggling off clears; toggling back on works.
        st.toggle_preview_mode();
        assert!(!st.preview_mode);
        st.toggle_preview_mode();
        assert!(st.preview_mode);
        // exit_mode forces preview mode off.
        st.exit_mode();
        assert!(!st.preview_mode);
        assert!(!st.mode_active);
        // enter_mode starts with preview mode off.
        st.enter_mode();
        st.set_preview_mode(true);
        assert!(st.preview_mode);
        st.enter_mode();
        assert!(!st.preview_mode);
        assert!(st.preview_match.is_none());
    }

    #[test]
    fn preview_match_attaches_overlapping_live_frame() {
        let (mut st, board) = preview_state();
        // Live view shifted 80 px right / 40 px down on the board relative to
        // the tile: live content maps to tile x+80, y+40.
        let live = preview_crop(&board, 380.0, 340.0);
        st.maybe_update_preview_match(&live, 10.0);
        let m = st
            .preview_match
            .clone()
            .expect("overlapping live frame should match");
        assert_eq!(m.matched_with, 0);
        assert_eq!(m.generation, st.active().generation);
        assert!((m.matched_at - 10.0).abs() < 1e-9);
        assert!(m.inliers > 0 && m.confidence > 0.0 && m.overlap_fraction > 0.0);
        assert!(matches!(
            m.method,
            om_stitch::AlignmentMethod::Features | om_stitch::AlignmentMethod::PhaseCorrelation
        ));
        assert!(st.valid_preview_match().is_some());
        assert!(st.active().last_error.is_none());

        // Live centre maps to tile centre shifted by the known offset.
        let session = &st.active().session;
        let (origin, full) = (session.canvas_origin(), session.canvas_size());
        assert_eq!(full, PREVIEW_TILE);
        let scale = 0.5; // pretend the preview was downscaled to 200×150
        let preview_dims = [
            (full.0 as f32 * scale) as u32,
            (full.1 as f32 * scale) as u32,
        ];
        let center = live_to_preview_point(
            [199.5, 149.5],
            &m.transform,
            origin,
            full,
            preview_dims,
        );
        let ex_x = (199.5 + 80.0 - origin.0 as f64) * scale as f64;
        let ex_y = (149.5 + 40.0 - origin.1 as f64) * scale as f64;
        assert!((center[0] as f64 - ex_x).abs() < 3.0, "x {center:?} vs {ex_x}");
        assert!((center[1] as f64 - ex_y).abs() < 3.0, "y {center:?} vs {ex_y}");

        // Full-resolution preview (400×300) maps 1:1 to the tile frame.
        let full_pt = live_to_preview_point(
            [199.5, 149.5],
            &m.transform,
            origin,
            full,
            [full.0, full.1],
        );
        assert!((full_pt[0] - 279.5).abs() < 3.0, "{full_pt:?}");
        assert!((full_pt[1] - 189.5).abs() < 3.0, "{full_pt:?}");

        // Footprint corners follow the same mapping and stay an axis-aligned
        // rectangle for this translation-only match.
        let fp = preview_match_footprint(&m.transform, [400, 300], origin, full, [400, 300]);
        assert!(fp[0][0] < fp[1][0] && fp[0][1] < fp[3][1]);
    }

    #[test]
    fn preview_match_rejects_identical_frame_and_matches_same_view() {
        // A live frame identical to the stored tile is accepted by
        // match_preview (near-identity allowed) and maps onto the same spot.
        let (mut st, board) = preview_state();
        let same = preview_crop(&board, 300.0, 300.0);
        st.maybe_update_preview_match(&same, 1.0);
        let m = st
            .preview_match
            .clone()
            .expect("identical frame should still register in preview");
        assert_eq!(m.matched_with, 0);
        let session = &st.active().session;
        let pt = live_to_preview_point(
            [200.0, 150.0],
            &m.transform,
            session.canvas_origin(),
            session.canvas_size(),
            [PREVIEW_TILE.0, PREVIEW_TILE.1],
        );
        assert!((pt[0] - 200.0).abs() < 3.0, "{pt:?}");
        assert!((pt[1] - 150.0).abs() < 3.0, "{pt:?}");
    }

    #[test]
    fn preview_match_throttle_grace_and_failure() {
        let (mut st, board) = preview_state();
        let live = preview_crop(&board, 380.0, 340.0);
        st.maybe_update_preview_match(&live, 10.0);
        let first = st.preview_match.clone().expect("match");
        assert_eq!(first.matched_at, 10.0);

        // Inside the throttle interval: no new attempt / no change.
        let later = preview_crop(&board, 340.0, 300.0);
        st.maybe_update_preview_match(&later, 10.05);
        assert_eq!(st.preview_match.as_ref().unwrap().matched_at, 10.0);
        assert_eq!(st.preview_match.as_ref().unwrap().transform, first.transform);

        // After the interval the transform updates.
        st.maybe_update_preview_match(&later, 10.25);
        let second = st.preview_match.clone().expect("match");
        assert_eq!(second.matched_at, 10.25);

        // An unrelated frame fails: within the grace window the previous match
        // is kept (no flicker, no error set).
        let other_board = om_stitch::synthetic::generate_pcb(900, 600, 0xDEAD_BEEF);
        let unrelated = preview_crop(&other_board, 300.0, 300.0);
        st.maybe_update_preview_match(&unrelated, 10.5);
        let kept = st.preview_match.clone().expect("fresh match kept through grace");
        assert_eq!(kept.matched_at, 10.25);
        assert_eq!(kept.transform, second.transform);
        assert!(st.active().last_error.is_none());

        // Past the grace window the stale match is cleared.
        st.maybe_update_preview_match(&unrelated, 11.3);
        assert!(st.preview_match.is_none());
        assert!(st.valid_preview_match().is_none());
        assert!(st.active().last_error.is_none());

        // Mode off / inactive / no tiles: cleared and no match.
        st.maybe_update_preview_match(&live, 12.0);
        assert!(st.preview_match.is_some());
        st.set_preview_mode(false);
        assert!(st.preview_match.is_none());
        st.set_preview_mode(true);
        st.maybe_update_preview_match(&live, 13.0);
        assert!(st.preview_match.is_some());
        st.exit_mode();
        st.maybe_update_preview_match(&live, 14.0);
        assert!(st.preview_match.is_none());
        // Zero tiles.
        let mut empty = BoardScanState::new();
        empty.enter_mode();
        empty.set_preview_mode(true);
        empty.maybe_update_preview_match(&live, 1.0);
        assert!(empty.preview_match.is_none());
    }

    #[test]
    fn preview_match_invalidated_by_tile_changes() {
        let (mut st, board) = preview_state();
        let live = preview_crop(&board, 380.0, 340.0);
        st.maybe_update_preview_match(&live, 1.0);
        assert!(st.preview_match.is_some());

        // Capture clears the match (transform may no longer apply).
        st.capture_tile(&preview_crop(&board, 500.0, 300.0)).unwrap();
        assert!(st.preview_match.is_none());
        st.maybe_update_preview_match(&live, 2.0);
        assert!(st.preview_match.is_some());

        // Undo clears it too.
        assert!(st.undo_last());
        assert!(st.preview_match.is_none());
        st.maybe_update_preview_match(&live, 3.0);
        assert!(st.preview_match.is_some());

        // Switching side clears it.
        st.set_active_side(BoardSide::Back);
        assert!(st.preview_match.is_none());

        // Reset clears it.
        st.set_active_side(BoardSide::Front);
        st.maybe_update_preview_match(&live, 4.0);
        assert!(st.preview_match.is_some());
        st.reset_side();
        assert!(st.preview_match.is_none());

        // A match made before a new tile belongs to the old generation and is
        // not treated as valid.
        st.capture_tile(&preview_crop(&board, 300.0, 300.0)).unwrap();
        st.maybe_update_preview_match(&live, 5.0);
        let stale = st.preview_match.clone().expect("match");
        assert_eq!(stale.generation, st.active().generation);
        st.sides[0].generation = stale.generation + 1;
        assert!(st.valid_preview_match().is_none());
    }

    #[test]
    fn preview_coordinate_helpers() {
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        // Identity mapping, origin 0, full 800×600, preview 400×300 (0.5×).
        let p = live_to_preview_point([100.0, 200.0], &identity, (0, 0), (800, 600), [400, 300]);
        assert!((p[0] - 50.0).abs() < 1e-4 && (p[1] - 100.0).abs() < 1e-4, "{p:?}");

        // Translated transform with a positive origin: canvas (10,5) - (10,5) = 0.
        let translated = [[1.0, 0.0, 10.0], [0.0, 1.0, 5.0], [0.0, 0.0, 1.0]];
        let p = live_to_preview_point([0.0, 0.0], &translated, (10, 5), (800, 600), [400, 300]);
        assert!(p[0].abs() < 1e-4 && p[1].abs() < 1e-4, "{p:?}");

        // Negative origin adds the offset before scaling.
        let p = live_to_preview_point([0.0, 0.0], &translated, (-40, -20), (800, 600), [400, 300]);
        assert!((p[0] - 25.0).abs() < 1e-4 && (p[1] - 12.5).abs() < 1e-4, "{p:?}");

        // Scale + translation (2× zoom of the live frame).
        let scaled = [[2.0, 0.0, 100.0], [0.0, 2.0, 50.0], [0.0, 0.0, 1.0]];
        let p = live_to_preview_point([10.0, 20.0], &scaled, (100, 50), (800, 600), [400, 300]);
        assert!((p[0] - 10.0).abs() < 1e-4 && (p[1] - 20.0).abs() < 1e-4, "{p:?}");

        // Footprint uses the [-0.5, w-0.5] pixel-centre convention.
        let fp = preview_match_footprint(&identity, [100, 50], (0, 0), (200, 100), [100, 50]);
        assert!((fp[0][0] + 0.25).abs() < 1e-4 && (fp[0][1] + 0.25).abs() < 1e-4, "{fp:?}");
        assert!((fp[1][0] - 49.75).abs() < 1e-4, "{fp:?}");
        assert!((fp[2][0] - 49.75).abs() < 1e-4 && (fp[2][1] - 24.75).abs() < 1e-4, "{fp:?}");
        assert!((fp[3][0] + 0.25).abs() < 1e-4 && (fp[3][1] - 24.75).abs() < 1e-4, "{fp:?}");
    }


    #[test]
    fn sharpness_upgrade_capture_reports_upgrade() {
        let board = om_stitch::synthetic::generate_pcb(700, 500, 0x5A17);
        let sharp = om_stitch::synthetic::crop_tile(&board, 350.0, 250.0, 320, 240, 0.0, 1.0, 1.0);
        // Blurred copy of the same view (3×3 box blur, twice).
        let mut blurry = sharp.rgba.clone();
        let (w, h) = (sharp.width as usize, sharp.height as usize);
        for _ in 0..2 {
            let src = blurry.clone();
            for y in 0..h {
                for x in 0..w {
                    for c in 0..3 {
                        let mut sum = 0u32;
                        let mut n = 0u32;
                        for dy in -1i32..=1 {
                            for dx in -1i32..=1 {
                                let xx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                                let yy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                                sum += src[(yy * w + xx) * 4 + c] as u32;
                                n += 1;
                            }
                        }
                        blurry[(y * w + x) * 4 + c] = (sum / n) as u8;
                    }
                }
            }
        }
        let blurry_frame = Frame::new(
            "test",
            1,
            1,
            sharp.width,
            sharp.height,
            PixelFormat::Rgba8,
            Bytes::from(blurry),
        );
        let sharp_frame = frame_from_stitch(&sharp);

        let mut st = BoardScanState::new();
        st.enter_mode();
        let p0 = st.capture_tile(&blurry_frame).unwrap();
        assert_eq!(p0.index, 0);
        assert_eq!(capture_report(BoardSide::Front, 1, &p0).0, "Front side · first tile captured");

        // Same position, sharper: accepted as a sharpness upgrade.
        let p1 = st
            .capture_tile(&sharp_frame)
            .unwrap_or_else(|e| panic!("sharp upgrade rejected: {e}"));
        assert_eq!(p1.method, om_stitch::AlignmentMethod::SharpnessUpgrade);
        let (title, detail) = capture_report(BoardSide::Front, 2, &p1);
        assert_eq!(title, "Front side · sharper tile 2 merged");
        assert!(detail.contains("sharper pixels"));
        assert_eq!(st.tile_count(BoardSide::Front), 2);
    }

}
