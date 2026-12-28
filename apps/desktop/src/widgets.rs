//! Custom small widgets shared across the shell: segmented controls, icon/action
//! buttons, toasts and the live histogram.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, Context, CornerRadius, FontFamily, FontId,
    Frame, Id, Label, Layout, Margin, Order, Painter, Pos2, Rect, Response, RichText, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2,
};

use crate::icons::{self, Icon};
use crate::theme::{self, alpha, overlay, Palette};

// ---------------------------------------------------------------------------
// Buttons
// ---------------------------------------------------------------------------

/// A compact segmented control (e.g. `Live | Analysis`). Returns `true` when the
/// selection changed.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    p: &Palette,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    Frame::new()
        .fill(p.raised)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(7)
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
            ui.horizontal(|ui| {
                for (value, label) in options {
                    let selected = *current == *value;
                    let (fg, fill) = if selected {
                        (p.accent_ink, p.accent)
                    } else {
                        (p.text_dim, Color32::TRANSPARENT)
                    };
                    let btn = Button::new(RichText::new(*label).size(12.0).color(fg).strong())
                        .fill(fill)
                        .stroke(Stroke::NONE)
                        .corner_radius(5)
                        .min_size(vec2(50.0, 22.0));
                    let resp = ui.add(btn);
                    if resp.clicked() && !selected {
                        *current = *value;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// Square/rectangular icon-only button. `active` paints the accent fill.
pub fn icon_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    tooltip: &str,
    active: bool,
    size: Vec2,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();
    let bg = if active {
        p.accent
    } else if hovered {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    }
    let color = if active {
        p.accent_ink
    } else if hovered {
        p.text
    } else {
        p.text_dim
    };
    let s = rect.width().min(rect.height());
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat((s * 0.6).clamp(10.0, 18.0)));
    icons::paint(ui.painter(), icon_rect, icon, color, 1.5);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Quiet icon toggle for chrome buttons (panel toggles): the active state is an
/// accent-tinted tile with an accent icon instead of a solid accent fill.
pub fn icon_toggle(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    tooltip: &str,
    active: bool,
    size: Vec2,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();
    let bg = if active {
        p.accent_soft
    } else if hovered {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    }
    let color = if active {
        p.accent
    } else if hovered {
        p.text
    } else {
        p.text_dim
    };
    let s = rect.width().min(rect.height());
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat((s * 0.6).clamp(10.0, 18.0)));
    icons::paint(ui.painter(), icon_rect, icon, color, 1.5);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Wide action button with a leading icon, optional shortcut hint and accent /
/// toggled / disabled states. Used for the instrument strip and Capture panel.
#[allow(clippy::too_many_arguments)]
pub fn action_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    shortcut: Option<&str>,
    active: bool,
    accent: bool,
    enabled: bool,
    width: f32,
) -> Response {
    let width = if width <= 0.0 {
        ui.available_width()
    } else {
        width
    };
    let (rect, resp) = ui.allocate_exact_size(
        vec2(width, 32.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && resp.hovered();
    let (bg, border, fg, icon_color) = if !enabled {
        (p.panel, p.line_soft, p.text_faint, p.text_faint)
    } else if accent {
        (p.accent, p.accent, p.accent_ink, p.accent_ink)
    } else if active {
        (p.selected, p.accent, p.text, p.accent)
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
    let icon_rect = Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), Vec2::splat(16.0));
    icons::paint(painter, icon_rect, icon, icon_color, 1.5);
    painter.text(
        pos2(rect.left() + 31.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(12.5, FontFamily::Proportional),
        fg,
    );
    if let Some(key) = shortcut {
        let kc = if accent {
            alpha(p.accent_ink, 150)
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
    if !enabled {
        resp.on_hover_text("Coming in a later milestone")
    } else {
        resp
    }
}

/// Dock-style text tab with an accent underline when active.
pub fn tab_button(ui: &mut Ui, p: &Palette, label: &str, active: bool) -> Response {
    let font = FontId::new(12.5, FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), p.text_dim);
    let size = vec2(galley.size().x + 20.0, 34.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();
    let color = if active || hovered { p.text } else { p.text_dim };
    let galley = if active || hovered {
        ui.painter().layout_no_wrap(label.to_owned(), font, color)
    } else {
        galley
    };
    let pos = pos2(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5 - 1.0,
    );
    ui.painter().galley(pos, galley, color);
    if active {
        let bar = Rect::from_min_size(
            pos2(rect.left() + 6.0, rect.bottom() - 3.0),
            vec2(rect.width() - 12.0, 2.0),
        );
        ui.painter().rect_filled(bar, CornerRadius::same(1), p.accent);
    }
    resp
}

// ---------------------------------------------------------------------------
// Toasts
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub kind: ToastKind,
    pub title: String,
    pub detail: Option<String>,
    pub created: f64,
    pub duration: f64,
}

const TOAST_WIDTH: f32 = 330.0;

/// Draw active toasts bottom-right, fading in/out. Expired toasts are removed.
/// `bottom_offset` lifts the stack above the status bar and dock.
pub fn show_toasts(
    ctx: &Context,
    p: &Palette,
    toasts: &mut Vec<Toast>,
    now: f64,
    bottom_offset: f32,
) {
    toasts.retain(|t| now - t.created < t.duration + 0.35);
    if toasts.is_empty() {
        return;
    }
    let mut animating = false;
    egui::Area::new(Id::unique("om_toasts"))
        .order(Order::Foreground)
        .interactable(false)
        .anchor(Align2::RIGHT_BOTTOM, vec2(-12.0, -bottom_offset))
        .show(ctx, |ui| {
            ui.set_width(TOAST_WIDTH);
            ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 6.0);
                for t in toasts.iter().rev() {
                    let age = (now - t.created) as f32;
                    let a_in = (age / 0.18).clamp(0.0, 1.0);
                    let a_out = ((t.duration as f32 + 0.3 - age) / 0.3).clamp(0.0, 1.0);
                    if a_in < 1.0 || a_out < 1.0 {
                        animating = true;
                    }
                    let op = (a_in * a_out).clamp(0.0, 1.0);
                    if op <= 0.01 {
                        continue;
                    }
                    let fade = |c: Color32| alpha(c, (c.a() as f32 * op).round() as u8);
                    let (accent, icon) = match t.kind {
                        ToastKind::Success => (overlay::SUCCESS, Icon::Check),
                        ToastKind::Info => (overlay::MEASUREMENT, Icon::Info),
                        ToastKind::Warning => (overlay::WARNING, Icon::Warning),
                        ToastKind::Error => (overlay::DANGER, Icon::Close),
                    };
                    Frame::new()
                        .fill(fade(p.raised))
                        .stroke(Stroke::new(1.0, fade(theme::alpha(accent, 110))))
                        .corner_radius(8)
                        .inner_margin(Margin::symmetric(12, 9))
                        .show(ui, |ui| {
                            ui.set_width(TOAST_WIDTH - 24.0);
                            ui.horizontal(|ui| {
                                let (ir, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                                ui.painter()
                                    .circle_filled(ir.center(), 9.5, fade(theme::alpha(accent, 36)));
                                icons::paint(
                                    ui.painter(),
                                    Rect::from_center_size(ir.center(), Vec2::splat(12.0)),
                                    icon,
                                    fade(accent),
                                    1.6,
                                );
                                ui.add_space(2.0);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                                    ui.label(
                                        RichText::new(&t.title)
                                            .size(12.5)
                                            .strong()
                                            .color(fade(p.text)),
                                    );
                                    if let Some(d) = &t.detail {
                                        ui.add(
                                            Label::new(
                                                RichText::new(d)
                                                    .size(10.5)
                                                    .monospace()
                                                    .color(fade(p.text_dim)),
                                            )
                                            .truncate(),
                                        );
                                    }
                                });
                            });
                        });
                }
            });
        });
    if animating {
        ctx.request_repaint();
    }
}

// ---------------------------------------------------------------------------
// Histogram
// ---------------------------------------------------------------------------

pub const HIST_BINS: usize = 64;

/// 64-bin RGB + luma histogram of a subsampled RGBA frame.
#[derive(Clone)]
pub struct Histogram {
    pub r: [u32; HIST_BINS],
    pub g: [u32; HIST_BINS],
    pub b: [u32; HIST_BINS],
    pub luma: [u32; HIST_BINS],
    pub peak: u32,
    pub samples: u32,
}

impl Histogram {
    /// Build from tightly packed RGBA8 pixels. Samples a sparse grid so the cost
    /// stays negligible at 4K.
    pub fn from_rgba(width: u32, height: u32, data: &[u8]) -> Option<Self> {
        let (w, h) = (width as usize, height as usize);
        if w == 0 || h == 0 || data.len() < w.saturating_mul(h).saturating_mul(4) {
            return None;
        }
        let step = (((w * h) as f32 / 20_000.0).sqrt().ceil() as usize).max(1);
        let mut hist = Self {
            r: [0; HIST_BINS],
            g: [0; HIST_BINS],
            b: [0; HIST_BINS],
            luma: [0; HIST_BINS],
            peak: 1,
            samples: 0,
        };
        let bin = |v: u32| -> usize { ((v * (HIST_BINS as u32 - 1) + 127) / 255) as usize };
        for y in (0..h).step_by(step) {
            let row = y * w * 4;
            for x in (0..w).step_by(step) {
                let i = row + x * 4;
                let (r, g, b) = (data[i] as u32, data[i + 1] as u32, data[i + 2] as u32);
                let luma = (77 * r + 150 * g + 29 * b) >> 8;
                hist.r[bin(r)] += 1;
                hist.g[bin(g)] += 1;
                hist.b[bin(b)] += 1;
                hist.luma[bin(luma)] += 1;
                hist.samples += 1;
            }
        }
        let peak = hist
            .r
            .iter()
            .chain(hist.g.iter())
            .chain(hist.b.iter())
            .chain(hist.luma.iter())
            .copied()
            .max()
            .unwrap_or(1)
            .max(1);
        hist.peak = peak;
        Some(hist)
    }

    /// Paint the histogram filling the available width at `height`.
    pub fn draw(&self, ui: &mut Ui, p: &Palette, height: f32) {
        let height = height.max(60.0);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(8), p.canvas);
        painter.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, p.line_soft),
            StrokeKind::Inside,
        );
        let plot = Rect::from_min_max(
            pos2(rect.left() + 12.0, rect.top() + 10.0),
            pos2(rect.right() - 12.0, rect.bottom() - 18.0),
        );
        if plot.width() < 20.0 || plot.height() < 16.0 {
            return;
        }
        for frac in [0.25_f32, 0.5, 0.75] {
            let y = plot.bottom() - plot.height() * frac;
            painter.line_segment(
                [pos2(plot.left(), y), pos2(plot.right(), y)],
                Stroke::new(1.0, Color32::from_white_alpha(12)),
            );
        }
        let bw = plot.width() / HIST_BINS as f32;
        let norm = |v: u32| (v as f32 / self.peak as f32).powf(0.55);
        let channels: [(&[u32; HIST_BINS], Color32, u8); 3] = [
            (&self.r, Color32::from_rgb(0xFF, 0x6B, 0x6B), 76),
            (&self.g, Color32::from_rgb(0x6F, 0xDD, 0x9A), 76),
            (&self.b, Color32::from_rgb(0x6C, 0xB6, 0xFF), 88),
        ];
        for (bins, color, a) in channels {
            let fill = alpha(color, a);
            for (i, &count) in bins.iter().enumerate() {
                let v = norm(count);
                if v <= 0.0 {
                    continue;
                }
                let x0 = plot.left() + i as f32 * bw;
                let x1 = x0 + bw - 0.5;
                let top = plot.bottom() - v * plot.height();
                painter.rect_filled(
                    Rect::from_min_max(pos2(x0, top), pos2(x1, plot.bottom())),
                    0.0,
                    fill,
                );
            }
        }
        let pts: Vec<Pos2> = self
            .luma
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                pos2(
                    plot.left() + (i as f32 + 0.5) * bw,
                    plot.bottom() - norm(c) * plot.height(),
                )
            })
            .collect();
        painter.add(Shape::line(pts, Stroke::new(1.4, alpha(p.text, 215))));
        let small = FontId::new(9.0, FontFamily::Monospace);
        painter.text(
            pos2(plot.left(), rect.bottom() - 4.0),
            Align2::LEFT_BOTTOM,
            "0",
            small.clone(),
            p.text_faint,
        );
        painter.text(
            pos2(plot.right(), rect.bottom() - 4.0),
            Align2::RIGHT_BOTTOM,
            "255",
            small,
            p.text_faint,
        );
    }
}

// ---------------------------------------------------------------------------
// Miscellaneous
// ---------------------------------------------------------------------------

/// Greyed-out sample slider for software controls that are not wired up yet.
pub fn disabled_slider_row(ui: &mut Ui, p: &Palette, label: &str, value_pct: f32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.5).color(p.text_dim));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            theme::chip(ui, "soon", p.text_faint, p.hover);
            theme::chip(ui, "SW", p.text_dim, p.raised);
        });
    });
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    let track = Rect::from_min_max(
        pos2(rect.left(), rect.center().y - 2.0),
        pos2(rect.right(), rect.center().y + 2.0),
    );
    ui.painter()
        .rect_filled(track, CornerRadius::same(2), p.line_soft);
    let x = track.left() + track.width() * value_pct.clamp(0.0, 1.0);
    ui.painter().circle_filled(pos2(x, rect.center().y), 5.0, p.line);
    ui.add_space(4.0);
}

/// Dashed line helper (used for live calipers on the canvas).
pub fn dashed_line(painter: &Painter, a: Pos2, b: Pos2, dash: f32, gap: f32, stroke: Stroke) {
    let total = a.distance(b);
    if total < 0.5 {
        return;
    }
    let dir = (b - a) / total;
    let mut t = 0.0;
    while t < total {
        let t1 = (t + dash).min(total);
        painter.line_segment([a + dir * t, a + dir * t1], stroke);
        t += dash + gap;
    }
}
