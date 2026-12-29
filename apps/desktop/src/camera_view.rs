//! Central canvas: document tab strip, live image with pan/zoom, canvas overlays
//! (corner marks, scale placeholder, frozen / REC pills, calipers), zoom cluster
//! and the floating contextual overlay toolbar.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, CentralPanel, Color32, CornerRadius, FontFamily, FontId, Frame,
    Label, Layout, Margin, Painter, PointerButton, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Ui, UiBuilder, Vec2,
};
use om_measure::Calibration;

use crate::app::{OpenMicroApp, Workspace, MAX_ZOOM, MIN_ZOOM};
use crate::focus_helper::paint_focus_bars;
use crate::icons::{self, Icon};
use crate::marking::{
    format_microns_per_px, CaliperKind, CanvasPending, CanvasTarget, Tool, TraceSnap,
    ViewTransform, TRACE_PALETTE, TRACE_PALETTE_NAMES,
};
use crate::marking::trace_ink_hex;
use crate::session::SessionStatus;
use crate::theme::{alpha, overlay, Palette};
use crate::widgets;

// The canvas is always dark, so chips painted on it use fixed dark-surface
// colours instead of the (possibly light) UI palette.
const CHIP_BG: Color32 = Color32::from_rgb(0x15, 0x17, 0x1A);
const CANVAS_TEXT: Color32 = Color32::from_rgb(0xEC, 0xEE, 0xF0);
const CANVAS_TEXT_DIM: Color32 = Color32::from_rgb(0xA3, 0xA9, 0xB0);
const ACCENT: Color32 = Color32::from_rgb(0xC9, 0xF2, 0x6B);

impl OpenMicroApp {
    // -----------------------------------------------------------------------
    // Central panel plumbing
    // -----------------------------------------------------------------------

    /// Chrome-free canvas used by Tab ("hide interface") mode.
    pub fn focus_only_ui(&mut self, ui: &mut Ui) {
        let p = self.palette();
        CentralPanel::default()
            .frame(Frame::new().fill(p.canvas).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                self.ui_canvas(ui);
            });
        egui::Area::new(egui::Id::unique("om_focus_hint"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_TOP, vec2(0.0, 12.0))
            .interactable(false)
            .show(ui.ctx(), |ui| {
                Frame::new()
                    .fill(alpha(CHIP_BG, 220))
                    .stroke(Stroke::new(1.0, alpha(Color32::from_white_alpha(255), 26)))
                    .corner_radius(12)
                    .inner_margin(Margin::symmetric(12, 4))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Tab — show interface")
                                .size(10.5)
                                .color(CANVAS_TEXT_DIM),
                        );
                    });
            });
    }

    pub fn ui_central(&mut self, ui: &mut Ui) {
        let p = self.palette();
        CentralPanel::default()
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                // The Library rail tab replaces the live canvas (and its doc
                // tab strip) with the gallery / board / image viewer; the
                // camera keeps running in the background.
                if self.library_active() {
                    self.ui_library_central(ui);
                    return;
                }
                if self.workspace != Workspace::Analysis && !self.is_solder() {
                    self.ui_doc_tabs(ui);
                }
                self.ui_canvas(ui);
            });
    }

    /// Document tab strip: pinned `Live` tab with a live-state dot.
    fn ui_doc_tabs(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, p.window);
        painter.line_segment(
            [
                pos2(rect.left(), rect.bottom() - 0.5),
                pos2(rect.right(), rect.bottom() - 0.5),
            ],
            Stroke::new(1.0, p.line),
        );

        let font = FontId::new(12.5, FontFamily::Proportional);
        let galley = painter.layout_no_wrap("Live".to_owned(), font, p.text);
        let tab_w = 16.0 + 8.0 + 5.0 + galley.size().x + 14.0;
        let tab = Rect::from_min_size(
            pos2(rect.left() + 8.0, rect.top() + 6.0),
            vec2(tab_w, rect.height() - 6.0),
        );
        let round = CornerRadius {
            nw: 7,
            ne: 7,
            sw: 0,
            se: 0,
        };
        painter.rect_filled(tab, round, p.raised);
        painter.rect_stroke(tab, round, Stroke::new(1.0, p.line_soft), StrokeKind::Inside);
        let dot_color = match &self.session.status {
            SessionStatus::Live => overlay::SUCCESS,
            SessionStatus::NoFrames => overlay::WARNING,
            SessionStatus::Closed => p.text_faint,
            SessionStatus::Error(_) => overlay::DANGER,
        };
        painter.circle_filled(pos2(tab.left() + 14.0, tab.center().y - 1.0), 3.2, dot_color);
        painter.galley(
            pos2(
                tab.left() + 23.0,
                tab.center().y - 1.0 - galley.size().y * 0.5,
            ),
            galley,
            p.text,
        );
        painter.rect_filled(
            Rect::from_min_size(pos2(tab.left(), tab.bottom() - 2.0), vec2(tab.width(), 2.0)),
            0.0,
            p.accent,
        );

        let right_text = if self.workspace == Workspace::Analysis {
            "Analysis preview".to_string()
        } else {
            format!(
                "{} · {}",
                self.session.camera_name(),
                self.session.format_summary()
            )
        };
        painter.text(
            pos2(rect.right() - 12.0, rect.center().y - 1.0),
            Align2::RIGHT_CENTER,
            right_text,
            FontId::new(10.5, FontFamily::Monospace),
            p.text_faint,
        );
    }

    // -----------------------------------------------------------------------
    // Canvas
    // -----------------------------------------------------------------------

    pub fn ui_canvas(&mut self, ui: &mut Ui) {
        self.ui_canvas_for(ui, CanvasTarget::Main);
    }

    /// Shared camera canvas for a viewport: the main window canvas and the
    /// mirrored popout window paint the same live/frozen frame, overlays and
    /// floating UI. The caller swaps in the target's own `CanvasState` and
    /// DPI (`ppp`) around a popout render.
    pub fn ui_canvas_for(&mut self, ui: &mut Ui, target: CanvasTarget) {
        let p = self.palette();
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point().max(0.5);
        self.ppp = ppp;

        let rect = ui.available_rect_before_wrap();
        if rect.width() < 8.0 || rect.height() < 8.0 {
            return;
        }
        // Board Scan Preview mode: the central canvas shows the stitched scan
        // with the live camera as a translucent ghost. With no tiles yet the
        // normal live canvas is kept (plus a notice badge below).
        if self.board_scan.mode_active
            && self.board_scan.preview_mode
            && self.board_scan.active().tile_count() > 0
        {
            self.ui_board_scan_preview_canvas(ui, rect);
            return;
        }
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        self.canvas.last_rect = rect;

        // ---- Image geometry, fit handling ---------------------------------
        let img = self.session.displayed.clone();
        let dims = img.as_ref().map(|f| [f.width, f.height]);
        if let Some(d) = dims {
            if d != self.canvas.last_dims {
                self.canvas.last_dims = d;
                self.canvas.fit_requested = true;
                self.canvas.pan = Vec2::ZERO;
            }
        }
        let pad = 28.0;
        let fit_zoom = dims
            .map(|[w, h]| {
                let aw = (rect.width() - pad * 2.0).max(32.0);
                let ah = (rect.height() - pad * 2.0).max(32.0);
                ppp * (aw / w.max(1) as f32).min(ah / h.max(1) as f32)
            })
            .unwrap_or(1.0);
        self.canvas.fit_zoom = fit_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if (self.canvas.fit_requested || self.canvas.fit_active) && dims.is_some() {
            // Fit mode also tracks canvas resizes so the whole frame stays visible.
            self.canvas.zoom = self.canvas.fit_zoom;
            self.canvas.pan = Vec2::ZERO;
            self.canvas.fit_requested = false;
            self.canvas.fit_active = true;
        }

        // ---- Input: tools, pan, zoom, clicks ------------------------------
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let pointer_in = pointer.filter(|pos| rect.contains(*pos));

        // Floating-overlay rectangles are computed up front so canvas clicks
        // that land on the toolbar / zoom cluster never create geometry.
        let show_toolbar = self.workspace == Workspace::Live
            && (!self.is_solder() || self.mark.tool != Tool::Select);
        let zoom_rect = Rect::from_min_size(
            pos2(rect.right() - 12.0 - 146.0, rect.top() + 12.0),
            vec2(146.0, 30.0),
        );
        let hud_w = if show_toolbar && self.mark.tool == Tool::QuickCaliper {
            Some(296.0)
        } else if show_toolbar && self.mark.tool == Tool::Trace {
            Some(215.0)
        } else {
            None
        };
        let (bar_rect, hud_rect) = overlay_toolbar_geom(rect, hud_w);
        let trace_popover_rect = hud_rect.and_then(|h| {
            (show_toolbar && self.mark.tool == Tool::Trace && self.mark.trace.swatch_open)
                .then(|| trace_swatch_popover_geom(h))
        });
        self.mark.overlay_blocks.clear();
        self.mark.overlay_blocks.push(zoom_rect.expand(3.0));
        if show_toolbar {
            self.mark.overlay_blocks.push(bar_rect.expand(3.0));
            if let Some(h) = hud_rect {
                self.mark.overlay_blocks.push(h.expand(3.0));
            }
            if let Some(p) = trace_popover_rect {
                self.mark.overlay_blocks.push(p.expand(3.0));
            }
        }

        let dims_arr = dims.unwrap_or([1, 1]);
        let scale = self.point_scale();
        let tr_pre = ViewTransform::new(rect, self.canvas.pan, dims_arr, scale);
        let tool_consumed_drag =
            self.canvas_tool_input(&response, tr_pre, dims_arr, pointer, target);

        let primary_down = response.dragged_by(PointerButton::Primary);
        let middle_down = response.dragged_by(PointerButton::Middle);
        let pan_drag = middle_down
            || (primary_down
                && !tool_consumed_drag
                && (self.mark.tool == Tool::Select || self.mark.calib_picking));
        if pan_drag {
            let delta = response.drag_delta();
            if delta != Vec2::ZERO && dims.is_some() {
                self.canvas.pan += delta;
                self.canvas.fit_requested = false;
                self.canvas.fit_active = false;
                self.clamp_pan(rect);
            }
        }
        if pointer_in.is_some() && dims.is_some() {
            let (scroll, zoom_delta) = ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let mut factor = zoom_delta;
            if scroll.abs() > 0.01 {
                factor *= (scroll * 0.0022).exp();
            }
            if (factor - 1.0).abs() > 1e-4 {
                self.zoom_by(factor, pointer_in);
            }
        }
        let scale = self.point_scale();
        let tr = ViewTransform::new(rect, self.canvas.pan, dims_arr, scale);
        let img_rect = dims.map(|_| tr.img_rect);

        // ---- Backplate -----------------------------------------------------
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, p.canvas);
        paint_dot_grid(&painter, rect);

        // ---- Image + static overlays --------------------------------------
        let mut image_drawn = false;
        if let (Some(frame), Some(ir)) = (&img, img_rect) {
            let dims_match =
                self.session.tex_size == [frame.width as usize, frame.height as usize];
            if let (Some(tex), true) = (&self.session.texture, dims_match) {
                painter.rect_filled(
                    ir.expand(1.0).translate(vec2(0.0, 3.0)),
                    0.0,
                    Color32::from_black_alpha(96),
                );
                painter.image(
                    tex.id(),
                    ir,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                painter.rect_stroke(
                    ir,
                    0.0,
                    Stroke::new(1.0, Color32::from_white_alpha(28)),
                    StrokeKind::Outside,
                );
                paint_corner_marks(&painter, ir);
                image_drawn = true;
            }
        }

        // ---- Annotations, calibrated calipers and pending gestures --------
        if img_rect.is_some() {
            self.paint_annotations(&painter, tr);
            self.paint_measurements(&painter, tr);
            let shift = ctx.input(|i| i.modifiers.shift);
            self.paint_pending(&painter, tr, pointer_in, dims_arr, shift);
        }

        // ---- Crosshair while an overlay tool / calibration pick is armed ---
        if self.mark.tool != Tool::Select || self.mark.calib_picking {
            if let Some(pos) = pointer_in {
                let st = Stroke::new(1.0, alpha(overlay::MEASUREMENT, 90));
                painter.line_segment(
                    [pos2(rect.left(), pos.y), pos2(rect.right(), pos.y)],
                    st,
                );
                painter.line_segment([pos2(pos.x, rect.top()), pos2(pos.x, rect.bottom())], st);
                painter.circle_stroke(pos, 9.0, Stroke::new(1.0, alpha(overlay::MEASUREMENT, 160)));
            }
        }

        // ---- Canvas-corner HUD: scale placeholder, frozen, REC ------------
        if image_drawn {
            paint_scale_placeholder(&painter, rect, self.mark.calibration.as_ref());
        }

        if self.frozen && image_drawn {
            paint_badge(
                &painter,
                pos2(rect.center().x, rect.top() + 24.0),
                "FROZEN · camera keeps running",
                ACCENT,
                alpha(CHIP_BG, 238),
                Some(alpha(ACCENT, 140)),
                Some(Icon::Freeze),
                false,
            );
        }

        if let Some(rec) = self.session.recording().filter(|r| r.active) {
            let secs = self.rec_elapsed() as u32;
            let text = format!(
                "REC {:02}:{:02} · {}",
                secs / 60,
                secs % 60,
                crate::recording::encoder_tag(&rec.info)
            );
            let w = painter
                .layout_no_wrap(text.clone(), FontId::new(10.5, FontFamily::Monospace), overlay::DANGER)
                .size()
                .x
                + 17.0
                + 22.0;
            paint_badge(
                &painter,
                pos2(rect.right() - 14.0 - w * 0.5, rect.top() + 24.0),
                &text,
                overlay::DANGER,
                alpha(CHIP_BG, 238),
                Some(alpha(overlay::DANGER, 160)),
                Some(Icon::Record),
                true,
            );
        }

        if self.board_scan.mode_active {
            let side = self.board_scan.active_side;
            let n = self.board_scan.tile_count(side);
            let text = if self.board_scan.preview_mode {
                format!(
                    "PREVIEW MODE · capture the first tile (F7) to show the scan · {}",
                    side.label().to_uppercase()
                )
            } else {
                format!(
                    "BOARD SCAN · {} · {} tile{}",
                    side.label().to_uppercase(),
                    n,
                    if n == 1 { "" } else { "s" }
                )
            };
            let w = painter
                .layout_no_wrap(
                    text.clone(),
                    FontId::new(11.5, FontFamily::Proportional),
                    ACCENT,
                )
                .size()
                .x
                + 17.0
                + 22.0;
            let cx = rect.left() + 14.0 + w * 0.5;
            paint_badge(
                &painter,
                pos2(cx, rect.top() + 24.0),
                &text,
                ACCENT,
                alpha(CHIP_BG, 238),
                Some(alpha(ACCENT, 140)),
                Some(Icon::Layers),
                false,
            );
            if n > 0 && self.time - self.board_capture_flash < 1.2 {
                paint_badge(
                    &painter,
                    pos2(cx, rect.top() + 54.0),
                    &format!("Tile {n} captured"),
                    overlay::SUCCESS,
                    alpha(CHIP_BG, 238),
                    Some(alpha(overlay::SUCCESS, 150)),
                    Some(Icon::Check),
                    false,
                );
            }
        }

        if self.workspace == Workspace::Analysis {
            paint_badge(
                &painter,
                pos2(rect.center().x, rect.top() + 24.0),
                "ANALYSIS · live preview · Library left · Process right",
                overlay::MEASUREMENT,
                alpha(CHIP_BG, 235),
                Some(alpha(overlay::MEASUREMENT, 130)),
                Some(Icon::Info),
                false,
            );
        }

        // ---- Focus helper HUD (Solder preset / chrome-free focus mode) -----
        if image_drawn && (self.is_solder() || self.focus_mode) {
            self.paint_focus_hud(&painter, rect);
        }

        // ---- Waiting / error states ---------------------------------------
        if !image_drawn {
            let (title, color) = match &self.session.status {
                SessionStatus::Error(e) => (format!("Camera error — {e}"), overlay::DANGER),
                SessionStatus::NoFrames => ("No frames from the camera".to_string(), overlay::WARNING),
                SessionStatus::Closed => ("Camera stopped".to_string(), CANVAS_TEXT_DIM),
                SessionStatus::Live => ("Waiting for frames…".to_string(), CANVAS_TEXT_DIM),
            };
            painter.text(
                rect.center() - vec2(0.0, 10.0),
                Align2::CENTER_CENTER,
                title,
                FontId::new(13.0, FontFamily::Proportional),
                color,
            );
            painter.text(
                rect.center() + vec2(0.0, 12.0),
                Align2::CENTER_CENTER,
                format!(
                    "{} · {}",
                    self.session.camera_name(),
                    self.session.format_summary()
                ),
                FontId::new(11.0, FontFamily::Monospace),
                alpha(CANVAS_TEXT_DIM, 170),
            );
        } else if self.session.status == SessionStatus::NoFrames {
            // Keep the last frame visible but dim it with an inline notice.
            painter.rect_filled(rect, 0.0, alpha(Color32::from_black_alpha(255), 130));
            let card = Rect::from_center_size(rect.center() - vec2(0.0, 20.0), vec2(380.0, 66.0));
            painter.rect_filled(card, CornerRadius::same(8), alpha(CHIP_BG, 242));
            painter.rect_stroke(
                card,
                CornerRadius::same(8),
                Stroke::new(1.0, alpha(overlay::WARNING, 140)),
                StrokeKind::Inside,
            );
            painter.text(
                pos2(card.center().x, card.top() + 22.0),
                Align2::CENTER_CENTER,
                "No frames from camera",
                FontId::new(13.0, FontFamily::Proportional),
                overlay::WARNING,
            );
            painter.text(
                pos2(card.center().x, card.top() + 43.0),
                Align2::CENTER_CENTER,
                "Keeping the last frame — retrying automatically",
                FontId::new(11.0, FontFamily::Proportional),
                CANVAS_TEXT_DIM,
            );
        }

        // ---- Floating UI: zoom cluster (top-right) ------------------------
        let dp = Palette::dark(); // canvas overlays stay dark in both themes
        self.ui_zoom_cluster(ui, zoom_rect, &dp);

        // ---- Floating UI: marking palette + caliper HUD (bottom-centre) ----
        if show_toolbar {
            self.ui_overlay_toolbar(ui, &painter, rect, &dp, bar_rect, hud_rect);
        }

        // ---- Inline label editor for a fresh callout / text ----------------
        self.ui_text_entry(&ctx, tr, rect, target);
    }

    /// Board Scan Preview mode canvas: the stitched scan preview as the base
    /// layer and the live camera as a translucent ghost, attached in place as
    /// soon as a live feature match exists. No marking tools / calipers / HUD
    /// are painted here. Works for the main canvas and the popout (the caller
    /// swaps `self.canvas` and `self.ppp` for the popout).
    fn ui_board_scan_preview_canvas(&mut self, ui: &mut Ui, rect: Rect) {
        let p = self.palette();
        let ctx = ui.ctx().clone();
        let dp = Palette::dark();
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        self.canvas.last_rect = rect;

        self.board_scan.ensure_preview();
        let idx = self.board_scan.active_side.index();
        let side_kind = self.board_scan.active_side;
        let tile_count = self.board_scan.tile_count(side_kind);
        let tex = self.scan_preview_texture(&ctx, idx);
        let dims = tex.map(|(_, d)| d);

        // ---- Fit handling (against the scan preview dimensions) -----------
        if let Some(d) = dims {
            if d != self.canvas.last_dims {
                self.canvas.last_dims = d;
                self.canvas.fit_requested = true;
                self.canvas.pan = Vec2::ZERO;
            }
        }
        let pad = 28.0;
        let fit_zoom = dims
            .map(|[w, h]| {
                let aw = (rect.width() - pad * 2.0).max(32.0);
                let ah = (rect.height() - pad * 2.0).max(32.0);
                self.ppp * (aw / w.max(1) as f32).min(ah / h.max(1) as f32)
            })
            .unwrap_or(1.0);
        self.canvas.fit_zoom = fit_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if (self.canvas.fit_requested || self.canvas.fit_active) && dims.is_some() {
            self.canvas.zoom = self.canvas.fit_zoom;
            self.canvas.pan = Vec2::ZERO;
            self.canvas.fit_requested = false;
            self.canvas.fit_active = true;
        }

        // ---- Input: pan + zoom only (no tool interaction in preview mode) --
        let zoom_rect = Rect::from_min_size(
            pos2(rect.right() - 12.0 - 146.0, rect.top() + 12.0),
            vec2(146.0, 30.0),
        );
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let pointer_in = pointer.filter(|pos| rect.contains(*pos));
        let dims_arr = dims.unwrap_or([1, 1]);
        let grabbing =
            response.dragged_by(PointerButton::Primary) || response.dragged_by(PointerButton::Middle);
        let over_overlay = pointer_in.is_some_and(|pos| zoom_rect.expand(3.0).contains(pos));
        if grabbing && dims.is_some() && !over_overlay {
            let delta = response.drag_delta();
            if delta != Vec2::ZERO {
                self.canvas.pan += delta;
                self.canvas.fit_requested = false;
                self.canvas.fit_active = false;
                self.clamp_pan_for_dims(rect, dims_arr);
            }
        }
        if let Some(pos) = pointer_in.filter(|_| !over_overlay && dims.is_some()) {
            let (scroll, zoom_delta) = ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let mut factor = zoom_delta;
            if scroll.abs() > 0.01 {
                factor *= (scroll * 0.0022).exp();
            }
            if (factor - 1.0).abs() > 1e-4 {
                self.zoom_canvas_about_dims(factor, Some(pos), rect, dims_arr);
            }
        }
        if response.double_clicked() && dims.is_some() {
            self.canvas.fit_requested = true;
        }
        let _ = response.on_hover_cursor(if grabbing {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        });

        let scale = self.point_scale();
        let tr = ViewTransform::new(rect, self.canvas.pan, dims_arr, scale);
        let img_rect = dims.map(|_| tr.img_rect);

        // ---- Backplate + scan preview --------------------------------------
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, p.canvas);
        paint_dot_grid(&painter, rect);

        if let (Some((tex_id, _)), Some(ir)) = (tex, img_rect) {
            painter.rect_filled(
                ir.expand(1.0).translate(vec2(0.0, 3.0)),
                0.0,
                Color32::from_black_alpha(96),
            );
            painter.image(
                tex_id,
                ir,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            painter.rect_stroke(
                ir,
                0.0,
                Stroke::new(1.0, Color32::from_white_alpha(28)),
                StrokeKind::Outside,
            );
            paint_corner_marks(&painter, ir);
        } else {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Scan preview unavailable — capture/reset side",
                FontId::new(12.5, FontFamily::Proportional),
                overlay::WARNING,
            );
        }

        // ---- Ghost live layer ----------------------------------------------
        let opacity = self
            .board_scan
            .preview_opacity
            .clamp(crate::board_scan::PREVIEW_OPACITY_MIN, crate::board_scan::PREVIEW_OPACITY_MAX);
        let live = self.session.displayed.clone();
        let live_tex = live.as_ref().and_then(|f| {
            let matches = self.session.tex_size == [f.width as usize, f.height as usize];
            self.session.texture.as_ref().filter(|_| matches).map(|t| t.id())
        });
        let mut status = PreviewGhostStatus::NoFrame;
        if let (Some(frame), Some(live_tex), Some(ir), Some(pv_dims)) =
            (live.as_ref(), live_tex, img_rect, dims)
        {
            let live_dims = [frame.width, frame.height];
            let match_now = self
                .board_scan
                .valid_preview_match()
                .cloned();
            if let Some(m) = match_now {
                let (origin, full) = {
                    let s = &self.board_scan.sides[idx].session;
                    (s.canvas_origin(), s.canvas_size())
                };
                let fp = crate::board_scan::preview_match_footprint(
                    &m.transform,
                    live_dims,
                    origin,
                    full,
                    pv_dims,
                );
                let pts: [Pos2; 4] = [
                    tr.image_to_screen(fp[0]),
                    tr.image_to_screen(fp[1]),
                    tr.image_to_screen(fp[2]),
                    tr.image_to_screen(fp[3]),
                ];
                let uv = [
                    pos2(0.0, 0.0),
                    pos2(1.0, 0.0),
                    pos2(1.0, 1.0),
                    pos2(0.0, 1.0),
                ];
                let tint = Color32::from_white_alpha((opacity * 255.0).round() as u8);
                let mut mesh = egui::Mesh::with_texture(live_tex);
                for i in 0..4 {
                    mesh.vertices.push(egui::epaint::Vertex {
                        pos: pts[i],
                        uv: uv[i],
                        color: tint,
                    });
                }
                mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
                painter.add(egui::Shape::mesh(mesh));
                // Thin outline around the attached live footprint (dark
                // under-stroke + accent line so it reads over any image).
                let line = [pts[0], pts[1], pts[2], pts[3], pts[0]];
                for w in line.windows(2) {
                    painter.line_segment(
                        [w[0], w[1]],
                        Stroke::new(3.2, Color32::from_black_alpha(110)),
                    );
                }
                for w in line.windows(2) {
                    painter.line_segment([w[0], w[1]], Stroke::new(1.6, ACCENT));
                }
                status = PreviewGhostStatus::Attached {
                    inliers: m.inliers,
                    confidence: m.confidence,
                    phase: m.method == om_stitch::AlignmentMethod::PhaseCorrelation,
                };
            } else {
                // Unaligned ghost: contained inside the scan image, centred,
                // lower alpha + warning outline.
                let s = (ir.width() / live_dims[0].max(1) as f32)
                    .min(ir.height() / live_dims[1].max(1) as f32);
                let size = vec2(
                    live_dims[0] as f32 * s,
                    live_dims[1] as f32 * s,
                );
                let ghost_rect = Rect::from_center_size(ir.center(), size);
                let tint =
                    Color32::from_white_alpha(((opacity * 0.65).clamp(0.0, 1.0) * 255.0).round() as u8);
                let mut mesh = egui::Mesh::with_texture(live_tex);
                mesh.add_rect_with_uv(
                    ghost_rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    tint,
                );
                painter.add(egui::Shape::mesh(mesh));
                painter.rect_stroke(
                    ghost_rect,
                    0.0,
                    Stroke::new(1.2, alpha(overlay::WARNING, 150)),
                    StrokeKind::Inside,
                );
                status = PreviewGhostStatus::Searching;
            }
        }

        // ---- Overlay badges (kept uncluttered) -----------------------------
        let title = format!(
            "PREVIEW · {} · {} tile{}",
            side_kind.label().to_uppercase(),
            tile_count,
            if tile_count == 1 { "" } else { "s" }
        );
        let w = painter
            .layout_no_wrap(
                title.clone(),
                FontId::new(11.5, FontFamily::Proportional),
                ACCENT,
            )
            .size()
            .x
            + 17.0
            + 22.0;
        let cx = rect.left() + 14.0 + w * 0.5;
        paint_badge(
            &painter,
            pos2(cx, rect.top() + 24.0),
            &title,
            ACCENT,
            alpha(CHIP_BG, 238),
            Some(alpha(ACCENT, 140)),
            Some(Icon::Layers),
            false,
        );
        if tile_count > 0 && self.time - self.board_capture_flash < 1.2 {
            paint_badge(
                &painter,
                pos2(cx, rect.top() + 54.0),
                &format!("Tile {tile_count} captured"),
                overlay::SUCCESS,
                alpha(CHIP_BG, 238),
                Some(alpha(overlay::SUCCESS, 150)),
                Some(Icon::Check),
                false,
            );
        }

        // Status chip lower-centre, clear of the zoom cluster and image edge.
        let (status_text, status_fg) = match &status {
            PreviewGhostStatus::Attached {
                inliers,
                confidence,
                phase,
            } => (
                format!(
                    "Live attached · {inliers} inliers · conf {confidence:.2}{}",
                    if *phase { " · phase" } else { "" }
                ),
                overlay::SUCCESS,
            ),
            PreviewGhostStatus::Searching => (
                "Live ghost · searching for features…".to_string(),
                overlay::WARNING,
            ),
            PreviewGhostStatus::NoFrame => (
                "Waiting for live frame…".to_string(),
                overlay::WARNING,
            ),
        };
        paint_badge(
            &painter,
            pos2(rect.center().x, rect.bottom() - 28.0),
            &status_text,
            status_fg,
            alpha(CHIP_BG, 238),
            Some(alpha(status_fg, 140)),
            Some(match status {
                PreviewGhostStatus::Attached { .. } => Icon::Check,
                _ => Icon::Info,
            }),
            false,
        );

        // ---- Floating zoom cluster (top-right) ------------------------------
        self.ui_zoom_cluster(ui, zoom_rect, &dp);
        if dims.is_some() {
            self.clamp_pan_for_dims(rect, dims_arr);
        }
    }

    /// Compact focus meter HUD (Solder preset / focus mode): history bars,
    /// smoothed score and peak-hold, top-left over the canvas.
    fn paint_focus_hud(&self, painter: &Painter, rect: Rect) {
        let p = self.palette();
        let chip = Rect::from_min_size(
            pos2(rect.left() + 16.0, rect.top() + 16.0),
            vec2(336.0, 38.0),
        );
        painter.rect_filled(chip, CornerRadius::same(8), alpha(CHIP_BG, 236));
        painter.rect_stroke(
            chip,
            CornerRadius::same(8),
            Stroke::new(1.0, alpha(Color32::from_white_alpha(255), 28)),
            StrokeKind::Inside,
        );
        let bars = Rect::from_min_max(
            pos2(chip.left() + 10.0, chip.top() + 8.0),
            pos2(chip.left() + 122.0, chip.bottom() - 8.0),
        );
        paint_focus_bars(painter, bars, &self.focus, p.accent, alpha(p.text_faint, 40));
        let has = self.focus.has_data();
        let score_txt = if has {
            format!("focus {:.4}", self.focus.smoothed)
        } else {
            "focus —".to_string()
        };
        painter.text(
            pos2(bars.right() + 10.0, chip.center().y),
            Align2::LEFT_CENTER,
            score_txt,
            FontId::new(11.5, FontFamily::Monospace),
            CANVAS_TEXT,
        );
        if has {
            painter.text(
                pos2(chip.right() - 10.0, chip.center().y),
                Align2::RIGHT_CENTER,
                format!("peak {:.4}", self.focus.peak),
                FontId::new(10.0, FontFamily::Monospace),
                p.text_faint,
            );
        }
    }

    fn ui_zoom_cluster(&mut self, ui: &mut Ui, area: Rect, dp: &Palette) {
        let pct = self.zoom_text();
        ui.scope_builder(
            UiBuilder::new().max_rect(area).layout(Layout::left_to_right(Align::Center)),
            |ui| {
                Frame::new()
                    .fill(alpha(CHIP_BG, 228))
                    .stroke(Stroke::new(1.0, alpha(Color32::from_white_alpha(255), 28)))
                    .corner_radius(8)
                    .inner_margin(Margin::symmetric(4, 2))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
                        if widgets::icon_button(ui, dp, Icon::Minus, "Zoom out (−)", false, vec2(26.0, 24.0))
                            .clicked()
                        {
                            self.zoom_by(0.8, None);
                        }
                        let (label_rect, label_resp) =
                            ui.allocate_exact_size(vec2(52.0, 24.0), Sense::click());
                        ui.painter().text(
                            label_rect.center(),
                            Align2::CENTER_CENTER,
                            pct,
                            FontId::new(11.0, FontFamily::Monospace),
                            CANVAS_TEXT,
                        );
                        if label_resp.on_hover_text("Zoom level — click for 100% (1)").clicked() {
                            self.zoom_to_100();
                        }
                        if widgets::icon_button(ui, dp, Icon::Plus, "Zoom in (+)", false, vec2(26.0, 24.0))
                            .clicked()
                        {
                            self.zoom_by(1.25, None);
                        }
                        if widgets::icon_button(ui, dp, Icon::Fit, "Fit to view (F)", self.canvas.fit_active, vec2(26.0, 24.0))
                            .clicked()
                        {
                            self.fit_view();
                        }
                    });
            },
        );
    }

    fn ui_overlay_toolbar(
        &mut self,
        ui: &mut Ui,
        painter: &Painter,
        rect: Rect,
        dp: &Palette,
        bar_rect: Rect,
        hud_rect: Option<Rect>,
    ) {
        let button = 32.0;
        let gap = 4.0;

        // Hint chip above the toolbar (or above the caliper HUD) whenever a
        // tool or calibration pick is armed.
        let picking = self.mark.calib_picking;
        let swatch_popover = self.mark.tool == Tool::Trace && self.mark.trace.swatch_open;
        if (self.mark.tool != Tool::Select || picking) && !swatch_popover {
            let open_trace = matches!(self.mark.pending, CanvasPending::PathOpen { .. });
            let continue_hover = self.mark.tool == Tool::Trace
                && !open_trace
                && self.mark.trace_hover.is_some();
            let text: String = if picking {
                match self.mark.pending {
                    CanvasPending::CalibrationFirst { .. } => {
                        "Calibration: click the second point on the known length · Esc cancels".into()
                    }
                    _ => "Calibration: click two points on a known length · Esc cancels".into(),
                }
            } else if continue_hover {
                "Click to continue · Alt starts new".into()
            } else if self.mark.tool == Tool::AutoTrace && !self.frozen {
                "Auto trace: freeze the live view (Space), then click a trace · Esc cancels".into()
            } else {
                self.mark.tool.hint().to_string()
            };
            let color = if picking {
                overlay::SUCCESS
            } else if self.mark.tool.paints_calipers() {
                overlay::MEASUREMENT
            } else {
                overlay::WARNING
            };
            let max_w = (rect.width() - 56.0).min(520.0).max(160.0);
            let galley = painter.layout(
                text,
                FontId::new(11.0, FontFamily::Proportional),
                color,
                max_w,
            );
            let size = galley.size() + vec2(24.0, 12.0);
            let above = hud_rect.map(|h| h.top()).unwrap_or(bar_rect.top()) - 8.0;
            let chip = Rect::from_center_size(
                pos2(rect.center().x, above - size.y * 0.5),
                size,
            );
            painter.rect_filled(chip, CornerRadius::same(10), alpha(CHIP_BG, 238));
            painter.rect_stroke(
                chip,
                CornerRadius::same(10),
                Stroke::new(1.0, alpha(color, 150)),
                StrokeKind::Inside,
            );
            painter.galley(
                pos2(chip.left() + 12.0, chip.top() + 6.0),
                galley,
                color,
            );
        }

        // Quick Caliper HUD: kind segmented control + pin toggle.
        if let Some(h) = hud_rect {
            if self.mark.tool == Tool::QuickCaliper {
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(h)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    Frame::new()
                        .fill(alpha(CHIP_BG, 242))
                        .stroke(Stroke::new(1.0, alpha(overlay::MEASUREMENT, 120)))
                        .corner_radius(10)
                        .inner_margin(Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                            ui.label(
                                RichText::new("Caliper")
                                    .size(10.5)
                                    .color(CANVAS_TEXT_DIM),
                            );
                            let mut kind = self.mark.caliper_kind;
                            if widgets::segmented(ui, dp, &mut kind, &CaliperKind::ALL) {
                                self.mark.caliper_kind = kind;
                            }
                            let target = self
                                .mark
                                .selected_measurement
                                .or_else(|| self.mark.measurements.measurements.last().map(|m| m.id));
                            let pinned = target.map(|id| self.mark.is_pinned(id)).unwrap_or(false);
                            let tip = if pinned {
                                "Unpin last measurement (K)"
                            } else {
                                "Pin last measurement (K)"
                            };
                            if widgets::icon_button(ui, dp, Icon::Pin, tip, pinned, vec2(28.0, 24.0))
                                .clicked()
                            {
                                self.pin_last_measurement();
                            }
                            let (chip, ok) = self.mark.calibration_chip();
                            let c = if ok { overlay::SUCCESS } else { overlay::WARNING };
                            let resp = ui
                                .add(
                                    Label::new(
                                        RichText::new(if ok { chip } else { "px".into() })
                                            .size(10.0)
                                            .color(c),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(if ok {
                                    "Calibration — click to open"
                                } else {
                                    "Not calibrated — click to open calibration"
                                });
                            if resp.clicked() {
                                self.mark.calib_window = true;
                            }
                        });
                },
            );
            } else if self.mark.tool == Tool::Trace {
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(h)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        Frame::new()
                            .fill(alpha(CHIP_BG, 242))
                            .stroke(Stroke::new(1.0, alpha(ACCENT, 110)))
                            .corner_radius(10)
                            .inner_margin(Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                                let cur = self.mark.trace_hud_color();
                                let c = Color32::from_rgb(cur[0], cur[1], cur[2]);
                                let (rect, resp) =
                                    ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                                let hovered = resp.hovered();
                                let sw = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
                                ui.painter().rect_filled(sw, CornerRadius::same(4), c);
                                ui.painter().rect_stroke(
                                    sw,
                                    CornerRadius::same(4),
                                    Stroke::new(
                                        1.0,
                                        if hovered {
                                            ACCENT
                                        } else {
                                            alpha(Color32::from_white_alpha(255), 90)
                                        },
                                    ),
                                    StrokeKind::Inside,
                                );
                                if resp
                                    .on_hover_text("Path color — click to choose")
                                    .clicked()
                                {
                                    self.mark.trace.swatch_open = !self.mark.trace.swatch_open;
                                }
                                let (dr, _) =
                                    ui.allocate_exact_size(vec2(1.0, 18.0), Sense::hover());
                                ui.painter().rect_filled(
                                    dr,
                                    0.0,
                                    alpha(Color32::from_white_alpha(255), 36),
                                );
                                let mut snap = self.mark.trace.snap;
                                if widgets::segmented(ui, dp, &mut snap, &TraceSnap::ALL) {
                                    self.mark.trace.snap = snap;
                                }
                            });
                    },
                );
            }
        }

        ui.scope_builder(
            UiBuilder::new()
                .max_rect(bar_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                Frame::new()
                    .fill(alpha(CHIP_BG, 240))
                    .stroke(Stroke::new(1.0, alpha(Color32::from_white_alpha(255), 30)))
                    .corner_radius(10)
                    .inner_margin(Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
                        for tool in Tool::ALL {
                            let active = self.mark.tool == tool;
                            let tip = format!(
                                "{} ({}) — {}",
                                tool.label(),
                                tool.shortcut(),
                                tool.hint()
                            );
                            if widgets::icon_button(
                                ui,
                                dp,
                                tool_icon(tool),
                                &tip,
                                active,
                                vec2(button, 28.0),
                            )
                            .clicked()
                            {
                                self.set_tool(tool);
                            }
                        }
                    });
            },
        );

        // Trace swatch popover above the Trace HUD.
        if self.mark.tool == Tool::Trace && self.mark.trace.swatch_open {
            if let Some(h) = hud_rect {
                let pop = trace_swatch_popover_geom(h);
                let cur = self.mark.trace_hud_color();
                let mut picked: Option<[u8; 3]> = None;
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(pop)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        Frame::new()
                            .fill(alpha(CHIP_BG, 246))
                            .stroke(Stroke::new(1.0, alpha(ACCENT, 120)))
                            .corner_radius(9)
                            .inner_margin(Margin::symmetric(8, 7))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                                for (i, rgb) in TRACE_PALETTE.iter().enumerate() {
                                    let (rect, resp) =
                                        ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                                    let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                                    ui.painter().rect_filled(rect, CornerRadius::same(5), col);
                                    ui.painter().rect_stroke(
                                        rect,
                                        CornerRadius::same(5),
                                        Stroke::new(
                                            1.0,
                                            alpha(Color32::from_white_alpha(255), 70),
                                        ),
                                        StrokeKind::Inside,
                                    );
                                    if *rgb == cur {
                                        ui.painter().rect_stroke(
                                            rect.expand(2.0),
                                            CornerRadius::same(6),
                                            Stroke::new(1.8, ACCENT),
                                            StrokeKind::Outside,
                                        );
                                        icons::paint(
                                            ui.painter(),
                                            Rect::from_center_size(rect.center(), Vec2::splat(11.0)),
                                            Icon::Check,
                                            CHIP_BG,
                                            2.0,
                                        );
                                    }
                                    let tip = format!(
                                        "{} · {}",
                                        TRACE_PALETTE_NAMES[i],
                                        trace_ink_hex(*rgb)
                                    );
                                    if resp.on_hover_text(tip).clicked() {
                                        picked = Some(*rgb);
                                    }
                                }
                            });
                    },
                );
                if let Some(rgb) = picked {
                    self.mark.pick_trace_color(rgb);
                }
            }
        }
    }
}

/// Geometry of the bottom-centre marking palette and optional HUD (width
/// selected by the caller: caliper HUD or Trace HUD).
fn overlay_toolbar_geom(rect: Rect, hud_width: Option<f32>) -> (Rect, Option<Rect>) {
    let button = 32.0;
    let gap = 4.0;
    let n = Tool::ALL.len() as f32;
    let bar_w = n * button + (n - 1.0) * gap + 12.0;
    let bar_h = 36.0;
    let bar_rect = Rect::from_min_size(
        pos2(rect.center().x - bar_w * 0.5, rect.bottom() - 14.0 - bar_h),
        vec2(bar_w, bar_h),
    );
    let hud_rect = hud_width.map(|w| {
        let h = 34.0;
        Rect::from_center_size(
            pos2(rect.center().x, bar_rect.top() - 8.0 - h * 0.5),
            vec2(w, h),
        )
    });
    (bar_rect, hud_rect)
}

/// Trace swatch popover rectangle (above its HUD).
pub fn trace_swatch_popover_geom(hud: Rect) -> Rect {
    let w = 180.0;
    let h = 38.0;
    Rect::from_min_size(pos2(hud.left(), hud.top() - 6.0 - h), vec2(w, h))
}

// ---------------------------------------------------------------------------
// Canvas painting helpers
// ---------------------------------------------------------------------------

fn tool_icon(tool: Tool) -> Icon {
    match tool {
        Tool::Select => Icon::Cursor,
        Tool::Callout => Icon::Callout,
        Tool::Text => Icon::Text,
        Tool::Highlight => Icon::Highlight,
        Tool::Arrow => Icon::Arrow,
        Tool::Pin => Icon::Pin,
        Tool::Trace => Icon::Trace,
        Tool::AutoTrace => Icon::AutoTrace,
        Tool::QuickCaliper => Icon::Caliper,
    }
}

/// Faint dot grid on the canvas surround (the only texture on the backplate).
fn paint_dot_grid(painter: &Painter, rect: Rect) {
    let step = 28.0;
    let color = Color32::from_white_alpha(16);
    let mut y = rect.top() + step * 0.5;
    while y < rect.bottom() {
        let mut x = rect.left() + step * 0.5;
        while x < rect.right() {
            painter.circle_filled(pos2(x, y), 0.8, color);
            x += step;
        }
        y += step;
    }
}

/// Cyan corner brackets just outside the image plus small edge ticks.
fn paint_corner_marks(painter: &Painter, ir: Rect) {
    let len = 12.0;
    let off = 5.0;
    let color = alpha(overlay::MEASUREMENT, 175);
    let key = Stroke::new(3.2, alpha(Color32::from_black_alpha(255), 110));
    let st = Stroke::new(1.5, color);
    let corners = [
        (pos2(ir.left() - off, ir.top() - off), vec2(1.0, 0.0), vec2(0.0, 1.0)),
        (pos2(ir.right() + off, ir.top() - off), vec2(-1.0, 0.0), vec2(0.0, 1.0)),
        (pos2(ir.right() + off, ir.bottom() + off), vec2(-1.0, 0.0), vec2(0.0, -1.0)),
        (pos2(ir.left() - off, ir.bottom() + off), vec2(1.0, 0.0), vec2(0.0, -1.0)),
    ];
    for (origin, dx, dy) in corners {
        for seg in [[origin, origin + dx * len], [origin, origin + dy * len]] {
            painter.line_segment(seg, key);
            painter.line_segment(seg, st);
        }
    }
    // Edge midpoint ticks hugging the image border.
    let tick = Stroke::new(1.2, alpha(overlay::MEASUREMENT, 150));
    let tl = 5.0;
    for (p, dir) in [
        (pos2(ir.center().x, ir.top()), vec2(0.0, -1.0)),
        (pos2(ir.center().x, ir.bottom()), vec2(0.0, 1.0)),
        (pos2(ir.left(), ir.center().y), vec2(-1.0, 0.0)),
        (pos2(ir.right(), ir.center().y), vec2(1.0, 0.0)),
    ] {
        painter.line_segment([p, p + dir * tl], tick);
    }
}

/// Scale bar: shows the calibrated µm/px when calibration is set, otherwise
/// states explicitly that the scale is not calibrated.
fn paint_scale_placeholder(painter: &Painter, rect: Rect, calibration: Option<&Calibration>) {
    let bar_w = 120.0;
    let x0 = rect.left() + 22.0;
    let y = rect.bottom() - 22.0;
    let chip = Rect::from_min_max(
        pos2(x0 - 12.0, y - 34.0),
        pos2(x0 + bar_w + 12.0, y + 10.0),
    );
    painter.rect_filled(chip, CornerRadius::same(6), alpha(CHIP_BG, 215));
    painter.rect_stroke(
        chip,
        CornerRadius::same(6),
        Stroke::new(1.0, alpha(Color32::from_white_alpha(255), 24)),
        StrokeKind::Inside,
    );
    let (label, color) = match calibration.filter(|c| c.is_valid()) {
        Some(c) => (
            format!("{} µm/px · calibrated", format_microns_per_px(c.microns_per_px)),
            overlay::SUCCESS,
        ),
        None => ("scale not calibrated".to_string(), CANVAS_TEXT_DIM),
    };
    // Keep long labels inside the canvas edge.
    let max_x = rect.right() - 16.0;
    let label_x = x0.max((chip.right() - 120.0).min(max_x - 120.0));
    let _ = label_x;
    painter.text(
        pos2(x0, y - 12.0),
        Align2::LEFT_BOTTOM,
        label,
        FontId::new(9.5, FontFamily::Proportional),
        color,
    );
    let st = Stroke::new(1.2, match calibration.filter(|c| c.is_valid()) {
        Some(_) => color,
        None => color_rgb(0x9A, 0xA1, 0xA8),
    });
    painter.line_segment([pos2(x0, y), pos2(x0 + bar_w, y)], st);
    for i in 0..=4 {
        let x = x0 + bar_w * i as f32 / 4.0;
        let h = if i % 2 == 0 { 7.0 } else { 4.0 };
        painter.line_segment([pos2(x, y), pos2(x, y - h)], st);
    }
}

fn color_rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Rounded pill with optional leading icon. Returns the painted rectangle.
#[allow(clippy::too_many_arguments)]
fn paint_badge(
    painter: &Painter,
    center: Pos2,
    text: &str,
    fg: Color32,
    bg: Color32,
    border: Option<Color32>,
    icon: Option<Icon>,
    mono: bool,
) -> Rect {
    let font = if mono {
        FontId::new(10.5, FontFamily::Monospace)
    } else {
        FontId::new(11.5, FontFamily::Proportional)
    };
    let galley = painter.layout_no_wrap(text.to_owned(), font, fg);
    let icon_w = if icon.is_some() { 17.0 } else { 0.0 };
    let w = galley.size().x + icon_w + 22.0;
    let h = 24.0;
    let rect = Rect::from_center_size(center, vec2(w, h));
    painter.rect_filled(rect, CornerRadius::same(12), bg);
    if let Some(b) = border {
        painter.rect_stroke(
            rect,
            CornerRadius::same(12),
            Stroke::new(1.0, b),
            StrokeKind::Inside,
        );
    }
    let mut x = rect.left() + 11.0;
    if let Some(ic) = icon {
        icons::paint(
            painter,
            Rect::from_center_size(pos2(x + 6.0, rect.center().y), Vec2::splat(13.0)),
            ic,
            fg,
            1.6,
        );
        x += icon_w;
    }
    painter.galley(
        pos2(x, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    rect
}

/// Status of the live ghost layer on the Board Scan preview canvas.
enum PreviewGhostStatus {
    /// No live frame / texture available yet.
    NoFrame,
    /// Live frame shown, no feature match yet.
    Searching,
    /// Live frame attached at the matched transform.
    Attached {
        inliers: usize,
        confidence: f32,
        phase: bool,
    },
}
