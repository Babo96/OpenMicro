//! Camera control model shared between hardware transports, software fallbacks and UI.
//!
//! The canonical control IDs are plain strings (constants in [`ids`]). A camera's
//! controls are discovered by capability probing and may originate from the camera
//! hardware (`ControlSource::Hardware`) or from our software pipeline
//! (`ControlSource::Software`).

use serde::{Deserialize, Serialize};

/// Canonical control identifiers used across backends and the UI.
pub mod ids {
    pub const BRIGHTNESS: &str = "brightness";
    pub const CONTRAST: &str = "contrast";
    pub const SATURATION: &str = "saturation";
    pub const HUE: &str = "hue";
    pub const SHARPNESS: &str = "sharpness";
    pub const GAMMA: &str = "gamma";
    pub const WHITE_BALANCE_TEMPERATURE: &str = "white_balance_temperature";
    pub const WHITE_BALANCE_TINT: &str = "white_balance_tint";
    pub const WHITE_BALANCE_AUTO: &str = "white_balance_auto";
    pub const BACKLIGHT_COMPENSATION: &str = "backlight_compensation";
    pub const GAIN: &str = "gain";
    pub const EXPOSURE_TIME: &str = "exposure_time";
    pub const EXPOSURE_AUTO: &str = "exposure_auto";
    pub const EXPOSURE_COMPENSATION: &str = "exposure_compensation";
    pub const POWER_LINE_FREQUENCY: &str = "power_line_frequency";
    pub const FOCUS: &str = "focus";
    pub const FOCUS_AUTO: &str = "focus_auto";
    pub const ZOOM: &str = "zoom";
    pub const PAN: &str = "pan";
    pub const TILT: &str = "tilt";
    pub const INVERT: &str = "invert";
    pub const GRAYSCALE: &str = "grayscale";
}

/// Common control groups used for UI organisation.
pub mod groups {
    pub const IMAGE: &str = "Image";
    pub const EXPOSURE: &str = "Exposure";
    pub const FOCUS: &str = "Focus";
    pub const WHITE_BALANCE: &str = "White Balance";
    pub const SENSOR: &str = "Sensor";
    pub const MISC: &str = "Misc";
}

/// Where a control is implemented.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlSource {
    /// Applied inside the camera / firmware.
    Hardware,
    /// Applied by the host after capture (image pipeline).
    Software,
}

impl ControlSource {
    pub fn is_hardware(self) -> bool {
        matches!(self, ControlSource::Hardware)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            ControlSource::Hardware => "hardware",
            ControlSource::Software => "software",
        }
    }
}

/// One choice of a menu/enum control.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuOption {
    pub value: i64,
    pub label: String,
}

impl MenuOption {
    pub fn new(value: i64, label: impl Into<String>) -> Self {
        Self {
            value,
            label: label.into(),
        }
    }
}

/// Shape and limits of a control.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlKind {
    Integer {
        min: i64,
        max: i64,
        step: i64,
        default: i64,
    },
    Boolean {
        default: bool,
    },
    Menu {
        options: Vec<MenuOption>,
        default: i64,
    },
    Button,
}

impl ControlKind {
    pub fn default_value(&self) -> ControlValue {
        match self {
            ControlKind::Integer { default, .. } => ControlValue::Int(*default),
            ControlKind::Boolean { default } => ControlValue::Bool(*default),
            ControlKind::Menu { default, .. } => ControlValue::Int(*default),
            ControlKind::Button => ControlValue::None,
        }
    }

    pub fn clamp(&self, value: ControlValue) -> ControlValue {
        match (self, value) {
            (
                ControlKind::Integer {
                    min, max, step, ..
                },
                ControlValue::Int(v),
            ) => ControlValue::Int(clamp_step(v, *min, *max, *step)),
            (ControlKind::Boolean { .. }, ControlValue::Bool(b)) => ControlValue::Bool(b),
            (ControlKind::Menu { options, .. }, ControlValue::Int(v)) => {
                if options.iter().any(|o| o.value == v) {
                    ControlValue::Int(v)
                } else {
                    self.default_value()
                }
            }
            _ => self.default_value(),
        }
    }
}

fn clamp_step(v: i64, min: i64, max: i64, step: i64) -> i64 {
    let v = v.clamp(min, max);
    if step <= 0 {
        return v;
    }
    let offset = v - min;
    min + ((offset + step / 2) / step) * step
}

/// Value of a control.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum ControlValue {
    Int(i64),
    Bool(bool),
    None,
}

impl ControlValue {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            ControlValue::Int(v) => Some(*v),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ControlValue::Bool(v) => Some(*v),
            _ => None,
        }
    }
}

/// A single controllable parameter as advertised by a camera / pipeline.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Control {
    /// Canonical id, e.g. [`ids::BRIGHTNESS`].
    pub id: String,
    /// Human readable label (e.g. "Brightness").
    pub label: String,
    /// UI group label (see [`groups`]).
    pub group: String,
    pub source: ControlSource,
    pub kind: ControlKind,
    pub current: ControlValue,
    pub readable: bool,
    pub writable: bool,
}

impl Control {
    pub fn integer(
        id: &str,
        label: &str,
        group: &str,
        source: ControlSource,
        min: i64,
        max: i64,
        step: i64,
        default: i64,
        current: i64,
    ) -> Self {
        Self {
            id: id.to_string(),
            label: label.to_string(),
            group: group.to_string(),
            source,
            kind: ControlKind::Integer {
                min,
                max,
                step,
                default,
            },
            current: ControlValue::Int(current),
            readable: true,
            writable: true,
        }
    }

    pub fn boolean(
        id: &str,
        label: &str,
        group: &str,
        source: ControlSource,
        default: bool,
        current: bool,
    ) -> Self {
        Self {
            id: id.to_string(),
            label: label.to_string(),
            group: group.to_string(),
            source,
            kind: ControlKind::Boolean { default },
            current: ControlValue::Bool(current),
            readable: true,
            writable: true,
        }
    }

    pub fn menu(
        id: &str,
        label: &str,
        group: &str,
        source: ControlSource,
        options: Vec<MenuOption>,
        default: i64,
        current: i64,
    ) -> Self {
        Self {
            id: id.to_string(),
            label: label.to_string(),
            group: group.to_string(),
            source,
            kind: ControlKind::Menu { options, default },
            current: ControlValue::Int(current),
            readable: true,
            writable: true,
        }
    }
}
