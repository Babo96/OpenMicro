//! UI for Board Scan (tile stitching panel) and the two-sided alignment window.
//!
//! Painting only: all workflow state lives in `board_scan.rs`.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, ColorImage, Context, CornerRadius,
    FontFamily, FontId, Layout, Painter, Rect, Response, RichText, Sense, Slider, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};
use std::path::Path;

use om_align::AlignMethod;

use crate::app::{OpenMicroApp, Preset, RailTab, Workspace};
use crate::board_scan::{
    align_request_label, boards_dir, capture_report, downscale_rgba, is_pick_click, method_label,
    pane_image_to_screen, pane_pan_by, pane_screen_to_image, pane_snap_tolerance_img,
    pane_transform, pane_zoom_about, utc_slug, BoardSide, ManualPickState, PaneView, PreviewKey,
    PANE_CLICK_SLOP_PX, PANE_TEXTURE_MAX_DIM, PREVIEW_OPACITY_MAX, PREVIEW_OPACITY_MIN,
};
use crate::icons::Icon;
use crate::theme::{self, alpha, overlay, Palette};
use crate::widgets::ToastKind;

/// Uploaded panel preview texture, keyed by side + preview version.
struct TexSlot {
    key: u64,
    tex: TextureHandle,
    w: u32,
    h: u32,
}

/// Cached GPU textures owned by the app (not by the testable state).
#[derive(Default)]
pub struct BoardScanUi {
    panel: Option<TexSlot>,
    /// Cached texture of the active side's scan preview for the central
    /// Preview-mode canvas (separate from the small panel thumbnail).
    scan_preview: Option<TexSlot>,
    two: Option<(PreviewKey, TextureHandle)>,
    front_pane: Option<TexSlot>,
    back_pane: Option<TexSlot>,
    /// Pointer press origin (logical points) per manual pane (front, back) for
    /// the "click only when moved < 4 px" pick-vs-pan decision.
    manual_press: [Option<egui::Pos2>; 2],
}

impl BoardScanUi {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop cached overlay / pane textures (e.g. when new composites arrive).
    pub fn invalidate_two_sided(&mut self) {
        self.two = None;
        self.front_pane = None;
        self.back_pane = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnKind {
    Accent,
    Normal,
}

/// Board Scan button: same visual language as `widgets::action_button`, with an
/// optional icon and a disabled state that does not claim "coming later".
#[allow(clippy::too_many_arguments)]
fn bs_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Option<Icon>,
    label: &str,
    shortcut: Option<&str>,
    kind: BtnKind,
    enabled: bool,
    width: f32,
    height: f32,
) -> Response {
    let width = if width <= 0.0 {
        // Natural width from the label / shortcut (never the whole row, so
        // the button behaves inside `horizontal` / `horizontal_wrapped`).
        let font = FontId::new(12.0, FontFamily::Proportional);
        let text_w = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font, p.text)
            .size()
            .x;
        let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
        let key_w = shortcut
            .map(|k| {
                ui.painter()
                    .layout_no_wrap(k.to_owned(), FontId::new(9.5, FontFamily::Monospace), p.text_dim)
                    .size()
                    .x
                    + 10.0
            })
            .unwrap_or(0.0);
        10.0 + icon_w + text_w + key_w + 10.0
    } else {
        width
    };
    let (rect, resp) = ui.allocate_exact_size(
        vec2(width, height),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && resp.hovered();
    let (bg, border, fg, icon_color) = if !enabled {
        (p.panel, p.line_soft, p.text_faint, p.text_faint)
    } else if kind == BtnKind::Accent {
        let bg = if hovered { p.accent } else { p.accent };
        (bg, p.accent, p.accent_ink, p.accent_ink)
    } else if hovered {
        (p.hover, p.text_faint, p.text, p.text)
    } else {
        (p.raised, p.line, p.text, p.text_dim)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + 10.0;
    if let Some(icon) = icon {
        let icon_rect = Rect::from_center_size(pos2(x + 7.0, rect.center().y), Vec2::splat(15.0));
        crate::icons::paint(painter, icon_rect, icon, icon_color, 1.5);
        x += 22.0;
    }
    painter.text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(12.0, FontFamily::Proportional),
        fg,
    );
    if let Some(key) = shortcut {
        let kc = if kind == BtnKind::Accent && enabled {
            alpha(p.accent_ink, 160)
        } else {
            p.text_faint
        };
        painter.text(
            pos2(rect.right() - 8.0, rect.center().y),
            Align2::RIGHT_CENTER,
            key,
            FontId::new(9.5, FontFamily::Monospace),
            kc,
        );
    }
    resp
}

fn small_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> Response {
    bs_button(ui, p, None, label, None, BtnKind::Normal, enabled, 0.0, 26.0)
}

fn small_primary_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> Response {
    bs_button(ui, p, None, label, None, BtnKind::Accent, enabled, 0.0, 26.0)
}

/// Native Save-As dialog for board files (PNG / JSON exports). Starts in
/// `default_dir` when it exists (otherwise its nearest existing ancestor, so a
/// cancelled dialog leaves no trace) with `default_name` pre-filled, and
/// appends `ext` when the chosen name has no extension. Only ever called from
/// UI button handlers — cancel returns `None` and nothing is written.
fn save_as_dialog(
    title: &str,
    default_dir: &std::path::Path,
    default_name: &str,
    filter_label: &str,
    ext: &str,
) -> Option<std::path::PathBuf> {
    let start_dir = if default_dir.is_dir() {
        default_dir.to_path_buf()
    } else {
        default_dir
            .ancestors()
            .find(|p| p.is_dir())
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| default_dir.to_path_buf())
    };
    let chosen = rfd::FileDialog::new()
        .set_title(title)
        .set_directory(&start_dir)
        .set_file_name(default_name)
        .add_filter(filter_label, &[ext])
        .save_file()?;
    Some(crate::board_scan::ensure_extension(chosen, ext))
}

/// Fit `img_w × img_h` inside `area`, centred, keeping aspect ratio.
fn contain_rect(area: Rect, img_w: u32, img_h: u32) -> Rect {
    let iw = img_w.max(1) as f32;
    let ih = img_h.max(1) as f32;
    let scale = (area.width() / iw).min(area.height() / ih).max(0.0001);
    Rect::from_center_size(area.center(), vec2(iw * scale, ih * scale))
}

fn paint_tag(painter: &Painter, pos: egui::Pos2, text: &str, fg: Color32, bg: Color32) {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::new(10.0, FontFamily::Proportional), fg);
    let rect = Rect::from_min_size(pos, vec2(galley.size().x + 14.0, 20.0));
    painter.rect_filled(rect, CornerRadius::same(10), bg);
    painter.galley(pos2(rect.left() + 7.0, rect.center().y - galley.size().y * 0.5), galley, fg);
}

const CANVAS_CHIP_BG: Color32 = Color32::from_rgb(0x15, 0x17, 0x1A);

impl OpenMicroApp {
    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    /// Enter or leave Board Scan mode.
    pub fn toggle_board_scan(&mut self) {
        if self.board_scan.mode_active {
            self.board_scan.exit_mode();
            return;
        }
        if self.is_solder() {
            self.apply_preset(Preset::InspectPcb);
        }
        self.workspace = Workspace::Live;
        self.rail_tab = RailTab::Capture;
        self.show_left = true;
        self.focus_mode = false;
        self.mark.escape();
        // Scanning needs a live view: a frozen frame would capture the same
        // picture again (no movement). Entering the mode always unfreezes.
        self.frozen = false;
        self.board_scan.enter_mode();
        self.toast(
            ToastKind::Info,
            "Board Scan",
            Some("Frame an area and press F7 (or Capture & Stitch). Pan the board and capture overlapping tiles (~30–50%).".into()),
        );
    }

    /// F7: capture a tile when Board Scan is active, otherwise enter the mode.
    pub fn board_scan_f7(&mut self) {
        if self.board_scan.mode_active {
            self.board_scan_capture();
        } else {
            self.toggle_board_scan();
        }
    }

    /// Capture the currently displayed frame into the active side.
    pub fn board_scan_capture(&mut self) {
        if self.frozen {
            self.toast(
                ToastKind::Warning,
                "Camera is frozen",
                Some("Press Space to unfreeze the live view before capturing a scan tile.".into()),
            );
            return;
        }
        let Some(frame) = self.session.displayed.clone() else {
            self.toast(
                ToastKind::Warning,
                "Nothing to capture yet",
                Some("No frame has been received from the camera.".into()),
            );
            return;
        };
        let res = self.board_scan.capture_tile(&frame);
        self.report_board_capture(res);
    }

    pub(crate) fn report_board_capture(&mut self, res: Result<om_stitch::TilePlacement, String>) {
        match res {
            Ok(p) => {
                let side = self.board_scan.active_side;
                let n = self.board_scan.tile_count(side);
                self.board_capture_flash = self.time;
                let (title, detail) = capture_report(side, n, &p);
                self.toast(ToastKind::Success, title, Some(detail));
            }
            Err(msg) => {
                self.toast(ToastKind::Warning, "Tile not stitched", Some(msg));
            }
        }
    }

    pub fn board_scan_undo(&mut self) {
        let side = self.board_scan.active_side;
        if self.board_scan.undo_last() {
            let left = self.board_scan.tile_count(side);
            self.toast(
                ToastKind::Info,
                format!("Undid last {} tile", side.label().to_lowercase()),
                Some(format!(
                    "{left} tile{} left on this side.",
                    if left == 1 { "" } else { "s" }
                )),
            );
        } else {
            self.toast(
                ToastKind::Info,
                "Nothing to undo",
                Some(format!("{} side has no tiles yet.", side.label())),
            );
        }
    }

    pub fn board_scan_reset_side(&mut self) {
        let side = self.board_scan.active_side;
        let n = self.board_scan.tile_count(side);
        if n == 0 {
            return;
        }
        self.board_scan.reset_side();
        self.toast(
            ToastKind::Info,
            format!("{} side reset", side.label()),
            Some(format!(
                "{n} tile{} discarded.",
                if n == 1 { "" } else { "s" }
            )),
        );
    }

    pub fn board_scan_finish_side(&mut self) {
        let side = self.board_scan.active_side;
        if self.board_scan.tile_count(side) == 0 {
            self.toast(
                ToastKind::Warning,
                format!("Nothing to save on the {} side", side.lower()),
                Some("Capture at least one tile first.".into()),
            );
            return;
        }
        let dir = boards_dir();
        let slug = utc_slug();
        let default_name = format!("board_{}_{slug}.png", side.lower());
        // Native Save-As dialog: the user picks folder + file name. Cancel
        // returns without writing anything or touching the scan state.
        let Some(chosen) = save_as_dialog(
            &format!("Finish {} side · save PNG", side.label()),
            &dir,
            &default_name,
            "PNG image",
            "png",
        ) else {
            return;
        };
        match self.board_scan.finish_side_to(side, &chosen) {
            Ok(path) => {
                self.toast(
                    ToastKind::Success,
                    format!("{} side saved", side.label()),
                    Some(path.display().to_string()),
                );
                // Register the PNG on the scan session's board manifest so the
                // Library immediately lists the board with this side.
                let root = dir
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| dir.clone());
                let board_id = self.board_scan.ensure_board_id(&dir);
                match image::image_dimensions(&path) {
                    Ok((w, h)) => {
                        match crate::library::upsert_board_side(&root, &board_id, side, &path, w, h)
                        {
                            Ok(_) => {
                                self.library.mark_dirty();
                                self.library.refresh_open_board();
                            }
                            Err(e) => {
                                tracing::warn!("could not update board manifest {board_id}: {e}");
                                self.toast(
                                    ToastKind::Warning,
                                    "Saved, but the Library board could not be updated",
                                    Some(e),
                                );
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!("could not read saved side dimensions: {e}");
                    }
                }
            }
            Err(msg) => self.toast(
                ToastKind::Error,
                format!("Could not save the {} side", side.label().to_lowercase()),
                Some(msg),
            ),
        }
    }

    /// Gather front/back composites (cached when possible) and show the
    /// two-sided alignment window. Reuses the previous transform when the
    /// composites have not changed.
    pub fn open_two_sided_window(&mut self) {
        if !self.board_scan.both_ready() {
            self.toast(
                ToastKind::Warning,
                "Both sides need at least one tile",
                Some("Capture tiles for Front and Back first.".into()),
            );
            return;
        }
        let fg = self.board_scan.side(BoardSide::Front).generation;
        let bg = self.board_scan.side(BoardSide::Back).generation;
        if !self.two_sided.matches_sources(fg, bg) {
            let front = match self.board_scan.side_composite(BoardSide::Front) {
                Ok(img) => img,
                Err(msg) => {
                    self.toast(
                        ToastKind::Error,
                        "Could not render the front mosaic",
                        Some(msg),
                    );
                    return;
                }
            };
            let back = match self.board_scan.side_composite(BoardSide::Back) {
                Ok(img) => img,
                Err(msg) => {
                    self.toast(ToastKind::Error, "Could not render the back mosaic", Some(msg));
                    return;
                }
            };
            let front = match crate::board_scan::stitch_to_align_image(front) {
                Ok(i) => i,
                Err(msg) => {
                    self.toast(ToastKind::Error, "Front mosaic is invalid", Some(msg));
                    return;
                }
            };
            let back = match crate::board_scan::stitch_to_align_image(back) {
                Ok(i) => i,
                Err(msg) => {
                    self.toast(ToastKind::Error, "Back mosaic is invalid", Some(msg));
                    return;
                }
            };
            self.two_sided.prepare(front, back, fg, bg);
            self.board_scan_ui.invalidate_two_sided();
        }
        // Persist alignment changes on this scan session's board manifest.
        let dir = boards_dir();
        let root = dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dir.clone());
        let board_id = self.board_scan.ensure_board_id(&dir);
        self.two_sided.library_board = Some(crate::library::LibraryBoardRef { root, board_id });
        self.two_sided_library_synced_rev = self.two_sided.alignment_rev;
        self.two_sided.open = true;
        self.two_sided_pending = None;
        self.two_sided_spinner_shown = false;
    }

    /// Open the two-sided alignment window for a Library board: load its front
    /// and back PNGs from disk, preload any saved alignment and remember the
    /// board so changes are written back to its manifest.
    pub fn open_two_sided_for_board(&mut self, board_id: &str) {
        let root = self.library.root.clone();
        let record = self
            .library
            .index
            .find_board(board_id)
            .cloned()
            .or_else(|| {
                crate::library::load_board_record(&crate::library::boards_dir_in(&root), board_id)
                    .ok()
            });
        let Some(record) = record else {
            self.toast(
                ToastKind::Warning,
                "Board manifest not found",
                Some(format!("Could not read the manifest for {board_id}.")),
            );
            return;
        };
        let (Some(front_img), Some(back_img)) = (&record.front, &record.back) else {
            self.toast(
                ToastKind::Warning,
                "Both sides are needed to align",
                Some("This board needs a front and a back image.".into()),
            );
            return;
        };
        let front_path = crate::library::resolve_path(&root, &front_img.path);
        let back_path = crate::library::resolve_path(&root, &back_img.path);
        let front = match crate::library::decode_preview(&front_path, u32::MAX) {
            Ok(pv) => pv,
            Err(e) => {
                self.toast(
                    ToastKind::Error,
                    "Could not load the front side",
                    Some(e),
                );
                return;
            }
        };
        let back = match crate::library::decode_preview(&back_path, u32::MAX) {
            Ok(pv) => pv,
            Err(e) => {
                self.toast(ToastKind::Error, "Could not load the back side", Some(e));
                return;
            }
        };
        let front = match om_align::RgbaImage::from_rgba(front.width, front.height, front.rgba) {
            Ok(i) => i,
            Err(e) => {
                self.toast(ToastKind::Error, "Front image is invalid", Some(e.to_string()));
                return;
            }
        };
        let back = match om_align::RgbaImage::from_rgba(back.width, back.height, back.rgba) {
            Ok(i) => i,
            Err(e) => {
                self.toast(ToastKind::Error, "Back image is invalid", Some(e.to_string()));
                return;
            }
        };
        let fg = crate::board_scan::library_source_token();
        let bg = crate::board_scan::library_source_token();
        self.two_sided.prepare(front, back, fg, bg);
        if let Some(saved) = &record.alignment {
            if self.two_sided.load_alignment(saved) {
                self.two_sided.opacity = 0.5;
            } else {
                tracing::warn!(board = %record.id, "saved alignment transform is invalid; starting unaligned");
            }
        }
        self.two_sided.library_board = Some(crate::library::LibraryBoardRef {
            root,
            board_id: record.id.clone(),
        });
        self.two_sided.open = true;
        self.two_sided_pending = None;
        self.two_sided_spinner_shown = false;
        self.two_sided_library_synced_rev = self.two_sided.alignment_rev;
        self.board_scan_ui.invalidate_two_sided();
    }

    /// Store the two-sided window's clean front + raw back views as the
    /// Library board's sides (fixing boards whose sides were overlay exports)
    /// and write the current alignment to the manifest.
    pub fn store_alignment_views_in_library(&mut self) {
        let dir = boards_dir();
        let root = dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dir.clone());
        if self.two_sided.library_board.is_none() {
            let board_id = self.board_scan.ensure_board_id(&dir);
            self.two_sided.library_board = Some(crate::library::LibraryBoardRef {
                root: root.clone(),
                board_id,
            });
        }
        let Some(lref) = self.two_sided.library_board.clone() else {
            return;
        };
        match crate::board_scan::store_board_views_in_library(
            &self.two_sided,
            &lref.root,
            &lref.board_id,
        ) {
            Ok((front_path, back_path)) => {
                // Force-write the current alignment alongside the views.
                let mut force_rev = self.two_sided.alignment_rev.wrapping_add(1);
                if let Err(e) =
                    crate::board_scan::sync_alignment_to_library(&self.two_sided, &mut force_rev)
                {
                    tracing::warn!("could not save alignment to the board manifest: {e}");
                }
                self.two_sided_library_synced_rev = self.two_sided.alignment_rev;
                self.library.refresh();
                self.library.refresh_open_board();
                self.library.mark_dirty();
                self.toast(
                    ToastKind::Success,
                    "Front & back views stored in Library",
                    Some(format!(
                        "{} · {}",
                        front_path.display(),
                        back_path.display()
                    )),
                );
            }
            Err(msg) => self.toast(
                ToastKind::Error,
                "Could not store the front/back views",
                Some(msg),
            ),
        }
    }

    /// Persist alignment changes made in the two-sided window to its library
    /// board manifest (no-op when not opened for a board or nothing changed).
    fn sync_two_sided_library(&mut self) {
        match crate::board_scan::sync_alignment_to_library(
            &self.two_sided,
            &mut self.two_sided_library_synced_rev,
        ) {
            Ok(true) => {
                self.library.refresh_open_board();
                self.library.mark_dirty();
            }
            Ok(false) => {}
            Err(e) => {
                tracing::warn!("could not save alignment to the board manifest: {e}");
            }
        }
    }

    /// Called when the two-sided window transitions from open to closed: pick
    /// up any manifest changes in the board viewer.
    fn on_two_sided_closed(&mut self) {
        self.library.refresh_open_board();
        self.library.mark_dirty();
    }

    // -----------------------------------------------------------------------
    // Board Scan panel (left context panel, Capture tab)
    // -----------------------------------------------------------------------

    /// Refit both canvases (main and popout) after the central canvas content
    /// changes between the live frame and the Board Scan preview.
    pub fn reset_canvas_for_board_mode(&mut self) {
        for c in [&mut self.canvas, &mut self.popout_canvas] {
            c.last_dims = [0, 0];
            c.fit_requested = true;
            c.pan = Vec2::ZERO;
        }
    }

    /// Upload (or reuse) the active side's scan preview texture for the central
    /// Preview-mode canvas. Returns the texture id and its dimensions.
    pub(crate) fn scan_preview_texture(
        &mut self,
        ctx: &Context,
        idx: usize,
    ) -> Option<(egui::TextureId, [u32; 2])> {
        let side = &self.board_scan.sides[idx];
        let pv = side.preview.as_ref()?;
        let key = ((idx as u64) << 56) | (side.preview_version & 0x00FF_FFFF_FFFF_FFFF);
        let (w, h) = (pv.width, pv.height);
        let current = self
            .board_scan_ui
            .scan_preview
            .as_ref()
            .is_some_and(|s| s.key == key && s.w == w && s.h == h);
        if !current {
            let image =
                ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &pv.rgba);
            let tex = ctx.load_texture("om_board_scan_preview_canvas", image, TextureOptions::LINEAR);
            self.board_scan_ui.scan_preview = Some(TexSlot { key, tex, w, h });
        }
        self.board_scan_ui
            .scan_preview
            .as_ref()
            .map(|s| (s.tex.id(), [s.w, s.h]))
    }

    fn sync_panel_texture(&mut self, ctx: &Context, idx: usize) {
        let side = &self.board_scan.sides[idx];
        let Some(pv) = &side.preview else {
            return;
        };
        let key = ((idx as u64) << 56) | (side.preview_version & 0x00FF_FFFF_FFFF_FFFF);
        if self
            .board_scan_ui
            .panel
            .as_ref()
            .is_some_and(|s| s.key == key)
        {
            return;
        }
        let image =
            ColorImage::from_rgba_unmultiplied([pv.width as usize, pv.height as usize], &pv.rgba);
        let tex = ctx.load_texture("om_board_panel_preview", image, TextureOptions::LINEAR);
        self.board_scan_ui.panel = Some(TexSlot {
            key,
            tex,
            w: pv.width,
            h: pv.height,
        });
    }

    pub fn ui_board_scan_panel(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let ctx = ui.ctx().clone();
        ui.add_space(2.0);

        // ---- Mode row ------------------------------------------------------
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 3.2, overlay::SUCCESS);
            ui.label(RichText::new("Scan mode active").size(11.5).strong().color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let exit = Button::new(RichText::new("Exit").size(11.0).color(p.text_dim))
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(5)
                    .min_size(vec2(0.0, 22.0));
                if ui.add(exit).clicked() {
                    self.toggle_board_scan();
                }
            });
        });
        ui.add_space(6.0);

        // ---- Side tabs -----------------------------------------------------
        let gap = 6.0;
        let tab_w = ((ui.available_width() - gap) * 0.5).floor();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(gap, 0.0);
            for side in BoardSide::ALL {
                let active = self.board_scan.active_side == side;
                let n = self.board_scan.tile_count(side);
                let text = format!(
                    "{} · {n} tile{}",
                    side.label(),
                    if n == 1 { "" } else { "s" }
                );
                let btn = Button::new(
                    RichText::new(text)
                        .size(12.0)
                        .strong()
                        .color(if active { p.accent_ink } else { p.text_dim }),
                )
                .fill(if active { p.accent } else { p.raised })
                .stroke(Stroke::new(1.0, if active { p.accent } else { p.line }))
                .corner_radius(6)
                .min_size(vec2(tab_w, 28.0));
                if ui.add(btn).clicked() {
                    self.board_scan.set_active_side(side);
                }
            }
        });
        ui.add_space(8.0);

        // ---- Overlap hint / preview match status ---------------------------
        let tiles = self.board_scan.tile_count(self.board_scan.active_side);
        if self.board_scan.preview_mode {
            if tiles == 0 {
                // Note is shown below the Preview-mode controls.
            } else if let Some(m) = self.board_scan.valid_preview_match() {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.0, p.success);
                    theme::chip(
                        ui,
                        &format!("Live attached · {} inliers", m.inliers),
                        p.success,
                        alpha(p.success, 26),
                    )
                    .on_hover_text(format!(
                        "Matched tile {} · conf {:.2} · overlap {:.0}% · {}",
                        m.matched_with + 1,
                        m.confidence,
                        m.overlap_fraction * 100.0,
                        m.method
                    ));
                });
            } else {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.0, p.warning);
                    theme::chip(
                        ui,
                        "Live ghost · searching for match…",
                        p.warning,
                        alpha(p.warning, 24),
                    )
                    .on_hover_text(
                        "Move/overlap the board so features match the scan. Capture still works (F7).",
                    );
                });
            }
        } else {
            match &self.board_scan.overlap_estimate {
                Some(est) => {
                    let (fg, bg) = if est.ready {
                        (p.success, alpha(p.success, 26))
                    } else {
                        (p.warning, alpha(p.warning, 24))
                    };
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 3.0, fg);
                        theme::chip(ui, &est.hint, fg, bg).on_hover_text(format!(
                            "Live phase correlation vs the last tile: shift ({:.0}, {:.0}) px, overlap {:.0}%, NCC {:.2}",
                            est.shift_px[0],
                            est.shift_px[1],
                            est.overlap_fraction * 100.0,
                            est.ncc
                        ));
                    });
                }
                None if tiles > 0 => {
                    ui.label(
                        RichText::new("Move the board to overlap the previous tile (~30–50%).")
                            .size(10.5)
                            .color(p.text_faint),
                    );
                }
                None => {}
            }
        }

        // ---- Capture -------------------------------------------------------
        ui.add_space(8.0);
        let can_capture = self.session.displayed.is_some();
        if bs_button(
            ui,
            &p,
            Some(Icon::Snap),
            "Capture & Stitch",
            Some("F7"),
            BtnKind::Accent,
            can_capture,
            ui.available_width(),
            34.0,
        )
        .clicked()
        {
            self.board_scan_capture();
        }
        if !can_capture {
            ui.label(
                RichText::new("No live frame yet — waiting for the camera.")
                    .size(10.5)
                    .color(p.text_faint),
            );
        }
        let mut auto = self.board_scan.auto_capture;
        let auto_resp = ui.checkbox(
            &mut auto,
            RichText::new("Auto-capture when steady").size(11.5).color(p.text_dim),
        );
        if auto_resp.changed() {
            self.board_scan.auto_capture = auto;
        }
        auto_resp.on_hover_text(
            "Captures by itself once the board has moved to a new area and the view has been steady for ~0.8 s. A rejected view is not retried until the scene changes.",
        );
        let mut preview = self.board_scan.preview_mode;
        let preview_resp = ui.checkbox(
            &mut preview,
            RichText::new("Preview mode (scan + live ghost)").size(11.5).color(p.text_dim),
        );
        if preview_resp.changed() {
            self.board_scan.set_preview_mode(preview);
            self.reset_canvas_for_board_mode();
        }
        preview_resp.on_hover_text(
            "Shows the current stitched scan in the main preview with the live camera as a translucent ghost. Features are matched continuously; the live view attaches to the scan as soon as matching succeeds. Capture with F7 as usual.",
        );
        if self.board_scan.preview_mode {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Ghost opacity").size(11.0).color(p.text_dim));
                let mut op = self
                    .board_scan
                    .preview_opacity
                    .clamp(PREVIEW_OPACITY_MIN, PREVIEW_OPACITY_MAX);
                ui.spacing_mut().slider_width = 104.0;
                if ui
                    .add(Slider::new(&mut op, PREVIEW_OPACITY_MIN..=PREVIEW_OPACITY_MAX).show_value(false))
                    .on_hover_text("Opacity of the live camera ghost over the stitched scan.")
                    .changed()
                {
                    self.board_scan.set_preview_opacity(op);
                }
                ui.label(
                    RichText::new(format!("{:.0}%", self.board_scan.preview_opacity * 100.0))
                        .size(10.5)
                        .monospace()
                        .color(p.text_dim),
                );
            });
            if tiles == 0 {
                ui.label(
                    RichText::new("Capture the first tile (F7) to see the scan preview.")
                        .size(10.5)
                        .color(p.text_faint),
                );
            }
        }

        // ---- Undo / reset --------------------------------------------------
        ui.add_space(6.0);
        let col_w = ((ui.available_width() - gap) * 0.5).floor();
        let has_tiles = tiles > 0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(gap, 0.0);
            if bs_button(
                ui,
                &p,
                Some(Icon::Undo),
                "Undo last tile",
                None,
                BtnKind::Normal,
                has_tiles,
                col_w,
                28.0,
            )
            .clicked()
            {
                self.board_scan_undo();
            }
            if bs_button(
                ui,
                &p,
                Some(Icon::Reset),
                "Reset side",
                None,
                BtnKind::Normal,
                has_tiles,
                col_w,
                28.0,
            )
            .clicked()
            {
                self.board_scan_reset_side();
            }
        });

        // ---- Finish / align ------------------------------------------------
        ui.add_space(6.0);
        if bs_button(
            ui,
            &p,
            Some(Icon::Check),
            "Finish side · save PNG",
            None,
            BtnKind::Normal,
            has_tiles,
            ui.available_width(),
            30.0,
        )
        .clicked()
        {
            self.board_scan_finish_side();
        }
        ui.add_space(6.0);
        let both = self.board_scan.both_ready();
        if bs_button(
            ui,
            &p,
            Some(Icon::Contrast),
            "Align front ↔ back…",
            None,
            BtnKind::Normal,
            both,
            ui.available_width(),
            30.0,
        )
        .clicked()
        {
            self.open_two_sided_window();
        }
        if both {
            let aligned = self.two_sided.summary.is_some() && self.two_sided.front.is_some();
            ui.label(
                RichText::new(self.two_sided.status_line())
                    .size(10.5)
                    .color(if aligned { p.success } else { p.text_faint }),
            );
        } else {
            ui.label(
                RichText::new("Capture at least one tile on both Front and Back to align.")
                    .size(10.5)
                    .color(p.text_faint),
            );
        }
        // ---- Mosaic preview + status --------------------------------------
        ui.add_space(8.0);
        self.board_scan.ensure_preview();
        let idx = self.board_scan.active_side.index();
        self.sync_panel_texture(&ctx, idx);
        let avail_w = ui.available_width();
        let box_h = (avail_w * 0.36).clamp(84.0, 112.0);
        let (rect, _) = ui.allocate_exact_size(vec2(avail_w, box_h), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(8), p.canvas);
        painter.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, p.line_soft),
            StrokeKind::Inside,
        );
        if let Some(slot) = &self.board_scan_ui.panel {
            let fit = contain_rect(rect.shrink(5.0), slot.w, slot.h);
            painter.image(
                slot.tex.id(),
                fit,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            painter.text(
                pos2(rect.center().x, rect.center().y - 8.0),
                Align2::CENTER_CENTER,
                "No tiles yet",
                FontId::new(12.0, FontFamily::Proportional),
                p.text_dim,
            );
            painter.text(
                pos2(rect.center().x, rect.center().y + 12.0),
                Align2::CENTER_CENTER,
                "Frame an area, then press F7",
                FontId::new(10.5, FontFamily::Proportional),
                p.text_faint,
            );
        }
        ui.add_space(6.0);

        // ---- Status --------------------------------------------------------
        let (status, last_line, last_err, finished) = {
            let side = self.board_scan.active();
            let tiles = side.tile_count();
            let (cw, ch) = side.session.canvas_size();
            let first = if tiles == 0 {
                "Tiles: 0".to_string()
            } else {
                format!("Tiles: {tiles} · Canvas {cw}×{ch}")
            };
            let second = if tiles == 0 {
                "Capture the first tile to start the mosaic".to_string()
            } else {
                match &side.last_placement {
                    Some(pl) if pl.index > 0 => format!(
                        "Last: conf {:.2} · overlap {:.0}% · rot {:.1}°",
                        pl.confidence,
                        pl.overlap_fraction * 100.0,
                        pl.rotation_deg
                    ),
                    _ => "Last: first tile (identity)".to_string(),
                }
            };
            let err = side.last_error.clone();
            let fin = side.finished_path.as_ref().map(|path| {
                (
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    path.display().to_string(),
                )
            });
            (first, second, err, fin)
        };
        ui.label(RichText::new(status).size(10.5).monospace().color(p.text_dim));
        ui.label(RichText::new(last_line).size(10.5).monospace().color(p.text_dim));
        if let Some((name, full)) = finished {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Saved · {name}"))
                        .size(10.5)
                        .monospace()
                        .color(p.success),
                )
                .truncate(),
            )
            .on_hover_text(full);
        }
        if let Some(err) = last_err {
            ui.add_space(2.0);
            ui.label(RichText::new(format!("! {err}")).size(11.0).color(p.warning));
        }

        ui.add_space(6.0);
        if bs_button(
            ui,
            &p,
            Some(Icon::Close),
            "Exit Board Scan",
            None,
            BtnKind::Normal,
            true,
            ui.available_width(),
            28.0,
        )
        .clicked()
        {
            self.toggle_board_scan();
        }
    }

    // -----------------------------------------------------------------------
    // Two-sided alignment window
    // -----------------------------------------------------------------------

    /// Run the pending auto-align request (after one frame of spinner) and
    /// draw the window when open.
    pub fn ui_two_sided_window(&mut self, ctx: &Context) {
        if self.two_sided_was_open && !self.two_sided.open {
            self.on_two_sided_closed();
        }
        self.two_sided_was_open = self.two_sided.open;
        if let Some(method) = self.two_sided_pending {
            if self.two_sided_spinner_shown {
                self.two_sided_pending = None;
                self.two_sided_spinner_shown = false;
                let res = self.two_sided.auto_align(method);
                match res {
                    Ok(r) => {
                        let detail = format!(
                            "conf {:.2} · {} inliers · RMS {:.2} px · rot {:.1}°",
                            r.confidence, r.inliers, r.residual_rms_px, r.transform.rotation_deg
                        );
                        self.toast(
                            ToastKind::Success,
                            format!("Aligned by {}", method_label(r.method)),
                            Some(detail),
                        );
                    }
                    Err(msg) => {
                        self.toast(ToastKind::Warning, "Auto alignment failed", Some(msg));
                    }
                }
            } else {
                self.two_sided_spinner_shown = true;
                ctx.request_repaint();
            }
        }
        if self.two_sided.open {
            let p = self.palette();
            let mut open = true;
            egui::Window::new("Two-sided alignment — Front ↔ Back")
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_size([1100.0, 780.0])
                .min_size([900.0, 600.0])
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    self.ui_two_sided_content(ui, &p, ctx);
                });
            if !open {
                self.two_sided.open = false;
            }
        }
        // Auto/manual/nudge/reset in this frame -> write the manifest.
        self.sync_two_sided_library();
    }

    fn ui_two_sided_content(&mut self, ui: &mut Ui, p: &Palette, ctx: &Context) {
        let busy = self.two_sided_pending.is_some();

        // ---- Header: sizes + method chip -----------------------------------
        let (fw, fh) = self
            .two_sided
            .front
            .as_ref()
            .map(|f| (f.width, f.height))
            .unwrap_or((0, 0));
        let (bw, bh) = self
            .two_sided
            .back
            .as_ref()
            .map(|b| (b.width, b.height))
            .unwrap_or((0, 0));
        ui.horizontal(|ui| {
            theme::chip(ui, "Front", p.text, p.raised);
            ui.label(
                RichText::new(format!("{fw}×{fh}"))
                    .size(10.5)
                    .monospace()
                    .color(p.text_faint),
            );
            ui.add_space(4.0);
            theme::chip(
                ui,
                "Back · cyan tint",
                overlay::MEASUREMENT,
                alpha(overlay::MEASUREMENT, 26),
            );
            ui.label(
                RichText::new(format!("{bw}×{bh}"))
                    .size(10.5)
                    .monospace()
                    .color(p.text_faint),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(s) = &self.two_sided.summary {
                    theme::chip(ui, &s.method, p.accent, p.accent_soft);
                } else {
                    theme::chip(ui, "unregistered", p.text_faint, p.hover);
                }
            });
        });
        ui.add_space(4.0);

        // ---- Auto align toolbar --------------------------------------------
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            if small_primary_btn(ui, p, "Auto: Combined", !busy).on_hover_text(
                "Board shape for the coarse pose, then holes/vias for the precise fit (recommended).",
            ).clicked()
            {
                self.two_sided_pending = Some(AlignMethod::Combined);
                self.two_sided_spinner_shown = false;
                ui.ctx().request_repaint();
            }
            if small_btn(ui, p, "Auto: Shape", !busy)
                .on_hover_text("Align by the board silhouette only.")
                .clicked()
            {
                self.two_sided_pending = Some(AlignMethod::Shape);
                self.two_sided_spinner_shown = false;
                ui.ctx().request_repaint();
            }
            if small_btn(ui, p, "Auto: Holes", !busy)
                .on_hover_text("Align by matching drilled holes / vias only.")
                .clicked()
            {
                self.two_sided_pending = Some(AlignMethod::Holes);
                self.two_sided_spinner_shown = false;
                ui.ctx().request_repaint();
            }
            ui.add_space(10.0);
            if small_btn(ui, p, "Reset transform", !busy).clicked() {
                self.two_sided.reset_transform();
            }
            if small_btn(ui, p, "Rotate −1°", !busy).clicked() {
                self.two_sided.nudge(-1.0, false);
            }
            if small_btn(ui, p, "Rotate +1°", !busy).clicked() {
                self.two_sided.nudge(1.0, false);
            }
            if small_btn(ui, p, "Flip H", !busy).clicked() {
                self.two_sided.nudge(0.0, true);
            }
        });
        ui.add_space(2.0);

        // ---- Summary / error line ------------------------------------------
        if let Some(method) = self.two_sided_pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new(format!("Aligning ({})… analysing outlines and holes", align_request_label(method)))
                        .size(11.5)
                        .color(p.accent),
                );
            });
        } else if let Some(s) = self.two_sided.summary.clone() {
            let adjusted = self.two_sided.adjusted;
            ui.label(
                RichText::new(format!(
                    "{}{}",
                    s.line(),
                    if adjusted { " · adjusted" } else { "" }
                ))
                .size(11.5)
                .color(p.text),
            );
        } else {
            ui.label(
                RichText::new("Not aligned yet — run an auto method or pick matching points manually.")
                    .size(11.5)
                    .color(p.text_dim),
            );
        }
        if let Some(err) = self.two_sided.status_error.clone() {
            ui.label(RichText::new(format!("! {err}")).size(11.0).color(p.warning));
        }
        if let Some(note) = self.two_sided.summary.as_ref().and_then(|s| s.notes.first()) {
            let all = self
                .two_sided
                .summary
                .as_ref()
                .map(|s| s.notes.join("\n"))
                .unwrap_or_default();
            ui.add(egui::Label::new(RichText::new(note).size(10.5).color(p.text_faint)).truncate())
                .on_hover_text(all);
        }
        ui.add_space(4.0);

        // ---- Preview / manual panes ----------------------------------------
        let manual_active = self.two_sided.manual.active;
        let total_w = ui.available_width().max(200.0);
        let reserved = if manual_active { 196.0 } else { 148.0 };
        let pane_h = (ui.available_height() - reserved).clamp(220.0, 620.0);
        let mut front_click: Option<[f64; 2]> = None;
        let mut back_click: Option<[f64; 2]> = None;
        if manual_active {
            let gap = 10.0;
            let pane_w = ((total_w - gap) * 0.5).floor().max(120.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(gap, 0.0);
                front_click = self.paint_manual_pane(ui, ctx, p, PaneSide::Front, vec2(pane_w, pane_h));
                back_click = self.paint_manual_pane(ui, ctx, p, PaneSide::Back, vec2(pane_w, pane_h));
            });
            if let Some(pt) = front_click {
                self.two_sided.manual.click_front(pt);
            }
            if let Some(pt) = back_click {
                self.two_sided.manual.click_back(pt);
            }
        } else {
            self.paint_overlay_preview(ui, ctx, p, vec2(total_w, pane_h));
        }
        ui.add_space(6.0);

        // ---- Opacity slider (overlay mode) ---------------------------------
        if !manual_active {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Back opacity").size(11.5).color(p.text_dim));
                let mut op = self.two_sided.opacity;
                ui.spacing_mut().slider_width = 220.0;
                if ui.add(Slider::new(&mut op, 0.0..=1.0).show_value(false)).changed() {
                    self.two_sided.set_opacity(op);
                }
                ui.label(
                    RichText::new(format!("{:.0}%", self.two_sided.opacity * 100.0))
                        .size(11.0)
                        .monospace()
                        .color(p.text_dim),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new("cyan = back side luminance (X-ray tint)")
                            .size(10.5)
                            .color(p.text_faint),
                    );
                });
            });
        }

        // ---- Manual toggle -------------------------------------------------
        let mut manual_on = self.two_sided.manual.active;
        let toggle = ui.checkbox(
            &mut manual_on,
            RichText::new("Manual pick — click matching holes / features on both sides")
                .size(11.5)
                .color(p.text_dim),
        );
        if toggle.changed() {
            self.two_sided.manual.active = manual_on;
            self.two_sided.manual.pending_front = None;
            self.two_sided.manual.pending_back = None;
            if !manual_on {
                self.two_sided.manual.error = None;
            }
        }

        // ---- Manual controls ----------------------------------------------
        if self.two_sided.manual.active {
            let pairs = self.two_sided.manual.pair_count();
            let has_any = pairs > 0 || self.two_sided.manual.has_pending();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                if small_btn(ui, p, "Undo pair", has_any).clicked() {
                    self.two_sided.manual.undo_pair();
                }
                if small_btn(ui, p, "Clear pairs", has_any).clicked() {
                    self.two_sided.manual.clear_pairs();
                }
                if small_primary_btn(ui, p, "Apply manual alignment", self.two_sided.manual.ready())
                    .clicked()
                {
                    match self.two_sided.apply_manual() {
                        Ok(r) => self.toast(
                            ToastKind::Success,
                            "Manual alignment applied",
                            Some(format!(
                                "conf {:.2} · {} pairs · RMS {:.2} px · rot {:.1}°",
                                r.confidence, r.inliers, r.residual_rms_px, r.transform.rotation_deg
                            )),
                        ),
                        Err(msg) => self.toast(ToastKind::Warning, "Manual alignment failed", Some(msg)),
                    }
                }
                let hint = self.two_sided.manual.status_hint();
                let pending = self.two_sided.manual.has_pending();
                ui.label(
                    RichText::new(hint)
                        .size(11.0)
                        .color(if pending { p.accent } else { p.text_dim }),
                );
            });
            if let Some(err) = self.two_sided.manual.error.clone() {
                ui.label(RichText::new(format!("! {err}")).size(11.0).color(p.warning));
            }
            ui.label(
                RichText::new("Scroll: zoom · Drag: pan · Double-click / F: fit · Click pair: front then matching back")
                    .size(10.5)
                    .color(p.text_faint),
            );
        }

        // ---- Export + close ------------------------------------------------
        ui.add_space(4.0);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let can_export = !busy
                && self.two_sided.transform.is_some()
                && self.two_sided.front.is_some()
                && self.two_sided.back.is_some();
            let can_store = !busy && self.two_sided.front.is_some() && self.two_sided.back.is_some();
            if small_btn(ui, p, "Store front & back in Library", can_store)
                .on_hover_text("Saves the clean (untinted) front and raw back views to this board in the Library and records the current alignment. Library's Front/Back tabs then show the natural images; the cyan overlay is only applied live in the Aligned view.")
                .clicked()
            {
                self.store_alignment_views_in_library();
            }
            if small_btn(ui, p, "Export front PNG", can_export)
                .on_hover_text("Clean (untinted) full-resolution front view.")
                .clicked()
            {
                let dir = boards_dir();
                let slug = utc_slug();
                let default_name = format!("board_front_{slug}.png");
                if let Some(chosen) = save_as_dialog(
                    "Export front PNG",
                    &dir,
                    &default_name,
                    "PNG image",
                    "png",
                ) {
                    let res = match self.two_sided.front.as_ref() {
                        Some(front) => crate::board_scan::export_front_to(front, &chosen),
                        None => Err("No front image in the alignment window.".to_string()),
                    };
                    match res {
                        Ok(()) => {
                            self.two_sided.last_export = Some(chosen.clone());
                            self.toast(
                                ToastKind::Success,
                                "Front exported",
                                Some(chosen.display().to_string()),
                            );
                        }
                        Err(msg) => self.toast(ToastKind::Error, "Export failed", Some(msg)),
                    }
                }
            }
            if small_btn(ui, p, "Export aligned back PNG", can_export)
                .on_hover_text("Clean (untinted) aligned back view warped into the front frame (transparent elsewhere).")
                .clicked()
            {
                let dir = boards_dir();
                let slug = utc_slug();
                let default_name = format!("board_back_aligned_{slug}.png");
                if let Some(chosen) = save_as_dialog(
                    "Export aligned back PNG",
                    &dir,
                    &default_name,
                    "PNG image",
                    "png",
                ) {
                    match self.two_sided.export_aligned_back_to_path(&chosen) {
                        Ok(path) => {
                            if let Err(e) = crate::board_scan::record_library_export(
                                &self.two_sided,
                                Some(&path),
                                None,
                            ) {
                                tracing::warn!("could not record export in the board manifest: {e}");
                            }
                            self.library.refresh_open_board();
                            self.library.mark_dirty();
                            self.toast(
                                ToastKind::Success,
                                "Aligned back exported",
                                Some(path.display().to_string()),
                            );
                        }
                        Err(msg) => self.toast(ToastKind::Error, "Export failed", Some(msg)),
                    }
                }
            }
            if small_btn(ui, p, "Export overlay preview PNG", can_export)
                .on_hover_text("Preview export: front with the aligned back tinted cyan at the current opacity. This contains the blue overlay — do not use it as a board side; use Store front & back in Library or the clean front/back exports instead.")
                .clicked()
            {
                let dir = boards_dir();
                let slug = utc_slug();
                let default_name = format!("board_overlay_{slug}.png");
                if let Some(chosen) = save_as_dialog(
                    "Export overlay PNG",
                    &dir,
                    &default_name,
                    "PNG image",
                    "png",
                ) {
                    match self.two_sided.export_overlay_to_path(&chosen) {
                        Ok(path) => {
                            if let Err(e) = crate::board_scan::record_library_export(
                                &self.two_sided,
                                None,
                                Some(&path),
                            ) {
                                tracing::warn!("could not record export in the board manifest: {e}");
                            }
                            self.library.refresh_open_board();
                            self.library.mark_dirty();
                            self.toast(
                                ToastKind::Success,
                                "Overlay exported",
                                Some(path.display().to_string()),
                            );
                        }
                        Err(msg) => self.toast(ToastKind::Error, "Export failed", Some(msg)),
                    }
                }
            }
            let can_json = can_export && self.two_sided.summary.is_some();
            if small_btn(ui, p, "Save alignment JSON", can_json)
                .on_hover_text("Transform, summary and manual pairs as a JSON sidecar.")
                .clicked()
            {
                let dir = boards_dir();
                let slug = utc_slug();
                let default_name = format!("board_alignment_{slug}.json");
                if let Some(chosen) = save_as_dialog(
                    "Save alignment JSON",
                    &dir,
                    &default_name,
                    "JSON",
                    "json",
                ) {
                    match self.two_sided.save_alignment_json_to_path(&chosen) {
                        Ok(path) => self.toast(
                            ToastKind::Success,
                            "Alignment saved",
                            Some(path.display().to_string()),
                        ),
                        Err(msg) => {
                            self.toast(ToastKind::Error, "Could not save alignment", Some(msg))
                        }
                    }
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if small_btn(ui, p, "Close", true).clicked() {
                    self.two_sided.open = false;
                }
            });
        });
        if let Some(path) = self.two_sided.last_export.clone() {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Last export · {}", path.display()))
                        .size(10.5)
                        .monospace()
                        .color(p.text_faint),
                )
                .truncate(),
            );
        }
    }

    /// Overlay preview pane: cached, downscaled composite with cyan-tinted back.
    fn paint_overlay_preview(&mut self, ui: &mut Ui, ctx: &Context, p: &Palette, size: Vec2) {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(8), p.canvas);
        painter.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, p.line_soft),
            StrokeKind::Inside,
        );
        let Some(key) = self.two_sided.preview_key() else {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "No composites loaded",
                FontId::new(12.0, FontFamily::Proportional),
                p.text_dim,
            );
            return;
        };
        let need = self.board_scan_ui.two.as_ref().map(|(k, _)| *k) != Some(key);
        if !self.two_sided.preview_is_current() {
            if let Err(msg) = self.two_sided.ensure_preview() {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    msg,
                    FontId::new(12.0, FontFamily::Proportional),
                    p.warning,
                );
                return;
            }
        }
        if need {
            if let Some(img) = self.two_sided.cached_preview() {
                let image = ColorImage::from_rgba_unmultiplied(
                    [img.width as usize, img.height as usize],
                    &img.rgba,
                );
                let tex =
                    ctx.load_texture("om_two_overlay_preview", image, TextureOptions::LINEAR);
                self.board_scan_ui.two = Some((key, tex));
            }
        }
        let dims = self
            .two_sided
            .cached_preview()
            .map(|i| (i.width, i.height))
            .unwrap_or((1, 1));
        if let Some((_, tex)) = &self.board_scan_ui.two {
            let fit = contain_rect(rect.shrink(10.0), dims.0, dims.1);
            painter.image(
                tex.id(),
                fit,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            painter.rect_stroke(
                fit.expand(1.0),
                CornerRadius::same(2),
                Stroke::new(1.0, Color32::from_white_alpha(28)),
                StrokeKind::Outside,
            );
        }
        // Legend chips on the preview.
        paint_tag(
            &painter,
            pos2(rect.left() + 12.0, rect.top() + 10.0),
            "FRONT",
            overlay::MEASUREMENT,
            alpha(CANVAS_CHIP_BG, 230),
        );
        let back_text = format!("BACK · {:.0}%", self.two_sided.opacity * 100.0);
        let galley = painter.layout_no_wrap(
            back_text.clone(),
            FontId::new(10.0, FontFamily::Proportional),
            Color32::WHITE,
        );
        paint_tag(
            &painter,
            pos2(rect.left() + 12.0 + 64.0, rect.top() + 10.0),
            &back_text,
            overlay::MEASUREMENT,
            alpha(CANVAS_CHIP_BG, 230),
        );
        let _ = galley;
    }

    /// Raw front/back pane for manual picking with independent zoom + pan.
    /// Returns a clicked (and hole-snapped) point in full-resolution composite
    /// coordinates. Pair / hole coordinates stay in image space; only the pane
    /// view transform (zoom / pan) is applied for drawing and click mapping.
    fn paint_manual_pane(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        p: &Palette,
        side: PaneSide,
        size: Vec2,
    ) -> Option<[f64; 2]> {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(8), p.canvas);
        painter.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, p.line_soft),
            StrokeKind::Inside,
        );

        let is_front = side == PaneSide::Front;
        let pane_idx = if is_front { 0 } else { 1 };
        let gen = self.two_sided.generation;
        // Upload a downscaled texture when the composites changed.
        {
            let img = if is_front {
                self.two_sided.front.as_ref()
            } else {
                self.two_sided.back.as_ref()
            };
            let slot = if is_front {
                &mut self.board_scan_ui.front_pane
            } else {
                &mut self.board_scan_ui.back_pane
            };
            if let Some(img) = img {
                if slot.as_ref().map(|s| s.key) != Some(gen) {
                    let small = downscale_rgba(img, PANE_TEXTURE_MAX_DIM);
                    let image = ColorImage::from_rgba_unmultiplied(
                        [small.width as usize, small.height as usize],
                        &small.rgba,
                    );
                    let tex = ctx.load_texture(
                        if is_front { "om_two_front" } else { "om_two_back" },
                        image,
                        TextureOptions::LINEAR,
                    );
                    *slot = Some(TexSlot {
                        key: gen,
                        tex,
                        w: small.width,
                        h: small.height,
                    });
                }
            }
        }
        let (full_w, full_h, mut view, tex_id) = if is_front {
            let Some(img) = self.two_sided.front.as_ref() else {
                return None;
            };
            (
                img.width,
                img.height,
                self.two_sided.manual.front_view,
                self.board_scan_ui.front_pane.as_ref().map(|s| s.tex.id()),
            )
        } else {
            let Some(img) = self.two_sided.back.as_ref() else {
                return None;
            };
            (
                img.width,
                img.height,
                self.two_sided.manual.back_view,
                self.board_scan_ui.back_pane.as_ref().map(|s| s.tex.id()),
            )
        };

        let area = [rect.min.x, rect.min.y, rect.width(), rect.height()];
        let mut view_changed = false;
        let mut t = pane_transform(area, full_w, full_h, &view);

        // ---- Wheel: zoom toward the cursor --------------------------------
        if resp.hovered() {
            let (scroll, pointer) = ui.input(|i| (i.smooth_scroll_delta.y, i.pointer.hover_pos()));
            if scroll.abs() > 0.01 {
                let cursor = pointer.unwrap_or(rect.center());
                let cursor = [
                    cursor.x.clamp(rect.left(), rect.right()),
                    cursor.y.clamp(rect.top(), rect.bottom()),
                ];
                let factor = (scroll * 0.0022).exp();
                let next = pane_zoom_about(area, full_w, full_h, &view, cursor, factor);
                if next != view {
                    view = next;
                    view_changed = true;
                    t = pane_transform(area, full_w, full_h, &view);
                }
            }
        }
        // ---- Primary drag: pan --------------------------------------------
        if resp.dragged_by(egui::PointerButton::Primary) {
            let d = resp.drag_delta();
            if d != Vec2::ZERO {
                let next = pane_pan_by(area, full_w, full_h, &view, [d.x, d.y]);
                if next != view {
                    view = next;
                    view_changed = true;
                    t = pane_transform(area, full_w, full_h, &view);
                }
            }
        }
        // ---- Double-click or F while hovering: fit ------------------------
        let key_f = ui.input(|i| i.key_pressed(egui::Key::F));
        if resp.double_clicked() || (resp.hovered() && key_f) {
            let next = PaneView::fit();
            if next != view {
                view = next;
                view_changed = true;
                t = pane_transform(area, full_w, full_h, &view);
            }
        }

        // ---- Zoom controls (bottom-right of the pane) ---------------------
        let ctl_h = 22.0;
        let ctl_y = rect.bottom() - 8.0 - ctl_h;
        let ctl_right = rect.right() - 8.0;
        let fit_ctl = Rect::from_min_size(pos2(ctl_right - 32.0, ctl_y), vec2(32.0, ctl_h));
        let plus_ctl = Rect::from_min_size(pos2(fit_ctl.left() - 4.0 - 22.0, ctl_y), vec2(22.0, ctl_h));
        let pct_ctl =
            Rect::from_min_size(pos2(plus_ctl.left() - 4.0 - 50.0, ctl_y), vec2(50.0, ctl_h));
        let minus_ctl =
            Rect::from_min_size(pos2(pct_ctl.left() - 4.0 - 22.0, ctl_y), vec2(22.0, ctl_h));
        let minus_resp = ui.interact(
            minus_ctl,
            ui.scope_id().with(("om_pane_zoom_out", pane_idx)),
            Sense::click(),
        );
        let plus_resp = ui.interact(
            plus_ctl,
            ui.scope_id().with(("om_pane_zoom_in", pane_idx)),
            Sense::click(),
        );
        let fit_resp = ui.interact(
            fit_ctl,
            ui.scope_id().with(("om_pane_zoom_fit", pane_idx)),
            Sense::click(),
        );
        let centre = [rect.center().x, rect.center().y];
        if minus_resp.clicked() {
            view = pane_zoom_about(area, full_w, full_h, &view, centre, 0.8);
            view_changed = true;
            t = pane_transform(area, full_w, full_h, &view);
        }
        if plus_resp.clicked() {
            view = pane_zoom_about(area, full_w, full_h, &view, centre, 1.25);
            view_changed = true;
            t = pane_transform(area, full_w, full_h, &view);
        }
        if fit_resp.clicked() {
            view.reset_fit();
            view_changed = true;
            t = pane_transform(area, full_w, full_h, &view);
        }
        let controls_zone = minus_ctl.union(fit_ctl).expand(3.0);

        // ---- Pick click: press moved < 4 px and released on the pane ------
        let mut pick: Option<[f64; 2]> = None;
        let pointer_pos = resp.interact_pointer_pos();
        let primary_down = ui.input(|i| i.pointer.primary_down());
        if resp.is_pointer_button_down_on()
            && self.board_scan_ui.manual_press[pane_idx].is_none()
        {
            if let Some(pos) = pointer_pos {
                self.board_scan_ui.manual_press[pane_idx] = Some(pos);
            }
        }
        let press_origin = self.board_scan_ui.manual_press[pane_idx];
        if resp.clicked() {
            if let (Some(origin), Some(pos)) = (press_origin, pointer_pos) {
                let is_click = is_pick_click(
                    [origin.x, origin.y],
                    [pos.x, pos.y],
                    PANE_CLICK_SLOP_PX,
                );
                if is_click
                    && !resp.double_clicked()
                    && rect.contains(pos)
                    && !controls_zone.contains(pos)
                {
                    let raw = pane_screen_to_image(&t, [pos.x, pos.y]);
                    // Accept only points on the image (±2 logical px).
                    let tol_img = 2.0 / t.scale.max(1e-4) as f64;
                    if raw[0] >= -tol_img
                        && raw[1] >= -tol_img
                        && raw[0] <= full_w as f64 + tol_img
                        && raw[1] <= full_h as f64 + tol_img
                    {
                        let raw = [
                            raw[0].clamp(0.0, full_w as f64),
                            raw[1].clamp(0.0, full_h as f64),
                        ];
                        let holes = if is_front {
                            &self.two_sided.manual.front_holes
                        } else {
                            &self.two_sided.manual.back_holes
                        };
                        // Snap within ~12 screen px: zooming in makes the
                        // tolerance smaller in image pixels -> precise picks.
                        let max_dist_img = pane_snap_tolerance_img(t.scale);
                        pick = Some(ManualPickState::snap_hole(holes, raw, max_dist_img));
                    }
                }
            }
            self.board_scan_ui.manual_press[pane_idx] = None;
        } else if !primary_down {
            self.board_scan_ui.manual_press[pane_idx] = None;
        }
        if view_changed {
            if is_front {
                self.two_sided.manual.front_view = view;
            } else {
                self.two_sided.manual.back_view = view;
            }
        }

        // ---- Image ---------------------------------------------------------
        if let Some(id) = tex_id {
            let img_rect = Rect::from_min_size(
                pos2(t.origin[0], t.origin[1]),
                vec2(full_w as f32 * t.scale, full_h as f32 * t.scale),
            );
            painter.image(
                id,
                img_rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            painter.rect_stroke(
                img_rect.expand(1.0),
                CornerRadius::same(2),
                Stroke::new(1.0, alpha(overlay::MEASUREMENT, 70)),
                StrokeKind::Outside,
            );
        }

        let holes: &[om_align::DetectedHole] = if is_front {
            &self.two_sided.manual.front_holes
        } else {
            &self.two_sided.manual.back_holes
        };
        // Detected holes: cyan rings scaled with the zoom (min 3.5 px).
        for h in holes {
            let sp = pane_image_to_screen(&t, h.position);
            let sp = pos2(sp[0], sp[1]);
            if !rect.expand(2.0).contains(sp) {
                continue;
            }
            let r = (h.radius as f32 * t.scale).clamp(3.5, 22.0);
            painter.circle_stroke(sp, r, Stroke::new(1.2, alpha(overlay::MEASUREMENT, 185)));
        }

        // Completed pairs, numbered 1..n on both panes.
        let (pts, marker_color) = if is_front {
            (&self.two_sided.manual.front_pts, p.accent)
        } else {
            (&self.two_sided.manual.back_pts, overlay::MEASUREMENT)
        };
        for (i, pt) in pts.iter().enumerate() {
            let sp = pane_image_to_screen(&t, *pt);
            let sp = pos2(sp[0], sp[1]);
            if !rect.expand(14.0).contains(sp) {
                continue;
            }
            painter.circle_filled(sp, 10.0, alpha(CANVAS_CHIP_BG, 235));
            painter.circle_stroke(sp, 10.0, Stroke::new(1.6, marker_color));
            painter.text(
                sp,
                Align2::CENTER_CENTER,
                format!("{}", i + 1),
                FontId::new(10.0, FontFamily::Monospace),
                marker_color,
            );
        }
        // Pending click: lime ring + crosshair.
        let pending = if is_front {
            self.two_sided.manual.pending_front
        } else {
            self.two_sided.manual.pending_back
        };
        if let Some(pt) = pending {
            let sp = pane_image_to_screen(&t, pt);
            let sp = pos2(sp[0], sp[1]);
            if rect.expand(20.0).contains(sp) {
                painter.circle_stroke(sp, 10.0, Stroke::new(2.2, p.accent));
                painter.line_segment(
                    [pos2(sp.x - 15.0, sp.y), pos2(sp.x + 15.0, sp.y)],
                    Stroke::new(1.2, alpha(p.accent, 200)),
                );
                painter.line_segment(
                    [pos2(sp.x, sp.y - 15.0), pos2(sp.x, sp.y + 15.0)],
                    Stroke::new(1.2, alpha(p.accent, 200)),
                );
            }
        }

        // Pane caption + zoom controls.
        let title = if is_front { "FRONT" } else { "BACK" };
        paint_tag(
            &painter,
            pos2(rect.left() + 10.0, rect.top() + 8.0),
            &format!("{title} · {} holes", holes.len()),
            if is_front { p.accent } else { overlay::MEASUREMENT },
            alpha(CANVAS_CHIP_BG, 230),
        );
        let ctl_fg = Color32::from_rgb(0xEC, 0xEE, 0xF0);
        let paint_ctl = |r: Rect, text: &str, hovered: bool, active: bool| {
            let bg = if active {
                p.accent
            } else {
                alpha(CANVAS_CHIP_BG, if hovered { 245 } else { 215 })
            };
            painter.rect_filled(r, CornerRadius::same(5), bg);
            painter.rect_stroke(
                r,
                CornerRadius::same(5),
                Stroke::new(
                    1.0,
                    if active {
                        p.accent
                    } else {
                        Color32::from_white_alpha(if hovered { 52 } else { 28 })
                    },
                ),
                StrokeKind::Inside,
            );
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                text,
                FontId::new(10.0, FontFamily::Monospace),
                if active { p.accent_ink } else { ctl_fg },
            );
        };
        let pct_text = format!("{:.0}%", view.effective_zoom() * 100.0);
        paint_ctl(minus_ctl, "−", minus_resp.hovered(), false);
        paint_ctl(pct_ctl, &pct_text, false, false);
        paint_ctl(plus_ctl, "+", plus_resp.hovered(), false);
        paint_ctl(fit_ctl, "Fit", fit_resp.hovered(), view.fit);

        // Cursor feedback.
        if resp.dragged() {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if resp.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        pick
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaneSide {
    Front,
    Back,
}
