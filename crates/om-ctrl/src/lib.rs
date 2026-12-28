//! `om-ctrl` — UVC hardware control transport and capability probing.
//!
//! Opens a UVC camera through `rusb` **without claiming interfaces** and sends
//! UVC class requests on endpoint 0 (the path proven to work unprivileged on
//! macOS alongside AVFoundation streaming), probes which controls the firmware
//! actually answers, and exposes them as [`om_core::Control`] values with
//! `get` / `set` (read-back verified).
//!
//! ```no_run
//! use om_ctrl::{DeviceSelector, UvcControlTransport};
//! use om_core::controls::{ids, ControlValue};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let transport = UvcControlTransport::open(&DeviceSelector::default())?;
//! let controls = transport.probe_controls();
//! println!("discovered {} controls", controls.len());
//! let value = transport.get(ids::BRIGHTNESS)?;
//! println!("brightness = {value:?}");
//! if matches!(value, ControlValue::Int(_)) {
//!     transport.set(ids::BRIGHTNESS, &ControlValue::Int(40))?;
//! }
//! # Ok(())
//! # }
//! ```

pub mod error;
pub mod mapping;
pub mod transport;

pub use error::{CtrlError, TransportError};
pub use mapping::{mapping_for, ControlMapping, ValueShape, POWER_LINE_OPTIONS};
pub use transport::{
    ControlEndpoint, ControlIo, DeviceInfo, DeviceSelector, LibUsbIo, UvcControlTransport,
    DEFAULT_PID, DEFAULT_TIMEOUT_MS, DEFAULT_VID,
};
