//! UVC control transport over libusb and capability probing.
//!
//! The transport opens the camera with `rusb` **without claiming any
//! interface** and sends UVC class requests on endpoint 0. This is the path
//! proven on macOS: it works unprivileged and concurrently with AVFoundation
//! streaming while another process holds the camera.
//!
//! Probing issues `GET_INFO` / `GET_LEN` / `GET_MIN/MAX/RES/DEF/CUR` for every
//! candidate selector, drops controls that STALL or time out, and maps the
//! responding ones to [`om_core::Control`].

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use om_core::controls::{Control, ControlKind, ControlSource, ControlValue, MenuOption};
use om_uvc::control::{
    ct, decode_le, encode_le, pu, request, request_type, selector_is_signed,
    standard_selector_size, ControlRequest, UnitKind,
};
use om_uvc::UvcConfig;

use crate::error::{CtrlError, TransportError};
use crate::mapping::{mapping_for, ValueShape};

/// Default USB vendor id of the connected microscope camera.
pub const DEFAULT_VID: u16 = 0x0AC8;
/// Default USB product id of the connected microscope camera.
pub const DEFAULT_PID: u16 = 0x3420;
/// Default control transfer timeout in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 500;

/// One control transfer endpoint abstraction, split into IN/OUT operations so
/// tests can substitute a mock device without hardware.
pub trait ControlIo: Send {
    /// Perform a device-to-host control transfer. `buf.len()` is `wLength`.
    /// Returns the number of bytes received.
    fn control_in(
        &mut self,
        request: &ControlRequest,
        buf: &mut [u8],
    ) -> Result<usize, TransportError>;

    /// Perform a host-to-device control transfer.
    /// Returns the number of bytes written.
    fn control_out(
        &mut self,
        request: &ControlRequest,
        data: &[u8],
    ) -> Result<usize, TransportError>;
}

/// `libusb` implementation of [`ControlIo`] using a `rusb` device handle that
/// has been opened but NOT claimed.
pub struct LibUsbIo {
    handle: rusb::DeviceHandle<rusb::GlobalContext>,
    timeout: Duration,
}

impl LibUsbIo {
    /// Wrap an already-open handle with the given timeout.
    pub fn new(handle: rusb::DeviceHandle<rusb::GlobalContext>, timeout: Duration) -> Self {
        Self { handle, timeout }
    }
}

impl ControlIo for LibUsbIo {
    fn control_in(
        &mut self,
        request: &ControlRequest,
        buf: &mut [u8],
    ) -> Result<usize, TransportError> {
        let res = self.handle.read_control(
            request.bm_request_type,
            request.b_request,
            request.w_value,
            request.w_index,
            buf,
            self.timeout,
        );
        match res {
            Ok(n) => Ok(n),
            Err(err) => {
                let err = TransportError::from_rusb(err);
                tracing::trace!(?request, %err, "UVC control IN failed");
                Err(err)
            }
        }
    }

    fn control_out(
        &mut self,
        request: &ControlRequest,
        data: &[u8],
    ) -> Result<usize, TransportError> {
        let res = self.handle.write_control(
            request.bm_request_type,
            request.b_request,
            request.w_value,
            request.w_index,
            data,
            self.timeout,
        );
        match res {
            Ok(n) => Ok(n),
            Err(err) => {
                let err = TransportError::from_rusb(err);
                tracing::trace!(?request, %err, "UVC control OUT failed");
                Err(err)
            }
        }
    }
}

/// How to find and configure the USB device to control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSelector {
    /// Match this vendor id (None = any).
    pub vendor_id: Option<u16>,
    /// Match this product id (None = any).
    pub product_id: Option<u16>,
    /// Explicit VideoControl interface number override. When `None` the
    /// interface number parsed from the UVC descriptors is used (falling back
    /// to 0).
    pub interface: Option<u8>,
    /// Control transfer timeout in milliseconds.
    pub timeout_ms: u64,
}

impl DeviceSelector {
    /// Selector for the connected camera default (`0ac8:3420`, interface from
    /// descriptors/0, 500 ms timeout).
    pub fn default_camera() -> Self {
        Self::default()
    }

    /// Selector matching the given VID/PID.
    pub fn with_ids(vendor_id: u16, product_id: u16) -> Self {
        Self {
            vendor_id: Some(vendor_id),
            product_id: Some(product_id),
            interface: None,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }

    /// Selector that picks the first UVC-capable device found.
    pub fn any_uvc() -> Self {
        Self {
            vendor_id: None,
            product_id: None,
            interface: None,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }

    pub fn with_interface(mut self, interface: u8) -> Self {
        self.interface = Some(interface);
        self
    }

    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }
}

impl Default for DeviceSelector {
    fn default() -> Self {
        Self {
            vendor_id: Some(DEFAULT_VID),
            product_id: Some(DEFAULT_PID),
            interface: None,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }
}

/// Summary of the opened USB device (for diagnostics / example output).
#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    /// Device release (`bcdDevice`, e.g. "4.09").
    pub bcd_device: String,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
    pub bus: u8,
    pub address: u8,
    pub speed: String,
    pub vc_interface: u8,
}

/// Endpoint/protocol details of a probed control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlEndpoint {
    /// VideoControl unit id (Camera Terminal, Processing Unit, ...).
    pub unit: u8,
    pub unit_kind: UnitKind,
    /// Control selector (`CS`).
    pub selector: u8,
    /// Raw `GET_INFO` byte.
    pub info: u8,
    /// Payload size used for GET/SET (from `GET_LEN` or standard fallback).
    pub size: usize,
    /// Whether the payload is decoded/encoded as a signed integer.
    pub signed: bool,
}

/// One probed control plus everything needed to talk to it.
#[derive(Clone, Debug)]
struct Binding {
    unit: u8,
    unit_kind: UnitKind,
    selector: u8,
    kind: ControlKind,
    size: usize,
    signed: bool,
    writable: bool,
    info: u8,
}

#[derive(Default)]
struct ProbedState {
    bindings: HashMap<String, Binding>,
    snapshot: Vec<Control>,
}

/// UVC control transport: opens a USB device without claiming interfaces,
/// probes hardware capabilities and reads/writes controls with read-back
/// verification.
///
/// All methods take `&self`; the underlying handle and probed state are
/// protected by mutexes, so the transport can be shared between threads.
pub struct UvcControlTransport {
    io: Mutex<Box<dyn ControlIo>>,
    vc_interface: u8,
    config: Option<UvcConfig>,
    state: Mutex<ProbedState>,
    device: Option<DeviceInfo>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl UvcControlTransport {
    /// Create a transport over a custom [`ControlIo`] (used by tests and
    /// alternative transports). Call [`Self::probe_controls`] before
    /// `get`/`set`.
    pub fn from_io(io: Box<dyn ControlIo>, vc_interface: u8, config: Option<UvcConfig>) -> Self {
        Self {
            io: Mutex::new(io),
            vc_interface,
            config,
            state: Mutex::new(ProbedState::default()),
            device: None,
        }
    }

    /// Open the device described by `selector` with `rusb`, without claiming
    /// any interface.
    pub fn open(selector: &DeviceSelector) -> Result<Self, CtrlError> {
        let devices = rusb::devices()
            .map_err(|e| CtrlError::Open(format!("libusb enumeration failed: {e}")))?;
        let timeout = Duration::from_millis(selector.timeout_ms.max(1));

        let mut chosen: Option<(rusb::Device<rusb::GlobalContext>, rusb::DeviceDescriptor)> = None;
        let mut seen = Vec::new();
        let device_filter = selector.vendor_id.is_some() || selector.product_id.is_some();

        for device in devices.iter() {
            let desc = match device.device_descriptor() {
                Ok(d) => d,
                Err(_) => continue,
            };
            let (vid, pid) = (desc.vendor_id(), desc.product_id());
            let matches = selector.vendor_id.is_none_or(|v| v == vid)
                && selector.product_id.is_none_or(|p| p == pid);
            if !matches {
                continue;
            }
            if device_filter {
                chosen = Some((device, desc));
                break;
            }
            // No explicit filter: pick the first UVC-ish device.
            if is_uvc_device(&device) {
                chosen = Some((device, desc));
                break;
            }
            seen.push(format!("{vid:04x}:{pid:04x}"));
        }

        let (device, desc) = chosen.ok_or_else(|| {
            let wanted = match (selector.vendor_id, selector.product_id) {
                (Some(v), Some(p)) => format!("{v:04x}:{p:04x}"),
                (Some(v), None) => format!("{v:04x}:*"),
                (None, Some(p)) => format!("*:{p:04x}"),
                (None, None) => "any UVC device".to_string(),
            };
            let other = if seen.is_empty() {
                String::new()
            } else {
                format!(" (non-UVC devices seen: {})", seen.join(", "))
            };
            CtrlError::DeviceNotFound(format!("{wanted}{other}"))
        })?;

        let bus = device.bus_number();
        let address = device.address();
        let speed = format_speed(device.speed());

        let handle = device.open().map_err(|err| {
            let te = TransportError::from_rusb(err);
            CtrlError::Open(format!(
                "{:04x}:{:04x} ({te}); libusb could not open the device without claiming it",
                desc.vendor_id(),
                desc.product_id()
            ))
        })?;

        // Best-effort string descriptors and raw config descriptor. Neither
        // claims an interface; failures are non-fatal.
        let manufacturer = desc
            .manufacturer_string_index()
            .and_then(|i| handle.read_string_descriptor_ascii(i).ok())
            .filter(|s| !s.is_empty());
        let product = desc
            .product_string_index()
            .and_then(|i| handle.read_string_descriptor_ascii(i).ok())
            .filter(|s| !s.is_empty());
        let serial = desc
            .serial_number_string_index()
            .and_then(|i| handle.read_string_descriptor_ascii(i).ok())
            .filter(|s| !s.is_empty());

        let config = match read_raw_config_descriptor(&handle, timeout) {
            Ok(bytes) => match UvcConfig::parse(&bytes) {
                Ok(cfg) => Some(cfg),
                Err(err) => {
                    tracing::warn!(%err, "failed to parse UVC configuration descriptor");
                    None
                }
            },
            Err(err) => {
                tracing::warn!(%err, "failed to read configuration descriptor; using fallback probe units");
                None
            }
        };

        let config_vc = config.as_ref().and_then(|c| c.vc_interface());
        let vc_interface = selector.interface.or(config_vc).unwrap_or(0);

        let bcd = desc.device_version();
        let device_info = DeviceInfo {
            vendor_id: desc.vendor_id(),
            product_id: desc.product_id(),
            bcd_device: format!("{}.{:02}", bcd.0, bcd.1 * 10 + bcd.2),
            manufacturer,
            product,
            serial,
            bus,
            address,
            speed,
            vc_interface,
        };

        let mut transport = Self::from_io(
            Box::new(LibUsbIo::new(handle, timeout)),
            vc_interface,
            config,
        );
        transport.device = Some(device_info);
        Ok(transport)
    }

    /// Open the default camera (`0ac8:3420`) with a 500 ms timeout.
    pub fn open_default() -> Result<Self, CtrlError> {
        Self::open(&DeviceSelector::default())
    }

    /// Summary of the opened USB device, if this transport was opened via
    /// [`Self::open`].
    pub fn device_info(&self) -> Option<&DeviceInfo> {
        self.device.as_ref()
    }

    /// Parsed UVC configuration descriptor, if it could be read and parsed.
    pub fn config(&self) -> Option<&UvcConfig> {
        self.config.as_ref()
    }

    /// VideoControl interface number used for class requests.
    pub fn vc_interface(&self) -> u8 {
        self.vc_interface
    }

    /// Probe hardware controls over the transport and cache them.
    ///
    /// For Processing Units all standard selectors 1..=16 are probed (plus any
    /// advertised in `bmControls`); for Camera Terminals selectors 0x02
    /// (exposure relative), 0x04 (focus), 0x05 (focus auto) are always probed
    /// (even when `bmControls = 0`, as on this firmware) plus advertised ones.
    ///
    /// Controls whose `GET_INFO`/`GET_CUR` fail or stall are skipped. The
    /// returned [`Control`]s are also cached for [`Self::get`] / [`Self::set`].
    pub fn probe_controls(&self) -> Vec<Control> {
        let mut new_state = ProbedState::default();
        let mut io = lock(&self.io);

        for (unit, unit_kind, advertised) in self.probe_units() {
            for selector in candidate_selectors(unit_kind, &advertised) {
                let Some(raw) =
                    probe_selector(io.as_mut(), self.vc_interface, unit, unit_kind, selector)
                else {
                    continue;
                };
                let Some((control, binding)) = build_control(unit, unit_kind, selector, raw) else {
                    continue;
                };
                if new_state.bindings.contains_key(&control.id) {
                    // A higher-priority selector already provided this id.
                    continue;
                }
                tracing::debug!(
                    id = %control.id,
                    unit,
                    selector = format_args!("0x{selector:02x}"),
                    "discovered hardware control"
                );
                new_state.bindings.insert(control.id.clone(), binding);
                new_state.snapshot.push(control);
            }
        }
        drop(io);

        let count = new_state.snapshot.len();
        tracing::info!(count, "UVC control probe complete");
        let snapshot = new_state.snapshot.clone();
        *lock(&self.state) = new_state;
        snapshot
    }

    /// Cached controls from the last [`Self::probe_controls`] call.
    pub fn controls(&self) -> Vec<Control> {
        lock(&self.state).snapshot.clone()
    }

    /// Endpoint details for a probed control id.
    pub fn endpoint_for(&self, id: &str) -> Option<ControlEndpoint> {
        let state = lock(&self.state);
        state.bindings.get(id).map(|b| ControlEndpoint {
            unit: b.unit,
            unit_kind: b.unit_kind,
            selector: b.selector,
            info: b.info,
            size: b.size,
            signed: b.signed,
        })
    }

    /// Read the current value of a probed control via `GET_CUR`.
    pub fn get(&self, id: &str) -> Result<ControlValue, CtrlError> {
        let binding = {
            let state = lock(&self.state);
            state
                .bindings
                .get(id)
                .cloned()
                .ok_or_else(|| CtrlError::UnknownControl(id.to_string()))?
        };
        let value = self.read_binding(&binding)?;
        let mut state = lock(&self.state);
        if let Some(c) = state.snapshot.iter_mut().find(|c| c.id == id) {
            c.current = value.clone();
        }
        Ok(value)
    }

    /// Write a new value for a probed control and verify it by read-back.
    ///
    /// The value is coerced to the control's kind, clamped to the probed range
    /// (and snapped to its step), encoded and sent with `SET_CUR`. After any
    /// timeout/IO error from `SET_CUR` (this firmware times out on writes but
    /// still applies them) the value is read back with `GET_CUR`: if the
    /// read-back equals the requested (clamped) value the write is treated as
    /// successful, otherwise [`CtrlError::VerifyFailed`] is returned.
    pub fn set(&self, id: &str, value: &ControlValue) -> Result<(), CtrlError> {
        let binding = {
            let state = lock(&self.state);
            state
                .bindings
                .get(id)
                .cloned()
                .ok_or_else(|| CtrlError::UnknownControl(id.to_string()))?
        };
        if !binding.writable {
            return Err(CtrlError::NotWritable(id.to_string()));
        }

        let coerced =
            coerce_value(&binding.kind, value).map_err(|message| CtrlError::InvalidValue {
                id: id.to_string(),
                message,
            })?;
        // `ControlKind::clamp` snaps to the step grid starting at `min`, which
        // can round past `max` when `max` is not on the grid; clamp the range
        // again so we never send an out-of-range value.
        let target = match (binding.kind.clamp(coerced), &binding.kind) {
            (ControlValue::Int(v), ControlKind::Integer { min, max, .. }) => {
                ControlValue::Int(v.clamp(*min, *max))
            }
            (other, _) => other,
        };
        let raw_value = match &target {
            ControlValue::Int(v) => *v,
            ControlValue::Bool(b) => *b as i64,
            ControlValue::None => {
                return Err(CtrlError::InvalidValue {
                    id: id.to_string(),
                    message: "control requires a value".to_string(),
                })
            }
        };
        let payload = encode_le(raw_value, binding.size, binding.signed).map_err(|err| {
            CtrlError::InvalidValue {
                id: id.to_string(),
                message: err.to_string(),
            }
        })?;

        let set_result = {
            let mut io = lock(&self.io);
            set_raw(
                io.as_mut(),
                self.vc_interface,
                binding.unit,
                binding.selector,
                &payload,
            )
        };

        // Decide whether an error from SET_CUR is ambiguous (possibly applied).
        let ambiguous = match &set_result {
            Ok(_) => false,
            Err(err) if err.may_have_applied_set() => {
                tracing::debug!(%err, id, "SET_CUR returned an error; reading back to verify");
                true
            }
            Err(err) => return Err(CtrlError::Transport(err.clone())),
        };

        // Always verify with read-back, including after a successful write.
        let actual = match self.read_binding(&binding) {
            Ok(v) => v,
            Err(err) => {
                if ambiguous {
                    // The write may have applied but we cannot confirm it.
                    return Err(CtrlError::Transport(match err {
                        CtrlError::Transport(te) => te,
                        other => TransportError::Other(other.to_string()),
                    }));
                }
                return Err(err);
            }
        };

        if actual == target {
            let mut state = lock(&self.state);
            if let Some(c) = state.snapshot.iter_mut().find(|c| c.id == id) {
                c.current = target;
            }
            Ok(())
        } else {
            Err(CtrlError::VerifyFailed {
                id: id.to_string(),
                requested: target,
                actual,
            })
        }
    }

    fn read_binding(&self, binding: &Binding) -> Result<ControlValue, CtrlError> {
        let buf = {
            let mut io = lock(&self.io);
            get_raw(
                io.as_mut(),
                self.vc_interface,
                binding.unit,
                binding.selector,
                request::GET_CUR,
                binding.size,
            )?
        };
        if buf.is_empty() {
            return Err(CtrlError::Transport(TransportError::Other(
                "GET_CUR returned no data".to_string(),
            )));
        }
        let raw = decode_le(&buf, binding.signed);
        Ok(match binding.kind {
            ControlKind::Boolean { .. } => ControlValue::Bool(raw != 0),
            _ => ControlValue::Int(raw),
        })
    }

    /// Enumerate `(unit id, unit kind, advertised selectors)` candidates.
    fn probe_units(&self) -> Vec<(u8, UnitKind, Vec<u8>)> {
        let mut units = Vec::new();
        if let Some(vc) = self.config.as_ref().and_then(|c| c.video_control.as_ref()) {
            for pu in &vc.processing_units {
                units.push((pu.id, UnitKind::ProcessingUnit, pu.advertised_selectors()));
            }
            for ct in &vc.camera_terminals {
                units.push((ct.id, UnitKind::CameraTerminal, ct.advertised_selectors()));
            }
        }
        if units.is_empty() {
            // No parsed descriptor: probe the conventional single-camera
            // layout (PU unit 3, CT unit 1).
            units.push((3, UnitKind::ProcessingUnit, Vec::new()));
            units.push((1, UnitKind::CameraTerminal, Vec::new()));
        }
        units
    }
}

/// Candidate selectors to probe for a unit.
fn candidate_selectors(unit: UnitKind, advertised: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut push = |sel: u8| {
        if !out.contains(&sel) {
            out.push(sel);
        }
    };
    match unit {
        UnitKind::ProcessingUnit => {
            for sel in 1..=pu::NUM_STANDARD {
                push(sel);
            }
            for &sel in advertised {
                push(sel);
            }
        }
        UnitKind::CameraTerminal => {
            // Always probe these on this firmware even when bmControls = 0:
            // exposure relative (0x02), focus (0x04), focus auto (0x05).
            // Focus 0x04 is probed before focus absolute 0x03 so it wins the
            // canonical "focus" id when both respond.
            for sel in [
                ct::FOCUS_RELATIVE,
                ct::FOCUS_AUTO,
                ct::EXPOSURE_TIME_RELATIVE,
            ] {
                push(sel);
            }
            for sel in 1..=ct::MAX_STANDARD {
                push(sel);
            }
            for &sel in advertised {
                push(sel);
            }
        }
        UnitKind::ExtensionUnit => {
            let mut set = BTreeSet::new();
            for &sel in advertised {
                set.insert(sel);
            }
            out.extend(set);
        }
    }
    out
}

/// Raw values obtained by probing one selector.
struct RawProbe {
    info: u8,
    size: usize,
    signed: bool,
    current: i64,
    min: Option<i64>,
    max: Option<i64>,
    res: Option<i64>,
    def: Option<i64>,
}

fn get_raw(
    io: &mut dyn ControlIo,
    vc_interface: u8,
    unit: u8,
    selector: u8,
    code: u8,
    len: usize,
) -> Result<Vec<u8>, TransportError> {
    let req = ControlRequest::get(unit, selector, vc_interface, len as u16, code);
    let mut buf = vec![0u8; len];
    let n = io.control_in(&req, &mut buf)?;
    buf.truncate(n.min(len));
    Ok(buf)
}

fn set_raw(
    io: &mut dyn ControlIo,
    vc_interface: u8,
    unit: u8,
    selector: u8,
    data: &[u8],
) -> Result<usize, TransportError> {
    let req = ControlRequest::set_cur(unit, selector, vc_interface, data.len() as u16);
    io.control_out(&req, data)
}

fn probe_selector(
    io: &mut dyn ControlIo,
    vc_interface: u8,
    unit: u8,
    unit_kind: UnitKind,
    selector: u8,
) -> Option<RawProbe> {
    let info_buf = get_raw(io, vc_interface, unit, selector, request::GET_INFO, 1).ok()?;
    if info_buf.is_empty() {
        return None;
    }
    let info = info_buf[0];
    let readable = info & request_type::INFO_GET != 0;
    let writable = info & request_type::INFO_SET != 0;
    if !readable && !writable {
        return None;
    }
    if !readable {
        // Without GET_CUR we cannot report a current value; treat as
        // unsupported for the control model.
        return None;
    }

    // GET_LEN may STALL or return 0 even when the control works (WB_TEMP on
    // this camera), so fall back to the standard payload size.
    let std_size = standard_selector_size(unit_kind, selector);
    let advertised_len = get_raw(io, vc_interface, unit, selector, request::GET_LEN, 2)
        .ok()
        .and_then(|b| {
            if b.len() >= 2 {
                Some(u16::from_le_bytes([b[0], b[1]]) as usize)
            } else {
                None
            }
        })
        .filter(|len| (1..=16).contains(len));
    let size = advertised_len.unwrap_or(std_size);
    let signed = selector_is_signed(unit_kind, selector);

    let cur_buf = get_raw(io, vc_interface, unit, selector, request::GET_CUR, size).ok()?;
    if cur_buf.is_empty() {
        return None;
    }
    let current = decode_le(&cur_buf, signed);

    let mut get_int = |code: u8| -> Option<i64> {
        let buf = get_raw(io, vc_interface, unit, selector, code, size).ok()?;
        if buf.is_empty() {
            None
        } else {
            Some(decode_le(&buf, signed))
        }
    };
    let min = get_int(request::GET_MIN);
    let max = get_int(request::GET_MAX);
    let res = get_int(request::GET_RES);
    let def = get_int(request::GET_DEF);

    Some(RawProbe {
        info,
        size,
        signed,
        current,
        min,
        max,
        res,
        def,
    })
}

/// Turn raw probed values + mapping into an `om_core::Control` and binding.
fn build_control(
    unit: u8,
    unit_kind: UnitKind,
    selector: u8,
    raw: RawProbe,
) -> Option<(Control, Binding)> {
    let mapping = mapping_for(unit_kind, selector)?;
    let cur = raw.current;

    let (kind, current) = match mapping.shape {
        ValueShape::Boolean => {
            let default = raw.def.map(|v| v != 0).unwrap_or(cur != 0);
            (
                ControlKind::Boolean { default },
                ControlValue::Bool(cur != 0),
            )
        }
        ValueShape::Menu(options) => {
            let opts: Vec<MenuOption> = options
                .iter()
                .map(|(value, label)| MenuOption::new(*value, *label))
                .collect();
            let valid = |v: i64| opts.iter().any(|o| o.value == v);
            let fallback = opts.first().map(|o| o.value).unwrap_or(cur);
            let mut default = raw.def.unwrap_or(cur);
            if !valid(default) {
                default = fallback;
            }
            let current = if valid(cur) { cur } else { default };
            (
                ControlKind::Menu {
                    options: opts,
                    default,
                },
                ControlValue::Int(current),
            )
        }
        ValueShape::Integer => {
            let mut min = raw.min.unwrap_or_else(|| cur.min(0));
            let mut max = raw
                .max
                .unwrap_or_else(|| cur.max(min).max(min.saturating_add(255)));
            if cur < min {
                min = cur;
            }
            if cur > max {
                max = cur;
            }
            if max < min {
                std::mem::swap(&mut min, &mut max);
            }
            let step = raw.res.filter(|&r| r > 0).unwrap_or(1);
            let mut default = raw.def.unwrap_or(cur).clamp(min, max);
            if step > 1 {
                let offset = (default - min).max(0);
                default = (min + (offset / step) * step).clamp(min, max);
            }
            (
                ControlKind::Integer {
                    min,
                    max,
                    step,
                    default,
                },
                ControlValue::Int(cur),
            )
        }
    };

    let control = Control {
        id: mapping.id.to_string(),
        label: mapping.label.to_string(),
        group: mapping.group.to_string(),
        source: ControlSource::Hardware,
        kind: kind.clone(),
        current,
        readable: true,
        writable: raw.info & request_type::INFO_SET != 0,
    };

    let binding = Binding {
        unit,
        unit_kind,
        selector,
        kind,
        size: raw.size,
        signed: raw.signed,
        writable: raw.info & request_type::INFO_SET != 0,
        info: raw.info,
    };

    Some((control, binding))
}

fn coerce_value(kind: &ControlKind, value: &ControlValue) -> Result<ControlValue, String> {
    match kind {
        ControlKind::Boolean { .. } => match value {
            ControlValue::Bool(b) => Ok(ControlValue::Bool(*b)),
            ControlValue::Int(v) => Ok(ControlValue::Bool(*v != 0)),
            ControlValue::None => Err("expected a boolean or integer value".to_string()),
        },
        ControlKind::Integer { .. } | ControlKind::Menu { .. } => match value {
            ControlValue::Int(v) => Ok(ControlValue::Int(*v)),
            ControlValue::Bool(b) => Ok(ControlValue::Int(*b as i64)),
            ControlValue::None => Err("expected an integer value".to_string()),
        },
        ControlKind::Button => Err("button controls do not take a value".to_string()),
    }
}

fn is_uvc_device(device: &rusb::Device<rusb::GlobalContext>) -> bool {
    let config = device
        .active_config_descriptor()
        .or_else(|_| device.config_descriptor(0));
    if let Ok(config) = config {
        for interface in config.interfaces() {
            for alt in interface.descriptors() {
                if alt.class_code() == 0x0E && alt.sub_class_code() == 0x01 {
                    return true;
                }
            }
        }
    }
    // Composite UVC device presenting an IAD / class EF interface.
    device
        .device_descriptor()
        .map(|d| {
            d.class_code() == 0xEF && (d.sub_class_code() == 0x02 || d.protocol_code() == 0x01)
        })
        .unwrap_or(false)
}

fn read_raw_config_descriptor(
    handle: &rusb::DeviceHandle<rusb::GlobalContext>,
    timeout: Duration,
) -> Result<Vec<u8>, TransportError> {
    let mut header = [0u8; 9];
    let n = handle
        .read_control(0x80, 0x06, 0x0200, 0, &mut header, timeout)
        .map_err(TransportError::from_rusb)?;
    if n < 9 || header[1] != 0x02 {
        return Err(TransportError::Other(format!(
            "unexpected configuration descriptor header ({n} bytes)"
        )));
    }
    let total = u16::from_le_bytes([header[2], header[3]]) as usize;
    if total <= 9 || total > 8192 {
        return Err(TransportError::Other(format!(
            "implausible configuration descriptor length {total}"
        )));
    }
    let mut buf = vec![0u8; total];
    let n = handle
        .read_control(0x80, 0x06, 0x0200, 0, &mut buf, timeout)
        .map_err(TransportError::from_rusb)?;
    if n < 9 {
        return Err(TransportError::Other(format!(
            "short configuration descriptor ({n} bytes)"
        )));
    }
    buf.truncate(n);
    Ok(buf)
}

fn format_speed(speed: rusb::Speed) -> String {
    match speed {
        rusb::Speed::Unknown => "unknown".to_string(),
        rusb::Speed::Low => "low (1.5 Mbit/s)".to_string(),
        rusb::Speed::Full => "full (12 Mbit/s)".to_string(),
        rusb::Speed::High => "high (480 Mbit/s)".to_string(),
        rusb::Speed::Super => "super (5 Gbit/s)".to_string(),
        rusb::Speed::SuperPlus => "super+ (10 Gbit/s)".to_string(),
        _ => "unknown".to_string(),
    }
}
