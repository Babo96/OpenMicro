//! `om-uvc` — pure UVC descriptor parsing and control protocol encoding.
//!
//! This crate contains no I/O and no platform dependencies. It parses raw USB
//! Video Class configuration descriptors (VideoControl + VideoStreaming) and
//! encodes/decodes the class-specific control requests used by
//! [`om-ctrl`](../om_ctrl/index.html) and other transports.
//!
//! ```
//! use om_uvc::{control::{request, ControlRequest}, UvcConfig};
//!
//! // Parse a configuration descriptor.
//! # fn demo(bytes: &[u8]) -> Result<(), om_uvc::UvcError> {
//! let config = UvcConfig::parse(bytes)?;
//! if let Some(pu) = config.default_processing_unit() {
//!     let req = ControlRequest::get(
//!         pu.id,
//!         0x02, // brightness
//!         config.vc_interface().unwrap_or(0),
//!         2,
//!         request::GET_CUR,
//!     );
//!     assert_eq!(req.w_value, 0x0200);
//! }
//! # Ok(())
//! # }
//! ```

pub mod control;
pub mod descriptor;

pub use control::{ct, pu, request, request_type, ControlRequest, SelectorSpec, UnitKind};
pub use descriptor::{
    interval_to_fps, CameraTerminal, ExtensionUnit, FormatDescriptor, FormatKind, FrameDescriptor,
    FrameInfo, FrameIntervals, InterruptEndpoint, OutputTerminal, ProcessingUnit,
    StillImageDescriptor, StreamingAlt, UvcConfig, UvcError, VideoControl, VideoEndpoint,
    VideoStreaming, VsHeader,
};
