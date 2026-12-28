//! Central canvas: document tab strip, live image with pan/zoom, canvas overlays
//! (corner marks, scale placeholder, frozen / REC pills, calipers), zoom cluster
//! and the floating contextual overlay toolbar.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, CentralPanel, Color32, CornerRadius, FontFamily, FontId, Frame,
    Layout, Margin, Painter, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};

use crate::app::{OpenMicroApp, Tool, Workspace, MAX_ZOOM, MIN_ZOOM};
use crate::icons::{self, Icon};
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
        let p = self.palette();
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point().max(0.5);
        self.ppp = ppp;

        let rect = ui.available_rect_before_wrap();
        if rect.width() < 8.0 || rect.height() < 8.0 {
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

        // ---- Input: pan, zoom, clicks -------------------------------------
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let pointer_in = pointer.filter(|pos| rect.contains(*pos));
        let dragging = response.dragged_by(egui::PointerButton::Primary)
            || response.dragged_by(egui::PointerButton::Middle);
        if dragging {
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
        let img_rect = dims.map(|[w, h]| {
            Rect::from_center_size(rect.center() + self.canvas.pan, vec2(w as f32 * scale, h as f32 * scale))
        });
        if response.clicked() {
            if let (Some(pos), Some(ir)) = (response.interact_pointer_pos(), img_rect) {
                self.canvas_clicked(pos, ir, scale);
            }
        }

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

        // ---- Calipers + in-progress measure line --------------------------
        if let Some(ir) = img_rect {
            for cal in &self.calipers {
                let a = ir.min + cal.a.to_vec2() * scale;
                let b = ir.min + cal.b.to_vec2() * scale;
                draw_measure(
                    &painter,
                    a,
                    b,
                    overlay::MEASUREMENT,
                    !self.frozen,
                    format!("{:.1} px", cal.length_px()),
                    false,
                );
            }
            if let (Some(start), Some(ptr)) = (self.pending_point, pointer_in) {
                let a = ir.min + start.to_vec2() * scale;
                let img_vec = (ptr - ir.min) / scale;
                let len = (img_vec - start.to_vec2()).length();
                draw_measure(
                    &painter,
                    a,
                    ptr,
                    overlay::MEASUREMENT,
                    true,
                    format!("{len:.1} px"),
                    true,
                );
                painter.circle_stroke(a, 5.5, Stroke::new(1.5, overlay::MEASUREMENT));
                painter.circle_stroke(a, 9.0, Stroke::new(1.0, alpha(overlay::MEASUREMENT, 110)));
            }
        }

        // ---- Crosshair while an overlay tool is armed ---------------------
        if self.tool != Tool::Select {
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
            paint_scale_placeholder(&painter, rect);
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

        if self.recording {
            let secs = self.rec_elapsed() as u32;
            let text = format!("REC {:02}:{:02}", secs / 60, secs % 60);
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

        if self.workspace == Workspace::Analysis {
            paint_badge(
                &painter,
                pos2(rect.center().x, rect.top() + 24.0),
                "ANALYSIS PREVIEW · operators arrive in M2",
                overlay::MEASUREMENT,
                alpha(CHIP_BG, 235),
                Some(alpha(overlay::MEASUREMENT, 130)),
                Some(Icon::Info),
                false,
            );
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
        let zoom_rect = Rect::from_min_size(
            pos2(rect.right() - 12.0 - 146.0, rect.top() + 12.0),
            vec2(146.0, 30.0),
        );
        self.ui_zoom_cluster(ui, zoom_rect, &dp);

        // ---- Floating UI: contextual overlay toolbar (bottom-centre) ------
        let show_toolbar = self.workspace == Workspace::Live
            && (!self.is_solder() || self.tool != Tool::Select);
        if show_toolbar {
            self.ui_overlay_toolbar(ui, &painter, rect, &dp);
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

    fn ui_overlay_toolbar(&mut self, ui: &mut Ui, painter: &Painter, rect: Rect, dp: &Palette) {
        let button = 32.0;
        let gap = 4.0;
        let n = Tool::ALL.len() as f32;
        let bar_w = n * button + (n - 1.0) * gap + 12.0;
        let bar_h = 36.0;
        let bar_rect = Rect::from_min_size(
            pos2(rect.center().x - bar_w * 0.5, rect.bottom() - 14.0 - bar_h),
            vec2(bar_w, bar_h),
        );

        // Hint chip above the toolbar whenever a tool is armed.
        if self.tool != Tool::Select {
            let text = self.tool.hint();
            let color = if self.tool.paints_calipers() {
                overlay::MEASUREMENT
            } else {
                overlay::WARNING
            };
            let max_w = (rect.width() - 56.0).min(520.0).max(160.0);
            let galley = painter.layout(
                text.to_owned(),
                FontId::new(11.0, FontFamily::Proportional),
                color,
                max_w,
            );
            let size = galley.size() + vec2(24.0, 12.0);
            let chip = Rect::from_center_size(
                pos2(rect.center().x, bar_rect.top() - 10.0 - size.y * 0.5),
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
                            let active = self.tool == tool;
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
    }
}

// ---------------------------------------------------------------------------
// Canvas painting helpers
// ---------------------------------------------------------------------------

fn tool_icon(tool: Tool) -> Icon {
    match tool {
        Tool::Select => Icon::Cursor,
        Tool::Callout => Icon::Callout,
        Tool::Highlight => Icon::Highlight,
        Tool::Measure => Icon::Measure,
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

/// Placeholder ruler: explicitly states that the scale is not calibrated yet.
fn paint_scale_placeholder(painter: &Painter, rect: Rect) {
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
    painter.text(
        pos2(x0, y - 12.0),
        Align2::LEFT_BOTTOM,
        "scale not calibrated",
        FontId::new(9.5, FontFamily::Proportional),
        CANVAS_TEXT_DIM,
    );
    let st = Stroke::new(1.2, color_rgb(0x9A, 0xA1, 0xA8));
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

/// Cyan caliper with dark keyline, endpoint dots and a px label chip.
fn draw_measure(
    painter: &Painter,
    a: Pos2,
    b: Pos2,
    color: Color32,
    dashed: bool,
    label: String,
    pending: bool,
) {
    // Solid dark keyline so the stroke reads on any image.
    painter.line_segment([a, b], Stroke::new(4.2, alpha(Color32::from_black_alpha(255), 130)));
    let main = Stroke::new(1.6, color);
    if dashed {
        widgets::dashed_line(painter, a, b, 7.0, 5.0, main);
    } else {
        painter.line_segment([a, b], main);
    }
    for pt in [a, b] {
        painter.circle_filled(pt, 5.0, alpha(Color32::from_black_alpha(255), 150));
        painter.circle_filled(pt, 3.3, color);
        if pending {
            painter.circle_stroke(pt, 6.0, Stroke::new(1.0, alpha(color, 140)));
        }
    }

    // Label chip, offset perpendicular to the line and preferring "above".
    let mid = a + (b - a) * 0.5;
    let dir = (b - a).normalized();
    if !dir.x.is_finite() || !dir.y.is_finite() {
        return;
    }
    let mut perp = vec2(-dir.y, dir.x);
    if perp.y > 0.0 {
        perp = -perp;
    }
    let clip = painter.clip_rect();
    let font = FontId::new(10.5, FontFamily::Monospace);
    let galley = painter.layout_no_wrap(label, font, color);
    let pad = vec2(5.0, 2.5);
    let mut center = mid + perp * 16.0;
    center.x = center
        .x
        .clamp(clip.left() + 44.0, (clip.right() - 44.0).max(clip.left() + 44.0));
    center.y = center.y.clamp(clip.top() + 16.0, clip.bottom() - 16.0);
    let chip = Rect::from_center_size(center, galley.size() + pad * 2.0);
    painter.rect_filled(chip, CornerRadius::same(4), alpha(CHIP_BG, 238));
    painter.rect_stroke(
        chip,
        CornerRadius::same(4),
        Stroke::new(1.0, alpha(color, if pending { 120 } else { 160 })),
        StrokeKind::Inside,
    );
    painter.galley(pos2(chip.left() + pad.x, chip.top() + pad.y), galley, color);
}
