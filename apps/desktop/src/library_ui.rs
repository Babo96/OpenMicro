//! Library UI: left context panel, central gallery, board & image viewers and
//! the "New board from images" pairing dialog.
//!
//! Painting only — the state lives in `library.rs` (and `board_scan.rs` for the
//! two-sided alignment window).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, ColorImage, ComboBox, Context, CornerRadius,
    CursorIcon, FontFamily, FontId, Frame, Layout, Margin, Painter, PointerButton, Pos2, Rect,
    Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui,
    Vec2,
};

use crate::app::{OpenMicroApp, RailTab, Workspace};
use crate::board_scan::BoardSide;
use crate::icons::{self, Icon};
use crate::library::{
    format_bytes, pretty_stamp, stamp_from_system_time, BoardSideView, GalleryEntry, LibraryFilter,
    LibraryViewer, OverlayKey, ThumbnailLoader,
};
use crate::still_marking::{StillMarkup, StillTransform};
use crate::still_marking_ui;
use crate::theme::{self, alpha, Palette};
use crate::widgets::{self, ToastKind};

const CARD_TARGET_W: f32 = 234.0;
const CARD_GAP: f32 = 14.0;
/// Thumbnail aspect (height / width) inside a card: 16:10.
const THUMB_ASPECT: f32 = 0.625;
const CHIP_BG: Color32 = Color32::from_rgb(0x15, 0x17, 0x1A);

// ---------------------------------------------------------------------------
// Texture cache (GPU handles, not testable state)
// ---------------------------------------------------------------------------

/// Cached textures owned by the library UI.
#[derive(Default)]
pub struct LibraryUi {
    board_front: Option<(u64, u64, TextureHandle)>,
    board_back: Option<(u64, u64, TextureHandle)>,
    board_overlay: Option<(u64, OverlayKey, TextureHandle)>,
    image: Option<(u64, u64, TextureHandle)>,
    thumbs: HashMap<PathBuf, TextureHandle>,
}

impl LibraryUi {
    fn prune_thumbs(&mut self, thumbs: &ThumbnailLoader) {
        self.thumbs.retain(|p, _| thumbs.is_loaded(p));
    }

    /// Drop cached thumbnail textures (e.g. after the library root changed).
    pub fn clear_thumbnails(&mut self) {
        self.thumbs.clear();
    }
}

// ---------------------------------------------------------------------------
// Small shared painted helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BtnKind {
    Accent,
    Normal,
}

/// Library button: pill-ish rounded rect with optional icon, accent or normal
/// fill, disabled state. `width <= 0` uses the natural label width.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lib_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Option<Icon>,
    label: &str,
    kind: BtnKind,
    enabled: bool,
    height: f32,
    width: f32,
) -> Response {
    let font = FontId::new(12.0, FontFamily::Proportional);
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), p.text)
        .size()
        .x;
    let icon_w = if icon.is_some() { 19.0 } else { 0.0 };
    let natural = text_w + icon_w + 22.0;
    let width = if width <= 0.0 { natural } else { width };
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
    let radius = CornerRadius::same((height * 0.22).clamp(4.0, 7.0) as u8);
    painter.rect_filled(rect, radius, bg);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
    let content_w = icon_w + text_w;
    let x0 = rect.center().x - content_w * 0.5;
    if let Some(icon) = icon {
        let icon_rect = Rect::from_center_size(pos2(x0 + 6.5, rect.center().y), Vec2::splat(14.0));
        icons::paint(painter, icon_rect, icon, icon_color, 1.5);
    }
    painter.text(
        pos2(x0 + icon_w, rect.center().y - 0.5),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    resp
}

fn filter_chip(ui: &mut Ui, p: &Palette, label: &str, active: bool) -> Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::new(11.5, FontFamily::Proportional),
        p.text,
    );
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 22.0, 24.0), Sense::click());
    let hovered = resp.hovered();
    let (bg, border, fg) = if active {
        (p.accent, p.accent, p.accent_ink)
    } else if hovered {
        (p.hover, p.text_faint, p.text)
    } else {
        (p.raised, p.line, p.text_dim)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(12), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(12),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::new(11.5, FontFamily::Proportional),
        fg,
    );
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

/// Truncate `text` with an ellipsis so it fits `max_w` in `font`.
fn truncate_text(painter: &Painter, text: &str, font: FontId, max_w: f32) -> String {
    if max_w <= 4.0 {
        return String::new();
    }
    let full = painter.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE);
    if full.size().x <= max_w {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let candidate: String = chars[..mid].iter().collect::<String>() + "…";
        let w = painter
            .layout_no_wrap(candidate, font.clone(), Color32::WHITE)
            .size()
            .x;
        if w <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        "…".to_string()
    } else {
        chars[..lo].iter().collect::<String>() + "…"
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Safe file-name fragment for exported marking CSVs.
fn sanitize_export_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "marks".to_string()
    } else {
        trimmed.to_string()
    }
}

fn short_date(stamp: &str) -> String {
    // "YYYY-MM-DD HH:MM" from "YYYYMMDD_HHMMSS".
    let pretty = pretty_stamp(stamp);
    pretty.trim_end_matches(" UTC").trim().to_string()
}

// ---------------------------------------------------------------------------
// Zoom / pan image canvas
// ---------------------------------------------------------------------------

struct CanvasZoom<'a> {
    zoom: &'a mut f32,
    pan_x: &'a mut f32,
    pan_y: &'a mut f32,
    fit: &'a mut bool,
}

/// Markup state passed into the canvas so interactions and annotations are
/// handled in the same transform as the image painting.
struct CanvasMarkup<'a> {
    markup: &'a mut StillMarkup,
    full_dims: [u32; 2],
    /// Preview RGBA pixels (preview dims = `view_canvas` img_w/img_h) for
    /// Auto trace detection.
    pixels: Option<&'a [u8]>,
}

/// Paint `tex` inside `rect` with fit / wheel-zoom-toward-cursor / drag pan +
/// floating − / % / + / Fit controls. When `markup` is present it also routes
/// canvas pointer input to the annotation state, paints annotations/pending
/// gestures above the image and keeps primary drags for drawing tools (pan stays
/// on middle drag / Select).
#[allow(clippy::too_many_arguments)]
fn view_canvas(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    tex: Option<&TextureHandle>,
    img_w: u32,
    img_h: u32,
    view: &mut CanvasZoom<'_>,
    id_salt: &str,
    mut markup: Option<CanvasMarkup<'_>>,
) {
    let ctx = ui.ctx().clone();
    let ppp = ctx.pixels_per_point().max(0.5);
    let resp = ui.interact(
        rect,
        ui.scope_id().with(("om_lib_canvas", id_salt)),
        Sense::click_and_drag(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(8), p.canvas);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, p.line_soft),
        StrokeKind::Inside,
    );

    let iw = img_w.max(1) as f32;
    let ih = img_h.max(1) as f32;
    let pad = 14.0;
    let fit_zoom = ((rect.width() - pad * 2.0).max(20.0) / iw)
        .min((rect.height() - pad * 2.0).max(20.0) / ih)
        .max(0.0005)
        .min(40.0);
    if *view.fit {
        *view.zoom = fit_zoom;
        *view.pan_x = 0.0;
        *view.pan_y = 0.0;
    }

    // Wheel zoom toward the pointer.
    if resp.hovered() {
        let (scroll, pointer) = ui.input(|i| (i.smooth_scroll_delta.y, i.pointer.hover_pos()));
        if scroll.abs() > 0.01 {
            let anchor = pointer.unwrap_or(rect.center());
            let old = *view.zoom;
            let new = (old * (scroll * 0.0022).exp()).clamp(fit_zoom * 0.25, 40.0);
            if (new - old).abs() > 1e-6 {
                let c = rect.center();
                let ratio = new / old;
                *view.pan_x = (anchor.x - c.x) - ((anchor.x - c.x) - *view.pan_x) * ratio;
                *view.pan_y = (anchor.y - c.y) - ((anchor.y - c.y) - *view.pan_y) * ratio;
                *view.zoom = new;
                *view.fit = false;
            }
        }
    }

    // Floating zoom control geometry (also blocked from markup clicks).
    let h = 24.0;
    let y = rect.bottom() - 10.0 - h;
    let right = rect.right() - 10.0;
    let fit_rect = Rect::from_min_size(pos2(right - 36.0, y), vec2(36.0, h));
    let plus_rect = Rect::from_min_size(pos2(fit_rect.left() - 4.0 - 24.0, y), vec2(24.0, h));
    let pct_rect = Rect::from_min_size(pos2(plus_rect.left() - 4.0 - 50.0, y), vec2(50.0, h));
    let minus_rect = Rect::from_min_size(pos2(pct_rect.left() - 4.0 - 24.0, y), vec2(24.0, h));
    let zoom_cluster = Rect::from_min_max(
        pos2(minus_rect.left(), y),
        pos2(fit_rect.right(), y + h),
    );

    let preview_dims = [img_w.max(1), img_h.max(1)];
    let full_dims = markup
        .as_ref()
        .map(|m| m.full_dims)
        .unwrap_or(preview_dims);
    let make_tr = |zoom: f32, pan_x: f32, pan_y: f32| {
        StillTransform::new(
            rect,
            vec2(pan_x, pan_y),
            preview_dims,
            full_dims,
            zoom,
        )
    };

    // ---- Markup input (before pan so draw drags are not eaten) ------------
    let pointer = ctx.input(|i| i.pointer.hover_pos());
    let mut blocks = vec![zoom_cluster.expand(3.0)];
    if let Some(cm) = markup.as_ref() {
        blocks.extend(still_marking_ui::overlay_blocks(rect, cm.markup));
    }
    let tr_in = make_tr(*view.zoom, *view.pan_x, *view.pan_y);
    let consumed = if let Some(cm) = markup.as_mut() {
        still_marking_ui::canvas_input(&resp, pointer, &tr_in, cm.markup, &blocks, cm.pixels)
    } else {
        still_marking_ui::StillInput::default()
    };
    let over_ui = pointer
        .map(|p| blocks.iter().any(|r| r.contains(p)))
        .unwrap_or(false);

    // Pan: middle drag always; primary drag only in Select (and not consumed).
    let primary_pans = markup
        .as_ref()
        .map(|cm| cm.markup.tool == crate::marking::Tool::Select)
        .unwrap_or(true);
    let pan_drag = resp.dragged_by(PointerButton::Middle)
        || (resp.dragged_by(PointerButton::Primary)
            && !consumed.drag_consumed
            && primary_pans
            && !over_ui);
    if pan_drag {
        let d = resp.drag_delta();
        if d != Vec2::ZERO {
            *view.pan_x += d.x;
            *view.pan_y += d.y;
            *view.fit = false;
        }
    }
    if resp.double_clicked() && !consumed.double_click_consumed {
        *view.fit = true;
    }
    if resp.hovered() {
        let drawing = markup
            .as_ref()
            .map(|cm| cm.markup.tool != crate::marking::Tool::Select)
            .unwrap_or(false);
        let icon = if drawing {
            CursorIcon::Crosshair
        } else if resp.dragged() {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        };
        ctx.set_cursor_icon(icon);
    }

    // ---- Final transform for painting -------------------------------------
    let tr = make_tr(*view.zoom, *view.pan_x, *view.pan_y);

    // Image (or placeholder).
    if let Some(tex) = tex {
        let img_rect = tr.img_rect();
        painter.image(
            tex.id(),
            img_rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        painter.rect_stroke(
            img_rect.expand(1.0),
            CornerRadius::same(2),
            Stroke::new(1.0, Color32::from_white_alpha(26)),
            StrokeKind::Outside,
        );
    } else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "Image not available",
            FontId::new(12.5, FontFamily::Proportional),
            p.text_dim,
        );
    }

    // Annotations + in-progress gesture above the still image.
    if let Some(cm) = markup.as_mut() {
        still_marking_ui::paint_annotations(&painter, &tr, cm.markup);
        let ptr_in = pointer.filter(|p| tr.img_rect().contains(*p));
        let shift = ui.input(|i| i.modifiers.shift);
        still_marking_ui::paint_pending(&painter, &tr, cm.markup, ptr_in, shift);
    }

    // Floating zoom controls, bottom-right of the canvas.
    let minus_resp = ui.interact(
        minus_rect,
        ui.scope_id().with(("om_lib_zoom_out", id_salt)),
        Sense::click(),
    );
    let pct_resp = ui.interact(
        pct_rect,
        ui.scope_id().with(("om_lib_zoom_100", id_salt)),
        Sense::click(),
    );
    let plus_resp = ui.interact(
        plus_rect,
        ui.scope_id().with(("om_lib_zoom_in", id_salt)),
        Sense::click(),
    );
    let fit_resp = ui.interact(
        fit_rect,
        ui.scope_id().with(("om_lib_zoom_fit", id_salt)),
        Sense::click(),
    );

    let ctl_fg = Color32::from_rgb(0xEC, 0xEE, 0xF0);
    let paint_ctl = |r: Rect, text: &str, hovered: bool, active: bool| {
        let bg = if active {
            p.accent
        } else {
            alpha(CHIP_BG, if hovered { 245 } else { 212 })
        };
        painter.rect_filled(r, CornerRadius::same(6), bg);
        painter.rect_stroke(
            r,
            CornerRadius::same(6),
            Stroke::new(
                1.0,
                if active {
                    p.accent
                } else {
                    Color32::from_white_alpha(if hovered { 52 } else { 26 })
                },
            ),
            StrokeKind::Inside,
        );
        painter.text(
            r.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::new(10.5, FontFamily::Monospace),
            if active { p.accent_ink } else { ctl_fg },
        );
    };
    paint_ctl(minus_rect, "−", minus_resp.hovered(), false);
    paint_ctl(
        pct_rect,
        &format!("{:.0}%", *view.zoom * ppp * 100.0),
        pct_resp.hovered(),
        false,
    );
    paint_ctl(plus_rect, "+", plus_resp.hovered(), false);
    paint_ctl(fit_rect, "Fit", fit_resp.hovered(), *view.fit);

    let zoom_about_center = |view: &mut CanvasZoom<'_>, factor: f32| {
        let old = *view.zoom;
        let new = (old * factor).clamp(fit_zoom * 0.25, 40.0);
        if (new - old).abs() > 1e-6 {
            let ratio = new / old;
            *view.pan_x *= ratio;
            *view.pan_y *= ratio;
            *view.zoom = new;
            *view.fit = false;
        }
    };
    if minus_resp.clicked() {
        zoom_about_center(view, 0.8);
    }
    if plus_resp.clicked() {
        zoom_about_center(view, 1.25);
    }
    if pct_resp.clicked() {
        *view.zoom = (1.0 / ppp).clamp(fit_zoom * 0.25, 40.0);
        *view.pan_x = 0.0;
        *view.pan_y = 0.0;
        *view.fit = false;
    }
    if fit_resp.clicked() {
        *view.fit = true;
    }
}

/// Allocate `size`, paint the dark canvas background and a centred message.
/// Optionally draws a primary action button; returns `true` when clicked.
fn canvas_message(
    ui: &mut Ui,
    p: &Palette,
    size: Vec2,
    title: &str,
    sub: &str,
    action: Option<&str>,
    spinner: bool,
) -> bool {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(8), p.canvas);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, p.line_soft),
        StrokeKind::Inside,
    );
    let c = rect.center();
    if spinner {
        let t = ui.input(|i| i.time) as f32;
        let r = 11.0;
        let start = t * 4.0;
        let pts: Vec<Pos2> = (0..24)
            .map(|i| {
                let a = start + i as f32 / 24.0 * std::f32::consts::TAU;
                pos2(c.x + a.cos() * r, c.y - 16.0 + a.sin() * r)
            })
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(2.0, p.accent)));
        painter.text(
            pos2(c.x, c.y + 10.0),
            Align2::CENTER_CENTER,
            title,
            FontId::new(13.0, FontFamily::Proportional),
            p.text_dim,
        );
        if !sub.is_empty() {
            painter.text(
                pos2(c.x, c.y + 30.0),
                Align2::CENTER_CENTER,
                sub,
                FontId::new(11.0, FontFamily::Proportional),
                p.text_faint,
            );
        }
        return false;
    }
    let title_y = if sub.is_empty() && action.is_none() {
        c.y
    } else {
        c.y - 18.0
    };
    painter.text(
        pos2(c.x, title_y),
        Align2::CENTER_CENTER,
        title,
        FontId::new(14.0, FontFamily::Proportional),
        p.text_dim,
    );
    if !sub.is_empty() {
        let galley = painter.layout(
            sub.to_owned(),
            FontId::new(11.5, FontFamily::Proportional),
            p.text_faint,
            rect.width() - 48.0,
        );
        let sub_rect = Rect::from_center_size(
            pos2(c.x, title_y + 12.0 + galley.size().y * 0.5),
            galley.size(),
        );
        painter.galley(sub_rect.min, galley, p.text_faint);
    }
    if let Some(label) = action {
        let btn_rect = Rect::from_center_size(pos2(c.x, title_y + 64.0), vec2(168.0, 30.0));
        let resp = ui.put(
            btn_rect,
            Button::new(RichText::new(label).size(12.0).strong().color(p.accent_ink))
                .fill(p.accent)
                .stroke(Stroke::new(1.0, p.accent))
                .corner_radius(6),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        return resp.clicked();
    }
    false
}

// ---------------------------------------------------------------------------
// Library panel (left) + inspector (right)
// ---------------------------------------------------------------------------

impl OpenMicroApp {
    /// `true` while the central area shows the Library instead of the canvas.
    pub fn library_active(&self) -> bool {
        self.workspace == Workspace::Live && self.rail_tab == RailTab::Library && !self.is_solder()
    }

    fn refresh_library(&mut self) {
        self.library.refresh();
        self.library_ui.prune_thumbs(&self.library.thumbs);
    }

    /// Drain a pending Auto trace notice from a still markup into a toast.
    fn drain_auto_trace_toast(&mut self, markup: &mut StillMarkup) {
        if let Some(n) = markup.take_auto_trace_notice() {
            let kind = if n.success {
                ToastKind::Success
            } else {
                ToastKind::Warning
            };
            self.toast(kind, n.title, Some(n.detail));
        }
    }

    /// Save-As export of a still viewer's markings log via rfd + toast.
    fn export_still_markings_csv(&mut self, default_name: &str, csv: &str) {
        let dir = self.library.root.clone();
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export markings CSV")
            .set_directory(&dir)
            .set_file_name(default_name)
            .add_filter("CSV", &["csv"])
            .save_file()
        else {
            return;
        };
        let rows = csv.lines().count().saturating_sub(1);
        match std::fs::write(&path, csv) {
            Ok(()) => self.toast(
                ToastKind::Success,
                format!(
                    "Exported {rows} mark{}",
                    if rows == 1 { "" } else { "s" }
                ),
                Some(path.display().to_string()),
            ),
            Err(e) => self.toast(ToastKind::Error, "CSV export failed", Some(e.to_string())),
        }
    }

    /// Left context panel for the Library rail tab (and Analysis workspace).
    pub fn ui_library_panel(&mut self, ui: &mut Ui) {
        let p = self.palette();
        self.library.maybe_refresh();
        ui.add_space(4.0);

        // ---- Root + refresh card ------------------------------------------
        let root = self.library.root.clone();
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("LIBRARY ROOT")
                        .size(10.0)
                        .strong()
                        .color(p.text_faint),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if lib_button(
                        ui,
                        &p,
                        Some(Icon::Reset),
                        "Refresh",
                        BtnKind::Normal,
                        true,
                        24.0,
                        0.0,
                    )
                    .on_hover_text("Re-scan the library folder")
                    .clicked()
                    {
                        self.refresh_library();
                    }
                });
            });
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(root.display().to_string())
                        .size(10.5)
                        .monospace()
                        .color(p.text_dim),
                )
                .truncate(),
            )
            .on_hover_text(root.display().to_string());
        });

        // ---- Counts --------------------------------------------------------
        let (nb, ni, nv) = self.library.index.counts();
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
            theme::chip(ui, &format!("{nb} board{}", plural(nb)), p.text, p.raised)
                .on_hover_text("Saved boards (front/back scans, optional alignment)");
            theme::chip(
                ui,
                &format!("{ni} image{}", plural(ni)),
                p.text_dim,
                p.raised,
            )
            .on_hover_text("Snaps and other images (board side images are listed under Boards)");
            theme::chip(
                ui,
                &format!("{nv} video{}", plural(nv)),
                p.text_dim,
                p.raised,
            )
            .on_hover_text("Recordings in recordings/");
        });

        // ---- Filter chips --------------------------------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Show");
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for (filter, label) in LibraryFilter::ALL {
                let active = self.library.filter == filter;
                if filter_chip(ui, &p, label, active).clicked() {
                    self.library.filter = filter;
                    if !self.library.is_gallery() {
                        self.library.back_to_gallery();
                    }
                }
            }
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new("The gallery on the right shows the selected filter.")
                .size(10.5)
                .color(p.text_faint),
        );

        // ---- Actions -------------------------------------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Boards");
        ui.add_space(2.0);
        if lib_button(
            ui,
            &p,
            Some(Icon::Plus),
            "New board from images…",
            BtnKind::Accent,
            true,
            32.0,
            ui.available_width(),
        )
        .on_hover_text("Pair two existing images as the front and back of a board")
        .clicked()
        {
            self.library.open_pairing();
        }
        if ni == 0 {
            ui.add_space(3.0);
            ui.label(
                RichText::new("No images yet — snap a few frames first (F8).")
                    .size(10.5)
                    .color(p.text_faint),
            );
        }
        if !self.library.is_gallery() {
            ui.add_space(6.0);
            if lib_button(
                ui,
                &p,
                None,
                "← Back to gallery",
                BtnKind::Normal,
                true,
                28.0,
                ui.available_width(),
            )
            .clicked()
            {
                self.library.back_to_gallery();
            }
        }

        // ---- Hint ----------------------------------------------------------
        ui.add_space(12.0);
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Snaps, board scans and recordings in the library folder appear here.",
                )
                .size(10.5)
                .color(p.text_faint),
            )
            .wrap(),
        );
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                RichText::new("Board Scan: finish each side to add it to a board; align front ↔ back from the board viewer.")
                    .size(10.5)
                    .color(p.text_faint),
            )
            .wrap(),
        );
    }

    /// Right inspector content while the Library is the active central view.
    pub fn ui_library_inspector(&mut self, ui: &mut Ui) {
        let p = self.palette();
        ui.add_space(4.0);
        match &self.library.viewer {
            LibraryViewer::Gallery => {
                let (nb, ni, nv) = self.library.index.counts();
                theme::section_label(ui, &p, "Library");
                ui.add_space(4.0);
                theme::card(&p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    crate::controls_panel::kv_row(ui, &p, "Boards", &nb.to_string());
                    crate::controls_panel::kv_row(ui, &p, "Images", &ni.to_string());
                    crate::controls_panel::kv_row(ui, &p, "Videos", &nv.to_string());
                    crate::controls_panel::kv_row(ui, &p, "Filter", self.library.filter.label());
                });
                ui.add_space(10.0);
                theme::section_label(ui, &p, "Tips");
                ui.add_space(3.0);
                for line in [
                    "Click a card to open it.",
                    "Board cards open the Front / Back / Aligned viewer.",
                    "Pair existing images into a board with “New board from images…”.",
                    "Esc returns to the gallery.",
                    "F7 starts a Board Scan from here.",
                ] {
                    ui.label(
                        RichText::new(format!("· {line}"))
                            .size(11.0)
                            .color(p.text_dim),
                    );
                    ui.add_space(2.0);
                }
                ui.add_space(10.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(self.library.root.display().to_string())
                            .size(10.5)
                            .monospace()
                            .color(p.text_faint),
                    )
                    .truncate(),
                )
                .on_hover_text(self.library.root.display().to_string());
            }
            LibraryViewer::Board(v) => {
                theme::section_label(ui, &p, "Board");
                ui.add_space(4.0);
                theme::card(&p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    crate::controls_panel::kv_row(ui, &p, "Name", &v.record.name);
                    crate::controls_panel::kv_row(ui, &p, "Sides", v.record.sides_label());
                    if let Some(f) = &v.record.front {
                        crate::controls_panel::kv_row(
                            ui,
                            &p,
                            "Front",
                            &format!("{}×{}", f.width, f.height),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("  {}", file_name_of(Path::new(&f.path))))
                                    .size(10.0)
                                    .monospace()
                                    .color(p.text_faint),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&f.path);
                    }
                    if let Some(b) = &v.record.back {
                        crate::controls_panel::kv_row(
                            ui,
                            &p,
                            "Back",
                            &format!("{}×{}", b.width, b.height),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("  {}", file_name_of(Path::new(&b.path))))
                                    .size(10.0)
                                    .monospace()
                                    .color(p.text_faint),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&b.path);
                    }
                });
                ui.add_space(10.0);
                theme::section_label(ui, &p, "Alignment");
                ui.add_space(4.0);
                theme::card(&p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    match &v.record.alignment {
                        Some(a) => {
                            ui.label(RichText::new(a.chip_text()).size(12.0).strong().color(p.success));
                            ui.add_space(4.0);
                            crate::controls_panel::kv_row(ui, &p, "Inliers", &a.inliers.to_string());
                            crate::controls_panel::kv_row(
                                ui,
                                &p,
                                "RMS residual",
                                &format!("{:.2} px", a.residual_rms_px),
                            );
                            crate::controls_panel::kv_row(
                                ui,
                                &p,
                                "Rotation",
                                &format!("{:.1}°", a.rotation_deg),
                            );
                            crate::controls_panel::kv_row(ui, &p, "Scale", &format!("×{:.3}", a.scale));
                            crate::controls_panel::kv_row(ui, &p, "Mirrored", if a.mirrored { "yes" } else { "no" });
                            if !a.saved_utc.is_empty() {
                                crate::controls_panel::kv_row(ui, &p, "Saved", &short_date(&a.saved_utc));
                            }
                            if let Some(note) = a.notes.first() {
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(note).size(10.5).color(p.text_faint),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(a.notes.join("\n"));
                            }
                        }
                        None => {
                            ui.label(
                                RichText::new("Not aligned yet.")
                                    .size(11.5)
                                    .color(p.text_dim),
                            );
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(if v.record.has_both_sides() {
                                    "Use “Align sides…” above the canvas to register the back side to the front."
                                } else {
                                    "Both a front and a back image are needed for alignment."
                                })
                                .size(10.5)
                                .color(p.text_faint),
                            );
                        }
                    }
                });
                if v.record.aligned_back_png.is_some() || v.record.overlay_png.is_some() {
                    ui.add_space(10.0);
                    theme::section_label(ui, &p, "Exports");
                    ui.add_space(4.0);
                    theme::card(&p).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if let Some(path) = &v.record.aligned_back_png {
                            crate::controls_panel::kv_row(
                                ui,
                                &p,
                                "Aligned back",
                                &file_name_of(Path::new(path)),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("  {path}"))
                                        .size(10.0)
                                        .monospace()
                                        .color(p.text_faint),
                                )
                                .truncate(),
                            )
                            .on_hover_text(path);
                        }
                        if let Some(path) = &v.record.overlay_png {
                            crate::controls_panel::kv_row(
                                ui,
                                &p,
                                "Overlay",
                                &file_name_of(Path::new(path)),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("  {path}"))
                                        .size(10.0)
                                        .monospace()
                                        .color(p.text_faint),
                                )
                                .truncate(),
                            )
                            .on_hover_text(path);
                        }
                    });
                }
            }
            LibraryViewer::Image(v) => {
                theme::section_label(ui, &p, "Image");
                ui.add_space(4.0);
                theme::card(&p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(file_name_of(&v.path))
                            .size(12.0)
                            .strong()
                            .color(p.text),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(v.path.to_string_lossy())
                                .size(10.0)
                                .monospace()
                                .color(p.text_faint),
                        )
                        .truncate(),
                    )
                    .on_hover_text(v.path.to_string_lossy());
                    ui.add_space(4.0);
                    if let (Some(w), Some(h)) = (v.meta.width, v.meta.height) {
                        crate::controls_panel::kv_row(ui, &p, "Dimensions", &format!("{w}×{h}"));
                    }
                    crate::controls_panel::kv_row(ui, &p, "Size", &format_bytes(v.meta.size_bytes));
                    let stamp = stamp_from_system_time(v.meta.modified);
                    if !stamp.is_empty() {
                        crate::controls_panel::kv_row(ui, &p, "Modified", &short_date(&stamp));
                    }
                    if let Some(pv) = &v.preview {
                        crate::controls_panel::kv_row(
                            ui,
                            &p,
                            "Preview",
                            &format!("{}×{}", pv.width, pv.height),
                        );
                    }
                });
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "Wheel zooms toward the cursor · drag pans · double-click or F fits.",
                    )
                    .size(10.5)
                    .color(p.text_faint),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Central routing
// ---------------------------------------------------------------------------

enum BoardAction {
    None,
    Back,
    Align,
    ReplaceSide(crate::board_scan::BoardSide),
}

/// Gallery card data (owned so the index can be mutated while drawing).
enum CardKind {
    Board,
    Image,
    Video,
}

#[derive(Clone, Copy)]
enum ChipStyle {
    Success,
    Neutral,
}

struct ChipSpec {
    text: String,
    style: ChipStyle,
}

struct CardData {
    kind: CardKind,
    key: String,
    title: String,
    line: String,
    chips: Vec<ChipSpec>,
    thumb: Option<PathBuf>,
    badge: Option<&'static str>,
    board_id: Option<String>,
    image_path: Option<PathBuf>,
}

enum ThumbView<'a> {
    None,
    Loading,
    Ready(&'a TextureHandle),
    Failed,
}

impl OpenMicroApp {
    /// Central panel content while the Library rail tab is active.
    pub fn ui_library_central(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.library.maybe_refresh();
        self.library.poll();

        if self.library.is_gallery() {
            self.ui_library_gallery(ui);
        } else {
            let viewer = std::mem::replace(&mut self.library.viewer, LibraryViewer::Gallery);
            match viewer {
                LibraryViewer::Gallery => {}
                LibraryViewer::Board(mut v) => match self.ui_board_viewer(ui, &mut v) {
                    BoardAction::Back => {
                        // Viewer dropped -> back to the gallery.
                    }
                    BoardAction::Align => {
                        let id = v.board_id().to_string();
                        self.library.viewer = LibraryViewer::Board(v);
                        self.open_two_sided_for_board(&id);
                    }
                    BoardAction::ReplaceSide(side) => {
                        let id = v.board_id().to_string();
                        self.library.viewer = LibraryViewer::Board(v);
                        self.library_replace_side(&id, side);
                    }
                    BoardAction::None => {
                        self.library.viewer = LibraryViewer::Board(v);
                    }
                },
                LibraryViewer::Image(mut v) => {
                    let back = self.ui_image_viewer(ui, &mut v);
                    if !back {
                        self.library.viewer = LibraryViewer::Image(v);
                    }
                }
            }
        }
        self.ui_library_pairing_window(&ctx);
    }

    /// Replace one side image of a Library board with a file chosen by the
    /// user (e.g. to repair a board paired with overlay/aligned exports).
    fn library_replace_side(&mut self, board_id: &str, side: crate::board_scan::BoardSide) {
        let Some(path) = rfd::FileDialog::new()
            .set_title(format!("Choose {} image", side.label().to_lowercase()))
            .add_filter("Images", &["png", "jpg", "jpeg", "tif", "tiff", "webp", "bmp"])
            .pick_file()
        else {
            return;
        };
        let dims = match image::image_dimensions(&path) {
            Ok(d) => d,
            Err(e) => {
                self.toast(
                    ToastKind::Error,
                    "Could not read that image",
                    Some(e.to_string()),
                );
                return;
            }
        };
        match crate::library::upsert_board_side(
            &self.library.root,
            board_id,
            side,
            &path,
            dims.0,
            dims.1,
        ) {
            Ok(_) => {
                self.library.refresh();
                self.library.refresh_open_board();
                self.library.mark_dirty();
                self.toast(
                    ToastKind::Success,
                    format!("{} image replaced", side.label()),
                    Some(format!(
                        "{} — re-run Align sides if the alignment changed.",
                        path.display()
                    )),
                );
            }
            Err(e) => self.toast(ToastKind::Error, "Could not replace the image", Some(e)),
        }
    }

    // -----------------------------------------------------------------------
    // Gallery
    // -----------------------------------------------------------------------

    fn build_cards(&self) -> Vec<CardData> {
        let root = &self.library.root;
        let mut cards = Vec::new();
        for entry in self.library.index.entries(self.library.filter) {
            match entry {
                GalleryEntry::Board(b) => {
                    let thumb_side = b.front.as_ref().or(b.back.as_ref());
                    let dims = b
                        .front
                        .as_ref()
                        .or(b.back.as_ref())
                        .map(|s| format!("{}×{}", s.width, s.height));
                    let line = match &dims {
                        Some(d) => format!("{} · {d}", b.sides_label()),
                        None => b.sides_label().to_string(),
                    };
                    let mut chips = Vec::new();
                    if b.is_aligned() {
                        chips.push(ChipSpec {
                            text: "Aligned".into(),
                            style: ChipStyle::Success,
                        });
                    } else {
                        chips.push(ChipSpec {
                            text: "Not aligned".into(),
                            style: ChipStyle::Neutral,
                        });
                    }
                    let stamp = if b.updated_utc.is_empty() {
                        b.created_utc.clone()
                    } else {
                        b.updated_utc.clone()
                    };
                    if !stamp.is_empty() {
                        chips.push(ChipSpec {
                            text: short_date(&stamp),
                            style: ChipStyle::Neutral,
                        });
                    }
                    cards.push(CardData {
                        kind: CardKind::Board,
                        key: b.id.clone(),
                        title: b.name.clone(),
                        line,
                        chips,
                        thumb: thumb_side.map(|s| crate::library::resolve_path(root, &s.path)),
                        badge: if b.has_both_sides() {
                            Some("2-sided")
                        } else {
                            None
                        },
                        board_id: Some(b.id.clone()),
                        image_path: None,
                    });
                }
                GalleryEntry::Image(i) => {
                    let dims = match (i.width, i.height) {
                        (Some(w), Some(h)) => format!("{w}×{h} · "),
                        _ => String::new(),
                    };
                    let line = format!("{dims}{}", format_bytes(i.size_bytes));
                    let stamp = stamp_from_system_time(i.modified);
                    let mut chips = Vec::new();
                    if !stamp.is_empty() {
                        chips.push(ChipSpec {
                            text: short_date(&stamp),
                            style: ChipStyle::Neutral,
                        });
                    }
                    cards.push(CardData {
                        kind: CardKind::Image,
                        key: i.path.to_string_lossy().into_owned(),
                        title: i.name.clone(),
                        line,
                        chips,
                        thumb: Some(i.path.clone()),
                        badge: None,
                        board_id: None,
                        image_path: Some(i.path.clone()),
                    });
                }
                GalleryEntry::Video(v) => {
                    let ext = v
                        .path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_uppercase())
                        .unwrap_or_else(|| "VIDEO".into());
                    let stamp = stamp_from_system_time(v.modified);
                    let mut chips = Vec::new();
                    if !stamp.is_empty() {
                        chips.push(ChipSpec {
                            text: short_date(&stamp),
                            style: ChipStyle::Neutral,
                        });
                    }
                    cards.push(CardData {
                        kind: CardKind::Video,
                        key: v.path.to_string_lossy().into_owned(),
                        title: v.name.clone(),
                        line: format!("{ext} · {}", format_bytes(v.size_bytes)),
                        chips,
                        thumb: None,
                        badge: None,
                        board_id: None,
                        image_path: None,
                    });
                }
            }
        }
        cards
    }

    fn ui_library_gallery(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let ctx = ui.ctx().clone();
        let (nb, ni, nv) = self.library.index.counts();
        let total = nb + ni + nv;
        let mut refresh_clicked = false;
        let mut filter_to: Option<LibraryFilter> = None;
        let mut pair_clicked = false;

        // ---- Header --------------------------------------------------------
        Frame::new()
            .fill(p.panel)
            .inner_margin(Margin {
                left: 18,
                right: 18,
                top: 12,
                bottom: 8,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                    ui.label(RichText::new("Library").size(19.0).strong().color(p.text));
                    // Path takes the leftover width (truncated with hover) so it
                    // never collides with the right-aligned counts / Refresh.
                    let max_path_w = (ui.available_width() - 248.0).max(40.0);
                    let root_text = self.library.root.display().to_string();
                    ui.add_sized(
                        vec2(max_path_w, 18.0),
                        egui::Label::new(
                            RichText::new(root_text.clone())
                                .size(10.5)
                                .monospace()
                                .color(p.text_faint),
                        )
                        .truncate(),
                    )
                    .on_hover_text(root_text);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                        if lib_button(
                            ui,
                            &p,
                            Some(Icon::Reset),
                            "Refresh",
                            BtnKind::Normal,
                            true,
                            26.0,
                            0.0,
                        )
                        .on_hover_text("Re-scan the library folder")
                        .clicked()
                        {
                            refresh_clicked = true;
                        }
                        ui.label(
                            RichText::new(format!(
                                "{nb} board{} · {ni} image{} · {nv} video{}",
                                plural(nb),
                                plural(ni),
                                plural(nv)
                            ))
                            .size(11.0)
                            .color(p.text_dim),
                        );
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                    for (filter, label) in LibraryFilter::ALL {
                        let count = match filter {
                            LibraryFilter::All => total,
                            LibraryFilter::Boards => nb,
                            LibraryFilter::Images => ni,
                            LibraryFilter::Videos => nv,
                        };
                        let text = format!("{label} {count}");
                        if filter_chip(ui, &p, &text, self.library.filter == filter).clicked() {
                            filter_to = Some(filter);
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if lib_button(
                            ui,
                            &p,
                            Some(Icon::Plus),
                            "New board from images…",
                            BtnKind::Normal,
                            true,
                            26.0,
                            0.0,
                        )
                        .clicked()
                        {
                            pair_clicked = true;
                        }
                    });
                });
            });
        // Hairline under the header.
        let (line_rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(line_rect, 0.0, p.line);

        if let Some(f) = filter_to {
            self.library.filter = f;
        }
        if refresh_clicked {
            self.refresh_library();
        }
        if pair_clicked {
            self.library.open_pairing();
        }

        // ---- Body ----------------------------------------------------------
        let cards = self.build_cards();
        if cards.is_empty() {
            self.ui_library_empty_state(ui, &p);
            return;
        }

        ScrollArea::vertical()
            .id_salt("om_library_gallery_scroll")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin {
                        left: 18,
                        right: 18,
                        top: 14,
                        bottom: 18,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let avail = ui.available_width();
                        let cols = (((avail + CARD_GAP) / (CARD_TARGET_W + CARD_GAP)).floor()
                            as usize)
                            .max(2);
                        let card_w = ((avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32)
                            .floor()
                            .max(120.0);
                        let thumb_h = (card_w * THUMB_ASPECT).round();
                        let card_h = thumb_h + 16.0 + 50.0;
                        let mut clicked: Option<usize> = None;

                        for row_start in (0..cards.len()).step_by(cols) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = vec2(CARD_GAP, CARD_GAP);
                                for (i, card) in cards.iter().enumerate().skip(row_start).take(cols)
                                {
                                    // Request + upload thumbnail.
                                    let mut thumb_state = ThumbView::None;
                                    if let Some(tp) = &card.thumb {
                                        if self.library.thumbs.get(tp).is_none()
                                            && !self.library.thumbs.is_pending(tp)
                                        {
                                            // Refresh retried failures first.
                                            self.library.thumbs.retry(tp);
                                            if self.library.thumbs.get(tp).is_none() {
                                                self.library.thumbs.request(tp);
                                            }
                                        }
                                        match self.library.thumbs.get(tp) {
                                            Some(Ok(t)) => {
                                                if !self.library_ui.thumbs.contains_key(tp) {
                                                    let img = ColorImage::from_rgba_unmultiplied(
                                                        [t.width as usize, t.height as usize],
                                                        &t.rgba,
                                                    );
                                                    let tex = ctx.load_texture(
                                                        "om_library_thumb",
                                                        img,
                                                        TextureOptions::LINEAR,
                                                    );
                                                    self.library_ui.thumbs.insert(tp.clone(), tex);
                                                }
                                                if let Some(tex) = self.library_ui.thumbs.get(tp) {
                                                    thumb_state = ThumbView::Ready(tex);
                                                }
                                            }
                                            Some(Err(_)) => thumb_state = ThumbView::Failed,
                                            None => thumb_state = ThumbView::Loading,
                                        }
                                    }
                                    let selected =
                                        self.library.selected.as_deref() == Some(card.key.as_str());
                                    let resp = draw_gallery_card(
                                        ui,
                                        &p,
                                        card,
                                        thumb_state,
                                        selected,
                                        vec2(card_w, card_h),
                                        thumb_h,
                                    );
                                    if resp.clicked() {
                                        clicked = Some(i);
                                    }
                                }
                            });
                            ui.add_space(CARD_GAP);
                        }

                        if let Some(i) = clicked {
                            self.open_card(&cards[i]);
                        }
                    });
            });
    }

    fn open_card(&mut self, card: &CardData) {
        match card.kind {
            CardKind::Board => {
                if let Some(id) = &card.board_id {
                    if !self.library.open_board(id) {
                        self.library.mark_dirty();
                        self.toast(
                            ToastKind::Error,
                            "Board could not be opened",
                            Some(format!(
                                "Manifest for {} is missing or invalid.",
                                card.title
                            )),
                        );
                    }
                }
            }
            CardKind::Image => {
                if let Some(path) = &card.image_path {
                    if !self.library.open_image(path) {
                        self.library.mark_dirty();
                        self.toast(
                            ToastKind::Error,
                            "Image could not be opened",
                            Some(format!("{} is missing.", path.display())),
                        );
                    }
                }
            }
            CardKind::Video => {
                self.toast(
                    ToastKind::Info,
                    format!("{}", card.title),
                    Some(format!(
                        "Video playback is not available yet — the clip is at {}",
                        self.library
                            .index
                            .videos
                            .iter()
                            .find(|v| v.name == card.title)
                            .map(|v| v.path.display().to_string())
                            .unwrap_or_else(|| self
                                .library
                                .root
                                .join("recordings")
                                .display()
                                .to_string())
                    )),
                );
            }
        }
    }

    fn ui_library_empty_state(&mut self, ui: &mut Ui, p: &Palette) {
        let filter = self.library.filter;
        let (nb, ni, nv) = self.library.index.counts();
        let (title, body) = match filter {
            LibraryFilter::All if nb + ni + nv == 0 => (
                "Nothing in the library yet".to_string(),
                format!(
                    "Snaps (F8), finished Board Scan sides and recordings saved to {} will appear here.",
                    self.library.root.display()
                ),
            ),
            LibraryFilter::Boards => (
                "No boards yet".to_string(),
                "Finish both sides in Board Scan, or pair two existing images with “New board from images…”.".to_string(),
            ),
            LibraryFilter::Images => (
                "No images yet".to_string(),
                format!(
                    "Press F8 to snap the live view. Images saved under {} show up here.",
                    self.library.root.display()
                ),
            ),
            LibraryFilter::Videos => (
                "No videos yet".to_string(),
                "Press F9 to record — clips are saved to recordings/ and listed here.".to_string(),
            ),
            LibraryFilter::All => (
                "Nothing matches this filter".to_string(),
                String::new(),
            ),
        };
        let mut refresh_clicked = false;
        let mut show_all = false;
        let mut pair_clicked = false;
        let avail = ui.available_size();
        ui.allocate_ui_with_layout(avail, Layout::top_down(Align::Center), |ui| {
            ui.add_space((avail.y * 0.16).max(24.0));
            let (r, _) = ui.allocate_exact_size(vec2(60.0, 60.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 30.0, p.raised);
            icons::paint(
                ui.painter(),
                Rect::from_center_size(r.center(), Vec2::splat(28.0)),
                Icon::Library,
                p.text_faint,
                1.6,
            );
            ui.add_space(12.0);
            ui.label(RichText::new(title).size(16.0).strong().color(p.text));
            if !body.is_empty() {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(RichText::new(body).size(11.5).color(p.text_dim))
                        .wrap()
                        .halign(Align::Center),
                );
                ui.add_space(4.0);
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let w = ui.available_width();
                ui.add_space((w * 0.5 - 170.0).max(0.0));
                if lib_button(
                    ui,
                    p,
                    Some(Icon::Reset),
                    "Refresh",
                    BtnKind::Normal,
                    true,
                    30.0,
                    0.0,
                )
                .clicked()
                {
                    refresh_clicked = true;
                }
                if filter != LibraryFilter::All && total_count(&(nb, ni, nv)) > 0 {
                    if lib_button(ui, p, None, "Show all", BtnKind::Normal, true, 30.0, 0.0)
                        .clicked()
                    {
                        show_all = true;
                    }
                }
                if filter != LibraryFilter::Videos
                    && lib_button(
                        ui,
                        p,
                        Some(Icon::Plus),
                        "New board from images…",
                        BtnKind::Accent,
                        true,
                        30.0,
                        0.0,
                    )
                    .clicked()
                {
                    pair_clicked = true;
                }
            });
        });
        if refresh_clicked {
            self.refresh_library();
        }
        if show_all {
            self.library.filter = LibraryFilter::All;
        }
        if pair_clicked {
            self.library.open_pairing();
        }
    }

    // -----------------------------------------------------------------------
    // Board viewer
    // -----------------------------------------------------------------------

    fn ui_board_viewer(
        &mut self,
        ui: &mut Ui,
        v: &mut crate::library::BoardViewerState,
    ) -> BoardAction {
        let p = self.palette();
        let ctx = ui.ctx().clone();
        let mut action = BoardAction::None;
        let mut export_request: Option<(String, String)> = None;
        if v.poll() {
            ctx.request_repaint();
        }

        // ---- Header --------------------------------------------------------
        Frame::new()
            .fill(p.panel)
            .inner_margin(Margin {
                left: 18,
                right: 18,
                top: 12,
                bottom: 8,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                    if lib_button(ui, &p, None, "← Library", BtnKind::Normal, true, 28.0, 0.0)
                        .on_hover_text("Back to the gallery (Esc)")
                        .clicked()
                    {
                        action = BoardAction::Back;
                    }
                    let max_name_w = (ui.available_width() - 330.0).max(100.0);
                    let name = truncate_text(
                        ui.painter(),
                        &v.record.name,
                        FontId::new(17.0, FontFamily::Proportional),
                        max_name_w,
                    );
                    ui.label(RichText::new(name).size(17.0).strong().color(p.text))
                        .on_hover_text(&v.record.name);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                        let both = v.record.has_both_sides();
                        let tip = if both {
                            "Open the two-sided alignment window for this board"
                        } else {
                            "Both a front and a back image are needed to align"
                        };
                        if let Some(side) = match v.view {
                            BoardSideView::Front => Some(crate::board_scan::BoardSide::Front),
                            BoardSideView::Back => Some(crate::board_scan::BoardSide::Back),
                            BoardSideView::Aligned => None,
                        } {
                            let label = format!("Replace {}…", side.label().to_lowercase());
                            if lib_button(ui, &p, None, &label, BtnKind::Normal, true, 28.0, 0.0)
                                .on_hover_text(format!(
                                    "Pick a different file for the {} side of this board",
                                    side.label().to_lowercase()
                                ))
                                .clicked()
                            {
                                action = BoardAction::ReplaceSide(side);
                            }
                        }
                        if lib_button(
                            ui,
                            &p,
                            Some(Icon::Contrast),
                            "Align sides…",
                            BtnKind::Normal,
                            both,
                            28.0,
                            0.0,
                        )
                        .on_hover_text(tip)
                        .clicked()
                        {
                            action = BoardAction::Align;
                        }
                        if let Some(al) = &v.record.alignment {
                            theme::chip(ui, &al.chip_text(), p.success, alpha(p.success, 26));
                        } else {
                            theme::chip(ui, "Not aligned", p.text_faint, p.raised);
                        }
                        theme::chip(ui, v.record.sides_label(), p.text, p.raised);
                        if let Some(err) = &v.active_markup().last_save_error {
                            theme::chip(ui, "Markings not saved", p.warning, alpha(p.warning, 24))
                                .on_hover_text(err.clone());
                        }
                        if let Some(status) = v.active_markup().status_chip() {
                            theme::chip(ui, &status, p.text_dim, p.raised);
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                    let mut view = v.view;
                    if widgets::segmented(ui, &p, &mut view, &BoardSideView::ALL) {
                        v.set_view(view);
                    }
                    if v.view == BoardSideView::Aligned {
                        ui.add_space(6.0);
                        ui.label(RichText::new("Back opacity").size(11.5).color(p.text_dim));
                        let mut op = v.opacity;
                        ui.spacing_mut().slider_width = 150.0;
                        if ui
                            .add(egui::Slider::new(&mut op, 0.0..=1.0).show_value(false))
                            .changed()
                        {
                            v.opacity = op.clamp(0.0, 1.0);
                        }
                        ui.label(
                            RichText::new(format!("{:.0}%", v.opacity * 100.0))
                                .size(11.0)
                                .monospace()
                                .color(p.text_dim),
                        );
                        ui.add_space(4.0);
                        let mut tint = v.tint;
                        if ui
                            .checkbox(
                                &mut tint,
                                RichText::new("Cyan tint").size(11.5).color(p.text_dim),
                            )
                            .on_hover_text("Tint the aligned back side cyan (X-ray look)")
                            .changed()
                        {
                            v.tint = tint;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new("Wheel zooms · drag pans · double-click or F fits")
                                    .size(10.5)
                                    .color(p.text_faint),
                            );
                        });
                    } else {
                        ui.label(
                            RichText::new("Wheel zooms · drag pans · double-click or F fits")
                                .size(10.5)
                                .color(p.text_faint),
                        );
                    }
                });
            });
        let (line_rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(line_rect, 0.0, p.line);
        if !matches!(action, BoardAction::None) {
            return action;
        }

        // ---- Canvas + caption ---------------------------------------------
        Frame::new()
            .inner_margin(Margin {
                left: 18,
                right: 18,
                top: 10,
                bottom: 10,
            })
            .show(ui, |ui| {
        let footer_h = 26.0;
        let canvas_size = vec2(
            ui.available_width().max(16.0),
            (ui.available_height() - footer_h).max(80.0),
        );
        let mut caption = String::new();
        let mut caption_full = String::new();
        match v.view {
            BoardSideView::Front | BoardSideView::Back => {
                let is_front = v.view == BoardSideView::Front;
                let side = if is_front { BoardSide::Front } else { BoardSide::Back };
                let side_label = side.label();
                let side_img = v.record.side(side).cloned();
                let preview = if is_front { v.front.as_ref() } else { v.back.as_ref() };
                let loading = if is_front { v.front_loading } else { v.back_loading };
                let error = if is_front { v.front_error.clone() } else { v.back_error.clone() };

                if let Some(pv) = preview {
                    let (w, h) = (pv.width, pv.height);
                    // Upload texture when generation changed.
                    let key = (v.serial, if is_front { v.front_gen } else { v.back_gen });
                    let slot = if is_front {
                        &mut self.library_ui.board_front
                    } else {
                        &mut self.library_ui.board_back
                    };
                    if slot.as_ref().map(|(s, g, _)| (*s, *g)) != Some(key) {
                        let img = ColorImage::from_rgba_unmultiplied(
                            [pv.width as usize, pv.height as usize],
                            &pv.rgba,
                        );
                        let tex = ctx.load_texture(
                            if is_front { "om_lib_board_front" } else { "om_lib_board_back" },
                            img,
                            TextureOptions::LINEAR,
                        );
                        *slot = Some((key.0, key.1, tex));
                    }
                    let tex = slot.as_ref().map(|(_, _, t)| t);
                    let (rect, _) = ui.allocate_exact_size(canvas_size, Sense::hover());
                    let full_dims = v.full_dims_for_view(v.view).unwrap_or([w, h]);
                    let pixels = Some(pv.rgba.as_slice());
                    {
                        let markup = if is_front {
                            &mut v.markups.front
                        } else {
                            &mut v.markups.back
                        };
                        let mut zoom = CanvasZoom {
                            zoom: &mut v.zoom,
                            pan_x: &mut v.pan_x,
                            pan_y: &mut v.pan_y,
                            fit: &mut v.fit,
                        };
                        if is_front {
                            view_canvas(
                                ui,
                                &p,
                                rect,
                                tex,
                                w,
                                h,
                                &mut zoom,
                                "board_front",
                                Some(CanvasMarkup {
                                    markup,
                                    full_dims,
                                    pixels,
                                }),
                            );
                        } else {
                            view_canvas(
                                ui,
                                &p,
                                rect,
                                tex,
                                w,
                                h,
                                &mut zoom,
                                "board_back",
                                Some(CanvasMarkup {
                                    markup,
                                    full_dims,
                                    pixels,
                                }),
                            );
                        }
                    }
                    let (z, px, py) = (v.zoom, v.pan_x, v.pan_y);
                    let mut csv_out: Option<String> = None;
                    {
                        let markup = if is_front {
                            &mut v.markups.front
                        } else {
                            &mut v.markups.back
                        };
                        let events = still_marking_ui::ui_still_overlay(
                            ui,
                            &p,
                            rect,
                            [w, h],
                            full_dims,
                            z,
                            px,
                            py,
                            markup,
                        );
                        if events.export_csv {
                            csv_out = Some(markup.doc.marking_log_csv());
                        }
                    }
                    if let Some(csv) = csv_out {
                        export_request = Some((
                            format!(
                                "markings_{}_{}.csv",
                                sanitize_export_name(&v.record.name),
                                crate::library::utc_now_stamp()
                            ),
                            csv,
                        ));
                    }
                    {
                        let markup = if is_front {
                            &mut v.markups.front
                        } else {
                            &mut v.markups.back
                        };
                        self.drain_auto_trace_toast(markup);
                    }
                    v.persist_markups();
                    let fname = side_img.as_ref().map(|s| file_name_of(Path::new(&s.path))).unwrap_or_default();
                    caption = format!("{side_label} · {w}×{h} · {fname}");
                    caption_full = format!(
                        "{side_label} side · {w}×{h} px{} · {}",
                        if let Some(s) = &side_img { format!(" (saved {}×{})", s.width, s.height) } else { String::new() },
                        side_img.as_ref().map(|s| s.path.clone()).unwrap_or_default()
                    );
                } else {
                    if loading {
                        canvas_message(
                            ui,
                            &p,
                            canvas_size,
                            &format!("Loading {side_label} side…"),
                            "Decoding and downscaling a preview",
                            None,
                            true,
                        );
                    } else if let Some(err) = error {
                        canvas_message(
                            ui,
                            &p,
                            canvas_size,
                            &format!("{side_label} image could not be loaded"),
                            &err,
                            None,
                            false,
                        );
                    } else if side_img.is_none() {
                        let msg = if is_front {
                            "No front side saved for this board."
                        } else {
                            "No back side saved yet — scan the back side or add it to the board."
                        };
                        canvas_message(
                            ui,
                            &p,
                            canvas_size,
                            &format!("No {side_label} side"),
                            msg,
                            None,
                            false,
                        );
                    } else {
                        canvas_message(
                            ui,
                            &p,
                            canvas_size,
                            &format!("{side_label} image not loaded"),
                            "Press Refresh to retry.",
                            None,
                            false,
                        );
                    }
                    caption = format!("{side_label} · not available");
                }
            }
            BoardSideView::Aligned => {
                let has_alignment = v.record.alignment.is_some();
                if !has_alignment {
                    let both = v.record.has_both_sides();
                    let clicked = canvas_message(
                        ui,
                        &p,
                        canvas_size,
                        "Not aligned yet",
                        if both {
                            "Register the back side to the front to see the aligned overlay here."
                        } else {
                            "This board needs both a front and a back image before the sides can be aligned."
                        },
                        if both { Some("Align sides…") } else { None },
                        false,
                    );
                    if clicked {
                        action = BoardAction::Align;
                    }
                    caption = "Aligned view · not aligned yet".into();
                } else if v.front.is_none() || v.back.is_none() {
                    if v.is_loading() {
                        canvas_message(
                            ui,
                            &p,
                            canvas_size,
                            "Loading sides…",
                            "Decoding and downscaling previews",
                            None,
                            true,
                        );
                    } else {
                        let msg = v
                            .front_error
                            .clone()
                            .or_else(|| v.back_error.clone())
                            .or_else(|| {
                                if v.front.is_none() {
                                    Some("No front side saved for this board.".into())
                                } else {
                                    Some("No back side saved yet.".into())
                                }
                            })
                            .unwrap_or_else(|| "Front/back images are not loaded yet.".into());
                        canvas_message(
                            ui,
                            &p,
                            canvas_size,
                            "Aligned overlay not available",
                            &msg,
                            None,
                            false,
                        );
                    }
                    caption = "Aligned view · images unavailable".into();
                } else {
                    let key = v.overlay_key();
                    let serial = v.serial;
                    let overlay_result = v.ensure_overlay();
                    match (key, overlay_result) {
                        (Some(key), Ok(img)) => {
                            let (w, h) = (img.width, img.height);
                            if self
                                .library_ui
                                .board_overlay
                                .as_ref()
                                .map(|(s, k, _)| (*s, *k))
                                != Some((serial, key))
                            {
                                let ci = ColorImage::from_rgba_unmultiplied(
                                    [w as usize, h as usize],
                                    &img.rgba,
                                );
                                let tex = ctx.load_texture(
                                    "om_lib_board_overlay",
                                    ci,
                                    TextureOptions::LINEAR,
                                );
                                self.library_ui.board_overlay = Some((serial, key, tex));
                            }
                            let tex = self
                                .library_ui
                                .board_overlay
                                .as_ref()
                                .map(|(_, _, t)| t);
                            let (rect, _) = ui.allocate_exact_size(canvas_size, Sense::hover());
                            let full_dims = v
                                .full_dims_for_view(BoardSideView::Aligned)
                                .unwrap_or([w, h]);
                            let al = v.record.alignment.as_ref();
                            caption = format!(
                                "Aligned overlay · {} · conf {:.2} · back opacity {:.0}%{}",
                                al.map(|a| a.method.as_str()).unwrap_or("Manual"),
                                al.map(|a| a.confidence).unwrap_or(0.0),
                                v.opacity * 100.0,
                                if v.tint { " · cyan tint" } else { "" }
                            );
                            caption_full = format!(
                                "Front {} · back {} · {} inliers · RMS {:.2} px · rot {:.1}° · scale ×{:.3}",
                                v.record.front.as_ref().map(|s| format!("{}×{}", s.width, s.height)).unwrap_or_default(),
                                v.record.back.as_ref().map(|s| format!("{}×{}", s.width, s.height)).unwrap_or_default(),
                                al.map(|a| a.inliers).unwrap_or(0),
                                al.map(|a| a.residual_rms_px).unwrap_or(0.0),
                                al.map(|a| a.rotation_deg).unwrap_or(0.0),
                                al.map(|a| a.scale).unwrap_or(1.0),
                            );
                            let pixels = v.overlay.as_ref().map(|(_, im)| im.rgba.as_slice());
                            {
                                let markup = &mut v.markups.aligned;
                                let mut zoom = CanvasZoom {
                                    zoom: &mut v.zoom,
                                    pan_x: &mut v.pan_x,
                                    pan_y: &mut v.pan_y,
                                    fit: &mut v.fit,
                                };
                                view_canvas(
                                    ui,
                                    &p,
                                    rect,
                                    tex,
                                    w,
                                    h,
                                    &mut zoom,
                                    "board_aligned",
                                    Some(CanvasMarkup {
                                        markup,
                                        full_dims,
                                        pixels,
                                    }),
                                );
                            }
                            let (z, px, py) = (v.zoom, v.pan_x, v.pan_y);
                            let mut csv_out: Option<String> = None;
                            {
                                let markup = &mut v.markups.aligned;
                                let events = still_marking_ui::ui_still_overlay(
                                    ui,
                                    &p,
                                    rect,
                                    [w, h],
                                    full_dims,
                                    z,
                                    px,
                                    py,
                                    markup,
                                );
                                if events.export_csv {
                                    csv_out = Some(markup.doc.marking_log_csv());
                                }
                            }
                            if let Some(csv) = csv_out {
                                export_request = Some((
                                    format!(
                                        "markings_{}_{}.csv",
                                        sanitize_export_name(&v.record.name),
                                        crate::library::utc_now_stamp()
                                    ),
                                    csv,
                                ));
                            }
                            self.drain_auto_trace_toast(&mut v.markups.aligned);
                            v.persist_markups();
                        }
                        (_, Err(e)) => {
                            canvas_message(
                                ui,
                                &p,
                                canvas_size,
                                "Aligned overlay not available",
                                &e,
                                None,
                                false,
                            );
                            caption = "Aligned view · overlay unavailable".into();
                        }
                        _ => {
                            canvas_message(
                                ui,
                                &p,
                                canvas_size,
                                "Aligned overlay not available",
                                "Front and back images are not loaded yet.",
                                None,
                                false,
                            );
                        }
                    }
                }
            }
        }

        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new(caption.clone())
                    .size(10.5)
                    .monospace()
                    .color(p.text_faint),
            )
            .truncate(),
        )
        .on_hover_text(if caption_full.is_empty() {
            caption
        } else {
            caption_full
        });
            });

        if let Some((name, csv)) = export_request {
            self.export_still_markings_csv(&name, &csv);
        }

        action
    }

    // -----------------------------------------------------------------------
    // Image viewer
    // -----------------------------------------------------------------------

    fn ui_image_viewer(&mut self, ui: &mut Ui, v: &mut crate::library::ImageViewerState) -> bool {
        let p = self.palette();
        let ctx = ui.ctx().clone();
        let mut back = false;
        let mut export_request: Option<(String, String)> = None;
        if v.poll() {
            ctx.request_repaint();
        }
        let name = file_name_of(&v.path);
        let stamp = stamp_from_system_time(v.meta.modified);

        Frame::new()
            .fill(p.panel)
            .inner_margin(Margin {
                left: 18,
                right: 18,
                top: 12,
                bottom: 8,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                    if lib_button(ui, &p, None, "← Library", BtnKind::Normal, true, 28.0, 0.0)
                        .on_hover_text("Back to the gallery (Esc)")
                        .clicked()
                    {
                        back = true;
                    }
                    let max_name_w = (ui.available_width() - 360.0).max(100.0);
                    let title = truncate_text(
                        ui.painter(),
                        &name,
                        FontId::new(17.0, FontFamily::Proportional),
                        max_name_w,
                    );
                    ui.label(RichText::new(title).size(17.0).strong().color(p.text))
                        .on_hover_text(&name);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                        let path = v.path.to_string_lossy().into_owned();
                        if lib_button(ui, &p, None, "Copy path", BtnKind::Normal, true, 26.0, 0.0)
                            .on_hover_text("Copy the full file path to the clipboard")
                            .clicked()
                        {
                            ctx.copy_text(path);
                        }
                        if let (Some(w), Some(h)) = (v.meta.width, v.meta.height) {
                            theme::chip(ui, &format!("{w}×{h}"), p.text, p.raised);
                        }
                        theme::chip(ui, &format_bytes(v.meta.size_bytes), p.text_dim, p.raised);
                        if !stamp.is_empty() {
                            theme::chip(ui, &short_date(&stamp), p.text_dim, p.raised);
                        }
                        if let Some(err) = &v.markup.last_save_error {
                            theme::chip(ui, "Markings not saved", p.warning, alpha(p.warning, 24))
                                .on_hover_text(err.clone());
                        }
                        if let Some(status) = v.markup.status_chip() {
                            theme::chip(ui, &status, p.text_dim, p.raised);
                        }
                    });
                });
            });
        let (line_rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(line_rect, 0.0, p.line);
        if back {
            return true;
        }

        let back_after = false;
        Frame::new()
            .inner_margin(Margin {
                left: 18,
                right: 18,
                top: 10,
                bottom: 10,
            })
            .show(ui, |ui| {
                let footer_h = 26.0;
                let canvas_size = vec2(
                    ui.available_width().max(16.0),
                    (ui.available_height() - footer_h).max(80.0),
                );
                let caption;
                if let Some(pv) = v.preview.as_ref() {
                    let (pw, ph) = (pv.width, pv.height);
                    let key = (v.serial, v.preview_gen);
                    if self.library_ui.image.as_ref().map(|(s, g, _)| (*s, *g)) != Some(key) {
                        let ci = ColorImage::from_rgba_unmultiplied(
                            [pv.width as usize, pv.height as usize],
                            &pv.rgba,
                        );
                        let tex = ctx.load_texture("om_lib_image", ci, TextureOptions::LINEAR);
                        self.library_ui.image = Some((key.0, key.1, tex));
                    }
                    let tex = self.library_ui.image.as_ref().map(|(_, _, t)| t);
                    let (rect, _) = ui.allocate_exact_size(canvas_size, Sense::hover());
                    let full_dims = v.full_dims();
                    let pixels = Some(pv.rgba.as_slice());
                    {
                        let markup = &mut v.markup;
                        let mut zoom = CanvasZoom {
                            zoom: &mut v.zoom,
                            pan_x: &mut v.pan_x,
                            pan_y: &mut v.pan_y,
                            fit: &mut v.fit,
                        };
                        view_canvas(
                            ui,
                            &p,
                            rect,
                            tex,
                            pw,
                            ph,
                            &mut zoom,
                            "image_viewer",
                            Some(CanvasMarkup {
                                markup,
                                full_dims,
                                pixels,
                            }),
                        );
                    }
                    let (z, px, py) = (v.zoom, v.pan_x, v.pan_y);
                    let mut csv_out: Option<String> = None;
                    {
                        let markup = &mut v.markup;
                        let events = still_marking_ui::ui_still_overlay(
                            ui,
                            &p,
                            rect,
                            [pw, ph],
                            full_dims,
                            z,
                            px,
                            py,
                            markup,
                        );
                        if events.export_csv {
                            csv_out = Some(markup.doc.marking_log_csv());
                        }
                    }
                    if let Some(csv) = csv_out {
                        let stem = v
                            .path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("image");
                        export_request = Some((
                            format!(
                                "markings_{}_{}.csv",
                                sanitize_export_name(stem),
                                crate::library::utc_now_stamp()
                            ),
                            csv,
                        ));
                    }
                    self.drain_auto_trace_toast(&mut v.markup);
                    v.persist_markup();
                    caption = format!(
                        "{}×{} px · {} · {}",
                        v.meta.width.unwrap_or(pw),
                        v.meta.height.unwrap_or(ph),
                        format_bytes(v.meta.size_bytes),
                        v.path.display()
                    );
                } else if v.loading {
                    canvas_message(
                        ui,
                        &p,
                        canvas_size,
                        "Loading image…",
                        "Decoding and downscaling a preview",
                        None,
                        true,
                    );
                    caption = v.path.display().to_string();
                } else if let Some(err) = &v.error {
                    canvas_message(
                        ui,
                        &p,
                        canvas_size,
                        "Image could not be loaded",
                        err,
                        None,
                        false,
                    );
                    caption = v.path.display().to_string();
                } else {
                    canvas_message(
                        ui,
                        &p,
                        canvas_size,
                        "Image not loaded",
                        "Press the back button and open it again to retry.",
                        None,
                        false,
                    );
                    caption = v.path.display().to_string();
                }

                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&caption)
                            .size(10.5)
                            .monospace()
                            .color(p.text_faint),
                    )
                    .truncate(),
                )
                .on_hover_text(caption);
            });
        if let Some((name, csv)) = export_request {
            self.export_still_markings_csv(&name, &csv);
        }
        back_after
    }

    // -----------------------------------------------------------------------
    // Pairing dialog ("New board from images")
    // -----------------------------------------------------------------------

    fn ui_library_pairing_window(&mut self, ctx: &Context) {
        if !self.library.pairing_open {
            return;
        }
        let p = self.palette();
        let images: Vec<(PathBuf, String, String)> = self
            .library
            .index
            .images
            .iter()
            .map(|i| (i.path.clone(), i.name.clone(), i.rel.clone()))
            .collect();
        let export_pick = |p: &Option<PathBuf>| -> Option<String> {
            p.as_ref().and_then(|path| {
                images.iter().find(|(pp, _, _)| pp == path).and_then(|(_, name, _)| {
                    let n = name.to_ascii_lowercase();
                    if n.contains("overlay") || n.contains("back_aligned") || n.contains("two_sided") {
                        Some(name.clone())
                    } else {
                        None
                    }
                })
            })
        };
        let export_front = export_pick(&self.library.pair_front);
        let export_back = export_pick(&self.library.pair_back);
        let mut open = true;
        let mut create = false;
        let mut cancel = false;
        egui::Window::new("New board from images")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.label(
                    RichText::new("Pair two existing images as the front and back of a board. The board manifest references them — the files stay where they are.")
                        .size(11.5)
                        .color(p.text_dim),
                );
                ui.add_space(10.0);
                if images.is_empty() {
                    ui.label(
                        RichText::new("No images in the library yet — snap a few frames first (F8).")
                            .size(11.5)
                            .color(p.text_faint),
                    );
                }
                let front_name = self
                    .library
                    .pair_front
                    .as_ref()
                    .and_then(|p| images.iter().find(|(path, _, _)| path == p))
                    .map(|(_, name, _)| name.clone());
                let back_name = self
                    .library
                    .pair_back
                    .as_ref()
                    .and_then(|p| images.iter().find(|(path, _, _)| path == p))
                    .map(|(_, name, _)| name.clone());

                ui.horizontal(|ui| {
                    ui.label(RichText::new("Front").size(12.0).strong().color(p.text));
                    ui.label(
                        RichText::new("the side you scanned facing up")
                            .size(10.5)
                            .color(p.text_faint),
                    );
                });
                ui.add_space(2.0);
                let front_fallback = self
                    .library
                    .pair_front
                    .as_ref()
                    .map(|p| file_name_of(p))
                    .unwrap_or_else(|| "Select a front image…".into());
                let prev_front = self.library.pair_front.clone();
                ComboBox::from_id_salt("om_pair_front")
                    .width(424.0)
                    .selected_text(front_name.unwrap_or(front_fallback))
                    .show_ui(ui, |ui| {
                        for (path, name, rel) in &images {
                            let selected = prev_front.as_ref() == Some(path);
                            let resp = ui.selectable_label(selected, format!("{name}  ·  {rel}"));
                            if resp.clicked() {
                                self.library.pair_front = Some(path.clone());
                            }
                        }
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Back").size(12.0).strong().color(p.text));
                    ui.label(
                        RichText::new("the same board flipped over")
                            .size(10.5)
                            .color(p.text_faint),
                    );
                });
                ui.add_space(2.0);
                let back_fallback = self
                    .library
                    .pair_back
                    .as_ref()
                    .map(|p| file_name_of(p))
                    .unwrap_or_else(|| "Select a back image…".into());
                let prev_back = self.library.pair_back.clone();
                ComboBox::from_id_salt("om_pair_back")
                    .width(424.0)
                    .selected_text(back_name.unwrap_or(back_fallback))
                    .show_ui(ui, |ui| {
                        for (path, name, rel) in &images {
                            let selected = prev_back.as_ref() == Some(path);
                            let resp = ui.selectable_label(selected, format!("{name}  ·  {rel}"));
                            if resp.clicked() {
                                self.library.pair_back = Some(path.clone());
                            }
                        }
                    });
                ui.add_space(8.0);

                let same = self.library.pair_front.is_some()
                    && self.library.pair_front == self.library.pair_back;
                let both = self.library.pair_front.is_some() && self.library.pair_back.is_some();
                let (status_text, status_color) = if images.is_empty() {
                    ("No images available", p.text_faint)
                } else if same {
                    ("Front and back must be two different images", p.warning)
                } else if both {
                    ("Ready — creates a board record; align the sides afterwards", p.text_faint)
                } else {
                    ("Pick both images", p.text_faint)
                };
                ui.label(RichText::new(status_text).size(10.5).color(status_color));
                let mut warned_sides: Vec<&str> = Vec::new();
                if export_front.is_some() {
                    warned_sides.push("Front");
                }
                if export_back.is_some() {
                    warned_sides.push("Back");
                }
                if !warned_sides.is_empty() {
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{} picks an overlay/aligned export: `board_overlay_*` already contains the cyan-tinted back and `board_back_aligned_*` is already warped into the front frame. Pair raw front/back captures instead, or use “Store front & back in Library” from the alignment window.",
                                warned_sides.join(" and ")
                            ))
                            .size(10.5)
                            .color(p.warning),
                        )
                        .wrap(),
                    );
                }
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let can_create = both && !same;
                    if lib_button(
                        ui,
                        &p,
                        Some(Icon::Check),
                        "Create board",
                        BtnKind::Accent,
                        can_create,
                        30.0,
                        0.0,
                    )
                    .clicked()
                    {
                        create = true;
                    }
                    if lib_button(ui, &p, None, "Cancel", BtnKind::Normal, true, 30.0, 0.0).clicked() {
                        cancel = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("The new board opens in the Aligned view.")
                                .size(10.5)
                                .color(p.text_faint),
                        );
                    });
                });
            });
        if create {
            match self.library.create_pair() {
                Ok(rec) => {
                    self.library_ui.prune_thumbs(&self.library.thumbs);
                    self.toast(
                        ToastKind::Success,
                        format!("Board created · {}", rec.name),
                        Some("Front and back linked. Use “Align sides…” to register them.".into()),
                    );
                }
                Err(e) => {
                    self.toast(ToastKind::Error, "Could not create the board", Some(e));
                }
            }
        }
        if cancel || !open {
            self.library.close_pairing();
        }
    }
}

// ---------------------------------------------------------------------------
// Gallery card painting
// ---------------------------------------------------------------------------

fn total_count(counts: &(usize, usize, usize)) -> usize {
    counts.0 + counts.1 + counts.2
}

#[allow(clippy::too_many_arguments)]
fn draw_gallery_card(
    ui: &mut Ui,
    p: &Palette,
    card: &CardData,
    thumb: ThumbView<'_>,
    selected: bool,
    size: Vec2,
    thumb_h: f32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();
    let (bg, border, border_w) = if selected {
        (p.selected, p.accent, 1.5)
    } else if hovered {
        (p.hover, p.line, 1.0)
    } else {
        (p.raised, p.line_soft, 1.0)
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(8), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(border_w, border),
        StrokeKind::Inside,
    );

    let thumb_rect = Rect::from_min_size(
        pos2(rect.left() + 8.0, rect.top() + 8.0),
        vec2(rect.width() - 16.0, thumb_h),
    );
    painter.rect_filled(thumb_rect, CornerRadius::same(6), p.canvas);

    if matches!(card.kind, CardKind::Video) {
        // Generic video glyph: rounded frame + play triangle.
        let c = thumb_rect.center();
        let w = (thumb_rect.width() * 0.34).clamp(40.0, 76.0);
        let h = w * 0.62;
        let frame = Rect::from_center_size(c, vec2(w, h));
        painter.rect_stroke(
            frame,
            CornerRadius::same(5),
            Stroke::new(1.5, p.text_faint),
            StrokeKind::Inside,
        );
        let tri = vec![
            pos2(frame.center().x - w * 0.10, frame.center().y - h * 0.20),
            pos2(frame.center().x - w * 0.10, frame.center().y + h * 0.20),
            pos2(frame.center().x + w * 0.18, frame.center().y),
        ];
        painter.add(egui::Shape::convex_polygon(tri, p.text_dim, Stroke::NONE));
    }
    // Draw the thumbnail texture contained in the thumb area.
    if let ThumbView::Ready(tex) = thumb {
        // Use the texture's size to contain it (texture pixel dims are not
        // stored here; contain with the native aspect via texture size).
        let tsize = tex.resolution_vec2();
        let fit = contain_rect(thumb_rect.shrink(4.0), tsize.x, tsize.y);
        painter.image(
            tex.id(),
            fit,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        let (msg, color) = match thumb {
            ThumbView::Loading => ("Loading…", p.text_faint),
            ThumbView::Failed => ("Preview unavailable", p.warning),
            ThumbView::None if matches!(card.kind, CardKind::Board) => ("No images", p.text_faint),
            _ => ("", p.text_faint),
        };
        if !msg.is_empty() {
            painter.text(
                thumb_rect.center(),
                Align2::CENTER_CENTER,
                msg,
                FontId::new(10.5, FontFamily::Proportional),
                color,
            );
        }
    }
    // Small rounded keyline around the thumbnail.
    painter.rect_stroke(
        thumb_rect,
        CornerRadius::same(6),
        Stroke::new(1.0, p.line_soft),
        StrokeKind::Inside,
    );
    // Badge (e.g. "2-sided") on the thumbnail.
    if let Some(badge) = card.badge {
        let font = FontId::new(9.5, FontFamily::Proportional);
        let galley = painter.layout_no_wrap(badge.to_owned(), font, p.accent_ink);
        let bsize = vec2(galley.size().x + 12.0, 17.0);
        let brect = Rect::from_min_size(
            pos2(thumb_rect.right() - bsize.x - 6.0, thumb_rect.top() + 6.0),
            bsize,
        );
        painter.rect_filled(brect, CornerRadius::same(9), p.accent);
        painter.galley(
            pos2(brect.left() + 6.0, brect.center().y - galley.size().y * 0.5),
            galley,
            p.accent_ink,
        );
    }

    // ---- Text block --------------------------------------------------------
    let text_x = rect.left() + 10.0;
    let max_text_w = rect.width() - 20.0;
    let title_font = FontId::new(12.5, FontFamily::Proportional);
    let title = truncate_text(&painter, &card.title, title_font.clone(), max_text_w);
    painter.text(
        pos2(text_x, thumb_rect.bottom() + 9.0),
        Align2::LEFT_TOP,
        title,
        title_font,
        p.text,
    );
    let meta_font = FontId::new(10.5, FontFamily::Proportional);
    let line = truncate_text(&painter, &card.line, meta_font.clone(), max_text_w);
    painter.text(
        pos2(text_x, thumb_rect.bottom() + 28.0),
        Align2::LEFT_TOP,
        line,
        meta_font,
        p.text_dim,
    );

    // Chips row.
    let mut x = text_x;
    let chip_y = thumb_rect.bottom() + 45.0;
    for chip in &card.chips {
        let (fg, bg) = match chip.style {
            ChipStyle::Success => (p.success, alpha(p.success, 26)),
            ChipStyle::Neutral => (p.text_faint, p.hover),
        };
        let font = FontId::new(9.5, FontFamily::Proportional);
        let galley = painter.layout_no_wrap(chip.text.clone(), font, fg);
        let w = galley.size().x + 12.0;
        if x + w > rect.right() - 8.0 {
            break;
        }
        let crect = Rect::from_min_size(pos2(x, chip_y), vec2(w, 17.0));
        painter.rect_filled(crect, CornerRadius::same(4), bg);
        painter.galley(
            pos2(crect.left() + 6.0, crect.center().y - galley.size().y * 0.5),
            galley,
            fg,
        );
        x += w + 5.0;
    }

    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

/// Fit `w × h` inside `area`, centred, keeping the aspect ratio.
fn contain_rect(area: Rect, w: f32, h: f32) -> Rect {
    let w = w.max(1.0);
    let h = h.max(1.0);
    let scale = (area.width() / w).min(area.height() / h).max(0.0001);
    Rect::from_center_size(area.center(), vec2(w * scale, h * scale))
}

// ---------------------------------------------------------------------------
// Tests (UI-independent helpers)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{
        scan_library, upsert_board_side, BoardRecord, LibraryState, SavedAlignment,
    };

    #[test]
    fn gallery_cards_summarise_boards_and_images() {
        let dir = std::env::temp_dir().join(format!("om_libui_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("boards")).unwrap();
        let img = image::RgbaImage::from_pixel(40, 30, image::Rgba([10, 20, 30, 255]));
        img.save(dir.join("a.png")).unwrap();
        img.save(dir.join("b.png")).unwrap();
        let id = "board_20261228_120000_abcd";
        let rec =
            upsert_board_side(&dir, id, BoardSide::Front, &dir.join("a.png"), 40, 30).unwrap();
        let saved = SavedAlignment {
            matrix: [[-1.0, 0.0, 40.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            rotation_deg: 0.0,
            scale: 1.0,
            translation: [40.0, 0.0],
            mirrored: true,
            method: "Combined".into(),
            confidence: 0.97,
            inliers: 8,
            residual_rms_px: 0.5,
            notes: vec![],
            saved_utc: "20261228_120001".into(),
        };
        crate::library::save_alignment_record(&dir, id, &saved).unwrap();
        upsert_board_side(&dir, id, BoardSide::Back, &dir.join("b.png"), 40, 30).unwrap();
        let _ = rec;

        let mut lib = LibraryState::new(&dir);
        let idx = scan_library(&dir);
        assert_eq!(idx.boards.len(), 1);
        assert_eq!(idx.images.len(), 0, "side images excluded");
        let board: &BoardRecord = &idx.boards[0];
        assert_eq!(board.sides_label(), "Front + Back");
        assert!(board.is_aligned());

        // Card summarisation mirrors what build_cards does for a board.
        let b = &lib.index.boards[0];
        let dims = b
            .front
            .as_ref()
            .map(|s| format!("{}×{}", s.width, s.height));
        assert_eq!(dims.as_deref(), Some("40×30"));
        assert!(b.is_aligned());
        assert_eq!(short_date("20261228_120001"), "2026-12-28 12:00");

        // Filtered entries: board only under Boards, nothing under Images.
        let entries = lib.index.entries(LibraryFilter::Boards);
        assert_eq!(entries.len(), 1);
        match entries[0] {
            GalleryEntry::Board(b) => assert_eq!(b.id, id),
            _ => panic!("expected board entry"),
        }
        assert!(lib.index.entries(LibraryFilter::Images).is_empty());
        lib.filter = LibraryFilter::Videos;
        assert!(lib.index.entries(lib.filter).is_empty());
        let _ = lib.back_to_gallery();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_formatting() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(pretty_stamp("20261228_140500"), "2026-12-28 14:05 UTC");
        assert_eq!(pretty_stamp(""), "");
        assert_eq!(plural(1), "");
        assert_eq!(plural(2), "s");
        let r = contain_rect(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 100.0)),
            200.0,
            100.0,
        );
        assert!((r.width() - 100.0).abs() < 0.01 && (r.height() - 50.0).abs() < 0.01);
    }
}
