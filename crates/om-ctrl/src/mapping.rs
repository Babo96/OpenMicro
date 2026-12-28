//! Mapping from UVC unit/selector pairs to canonical [`om_core::controls`] IDs.

use om_core::controls::{groups, ids};
use om_uvc::control::{ct, pu, UnitKind};

/// Power-line frequency menu options (UVC values 0/1/2).
pub const POWER_LINE_OPTIONS: &[(i64, &'static str)] =
    &[(0, "Disabled"), (1, "50 Hz"), (2, "60 Hz")];

/// Shape of a mapped control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueShape {
    /// Integer (or list) value.
    Integer,
    /// Boolean value (0/1 on the wire).
    Boolean,
    /// Enumerated menu with fixed options.
    Menu(&'static [(i64, &'static str)]),
}

/// Static mapping for a UVC control selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlMapping {
    /// Canonical `om-core` control id.
    pub id: &'static str,
    /// Human-readable label.
    pub label: &'static str,
    /// UI group label (`om_core::controls::groups`).
    pub group: &'static str,
    /// Shape of the control.
    pub shape: ValueShape,
}

const fn mapping(
    id: &'static str,
    label: &'static str,
    group: &'static str,
    shape: ValueShape,
) -> ControlMapping {
    ControlMapping {
        id,
        label,
        group,
        shape,
    }
}

/// Map a `(unit kind, selector)` pair to a canonical control, if we expose it.
///
/// Controls whose semantics are too unclear to map (e.g. this firmware's stub
/// white-balance-component and relative exposure selectors) return `None`; the
/// probe still records that they respond but they are not surfaced as
/// `om_core::Control`s.
pub fn mapping_for(unit: UnitKind, selector: u8) -> Option<ControlMapping> {
    use ValueShape::{Boolean, Integer, Menu};
    match unit {
        UnitKind::ProcessingUnit => {
            let m = match selector {
                pu::BACKLIGHT_COMPENSATION => mapping(
                    ids::BACKLIGHT_COMPENSATION,
                    "Backlight Compensation",
                    groups::IMAGE,
                    Integer,
                ),
                pu::BRIGHTNESS => mapping(ids::BRIGHTNESS, "Brightness", groups::IMAGE, Integer),
                pu::CONTRAST => mapping(ids::CONTRAST, "Contrast", groups::IMAGE, Integer),
                pu::GAIN => mapping(ids::GAIN, "Gain", groups::EXPOSURE, Integer),
                pu::POWER_LINE_FREQUENCY => mapping(
                    ids::POWER_LINE_FREQUENCY,
                    "Power Line Frequency",
                    groups::EXPOSURE,
                    Menu(POWER_LINE_OPTIONS),
                ),
                pu::HUE => mapping(ids::HUE, "Hue", groups::IMAGE, Integer),
                pu::SATURATION => mapping(ids::SATURATION, "Saturation", groups::IMAGE, Integer),
                pu::SHARPNESS => mapping(ids::SHARPNESS, "Sharpness", groups::IMAGE, Integer),
                pu::GAMMA => mapping(ids::GAMMA, "Gamma", groups::IMAGE, Integer),
                pu::WHITE_BALANCE_TEMPERATURE => mapping(
                    ids::WHITE_BALANCE_TEMPERATURE,
                    "White Balance Temperature",
                    groups::WHITE_BALANCE,
                    Integer,
                ),
                // Selector 0x0B (white balance component) responds on this
                // camera with an implausible 0..2 range; semantics unclear.
                // Not exposed as a control.
                pu::WHITE_BALANCE_COMPONENT => return None,
                // Digital multiplier, auto-mode bits, etc.: not mapped yet.
                _ => return None,
            };
            Some(m)
        }
        UnitKind::CameraTerminal => {
            let m = match selector {
                ct::EXPOSURE_TIME_ABSOLUTE => mapping(
                    ids::EXPOSURE_TIME,
                    "Exposure Time",
                    groups::EXPOSURE,
                    Integer,
                ),
                // Exposure time (relative, selector 0x02) is a stub on this
                // firmware (write of 30 reads back 1); not exposed.
                ct::EXPOSURE_TIME_RELATIVE => return None,
                // Selector 0x03 is focus absolute; 0x04 is focus relative in
                // the spec but this camera answers 0x04 as an absolute-ish
                // 16-bit range, so 0x04 is the preferred focus control.
                ct::FOCUS_ABSOLUTE => mapping(ids::FOCUS, "Focus", groups::FOCUS, Integer),
                ct::FOCUS_RELATIVE => mapping(ids::FOCUS, "Focus", groups::FOCUS, Integer),
                ct::FOCUS_AUTO => mapping(ids::FOCUS_AUTO, "Autofocus", groups::FOCUS, Boolean),
                ct::ZOOM_ABSOLUTE => mapping(ids::ZOOM, "Zoom", groups::FOCUS, Integer),
                _ => return None,
            };
            Some(m)
        }
        // Extension Unit selectors are vendor-defined; not mapped.
        UnitKind::ExtensionUnit => None,
    }
}
