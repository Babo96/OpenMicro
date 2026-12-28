//! Bottom dock: Measurements | Markings | Layers | History | Processing | Histogram.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, ComboBox, CornerRadius, FontFamily, FontId,
    Frame,
    Label, Layout, Margin, Panel, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui,
    UiBuilder,
};
use om_annotate::AnnotationLayer;
use om_measure::{LengthUnit, Measurement, Verdict};

use crate::app::OpenMicroApp;
use crate::icons::{self, Icon};
use crate::marking::{tolerance_display, verdict_text};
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
        self.mark.validate_selection();
        let n = self.mark.measurements.len();
        let pinned = self.mark.pinned.len();
        let unit = self.mark.display_unit;

        // ---- Toolbar: display unit, counts, export, clear ----------------
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
            ui.label(RichText::new("Unit").size(11.0).color(p.text_faint));
            let mut chosen = unit;
            ComboBox::from_id_salt("om_dock_unit")
                .width(60.0)
                .selected_text(RichText::new(unit.symbol()).size(11.5).color(p.text))
                .show_ui(ui, |ui| {
                    for u in LengthUnit::ALL {
                        ui.selectable_value(&mut chosen, u, u.symbol());
                    }
                });
            if chosen != unit {
                self.mark.set_display_unit(chosen);
                self.mark.buffer_for = None;
            }
            theme::vline(ui, &p, 16.0);
            ui.label(
                RichText::new(format!(
                    "{n} measurement{} · {pinned} pinned",
                    if n == 1 { "" } else { "s" }
                ))
                .size(11.0)
                .color(p.text_faint),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                if small_button(ui, &p, "Export CSV", n == 0).clicked() {
                    self.export_measurements_csv();
                }
                if small_button(ui, &p, "Clear all", n == 0).clicked() {
                    self.clear_measurements();
                }
            });
        });
        ui.add_space(4.0);

        let cols = [
            ("#", 34.0),
            ("Pin", 30.0),
            ("Type", 78.0),
            ("Value", 110.0),
            ("Tolerance", 118.0),
            ("Verdict", 68.0),
            ("Label", 0.0),
        ];
        table_header(ui, &p, &cols);

        if n == 0 {
            empty_hint(
                ui,
                &p,
                Icon::Measure,
                "No measurements yet",
                "Arm Quick Caliper (M), pick Distance / Width / Diameter on the caliper HUD, then click two points on the image. Values read in pixels until calibration is set.",
            );
            return;
        }

        struct Row {
            id: u64,
            pinned: bool,
            cells: Vec<Cell>,
        }
        let rows: Vec<Row> = self
            .mark
            .measurements
            .measurements
            .iter()
            .map(|m| {
                let ev = self.mark.evaluated(m);
                let vc = match ev.verdict {
                    Verdict::Pass => p.success,
                    Verdict::Fail => p.danger,
                    Verdict::Unset => p.text_faint,
                };
                let label = m
                    .label
                    .clone()
                    .filter(|l| !l.trim().is_empty())
                    .or_else(|| {
                        m.layer_id
                            .and_then(|id| self.mark.annotations.layer(id))
                            .map(|l| l.name.clone())
                    })
                    .unwrap_or_default();
                let tol = tolerance_display(m.tolerance, m.kind.is_angle(), ev.calibrated, unit);
                Row {
                    id: m.id,
                    pinned: self.mark.is_pinned(m.id),
                    cells: vec![
                        Cell::plain(format!("{}", m.id), p.text_faint),
                        Cell::plain(String::new(), p.text_faint), // pin icon column
                        Cell::plain(measurement_type_label(m), p.text_dim),
                        Cell::mono(ev.value_display.clone(), if ev.valid { p.text } else { p.text_faint }),
                        Cell::plain(tol, p.text_dim),
                        Cell::plain(verdict_text(ev.verdict), vc),
                        Cell::plain(label, p.text_dim),
                    ],
                }
            })
            .collect();

        let selected = self.mark.selected_measurement;
        let mut clicked_row: Option<u64> = None;
        ScrollArea::vertical()
            .id_salt("om_dock_measurements")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                for (i, row) in rows.iter().enumerate() {
                    let bg = if i % 2 == 0 {
                        alpha(p.raised, 110)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let resp = data_row(
                        ui,
                        &p,
                        &cols,
                        &row.cells,
                        bg,
                        selected == Some(row.id),
                        Some((1, row.pinned)),
                    );
                    if resp.clicked() {
                        clicked_row = Some(row.id);
                    }
                }
            });
        if let Some(id) = clicked_row {
            self.mark.select_measurement(id);
            self.mark.buffer_for = None;
        }
    }

    fn dock_markings(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let count = self.mark.annotations.annotation_count();
        let next_badge = self.mark.annotations.next_badge;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
            let can_undo = self.mark.annotations.can_undo();
            let can_redo = self.mark.annotations.can_redo();
            if widgets::icon_button(ui, &p, Icon::Undo, "Undo (⌘Z / Ctrl+Z)", false, vec2(26.0, 22.0))
                .clicked()
                && can_undo
            {
                self.undo_marking();
            }
            if widgets::icon_button(
                ui,
                &p,
                Icon::Redo,
                "Redo (⇧⌘Z / Ctrl+Y)",
                false,
                vec2(26.0, 22.0),
            )
            .clicked()
                && can_redo
            {
                self.redo_marking();
            }
            theme::vline(ui, &p, 16.0);
            ui.label(
                RichText::new(format!(
                    "{count} marking{} · next badge #{next_badge}",
                    if count == 1 { "" } else { "s" }
                ))
                .size(11.0)
                .color(p.text_faint),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if small_button(ui, &p, "Export CSV", count == 0).clicked() {
                    self.export_markings_csv();
                }
            });
        });
        ui.add_space(4.0);

        let cols = [
            ("#", 34.0),
            ("Badge", 58.0),
            ("Type", 86.0),
            ("Text", 0.0),
            ("Layer", 132.0),
        ];
        table_header(ui, &p, &cols);
        if count == 0 {
            empty_hint(
                ui,
                &p,
                Icon::Callout,
                "No markings yet",
                "Press N to place a numbered callout (click, type, Enter for the next badge), T for text, B for a highlight box, A for an arrow, P for a pin and G to trace a track. Markings live on layers and export as a CSV log.",
            );
            return;
        }

        struct Row {
            id: u64,
            cells: Vec<Cell>,
        }
        let mut rows: Vec<Row> = Vec::new();
        for layer in &self.mark.annotations.layers {
            for ann in &layer.annotations {
                let badge = ann.badge.map(|b| format!("#{b}")).unwrap_or_else(|| "—".into());
                rows.push(Row {
                    id: ann.id,
                    cells: vec![
                        Cell::plain(format!("{}", ann.id), p.text_faint),
                        Cell::plain(badge, p.text_dim),
                        Cell::plain(annotation_type_label(ann.type_name()), p.text_dim),
                        Cell::plain(ann.text.clone().unwrap_or_default(), p.text),
                        Cell::plain(layer.name.clone(), p.text_faint),
                    ],
                });
            }
        }
        let selected = self.mark.selected_annotation;
        let mut clicked_row: Option<u64> = None;
        ScrollArea::vertical()
            .id_salt("om_dock_markings")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                for (i, row) in rows.iter().enumerate() {
                    let bg = if i % 2 == 0 {
                        alpha(p.raised, 110)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let resp = data_row(
                        ui,
                        &p,
                        &cols,
                        &row.cells,
                        bg,
                        selected == Some(row.id),
                        None,
                    );
                    if resp.clicked() {
                        clicked_row = Some(row.id);
                    }
                }
            });
        if let Some(id) = clicked_row {
            self.mark.select_annotation(id);
            self.mark.buffer_for = None;
        }
    }

    fn dock_layers(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let layer_count = self.mark.annotations.layers.len();
        let active = self.mark.annotations.active_layer_id;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
            if small_button(ui, &p, "New layer", false).clicked() {
                let id = self.mark.new_layer();
                if let Some(layer) = self.mark.annotations.layer(id) {
                    let name = layer.name.clone();
                    self.toast(
                        ToastKind::Info,
                        format!("Layer “{name}” added"),
                        Some("It is now the active layer — new markings land on it.".into()),
                    );
                }
            }
            if small_button(ui, &p, "Restart badges", false).clicked() {
                self.mark.annotations.reset_badges();
                self.toast(
                    ToastKind::Info,
                    "Badge numbering restarts at #1",
                    Some("Existing badges keep their numbers.".into()),
                );
            }
            ui.label(
                RichText::new(format!(
                    "{layer_count} layer{} · new markings use the active layer",
                    if layer_count == 1 { "" } else { "s" }
                ))
                .size(11.0)
                .color(p.text_faint),
            );
        });
        ui.add_space(4.0);

        let layers: Vec<AnnotationLayer> = self.mark.annotations.layers.clone();
        let mut make_active: Option<u64> = None;
        let mut set_visible: Option<(u64, bool)> = None;
        let mut set_locked: Option<(u64, bool)> = None;

        ScrollArea::vertical()
            .id_salt("om_dock_layers")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                // Background plate row (always visible, locked).
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    let (r, _) = ui.allocate_exact_size(vec2(12.0, 16.0), Sense::hover());
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(r.center(), vec2(14.0, 14.0)),
                        Icon::Camera,
                        p.text_dim,
                        1.4,
                    );
                    ui.label(RichText::new("Background").size(12.5).color(p.text));
                    ui.label(RichText::new("Camera live · locked").size(10.5).color(p.text_faint));
                });
                if layers.is_empty() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("No marking layers yet — placing a callout, text, highlight, arrow, pin or trace creates “Markings 1” automatically, or start one with “New layer”.")
                            .size(10.5)
                            .color(p.text_faint),
                    );
                }
                for layer in &layers {
                    let is_active = Some(layer.id) == active;
                    let ink = Color32::from_rgb(layer.color[0], layer.color[1], layer.color[2]);
                    ui.horizontal(|ui| {
                        ui.set_min_height(28.0);
                        ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
                        // Active layer marker.
                        let (r, _) = ui.allocate_exact_size(vec2(12.0, 16.0), Sense::hover());
                        if is_active {
                            ui.painter().circle_filled(r.center(), 3.2, p.accent);
                        } else {
                            ui.painter().circle_stroke(r.center(), 2.6, Stroke::new(1.0, p.text_faint));
                        }
                        // Default ink swatch.
                        let (sw, _) = ui.allocate_exact_size(vec2(13.0, 13.0), Sense::hover());
                        ui.painter().rect_filled(sw, CornerRadius::same(3), ink);
                        ui.painter().rect_stroke(
                            sw,
                            CornerRadius::same(3),
                            Stroke::new(1.0, alpha(Color32::BLACK, 120)),
                            StrokeKind::Inside,
                        );
                        let name = if is_active {
                            RichText::new(&layer.name).size(12.5).strong().color(p.text)
                        } else {
                            RichText::new(&layer.name).size(12.5).color(p.text_dim)
                        };
                        if ui.selectable_label(false, name).clicked() {
                            make_active = Some(layer.id);
                        }
                        let n = layer.annotations.len();
                        ui.label(
                            RichText::new(format!("{n} mark{}", if n == 1 { "" } else { "s" }))
                                .size(10.5)
                                .color(p.text_faint),
                        );
                        if layer.locked {
                            theme::chip(ui, "locked", p.text_faint, p.raised);
                        }
                        if !layer.visible {
                            theme::chip(ui, "hidden", p.warning, alpha(p.warning, 24));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
                            let lock_tip = if layer.locked {
                                "Unlock layer"
                            } else {
                                "Lock layer (locks are advisory)"
                            };
                            if widgets::icon_toggle(ui, &p, Icon::Lock, lock_tip, layer.locked, vec2(26.0, 22.0))
                                .clicked()
                            {
                                set_locked = Some((layer.id, !layer.locked));
                            }
                            let eye_tip = if layer.visible {
                                "Hide layer"
                            } else {
                                "Show layer"
                            };
                            if widgets::icon_toggle(ui, &p, Icon::Eye, eye_tip, layer.visible, vec2(26.0, 22.0))
                                .clicked()
                            {
                                set_visible = Some((layer.id, !layer.visible));
                            }
                        });
                    });
                }
            });

        if let Some(id) = make_active {
            self.mark.annotations.set_active_layer(id);
        }
        if let Some((id, v)) = set_visible {
            self.mark.annotations.set_layer_visible(id, v);
            self.mark.validate_selection();
        }
        if let Some((id, l)) = set_locked {
            self.mark.annotations.set_layer_locked(id, l);
        }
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

/// Small dock-toolbar button; dimmed when `disabled` (clicks are ignored).
fn small_button(ui: &mut Ui, p: &Palette, label: &str, disabled: bool) -> egui::Response {
    let btn = Button::new(RichText::new(label).size(11.5).color(if disabled {
        p.text_faint
    } else {
        p.text
    }))
    .fill(p.raised)
    .stroke(Stroke::new(1.0, p.line))
    .corner_radius(5)
    .min_size(vec2(0.0, 22.0));
    let resp = ui.add_enabled(!disabled, btn);
    if disabled {
        resp.on_hover_text("Nothing to export yet")
    } else {
        resp
    }
}

/// Text cell in a data table row.
struct Cell {
    text: String,
    color: Color32,
    mono: bool,
}

impl Cell {
    fn plain(text: impl Into<String>, color: Color32) -> Self {
        Self {
            text: text.into(),
            color,
            mono: false,
        }
    }

    fn mono(text: impl Into<String>, color: Color32) -> Self {
        Self {
            text: text.into(),
            color,
            mono: true,
        }
    }
}

/// Clickable table row with per-cell colours, optional selected state and an
/// optional pin-icon column (`(column_index, pinned)`).
fn data_row(
    ui: &mut Ui,
    p: &Palette,
    cols: &[(&str, f32)],
    cells: &[Cell],
    bg: Color32,
    selected: bool,
    pin_col: Option<(usize, bool)>,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
    let painter = ui.painter();
    let fill = if selected {
        p.selected
    } else if resp.hovered() {
        p.hover
    } else {
        bg
    };
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(4), fill);
    }
    if selected {
        painter.rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(1.0, alpha(p.accent, 170)),
            StrokeKind::Inside,
        );
    }
    let mut x = rect.left();
    for (i, (_, width)) in cols.iter().enumerate() {
        let last = i + 1 == cols.len();
        let w = if last {
            width.max(0.0).max(rect.right() - x)
        } else {
            *width
        };
        let cell_rect = Rect::from_min_max(pos2(x, rect.top()), pos2(x + w, rect.bottom()));
        if let Some((pc, pinned)) = pin_col {
            if i == pc {
                icons::paint(
                    painter,
                    Rect::from_center_size(cell_rect.center(), vec2(13.0, 13.0)),
                    Icon::Pin,
                    if pinned { p.accent } else { alpha(p.text_faint, 70) },
                    1.5,
                );
                x += w;
                continue;
            }
        }
        if let Some(cell) = cells.get(i) {
            let font = if cell.mono || i == 0 {
                FontId::new(11.5, FontFamily::Monospace)
            } else {
                FontId::new(11.5, FontFamily::Proportional)
            };
            let cell_painter = painter.with_clip_rect(cell_rect.intersect(painter.clip_rect()));
            cell_painter.text(
                pos2(x + 6.0, rect.center().y),
                Align2::LEFT_CENTER,
                cell.text.clone(),
                font,
                cell.color,
            );
        }
        x += w;
    }
    resp
}

pub(crate) fn measurement_type_label(m: &Measurement) -> &'static str {
    match m.kind {
        om_measure::MeasurementKind::Distance { .. } => "Distance",
        om_measure::MeasurementKind::Width { .. } => "Width",
        om_measure::MeasurementKind::Diameter { .. } => "Diameter",
        om_measure::MeasurementKind::Angle { .. } => "Angle",
        om_measure::MeasurementKind::Point { .. } => "Point",
        om_measure::MeasurementKind::LineProfile { .. } => "Line Profile",
    }
}

pub(crate) fn annotation_type_label(type_name: &str) -> String {
    match type_name {
        "callout" => "Callout",
        "text" => "Text",
        "highlight_rect" => "Highlight",
        "highlight_ellipse" => "Ellipse",
        "arrow" => "Arrow",
        "pin" => "Pin",
        "trace" => "Trace",
        other => other,
    }
    .to_string()
}
