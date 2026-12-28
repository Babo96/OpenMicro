//! UVC control protocol constants, request encoding and payload value helpers.
//!
//! The encoding follows the USB Video Class 1.0/1.5 class-specific control
//! requests: setup packets carry the control selector in `wValue` (`CS << 8`)
//! and the unit id + interface in `wIndex` (`(unit << 8) | interface`).

use crate::UvcError;

/// UVC class-specific request codes (`bRequest`).
pub mod request {
    /// Set the current value (host to device).
    pub const SET_CUR: u8 = 0x01;
    /// Get the current value (device to host).
    pub const GET_CUR: u8 = 0x81;
    /// Get the minimum supported value.
    pub const GET_MIN: u8 = 0x82;
    /// Get the maximum supported value.
    pub const GET_MAX: u8 = 0x83;
    /// Get the resolution (step) of the value.
    pub const GET_RES: u8 = 0x84;
    /// Get the length in bytes of the control's data.
    pub const GET_LEN: u8 = 0x85;
    /// Get the capability bitmask (bit0 = GET supported, bit1 = SET supported).
    pub const GET_INFO: u8 = 0x86;
    /// Get the default value.
    pub const GET_DEF: u8 = 0x87;
}

/// `bmRequestType` values for UVC class requests to the VideoControl interface.
pub mod request_type {
    /// Class request, interface recipient, device to host (IN).
    pub const GET: u8 = 0xA1;
    /// Class request, interface recipient, host to device (OUT).
    pub const SET: u8 = 0x21;

    /// Bit in the `GET_INFO` response advertising GET_CUR support.
    pub const INFO_GET: u8 = 0x01;
    /// Bit in the `GET_INFO` response advertising SET_CUR support.
    pub const INFO_SET: u8 = 0x02;
}

/// Processing Unit control selectors.
pub mod pu {
    pub const BACKLIGHT_COMPENSATION: u8 = 0x01;
    pub const BRIGHTNESS: u8 = 0x02;
    pub const CONTRAST: u8 = 0x03;
    pub const GAIN: u8 = 0x04;
    pub const POWER_LINE_FREQUENCY: u8 = 0x05;
    pub const HUE: u8 = 0x06;
    pub const SATURATION: u8 = 0x07;
    pub const SHARPNESS: u8 = 0x08;
    pub const GAMMA: u8 = 0x09;
    pub const WHITE_BALANCE_TEMPERATURE: u8 = 0x0A;
    pub const WHITE_BALANCE_COMPONENT: u8 = 0x0B;
    pub const DIGITAL_MULTIPLIER: u8 = 0x0C;
    pub const DIGITAL_MULTIPLIER_LIMIT: u8 = 0x0D;
    pub const HUE_AUTO: u8 = 0x0E;
    pub const WHITE_BALANCE_TEMPERATURE_AUTO: u8 = 0x0F;
    pub const WHITE_BALANCE_COMPONENT_AUTO: u8 = 0x10;

    /// Highest standard Processing Unit selector.
    pub const MAX_STANDARD: u8 = 0x10;
    /// Number of standard Processing Unit selectors.
    pub const NUM_STANDARD: u8 = 16;
}

/// Camera Terminal control selectors.
pub mod ct {
    pub const EXPOSURE_TIME_ABSOLUTE: u8 = 0x01;
    pub const EXPOSURE_TIME_RELATIVE: u8 = 0x02;
    pub const FOCUS_ABSOLUTE: u8 = 0x03;
    pub const FOCUS_RELATIVE: u8 = 0x04;
    pub const FOCUS_AUTO: u8 = 0x05;
    pub const IRIS_ABSOLUTE: u8 = 0x06;
    pub const IRIS_RELATIVE: u8 = 0x07;
    pub const ZOOM_ABSOLUTE: u8 = 0x08;
    pub const ZOOM_RELATIVE: u8 = 0x09;
    pub const ZOOM_CONTINUOUS: u8 = 0x0A;
    pub const PAN_TILT_ABSOLUTE: u8 = 0x0B;
    pub const PAN_TILT_RELATIVE: u8 = 0x0C;
    pub const PAN_TILT_CONTINUOUS: u8 = 0x0D;
    pub const ROLL_ABSOLUTE: u8 = 0x0E;
    pub const ROLL_RELATIVE: u8 = 0x0F;
    pub const ROLL_CONTINUOUS: u8 = 0x10;
    pub const FOCUS_SIMPLE: u8 = 0x11;
    pub const WINDOW: u8 = 0x12;
    pub const REGION_OF_INTEREST: u8 = 0x13;

    /// Highest standard Camera Terminal selector.
    pub const MAX_STANDARD: u8 = 0x13;
}

/// Kind of VideoControl entity that owns a control selector.
///
/// Selector numbers overlap between entity kinds (e.g. selector `0x01` is
/// backlight compensation on a Processing Unit but exposure time absolute on a
/// Camera Terminal), so selector metadata lookups are always qualified by this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnitKind {
    CameraTerminal,
    ProcessingUnit,
    ExtensionUnit,
}

/// Static description of a standard UVC control selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectorSpec {
    /// Control selector value (`CS`).
    pub selector: u8,
    /// Snake-case name of the control.
    pub name: &'static str,
    /// Standard payload size in bytes.
    pub size: usize,
    /// Whether the value is a signed integer per UVC.
    pub signed: bool,
}

impl SelectorSpec {
    const fn new(selector: u8, name: &'static str, size: usize, signed: bool) -> Self {
        Self {
            selector,
            name,
            size,
            signed,
        }
    }
}

/// Metadata for a standard Processing Unit selector.
pub fn pu_spec(selector: u8) -> Option<SelectorSpec> {
    use pu as s;
    Some(match selector {
        s::BACKLIGHT_COMPENSATION => {
            SelectorSpec::new(selector, "backlight_compensation", 2, false)
        }
        s::BRIGHTNESS => SelectorSpec::new(selector, "brightness", 2, true),
        s::CONTRAST => SelectorSpec::new(selector, "contrast", 2, false),
        s::GAIN => SelectorSpec::new(selector, "gain", 2, false),
        s::POWER_LINE_FREQUENCY => SelectorSpec::new(selector, "power_line_frequency", 1, false),
        s::HUE => SelectorSpec::new(selector, "hue", 2, true),
        s::SATURATION => SelectorSpec::new(selector, "saturation", 2, false),
        s::SHARPNESS => SelectorSpec::new(selector, "sharpness", 2, false),
        s::GAMMA => SelectorSpec::new(selector, "gamma", 2, false),
        s::WHITE_BALANCE_TEMPERATURE => {
            SelectorSpec::new(selector, "white_balance_temperature", 2, false)
        }
        s::WHITE_BALANCE_COMPONENT => {
            SelectorSpec::new(selector, "white_balance_component", 4, false)
        }
        s::DIGITAL_MULTIPLIER => SelectorSpec::new(selector, "digital_multiplier", 2, false),
        s::DIGITAL_MULTIPLIER_LIMIT => {
            SelectorSpec::new(selector, "digital_multiplier_limit", 2, false)
        }
        s::HUE_AUTO => SelectorSpec::new(selector, "hue_auto", 1, false),
        s::WHITE_BALANCE_TEMPERATURE_AUTO => {
            SelectorSpec::new(selector, "white_balance_temperature_auto", 1, false)
        }
        s::WHITE_BALANCE_COMPONENT_AUTO => {
            SelectorSpec::new(selector, "white_balance_component_auto", 1, false)
        }
        _ => return None,
    })
}

/// Metadata for a standard Camera Terminal selector.
///
/// `FOCUS_RELATIVE` is described as an unsigned 2-byte "absolute-ish" value:
/// this camera's firmware answers selector 0x04 with a 16-bit range up to
/// 34835 despite the selector name. Callers should prefer the probed
/// `GET_LEN` and treat any value as unsigned when the firmware does.
pub fn ct_spec(selector: u8) -> Option<SelectorSpec> {
    use ct as s;
    Some(match selector {
        s::EXPOSURE_TIME_ABSOLUTE => {
            SelectorSpec::new(selector, "exposure_time_absolute", 4, false)
        }
        s::EXPOSURE_TIME_RELATIVE => {
            SelectorSpec::new(selector, "exposure_time_relative", 1, false)
        }
        s::FOCUS_ABSOLUTE => SelectorSpec::new(selector, "focus_absolute", 2, false),
        s::FOCUS_RELATIVE => SelectorSpec::new(selector, "focus_relative", 2, false),
        s::FOCUS_AUTO => SelectorSpec::new(selector, "focus_auto", 1, false),
        s::IRIS_ABSOLUTE => SelectorSpec::new(selector, "iris_absolute", 2, false),
        s::IRIS_RELATIVE => SelectorSpec::new(selector, "iris_relative", 1, false),
        s::ZOOM_ABSOLUTE => SelectorSpec::new(selector, "zoom_absolute", 2, false),
        s::ZOOM_RELATIVE => SelectorSpec::new(selector, "zoom_relative", 1, false),
        s::ZOOM_CONTINUOUS => SelectorSpec::new(selector, "zoom_continuous", 1, false),
        s::PAN_TILT_ABSOLUTE => SelectorSpec::new(selector, "pan_tilt_absolute", 4, true),
        s::PAN_TILT_RELATIVE => SelectorSpec::new(selector, "pan_tilt_relative", 1, false),
        s::PAN_TILT_CONTINUOUS => SelectorSpec::new(selector, "pan_tilt_continuous", 1, false),
        s::ROLL_ABSOLUTE => SelectorSpec::new(selector, "roll_absolute", 2, true),
        s::ROLL_RELATIVE => SelectorSpec::new(selector, "roll_relative", 1, false),
        s::ROLL_CONTINUOUS => SelectorSpec::new(selector, "roll_continuous", 1, false),
        s::FOCUS_SIMPLE => SelectorSpec::new(selector, "focus_simple", 1, false),
        s::WINDOW => SelectorSpec::new(selector, "window", 4, false),
        s::REGION_OF_INTEREST => SelectorSpec::new(selector, "region_of_interest", 4, false),
        _ => return None,
    })
}

/// Metadata for a selector on a given unit kind.
pub fn selector_spec(unit: UnitKind, selector: u8) -> Option<SelectorSpec> {
    match unit {
        UnitKind::CameraTerminal => ct_spec(selector),
        UnitKind::ProcessingUnit => pu_spec(selector),
        UnitKind::ExtensionUnit => None,
    }
}

/// Standard payload size for a selector (used as a fallback when `GET_LEN`
/// stalls or returns zero). Unknown selectors default to 2 bytes.
pub fn standard_selector_size(unit: UnitKind, selector: u8) -> usize {
    selector_spec(unit, selector).map(|s| s.size).unwrap_or(2)
}

/// Whether a selector carries a signed integer payload per UVC.
pub fn selector_is_signed(unit: UnitKind, selector: u8) -> bool {
    selector_spec(unit, selector)
        .map(|s| s.signed)
        .unwrap_or(false)
}

/// A UVC class control transfer setup packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ControlRequest {
    pub bm_request_type: u8,
    pub b_request: u8,
    pub w_value: u16,
    pub w_index: u16,
    pub w_length: u16,
}

impl ControlRequest {
    /// Build an IN (device to host) control request such as `GET_CUR`/`GET_INFO`.
    ///
    /// `wValue = selector << 8`, `wIndex = (unit_id << 8) | interface`.
    pub fn get(unit_id: u8, selector: u8, interface: u8, length: u16, request_code: u8) -> Self {
        Self {
            bm_request_type: request_type::GET,
            b_request: request_code,
            w_value: (selector as u16) << 8,
            w_index: ((unit_id as u16) << 8) | interface as u16,
            w_length: length,
        }
    }

    /// Build a `SET_CUR` control request writing `data_len` bytes to the control.
    pub fn set_cur(unit_id: u8, selector: u8, interface: u8, data_len: u16) -> Self {
        Self {
            bm_request_type: request_type::SET,
            b_request: request::SET_CUR,
            w_value: (selector as u16) << 8,
            w_index: ((unit_id as u16) << 8) | interface as u16,
            w_length: data_len,
        }
    }

    /// True if this is a device-to-host (IN) transfer.
    pub fn is_in(&self) -> bool {
        self.bm_request_type & 0x80 != 0
    }

    /// Encode the 8-byte USB setup packet (little-endian multi-byte fields).
    pub fn to_setup_bytes(&self) -> [u8; 8] {
        [
            self.bm_request_type,
            self.b_request,
            (self.w_value & 0xff) as u8,
            (self.w_value >> 8) as u8,
            (self.w_index & 0xff) as u8,
            (self.w_index >> 8) as u8,
            (self.w_length & 0xff) as u8,
            (self.w_length >> 8) as u8,
        ]
    }

    /// Unit id encoded in `wIndex`.
    pub fn unit_id(&self) -> u8 {
        (self.w_index >> 8) as u8
    }

    /// Interface number encoded in `wIndex`.
    pub fn interface(&self) -> u8 {
        (self.w_index & 0xff) as u8
    }

    /// Control selector encoded in `wValue`.
    pub fn selector(&self) -> u8 {
        (self.w_value >> 8) as u8
    }
}

/// Decode a little-endian integer payload of 1..=8 bytes.
///
/// When `signed` is true the most significant bit of the last supplied byte is
/// sign-extended into the returned `i64`.
pub fn decode_le(bytes: &[u8], signed: bool) -> i64 {
    let n = bytes.len().min(8);
    let mut raw = 0u64;
    for (i, b) in bytes.iter().take(n).enumerate() {
        raw |= (*b as u64) << (8 * i);
    }
    if signed && n > 0 && n < 8 {
        let bits = n * 8;
        let sign_bit = 1u64 << (bits - 1);
        if raw & sign_bit != 0 {
            raw |= !((1u64 << bits) - 1);
        }
    }
    raw as i64
}

/// Encode an integer as a little-endian payload of exactly `size` bytes,
/// checking that the value fits the signed/unsigned range of that width.
pub fn encode_le(value: i64, size: usize, signed: bool) -> Result<Vec<u8>, UvcError> {
    if !(1..=8).contains(&size) {
        return Err(UvcError::InvalidValueSize(size));
    }
    let bits = size * 8;
    if signed {
        let min = -(1i128 << (bits - 1));
        let max = (1i128 << (bits - 1)) - 1;
        let v = value as i128;
        if v < min || v > max {
            return Err(UvcError::ValueOutOfRange {
                value,
                size,
                signed,
            });
        }
    } else {
        if value < 0 {
            return Err(UvcError::ValueOutOfRange {
                value,
                size,
                signed,
            });
        }
        if size < 8 && (value as u128) >= (1u128 << bits) {
            return Err(UvcError::ValueOutOfRange {
                value,
                size,
                signed,
            });
        }
    }
    let raw = value as u64;
    Ok((0..size).map(|i| ((raw >> (8 * i)) & 0xff) as u8).collect())
}

/// Decode a control value using the standard metadata for `selector` on
/// `unit` (unsigned for unknown selectors).
pub fn decode_selector_value(unit: UnitKind, selector: u8, bytes: &[u8]) -> i64 {
    decode_le(bytes, selector_is_signed(unit, selector))
}

/// Encode a control value using the standard metadata for `selector` on
/// `unit` (unsigned 2-byte fallback for unknown selectors).
pub fn encode_selector_value(
    unit: UnitKind,
    selector: u8,
    value: i64,
) -> Result<Vec<u8>, UvcError> {
    let size = standard_selector_size(unit, selector);
    encode_le(value, size, selector_is_signed(unit, selector))
}
