//! "Darkroom Instrument" design tokens and egui styling.
//!
//! Tokens mirror `docs/ui-design.md` §5. Dark is the default; a light variant is
//! available from the title bar. The canvas stays dark in both themes, so overlay
//! inks live in [`overlay`] and never follow the UI palette.

use eframe::egui::{
    self,
    style::{HandleShape, Selection, WidgetVisuals},
    Color32, Context, CornerRadius, FontFamily, FontId, Margin, Response, RichText, Shadow, Stroke,
    TextStyle, Theme, ThemePreference, Ui, Visuals,
};

/// Bright overlay inks, used only on the dark canvas (in both themes).
/// (The full token set is kept here for later overlay lanes.)
#[allow(dead_code)]
pub mod overlay {
    use eframe::egui::Color32;

    pub const MEASUREMENT: Color32 = Color32::from_rgb(0x5A, 0xD1, 0xE6);
    pub const EXPOSURE: Color32 = Color32::from_rgb(0xFF, 0xB4, 0x54);
    pub const WB: Color32 = Color32::from_rgb(0xF5, 0x8B, 0xD0);
    pub const SUCCESS: Color32 = Color32::from_rgb(0x6F, 0xDD, 0x9A);
    pub const WARNING: Color32 = Color32::from_rgb(0xFF, 0xC8, 0x57);
    pub const DANGER: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x6B);
}

/// Return `c` with a new alpha (unmultiplied).
pub fn alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb(
        ((hex >> 16) & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        (hex & 0xFF) as u8,
    )
}

/// Resolved colour tokens for the active theme.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub window: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub canvas: Color32,
    pub line: Color32,
    pub line_soft: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_ink: Color32,
    /// Low-alpha accent tint for selected rows / "SW" chips.
    pub accent_soft: Color32,
    pub input_bg: Color32,
    /// Theme-aware semantic colours for UI chips (overlays use [`overlay`]).
    pub measurement: Color32,
    pub exposure: Color32,
    pub wb: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
}

impl Palette {
    pub fn dark() -> Self {
        let accent = rgb(0xC9F26B);
        Self {
            dark: true,
            window: rgb(0x0E0F11),
            panel: rgb(0x15171A),
            raised: rgb(0x1C1F23),
            hover: rgb(0x24282D),
            selected: rgb(0x2C3138),
            canvas: rgb(0x070809),
            line: rgb(0x2A2E34),
            line_soft: rgb(0x1F2227),
            text: rgb(0xECEEF0),
            text_dim: rgb(0xA3A9B0),
            text_faint: rgb(0x70777F),
            accent,
            accent_ink: rgb(0x10150A),
            accent_soft: alpha(accent, 26),
            input_bg: rgb(0x0B0C0E),
            measurement: rgb(0x5AD1E6),
            exposure: rgb(0xFFB454),
            wb: rgb(0xF58BD0),
            success: rgb(0x6FDD9A),
            warning: rgb(0xFFC857),
            danger: rgb(0xFF6B6B),
        }
    }

    pub fn light() -> Self {
        let accent = rgb(0x44751A);
        Self {
            dark: false,
            window: rgb(0xF3F1EC),
            panel: rgb(0xFBFAF7),
            raised: rgb(0xFFFFFF),
            hover: rgb(0xEFECE5),
            selected: rgb(0xE6E2D8),
            canvas: rgb(0x141517),
            line: rgb(0xDAD6CC),
            line_soft: rgb(0xE8E4DA),
            text: rgb(0x1A1B1D),
            text_dim: rgb(0x565B62),
            text_faint: rgb(0x7C8289),
            accent,
            accent_ink: rgb(0xFFFFFF),
            accent_soft: alpha(accent, 28),
            input_bg: rgb(0xF3F1EC),
            measurement: rgb(0x0A6F82),
            exposure: rgb(0xB45F06),
            wb: rgb(0xA8357F),
            success: rgb(0x1E7A4C),
            warning: rgb(0x8A5A00),
            danger: rgb(0xC0392B),
        }
    }

    pub fn for_mode(dark: bool) -> Self {
        if dark {
            Self::dark()
        } else {
            Self::light()
        }
    }

}

fn shadow(p: &Palette) -> Shadow {
    Shadow {
        offset: [0, 6],
        blur: 24,
        spread: 0,
        color: if p.dark {
            Color32::from_black_alpha(120)
        } else {
            alpha(rgb(0x1A1B1D), 34)
        },
    }
}

fn visuals_for(p: &Palette) -> Visuals {
    let mut v = if p.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.dark_mode = p.dark;
    v.override_text_color = None;
    v.window_fill = p.panel;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_shadow = shadow(p);
    v.popup_shadow = shadow(p);
    v.panel_fill = p.panel;
    v.faint_bg_color = p.raised;
    v.extreme_bg_color = p.input_bg;
    v.text_edit_bg_color = Some(p.input_bg);
    v.code.bg_color = p.input_bg;
    v.hyperlink_color = p.measurement;
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    v.selection = Selection {
        bg_fill: p.accent,
        stroke: Stroke::new(1.0, p.accent_ink),
    };
    v.slider_trailing_fill = true;
    v.handle_shape = HandleShape::Circle;
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v.button_frame = true;
    v.collapsing_header_frame = false;
    v.indent_has_left_vline = false;

    let r = CornerRadius::same(4);
    let widget = |bg: Color32, weak_bg: Color32, border: Color32, fg: Color32| WidgetVisuals {
        bg_fill: bg,
        weak_bg_fill: weak_bg,
        bg_stroke: Stroke::new(1.0, border),
        fg_stroke: Stroke::new(1.0, fg),
        corner_radius: r,
        expansion: 0.0,
    };
    v.widgets.noninteractive = widget(p.panel, p.panel, p.line_soft, p.text_dim);
    v.widgets.inactive = widget(p.raised, p.raised, p.line, p.text);
    v.widgets.hovered = widget(p.hover, p.hover, p.text_faint, p.text);
    v.widgets.active = widget(p.selected, p.selected, p.accent, p.text);
    v.widgets.open = widget(p.selected, p.selected, p.line, p.text);
    v
}

fn apply_spacing(style: &mut egui::Style) {
    let sp = &mut style.spacing;
    sp.item_spacing = egui::vec2(8.0, 6.0);
    sp.button_padding = egui::vec2(10.0, 5.0);
    sp.window_margin = Margin::same(12);
    sp.menu_margin = Margin::same(6);
    sp.indent = 14.0;
    sp.interact_size = egui::vec2(40.0, 26.0);
    sp.slider_width = 120.0;
    sp.slider_rail_height = 4.0;
    sp.combo_width = 120.0;
    sp.text_edit_width = 160.0;
    sp.extra_text_line_spacing = 2.0;
    sp.icon_width = 14.0;
    sp.icon_width_inner = 8.0;
    sp.icon_spacing = 6.0;

    style.text_styles = [
        (
            TextStyle::Heading,
            FontId::new(17.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(12.5, FontFamily::Proportional),
        ),
        (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(12.0, FontFamily::Monospace)),
    ]
    .into();
}

/// Install the Darkroom Instrument visuals, spacing and type scale, then select
/// the dark theme. Call once from `OpenMicroApp::new`.
pub fn install(ctx: &Context) {
    ctx.set_visuals_of(Theme::Dark, visuals_for(&Palette::dark()));
    ctx.set_visuals_of(Theme::Light, visuals_for(&Palette::light()));
    ctx.all_styles_mut(apply_spacing);
    ctx.set_theme(ThemePreference::Dark);
}

/// Switch between the dark and light variants at runtime.
pub fn set_mode(ctx: &Context, dark: bool) {
    ctx.set_theme(if dark {
        ThemePreference::Dark
    } else {
        ThemePreference::Light
    });
}

// ---------------------------------------------------------------------------
// Reusable visual helpers
// ---------------------------------------------------------------------------

/// Raised 8px-rounded card used for grouped content in panels.
pub fn card(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.raised)
        .stroke(Stroke::new(1.0, p.line_soft))
        .corner_radius(8)
        .inner_margin(Margin::same(12))
}

/// Small uppercase section heading used in the side panels and dock.
pub fn section_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .size(10.5)
            .strong()
            .color(p.text_faint),
    );
}

/// Compact rounded text badge. Returns the response so callers can attach tooltips.
pub fn chip(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) -> Response {
    pill_impl(ui, text, fg, bg, None)
}

/// Like [`chip`] but with a 1px outline in `border` instead of a fill.
pub fn chip_outline(ui: &mut Ui, text: &str, fg: Color32, border: Color32) -> Response {
    pill_impl(ui, text, fg, Color32::TRANSPARENT, Some(border))
}

fn pill_impl(
    ui: &mut Ui,
    text: &str,
    fg: Color32,
    bg: Color32,
    border: Option<Color32>,
) -> Response {
    let font = FontId::new(10.0, FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, fg);
    let size = egui::vec2(galley.size().x + 10.0, 16.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    let radius = CornerRadius::same(4);
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, radius, bg);
    }
    if let Some(border) = border {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
    }
    let pos = egui::pos2(
        rect.left() + 5.0,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(pos, galley, fg);
    resp
}

/// Non-interactive keyboard key cap, e.g. `F8` or `Space`.
pub fn keycap(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let font = FontId::new(9.5, FontFamily::Monospace);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, p.text_dim);
    let size = egui::vec2((galley.size().x + 8.0).max(18.0), 16.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(3), p.raised);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0, p.line),
        egui::StrokeKind::Inside,
    );
    let pos = egui::pos2(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(pos, galley, p.text_dim);
    resp
}

/// Hairline vertical rule for toolbars.
pub fn vline(ui: &mut Ui, p: &Palette, height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, height), egui::Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
        Stroke::new(1.0, p.line),
    );
}
