//! Processing tools: implemented operations that open the real workflows,
//! plus the still-planned operations. Shared by the dock "Processing" tab and
//! the Analysis workspace "Process" inspector.

use eframe::egui::{vec2, Align, Button, Color32, Frame, Label, Layout, Margin, RichText, Stroke, Ui};

use crate::app::{OpenMicroApp, RailTab, Workspace};
use crate::theme::{self, alpha};
use crate::widgets::ToastKind;

#[derive(Clone, Copy)]
enum ToolAction {
    FocusStack,
    BoardScan,
    TwoSided,
    Adjustments,
}

impl OpenMicroApp {
    fn open_focus_stack_tool(&mut self) {
        self.focus_stack.open = true;
    }

    fn open_board_scan_tool(&mut self) {
        self.workspace = Workspace::Live;
        if !self.board_scan.mode_active {
            self.toggle_board_scan();
        } else {
            self.rail_tab = RailTab::Capture;
            self.show_left = true;
        }
    }

    fn open_two_sided_tool(&mut self) {
        if self.two_sided.open {
            return;
        }
        if self.board_scan.both_ready() {
            self.open_two_sided_window();
            return;
        }
        if let Some(id) = self.library.open_board_id().map(str::to_string) {
            let both = self
                .library
                .index
                .find_board(&id)
                .map(|b| b.has_both_sides())
                .unwrap_or(false);
            if both {
                self.open_two_sided_for_board(&id);
                return;
            }
        }
        self.toast(
            ToastKind::Info,
            "Two-sided alignment",
            Some(
                "Scan Front and Back in Board Scan (F7), or open a board with both sides in the Library, then press Align sides…."
                    .into(),
            ),
        );
    }

    fn open_adjustments_tool(&mut self) {
        self.workspace = Workspace::Live;
        self.rail_tab = RailTab::Capture;
        self.show_left = true;
    }

    /// Renders the Processing tool cards. Works in wide (dock) and narrow
    /// (inspector) containers: the grid adapts to the available width.
    pub fn ui_processing_tools(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let avail = ui.available_width();
        let cols: usize = if avail >= 820.0 {
            3
        } else if avail >= 480.0 {
            2
        } else {
            1
        };
        let gap = 8.0f32;
        let card_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).max(200.0);

        // ---- Ready-to-use tools (implemented) --------------------------------
        ui.horizontal(|ui| {
            theme::section_label(ui, &p, "Ready to use");
            ui.label(
                RichText::new("Implemented tools — pick one to open")
                    .size(10.5)
                    .color(p.text_faint),
            );
        });
        ui.add_space(4.0);

        let fs = &self.focus_stack;
        let (fs_status, fs_col) = if fs.running {
            (
                format!("Stacking {}/{}…", fs.progress.0, fs.progress.1),
                p.warning,
            )
        } else if fs.result.is_some() {
            ("Result ready".to_string(), p.success)
        } else if !fs.frames.is_empty() {
            (format!("{} frame(s) staged", fs.frames.len()), p.success)
        } else {
            ("Ready".to_string(), p.success)
        };

        let (bs_status, bs_col) = if self.board_scan.mode_active {
            let n = self.board_scan.tile_count(self.board_scan.active_side);
            (
                format!("Active · {} tile{}", n, if n == 1 { "" } else { "s" }),
                p.success,
            )
        } else if self.board_scan.both_ready() {
            ("Front + Back scanned".to_string(), p.success)
        } else {
            ("Ready".to_string(), p.success)
        };

        let lib_board_both = self
            .library
            .open_board_id()
            .and_then(|id| self.library.index.find_board(id))
            .map(|b| b.has_both_sides())
            .unwrap_or(false);
        let (ts_status, ts_col) = if self.two_sided.open {
            ("Window open".to_string(), p.success)
        } else if self.board_scan.both_ready() || lib_board_both {
            ("Sides ready".to_string(), p.success)
        } else {
            ("Needs Front + Back".to_string(), p.text_faint)
        };

        let tools: [(&str, String, Color32, &str, &str, ToolAction); 4] = [
            (
                "Focus stacking (EDF)",
                fs_status,
                fs_col,
                "Merge frames captured at different focus planes into one sharp composite and a depth map.",
                "Open focus stack…",
                ToolAction::FocusStack,
            ),
            (
                "Board Scan & stitch",
                bs_status,
                bs_col,
                "Pan across a board, auto-stitch overlapping tiles into a panorama, and scan Front + Back.",
                "Board Scan (F7)",
                ToolAction::BoardScan,
            ),
            (
                "Two-sided alignment",
                ts_status,
                ts_col,
                "Register PCB back to front by shape, via/hole matching, or manual zoomed feature picks.",
                "Align sides…",
                ToolAction::TwoSided,
            ),
            (
                "Image adjustments",
                "Live".to_string(),
                p.success,
                "Brightness, contrast, saturation, hue, gamma, white balance, sharpness, invert, grayscale — software pipeline on every frame.",
                "Open Capture panel",
                ToolAction::Adjustments,
            ),
        ];

        let mut action: Option<ToolAction> = None;
        for chunk in tools.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(gap, gap);
                for (title, status, col, desc, btn, act) in chunk {
                    ui.allocate_ui_with_layout(
                        vec2(card_w, 126.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(card_w);
                            Frame::new()
                                .fill(p.raised)
                                .stroke(Stroke::new(1.0, p.line_soft))
                                .corner_radius(8)
                                .inner_margin(Margin::same(10))
                                .show(ui, |ui| {
                                    ui.set_width(card_w - 20.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(*title)
                                                .size(12.5)
                                                .strong()
                                                .color(p.text),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            theme::chip(ui, status, *col, alpha(*col, 26));
                                        });
                                    });
                                    ui.add_space(3.0);
                                    ui.add(
                                        Label::new(
                                            RichText::new(*desc).size(10.8).color(p.text_dim),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(6.0);
                                    let b = Button::new(RichText::new(*btn).size(11.0).color(p.text))
                                        .fill(p.hover)
                                        .stroke(Stroke::new(1.0, p.line))
                                        .corner_radius(5)
                                        .min_size(vec2(card_w - 20.0, 24.0));
                                    if ui.add(b).clicked() {
                                        action = Some(*act);
                                    }
                                });
                        },
                    );
                }
            });
            ui.add_space(gap);
        }
        if let Some(act) = action {
            match act {
                ToolAction::FocusStack => self.open_focus_stack_tool(),
                ToolAction::BoardScan => self.open_board_scan_tool(),
                ToolAction::TwoSided => self.open_two_sided_tool(),
                ToolAction::Adjustments => self.open_adjustments_tool(),
            }
        }

        // ---- Planned operations (not implemented yet) ------------------------
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            theme::section_label(ui, &p, "Planned");
            ui.label(
                RichText::new("Not implemented yet — listed for the roadmap")
                    .size(10.5)
                    .color(p.text_faint),
            );
        });
        ui.add_space(4.0);
        let planned: [(&str, &str); 6] = [
            (
                "HDR exposure fusion",
                "Merge bracketed exposures to tame glare on solder and metal.",
            ),
            (
                "Edge-preserving denoise",
                "Bilateral / non-local means cleaning without blurring edges.",
            ),
            (
                "Segmentation & count",
                "OTSU, watershed and colour masks with object counting.",
            ),
            (
                "Line profile",
                "Intensity cross-section for trace width and edge measurements.",
            ),
            (
                "Pseudo colour & surface plot",
                "False-colour mapping and 3D intensity views for inspection.",
            ),
            (
                "Filters & morphology",
                "Curves, kernels, convolution, morphology and colour tools.",
            ),
        ];
        for chunk in planned.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(gap, gap);
                for (title, desc) in chunk {
                    ui.allocate_ui_with_layout(
                        vec2(card_w, 72.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(card_w);
                            Frame::new()
                                .fill(p.panel)
                                .stroke(Stroke::new(1.0, p.line_soft))
                                .corner_radius(8)
                                .inner_margin(Margin::same(10))
                                .show(ui, |ui| {
                                    ui.set_width(card_w - 20.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(*title)
                                                .size(12.0)
                                                .strong()
                                                .color(p.text_dim),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            theme::chip(ui, "planned", p.text_faint, p.hover);
                                        });
                                    });
                                    ui.add_space(2.0);
                                    ui.add(
                                        Label::new(
                                            RichText::new(*desc)
                                                .size(10.5)
                                                .color(p.text_faint),
                                        )
                                        .wrap(),
                                    );
                                });
                        },
                    );
                }
            });
            ui.add_space(gap);
        }
    }
}
