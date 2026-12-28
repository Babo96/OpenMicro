//! Bottom dock: Measurements | Markings | Layers | History | Processing | Histogram.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, CornerRadius, FontFamily, FontId, Frame,
    Label, Layout, Margin, Panel, Rect, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder,
};

use crate::app::OpenMicroApp;
use crate::icons::{self, Icon};
use crate::theme::{self, alpha, Palette};
use crate::widgets::{self, ToastKind};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DockTab {
    Measurements,
    Markings,
    Layers,
    History,
    Processing,
    Histogram,
}

impl DockTab {
    pub fn label(self) -> &'static str {
        match self {
            DockTab::Measurements => "Measurements",
            DockTab::Markings => "Markings",
            DockTab::Layers => "Layers",
            DockTab::History => "History",
            DockTab::Processing => "Processing",
            DockTab::Histogram => "Histogram",
        }
    }
}

pub const ALL_DOCK_TABS: [DockTab; 6] = [
    DockTab::Measurements,
    DockTab::Markings,
    DockTab::Layers,
    DockTab::History,
    DockTab::Processing,
    DockTab::Histogram,
];

impl OpenMicroApp {
    /// Resizable bottom dock panel. Remembers its height for toast placement.
    pub fn ui_dock_panel(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let resp = Panel::bottom("om_dock")
            .resizable(true)
            .default_size(232.0)
            .size_range(150.0..=380.0)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                self.ui_dock(ui);
            });
        self.dock_height = resp.response.rect.height();
    }

    fn ui_dock(&mut self, ui: &mut Ui) {
        let p = self.palette();

        // ---- Tab bar --------------------------------------------------------
        let bar_rect =
            Rect::from_min_size(ui.available_rect_before_wrap().min, vec2(ui.available_width(), 34.0));
        let _ = ui.allocate_rect(bar_rect, Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(bar_rect, 0.0, p.panel);
        painter.line_segment(
            [
                pos2(bar_rect.left(), bar_rect.bottom() - 0.5),
                pos2(bar_rect.right(), bar_rect.bottom() - 0.5),
            ],
            Stroke::new(1.0, p.line),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(bar_rect.shrink2(vec2(12.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
                for tab in ALL_DOCK_TABS {
                    if widgets::tab_button(ui, &p, tab.label(), self.dock_tab == tab).clicked() {
                        self.dock_tab = tab;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                    if widgets::icon_button(
                        ui,
                        &p,
                        Icon::ChevronDown,
                        "Collapse dock",
                        false,
                        vec2(24.0, 24.0),
                    )
                    .clicked()
                    {
                        self.show_dock = false;
                    }
                    ui.label(RichText::new("Hide").size(10.5).color(p.text_faint));

                    match self.dock_tab {
                        DockTab::Measurements if !self.calipers.is_empty() => {
                            let btn = Button::new(
                                RichText::new("Clear all").size(11.0).color(p.text_dim),
                            )
                            .fill(p.raised)
                            .stroke(Stroke::new(1.0, p.line))
                            .corner_radius(5)
                            .min_size(vec2(0.0, 20.0));
                            if ui.add(btn).clicked() {
                                let n = self.calipers.len();
                                self.calipers.clear();
                                self.pending_point = None;
                                self.toast(
                                    ToastKind::Info,
                                    format!(
                                        "Cleared {n} measurement{}",
                                        if n == 1 { "" } else { "s" }
                                    ),
                                    None,
                                );
                            }
                        }
                        DockTab::Histogram => {
                            ui.label(RichText::new("64 bins · live").size(10.0).color(p.text_faint));
                            for (label, color) in [
                                ("Luma", p.text),
                                ("R", Color32::from_rgb(0xFF, 0x6B, 0x6B)),
                                ("G", Color32::from_rgb(0x6F, 0xDD, 0x9A)),
                                ("B", Color32::from_rgb(0x6C, 0xB6, 0xFF)),
                            ] {
                                let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                                ui.painter().circle_filled(r.center(), 2.6, color);
                                ui.label(RichText::new(label).size(10.0).color(p.text_dim));
                            }
                        }
                        _ => {}
                    }
                });
            },
        );

        // ---- Content --------------------------------------------------------
        let content =
            Rect::from_min_size(ui.available_rect_before_wrap().min, ui.available_rect_before_wrap().size());
        let _ = ui.allocate_rect(content, Sense::hover());
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(content.shrink2(vec2(14.0, 8.0)))
                .layout(Layout::top_down(Align::Min)),
            |ui| match self.dock_tab {
                DockTab::Measurements => self.dock_measurements(ui),
                DockTab::Markings => self.dock_markings(ui),
                DockTab::Layers => self.dock_layers(ui),
                DockTab::History => self.dock_history(ui),
                DockTab::Processing => self.dock_processing(ui),
                DockTab::Histogram => self.dock_histogram(ui),
            },
        );
    }

    fn dock_measurements(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let cols = [
            ("#", 36.0),
            ("Type", 100.0),
            ("Value", 96.0),
            ("Unit", 56.0),
            ("Layer", 130.0),
            ("Label", 0.0),
        ];
        table_header(ui, &p, &cols);
        if self.calipers.is_empty() {
            empty_hint(
                ui,
                &p,
                Icon::Measure,
                "No measurements yet",
                "Arm Quick Caliper (M) in the floating toolbar, then click two points on the image. Values read in pixels until calibration is set.",
            );
            return;
        }
        let rows: Vec<(usize, f32)> = self
            .calipers
            .iter()
            .enumerate()
            .map(|(i, c)| (i + 1, c.length_px()))
            .collect();
        ScrollArea::vertical()
            .id_salt("om_dock_measurements")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                for (i, (n, len)) in rows.into_iter().enumerate() {
                    let bg = if i % 2 == 0 {
                        alpha(p.raised, 110)
                    } else {
                        Color32::TRANSPARENT
                    };
                    table_row(
                        ui,
                        &p,
                        &cols,
                        &[
                            n.to_string(),
                            "Distance".into(),
                            format!("{len:.1}"),
                            "px".into(),
                            "Measurements".into(),
                            "Uncalibrated · px only".into(),
                        ],
                        bg,
                    );
                }
            });
    }

    fn dock_markings(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let cols = [
            ("#", 36.0),
            ("Badge", 70.0),
            ("Text", 0.0),
            ("Layer", 140.0),
        ];
        table_header(ui, &p, &cols);
        empty_hint(
            ui,
            &p,
            Icon::Callout,
            "No markings yet",
            "Callouts, highlight boxes and labels land here once the marking tools are wired up (M2). Live and snapshot views will share the same palette and keys.",
        );
    }

    fn dock_layers(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let calipers = self.calipers.len();
        let rows: [(&str, String, Icon, bool); 3] = [
            ("Background", "Camera live · locked".into(), Icon::Camera, true),
            ("Markings", "0 objects · tools in M2".into(), Icon::Callout, true),
            (
                "Measurements",
                format!("{calipers} caliper{} · px", if calipers == 1 { "" } else { "s" }),
                Icon::Caliper,
                true,
            ),
        ];
        for (name, meta, icon, visible) in rows {
            layer_row(ui, &p, icon, name, &meta, visible);
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new("Layers are ordered top to bottom. Eye/lock toggles, reordering, per-net layers and sticky layers arrive with the annotation milestone.")
                .size(10.5)
                .color(p.text_faint),
        );
    }

    fn dock_history(&mut self, ui: &mut Ui) {
        let p = self.palette();
        empty_hint(
            ui,
            &p,
            Icon::History,
            "No history yet",
            "Snaps, measurement edits and processing applies will be listed here with true undo/redo (⌘Z / ⇧⌘Z) and copy-to-new-document.",
        );
    }

    fn dock_processing(&mut self, ui: &mut Ui) {
        let p = self.palette();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Operations — coming soon")
                    .size(11.5)
                    .strong()
                    .color(p.text_dim),
            );
            ui.label(
                RichText::new("Choosing one will turn the right inspector into its operator panel.")
                    .size(10.5)
                    .color(p.text_faint),
            );
        });
        ui.add_space(4.0);
        let ops: [(&str, &str); 8] = [
            ("EDF", "Focus stacking — sharp composite from a focus sweep"),
            ("Stitch", "Panorama — merge overlapping board tiles"),
            ("HDR", "Exposure fusion — tame glare on solder and metal"),
            ("Denoise", "Edge-preserving noise reduction"),
            ("Sharpen", "Unsharp mask / deconvolution"),
            ("Segmentation & Count", "OTSU, watershed and colour masks with counts"),
            ("Line Profile", "Intensity cross-section for width measurement"),
            ("Pseudo Color", "False-colour mapping for inspection"),
        ];
        ScrollArea::vertical()
            .id_salt("om_dock_processing")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    for (name, desc) in ops {
                        Frame::new()
                            .fill(p.raised)
                            .stroke(Stroke::new(1.0, p.line_soft))
                            .corner_radius(6)
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(196.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(name).size(12.0).strong().color(p.text));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        theme::chip(ui, "soon", p.text_faint, p.hover);
                                    });
                                });
                                ui.label(RichText::new(desc).size(10.5).color(p.text_faint));
                            });
                    }
                });
            });
    }

    fn dock_histogram(&mut self, ui: &mut Ui) {
        let p = self.palette();
        if let Some(hist) = self.histogram.clone() {
            let h = (ui.available_height() - 2.0).max(60.0);
            hist.draw(ui, &p, h);
        } else {
            empty_hint(
                ui,
                &p,
                Icon::Contrast,
                "No histogram yet",
                "A live RGB + luma histogram (64 bins) appears here after the first frame arrives from the camera.",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Painted helpers
// ---------------------------------------------------------------------------

fn table_header(ui: &mut Ui, p: &Palette, cols: &[(&str, f32)]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let painter = ui.painter();
    painter.line_segment(
        [
            pos2(rect.left(), rect.bottom() - 0.5),
            pos2(rect.right(), rect.bottom() - 0.5),
        ],
        Stroke::new(1.0, p.line_soft),
    );
    let mut x = rect.left();
    for (i, (label, width)) in cols.iter().enumerate() {
        let last = i + 1 == cols.len();
        let w = if last { width.max(0.0).max(rect.right() - x) } else { *width };
        painter.text(
            pos2(x + 6.0, rect.center().y),
            Align2::LEFT_CENTER,
            label.to_uppercase(),
            FontId::new(9.5, FontFamily::Proportional),
            p.text_faint,
        );
        x += w;
    }
}

fn table_row(ui: &mut Ui, p: &Palette, cols: &[(&str, f32)], cells: &[String], bg: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
    let painter = ui.painter();
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(4), bg);
    }
    let mut x = rect.left();
    for (i, (_, width)) in cols.iter().enumerate() {
        let last = i + 1 == cols.len();
        let w = if last { width.max(0.0).max(rect.right() - x) } else { *width };
        let Some(cell) = cells.get(i) else { break };
        let (font, color) = match i {
            0 => (FontId::new(11.0, FontFamily::Monospace), p.text_faint),
            2 => (FontId::new(11.5, FontFamily::Monospace), p.text),
            _ => (FontId::new(11.5, FontFamily::Proportional), p.text_dim),
        };
        // Clip each cell to its column so long labels never bleed into neighbours.
        let cell_rect = Rect::from_min_max(pos2(x, rect.top()), pos2(x + w, rect.bottom()));
        let cell_painter = painter.with_clip_rect(cell_rect.intersect(painter.clip_rect()));
        cell_painter.text(
            pos2(x + 6.0, rect.center().y),
            Align2::LEFT_CENTER,
            cell.clone(),
            font,
            color,
        );
        x += w;
    }
}

fn empty_hint(ui: &mut Ui, p: &Palette, icon: Icon, title: &str, body: &str) {
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
        icons::paint(
            ui.painter(),
            Rect::from_center_size(r.center(), egui::Vec2::splat(18.0)),
            icon,
            p.text_faint,
            1.5,
        );
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(12.5).color(p.text_dim));
            ui.add_space(1.0);
            ui.add(
                Label::new(RichText::new(body).size(11.0).color(p.text_faint))
                    .wrap()
                    .extend(),
            );
        });
    });
}

fn layer_row(ui: &mut Ui, p: &Palette, icon: Icon, name: &str, meta: &str, visible: bool) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
    let hovered = resp.hovered();
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(rect, CornerRadius::same(6), p.hover);
    }
    icons::paint(
        painter,
        Rect::from_min_size(pos2(rect.left() + 8.0, rect.top() + 9.0), vec2(18.0, 18.0)),
        icon,
        if hovered { p.text } else { p.text_dim },
        1.5,
    );
    painter.text(
        pos2(rect.left() + 34.0, rect.top() + 4.0),
        Align2::LEFT_CENTER,
        name,
        FontId::new(12.5, FontFamily::Proportional),
        p.text,
    );
    painter.text(
        pos2(rect.left() + 34.0, rect.top() + 22.0),
        Align2::LEFT_CENTER,
        meta,
        FontId::new(10.5, FontFamily::Proportional),
        p.text_faint,
    );
    icons::paint(
        painter,
        Rect::from_min_size(pos2(rect.left() + 110.0, rect.top() + 10.0), vec2(16.0, 16.0)),
        Icon::Eye,
        if visible { p.text_dim } else { alpha(p.text_faint, 110) },
        1.4,
    );
    icons::paint(
        painter,
        Rect::from_min_size(pos2(rect.right() - 28.0, rect.top() + 10.0), vec2(16.0, 16.0)),
        Icon::Lock,
        p.text_faint,
        1.4,
    );
}
