//! Library core: board manifests, the library index, thumbnail / preview
//! loading and viewer state.
//!
//! Everything in this module is UI-independent (no egui) so the whole library
//! can be tested headless with temp directories:
//!
//! * [`BoardRecord`] — persisted board manifest stored as `boards/<id>.json`;
//!   references the front/back side PNGs, the saved alignment transform and
//!   the exported overlay / aligned-back PNG paths.
//! * [`scan_library`] — enumerates boards, images (excluding side images that
//!   are referenced by a board manifest) and recordings under a library root.
//! * [`ThumbnailLoader`] — background workers that decode + downscale card
//!   thumbnails without blocking the UI.
//! * [`BoardViewerState`] / [`ImageViewerState`] / [`LibraryState`] — state
//!   behind the gallery, board viewer (Front / Back / Aligned overlay with
//!   opacity + cyan tint) and image viewer.
//!
//! UI painting lives in `library_ui.rs`.

// The library core is a self-contained API: some helpers (e.g. `save_alignment`,
// `load_blocking`, cache diagnostics) are exercised by tests or kept for
// non-UI callers rather than the current UI paths.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use crossbeam_channel::{unbounded, Receiver, Sender};
use om_align::{
    overlay, warp_image, AlignmentMethod, AlignmentResult, MirrorTransform, RgbaImage as AlignImage,
};
use serde::{Deserialize, Serialize};

use crate::board_scan::{fit_dims, preview_transform, BoardSide, BACK_TINT};

/// Long side of the front/back previews kept in memory by the board viewer.
pub const BOARD_PREVIEW_MAX_DIM: u32 = 1800;
/// Long side of gallery card thumbnails.
pub const THUMB_MAX_DIM: u32 = 320;
/// Long side of the image viewer preview.
pub const IMAGE_VIEW_MAX_DIM: u32 = 2600;

/// Image extensions shown in the library gallery.
pub const IMAGE_EXTS: [&str; 7] = ["png", "jpg", "jpeg", "tif", "tiff", "webp", "bmp"];
/// Video extensions picked up from `<root>/recordings`.
pub const VIDEO_EXTS: [&str; 4] = ["mp4", "mov", "avi", "mkv"];

// ---------------------------------------------------------------------------
// Library paths
// ---------------------------------------------------------------------------

/// Built-in default library folder: `~/Pictures/OpenMicro` (falls back to
/// `./OpenMicro` when `HOME` is unset).
pub fn default_library_root() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Pictures").join("OpenMicro")
}

/// `OPENMICRO_LIBRARY_DIR` when set and non-empty (dev / test override that
/// wins over the persisted setting).
pub fn env_library_override() -> Option<PathBuf> {
    match std::env::var_os("OPENMICRO_LIBRARY_DIR") {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => None,
    }
}

/// Pure precedence rule: env override > persisted setting > default. Empty
/// values count as unset.
pub fn resolve_library_root(env_override: Option<&Path>, setting: Option<&Path>) -> PathBuf {
    if let Some(env) = env_override {
        if !env.as_os_str().is_empty() {
            return env.to_path_buf();
        }
    }
    if let Some(setting) = setting {
        if !setting.as_os_str().is_empty() {
            return setting.to_path_buf();
        }
    }
    default_library_root()
}

static ACTIVE_LIBRARY_ROOT: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn active_root_cell() -> &'static Mutex<Option<PathBuf>> {
    ACTIVE_LIBRARY_ROOT.get_or_init(|| Mutex::new(None))
}

/// Set the in-process active library folder (snaps, boards, recordings,
/// exports and the Library browser all follow it).
pub fn set_active_library_root(root: PathBuf) {
    *active_root_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(root);
}

/// Initialise the active library folder from persisted settings at startup
/// (env override still wins). Returns the active root.
pub fn init_active_library_root(settings: &crate::settings::Settings) -> PathBuf {
    let root = resolve_library_root(
        env_library_override().as_deref(),
        settings.library_root.as_deref(),
    );
    set_active_library_root(root.clone());
    root
}

/// Active library root: env override > persisted setting (initialised at app
/// startup via [`init_active_library_root`]) > `~/Pictures/OpenMicro`.
pub fn library_root() -> PathBuf {
    if let Some(root) = active_root_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return root;
    }
    resolve_library_root(env_library_override().as_deref(), None)
}

pub fn boards_dir_in(root: &Path) -> PathBuf {
    root.join("boards")
}

pub fn recordings_dir_in(root: &Path) -> PathBuf {
    root.join("recordings")
}

/// UTC stamp helper (`YYYYMMDD_HHMMSS`).
pub fn utc_now_stamp() -> String {
    crate::session::utc_stamp()
}

/// Lexically normalise `p` into an absolute path (resolves `.` / `..` where
/// possible without requiring the path to exist).
pub fn absolutize(p: &Path) -> PathBuf {
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    };
    let absolute = joined.is_absolute();
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !absolute {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Storage form of a path in a manifest: relative to `root` when the file is
/// inside the library root, absolute otherwise.
pub fn store_path(root: &Path, path: &Path) -> String {
    let root_abs = absolutize(root);
    let abs = absolutize(path);
    if let Ok(rel) = abs.strip_prefix(&root_abs) {
        if !rel.as_os_str().is_empty() {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    abs.to_string_lossy().into_owned()
}

/// Resolve a path stored by [`store_path`] (relative to root, or absolute).
pub fn resolve_path(root: &Path, stored: &str) -> PathBuf {
    let p = Path::new(stored);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    }
}

/// Reference from the two-sided alignment window to the library board whose
/// manifest should receive the alignment / export paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryBoardRef {
    pub root: PathBuf,
    pub board_id: String,
}

// ---------------------------------------------------------------------------
// Board manifests
// ---------------------------------------------------------------------------

/// One side (front/back) of a saved board.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoardSideImage {
    /// Relative to the library root when inside it, absolute otherwise.
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub saved_utc: String,
}

/// Alignment persisted inside a board manifest. The matrix maps back-side
/// pixel coordinates to front-side pixel coordinates (mirrored similarity).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedAlignment {
    pub matrix: [[f64; 3]; 3],
    pub rotation_deg: f64,
    pub scale: f64,
    pub translation: [f64; 2],
    pub mirrored: bool,
    pub method: String,
    pub confidence: f32,
    pub inliers: usize,
    pub residual_rms_px: f64,
    #[serde(default)]
    pub notes: Vec<String>,
    pub saved_utc: String,
}

impl SavedAlignment {
    /// Build from an alignment engine result.
    pub fn from_result(result: &AlignmentResult, saved_utc: String) -> Self {
        let t = &result.transform;
        Self {
            matrix: t.matrix,
            rotation_deg: t.rotation_deg,
            scale: t.scale,
            translation: [t.matrix[0][2], t.matrix[1][2]],
            mirrored: t.mirrored,
            method: method_name(result.method).to_string(),
            confidence: result.confidence,
            inliers: result.inliers,
            residual_rms_px: result.residual_rms_px,
            notes: result.notes.clone(),
            saved_utc,
        }
    }

    /// Rebuild the transform engine type from the saved matrix.
    pub fn transform(&self) -> Result<MirrorTransform, String> {
        MirrorTransform::from_matrix(self.matrix)
            .map_err(|e| format!("saved alignment transform is invalid: {e}"))
    }

    /// Short status chip text, e.g. `Aligned · Combined · conf 0.97`.
    pub fn chip_text(&self) -> String {
        format!(
            "Aligned · {} · conf {:.2}",
            if self.method.is_empty() {
                "Manual"
            } else {
                &self.method
            },
            self.confidence
        )
    }
}

/// Public label of an alignment method (matches `board_scan::method_label`).
pub fn method_name(m: AlignmentMethod) -> &'static str {
    match m {
        AlignmentMethod::Shape => "Shape",
        AlignmentMethod::Holes => "Holes",
        AlignmentMethod::Combined => "Combined",
        AlignmentMethod::Manual => "Manual",
    }
}

/// Board manifest (`boards/<id>.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoardRecord {
    pub id: String,
    pub name: String,
    pub created_utc: String,
    pub updated_utc: String,
    #[serde(default)]
    pub front: Option<BoardSideImage>,
    #[serde(default)]
    pub back: Option<BoardSideImage>,
    #[serde(default)]
    pub alignment: Option<SavedAlignment>,
    /// Relative to the library root when possible.
    #[serde(default)]
    pub aligned_back_png: Option<String>,
    /// Relative to the library root when possible.
    #[serde(default)]
    pub overlay_png: Option<String>,
}

impl BoardRecord {
    pub fn side(&self, side: BoardSide) -> Option<&BoardSideImage> {
        match side {
            BoardSide::Front => self.front.as_ref(),
            BoardSide::Back => self.back.as_ref(),
        }
    }

    pub fn side_mut(&mut self, side: BoardSide) -> &mut Option<BoardSideImage> {
        match side {
            BoardSide::Front => &mut self.front,
            BoardSide::Back => &mut self.back,
        }
    }

    pub fn has_front(&self) -> bool {
        self.front.is_some()
    }

    pub fn has_back(&self) -> bool {
        self.back.is_some()
    }

    pub fn has_both_sides(&self) -> bool {
        self.front.is_some() && self.back.is_some()
    }

    pub fn is_aligned(&self) -> bool {
        self.alignment.is_some()
    }

    /// `"Front + Back"`, `"Front only"`, `"Back only"` or `"No images"`.
    pub fn sides_label(&self) -> &'static str {
        match (&self.front, &self.back) {
            (Some(_), Some(_)) => "Front + Back",
            (Some(_), None) => "Front only",
            (None, Some(_)) => "Back only",
            (None, None) => "No images",
        }
    }
}

/// Default display name for a generated board id, e.g.
/// `board_20261228_140500_ab12` → `Board 2026-12-28 14:05 UTC`.
pub fn default_board_name(created_utc: &str) -> String {
    let b = created_utc.as_bytes();
    if created_utc.len() >= 13 && b[8] == b'_' {
        format!(
            "Board {}-{}-{} {}:{} UTC",
            &created_utc[0..4],
            &created_utc[4..6],
            &created_utc[6..8],
            &created_utc[9..11],
            &created_utc[11..13]
        )
    } else {
        "Board".to_string()
    }
}

/// Generate a unique board id `board_<utc>_<short>` for `boards_dir`.
pub fn new_board_id(boards_dir: &Path) -> String {
    let stamp = utc_now_stamp();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0) as u64;
    let mut salt = nanos ^ ((std::process::id() as u64) << 20);
    for _ in 0..10_000 {
        salt = salt
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let short = format!("{:04x}", (salt >> 32) & 0xffff);
        let id = format!("board_{stamp}_{short}");
        if !board_record_path(boards_dir, &id).exists() {
            return id;
        }
    }
    format!("board_{stamp}_{:08x}", salt as u32)
}

/// `boards_dir/<id>.json`.
pub fn board_record_path(boards_dir: &Path, id: &str) -> PathBuf {
    boards_dir.join(format!("{id}.json"))
}

fn valid_board_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains("..")
        && !id.starts_with('.')
}

/// Load a board manifest from `boards_dir`. Tolerates nothing — callers that
/// enumerate many records should use [`list_board_records`].
pub fn load_board_record(boards_dir: &Path, id: &str) -> Result<BoardRecord, String> {
    if !valid_board_id(id) {
        return Err(format!("invalid board id: {id}"));
    }
    let path = board_record_path(boards_dir, id);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let mut record: BoardRecord = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not a valid board manifest: {e}", path.display()))?;
    if record.id.is_empty() {
        record.id = id.to_string();
    }
    Ok(record)
}

/// Write a board manifest, stamping `updated_utc`.
pub fn save_board_record(boards_dir: &Path, record: &mut BoardRecord) -> Result<(), String> {
    if !valid_board_id(&record.id) {
        return Err(format!("invalid board id: {}", record.id));
    }
    std::fs::create_dir_all(boards_dir)
        .map_err(|e| format!("could not create {}: {e}", boards_dir.display()))?;
    record.updated_utc = utc_now_stamp();
    let json = serde_json::to_string_pretty(record)
        .map_err(|e| format!("could not serialise board manifest: {e}"))?;
    let path = board_record_path(boards_dir, &record.id);
    std::fs::write(&path, json).map_err(|e| format!("could not write {}: {e}", path.display()))
}

/// List every valid board manifest in `boards_dir`, newest first. Invalid or
/// unreadable files are skipped.
pub fn list_board_records(boards_dir: &Path) -> Vec<BoardRecord> {
    let Ok(entries) = std::fs::read_dir(boards_dir) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !valid_board_id(stem) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match serde_json::from_str::<BoardRecord>(&text) {
            Ok(mut rec) => {
                if rec.id.is_empty() {
                    rec.id = stem.to_string();
                }
                if valid_board_id(&rec.id) {
                    records.push(rec);
                }
            }
            Err(e) => {
                tracing::debug!(path = %path.display(), "skipping invalid board manifest: {e}");
            }
        }
    }
    records.sort_by(|a, b| {
        let ka = if a.updated_utc.is_empty() {
            &a.created_utc
        } else {
            &a.updated_utc
        };
        let kb = if b.updated_utc.is_empty() {
            &b.created_utc
        } else {
            &b.updated_utc
        };
        kb.cmp(ka)
            .then_with(|| b.created_utc.cmp(&a.created_utc))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    records
}

fn load_or_new_record(root: &Path, board_id: &str) -> BoardRecord {
    let boards_dir = boards_dir_in(root);
    match load_board_record(&boards_dir, board_id) {
        Ok(rec) => rec,
        Err(_) => {
            let now = utc_now_stamp();
            BoardRecord {
                id: board_id.to_string(),
                name: default_board_name(&now),
                created_utc: now.clone(),
                updated_utc: now,
                front: None,
                back: None,
                alignment: None,
                aligned_back_png: None,
                overlay_png: None,
            }
        }
    }
}

/// Record a freshly saved side image on a board manifest, creating the
/// manifest when it does not exist yet.
pub fn upsert_board_side(
    root: &Path,
    board_id: &str,
    side: BoardSide,
    image_path: &Path,
    width: u32,
    height: u32,
) -> Result<BoardRecord, String> {
    if !valid_board_id(board_id) {
        return Err(format!("invalid board id: {board_id}"));
    }
    let boards_dir = boards_dir_in(root);
    let mut rec = load_or_new_record(root, board_id);
    let now = utc_now_stamp();
    *rec.side_mut(side) = Some(BoardSideImage {
        path: store_path(root, image_path),
        width,
        height,
        saved_utc: now,
    });
    save_board_record(&boards_dir, &mut rec)?;
    Ok(rec)
}

/// Persist an alignment engine result on the board manifest.
pub fn save_alignment(
    root: &Path,
    board_id: &str,
    result: &AlignmentResult,
) -> Result<BoardRecord, String> {
    let saved = SavedAlignment::from_result(result, utc_now_stamp());
    save_alignment_record(root, board_id, &saved)
}

/// Persist an already-built [`SavedAlignment`] on the board manifest.
pub fn save_alignment_record(
    root: &Path,
    board_id: &str,
    saved: &SavedAlignment,
) -> Result<BoardRecord, String> {
    if !valid_board_id(board_id) {
        return Err(format!("invalid board id: {board_id}"));
    }
    let boards_dir = boards_dir_in(root);
    let mut rec = load_or_new_record(root, board_id);
    rec.alignment = Some(saved.clone());
    save_board_record(&boards_dir, &mut rec)?;
    Ok(rec)
}

/// Remove the saved alignment from a board manifest (transform was reset).
pub fn clear_alignment(root: &Path, board_id: &str) -> Result<BoardRecord, String> {
    if !valid_board_id(board_id) {
        return Err(format!("invalid board id: {board_id}"));
    }
    let boards_dir = boards_dir_in(root);
    let mut rec = load_or_new_record(root, board_id);
    rec.alignment = None;
    save_board_record(&boards_dir, &mut rec)?;
    Ok(rec)
}

/// Record export paths (`aligned_back_png` / `overlay_png`) on the manifest.
/// Only `Some` arguments overwrite the stored path.
pub fn set_export_paths(
    root: &Path,
    board_id: &str,
    aligned_back_png: Option<&Path>,
    overlay_png: Option<&Path>,
) -> Result<BoardRecord, String> {
    if !valid_board_id(board_id) {
        return Err(format!("invalid board id: {board_id}"));
    }
    let boards_dir = boards_dir_in(root);
    let mut rec = load_or_new_record(root, board_id);
    if let Some(p) = aligned_back_png {
        rec.aligned_back_png = Some(store_path(root, p));
    }
    if let Some(p) = overlay_png {
        rec.overlay_png = Some(store_path(root, p));
    }
    save_board_record(&boards_dir, &mut rec)?;
    Ok(rec)
}

/// Create a new board manifest that references existing images (no copies).
/// `front_path` / `back_path` may be relative or absolute; at least one is
/// required. `name` defaults to a date-based name when empty.
pub fn create_board_from_images(
    root: &Path,
    front_path: Option<&Path>,
    back_path: Option<&Path>,
    name: &str,
) -> Result<BoardRecord, String> {
    if front_path.is_none() && back_path.is_none() {
        return Err("Pick at least one image for the board.".into());
    }
    let boards_dir = boards_dir_in(root);
    std::fs::create_dir_all(&boards_dir)
        .map_err(|e| format!("could not create {}: {e}", boards_dir.display()))?;
    let id = new_board_id(&boards_dir);
    let now = utc_now_stamp();
    let side_image = |p: &Path| -> Result<BoardSideImage, String> {
        let abs = absolutize(p);
        if !abs.is_file() {
            return Err(format!("Image not found: {}", abs.display()));
        }
        let (w, h) = image::image_dimensions(&abs)
            .map_err(|e| format!("Could not read {}: {e}", abs.display()))?;
        Ok(BoardSideImage {
            path: store_path(root, &abs),
            width: w,
            height: h,
            saved_utc: now.clone(),
        })
    };
    let trimmed = name.trim();
    let front = front_path.map(&side_image).transpose()?;
    let back = back_path.map(&side_image).transpose()?;
    let mut rec = BoardRecord {
        id: id.clone(),
        name: if trimmed.is_empty() {
            default_board_name(&now)
        } else {
            trimmed.to_string()
        },
        created_utc: now.clone(),
        updated_utc: now,
        front,
        back,
        alignment: None,
        aligned_back_png: None,
        overlay_png: None,
    };
    save_board_record(&boards_dir, &mut rec)?;
    Ok(rec)
}

// ---------------------------------------------------------------------------
// Index
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ImageEntry {
    /// Absolute path.
    pub path: PathBuf,
    /// Path relative to the library root, `/`-separated.
    pub rel: String,
    pub name: String,
    pub size_bytes: u64,
    pub modified: Option<SystemTime>,
    /// Known at scan time from the file header (lazy-friendly, may be `None`).
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct VideoEntry {
    pub path: PathBuf,
    pub rel: String,
    pub name: String,
    pub size_bytes: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Debug, Default)]
pub struct LibraryIndex {
    pub boards: Vec<BoardRecord>,
    pub images: Vec<ImageEntry>,
    pub videos: Vec<VideoEntry>,
}

impl LibraryIndex {
    pub fn counts(&self) -> (usize, usize, usize) {
        (self.boards.len(), self.images.len(), self.videos.len())
    }

    pub fn find_board(&self, id: &str) -> Option<&BoardRecord> {
        self.boards.iter().find(|b| b.id == id)
    }

    pub fn contains_selected(&self, selected: &str) -> bool {
        self.boards.iter().any(|b| b.id == selected)
            || self
                .images
                .iter()
                .any(|i| i.path.to_string_lossy() == selected)
            || self
                .videos
                .iter()
                .any(|v| v.path.to_string_lossy() == selected)
    }

    /// Entries for a filter, newest first. Boards are ordered by manifest
    /// `updated_utc`, images/videos by file modified time.
    pub fn entries(&self, filter: LibraryFilter) -> Vec<GalleryEntry<'_>> {
        let mut out: Vec<((i64, u32), GalleryEntry<'_>)> = Vec::new();
        if matches!(filter, LibraryFilter::All | LibraryFilter::Boards) {
            for b in &self.boards {
                let stamp = if b.updated_utc.is_empty() {
                    &b.created_utc
                } else {
                    &b.updated_utc
                };
                out.push((recency_key_stamp(stamp), GalleryEntry::Board(b)));
            }
        }
        if matches!(filter, LibraryFilter::All | LibraryFilter::Images) {
            for i in &self.images {
                out.push((recency_key(i.modified), GalleryEntry::Image(i)));
            }
        }
        if matches!(filter, LibraryFilter::All | LibraryFilter::Videos) {
            for v in &self.videos {
                out.push((recency_key(v.modified), GalleryEntry::Video(v)));
            }
        }
        out.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| {
                    entry_name(&a.1)
                        .to_lowercase()
                        .cmp(&entry_name(&b.1).to_lowercase())
                })
                .then_with(|| entry_kind_rank(&a.1).cmp(&entry_kind_rank(&b.1)))
        });
        out.into_iter().map(|(_, e)| e).collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LibraryFilter {
    #[default]
    All,
    Boards,
    Images,
    Videos,
}

impl LibraryFilter {
    pub const ALL: [(LibraryFilter, &'static str); 4] = [
        (LibraryFilter::All, "All"),
        (LibraryFilter::Boards, "Boards"),
        (LibraryFilter::Images, "Images"),
        (LibraryFilter::Videos, "Videos"),
    ];

    pub fn label(self) -> &'static str {
        match self {
            LibraryFilter::All => "All",
            LibraryFilter::Boards => "Boards",
            LibraryFilter::Images => "Images",
            LibraryFilter::Videos => "Videos",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum GalleryEntry<'a> {
    Board(&'a BoardRecord),
    Image(&'a ImageEntry),
    Video(&'a VideoEntry),
}

fn entry_name<'a>(e: &GalleryEntry<'a>) -> &'a str {
    match e {
        GalleryEntry::Board(b) => &b.name,
        GalleryEntry::Image(i) => &i.name,
        GalleryEntry::Video(v) => &v.name,
    }
}

fn entry_kind_rank(e: &GalleryEntry<'_>) -> u8 {
    match e {
        GalleryEntry::Board(_) => 0,
        GalleryEntry::Image(_) => 1,
        GalleryEntry::Video(_) => 2,
    }
}

fn extension_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

fn rel_string(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
}

/// Enumerate the library under `root`:
/// * boards from `boards/*.json` (invalid manifests skipped),
/// * image files (`png`, `jpg`, `jpeg`, `tif`, `tiff`, `webp`, `bmp`) anywhere
///   under the root except `recordings/`, excluding images referenced as a
///   board's front/back side,
/// * videos (`mp4`, `mov`, `avi`, `mkv`) from `recordings/`.
///
/// Each list is sorted newest first. Missing directories and unreadable
/// entries are tolerated.
pub fn scan_library(root: &Path) -> LibraryIndex {
    let root_abs = absolutize(root);
    let boards_dir = boards_dir_in(&root_abs);
    let recordings_dir = recordings_dir_in(&root_abs);
    let boards = list_board_records(&boards_dir);

    let mut excluded: HashSet<PathBuf> = HashSet::new();
    for b in &boards {
        for side in [b.front.as_ref(), b.back.as_ref()].into_iter().flatten() {
            excluded.insert(absolutize(&resolve_path(&root_abs, &side.path)));
        }
    }

    let mut images = Vec::new();
    let mut videos = Vec::new();
    collect_media(
        &root_abs,
        &root_abs,
        &recordings_dir,
        &excluded,
        false,
        &mut images,
        &mut videos,
        0,
    );

    images.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.rel.cmp(&b.rel))
    });
    videos.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.rel.cmp(&b.rel))
    });

    LibraryIndex {
        boards,
        images,
        videos,
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_media(
    root: &Path,
    dir: &Path,
    recordings_dir: &Path,
    excluded: &HashSet<PathBuf>,
    in_recordings: bool,
    images: &mut Vec<ImageEntry>,
    videos: &mut Vec<VideoEntry>,
    depth: u32,
) {
    if depth > 12 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            if ft.is_symlink() {
                continue;
            }
            if path == recordings_dir {
                // Recordings only contribute videos, never images.
                collect_media(
                    root,
                    &path,
                    recordings_dir,
                    excluded,
                    true,
                    images,
                    videos,
                    depth + 1,
                );
            } else if !in_recordings {
                collect_media(
                    root,
                    &path,
                    recordings_dir,
                    excluded,
                    false,
                    images,
                    videos,
                    depth + 1,
                );
            }
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let Some(ext) = extension_lower(&path) else {
            continue;
        };
        let meta = entry.metadata().ok();
        let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = meta.as_ref().and_then(|m| m.modified().ok());
        let abs = absolutize(&path);
        if in_recordings {
            if VIDEO_EXTS.contains(&ext.as_str()) {
                videos.push(VideoEntry {
                    rel: rel_string(root, &path),
                    name,
                    path: abs,
                    size_bytes,
                    modified,
                });
            }
        } else if IMAGE_EXTS.contains(&ext.as_str()) {
            if excluded.contains(&abs) {
                continue;
            }
            let (width, height) = match image::image_dimensions(&abs) {
                Ok((w, h)) => (Some(w), Some(h)),
                Err(_) => (None, None),
            };
            images.push(ImageEntry {
                rel: rel_string(root, &path),
                name,
                path: abs,
                size_bytes,
                modified,
                width,
                height,
            });
        }
    }
}

/// Recency key for sorting: `(unix seconds, nanoseconds)`.
fn recency_key(t: Option<SystemTime>) -> (i64, u32) {
    match t.and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
        Some(d) => (d.as_secs() as i64, d.subsec_nanos()),
        None => (i64::MIN, 0),
    }
}

fn recency_key_stamp(stamp: &str) -> (i64, u32) {
    match stamp_to_unix_secs(stamp) {
        Some(s) => (s, 0),
        None => (i64::MIN, 0),
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m as i64 - 3 } else { m as i64 + 9 };
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse `YYYYMMDD_HHMMSS` (UTC) into Unix seconds; `None` when malformed.
pub fn stamp_to_unix_secs(stamp: &str) -> Option<i64> {
    if stamp.len() < 15 || !stamp.is_ascii() || stamp.as_bytes()[8] != b'_' {
        return None;
    }
    let num = |a: usize, b: usize| stamp.get(a..b)?.parse::<i64>().ok();
    let y = num(0, 4)?;
    let mo = num(4, 6)?.clamp(1, 12) as u32;
    let d = num(6, 8)?.clamp(1, 31) as u32;
    let hh = num(9, 11)?.clamp(0, 23);
    let mm = num(11, 13)?.clamp(0, 59);
    let ss = num(13, 15)?.clamp(0, 60);
    Some(days_from_civil(y, mo, d) * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// `YYYYMMDD_HHMMSS` UTC stamp for a filesystem time ("" when unavailable).
pub fn stamp_from_system_time(t: Option<SystemTime>) -> String {
    match t.and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
        Some(d) => crate::session::utc_stamp_from_secs(d.as_secs() as i64),
        None => String::new(),
    }
}

/// Human friendly `YYYY-MM-DD HH:MM UTC` from a `YYYYMMDD_HHMMSS` stamp.
pub fn pretty_stamp(stamp: &str) -> String {
    let b = stamp.as_bytes();
    if stamp.len() >= 13 && b[8] == b'_' && stamp.is_ascii() {
        format!(
            "{}-{}-{} {}:{} UTC",
            &stamp[0..4],
            &stamp[4..6],
            &stamp[6..8],
            &stamp[9..11],
            &stamp[11..13]
        )
    } else if stamp.is_empty() {
        String::new()
    } else {
        stamp.to_string()
    }
}

/// Compact byte size, e.g. `2.4 MB`.
pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit + 1 < UNITS.len() {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

// ---------------------------------------------------------------------------
// Decoding + background loading
// ---------------------------------------------------------------------------

/// Downscaled RGBA preview (long side at most the requested max).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Downscaled RGBA thumbnail (long side at most [`THUMB_MAX_DIM`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThumbImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decode an image file and downscale it so its long side is at most
/// `max_dim` (never upscales).
pub fn decode_preview(path: &Path, max_dim: u32) -> Result<PreviewImage, String> {
    let reader = image::ImageReader::open(path)
        .map_err(|e| format!("could not open {}: {e}", path.display()))?
        .with_guessed_format()
        .map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let decoded = reader
        .decode()
        .map_err(|e| format!("could not decode {}: {e}", path.display()))?;
    let rgba = decoded.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return Err(format!("{} is empty", path.display()));
    }
    let (pw, ph) = fit_dims(w, h, max_dim.max(1));
    let buf = if (pw, ph) == (w, h) {
        rgba.into_raw()
    } else {
        image::imageops::resize(&rgba, pw, ph, image::imageops::FilterType::Triangle).into_raw()
    };
    Ok(PreviewImage {
        width: pw,
        height: ph,
        rgba: buf,
    })
}

fn load_thumb(path: &Path, max_dim: u32) -> Result<ThumbImage, String> {
    let p = decode_preview(path, max_dim)?;
    Ok(ThumbImage {
        width: p.width,
        height: p.height,
        rgba: p.rgba,
    })
}

/// Background thumbnail worker pool: decodes + downscales requested images and
/// caches the results. `poll()` never blocks; the UI drains it each frame.
pub struct ThumbnailLoader {
    tx: Option<Sender<PathBuf>>,
    rx: Receiver<(PathBuf, Result<ThumbImage, String>)>,
    pending: HashSet<PathBuf>,
    loaded: HashMap<PathBuf, Result<ThumbImage, String>>,
    workers: Vec<JoinHandle<()>>,
}

impl Default for ThumbnailLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl ThumbnailLoader {
    pub fn new() -> Self {
        Self::with_workers(2, THUMB_MAX_DIM)
    }

    pub fn with_workers(worker_count: usize, max_dim: u32) -> Self {
        let (job_tx, job_rx) = unbounded::<PathBuf>();
        let (res_tx, res_rx) = unbounded::<(PathBuf, Result<ThumbImage, String>)>();
        let mut workers = Vec::new();
        for _ in 0..worker_count.max(1) {
            let job_rx = job_rx.clone();
            let res_tx = res_tx.clone();
            let handle = thread::Builder::new()
                .name("om-thumb".into())
                .spawn(move || {
                    while let Ok(path) = job_rx.recv() {
                        let res = load_thumb(&path, max_dim);
                        if res_tx.send((path, res)).is_err() {
                            break;
                        }
                    }
                });
            match handle {
                Ok(h) => workers.push(h),
                Err(e) => tracing::warn!("thumbnail worker spawn failed: {e}"),
            }
        }
        Self {
            tx: Some(job_tx),
            rx: res_rx,
            pending: HashSet::new(),
            loaded: HashMap::new(),
            workers,
        }
    }

    /// Queue a thumbnail for `path`. Returns `true` when newly queued (not
    /// already loaded or pending).
    pub fn request(&mut self, path: &Path) -> bool {
        let key = path.to_path_buf();
        if self.loaded.contains_key(&key) || self.pending.contains(&key) {
            return false;
        }
        let Some(tx) = &self.tx else {
            return false;
        };
        self.pending.insert(key.clone());
        if tx.send(key.clone()).is_err() {
            self.pending.remove(&key);
            return false;
        }
        true
    }

    /// Drain finished thumbnails. Returns `true` when anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((path, res)) = self.rx.try_recv() {
            self.pending.remove(&path);
            self.loaded.insert(path, res);
            changed = true;
        }
        changed
    }

    /// Cached thumbnail result (loaded or failed) for `path`.
    pub fn get(&self, path: &Path) -> Option<&Result<ThumbImage, String>> {
        self.loaded.get(path)
    }

    pub fn is_loaded(&self, path: &Path) -> bool {
        self.loaded.contains_key(path)
    }

    pub fn is_pending(&self, path: &Path) -> bool {
        self.pending.contains(path)
    }

    /// Number of queued (not yet finished) requests.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    /// Drop cached failures so a Refresh retries them.
    pub fn clear_failed(&mut self) {
        self.loaded.retain(|_, r| r.is_ok());
    }

    /// Drop cached entries for files that are no longer present.
    pub fn prune_missing(&mut self) {
        self.loaded.retain(|p, _| p.is_file());
    }

    /// Retry a single failed path (removes the cached error).
    pub fn retry(&mut self, path: &Path) {
        if matches!(self.loaded.get(path), Some(Err(_))) {
            self.loaded.remove(path);
        }
    }
}

impl Drop for ThumbnailLoader {
    fn drop(&mut self) {
        // Dropping every job sender lets the workers finish their current item
        // and exit their `recv()` loop.
        self.tx = None;
        for h in self.workers.drain(..) {
            let _ = h.join();
        }
    }
}

struct LoadJob {
    id: u64,
    path: PathBuf,
    max_dim: u32,
}

struct LoadDone {
    id: u64,
    result: Result<PreviewImage, String>,
}

/// Single background worker that decodes previews for a viewer (board sides or
/// one image) without blocking the UI. The thread is spawned lazily on the
/// first [`ImageLoader::submit`] and exits when the loader is dropped.
pub struct ImageLoader {
    tx: Option<Sender<LoadJob>>,
    rx: Receiver<LoadDone>,
    worker: Option<JoinHandle<()>>,
    next_id: u64,
}

impl Default for ImageLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageLoader {
    pub fn new() -> Self {
        let (done_tx, done_rx) = unbounded::<LoadDone>();
        let (job_tx, job_rx) = unbounded::<LoadJob>();
        let worker = thread::Builder::new()
            .name("om-preview".into())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    let result = decode_preview(&job.path, job.max_dim);
                    if done_tx.send(LoadDone { id: job.id, result }).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| tracing::warn!("preview worker spawn failed: {e}"))
            .ok();
        let tx = if worker.is_some() { Some(job_tx) } else { None };
        Self {
            tx,
            rx: done_rx,
            worker,
            next_id: 0,
        }
    }

    /// Queue a decode. Returns a request id, or `None` when no worker exists.
    pub fn submit(&mut self, path: &Path, max_dim: u32) -> Option<u64> {
        let tx = self.tx.as_ref()?;
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id.max(1);
        tx.send(LoadJob {
            id,
            path: path.to_path_buf(),
            max_dim,
        })
        .ok()?;
        Some(id)
    }

    pub fn try_recv(&self) -> Option<(u64, Result<PreviewImage, String>)> {
        self.rx.try_recv().ok().map(|d| (d.id, d.result))
    }
}

impl Drop for ImageLoader {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Board viewer state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BoardSideView {
    #[default]
    Front,
    Back,
    Aligned,
}

impl BoardSideView {
    pub const ALL: [(BoardSideView, &'static str); 3] = [
        (BoardSideView::Front, "Front"),
        (BoardSideView::Back, "Back"),
        (BoardSideView::Aligned, "Aligned"),
    ];

    pub fn label(self) -> &'static str {
        match self {
            BoardSideView::Front => "Front",
            BoardSideView::Back => "Back",
            BoardSideView::Aligned => "Aligned",
        }
    }
}

/// Cache key for the aligned overlay preview (inputs + alignment + look).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayKey {
    pub front_gen: u64,
    pub back_gen: u64,
    pub transform: [u64; 6],
    pub opacity_milli: u32,
    pub tint: bool,
}

/// State behind the board viewer (Front / Back / Aligned overlay).
///
/// Front and back PNGs are decoded + downscaled on a worker thread (see
/// [`BoardViewerState::poll`]); tests can use [`BoardViewerState::load_blocking`].
pub struct BoardViewerState {
    /// Unique per opened viewer (texture cache key component).
    pub serial: u64,
    pub root: PathBuf,
    pub record: BoardRecord,
    pub view: BoardSideView,
    /// Back opacity of the overlay, `0..=1`.
    pub opacity: f32,
    /// Cyan "X-ray" tint on the aligned back side.
    pub tint: bool,
    pub front: Option<PreviewImage>,
    pub back: Option<PreviewImage>,
    pub front_error: Option<String>,
    pub back_error: Option<String>,
    pub front_loading: bool,
    pub back_loading: bool,
    pub front_gen: u64,
    pub back_gen: u64,
    /// Zoom (logical points per image pixel) / pan (points from centre) / fit.
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub fit: bool,
    /// Per-view annotation markup (Front / Back / Aligned), persisted in a sidecar.
    pub markups: crate::still_marking::BoardMarkups,

    front_path: Option<PathBuf>,
    back_path: Option<PathBuf>,
    pub(crate) overlay: Option<(OverlayKey, AlignImage)>,
    overlay_builds: u64,
    loader: ImageLoader,
    front_req: Option<u64>,
    back_req: Option<u64>,
}

impl BoardViewerState {
    pub fn new(root: &Path, record: BoardRecord) -> Self {
        Self::with_serial(0, root, record)
    }

    pub fn with_serial(serial: u64, root: &Path, record: BoardRecord) -> Self {
        let markups = crate::still_marking::load_board_markups(root, &record.id);
        let mut st = Self {
            serial,
            root: root.to_path_buf(),
            record,
            view: BoardSideView::Front,
            opacity: 0.5,
            tint: true,
            front: None,
            back: None,
            front_error: None,
            back_error: None,
            front_loading: false,
            back_loading: false,
            front_gen: 0,
            back_gen: 0,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            fit: true,
            markups,
            front_path: None,
            back_path: None,
            overlay: None,
            overlay_builds: 0,
            loader: ImageLoader::new(),
            front_req: None,
            back_req: None,
        };
        st.ensure_loaded();
        st
    }

    pub fn board_id(&self) -> &str {
        &self.record.id
    }

    pub fn alignment(&self) -> Option<&SavedAlignment> {
        self.record.alignment.as_ref()
    }

    pub fn transform(&self) -> Option<MirrorTransform> {
        self.record
            .alignment
            .as_ref()
            .and_then(|a| a.transform().ok())
    }

    /// Switch the shown side and reset the view to fit. Commits any open
    /// inline label on the outgoing view and saves the sidecar when needed.
    pub fn set_view(&mut self, view: BoardSideView) {
        if self.view != view {
            let old = self.markups.active_mut(self.view);
            old.commit_text_entry();
            old.pending = crate::marking::CanvasPending::None;
            self.view = view;
            self.fit = true;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            self.persist_markups();
        }
    }

    /// Markup state of the currently shown side.
    pub fn active_markup(&self) -> &crate::still_marking::StillMarkup {
        self.markups.active(self.view)
    }

    /// Mutable markup state of the currently shown side.
    pub fn active_markup_mut(&mut self) -> &mut crate::still_marking::StillMarkup {
        self.markups.active_mut(self.view)
    }

    /// Save the board markup sidecar if any view is dirty.
    pub fn persist_markups(&mut self) {
        if !self.markups.any_dirty() {
            return;
        }
        let res = crate::still_marking::save_board_markups(&self.root, &self.record.id, &self.markups);
        if let Err(e) = &res {
            tracing::warn!(board = %self.record.id, "board markup sidecar save failed: {e}");
        }
        self.markups.finish_save(&res);
    }

    /// Full-resolution pixel dimensions referenced by annotations of `view`
    /// (Aligned uses the front frame; falls back to the loaded preview dims).
    pub fn full_dims_for_view(&self, view: BoardSideView) -> Option<[u32; 2]> {
        let (side, preview) = match view {
            BoardSideView::Front => (BoardSide::Front, self.front.as_ref()),
            BoardSideView::Back => (BoardSide::Back, self.back.as_ref()),
            BoardSideView::Aligned => (BoardSide::Front, self.front.as_ref()),
        };
        let pv = preview?;
        let (w, h) = self.full_dims(side, pv);
        Some([w, h])
    }

    pub fn reset_view(&mut self) {
        self.fit = true;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
    }

    fn desired_path(&self, side: BoardSide) -> Option<PathBuf> {
        self.record
            .side(side)
            .map(|s| resolve_path(&self.root, &s.path))
    }

    fn reset_side(&mut self, side: BoardSide) {
        match side {
            BoardSide::Front => {
                self.front = None;
                self.front_error = None;
                self.front_loading = false;
                self.front_req = None;
                self.front_gen = self.front_gen.wrapping_add(1);
            }
            BoardSide::Back => {
                self.back = None;
                self.back_error = None;
                self.back_loading = false;
                self.back_req = None;
                self.back_gen = self.back_gen.wrapping_add(1);
            }
        }
    }

    fn start_side(&mut self, side: BoardSide) {
        let Some(path) = self.desired_path(side) else {
            return;
        };
        let req = self.loader.submit(&path, BOARD_PREVIEW_MAX_DIM);
        match side {
            BoardSide::Front => {
                self.front_path = Some(path);
                self.front_loading = req.is_some();
                self.front_req = req;
                self.front_error = None;
            }
            BoardSide::Back => {
                self.back_path = Some(path);
                self.back_loading = req.is_some();
                self.back_req = req;
                self.back_error = None;
            }
        }
    }

    /// Start / restart loading for sides whose manifest entry changed.
    fn ensure_loaded(&mut self) {
        for side in BoardSide::ALL {
            let desired = self.desired_path(side);
            let (current_path, has_preview, loading, has_error) = match side {
                BoardSide::Front => (
                    self.front_path.clone(),
                    self.front.is_some(),
                    self.front_loading,
                    self.front_error.is_some(),
                ),
                BoardSide::Back => (
                    self.back_path.clone(),
                    self.back.is_some(),
                    self.back_loading,
                    self.back_error.is_some(),
                ),
            };
            match &desired {
                None => {
                    // No side image saved on this board.
                    if current_path.is_some() || has_preview || loading || has_error {
                        self.reset_side(side);
                        match side {
                            BoardSide::Front => self.front_path = None,
                            BoardSide::Back => self.back_path = None,
                        }
                    }
                }
                Some(path) => {
                    let changed = current_path.as_ref() != Some(path);
                    let retry = has_error && !loading;
                    if changed || retry || (!has_preview && !loading && !has_error) {
                        self.reset_side(side);
                        self.start_side(side);
                    }
                }
            }
        }
    }

    /// Decode both sides synchronously (tests / deterministic loads).
    pub fn load_blocking(&mut self) {
        for side in BoardSide::ALL {
            let Some(path) = self.desired_path(side) else {
                continue;
            };
            let pv = decode_preview(&path, BOARD_PREVIEW_MAX_DIM);
            // Ignore any background request that was already queued.
            match side {
                BoardSide::Front => {
                    self.front_path = Some(path);
                    self.front_req = None;
                    self.front_loading = false;
                    self.front_gen = self.front_gen.wrapping_add(1);
                    match pv {
                        Ok(img) => {
                            self.front = Some(img);
                            self.front_error = None;
                        }
                        Err(e) => {
                            self.front = None;
                            self.front_error = Some(e);
                        }
                    }
                }
                BoardSide::Back => {
                    self.back_path = Some(path);
                    self.back_req = None;
                    self.back_loading = false;
                    self.back_gen = self.back_gen.wrapping_add(1);
                    match pv {
                        Ok(img) => {
                            self.back = Some(img);
                            self.back_error = None;
                        }
                        Err(e) => {
                            self.back = None;
                            self.back_error = Some(e);
                        }
                    }
                }
            }
        }
        self.overlay = None;
        // Drain stale worker results; request ids are cleared so they are ignored.
        self.poll();
    }

    /// Drain background decode results. Returns `true` when anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Some((id, result)) = self.loader.try_recv() {
            if self.front_req == Some(id) {
                self.front_req = None;
                self.front_loading = false;
                self.front_gen = self.front_gen.wrapping_add(1);
                match result {
                    Ok(img) => {
                        self.front = Some(img);
                        self.front_error = None;
                    }
                    Err(e) => {
                        self.front = None;
                        self.front_error = Some(e);
                    }
                }
                changed = true;
            } else if self.back_req == Some(id) {
                self.back_req = None;
                self.back_loading = false;
                self.back_gen = self.back_gen.wrapping_add(1);
                match result {
                    Ok(img) => {
                        self.back = Some(img);
                        self.back_error = None;
                    }
                    Err(e) => {
                        self.back = None;
                        self.back_error = Some(e);
                    }
                }
                changed = true;
            }
        }
        changed
    }

    pub fn is_loading(&self) -> bool {
        self.front_loading || self.back_loading
    }

    /// Re-read the manifest from disk, reloading sides whose image reference
    /// changed. Returns `true` when the record changed.
    pub fn reload_record(&mut self) -> bool {
        let Ok(mut new_rec) = load_board_record(&boards_dir_in(&self.root), &self.record.id) else {
            return false;
        };
        if new_rec.name.is_empty() {
            new_rec.name = self.record.name.clone();
        }
        if new_rec == self.record {
            return false;
        }
        let old = std::mem::replace(&mut self.record, new_rec);
        let front_changed = old.front != self.record.front;
        let back_changed = old.back != self.record.back;
        if front_changed {
            self.reset_side(BoardSide::Front);
            self.front_path = None;
            self.start_side(BoardSide::Front);
        }
        if back_changed {
            self.reset_side(BoardSide::Back);
            self.back_path = None;
            self.start_side(BoardSide::Back);
        }
        // Alignment / export / name changes: drop the cached overlay; the key
        // (which includes the transform) decides whether it is rebuilt.
        self.overlay = None;
        true
    }

    /// Cache key describing the current overlay inputs, when both previews and
    /// a saved alignment are available.
    pub fn overlay_key(&self) -> Option<OverlayKey> {
        let alignment = self.record.alignment.as_ref()?;
        self.front.as_ref()?;
        self.back.as_ref()?;
        let m = &alignment.matrix;
        Some(OverlayKey {
            front_gen: self.front_gen,
            back_gen: self.back_gen,
            transform: [
                m[0][0].to_bits(),
                m[0][1].to_bits(),
                m[0][2].to_bits(),
                m[1][0].to_bits(),
                m[1][1].to_bits(),
                m[1][2].to_bits(),
            ],
            opacity_milli: (self.opacity.clamp(0.0, 1.0) * 1000.0).round() as u32,
            tint: self.tint,
        })
    }

    fn full_dims(&self, side: BoardSide, preview: &PreviewImage) -> (u32, u32) {
        match self.record.side(side) {
            Some(s) if s.width > 0 && s.height > 0 => (s.width, s.height),
            _ => (preview.width, preview.height),
        }
    }

    /// Build (or reuse) the aligned overlay preview: front + warped back, with
    /// the optional cyan tint at `opacity`. Only rebuilt when the key changes.
    pub fn ensure_overlay(&mut self) -> Result<&AlignImage, String> {
        let Some(key) = self.overlay_key() else {
            if self.record.alignment.is_none() {
                return Err("Not aligned yet".into());
            }
            return Err("Front and back images are not loaded yet.".into());
        };
        if self.overlay.as_ref().map(|(k, _)| *k) != Some(key) {
            let alignment = self
                .record
                .alignment
                .as_ref()
                .ok_or_else(|| "Not aligned yet".to_string())?;
            let transform = alignment.transform()?;
            let front = self
                .front
                .as_ref()
                .ok_or_else(|| "Front image is not loaded yet.".to_string())?;
            let back = self
                .back
                .as_ref()
                .ok_or_else(|| "Back image is not loaded yet.".to_string())?;
            let front_full = self.full_dims(BoardSide::Front, front);
            let back_full = self.full_dims(BoardSide::Back, back);
            let t_p = preview_transform(
                &transform,
                front_full,
                (front.width, front.height),
                back_full,
                (back.width, back.height),
            )
            .map_err(|e| format!("could not map the alignment into preview space: {e}"))?;
            let front_img = AlignImage {
                width: front.width,
                height: front.height,
                rgba: front.rgba.clone(),
            };
            let back_img = AlignImage {
                width: back.width,
                height: back.height,
                rgba: back.rgba.clone(),
            };
            let warped = warp_image(&back_img, &t_p, front_img.width, front_img.height);
            let tint = if self.tint { Some(BACK_TINT) } else { None };
            let out = overlay(&front_img, &warped, self.opacity.clamp(0.0, 1.0), tint);
            self.overlay = Some((key, out));
            self.overlay_builds = self.overlay_builds.wrapping_add(1);
        }
        Ok(&self.overlay.as_ref().expect("just built").1)
    }

    pub fn cached_overlay(&self) -> Option<&AlignImage> {
        self.overlay.as_ref().map(|(_, img)| img)
    }

    /// Number of times the overlay preview has been built (cache diagnostics).
    pub fn overlay_build_count(&self) -> u64 {
        self.overlay_builds
    }
}

// ---------------------------------------------------------------------------
// Image viewer state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct ImageMeta {
    pub size_bytes: u64,
    pub modified: Option<SystemTime>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// State behind the single-image viewer.
pub struct ImageViewerState {
    pub serial: u64,
    pub path: PathBuf,
    pub meta: ImageMeta,
    pub preview: Option<PreviewImage>,
    pub error: Option<String>,
    pub loading: bool,
    pub preview_gen: u64,
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub fit: bool,
    /// Full-resolution image dimensions (fallback to preview dims until known).
    pub full_width: u32,
    pub full_height: u32,
    /// Annotation markup for this image (persisted in `<file>.annot.json`).
    pub markup: crate::still_marking::StillMarkup,
    loader: ImageLoader,
    req: Option<u64>,
}

impl ImageViewerState {
    pub fn open(path: &Path) -> Self {
        Self::with_serial(0, path)
    }

    pub fn with_serial(serial: u64, path: &Path) -> Self {
        let meta = image_meta(path);
        let full_width = meta.width.unwrap_or(0);
        let full_height = meta.height.unwrap_or(0);
        let markup = crate::still_marking::load_image_markup(path);
        let mut st = Self {
            serial,
            path: path.to_path_buf(),
            meta,
            preview: None,
            error: None,
            loading: false,
            preview_gen: 0,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            fit: true,
            full_width,
            full_height,
            markup,
            loader: ImageLoader::new(),
            req: None,
        };
        st.req = st.loader.submit(path, IMAGE_VIEW_MAX_DIM);
        st.loading = st.req.is_some();
        st
    }

    /// Full-resolution pixel dimensions used by annotation coordinates.
    pub fn full_dims(&self) -> [u32; 2] {
        if self.full_width > 0 && self.full_height > 0 {
            return [self.full_width, self.full_height];
        }
        if let Some(p) = &self.preview {
            return [p.width.max(1), p.height.max(1)];
        }
        [1, 1]
    }

    fn ensure_full_dims(&mut self) {
        if self.full_width > 0 && self.full_height > 0 {
            return;
        }
        if let (Some(w), Some(h)) = (self.meta.width, self.meta.height) {
            if w > 0 && h > 0 {
                self.full_width = w;
                self.full_height = h;
                return;
            }
        }
        if let Some(p) = &self.preview {
            self.full_width = p.width.max(1);
            self.full_height = p.height.max(1);
        }
    }

    /// Save the image annotation sidecar if the markup is dirty.
    pub fn persist_markup(&mut self) {
        if !self.markup.dirty {
            return;
        }
        let res = crate::still_marking::save_image_markup(&self.path, &self.markup);
        self.markup.dirty = false;
        self.markup.last_save_error = match &res {
            Ok(()) => None,
            Err(e) => {
                tracing::warn!(path = %self.path.display(), "image markup sidecar save failed: {e}");
                Some(e.clone())
            }
        };
    }

    pub fn reset_view(&mut self) {
        self.fit = true;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
    }

    /// Decode synchronously (tests / deterministic loads).
    pub fn load_blocking(&mut self) {
        self.req = None;
        self.loading = false;
        self.preview_gen = self.preview_gen.wrapping_add(1);
        match decode_preview(&self.path, IMAGE_VIEW_MAX_DIM) {
            Ok(img) => {
                self.preview = Some(img);
                self.error = None;
            }
            Err(e) => {
                self.preview = None;
                self.error = Some(e);
            }
        }
        self.meta = image_meta(&self.path);
        self.ensure_full_dims();
        // Drop any stale worker result (request id is cleared).
        self.poll();
    }

    /// Drain background decode results. Returns `true` when anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Some((id, result)) = self.loader.try_recv() {
            if self.req != Some(id) {
                continue;
            }
            self.req = None;
            self.loading = false;
            self.preview_gen = self.preview_gen.wrapping_add(1);
            match result {
                Ok(img) => {
                    self.preview = Some(img);
                    self.error = None;
                }
                Err(e) => {
                    self.preview = None;
                    self.error = Some(e);
                }
            }
            self.ensure_full_dims();
            changed = true;
        }
        changed
    }
}

fn image_meta(path: &Path) -> ImageMeta {
    let mut meta = ImageMeta::default();
    if let Ok(m) = std::fs::metadata(path) {
        meta.size_bytes = m.len();
        meta.modified = m.modified().ok();
    }
    if let Ok((w, h)) = image::image_dimensions(path) {
        meta.width = Some(w);
        meta.height = Some(h);
    }
    meta
}

// ---------------------------------------------------------------------------
// Library state
// ---------------------------------------------------------------------------

/// What the central library area currently shows.
pub enum LibraryViewer {
    Gallery,
    Board(BoardViewerState),
    Image(ImageViewerState),
}

/// All library UI state (index, filter, thumbnail cache, open viewer, pairing).
pub struct LibraryState {
    pub root: PathBuf,
    pub index: LibraryIndex,
    pub filter: LibraryFilter,
    pub thumbs: ThumbnailLoader,
    pub viewer: LibraryViewer,
    /// Board id or image path of the last opened item (gallery highlight).
    pub selected: Option<String>,
    pub pair_front: Option<PathBuf>,
    pub pair_back: Option<PathBuf>,
    pub pairing_open: bool,
    pub last_refresh: Option<SystemTime>,
    dirty: bool,
    viewer_serial: u64,
}

impl LibraryState {
    /// Create the state for `root` and scan immediately.
    pub fn new(root: &Path) -> Self {
        let mut st = Self {
            root: root.to_path_buf(),
            index: LibraryIndex::default(),
            filter: LibraryFilter::All,
            thumbs: ThumbnailLoader::new(),
            viewer: LibraryViewer::Gallery,
            selected: None,
            pair_front: None,
            pair_back: None,
            pairing_open: false,
            last_refresh: None,
            dirty: false,
            viewer_serial: 0,
        };
        st.refresh();
        st
    }

    /// Point the library at `root` and rescan immediately. When the root
    /// actually changes the viewer, selection, pairing state and thumbnail
    /// cache are reset; with the same root it just refreshes. Returns `true`
    /// when the root changed.
    pub fn set_root(&mut self, root: &Path) -> bool {
        let changed = self.root != root;
        if changed {
            self.root = root.to_path_buf();
            self.viewer = LibraryViewer::Gallery;
            self.selected = None;
            self.pair_front = None;
            self.pair_back = None;
            self.pairing_open = false;
            // Fresh loader so cached thumbnails of the old root are dropped.
            self.thumbs = ThumbnailLoader::new();
        }
        self.refresh();
        changed
    }

    /// Re-scan the library and refresh the open board viewer (manifest) while
    /// keeping thumbnails / viewer state where possible.
    pub fn refresh(&mut self) {
        self.index = scan_library(&self.root);
        self.last_refresh = Some(SystemTime::now());
        self.dirty = false;
        if let Some(sel) = &self.selected {
            if !self.index.contains_selected(sel) {
                self.selected = None;
            }
        }
        let images = &self.index.images;
        if let Some(p) = &self.pair_front {
            if !images.iter().any(|i| &i.path == p) {
                self.pair_front = None;
            }
        }
        if let Some(p) = &self.pair_back {
            if !images.iter().any(|i| &i.path == p) {
                self.pair_back = None;
            }
        }
        if let LibraryViewer::Board(v) = &mut self.viewer {
            v.reload_record();
        }
        self.thumbs.clear_failed();
    }

    /// Mark the index stale; it is re-scanned on the next `maybe_refresh`.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn maybe_refresh(&mut self) {
        if self.dirty {
            self.refresh();
        }
    }

    /// Drain thumbnail and viewer-loader results. Returns `true` when anything
    /// changed (the caller should repaint).
    pub fn poll(&mut self) -> bool {
        let mut changed = self.thumbs.poll();
        changed |= match &mut self.viewer {
            LibraryViewer::Board(v) => v.poll(),
            LibraryViewer::Image(v) => v.poll(),
            LibraryViewer::Gallery => false,
        };
        changed
    }

    /// True while thumbnails or the open viewer are still loading.
    pub fn is_busy(&self) -> bool {
        self.thumbs.pending_count() > 0
            || match &self.viewer {
                LibraryViewer::Board(v) => v.is_loading(),
                LibraryViewer::Image(v) => v.loading,
                LibraryViewer::Gallery => false,
            }
    }

    pub fn is_gallery(&self) -> bool {
        matches!(self.viewer, LibraryViewer::Gallery)
    }

    /// True when a Board or Image viewer is open (markup shortcuts active).
    pub fn has_still_viewer(&self) -> bool {
        matches!(
            self.viewer,
            LibraryViewer::Board(_) | LibraryViewer::Image(_)
        )
    }

    /// Markup state of the open still viewer, if any.
    pub fn still_markup(&self) -> Option<&crate::still_marking::StillMarkup> {
        match &self.viewer {
            LibraryViewer::Board(v) => Some(v.active_markup()),
            LibraryViewer::Image(v) => Some(&v.markup),
            LibraryViewer::Gallery => None,
        }
    }

    /// Mutate the open viewer's markup and persist the sidecar immediately.
    pub fn mutate_still_markup<R>(
        &mut self,
        f: impl FnOnce(&mut crate::still_marking::StillMarkup) -> R,
    ) -> Option<R> {
        match &mut self.viewer {
            LibraryViewer::Board(v) => {
                let r = f(v.active_markup_mut());
                v.persist_markups();
                Some(r)
            }
            LibraryViewer::Image(v) => {
                let r = f(&mut v.markup);
                v.persist_markup();
                Some(r)
            }
            LibraryViewer::Gallery => None,
        }
    }

    pub fn open_board(&mut self, board_id: &str) -> bool {
        let record = self
            .index
            .find_board(board_id)
            .cloned()
            .or_else(|| load_board_record(&boards_dir_in(&self.root), board_id).ok());
        let Some(record) = record else {
            return false;
        };
        self.viewer_serial = self.viewer_serial.wrapping_add(1);
        self.selected = Some(record.id.clone());
        self.viewer = LibraryViewer::Board(BoardViewerState::with_serial(
            self.viewer_serial,
            &self.root,
            record,
        ));
        true
    }

    pub fn open_image(&mut self, path: &Path) -> bool {
        let abs = absolutize(path);
        if !abs.is_file() {
            return false;
        }
        self.viewer_serial = self.viewer_serial.wrapping_add(1);
        self.selected = Some(abs.to_string_lossy().into_owned());
        self.viewer = LibraryViewer::Image(ImageViewerState::with_serial(self.viewer_serial, &abs));
        true
    }

    pub fn back_to_gallery(&mut self) {
        self.viewer = LibraryViewer::Gallery;
    }

    pub fn open_pairing(&mut self) {
        self.pairing_open = true;
    }

    pub fn close_pairing(&mut self) {
        self.pairing_open = false;
    }

    /// Create a board manifest from the picked front/back images, refresh the
    /// index and open the new board in the board viewer (Aligned view).
    pub fn create_pair(&mut self) -> Result<BoardRecord, String> {
        let (Some(front), Some(back)) = (self.pair_front.clone(), self.pair_back.clone()) else {
            return Err("Pick both a front image and a back image.".into());
        };
        if front == back {
            return Err("Pick two different images for front and back.".into());
        }
        let rec = create_board_from_images(&self.root, Some(&front), Some(&back), "")?;
        self.refresh();
        self.pairing_open = false;
        if !self.open_board(&rec.id) {
            return Err("The new board manifest could not be opened.".into());
        }
        if let LibraryViewer::Board(v) = &mut self.viewer {
            v.view = BoardSideView::Aligned;
            v.fit = true;
            v.pan_x = 0.0;
            v.pan_y = 0.0;
        }
        Ok(rec)
    }

    /// Handle Escape: close the pairing dialog, else leave the open viewer.
    /// Returns `true` when something was closed.
    pub fn escape(&mut self) -> bool {
        if self.pairing_open {
            self.close_pairing();
            true
        } else if !self.is_gallery() {
            self.back_to_gallery();
            true
        } else {
            false
        }
    }

    /// Set "fit" on the open viewer (F key / Fit button).
    pub fn fit_view(&mut self) -> bool {
        match &mut self.viewer {
            LibraryViewer::Board(v) => {
                v.reset_view();
                true
            }
            LibraryViewer::Image(v) => {
                v.reset_view();
                true
            }
            LibraryViewer::Gallery => false,
        }
    }

    /// Re-read the open board's manifest (after the alignment window closes).
    pub fn refresh_open_board(&mut self) {
        if let LibraryViewer::Board(v) = &mut self.viewer {
            v.reload_record();
        }
    }

    /// Open board id of the active board viewer, if any.
    pub fn open_board_id(&self) -> Option<&str> {
        match &self.viewer {
            LibraryViewer::Board(v) => Some(v.board_id()),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "om_library_{tag}_{}_{}_{}",
                std::process::id(),
                n,
                nanos
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_png(path: &Path, w: u32, h: u32, seed: u8) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let mut img = image::RgbaImage::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let r = ((x * 255 / w.max(1)) as u8).wrapping_add(seed);
            let g = (y * 255 / h.max(1)) as u8;
            let b = seed.wrapping_mul(37);
            *px = image::Rgba([r, g, b, 255]);
        }
        img.save(path).unwrap();
    }

    /// Mirrored identity about a board `w` pixels wide (covers the full frame).
    fn overlay_alignment(w: f64) -> SavedAlignment {
        let t = MirrorTransform::identity_mirrored(w);
        SavedAlignment {
            matrix: t.matrix,
            rotation_deg: t.rotation_deg,
            scale: t.scale,
            translation: [t.matrix[0][2], t.matrix[1][2]],
            mirrored: t.mirrored,
            method: "Combined".into(),
            confidence: 0.97,
            inliers: 12,
            residual_rms_px: 0.42,
            notes: vec!["test note".into()],
            saved_utc: "20261228_120000".into(),
        }
    }

    fn small_alignment(rotation: f64, tx: f64, ty: f64) -> SavedAlignment {
        let t = MirrorTransform::from_params(rotation, 1.0, (tx, ty), true);
        SavedAlignment {
            matrix: t.matrix,
            rotation_deg: t.rotation_deg,
            scale: t.scale,
            translation: [tx, ty],
            mirrored: t.mirrored,
            method: "Combined".into(),
            confidence: 0.97,
            inliers: 12,
            residual_rms_px: 0.42,
            notes: vec!["test note".into()],
            saved_utc: "20261228_120000".into(),
        }
    }

    #[test]
    fn board_record_save_load_list_and_invalid_skipped() {
        let tmp = TempDir::new("manifest");
        let root = &tmp.path;
        let boards = boards_dir_in(root);
        let mut a = BoardRecord {
            id: "board_20260101_000001_aaaa".into(),
            name: "Alpha".into(),
            created_utc: "20260101_000001".into(),
            updated_utc: String::new(),
            front: None,
            back: None,
            alignment: None,
            aligned_back_png: None,
            overlay_png: None,
        };
        save_board_record(&boards, &mut a).unwrap();
        assert!(!a.updated_utc.is_empty(), "save stamps updated_utc");
        let mut b = BoardRecord {
            id: "board_20260102_000002_bbbb".into(),
            name: "Beta".into(),
            created_utc: "20260102_000002".into(),
            updated_utc: String::new(),
            front: None,
            back: None,
            alignment: None,
            aligned_back_png: None,
            overlay_png: None,
        };
        std::thread::sleep(Duration::from_millis(1100));
        save_board_record(&boards, &mut b).unwrap();
        // Invalid manifest and non-json file are skipped gracefully.
        std::fs::write(boards.join("broken.json"), "{not json").unwrap();
        std::fs::write(boards.join("notes.txt"), "hello").unwrap();

        let loaded = load_board_record(&boards, &a.id).unwrap();
        assert_eq!(loaded.name, "Alpha");
        assert_eq!(loaded.id, a.id);
        let list = list_board_records(&boards);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, b.id, "newest updated_utc first");
        assert_eq!(list[1].id, a.id);
        assert!(load_board_record(&boards, "../evil").is_err());
        // Missing dir -> empty list, no panic.
        assert!(list_board_records(&root.join("nope")).is_empty());
    }

    #[test]
    fn upsert_sides_relative_paths_alignment_and_exports() {
        let tmp = TempDir::new("upsert");
        let root = &tmp.path;
        let outside = TempDir::new("outside");
        let boards = boards_dir_in(root);
        std::fs::create_dir_all(&boards).unwrap();
        let front_rel = boards.join("board_front_1.png");
        let back_out = outside.path.join("board_back_1.png");
        write_png(&front_rel, 64, 48, 1);
        write_png(&back_out, 40, 30, 2);

        let id = new_board_id(&boards);
        assert!(id.starts_with("board_"), "id format: {id}");
        assert!(id.split('_').count() >= 4, "id has a short suffix: {id}");

        let rec = upsert_board_side(root, &id, BoardSide::Front, &front_rel, 64, 48).unwrap();
        let f = rec.front.as_ref().unwrap();
        assert_eq!(
            f.path, "boards/board_front_1.png",
            "inside root stored relative"
        );
        assert_eq!((f.width, f.height), (64, 48));
        assert!(rec.back.is_none());
        assert_eq!(rec.sides_label(), "Front only");
        assert!(resolve_path(root, &f.path).is_file());

        let rec = upsert_board_side(root, &id, BoardSide::Back, &back_out, 40, 30).unwrap();
        let bk = rec.back.as_ref().unwrap();
        assert!(
            Path::new(&bk.path).is_absolute(),
            "outside root stored absolute"
        );
        assert_eq!(resolve_path(root, &bk.path), absolutize(&back_out));
        assert_eq!(rec.sides_label(), "Front + Back");
        assert_eq!(rec.front.as_ref().unwrap().path, "boards/board_front_1.png");
        assert_eq!(rec.created_utc, rec.updated_utc); // both stamped now-ish
        assert!(rec.created_utc.len() >= 15);

        // Save alignment from an engine result.
        let t = MirrorTransform::from_params(5.0, 1.02, (12.0, -4.0), true);
        let result = AlignmentResult {
            transform: t.clone(),
            method: AlignmentMethod::Combined,
            confidence: 0.91,
            inliers: 9,
            matched_pairs: Vec::new(),
            residual_rms_px: 0.33,
            notes: vec!["n1".into()],
        };
        let rec = save_alignment(root, &id, &result).unwrap();
        let al = rec.alignment.as_ref().unwrap();
        assert_eq!(al.matrix, t.matrix);
        assert_eq!(al.method, "Combined");
        assert_eq!(al.inliers, 9);
        assert!((al.confidence - 0.91).abs() < 1e-6);
        let reloaded = load_board_record(&boards, &id).unwrap();
        let al2 = reloaded.alignment.as_ref().unwrap();
        assert_eq!(al2.transform().unwrap().matrix, t.matrix);
        assert!(al2
            .chip_text()
            .starts_with("Aligned · Combined · conf 0.91"));

        // Export paths.
        let aligned = boards.join("board_back_aligned_x.png");
        let overlay_png = boards.join("board_overlay_x.png");
        write_png(&aligned, 64, 48, 3);
        write_png(&overlay_png, 64, 48, 4);
        let rec = set_export_paths(root, &id, Some(&aligned), None).unwrap();
        assert_eq!(
            rec.aligned_back_png.as_deref(),
            Some("boards/board_back_aligned_x.png")
        );
        assert!(rec.overlay_png.is_none());
        let rec = set_export_paths(root, &id, Some(&aligned), Some(&overlay_png)).unwrap();
        assert_eq!(
            rec.overlay_png.as_deref(),
            Some("boards/board_overlay_x.png")
        );
        assert!(load_board_record(&boards, &id).unwrap().alignment.is_some());

        // Reset -> alignment cleared.
        let rec = clear_alignment(root, &id).unwrap();
        assert!(rec.alignment.is_none());
        assert!(load_board_record(&boards, &id).unwrap().alignment.is_none());
        // Sides still there.
        assert_eq!(
            load_board_record(&boards, &id).unwrap().sides_label(),
            "Front + Back"
        );
    }

    #[test]
    fn scan_library_and_create_board_from_images() {
        let tmp = TempDir::new("scan");
        let root = &tmp.path;
        // Existing front/back side images referenced by a manifest.
        write_png(&root.join("board_front_a.png"), 32, 24, 1);
        write_png(&root.join("board_back_a.png"), 32, 24, 2);
        let boards = boards_dir_in(root);
        let rec = create_board_from_images(
            root,
            Some(&root.join("board_front_a.png")),
            Some(&root.join("board_back_a.png")),
            "My board",
        )
        .unwrap();
        assert_eq!(rec.name, "My board");
        assert_eq!(rec.front.as_ref().unwrap().path, "board_front_a.png");
        assert_eq!(rec.back.as_ref().unwrap().path, "board_back_a.png");
        assert_eq!(
            (
                rec.front.as_ref().unwrap().width,
                rec.front.as_ref().unwrap().height
            ),
            (32, 24)
        );
        assert!(
            boards.join(format!("{}.json", rec.id)).is_file(),
            "manifest written"
        );
        assert_eq!(rec.sides_label(), "Front + Back");

        // Unreferenced board export (stays an image) + ordinary images.
        write_png(&boards.join("board_overlay_b.png"), 20, 20, 5);
        write_png(&root.join("snap_1.png"), 16, 16, 1);
        write_png(&root.join("sub").join("photo.PNG"), 16, 12, 2);
        std::fs::write(root.join("sub").join("ignore.txt"), "x").unwrap();
        // Recordings contribute videos only.
        std::fs::create_dir_all(root.join("recordings")).unwrap();
        std::fs::write(root.join("recordings").join("clip.mp4"), b"fake").unwrap();
        std::fs::write(root.join("recordings").join("clip2.mov"), b"fake").unwrap();
        std::fs::write(root.join("recordings").join("frame.png"), b"not-an-image").unwrap();
        // Invalid manifest ignored.
        std::fs::write(boards.join("bad.json"), "nope").unwrap();

        let idx = scan_library(root);
        assert_eq!(idx.boards.len(), 1);
        assert_eq!(idx.boards[0].id, rec.id);
        let img_names: Vec<&str> = idx.images.iter().map(|i| i.name.as_str()).collect();
        assert!(
            !img_names.contains(&"board_front_a.png"),
            "side image excluded: {img_names:?}"
        );
        assert!(
            !img_names.contains(&"board_back_a.png"),
            "side image excluded: {img_names:?}"
        );
        assert!(img_names.contains(&"snap_1.png"));
        assert!(img_names.contains(&"photo.PNG"));
        assert!(
            img_names.contains(&"board_overlay_b.png"),
            "unreferenced board export kept"
        );
        assert!(
            !img_names.contains(&"frame.png"),
            "recordings dir excluded from images"
        );
        assert!(!img_names.contains(&"clip.mp4"));
        let photo = idx.images.iter().find(|i| i.name == "photo.PNG").unwrap();
        assert_eq!(photo.rel, "sub/photo.PNG");
        assert!(photo.path.is_absolute());
        assert_eq!((photo.width, photo.height), (Some(16), Some(12)));
        assert!(photo.size_bytes > 0);
        assert_eq!(idx.videos.len(), 2);
        let vnames: Vec<&str> = idx.videos.iter().map(|v| v.name.as_str()).collect();
        assert!(vnames.contains(&"clip.mp4") && vnames.contains(&"clip2.mov"));
        assert!(idx.videos.iter().all(|v| v.rel.starts_with("recordings/")));
        assert_eq!(idx.counts(), (1, 3, 2));

        // Newest-first ordering by modified time.
        let entries = idx.entries(LibraryFilter::Images);
        let modified: Vec<SystemTime> = entries
            .iter()
            .map(|e| match e {
                GalleryEntry::Image(i) => i.modified.unwrap(),
                _ => unreachable!(),
            })
            .collect();
        for w in modified.windows(2) {
            assert!(w[0] >= w[1], "images sorted newest first");
        }
        assert_eq!(idx.entries(LibraryFilter::Boards).len(), 1);
        assert_eq!(idx.entries(LibraryFilter::Videos).len(), 2);
        assert_eq!(idx.entries(LibraryFilter::All).len(), 6);

        // Missing dirs tolerated.
        let empty = scan_library(&root.join("does_not_exist"));
        assert!(empty.boards.is_empty() && empty.images.is_empty() && empty.videos.is_empty());

        // create_board_from_images errors.
        assert!(create_board_from_images(root, None, None, "x").is_err());
        assert!(
            create_board_from_images(root, Some(&root.join("missing.png")), None, "x").is_err()
        );
        // Default name when empty.
        let rec2 =
            create_board_from_images(root, Some(&root.join("snap_1.png")), None, "  ").unwrap();
        assert!(
            rec2.name.starts_with("Board "),
            "default name: {}",
            rec2.name
        );
        assert_eq!(rec2.sides_label(), "Front only");
        assert_ne!(rec2.id, rec.id);
    }

    #[test]
    fn thumbnail_loader_produces_downscaled_thumbs() {
        let tmp = TempDir::new("thumbs");
        let path = tmp.path.join("big.png");
        write_png(&path, 640, 400, 3);
        let mut loader = ThumbnailLoader::with_workers(1, 320);
        assert!(loader.request(&path), "first request queues");
        assert!(!loader.request(&path), "duplicate request deduped");
        assert!(loader.is_pending(&path) || loader.is_loaded(&path));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while loader.get(&path).is_none() && std::time::Instant::now() < deadline {
            loader.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        let thumb = loader.get(&path).expect("thumb loaded").as_ref().unwrap();
        assert_eq!(thumb.width.max(thumb.height), 320);
        assert_eq!((thumb.width, thumb.height), (320, 200));
        assert_eq!(thumb.rgba.len(), 320 * 200 * 4);
        assert!(!loader.request(&path), "loaded path deduped");

        // Small image is not upscaled.
        let small = tmp.path.join("small.png");
        write_png(&small, 40, 30, 1);
        assert!(loader.request(&small));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while loader.get(&small).is_none() && std::time::Instant::now() < deadline {
            loader.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        let t = loader.get(&small).unwrap().as_ref().unwrap();
        assert_eq!((t.width, t.height), (40, 30));

        // Missing file -> cached error, not a panic.
        let missing = tmp.path.join("missing.png");
        assert!(loader.request(&missing));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while loader.get(&missing).is_none() && std::time::Instant::now() < deadline {
            loader.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(loader.get(&missing).unwrap().is_err());
        loader.clear_failed();
        assert!(
            loader.get(&missing).is_none(),
            "failed thumbs cleared on refresh"
        );
        assert!(loader.get(&path).is_some(), "good thumbs kept");
    }

    fn gradient_overlay_fixture(tmp: &TempDir) -> (PathBuf, String) {
        let root = tmp.path.clone();
        write_png(&root.join("boards").join("front.png"), 120, 80, 10);
        write_png(&root.join("boards").join("back.png"), 120, 80, 90);
        let id = "board_20261228_120000_beef".to_string();
        upsert_board_side(&root, &id, BoardSide::Front, &root.join("boards/front.png"), 120, 80)
            .unwrap();
        let rec = upsert_board_side(
            &root,
            &id,
            BoardSide::Back,
            &root.join("boards/back.png"),
            120,
            80,
        )
        .unwrap();
        assert!(rec.alignment.is_none());
        (root, id)
    }

    #[test]
    fn board_viewer_overlay_cache_and_missing_alignment() {
        let tmp = TempDir::new("viewer");
        let (root, id) = gradient_overlay_fixture(&tmp);
        let rec = load_board_record(&boards_dir_in(&root), &id).unwrap();
        let mut v = BoardViewerState::new(&root, rec);
        // Background load (threaded): wait for both previews.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while (v.front.is_none() || v.back.is_none()) && std::time::Instant::now() < deadline {
            v.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            v.front.is_some() && v.back.is_some(),
            "previews loaded in background"
        );
        assert_eq!(v.front.as_ref().unwrap().width, 120);
        // No alignment yet: no overlay key, Aligned view reports not aligned.
        assert!(v.overlay_key().is_none());
        assert!(v.ensure_overlay().is_err());
        assert_eq!(v.overlay_build_count(), 0);

        // Save an alignment -> reload_record picks it up.
        let saved = overlay_alignment(120.0);
        save_alignment_record(&root, &id, &saved).unwrap();
        assert!(v.reload_record(), "manifest change detected");
        assert!(!v.reload_record(), "no change on second reload");
        let key0 = v.overlay_key().expect("overlay key after alignment");
        let dims = {
            let img = v.ensure_overlay().unwrap();
            (img.width, img.height)
        };
        assert_eq!(dims, (120, 80), "overlay in front preview space");
        assert_eq!(v.overlay_build_count(), 1);
        // Same inputs -> cached (no rebuild).
        v.ensure_overlay().unwrap();
        assert_eq!(v.overlay_build_count(), 1);
        // Sample the centre of the image where the front/back actually overlap.
        let mid = ((40 * 120) + 60) * 4;
        let px_before: Vec<u8> = v.cached_overlay().unwrap().rgba[mid..mid + 64].to_vec();

        // Opacity change -> new key, cache rebuilds, pixels differ.
        v.opacity = 0.9;
        let key1 = v.overlay_key().unwrap();
        assert_ne!(key0.opacity_milli, key1.opacity_milli);
        v.ensure_overlay().unwrap();
        assert_eq!(v.overlay_build_count(), 2);
        let px_after: Vec<u8> = v.cached_overlay().unwrap().rgba[mid..mid + 64].to_vec();
        assert_ne!(px_before, px_after, "opacity changes the overlay pixels");

        // Tint toggle -> new key / rebuild.
        v.tint = false;
        v.ensure_overlay().unwrap();
        assert_eq!(v.overlay_build_count(), 3);
        let key2 = v.overlay_key().unwrap();
        assert!(!key2.tint);

        // Alignment cleared -> back to "not aligned".
        clear_alignment(&root, &id).unwrap();
        assert!(v.reload_record());
        assert!(v.overlay_key().is_none());
        assert!(v.ensure_overlay().is_err());
    }

    #[test]
    fn board_viewer_blocking_load_and_missing_sides() {
        let tmp = TempDir::new("viewer2");
        let root = &tmp.path;
        write_png(&root.join("front.png"), 60, 40, 1);
        let rec = create_board_from_images(root, Some(&root.join("front.png")), None, "One side")
            .unwrap();
        let mut v = BoardViewerState::new(root, rec.clone());
        v.load_blocking();
        assert!(v.front.is_some());
        assert!(v.back.is_none());
        assert!(v.back_error.is_none(), "missing side is not an error");
        assert!(v.ensure_overlay().is_err());

        // Missing file on disk -> error recorded when loading.
        let rec = upsert_board_side(
            root,
            &rec.id,
            BoardSide::Back,
            &root.join("gap.png"),
            10,
            10,
        )
        .unwrap();
        std::fs::remove_file(root.join("front.png")).unwrap();
        let mut v = BoardViewerState::new(root, rec);
        v.load_blocking();
        assert!(v.front.is_none());
        assert!(v
            .front_error
            .as_ref()
            .is_some_and(|e| e.contains("front.png")));
        assert!(v.back_error.as_ref().is_some_and(|e| e.contains("gap.png")));

        // Preview downscale: 4000x2000 would be 1800x900; use a smaller check
        // with the constant to avoid slow tests.
        assert_eq!(fit_dims(4000, 2000, BOARD_PREVIEW_MAX_DIM), (1800, 900));
    }

    #[test]
    fn image_viewer_and_library_state_flows() {
        let tmp = TempDir::new("state");
        let root = &tmp.path;
        write_png(&root.join("snap_a.png"), 200, 100, 1);
        write_png(&root.join("snap_b.png"), 200, 100, 2);
        std::fs::create_dir_all(root.join("recordings")).unwrap();
        std::fs::write(root.join("recordings").join("demo.mp4"), b"x").unwrap();

        let mut lib = LibraryState::new(root);
        assert_eq!(lib.index.counts(), (0, 2, 1));
        assert!(lib.is_gallery());
        // Open image -> background load eventually fills preview.
        assert!(lib.open_image(&root.join("snap_a.png")));
        assert!(!lib.is_gallery());
        assert_eq!(
            lib.selected.as_deref(),
            Some(
                absolutize(&root.join("snap_a.png"))
                    .to_string_lossy()
                    .as_ref()
            )
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            lib.poll();
            if let LibraryViewer::Image(v) = &lib.viewer {
                if v.preview.is_some() {
                    break;
                }
            }
            assert!(std::time::Instant::now() < deadline, "image preview loaded");
            std::thread::sleep(Duration::from_millis(5));
        }
        if let LibraryViewer::Image(v) = &lib.viewer {
            let p = v.preview.as_ref().unwrap();
            assert_eq!((p.width, p.height), (200, 100));
            assert_eq!(v.meta.width, Some(200));
            assert_eq!(v.meta.height, Some(100));
            assert!(v.meta.size_bytes > 0);
        }
        // Escape -> back to gallery, second escape does nothing.
        assert!(lib.escape());
        assert!(lib.is_gallery());
        assert!(!lib.escape());
        // Opening a missing image fails.
        assert!(!lib.open_image(&root.join("nope.png")));

        // Pairing: same image rejected, valid pair creates a board + opens it.
        lib.open_pairing();
        assert!(lib.create_pair().is_err());
        lib.pair_front = Some(absolutize(&root.join("snap_a.png")));
        lib.pair_back = Some(absolutize(&root.join("snap_a.png")));
        assert!(lib.create_pair().is_err(), "front == back rejected");
        lib.pair_back = Some(absolutize(&root.join("snap_b.png")));
        let rec = lib.create_pair().unwrap();
        assert_eq!(rec.sides_label(), "Front + Back");
        assert!(!lib.pairing_open);
        assert_eq!(
            lib.index.counts(),
            (1, 0, 1),
            "side images no longer listed as images"
        );
        let mut saw_board_aligned = false;
        if let LibraryViewer::Board(v) = &mut lib.viewer {
            assert_eq!(v.board_id(), rec.id);
            assert_eq!(v.view, BoardSideView::Aligned);
            v.load_blocking();
            assert!(v.front.is_some() && v.back.is_some());
            assert!(v.alignment().is_none(), "new board not aligned yet");
            saw_board_aligned = true;
        }
        assert!(saw_board_aligned, "board viewer opened after pairing");
        // Escape closes pairing first, viewer second.
        lib.open_pairing();
        lib.back_to_gallery();
        assert!(lib.escape(), "pairing closed");
        assert!(!lib.pairing_open);
        assert!(lib.escape() == false, "already in gallery");
        // Selecting via updated index highlight & refresh keeps open board.
        if let LibraryViewer::Board(v) = &lib.viewer {
            let id = v.board_id().to_string();
            assert!(lib.open_board(&id));
            assert!(lib.refresh_open_board_id_matches(&id));
        }
    }

    impl LibraryState {
        fn refresh_open_board_id_matches(&self, id: &str) -> bool {
            self.open_board_id() == Some(id)
        }
    }

    #[test]
    fn set_root_rescans_and_resets_viewer() {
        let tmp_a = TempDir::new("rootA");
        let tmp_b = TempDir::new("rootB");
        let root_a = &tmp_a.path;
        let root_b = &tmp_b.path;
        write_png(&root_a.join("snap_a1.png"), 24, 16, 1);
        write_png(&root_a.join("snap_a2.png"), 24, 16, 2);
        let board_front = root_b.join("boards").join("front_b.png");
        write_png(&board_front, 40, 30, 3);
        let rec = create_board_from_images(root_b, Some(&board_front), None, "B board").unwrap();
        write_png(&root_b.join("snap_b1.png"), 24, 16, 4);

        let mut lib = LibraryState::new(root_a);
        assert_eq!(lib.root, root_a.to_path_buf());
        assert_eq!(lib.index.counts(), (0, 2, 0));
        // Open an image viewer in root A.
        assert!(lib.open_image(&root_a.join("snap_a1.png")));
        assert!(!lib.is_gallery());
        assert!(lib.selected.is_some());

        // Switching root rescans immediately, closes the viewer and clears
        // selection/pairing state.
        lib.pair_front = Some(absolutize(&root_a.join("snap_a1.png")));
        lib.pairing_open = true;
        assert!(lib.set_root(root_b), "root changed");
        assert_eq!(lib.root, root_b.to_path_buf());
        assert!(lib.is_gallery(), "viewer reset to gallery");
        assert!(lib.selected.is_none());
        assert!(lib.pair_front.is_none() && !lib.pairing_open);
        assert_eq!(lib.index.counts(), (1, 1, 0), "index reflects the new root");
        assert_eq!(lib.index.boards[0].id, rec.id);
        assert_eq!(lib.index.images[0].name, "snap_b1.png");
        assert!(lib.last_refresh.is_some());
        // The board from the new root opens normally.
        assert!(lib.open_board(&rec.id));
        assert!(!lib.is_gallery());

        // Same root -> no reset (viewer stays open), but the index is refreshed.
        write_png(&root_b.join("snap_b2.png"), 24, 16, 5);
        assert!(!lib.set_root(root_b), "same root -> unchanged");
        assert!(!lib.is_gallery(), "viewer kept when root did not change");
        assert_eq!(lib.index.images.len(), 2, "same-root call still rescans");

        // Old root data is not visible anymore.
        assert!(lib.open_image(&root_a.join("snap_a1.png")), "explicit path still openable");
        lib.set_root(root_b);
        assert!(lib.index.images.iter().all(|i| i.path.starts_with(root_b)));
    }
}
