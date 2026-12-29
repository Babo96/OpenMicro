//! Focus stacking (EDF) window.
//!
//! Painting only: the workflow state lives in `focus_stack.rs` (frames, the
//! background job, results and export helpers). This module renders the
//! floating window, caches uploaded egui textures and runs the file dialogs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, ColorImage, Context, CornerRadius, FontFamily, FontId,
    Frame, Label, Layout, Margin, Rect, Response, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};
use om_edf::BlendMode;

use crate::app::OpenMicroApp;
use crate::focus_stack::{
    default_save_dir, default_save_name, save_depth_png, save_result_png, unique_save_path,
    ResultView, SaveKind, MAX_STACK_FRAMES,
};
use crate::icons::{self, Icon};
use crate::theme::{self, alpha, Palette};
use crate::widgets::ToastKind;

/// Cached GPU textures for the focus stack window (not testable state).
#[derive(Default)]
pub struct FocusStackUi {
    /// Result preview texture, keyed by `(result serial, view)`.
    result_tex: Option<((u64, ResultView), TextureHandle)>,
    /// Frame thumbnails keyed by frame id.
    frame_thumbs: HashMap<u64, TextureHandle>,
}

/// Window actions collected while drawing and executed after the borrows end.
#[derive(Default)]
struct FsActions {
    add_live: bool,
    add_files: bool,
    remove_last: bool,
    clear: bool,
    run: bool,
    save: Option<SaveKind>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FsBtnKind {
    Accent,
    Normal,
}

/// Focus-stack button: same visual language as the other painted buttons
/// (`library_ui::lib_button` / `board_scan_ui::bs_button`), with optional icon
/// and shortcut hint. `width <= 0` sizes to the content.
#[allow(clippy::too_many_arguments)]
fn fs_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Option<Icon>,
    label: &str,
    shortcut: Option<&str>,
    kind: FsBtnKind,
    enabled: bool,
    width: f32,
) -> Response {
    let height = 30.0;
    let font = FontId::new(12.0, FontFamily::Proportional);
    let width = if width <= 0.0 {
        let text_w = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font.clone(), p.text)
            .size()
            .x;
        let icon_w = if icon.is_some() { 21.0 } else { 0.0 };
        let key_w = shortcut
            .map(|k| {
                ui.painter()
                    .layout_no_wrap(
                        k.to_owned(),
                        FontId::new(9.5, FontFamily::Monospace),
                        p.text_dim,
                    )
                    .size()
                    .x
                    + 12.0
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
    } else if kind == FsBtnKind::Accent {
        (p.accent, p.accent, p.accent_ink, p.accent_ink)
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
        icons::paint(painter, icon_rect, icon, icon_color, 1.5);
        x += 21.0;
    }
    painter.text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    if let Some(key) = shortcut {
        let kc = if kind == FsBtnKind::Accent && enabled {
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

/// Compact segmented control that honours `enabled` and shows per-option
/// tooltips (`options` entries are `(value, label, tooltip)`).
fn fs_segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    p: &Palette,
    enabled: bool,
    current: &mut T,
    options: &[(T, &str, &str)],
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
                for (value, label, tip) in options {
                    let selected = *current == *value;
                    let (fg, fill) = if !enabled {
                        if selected {
                            (p.text_dim, p.hover)
                        } else {
                            (p.text_faint, Color32::TRANSPARENT)
                        }
                    } else if selected {
                        (p.accent_ink, p.accent)
                    } else {
                        (p.text_dim, Color32::TRANSPARENT)
                    };
                    let btn = egui::Button::new(
                        RichText::new(*label).size(12.0).color(fg).strong(),
                    )
                    .fill(fill)
                    .stroke(Stroke::NONE)
                    .corner_radius(5)
                    .min_size(vec2(56.0, 22.0));
                    let resp = ui.add_enabled(enabled, btn);
                    let resp = if tip.is_empty() {
                        resp
                    } else {
                        resp.on_hover_text(*tip)
                    };
                    if resp.clicked() && !selected {
                        *current = *value;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// Start directory for a file dialog: `dir` when it exists, otherwise its
/// nearest existing ancestor.
fn existing_start_dir(dir: &Path) -> PathBuf {
    if dir.is_dir() {
        dir.to_path_buf()
    } else {
        dir.ancestors()
            .find(|p| p.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dir.to_path_buf())
    }
}

impl OpenMicroApp {
    // -----------------------------------------------------------------------
    // Window (called every frame; no-op when closed)
    // -----------------------------------------------------------------------

    pub fn ui_focus_stack_window(&mut self, ctx: &Context) {
        if !self.focus_stack.open {
            return;
        }
        let p = self.palette();
        let mut open = true;
        let mut actions = FsActions::default();
        let screen = ctx.content_rect();
        let max_scroll = (screen.height() - 110.0).max(260.0);
        egui::Window::new("Focus stacking (EDF)")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(620.0)
            .default_height(680.0)
            .min_width(500.0)
            .constrain_to(screen)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .id_salt("om_focus_stack_scroll")
                    .max_height(max_scroll)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        self.ui_focus_stack_content(ui, &p, ctx, &mut actions);
                    });
            });
        if !open {
            self.focus_stack.open = false;
        }
        if actions.add_live {
            self.focus_stack_add_live_frame();
        }
        if actions.add_files {
            self.focus_stack_add_files();
        }
        if actions.remove_last {
            self.focus_stack.remove_last();
        }
        if actions.clear {
            self.focus_stack.clear();
            self.focus_stack_ui.frame_thumbs.clear();
        }
        if actions.run {
            self.start_focus_stack();
        }
        if let Some(kind) = actions.save {
            self.save_focus_stack_result(kind);
        }
    }

    fn ui_focus_stack_content(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        ctx: &Context,
        actions: &mut FsActions,
    ) {
        let running = self.focus_stack.running;
        let has_frames = !self.focus_stack.frames.is_empty();

        // ---- Header --------------------------------------------------------
        ui.add_space(2.0);
        ui.add(
            Label::new(
                RichText::new(
                    "Turn the focus ring a little between captures so different areas come into focus. \
                     Keep framing steady — small shifts are aligned automatically.",
                )
                .size(11.5)
                .color(p.text_dim),
            )
            .wrap(),
        );
        ui.add_space(8.0);

        // ---- Action row ----------------------------------------------------
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let add_live = fs_button(
                ui,
                p,
                Some(Icon::Plus),
                "Add live frame",
                Some("F6"),
                FsBtnKind::Accent,
                !running,
                0.0,
            )
            .on_hover_text("Add the currently displayed camera frame to the stack (F6)");
            if add_live.clicked() && !running {
                actions.add_live = true;
            }
            let add_files = fs_button(
                ui,
                p,
                None,
                "Add files…",
                None,
                FsBtnKind::Normal,
                !running,
                0.0,
            )
            .on_hover_text("Import PNG / JPG / TIFF / WebP / BMP frames from disk");
            if add_files.clicked() && !running {
                actions.add_files = true;
            }
            let remove = fs_button(
                ui,
                p,
                None,
                "Remove last",
                None,
                FsBtnKind::Normal,
                !running && has_frames,
                0.0,
            )
            .on_hover_text("Remove the most recently added frame");
            if remove.clicked() && !running && has_frames {
                actions.remove_last = true;
            }
            let clear = fs_button(
                ui,
                p,
                None,
                "Clear",
                None,
                FsBtnKind::Normal,
                !running && has_frames,
                0.0,
            )
            .on_hover_text("Remove every frame and the current result");
            if clear.clicked() && !running && has_frames {
                actions.clear = true;
            }
        });

        // ---- Empty-stack mini steps ---------------------------------------
        if !has_frames {
            ui.add_space(8.0);
            Frame::new()
                .fill(p.panel)
                .stroke(Stroke::new(1.0, p.line_soft))
                .corner_radius(8)
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                        for (i, text) in [
                            "Frame an area",
                            "Turn the focus ring slightly",
                            "Add frame (F6) — repeat",
                            "Stack frames",
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            theme::chip(ui, &(i + 1).to_string(), p.accent, p.accent_soft);
                            ui.label(RichText::new(text).size(11.0).color(p.text_dim));
                            if i < 3 {
                                ui.label(RichText::new("→").size(11.0).color(p.text_faint));
                            }
                        }
                    });
                });
        }

        // ---- Frame strip ---------------------------------------------------
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let count = self.focus_stack.frames.len();
            let text = match self.focus_stack.dims() {
                Some((w, h)) => format!("Frames: {count} · {w}×{h}"),
                None => format!("Frames: {count}"),
            };
            ui.label(RichText::new(text).size(12.0).strong().color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if running {
                    theme::chip(ui, "stacking…", p.accent, p.accent_soft);
                } else if count > 0 {
                    theme::chip(
                        ui,
                        &format!("{count} / {MAX_STACK_FRAMES}"),
                        p.text_faint,
                        p.hover,
                    );
                }
            });
        });
        ui.add_space(4.0);
        if !has_frames {
            let (rect, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), 64.0),
                Sense::hover(),
            );
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, CornerRadius::same(8), p.canvas);
            painter.rect_stroke(
                rect,
                CornerRadius::same(8),
                Stroke::new(1.0, p.line_soft),
                StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "No frames yet — add live frames with F6 or import files.",
                FontId::new(11.0, FontFamily::Proportional),
                p.text_faint,
            );
        } else {
            self.ui_focus_stack_strip(ui, p, ctx);
        }

        // ---- Options row ---------------------------------------------------
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            let mut align = self.focus_stack.align;
            let align_resp = ui
                .add_enabled(
                    !running,
                    egui::Checkbox::new(
                        &mut align,
                        RichText::new("Align frames (translation)")
                            .size(12.0)
                            .color(if running { p.text_faint } else { p.text }),
                    ),
                )
                .on_hover_text(
                    "Compensates small camera shifts between captures (phase correlation)",
                );
            if align_resp.changed() && !running {
                self.focus_stack.set_align(align);
            }
            ui.add_space(2.0);
            ui.label(RichText::new("Blend").size(11.5).color(p.text_dim));
            let mut blend = self.focus_stack.blend;
            let changed = fs_segmented(
                ui,
                p,
                !running,
                &mut blend,
                &[
                    (
                        BlendMode::Smooth,
                        "Smooth",
                        "Soft focus-weighted blend — smoothest seams",
                    ),
                    (
                        BlendMode::Sharpest,
                        "Sharpest",
                        "Crisp winner per pixel with feathered seams",
                    ),
                ],
            );
            if changed && !running {
                self.focus_stack.set_blend(blend);
            }
        });

        // ---- Run row / progress --------------------------------------------
        ui.add_space(10.0);
        if running {
            let (done, total) = self.focus_stack.progress;
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0).color(p.accent));
                let text = if done == 0 {
                    format!("Preparing {total} frame(s)…")
                } else {
                    format!("Processing frame {done} of {total}…")
                };
                ui.label(RichText::new(text).size(12.0).color(p.text));
            });
            ui.add_space(4.0);
            let frac = if total > 0 {
                (done as f32 / total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .desired_width(ui.available_width())
                    .fill(p.accent)
                    .animate(true),
            );
        } else {
            let can_run = self.focus_stack.frames.len() >= 2;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                let resp = fs_button(
                    ui,
                    p,
                    Some(Icon::Layers),
                    "Stack frames",
                    None,
                    FsBtnKind::Accent,
                    can_run,
                    0.0,
                );
                let resp = if can_run {
                    resp.on_hover_text("Blend the captured frames into one all-in-focus image (runs in the background)")
                } else {
                    resp.on_hover_text("Add at least two frames at different focus planes first")
                };
                if resp.clicked() && can_run {
                    actions.run = true;
                }
                if !can_run {
                    ui.label(
                        RichText::new("Add at least two frames at different focus planes.")
                            .size(11.0)
                            .color(p.text_faint),
                    );
                }
            });
        }

        // ---- Error ---------------------------------------------------------
        if let Some(err) = &self.focus_stack.error {
            ui.add_space(8.0);
            ui.add(
                Label::new(
                    RichText::new(err.as_str()).size(11.5).color(p.danger),
                )
                .wrap(),
            );
        }

        // ---- Result --------------------------------------------------------
        if !running && self.focus_stack.result.is_some() {
            ui.add_space(12.0);
            theme::card(p).show(ui, |ui| {
                ui.set_width(ui.available_width());

                // View toggle + blend chip on one row.
                ui.horizontal(|ui| {
                    let mut view = self.focus_stack.result_view;
                    let changed = fs_segmented(
                        ui,
                        p,
                        true,
                        &mut view,
                        &[
                            (ResultView::Stacked, "Stacked", ""),
                            (ResultView::DepthMap, "Depth map", ""),
                        ],
                    );
                    if changed {
                        self.focus_stack.result_view = view;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(r) = self.focus_stack.result.as_ref() {
                            let blend_label = match r.blended {
                                BlendMode::Smooth => "Smooth blend",
                                BlendMode::Sharpest => "Sharpest blend",
                            };
                            theme::chip(ui, blend_label, p.text_dim, p.hover);
                        }
                    });
                });
                let view = self.focus_stack.result_view;
                let Some(result) = self.focus_stack.result.as_ref() else {
                    return;
                };

                // Preview texture, cached by (serial, view).
                let key = (result.serial, view);
                let stale = self
                    .focus_stack_ui
                    .result_tex
                    .as_ref()
                    .map(|(k, _)| *k)
                    != Some(key);
                if stale {
                    let img = result.image_for(view);
                    let color = ColorImage::from_rgba_unmultiplied(
                        [img.width as usize, img.height as usize],
                        &img.rgba,
                    );
                    let tex = ctx.load_texture(
                        format!(
                            "om_fs_result_{}_{}",
                            key.0,
                            match view {
                                ResultView::Stacked => "stack",
                                ResultView::DepthMap => "depth",
                            }
                        ),
                        color,
                        TextureOptions::LINEAR,
                    );
                    self.focus_stack_ui.result_tex = Some((key, tex));
                }
                let Some(tex) = self
                    .focus_stack_ui
                    .result_tex
                    .as_ref()
                    .map(|(_, t)| t.clone())
                else {
                    return;
                };

                ui.add_space(6.0);
                let preview_h = 320.0;
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), preview_h), Sense::hover());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, CornerRadius::same(8), p.canvas);
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(8),
                    Stroke::new(1.0, p.line_soft),
                    StrokeKind::Inside,
                );
                let inner = rect.shrink(6.0);
                let (iw, ih) = (result.width() as f32, result.height() as f32);
                let scale = (inner.width() / iw).min(inner.height() / ih).max(0.0001);
                let img_rect = Rect::from_center_size(rect.center(), vec2(iw * scale, ih * scale));
                painter.image(
                    tex.id(),
                    img_rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );

                // Caption
                ui.add_space(6.0);
                let aligned = result.aligned_count();
                let n_aligned = result.alignment.len();
                let stats = format!(
                    "{} frames · {}×{} · {:.2} s · aligned {}/{}",
                    result.used_frames,
                    result.width(),
                    result.height(),
                    result.elapsed_ms as f64 / 1000.0,
                    aligned,
                    n_aligned
                );
                match view {
                    ResultView::Stacked => {
                        ui.add(
                            Label::new(
                                RichText::new(format!("All-in-focus · {stats}"))
                                    .size(11.5)
                                    .color(p.text_dim),
                            )
                            .wrap(),
                        );
                    }
                    ResultView::DepthMap => {
                        ui.add(
                            Label::new(
                                RichText::new(
                                    "Depth/focus plane map — brighter = later frame in the stack",
                                )
                                .size(11.5)
                                .color(p.text_dim),
                            )
                            .wrap(),
                        );
                        ui.add(
                            Label::new(RichText::new(stats).size(10.5).color(p.text_faint)).wrap(),
                        );
                    }
                }

                // Save buttons
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    let save_stack = fs_button(
                        ui,
                        p,
                        None,
                        "Save PNG…",
                        None,
                        FsBtnKind::Accent,
                        true,
                        0.0,
                    )
                    .on_hover_text("Save the all-in-focus composite as a PNG (defaults to the library folder)");
                    if save_stack.clicked() {
                        actions.save = Some(SaveKind::Stack);
                    }
                    let save_depth = fs_button(
                        ui,
                        p,
                        None,
                        "Save depth map…",
                        None,
                        FsBtnKind::Normal,
                        true,
                        0.0,
                    )
                    .on_hover_text("Save the grayscale depth (focus plane) map as a PNG");
                    if save_depth.clicked() && actions.save.is_none() {
                        actions.save = Some(SaveKind::Depth);
                    }
                });
            });
        }
    }

    /// Frame thumbnail strip (uploads textures lazily, prunes removed frames).
    fn ui_focus_stack_strip(&mut self, ui: &mut Ui, p: &Palette, ctx: &Context) {
        let ids: Vec<u64> = self.focus_stack.frames.iter().map(|f| f.id).collect();
        self.focus_stack_ui
            .frame_thumbs
            .retain(|id, _| ids.contains(id));
        for f in &self.focus_stack.frames {
            if let std::collections::hash_map::Entry::Vacant(slot) =
                self.focus_stack_ui.frame_thumbs.entry(f.id)
            {
                if let Some(t) = &f.thumb {
                    let color = ColorImage::from_rgba_unmultiplied(
                        [t.width as usize, t.height as usize],
                        &t.rgba,
                    );
                    let tex = ctx.load_texture(
                        format!("om_fs_thumb_{}", f.id),
                        color,
                        TextureOptions::LINEAR,
                    );
                    slot.insert(tex);
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for (idx, f) in self.focus_stack.frames.iter().enumerate() {
                let tex = self.focus_stack_ui.frame_thumbs.get(&f.id).cloned();
                let (rect, resp) =
                    ui.allocate_exact_size(vec2(96.0, 60.0), Sense::hover());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, CornerRadius::same(6), p.canvas);
                if let Some(tex) = tex.as_ref() {
                    let inner = rect.shrink(1.0);
                    let (iw, ih) = (f.width.max(1) as f32, f.height.max(1) as f32);
                    let scale = (inner.width() / iw).min(inner.height() / ih).max(0.0001);
                    let img_rect =
                        Rect::from_center_size(rect.center(), vec2(iw * scale, ih * scale));
                    painter.image(
                        tex.id(),
                        img_rect,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(6),
                    Stroke::new(1.0, p.line),
                    StrokeKind::Inside,
                );
                // Index badge, top-left.
                let font = FontId::new(9.5, FontFamily::Monospace);
                let galley = painter.layout_no_wrap(format!("{}", idx + 1), font, p.accent_ink);
                let bw = galley.size().x + 8.0;
                let brect = Rect::from_min_size(
                    pos2(rect.left() + 4.0, rect.top() + 4.0),
                    vec2(bw, 14.0),
                );
                painter.rect_filled(brect, CornerRadius::same(4), p.accent);
                painter.galley(
                    pos2(brect.left() + 4.0, brect.center().y - galley.size().y * 0.5),
                    galley,
                    p.accent_ink,
                );
                let source = f.source.label();
                resp.on_hover_text(format!(
                    "Frame {} · {source} · {}×{}",
                    idx + 1,
                    f.width,
                    f.height
                ));
            }
        });
    }

    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    /// F6: open the window when closed, otherwise add the current frame.
    pub fn focus_stack_f6(&mut self) {
        if !self.focus_stack.open {
            self.focus_stack.open = true;
        } else {
            self.focus_stack_add_live_frame();
        }
    }

    /// Add the currently displayed (processed) camera frame to the stack.
    pub fn focus_stack_add_live_frame(&mut self) {
        if self.focus_stack.running {
            self.toast(
                ToastKind::Info,
                "Stacking in progress",
                Some("Wait for the stack to finish before adding frames.".into()),
            );
            return;
        }
        if self.frozen {
            self.toast(
                ToastKind::Warning,
                "Camera is frozen — press Space to unfreeze before adding focus-stack frames",
                None,
            );
            return;
        }
        let Some(frame) = self.session.displayed.clone() else {
            self.toast(
                ToastKind::Warning,
                "Nothing to add yet",
                Some("No frame has been received from the camera.".into()),
            );
            return;
        };
        if let Err(e) = self.focus_stack.add_from_display(&frame) {
            tracing::warn!("focus stack frame rejected: {e}");
            self.toast(ToastKind::Error, "Frame not added", Some(e));
        }
    }

    /// Choose image files and append them to the stack.
    pub fn focus_stack_add_files(&mut self) {
        let dir = default_save_dir();
        let start = existing_start_dir(&dir);
        let Some(paths) = rfd::FileDialog::new()
            .set_title("Add frames to focus stack")
            .set_directory(&start)
            .add_filter("Images", &["png", "jpg", "jpeg", "tif", "tiff", "webp", "bmp"])
            .pick_files()
        else {
            return;
        };
        let before = self.focus_stack.count();
        match self.focus_stack.add_files(&paths) {
            Ok(n) => {
                self.toast(
                    ToastKind::Info,
                    format!("Added {n} frame{}", if n == 1 { "" } else { "s" }),
                    None,
                );
            }
            Err(e) => {
                let added = self.focus_stack.count().saturating_sub(before);
                if added > 0 {
                    self.toast(
                        ToastKind::Warning,
                        format!("Added {added} frame{}", if added == 1 { "" } else { "s" }),
                        Some(e),
                    );
                } else {
                    self.toast(ToastKind::Error, "Frames not added", Some(e));
                }
            }
        }
    }

    /// Start the background stack. Refusals are toasted; the window's error
    /// line shows engine errors once the job finishes.
    pub fn start_focus_stack(&mut self) {
        if let Err(e) = self.focus_stack.start_stack() {
            self.toast(ToastKind::Warning, "Could not start focus stack", Some(e));
        }
    }

    /// Save-As dialog + PNG export for the current result.
    fn save_focus_stack_result(&mut self, kind: SaveKind) {
        if self.focus_stack.running {
            return;
        }
        let Some(result) = self.focus_stack.result.as_ref() else {
            return;
        };
        let dir = default_save_dir();
        let start = existing_start_dir(&dir);
        let slug = crate::board_scan::utc_slug();
        let default_name = unique_save_path(&dir, kind, &slug)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| default_save_name(kind, &slug));
        let Some(chosen) = rfd::FileDialog::new()
            .set_title(kind.dialog_title())
            .set_directory(&start)
            .set_file_name(&default_name)
            .add_filter("PNG image", &["png"])
            .save_file()
        else {
            return;
        };
        let path = crate::board_scan::ensure_extension(chosen, "png");
        let saved = match kind {
            SaveKind::Stack => save_result_png(result, &path),
            SaveKind::Depth => save_depth_png(result, &path),
        };
        match saved {
            Ok(()) => {
                let detail = path.display().to_string();
                tracing::info!("saved {} to {detail}", kind.prefix());
                // Pick up the file in Library → Images when saved under the
                // active library root (files saved elsewhere are simply not
                // indexed).
                self.library.refresh();
                self.library.mark_dirty();
                let title = match kind {
                    SaveKind::Stack => "Focus stack saved",
                    SaveKind::Depth => "Depth map saved",
                };
                self.toast(ToastKind::Success, title, Some(detail));
            }
            Err(e) => {
                tracing::warn!("focus stack save failed: {e}");
                self.toast(ToastKind::Error, "Save failed", Some(e));
            }
        }
    }
}
