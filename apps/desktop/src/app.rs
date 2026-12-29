//! Application state and the per-frame orchestration for the OpenMicro shell.

use std::path::PathBuf;

use eframe::egui::{self, Context, Key, Modifiers, Pos2, Rect, Ui, Vec2};
use om_core::controls::{ids, ControlValue};
use om_core::frame::PixelFormat;
use om_core::orientation::ImageOrientation;

use crate::dock::DockTab;
use crate::focus_helper::FocusHelper;
use crate::marking::{
    export_csv, format_microns_per_px, CaliperKind, CanvasTarget, MarkingState, Tool,
};
use crate::recording::{self, RecordOptions};
use crate::session::{format_fps, CameraSession, SessionStatus};
use crate::theme::{self, Palette};
use crate::widgets::{Histogram, Toast, ToastKind};

/// Zoom limits in "image pixels per physical screen pixel" (1.0 = 100%).
pub const MIN_ZOOM: f32 = 0.05;
pub const MAX_ZOOM: f32 = 40.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Workspace {
    Live,
    Analysis,
}

impl Workspace {
    pub const ALL: [(Workspace, &'static str); 2] =
        [(Workspace::Live, "Live"), (Workspace::Analysis, "Analysis")];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Preset {
    Solder,
    InspectPcb,
    ReadIc,
    PhotographBoard,
    ReverseEngineer,
}

impl Preset {
    pub const ALL: [Preset; 5] = [
        Preset::Solder,
        Preset::InspectPcb,
        Preset::ReadIc,
        Preset::PhotographBoard,
        Preset::ReverseEngineer,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Preset::Solder => "Solder",
            Preset::InspectPcb => "Inspect PCB",
            Preset::ReadIc => "Read IC marking",
            Preset::PhotographBoard => "Photograph board",
            Preset::ReverseEngineer => "Reverse-engineer",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Preset::Solder => "Lean low-latency layout, panels and dock hidden",
            Preset::InspectPcb => "Full inspection layout, Measurements dock",
            Preset::ReadIc => "Contrast-forward look, Markings dock",
            Preset::PhotographBoard => "Neutral colour, Histogram dock",
            Preset::ReverseEngineer => "Layers dock, neutral manual-style look",
        }
    }

    /// Accent dot colour for the preset chip.
    pub fn ink(self, p: &Palette) -> egui::Color32 {
        match self {
            Preset::Solder => p.exposure,
            Preset::InspectPcb => p.accent,
            Preset::ReadIc => p.measurement,
            Preset::PhotographBoard => p.wb,
            Preset::ReverseEngineer => p.success,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RailTab {
    Capture,
    Library,
    Layers,
    Measures,
    History,
}

impl RailTab {
    pub const ALL: [RailTab; 5] = [
        RailTab::Capture,
        RailTab::Library,
        RailTab::Layers,
        RailTab::Measures,
        RailTab::History,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RailTab::Capture => "Cam",
            RailTab::Library => "Lib",
            RailTab::Layers => "Layers",
            RailTab::Measures => "Meas",
            RailTab::History => "Hist",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            RailTab::Capture => "Capture",
            RailTab::Library => "Library",
            RailTab::Layers => "Layers",
            RailTab::Measures => "Measurements",
            RailTab::History => "History",
        }
    }
}

/// Canvas view transform. `zoom` is image pixels → physical screen pixels
/// (1.0 = 100%, one image pixel per physical display pixel); `pan` is the offset
/// of the image centre from the canvas centre in logical points.
#[derive(Clone, Debug)]
pub struct CanvasState {
    pub zoom: f32,
    pub pan: Vec2,
    pub fit_zoom: f32,
    pub fit_requested: bool,
    /// True while the view is in "Fit" mode, so window/canvas resizes re-fit.
    pub fit_active: bool,
    pub last_dims: [u32; 2],
    pub last_rect: Rect,
}

impl Default for CanvasState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: Vec2::ZERO,
            fit_zoom: 1.0,
            fit_requested: true,
            fit_active: true,
            last_dims: [0, 0],
            last_rect: Rect::NOTHING,
        }
    }
}

pub struct OpenMicroApp {
    pub session: CameraSession,

    // Chrome / layout
    pub dark: bool,
    pub time: f64,
    pub workspace: Workspace,
    pub preset: Preset,
    pub preset_touched: bool,
    pub rail_tab: RailTab,
    pub dock_tab: DockTab,
    pub show_left: bool,
    pub show_inspector: bool,
    pub show_dock: bool,
    /// Tab toggles a chrome-free canvas (focus mode).
    pub focus_mode: bool,
    /// Last measured dock height, used to lift the toast stack.
    pub dock_height: f32,

    // Capture state
    pub frozen: bool,
    /// Recording options edited in the Capture panel (applied on next start).
    pub record_opts: RecordOptions,
    pub last_snap: Option<PathBuf>,

    // Canvas + annotations / calibrated measurements
    pub canvas: CanvasState,
    pub mark: MarkingState,

    // Camera popout presentation window (second native viewport). Shares the
    // live frame and `mark` document/tool/selection with the main window; only
    // the view transform is its own.
    pub popout_open: bool,
    pub popout_canvas: CanvasState,
    pub popout_fullscreen: bool,

    // Inspector selection (control id)
    pub selected_control: Option<String>,

    // Toasts
    pub toasts: Vec<Toast>,

    // Histogram
    pub histogram: Option<Histogram>,
    hist_key: Option<(u64, u64)>,
    hist_tick: u32,

    /// Live focus/sharpness helper (Electroscope-style meter with peak hold).
    pub focus: FocusHelper,

    /// Logical points per physical pixel, cached each frame from the egui context.
    pub ppp: f32,

    // Board Scan + two-sided alignment
    pub board_scan: crate::board_scan::BoardScanState,
    pub two_sided: crate::board_scan::TwoSidedState,
    pub board_scan_ui: crate::board_scan_ui::BoardScanUi,
    /// Auto-align request waiting one spinner frame before it runs.
    pub two_sided_pending: Option<om_align::AlignMethod>,
    pub two_sided_spinner_shown: bool,
    /// Time of the last successful tile capture (canvas confirmation badge).
    pub board_capture_flash: f64,

    // Library
    pub library: crate::library::LibraryState,
    pub library_ui: crate::library_ui::LibraryUi,
    /// `TwoSidedState::alignment_rev` last written to the library manifest.
    pub two_sided_library_synced_rev: u64,
    /// Previous frame's `two_sided.open` (detect the window closing).
    pub two_sided_was_open: bool,

    // Focus stacking (EDF): state + cached egui textures
    pub focus_stack: crate::focus_stack::FocusStackState,
    pub focus_stack_ui: crate::focus_stack_ui::FocusStackUi,

    // Settings (persisted JSON; library folder)
    pub settings: crate::settings::Settings,
    pub settings_path: PathBuf,
    pub settings_ui: crate::settings_ui::SettingsUiState,
}

impl OpenMicroApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        // Persisted settings first: they decide the active library folder
        // (env OPENMICRO_LIBRARY_DIR > settings.library_root > default), which
        // snaps, board exports, recordings and the Library browser all use.
        let settings_path = crate::settings::default_settings_path();
        let settings = crate::settings::load_settings(&settings_path);
        crate::library::init_active_library_root(&settings);
        let library = crate::library::LibraryState::new(&crate::library::library_root());
        let session = CameraSession::start_auto();
        tracing::info!(
            camera = %session.camera_name(),
            format = %session.format_summary(),
            status = ?session.status,
            "camera session started"
        );
        Self {
            session,
            dark: true,
            time: 0.0,
            workspace: Workspace::Live,
            preset: Preset::InspectPcb,
            preset_touched: false,
            rail_tab: RailTab::Capture,
            dock_tab: DockTab::Measurements,
            show_left: true,
            show_inspector: true,
            show_dock: true,
            focus_mode: false,
            dock_height: 0.0,
            frozen: false,
            record_opts: RecordOptions::default(),
            last_snap: None,
            canvas: CanvasState::default(),
            mark: MarkingState::new(),
            popout_open: false,
            popout_canvas: CanvasState::default(),
            popout_fullscreen: false,
            selected_control: None,
            toasts: Vec::new(),
            histogram: None,
            hist_key: None,
            hist_tick: 0,
            focus: FocusHelper::new(),
            ppp: 1.0,
            board_scan: crate::board_scan::BoardScanState::new(),
            two_sided: crate::board_scan::TwoSidedState::default(),
            board_scan_ui: crate::board_scan_ui::BoardScanUi::new(),
            two_sided_pending: None,
            two_sided_spinner_shown: false,
            board_capture_flash: f64::NEG_INFINITY,
            library,
            library_ui: crate::library_ui::LibraryUi::default(),
            two_sided_library_synced_rev: 0,
            two_sided_was_open: false,
            focus_stack: crate::focus_stack::FocusStackState::default(),
            focus_stack_ui: crate::focus_stack_ui::FocusStackUi::default(),
            settings,
            settings_path,
            settings_ui: crate::settings_ui::SettingsUiState::default(),
        }
    }

    pub fn palette(&self) -> Palette {
        Palette::for_mode(self.dark)
    }

    pub fn is_solder(&self) -> bool {
        self.preset == Preset::Solder
    }

    // -----------------------------------------------------------------------
    // Notifications
    // -----------------------------------------------------------------------

    pub fn toast(
        &mut self,
        kind: ToastKind,
        title: impl Into<String>,
        detail: Option<String>,
    ) {
        if self.toasts.len() >= 4 {
            self.toasts.remove(0);
        }
        self.toasts.push(Toast {
            kind,
            title: title.into(),
            detail,
            created: self.time,
            duration: 5.0,
        });
    }

    // -----------------------------------------------------------------------
    // Frame orchestration
    // -----------------------------------------------------------------------

    /// Runs before any UI: poll frames, shortcuts, texture upload, histogram.
    pub fn frame_begin(&mut self, ctx: &Context) {
        self.time = ctx.input(|i| i.time);

        // 1. Pull newest frame from the channel and react to status changes.
        let before = self.session.status.clone();
        self.session.poll_frames();
        if before != self.session.status {
            match &self.session.status {
                SessionStatus::NoFrames => self.toast(
                    ToastKind::Warning,
                    "Camera stopped sending frames",
                    Some("Keeping the last frame — waiting for the stream to resume.".into()),
                ),
                SessionStatus::Live if before == SessionStatus::NoFrames => {
                    self.toast(ToastKind::Success, "Camera stream resumed", None)
                }
                _ => {}
            }
        }
        // Encoder errors / unexpected stops were recorded by the session.
        if self.session.last_recording_error().is_some() {
            if let Some(err) = self.session.take_recording_error() {
                tracing::warn!("recording stopped by encoder error: {err}");
                self.toast(ToastKind::Error, "Recording stopped", Some(err));
            }
        }

        // 2. Keyboard shortcuts (never while a text field / drag value is editing).
        self.handle_shortcuts(ctx);

        // 2a. Library: re-scan when manifests / exports changed, and drain the
        // background thumbnail / preview loaders without blocking.
        self.library.maybe_refresh();
        self.library.poll();

        // 2a'. Focus stacking: drain the background stacking job (progress and
        // completion toasts) even while the window is closed.
        let fs_update = self.focus_stack.poll_processing();
        if let Some(done) = fs_update.just_finished {
            match done {
                Ok((used, ms)) => self.toast(
                    ToastKind::Success,
                    format!("Focus stack ready · {used} frames · {:.2} s", ms as f64 / 1000.0),
                    None,
                ),
                Err(msg) => {
                    tracing::warn!("focus stacking failed: {msg}");
                    self.toast(ToastKind::Error, "Focus stacking failed", Some(msg));
                }
            }
        }
        if fs_update.changed {
            ctx.request_repaint();
        }

        // 2b. Board Scan: auto-capture + throttled live overlap hint (or, in
        // Preview mode, the throttled live feature match for the ghost layer).
        // Skipped while the two-sided alignment window is in front.
        if self.board_scan.mode_active && !self.two_sided.open {
            if let Some(frame) = self.session.displayed.clone() {
                let now = self.time;
                let preview = self.board_scan.preview_mode;
                match self.board_scan.auto_tick(&frame, now) {
                    Some(res) => self.report_board_capture(res),
                    None if !preview => self.board_scan.maybe_update_overlap(&frame, now),
                    None => {}
                }
                if preview {
                    // A capture above cleared the match; this same frame can
                    // immediately rematch. Preview mode skips the overlap hint.
                    self.board_scan.maybe_update_preview_match(&frame, now);
                    self.board_scan.ensure_preview();
                } else {
                    self.board_scan.clear_preview_match();
                }
            }
        }

        // 3. Upload the newest frame unless the view is frozen.
        if !self.frozen {
            let nearest = self.canvas.zoom >= 8.0;
            self.session.upload(ctx, nearest);
        }

        // 4. Histogram: recompute on every ~10th new displayed frame.
        if let Some(frame) = self.session.displayed.clone() {
            let key = (frame.seq, frame.timestamp_ns);
            if self.hist_key != Some(key) {
                self.hist_key = Some(key);
                self.hist_tick = self.hist_tick.wrapping_add(1);
                if (self.histogram.is_none() || self.hist_tick % 10 == 0)
                    && frame.format == PixelFormat::Rgba8
                {
                    if let Some(h) =
                        Histogram::from_rgba(frame.width, frame.height, &frame.data)
                    {
                        self.histogram = Some(h);
                    }
                }
            }

            // 5. Focus helper: sample the Tenengrad sharpness score at ~5 Hz on
            // the newest displayed frame (paused while frozen).
            if !self.frozen && frame.format == PixelFormat::Rgba8 {
                self.focus.maybe_sample(self.time, &frame);
            }
        }
    }

    /// Runs after the UI: toasts and repaint scheduling.
    pub fn frame_end(&mut self, ctx: &Context) {
        let p = self.palette();
        let dock_visible = self.dock_visible();
        let bottom_offset = 30.0 + if dock_visible { self.dock_height } else { 0.0 } + 8.0;
        let now = self.time;
        crate::widgets::show_toasts(ctx, &p, &mut self.toasts, now, bottom_offset);

        match self.session.status {
            SessionStatus::Live => ctx.request_repaint_after(std::time::Duration::from_millis(8)),
            SessionStatus::NoFrames => ctx.request_repaint_after(std::time::Duration::from_millis(120)),
            _ => {}
        }
        if self.is_recording() || !self.toasts.is_empty() || self.board_scan.mode_active {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if self.two_sided_pending.is_some() {
            ctx.request_repaint();
        }
        if self.library.is_busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
        if self.focus_stack.running {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }
    }

    pub fn dock_visible(&self) -> bool {
        self.show_dock
            && !self.is_solder()
            && !self.focus_mode
            && self.workspace != Workspace::Analysis
    }

    // -----------------------------------------------------------------------
    // Shortcuts
    // -----------------------------------------------------------------------

    fn handle_shortcuts(&mut self, ctx: &Context) {
        // The Settings window is modal-ish: Esc closes it (discarding the
        // draft), everything else goes to the window's widgets.
        if self.settings_ui.open {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.close_settings_window();
            }
            return;
        }
        // The two-sided alignment window owns the keyboard while it is open:
        // Esc closes it, everything else is ignored so captures/snaps do not
        // fire behind the window.
        if self.two_sided.open {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.two_sided.open = false;
            }
            return;
        }
        // Cmd+, / Ctrl+, opens Settings (never while typing in a text field).
        let open_settings = ctx.input_mut(|i| {
            i.consume_key(Modifiers::COMMAND, Key::Comma)
                | i.consume_key(Modifiers::CTRL, Key::Comma)
        });
        if open_settings && !ctx.egui_wants_keyboard_input() {
            self.open_settings_window();
            return;
        }
        if ctx.egui_wants_keyboard_input() {
            // The user is typing in a text field / inline label; let it have the keys.
            return;
        }
        // Focus stacking window: Esc closes it (the job keeps running in the
        // background if one is in flight; the completion toast still arrives).
        if self.focus_stack.open
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.focus_stack.open = false;
            return;
        }
        // Board Scan Preview mode: Esc leaves Preview mode (back to the live
        // canvas) before any mark-tool cancel. The settings / two-sided
        // windows above own Esc while they are open.
        if self.board_scan.mode_active
            && self.board_scan.preview_mode
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.board_scan.set_preview_mode(false);
            self.reset_canvas_for_board_mode();
            return;
        }
        // F6: open the focus stacking window, or add the displayed frame when
        // it is already open. Works from the Library and focus-mode layouts.
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F6)) {
            self.focus_stack_f6();
        }
        // While the Library replaces the central canvas, marking / caliper
        // shortcuts are suppressed. Esc closes the pairing dialog or returns to
        // the gallery, F7 still starts a Board Scan and Tab toggles focus mode.
        if self.library_active() {
            let still = self.library.has_still_viewer();
            let mut keys = vec![Key::Escape, Key::F7, Key::Tab, Key::F];
            if still {
                keys.extend([
                    Key::V,
                    Key::N,
                    Key::T,
                    Key::B,
                    Key::A,
                    Key::P,
                    Key::G,
                    Key::D,
                    Key::Delete,
                    Key::Backspace,
                ]);
                let trace_armed = self
                    .library
                    .still_markup()
                    .map(|m| m.tool == Tool::Trace && m.text_entry.is_none())
                    .unwrap_or(false);
                if trace_armed {
                    keys.push(Key::Q);
                    keys.push(Key::Enter);
                }
            }
            let pressed: Vec<Key> = ctx.input_mut(|i| {
                keys.iter()
                    .copied()
                    .filter(|k| i.consume_key(Modifiers::NONE, *k))
                    .collect()
            });
            for key in pressed {
                match key {
                    Key::Escape => {
                        if self.focus_mode {
                            self.focus_mode = false;
                        } else if still
                            && self
                                .library
                                .mutate_still_markup(|m| m.escape())
                                .unwrap_or(false)
                        {
                            // Cancelled the active tool/gesture or deselected.
                        } else {
                            self.library.escape();
                        }
                    }
                    Key::F7 => self.board_scan_f7(),
                    Key::Tab => self.toggle_focus_mode(),
                    Key::F => {
                        self.library.fit_view();
                    }
                    Key::V => {
                        let _ = self.library.mutate_still_markup(|m| m.set_tool(Tool::Select));
                    }
                    Key::N => {
                        let _ = self.library.mutate_still_markup(|m| m.set_tool(Tool::Callout));
                    }
                    Key::T => {
                        let _ = self.library.mutate_still_markup(|m| m.set_tool(Tool::Text));
                    }
                    Key::B => {
                        let _ = self.library.mutate_still_markup(|m| m.set_tool(Tool::Highlight));
                    }
                    Key::A => {
                        let _ = self.library.mutate_still_markup(|m| m.set_tool(Tool::Arrow));
                    }
                    Key::P => {
                        let _ = self.library.mutate_still_markup(|m| m.set_tool(Tool::Pin));
                    }
                    Key::G => {
                        let _ = self.library.mutate_still_markup(|m| m.set_tool(Tool::Trace));
                    }
                    Key::D => {
                        let _ = self
                            .library
                            .mutate_still_markup(|m| m.set_tool(Tool::AutoTrace));
                    }
                    Key::Q => {
                        let _ = self
                            .library
                            .mutate_still_markup(|m| m.trace.cycle_snap());
                    }
                    Key::Enter => {
                        let _ = self
                            .library
                            .mutate_still_markup(|m| m.finish_trace_path());
                    }
                    Key::Delete | Key::Backspace => {
                        let _ = self.library.mutate_still_markup(|m| m.delete_selected());
                    }
                    _ => {}
                }
            }
            if still {
                let (undo, redo) = ctx.input_mut(|i| {
                    let redo = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
                        | i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Z)
                        | i.consume_key(Modifiers::COMMAND, Key::Y)
                        | i.consume_key(Modifiers::CTRL, Key::Y);
                    let undo = i.consume_key(Modifiers::COMMAND, Key::Z)
                        | i.consume_key(Modifiers::CTRL, Key::Z);
                    (undo, redo)
                });
                if redo {
                    let _ = self.library.mutate_still_markup(|m| m.redo());
                } else if undo {
                    let _ = self.library.mutate_still_markup(|m| m.undo());
                }
            }
            return;
        }
        let keys = [
            Key::Space,
            Key::F,
            Key::Num1,
            Key::F7,
            Key::F8,
            Key::F9,
            Key::Plus,
            Key::Equals,
            Key::Minus,
            Key::Tab,
            Key::Escape,
            Key::M,
            Key::V,
            Key::N,
            Key::T,
            Key::B,
            Key::A,
            Key::P,
            Key::G,
            Key::D,
            Key::C,
            Key::K,
            Key::Z,
            Key::Delete,
            Key::Backspace,
        ];
        // Consume our keys so focused buttons don't also react to Space/Tab.
        let pressed: Vec<Key> = ctx.input_mut(|i| {
            keys.iter()
                .copied()
                .filter(|k| i.consume_key(Modifiers::NONE, *k))
                .collect()
        });
        for key in pressed {
            match key {
                Key::Space => self.toggle_freeze(),
                Key::F7 => self.board_scan_f7(),
                Key::F8 => self.do_snap(),
                Key::F9 => self.toggle_record(),
                Key::F => self.fit_view(),
                Key::Num1 => self.zoom_to_100(),
                Key::Plus | Key::Equals => self.zoom_by(1.25, None),
                Key::Minus => self.zoom_by(0.8, None),
                Key::Z => self.cycle_zoom(),
                Key::Tab => self.toggle_focus_mode(),
                Key::Escape => self.escape(),
                Key::M => self.set_tool(Tool::QuickCaliper),
                Key::V => self.cancel_tool(),
                Key::N => self.set_tool(Tool::Callout),
                Key::T => self.set_tool(Tool::Text),
                Key::B => self.set_tool(Tool::Highlight),
                Key::A => self.set_tool(Tool::Arrow),
                Key::P => self.set_tool(Tool::Pin),
                Key::G => self.set_tool(Tool::Trace),
                Key::D => self.set_tool(Tool::AutoTrace),
                Key::C => self.toggle_calibration_window(),
                Key::K => self.pin_last_measurement(),
                Key::Delete | Key::Backspace => self.delete_selected_marking(),
                _ => {}
            }
        }

        // Trace tool: Q cycles the snap mode, Enter finishes the open path
        // (never consumed when Trace is not armed / a text field is focused).
        if self.mark.tool == Tool::Trace && self.mark.text_entry.is_none() {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Q)) {
                self.mark.trace.cycle_snap();
            }
            if self.mark.trace_path_open()
                && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
            {
                self.mark.finish_trace_path();
            }
        }

        // Undo / redo: Cmd+Z, Cmd+Shift+Z, Ctrl+Y (and Ctrl+Z/Y where Ctrl is the modifier).
        let (undo, redo) = ctx.input_mut(|i| {
            let redo = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
                | i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Z)
                | i.consume_key(Modifiers::COMMAND, Key::Y)
                | i.consume_key(Modifiers::CTRL, Key::Y);
            let undo = i.consume_key(Modifiers::COMMAND, Key::Z)
                | i.consume_key(Modifiers::CTRL, Key::Z);
            (undo, redo)
        });
        if redo {
            self.redo_marking();
        } else if undo {
            self.undo_marking();
        }
    }

    fn escape(&mut self) {
        if self.library_active() && self.library.escape() {
            return;
        }
        if !self.mark.escape() && self.focus_mode {
            self.focus_mode = false;
        }
    }

    pub fn toggle_focus_mode(&mut self) {
        self.focus_mode = !self.focus_mode;
    }

    pub fn toggle_theme(&mut self, ctx: &Context) {
        self.dark = !self.dark;
        theme::set_mode(ctx, self.dark);
        ctx.request_repaint();
    }

    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    pub fn toggle_freeze(&mut self) {
        self.frozen = !self.frozen;
    }

    /// True while a recording is being written.
    pub fn is_recording(&self) -> bool {
        self.session.recording().is_some()
    }

    /// Start or stop recording the processed live view (F9 / Record button).
    pub fn toggle_record(&mut self) {
        if self.session.recording().is_some() {
            match self.session.stop_recording() {
                Ok(summary) => {
                    let _ = self.session.take_last_summary();
                    let title = recording::saved_title(&summary);
                    let detail = format!(
                        "{} · {} · {} frames written",
                        summary.info.path.display(),
                        recording::encoder_long(&summary.info),
                        summary.frames_written
                    );
                    tracing::info!("{} ({detail})", title);
                    self.library.mark_dirty();
                    self.toast(ToastKind::Success, title, Some(detail));
                }
                Err(e) => {
                    let _ = self.session.take_last_summary();
                    tracing::warn!("recording stop failed: {e}");
                    self.toast(ToastKind::Error, "Recording could not be saved", Some(e));
                }
            }
            return;
        }
        match self.session.start_recording(self.record_opts) {
            Ok(path) => {
                let info = self.session.recording().map(|r| r.info.clone());
                let (backend, tag) = match &info {
                    Some(i) => (
                        format!(
                            "{} {}",
                            i.backend,
                            if i.hardware { "HW" } else { "SW" }
                        ),
                        recording::encoder_tag(i),
                    ),
                    None => ("unknown backend".into(), "?".into()),
                };
                tracing::info!(
                    path = %path.display(),
                    backend = %backend,
                    encoder = %tag,
                    "recording started from UI"
                );
                self.toast(
                    ToastKind::Success,
                    format!("Recording → {}", path.display()),
                    Some(format!("{backend} · {tag} · MP4 · stop with F9")),
                );
            }
            Err(e) => {
                tracing::warn!("recording start failed: {e}");
                self.toast(ToastKind::Error, "Recording could not start", Some(e));
            }
        }
    }

    /// Seconds since the active recording started (0 when idle).
    pub fn rec_elapsed(&self) -> f32 {
        self.session
            .recording()
            .map(|r| r.started_at.elapsed().as_secs_f32())
            .unwrap_or(0.0)
    }

    /// Toast a recording that the session finalised on its own (camera switch,
    /// format change) so the clip is not lost silently.
    fn notify_auto_stopped_recording(&mut self, reason: &str) {
        if let Some(summary) = self.session.take_last_summary() {
            let title = recording::saved_title(&summary);
            tracing::info!("{title} (finalised automatically before {reason})");
            self.toast(
                ToastKind::Success,
                title,
                Some(format!(
                    "Recording finalised automatically before {reason} · {}",
                    summary.info.path.display()
                )),
            );
        }
    }

    /// Save the currently visible frame (the frozen frame if frozen).
    pub fn do_snap(&mut self) {
        let Some(frame) = self.session.displayed.clone() else {
            self.toast(
                ToastKind::Warning,
                "Nothing to capture yet",
                Some("No frame has been received from the camera.".into()),
            );
            return;
        };
        let dir = CameraSession::snap_dir();
        match CameraSession::save_snap(&frame, &dir) {
            Ok(path) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "snap.png".into());
                let detail = path.display().to_string();
                tracing::info!("saved snap {detail}");
                self.last_snap = Some(path);
                // New captures land in the active library root -> rescan.
                self.library.mark_dirty();
                self.toast(ToastKind::Success, format!("Saved {name}"), Some(detail));
            }
            Err(e) => {
                tracing::warn!("snap failed: {e}");
                self.toast(ToastKind::Error, "Snap failed", Some(e));
            }
        }
    }

    pub fn apply_control(&mut self, index: usize, value: ControlValue) {
        match self.session.set_control(index, value) {
            Ok(()) => {
                if let Some(c) = self.session.controls.get(index) {
                    self.selected_control = Some(c.id.clone());
                }
                self.preset_touched = true;
            }
            Err(e) => self.toast(ToastKind::Error, "Control could not be set", Some(e)),
        }
    }

    // -----------------------------------------------------------------------
    // Camera orientation (rotation / mirroring)
    // -----------------------------------------------------------------------

    /// Apply a new camera orientation (mirror first, then clockwise rotation).
    /// Existing annotations and measurements are re-mapped into the new image
    /// coordinate space so they stay anchored to the same image content.
    /// Blocked while recording or while Board Scan tiles exist (scanned tiles
    /// are stored as captured).
    pub fn set_orientation(&mut self, new_orientation: ImageOrientation) {
        let new_o = new_orientation.normalized();
        let old_o = self.session.orientation;
        if new_o == old_o {
            return;
        }
        if self.is_recording() {
            self.toast(
                ToastKind::Warning,
                "Stop recording before changing orientation",
                None,
            );
            return;
        }
        if self.board_scan.mode_active
            || self
                .board_scan
                .sides
                .iter()
                .any(|s| s.session.tile_count() > 0)
        {
            self.toast(
                ToastKind::Warning,
                "Exit Board Scan (or reset its tiles) before changing orientation",
                None,
            );
            return;
        }
        if let Some((raw_w, raw_h)) = self.session.raw_dims() {
            let map = |p: [f32; 2]| -> [f32; 2] {
                let raw = old_o.point_to_raw(p, raw_w, raw_h);
                new_o.point_to_oriented(raw, raw_w, raw_h)
            };
            let swaps = old_o.swaps_axes() != new_o.swaps_axes();
            self.mark.annotations.transform_geometry(&map, swaps);
            self.mark.measurements.transform_geometry(&map);
        }
        self.session.set_orientation(new_o);
        // Unfreeze so the newly oriented frame is shown immediately and any
        // transformed overlay geometry lines up with it.
        self.frozen = false;
        self.canvas.fit_requested = true;
        self.canvas.pan = Vec2::ZERO;
        self.mark.pending = crate::marking::CanvasPending::None;
        self.mark.text_entry = None;
        self.mark.calib_picking = false;
        self.histogram = None;
        self.hist_key = None;
        self.hist_tick = 0;
        self.focus.reset();
        self.toast(
            ToastKind::Info,
            format!("Orientation: {}", new_o.label()),
            None,
        );
    }

    pub fn toggle_mirror_h(&mut self) {
        let o = self.session.orientation;
        self.set_orientation(o.with_mirror_h(!o.mirror_h));
    }

    pub fn toggle_mirror_v(&mut self) {
        let o = self.session.orientation;
        self.set_orientation(o.with_mirror_v(!o.mirror_v));
    }

    pub fn open_camera(&mut self, index: usize) {
        match self.session.open_camera(index) {
            Ok(()) => {
                self.frozen = false;
                self.canvas.fit_requested = true;
                self.canvas.pan = Vec2::ZERO;
                self.histogram = None;
                self.hist_key = None;
                self.hist_tick = 0;
                self.focus.reset();
                self.selected_control = None;
                self.apply_preset_defaults(self.preset);
                self.preset_touched = false;
                let name = self.session.camera_name();
                self.toast(ToastKind::Info, format!("Opened {name}"), None);
            }
            Err(e) => self
                .toast(ToastKind::Error, "Could not open camera", Some(e)),
        }
        self.notify_auto_stopped_recording("switching camera");
    }

    pub fn change_format(&mut self, index: usize) {
        if index == self.session.format_index && self.session.status == SessionStatus::Live {
            return;
        }
        match self.session.select_format(index) {
            Ok(()) => {
                self.frozen = false;
                self.canvas.fit_requested = true;
                self.canvas.pan = Vec2::ZERO;
                self.histogram = None;
                self.hist_key = None;
                self.hist_tick = 0;
                self.focus.reset();
                let label = self.session.format_summary();
                self.toast(ToastKind::Info, format!("Live format: {label}"), None);
            }
            Err(e) => self.toast(ToastKind::Error, "Format not changed", Some(e)),
        }
        self.notify_auto_stopped_recording("changing format");
    }

    pub fn set_workspace(&mut self, ws: Workspace) {
        if ws == Workspace::Analysis {
            // Solder forces the Live workspace; leaving it switches to the
            // nearest full-inspection preset.
            if self.is_solder() {
                self.apply_preset(Preset::InspectPcb);
            }
            self.mark.escape();
        }
        self.workspace = ws;
    }

    /// Preset selection: starting configuration, not a mode. State (annotations,
    /// measurements, calibration, layers) is preserved; only the tool, caliper
    /// kind, display unit and dock emphasis follow the preset.
    pub fn apply_preset(&mut self, preset: Preset) {
        self.preset = preset;
        self.preset_touched = false;
        self.mark.escape();
        match preset {
            Preset::Solder => {
                self.workspace = Workspace::Live;
            }
            Preset::InspectPcb => {
                self.rail_tab = RailTab::Capture;
                self.dock_tab = DockTab::Measurements;
                self.mark.set_display_unit(om_measure::LengthUnit::Millimeters);
                self.mark.caliper_kind = CaliperKind::Width;
            }
            Preset::ReadIc => {
                self.rail_tab = RailTab::Capture;
                self.dock_tab = DockTab::Markings;
                self.mark.set_tool(Tool::Callout);
            }
            Preset::PhotographBoard => {
                self.rail_tab = RailTab::Capture;
                self.dock_tab = DockTab::Histogram;
                self.mark.set_tool(Tool::Select);
            }
            Preset::ReverseEngineer => {
                self.rail_tab = RailTab::Capture;
                self.dock_tab = DockTab::Layers;
                self.mark.caliper_kind = CaliperKind::Distance;
            }
        }
        self.apply_preset_defaults(preset);
        self.toast(
            ToastKind::Info,
            format!("Preset: {}", preset.label()),
            Some(preset.description().to_string()),
        );
    }

    /// Starting control values from docs/ui-design.md §8.1 (only for controls
    /// the device actually exposes; everything else is left alone).
    fn apply_preset_defaults(&mut self, preset: Preset) {
        let wanted: &[(&str, i64)] = match preset {
            Preset::Solder => &[
                (ids::BRIGHTNESS, 50),
                (ids::CONTRAST, 56),
                (ids::SATURATION, 55),
            ],
            Preset::ReadIc => &[
                (ids::BRIGHTNESS, 52),
                (ids::CONTRAST, 72),
                (ids::SATURATION, 24),
            ],
            _ => &[
                (ids::BRIGHTNESS, 50),
                (ids::CONTRAST, 50),
                (ids::SATURATION, 50),
            ],
        };
        let controls = self.session.controls.clone();
        for (id, value) in wanted {
            let Some(index) = controls.iter().position(|c| c.id == *id) else {
                continue;
            };
            if controls[index].current != ControlValue::Int(*value) {
                if let Err(e) = self.session.set_control(index, ControlValue::Int(*value)) {
                    tracing::warn!("preset default failed for {id}: {e}");
                }
            }
        }
    }

    pub fn reset_layout(&mut self) {
        self.show_left = true;
        self.show_inspector = true;
        self.show_dock = true;
        self.focus_mode = false;
        self.rail_tab = RailTab::Capture;
        self.dock_tab = match self.preset {
            Preset::ReadIc => DockTab::Markings,
            Preset::PhotographBoard => DockTab::Histogram,
            Preset::ReverseEngineer => DockTab::Layers,
            _ => DockTab::Measurements,
        };
        self.mark.escape();
        self.canvas.fit_requested = true;
        self.canvas.pan = Vec2::ZERO;
        self.toast(ToastKind::Info, "Layout reset", None);
    }

    // -----------------------------------------------------------------------
    // Canvas tools / zoom
    // -----------------------------------------------------------------------

    pub fn set_tool(&mut self, tool: Tool) {
        self.mark.set_tool(tool);
    }

    pub fn cancel_tool(&mut self) {
        if self.mark.tool != Tool::Select {
            // Switching to Select cancels an open Trace path / closes the
            // swatch popover (V always returns to Select, as before).
            self.mark.set_tool(Tool::Select);
        } else {
            self.mark.escape();
        }
    }

    // -----------------------------------------------------------------------
    // Marking / measurement actions
    // -----------------------------------------------------------------------

    pub fn toggle_calibration_window(&mut self) {
        self.mark.calib_window = !self.mark.calib_window;
        if !self.mark.calib_window && self.mark.calib_picking {
            self.mark.calib_picking = false;
            if matches!(self.mark.pending, crate::marking::CanvasPending::CalibrationFirst { .. }) {
                self.mark.pending = crate::marking::CanvasPending::None;
            }
        }
    }

    pub fn undo_marking(&mut self) {
        if self.mark.trace_path_open() {
            self.mark.undo_trace_point();
            return;
        }
        if self.mark.undo() {
            self.toast(ToastKind::Info, "Undo", None);
        }
    }

    pub fn redo_marking(&mut self) {
        if self.mark.trace_path_open() {
            return;
        }
        if self.mark.redo() {
            self.toast(ToastKind::Info, "Redo", None);
        }
    }

    pub fn delete_selected_marking(&mut self) {
        if self.mark.trace_path_open() {
            self.mark.undo_trace_point();
            return;
        }
        if self.mark.selected_annotation.is_some() {
            let had_vertex = self.mark.selected_trace_vertex.is_some();
            if self.mark.delete_selected() {
                if had_vertex && self.mark.selected_annotation.is_some() {
                    self.toast(
                        ToastKind::Info,
                        "Point removed",
                        Some("⌘Z restores it.".into()),
                    );
                } else {
                    self.toast(
                        ToastKind::Info,
                        "Marking deleted",
                        Some("⌘Z restores it.".into()),
                    );
                }
            }
        } else if self.mark.selected_measurement.is_some() && self.mark.delete_selected() {
            self.toast(ToastKind::Info, "Measurement deleted", None);
        }
    }

    pub fn pin_last_measurement(&mut self) {
        match self.mark.pin_last() {
            Some((id, pinned)) => self.toast(
                ToastKind::Info,
                if pinned {
                    format!("Pinned measurement #{id}")
                } else {
                    format!("Unpinned measurement #{id}")
                },
                None,
            ),
            None => self.toast(
                ToastKind::Info,
                "Nothing to pin yet",
                Some("Take a caliper measurement first (M).".into()),
            ),
        }
    }

    pub fn clear_measurements(&mut self) {
        let n = self.mark.clear_measurements();
        if n > 0 {
            self.toast(
                ToastKind::Info,
                format!("Cleared {n} measurement{}", if n == 1 { "" } else { "s" }),
                None,
            );
        }
    }

    pub fn export_measurements_csv(&mut self) {
        let csv = self.mark.measurements.export_csv();
        match export_csv("measurements", &csv) {
            Ok(path) => self.toast(
                ToastKind::Success,
                format!("Exported {} measurement(s)", self.mark.measurements.len()),
                Some(path.display().to_string()),
            ),
            Err(e) => self.toast(ToastKind::Error, "CSV export failed", Some(e)),
        }
    }

    pub fn export_markings_csv(&mut self) {
        let csv = self.mark.annotations.marking_log_csv();
        let n = self.mark.annotations.annotation_count();
        match export_csv("markings", &csv) {
            Ok(path) => self.toast(
                ToastKind::Success,
                format!("Exported {n} marking{}", if n == 1 { "" } else { "s" }),
                Some(path.display().to_string()),
            ),
            Err(e) => self.toast(ToastKind::Error, "CSV export failed", Some(e)),
        }
    }

    /// Toast helper used by the calibration flow.
    pub fn calibration_applied(&mut self, cal: &om_measure::Calibration) {
        self.toast(
            ToastKind::Success,
            format!("Calibrated: {} µm/px", format_microns_per_px(cal.microns_per_px)),
            Some(format!(
                "Known length {} {} — existing measurements re-evaluated.",
                self.mark.calib_known.trim(),
                self.mark.calib_unit.symbol()
            )),
        );
    }

    /// Zoom around `anchor` (or the canvas centre) keeping the image point under
    /// it fixed. Does nothing before the canvas has been laid out once.
    pub fn zoom_by(&mut self, factor: f32, anchor: Option<Pos2>) {
        let rect = self.canvas.last_rect;
        if rect.width() <= 1.0 || rect.height() <= 1.0 {
            self.canvas.zoom = (self.canvas.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
            self.canvas.fit_requested = false;
            self.canvas.fit_active = false;
            return;
        }
        let anchor = anchor.unwrap_or_else(|| rect.center());
        let old = self.canvas.zoom;
        let new = (old * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if (new - old).abs() < 1e-6 {
            return;
        }
        let ratio = new / old;
        let center = rect.center() + self.canvas.pan;
        self.canvas.pan = anchor - rect.center() - (anchor - center) * ratio;
        self.canvas.zoom = new;
        self.canvas.fit_requested = false;
        self.canvas.fit_active = false;
        self.clamp_pan(rect);
    }

    /// Keep at least a corner of the image inside the canvas after panning/zooming.
    pub fn clamp_pan(&mut self, rect: Rect) {
        match self.session.displayed.as_ref() {
            Some(frame) => self.clamp_pan_for_dims(rect, [frame.width, frame.height]),
            None => self.canvas.pan = Vec2::ZERO,
        }
    }

    /// [`OpenMicroApp::clamp_pan`] for arbitrary image dimensions (the Board
    /// Scan preview canvas clamps against the scan preview size, not the live
    /// frame).
    pub fn clamp_pan_for_dims(&mut self, rect: Rect, dims: [u32; 2]) {
        let scale = self.point_scale();
        let half_w = dims[0] as f32 * scale * 0.5;
        let half_h = dims[1] as f32 * scale * 0.5;
        let margin = 48.0;
        let max_x = (half_w + rect.width() * 0.5 - margin).max(0.0);
        let max_y = (half_h + rect.height() * 0.5 - margin).max(0.0);
        self.canvas.pan.x = self.canvas.pan.x.clamp(-max_x, max_x);
        self.canvas.pan.y = self.canvas.pan.y.clamp(-max_y, max_y);
    }

    /// Zoom around `anchor` keeping the image point under it fixed, clamping
    /// pan against explicit image dimensions.
    pub fn zoom_canvas_about_dims(
        &mut self,
        factor: f32,
        anchor: Option<Pos2>,
        rect: Rect,
        dims: [u32; 2],
    ) {
        let anchor = anchor.unwrap_or_else(|| rect.center());
        let old = self.canvas.zoom;
        let new = (old * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if (new - old).abs() < 1e-6 {
            return;
        }
        let ratio = new / old;
        let center = rect.center() + self.canvas.pan;
        self.canvas.pan = anchor - rect.center() - (anchor - center) * ratio;
        self.canvas.zoom = new;
        self.canvas.fit_requested = false;
        self.canvas.fit_active = false;
        self.clamp_pan_for_dims(rect, dims);
    }

    /// Logical points per image pixel for the current zoom.
    pub fn point_scale(&self) -> f32 {
        // `zoom` is physical pixels per image pixel; convert with the DPI factor
        // stored by the canvas painter (defaults to 1.0 before the first paint).
        self.canvas.zoom / self.ppp
    }

    pub fn fit_view(&mut self) {
        self.canvas.fit_requested = true;
    }

    pub fn zoom_to_100(&mut self) {
        if (self.canvas.zoom - 1.0).abs() < 1e-4 {
            return;
        }
        self.zoom_by(1.0 / self.canvas.zoom, None);
    }

    /// Z cycles Fit → 100 → 200 → 400 → 800% → Fit.
    pub fn cycle_zoom(&mut self) {
        let presets = [1.0_f32, 2.0, 4.0, 8.0];
        let threshold = self.canvas.zoom * 1.02;
        match presets.iter().copied().find(|z| *z > threshold) {
            Some(z) => self.zoom_by(z / self.canvas.zoom, None),
            None => self.fit_view(),
        }
    }

    pub fn zoom_percent(&self) -> f32 {
        self.canvas.zoom * 100.0
    }

    // -----------------------------------------------------------------------
    // Small formatting helpers shared by panels
    // -----------------------------------------------------------------------

    pub fn measured_fps_text(&self) -> String {
        if self.session.status == SessionStatus::Live && self.session.fps > 0.0 {
            format!("{} fps", format_fps(self.session.fps))
        } else {
            "— fps".into()
        }
    }

    pub fn zoom_text(&self) -> String {
        let z = self.zoom_percent();
        if z >= 100.0 {
            format!("{z:.0}%")
        } else {
            format!("{z:.1}%")
        }
    }
}

/// Bounds the top-level UI so `OpenMicroApp::ui` stays small.
pub fn build_ui(app: &mut OpenMicroApp, ui: &mut Ui, _ctx: &Context) {
    if app.focus_mode {
        app.focus_only_ui(ui);
        app.ui_calibration_window(_ctx, CanvasTarget::Main);
        app.ui_two_sided_window(_ctx);
        app.ui_focus_stack_window(_ctx);
        app.ui_settings_window(_ctx);
        return;
    }
    app.ui_title_bar(ui);
    app.ui_instrument_strip(ui);
    app.ui_status_bar(ui);

    if app.dock_visible() {
        app.ui_dock_panel(ui);
    } else {
        app.dock_height = 0.0;
    }

    if !app.is_solder() {
        if app.show_left {
            app.ui_left_rail(ui);
            app.ui_context_panel(ui);
        }
        if app.show_inspector {
            app.ui_inspector(ui);
        }
    }

    app.ui_central(ui);
    app.ui_calibration_window(_ctx, CanvasTarget::Main);
    app.ui_two_sided_window(_ctx);
    app.ui_focus_stack_window(_ctx);
    app.ui_settings_window(_ctx);
}

impl eframe::App for OpenMicroApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.frame_begin(&ctx);
        build_ui(self, ui, &ctx);
        // Mirrored camera popout (second native window). The popout callback
        // runs its own viewport pass on this thread; it temporarily swaps the
        // popout's CanvasState/DPI into `self` and restores the main view
        // before returning here, so main frame_end / next frame are untouched.
        self.ui_camera_popout(&ctx);
        self.frame_end(&ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.palette().window.to_normalized_gamma_f32()
    }
}
