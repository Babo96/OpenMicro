//! OpenMicro desktop shell — an egui/eframe instrument UI wired to the fake camera.
//!
//! Modules:
//! - [`app`]: state, per-frame orchestration, shortcuts and actions
//! - [`session`]: camera lifecycle, frame channel, texture upload, fps, snaps
//! - [`recording`]: recording options, frame pacing and output naming (om-encode)
//! - [`theme`]: "Darkroom Instrument" tokens and egui styling
//! - [`top_bar`]: title bar, instrument strip, status bar
//! - [`controls_panel`]: icon rail, context panel (Capture), inspector
//! - [`camera_view`]: canvas, pan/zoom, overlays, floating toolbar
//! - [`popout`]: camera popout presentation window (second native viewport)
//! - [`marking`]: marking/measurement state, screen↔image transform, pure helpers
//! - [`marking_canvas`]: canvas marking/caliper interaction, overlay painting, inline labels
//! - [`calibration_ui`]: non-modal calibration window
//! - [`board_scan`]: Board Scan tile-stitching + two-sided alignment state (UI-independent)
//! - [`board_scan_ui`]: Board Scan panel and the two-sided alignment window
//! - [`focus_stack`]: focus stacking (EDF) workflow state — frames, background job, PNG export
//! - [`focus_stack_ui`]: Focus stacking window (capture/import, options, result + depth preview, Save As)
//! - [`library`]: board manifests, library index, thumbnails and viewer state
//! - [`still_marking`]: annotation state, transforms and sidecar persistence for still viewers
//! - [`still_marking_ui`]: still viewer canvas input, annotating overlay, toolbar and panels
//! - [`library_ui`]: library panel, gallery, board / image viewers and pairing dialog
//! - [`settings`]: persisted settings (library folder) under the OS config dir
//! - [`settings_ui`]: Settings window (library folder, Browse…, Apply)
//! - [`dock`]: bottom dock (Measurements, Markings, Layers, History, Processing, Histogram)
//! - [`widgets`] / [`icons`]: shared custom widgets and vector icons

// Release builds on Windows are GUI apps (no console window); debug builds keep the console for logs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod board_scan;
mod board_scan_ui;
mod calibration_ui;
mod camera_view;
mod controls_panel;
mod dock;
mod focus_helper;
mod focus_stack;
mod focus_stack_ui;
mod icons;
mod library;
mod library_ui;
mod marking;
mod marking_canvas;
mod placeholders;
mod popout;
mod processing_ui;
mod recording;
mod session;
mod settings;
mod settings_ui;
mod still_marking;
mod still_marking_ui;
mod theme;
mod top_bar;
mod widgets;

use eframe::egui;

fn main() -> eframe::Result {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_target(false)
        .compact()
        .init();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([1024.0, 640.0])
            .with_title("OpenMicro"),
        ..Default::default()
    };
    eframe::run_native(
        "OpenMicro",
        options,
        Box::new(|cc| Ok(Box::new(app::OpenMicroApp::new(cc)))),
    )
}
