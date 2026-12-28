//! Hardware-free tests for capability probing, control mapping, encoding and
//! write/read-back verification, using a mock [`ControlIo`].

use std::collections::HashMap;

use om_core::controls::{groups, ids, ControlKind, ControlSource, ControlValue, MenuOption};
use om_ctrl::{
    ControlIo, CtrlError, DeviceSelector, TransportError, UvcControlTransport, DEFAULT_PID,
    DEFAULT_VID,
};
use om_uvc::control::{ct, encode_le, pu, request, ControlRequest, UnitKind};
use om_uvc::UvcConfig;

const FIXTURE: &[u8] = include_bytes!("../../om-uvc/tests/fixtures/uvc_config.bin");

#[derive(Clone)]
enum Reply {
    Ok(Vec<u8>),
    Err(TransportError),
}

type Key = (u8, u8, u8); // unit, selector, request code

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SetBehavior {
    #[default]
    Ok,
    /// Firmware applies the write but the transfer reports a timeout.
    TimeoutApplied,
    /// Firmware reports a timeout and does not apply the write.
    TimeoutNotApplied,
    /// Device stalls the write.
    Stall,
}

#[derive(Default)]
struct MockIo {
    replies: HashMap<Key, Reply>,
    current: HashMap<(u8, u8), Vec<u8>>,
    set_behavior: SetBehavior,
    log: Vec<ControlRequest>,
    set_payloads: Vec<((u8, u8), Vec<u8>)>,
}

impl MockIo {
    fn new() -> Self {
        Self::default()
    }
}

impl ControlIo for MockIo {
    fn control_in(
        &mut self,
        request: &ControlRequest,
        buf: &mut [u8],
    ) -> Result<usize, TransportError> {
        self.log.push(*request);
        if request.b_request & 0x80 == 0 {
            return Err(TransportError::Other(
                "control_in called with an OUT request".into(),
            ));
        }
        let unit = request.unit_id();
        let selector = request.selector();
        if request.b_request == request::GET_CUR {
            if let Some(cur) = self.current.get(&(unit, selector)) {
                let n = cur.len().min(buf.len()).min(request.w_length as usize);
                buf[..n].copy_from_slice(&cur[..n]);
                return Ok(n);
            }
        }
        match self.replies.get(&(unit, selector, request.b_request)) {
            Some(Reply::Ok(data)) => {
                let n = data.len().min(buf.len()).min(request.w_length as usize);
                buf[..n].copy_from_slice(&data[..n]);
                Ok(n)
            }
            Some(Reply::Err(e)) => Err(e.clone()),
            None => Err(TransportError::Stall),
        }
    }

    fn control_out(
        &mut self,
        request: &ControlRequest,
        data: &[u8],
    ) -> Result<usize, TransportError> {
        self.log.push(*request);
        if request.b_request != request::SET_CUR || request.bm_request_type != 0x21 {
            return Err(TransportError::Other(
                "control_out called with an unexpected request".into(),
            ));
        }
        let unit = request.unit_id();
        let selector = request.selector();
        assert_eq!(request.w_length as usize, data.len());
        self.set_payloads.push(((unit, selector), data.to_vec()));
        match self.set_behavior {
            SetBehavior::Ok => {
                self.current.insert((unit, selector), data.to_vec());
                Ok(data.len())
            }
            SetBehavior::TimeoutApplied => {
                self.current.insert((unit, selector), data.to_vec());
                Err(TransportError::Timeout)
            }
            SetBehavior::TimeoutNotApplied => Err(TransportError::Timeout),
            SetBehavior::Stall => Err(TransportError::Stall),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn add_control(
    m: &mut MockIo,
    unit: u8,
    selector: u8,
    info: u8,
    len_reply: Option<u16>,
    size: usize,
    cur: Option<i64>,
    min: Option<i64>,
    max: Option<i64>,
    res: Option<i64>,
    def: Option<i64>,
) {
    m.replies
        .insert((unit, selector, request::GET_INFO), Reply::Ok(vec![info]));
    if let Some(l) = len_reply {
        m.replies.insert(
            (unit, selector, request::GET_LEN),
            Reply::Ok(l.to_le_bytes().to_vec()),
        );
    }
    let mut put = |code: u8, v: Option<i64>| {
        if let Some(v) = v {
            m.replies.insert(
                (unit, selector, code),
                Reply::Ok(encode_le(v, size, false).unwrap()),
            );
        }
    };
    put(request::GET_CUR, cur);
    put(request::GET_MIN, min);
    put(request::GET_MAX, max);
    put(request::GET_RES, res);
    put(request::GET_DEF, def);
}

/// Mock the connected 0ac8:3420 camera's observed control responses.
fn mock_camera() -> MockIo {
    let mut m = MockIo::new();

    // Processing Unit 3.
    add_control(
        &mut m,
        3,
        pu::BRIGHTNESS,
        0x03,
        Some(2),
        2,
        Some(50),
        Some(0),
        Some(100),
        Some(1),
        Some(50),
    );
    add_control(
        &mut m,
        3,
        pu::CONTRAST,
        0x03,
        Some(2),
        2,
        Some(50),
        Some(0),
        Some(100),
        Some(1),
        Some(50),
    );
    add_control(
        &mut m,
        3,
        pu::POWER_LINE_FREQUENCY,
        0x03,
        Some(2),
        2,
        Some(1),
        Some(0),
        Some(2),
        Some(1),
        Some(1),
    );
    add_control(
        &mut m,
        3,
        pu::SATURATION,
        0x03,
        Some(2),
        2,
        Some(50),
        Some(0),
        Some(100),
        Some(1),
        Some(50),
    );
    add_control(
        &mut m,
        3,
        pu::SHARPNESS,
        0x03,
        Some(2),
        2,
        Some(50),
        Some(0),
        Some(128),
        Some(1),
        Some(50),
    );
    add_control(
        &mut m,
        3,
        pu::GAMMA,
        0x03,
        Some(2),
        2,
        Some(56),
        Some(0),
        Some(100),
        Some(1),
        Some(56),
    );

    // White balance temperature: GET_INFO succeeds, GET_LEN returns 0 and
    // GET_CUR times out -> must be skipped, not treated as supported.
    add_control(
        &mut m,
        3,
        pu::WHITE_BALANCE_TEMPERATURE,
        0x03,
        Some(0),
        2,
        None,
        None,
        None,
        None,
        None,
    );
    m.replies.insert(
        (3, pu::WHITE_BALANCE_TEMPERATURE, request::GET_CUR),
        Reply::Err(TransportError::Timeout),
    );

    // White balance component: responds with 0..2, but semantics are a stub;
    // parsed/probed but not exposed as an om-core control.
    add_control(
        &mut m,
        3,
        pu::WHITE_BALANCE_COMPONENT,
        0x03,
        Some(2),
        2,
        Some(1),
        Some(0),
        Some(2),
        Some(1),
        Some(1),
    );

    // Gain / hue / backlight / backlight etc. stall (no entries). WB component
    // auto, digital multiplier etc. also stall.

    // Camera Terminal 1.
    // Exposure relative: responds, but is a stub semantically -> not mapped.
    add_control(
        &mut m,
        1,
        ct::EXPOSURE_TIME_RELATIVE,
        0x03,
        Some(2),
        2,
        Some(8),
        None,
        None,
        Some(1),
        Some(8),
    );
    // Focus (selector 0x04): absolute-ish 16-bit range.
    add_control(
        &mut m,
        1,
        ct::FOCUS_RELATIVE,
        0x03,
        Some(2),
        2,
        Some(13_000),
        Some(1_000),
        Some(34_835),
        Some(1_000),
        Some(13_000),
    );
    // Focus auto: GET_MIN/MAX/DEF stall, GET_CUR works.
    add_control(
        &mut m,
        1,
        ct::FOCUS_AUTO,
        0x03,
        Some(2),
        2,
        Some(1),
        None,
        None,
        None,
        None,
    );

    m
}

fn transport_with(mock: MockIo) -> UvcControlTransport {
    let config = UvcConfig::parse(FIXTURE).expect("fixture parses");
    UvcControlTransport::from_io(Box::new(mock), config.vc_interface().unwrap(), Some(config))
}

fn find<'a>(controls: &'a [om_core::Control], id: &str) -> &'a om_core::Control {
    controls
        .iter()
        .find(|c| c.id == id)
        .unwrap_or_else(|| panic!("missing control {id}"))
}

#[test]
fn selector_defaults() {
    let sel = DeviceSelector::default();
    assert_eq!(sel.vendor_id, Some(DEFAULT_VID));
    assert_eq!(sel.product_id, Some(DEFAULT_PID));
    assert_eq!(sel.interface, None);
    assert_eq!(sel.timeout_ms, om_ctrl::DEFAULT_TIMEOUT_MS);
    assert_eq!((DEFAULT_VID, DEFAULT_PID), (0x0AC8, 0x3420));

    let any = DeviceSelector::any_uvc();
    assert_eq!(any.vendor_id, None);
    assert_eq!(any.product_id, None);

    let custom = DeviceSelector::with_ids(0x1234, 0x5678)
        .with_interface(2)
        .with_timeout_ms(1000);
    assert_eq!(custom.vendor_id, Some(0x1234));
    assert_eq!(custom.product_id, Some(0x5678));
    assert_eq!(custom.interface, Some(2));
    assert_eq!(custom.timeout_ms, 1000);
}

#[test]
fn transport_error_classification() {
    assert_eq!(
        TransportError::from_rusb(rusb::Error::Pipe),
        TransportError::Stall
    );
    assert_eq!(
        TransportError::from_rusb(rusb::Error::Timeout),
        TransportError::Timeout
    );
    assert_eq!(
        TransportError::from_rusb(rusb::Error::NoDevice),
        TransportError::NoDevice
    );
    assert_eq!(
        TransportError::from_rusb(rusb::Error::Access),
        TransportError::Access
    );
    assert_eq!(
        TransportError::from_rusb(rusb::Error::Io),
        TransportError::Io("libusb I/O error".into())
    );
    assert!(TransportError::Stall.is_stall());
    assert!(!TransportError::Timeout.is_stall());
    assert!(TransportError::Timeout.is_timeout());
    assert!(TransportError::Timeout.may_have_applied_set());
    assert!(TransportError::Io("x".into()).may_have_applied_set());
    assert!(!TransportError::Stall.may_have_applied_set());
    assert!(!TransportError::NoDevice.may_have_applied_set());
}

#[test]
fn transport_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<UvcControlTransport>();
}

#[test]
fn probe_discovers_expected_controls() {
    let t = transport_with(mock_camera());
    let controls = t.probe_controls();

    let ids_found: Vec<&str> = controls.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids_found,
        vec![
            ids::BRIGHTNESS,
            ids::CONTRAST,
            ids::POWER_LINE_FREQUENCY,
            ids::SATURATION,
            ids::SHARPNESS,
            ids::GAMMA,
            ids::FOCUS,
            ids::FOCUS_AUTO,
        ]
    );
    // Unsupported or stub controls must not appear.
    for absent in [
        ids::GAIN,
        ids::HUE,
        ids::BACKLIGHT_COMPENSATION,
        ids::EXPOSURE_TIME,
        ids::EXPOSURE_AUTO,
        ids::WHITE_BALANCE_TEMPERATURE,
    ] {
        assert!(
            !controls.iter().any(|c| c.id == absent),
            "{absent} should not be exposed"
        );
    }

    for c in &controls {
        assert_eq!(c.source, ControlSource::Hardware);
        assert!(c.readable);
        assert!(c.writable);
    }

    let b = find(&controls, ids::BRIGHTNESS);
    assert_eq!(b.label, "Brightness");
    assert_eq!(b.group, groups::IMAGE);
    assert_eq!(
        b.kind,
        ControlKind::Integer {
            min: 0,
            max: 100,
            step: 1,
            default: 50
        }
    );
    assert_eq!(b.current, ControlValue::Int(50));

    let c = find(&controls, ids::CONTRAST);
    assert_eq!(c.label, "Contrast");
    assert_eq!(c.group, groups::IMAGE);
    assert_eq!(
        c.kind,
        ControlKind::Integer {
            min: 0,
            max: 100,
            step: 1,
            default: 50
        }
    );
    assert_eq!(c.current, ControlValue::Int(50));

    let sat = find(&controls, ids::SATURATION);
    assert_eq!(sat.group, groups::IMAGE);
    assert_eq!(
        sat.kind,
        ControlKind::Integer {
            min: 0,
            max: 100,
            step: 1,
            default: 50
        }
    );
    assert_eq!(sat.current, ControlValue::Int(50));

    let sharpness = find(&controls, ids::SHARPNESS);
    assert_eq!(sharpness.group, groups::IMAGE);
    assert_eq!(
        sharpness.kind,
        ControlKind::Integer {
            min: 0,
            max: 128,
            step: 1,
            default: 50
        }
    );
    assert_eq!(sharpness.current, ControlValue::Int(50));

    let gamma = find(&controls, ids::GAMMA);
    assert_eq!(gamma.group, groups::IMAGE);
    assert_eq!(
        gamma.kind,
        ControlKind::Integer {
            min: 0,
            max: 100,
            step: 1,
            default: 56
        }
    );
    assert_eq!(gamma.current, ControlValue::Int(56));

    let plf = find(&controls, ids::POWER_LINE_FREQUENCY);
    assert_eq!(plf.group, groups::EXPOSURE);
    assert_eq!(
        plf.kind,
        ControlKind::Menu {
            options: vec![
                MenuOption::new(0, "Disabled"),
                MenuOption::new(1, "50 Hz"),
                MenuOption::new(2, "60 Hz"),
            ],
            default: 1,
        }
    );
    assert_eq!(plf.current, ControlValue::Int(1));
    assert_eq!(plf.label, "Power Line Frequency");

    let focus = find(&controls, ids::FOCUS);
    assert_eq!(focus.group, groups::FOCUS);
    assert_eq!(focus.label, "Focus");
    assert_eq!(
        focus.kind,
        ControlKind::Integer {
            min: 1_000,
            max: 34_835,
            step: 1_000,
            default: 13_000
        }
    );
    assert_eq!(focus.current, ControlValue::Int(13_000));

    let auto = find(&controls, ids::FOCUS_AUTO);
    assert_eq!(auto.group, groups::FOCUS);
    assert_eq!(auto.label, "Autofocus");
    assert_eq!(auto.kind, ControlKind::Boolean { default: true });
    assert_eq!(auto.current, ControlValue::Bool(true));

    // Case-insensitive lookup is not promised; ids are exact.
    assert_eq!(t.controls().len(), controls.len());

    // Endpoint metadata reflects the probed unit/selector/size.
    let ep = t.endpoint_for(ids::BRIGHTNESS).unwrap();
    assert_eq!(ep.unit, 3);
    assert_eq!(ep.unit_kind, UnitKind::ProcessingUnit);
    assert_eq!(ep.selector, pu::BRIGHTNESS);
    assert_eq!(ep.info, 0x03);
    assert_eq!(ep.size, 2);
    assert!(ep.signed);

    let ep = t.endpoint_for(ids::FOCUS_AUTO).unwrap();
    assert_eq!(ep.unit, 1);
    assert_eq!(ep.unit_kind, UnitKind::CameraTerminal);
    assert_eq!(ep.selector, ct::FOCUS_AUTO);
    // GET_LEN says 2 even though the standard size is 1.
    assert_eq!(ep.size, 2);
    assert!(!ep.signed);
    assert!(t.endpoint_for("nope").is_none());
}

#[test]
fn probe_uses_descriptor_units_or_fallback() {
    // Without a parsed config the transport still probes the conventional
    // PU unit 3 / CT unit 1 layout.
    let t = UvcControlTransport::from_io(Box::new(mock_camera()), 0, None);
    let controls = t.probe_controls();
    assert_eq!(controls.len(), 8);
    assert!(controls.iter().any(|c| c.id == ids::BRIGHTNESS));
    assert!(controls.iter().any(|c| c.id == ids::FOCUS_AUTO));
}

#[test]
fn get_reads_current_value_with_proper_request() {
    let t = transport_with(mock_camera());
    t.probe_controls();
    assert_eq!(t.get(ids::BRIGHTNESS).unwrap(), ControlValue::Int(50));
    assert_eq!(t.get(ids::FOCUS).unwrap(), ControlValue::Int(13_000));
    assert_eq!(t.get(ids::FOCUS_AUTO).unwrap(), ControlValue::Bool(true));
    assert_eq!(
        t.get(ids::POWER_LINE_FREQUENCY).unwrap(),
        ControlValue::Int(1)
    );

    assert!(matches!(
        t.get("does_not_exist"),
        Err(CtrlError::UnknownControl(_))
    ));
}

#[test]
fn set_timeout_but_applied_is_success() {
    let mut m = mock_camera();
    m.set_behavior = SetBehavior::TimeoutApplied;
    let t = transport_with(m);
    t.probe_controls();

    t.set(ids::BRIGHTNESS, &ControlValue::Int(40)).unwrap();
    assert_eq!(t.get(ids::BRIGHTNESS).unwrap(), ControlValue::Int(40));
    assert_eq!(
        find(&t.controls(), ids::BRIGHTNESS).current,
        ControlValue::Int(40)
    );
}

#[test]
fn set_timeout_not_applied_is_verify_failure() {
    let mut m = mock_camera();
    m.set_behavior = SetBehavior::TimeoutNotApplied;
    let t = transport_with(m);
    t.probe_controls();

    let err = t.set(ids::BRIGHTNESS, &ControlValue::Int(40)).unwrap_err();
    match err {
        CtrlError::VerifyFailed {
            id,
            requested,
            actual,
        } => {
            assert_eq!(id, ids::BRIGHTNESS);
            assert_eq!(requested, ControlValue::Int(40));
            assert_eq!(actual, ControlValue::Int(50));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(t.get(ids::BRIGHTNESS).unwrap(), ControlValue::Int(50));
    assert_eq!(
        find(&t.controls(), ids::BRIGHTNESS).current,
        ControlValue::Int(50)
    );
}

#[test]
fn set_stall_is_transport_error() {
    let mut m = mock_camera();
    m.set_behavior = SetBehavior::Stall;
    let t = transport_with(m);
    t.probe_controls();

    let err = t.set(ids::BRIGHTNESS, &ControlValue::Int(40)).unwrap_err();
    assert!(matches!(err, CtrlError::Transport(TransportError::Stall)));
}

#[test]
fn set_encodes_and_clamps_integer_and_menu_and_bool() {
    // Plain success behaviour for payload inspection.
    let mut m = mock_camera();
    m.set_behavior = SetBehavior::Ok;
    let t = transport_with(m);
    t.probe_controls();

    // In-range integer write: 1-byte? no, 2-byte little-endian.
    t.set(ids::BRIGHTNESS, &ControlValue::Int(40)).unwrap();
    assert_eq!(t.get(ids::BRIGHTNESS).unwrap(), ControlValue::Int(40));

    // Clamped above max.
    t.set(ids::BRIGHTNESS, &ControlValue::Int(150)).unwrap();
    assert_eq!(t.get(ids::BRIGHTNESS).unwrap(), ControlValue::Int(100));

    // Clamped below min (signed control still clamps to probed 0..100).
    t.set(ids::BRIGHTNESS, &ControlValue::Int(-5)).unwrap();
    assert_eq!(t.get(ids::BRIGHTNESS).unwrap(), ControlValue::Int(0));

    // Focus snaps to step grid (min 1000, step 1000): 1500 -> 2000.
    t.set(ids::FOCUS, &ControlValue::Int(1_500)).unwrap();
    assert_eq!(t.get(ids::FOCUS).unwrap(), ControlValue::Int(2_000));

    // Focus out of range clamps to the probed max 34835 (step rounding must not
    // push the value past max).
    t.set(ids::FOCUS, &ControlValue::Int(99_999)).unwrap();
    assert_eq!(t.get(ids::FOCUS).unwrap(), ControlValue::Int(34_835));
    // Focus below min clamps to 1000.
    t.set(ids::FOCUS, &ControlValue::Int(0)).unwrap();
    assert_eq!(t.get(ids::FOCUS).unwrap(), ControlValue::Int(1_000));

    // Menu value accepted, encoded in 2 bytes (GET_LEN reported 2).
    t.set(ids::POWER_LINE_FREQUENCY, &ControlValue::Int(2))
        .unwrap();
    assert_eq!(
        t.get(ids::POWER_LINE_FREQUENCY).unwrap(),
        ControlValue::Int(2)
    );

    // Invalid menu value falls back to default (1).
    t.set(ids::POWER_LINE_FREQUENCY, &ControlValue::Int(99))
        .unwrap();
    assert_eq!(
        t.get(ids::POWER_LINE_FREQUENCY).unwrap(),
        ControlValue::Int(1)
    );

    // Boolean via Bool and via Int coercion; encoded in 2 bytes (GET_LEN = 2).
    t.set(ids::FOCUS_AUTO, &ControlValue::Bool(false)).unwrap();
    assert_eq!(t.get(ids::FOCUS_AUTO).unwrap(), ControlValue::Bool(false));
    t.set(ids::FOCUS_AUTO, &ControlValue::Int(1)).unwrap();
    assert_eq!(t.get(ids::FOCUS_AUTO).unwrap(), ControlValue::Bool(true));

    // Invalid value types are rejected.
    assert!(matches!(
        t.set(ids::BRIGHTNESS, &ControlValue::None),
        Err(CtrlError::InvalidValue { .. })
    ));

    // Unknown control is rejected.
    assert!(matches!(
        t.set("not_a_control", &ControlValue::Int(1)),
        Err(CtrlError::UnknownControl(_))
    ));
}

#[test]
fn wire_encoding_captured_by_mock() {
    // Separate mock whose log we can inspect after dropping the transport.
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct SharedLog {
        requests: Arc<Mutex<Vec<ControlRequest>>>,
        payloads: Arc<Mutex<Vec<((u8, u8), Vec<u8>)>>>,
    }

    struct LoggingIo {
        inner: MockIo,
        log: SharedLog,
    }

    impl ControlIo for LoggingIo {
        fn control_in(
            &mut self,
            request: &ControlRequest,
            buf: &mut [u8],
        ) -> Result<usize, TransportError> {
            self.log.requests.lock().unwrap().push(*request);
            self.inner.control_in(request, buf)
        }
        fn control_out(
            &mut self,
            request: &ControlRequest,
            data: &[u8],
        ) -> Result<usize, TransportError> {
            self.log.requests.lock().unwrap().push(*request);
            self.log
                .payloads
                .lock()
                .unwrap()
                .push(((request.unit_id(), request.selector()), data.to_vec()));
            self.inner.control_out(request, data)
        }
    }

    let mut inner = mock_camera();
    inner.set_behavior = SetBehavior::TimeoutApplied;
    let log = SharedLog::default();
    let io = LoggingIo {
        inner,
        log: log.clone(),
    };
    let config = UvcConfig::parse(FIXTURE).unwrap();
    let vc = config.vc_interface().unwrap();
    let t = UvcControlTransport::from_io(Box::new(io), vc, Some(config));
    t.probe_controls();

    // Clear probe log so we only inspect the operations below.
    log.requests.lock().unwrap().clear();
    log.payloads.lock().unwrap().clear();

    t.set(ids::BRIGHTNESS, &ControlValue::Int(40)).unwrap();
    t.set(ids::POWER_LINE_FREQUENCY, &ControlValue::Int(2))
        .unwrap();
    t.set(ids::FOCUS_AUTO, &ControlValue::Bool(false)).unwrap();
    t.set(ids::FOCUS, &ControlValue::Int(1_500)).unwrap();

    let reqs = log.requests.lock().unwrap().clone();
    // Each set is followed by GET_CUR for read-back verification.
    assert_eq!(reqs.len(), 8);
    assert_eq!(
        reqs[0],
        ControlRequest {
            bm_request_type: 0x21,
            b_request: 0x01,
            w_value: 0x0200,
            w_index: 0x0300,
            w_length: 2,
        }
    );
    assert_eq!(reqs[1].b_request, request::GET_CUR);
    assert_eq!(reqs[1].bm_request_type, 0xA1);
    assert_eq!(reqs[1].w_value, 0x0200);
    assert_eq!(reqs[1].w_index, 0x0300);
    assert_eq!(reqs[1].w_length, 2);

    // Power line: 2-byte payload (GET_LEN), selector 0x05 on unit 3.
    assert_eq!(reqs[2].b_request, request::SET_CUR);
    assert_eq!(reqs[2].w_value, 0x0500);
    assert_eq!(reqs[2].w_index, 0x0300);
    assert_eq!(reqs[2].w_length, 2);

    // Focus auto: selector 0x05 on CT unit 1, 2-byte payload.
    assert_eq!(reqs[4].b_request, request::SET_CUR);
    assert_eq!(reqs[4].w_value, 0x0500);
    assert_eq!(reqs[4].w_index, 0x0100);
    assert_eq!(reqs[4].w_length, 2);

    // Focus: selector 0x04 on CT unit 1, 2-byte payload.
    assert_eq!(reqs[6].b_request, request::SET_CUR);
    assert_eq!(reqs[6].w_value, 0x0400);
    assert_eq!(reqs[6].w_index, 0x0100);
    assert_eq!(reqs[6].w_length, 2);

    let payloads = log.payloads.lock().unwrap().clone();
    assert_eq!(payloads[0], ((3, pu::BRIGHTNESS), vec![40, 0]));
    assert_eq!(payloads[1], ((3, pu::POWER_LINE_FREQUENCY), vec![2, 0]));
    assert_eq!(payloads[2], ((1, ct::FOCUS_AUTO), vec![0, 0]));
    assert_eq!(payloads[3], ((1, ct::FOCUS_RELATIVE), vec![0xd0, 0x07]));
}

#[test]
fn read_only_control_is_probed_but_not_writable() {
    let mut m = MockIo::new();
    add_control(
        &mut m,
        3,
        pu::BRIGHTNESS,
        0x01, // GET only
        Some(2),
        2,
        Some(20),
        Some(0),
        Some(100),
        Some(1),
        Some(20),
    );
    let t = UvcControlTransport::from_io(Box::new(m), 0, None);
    let controls = t.probe_controls();
    // config None probes unit 3 (PU) and unit 1 (CT); only brightness responds.
    assert_eq!(controls.len(), 1);
    let b = &controls[0];
    assert_eq!(b.id, ids::BRIGHTNESS);
    assert!(b.readable);
    assert!(!b.writable);
    assert_eq!(
        t.set(ids::BRIGHTNESS, &ControlValue::Int(30)),
        Err(CtrlError::NotWritable(ids::BRIGHTNESS.to_string()))
    );
}

#[test]
fn probe_skips_stub_wb_temperature_even_with_zero_get_len() {
    // The mock camera's WB_TEMP answers GET_INFO and GET_LEN=0, then GET_CUR
    // times out. Ensure it is not exposed and does not break probing.
    let t = transport_with(mock_camera());
    let controls = t.probe_controls();
    assert!(!controls
        .iter()
        .any(|c| c.id == ids::WHITE_BALANCE_TEMPERATURE));
    // And the rest of the controls still work.
    assert_eq!(t.get(ids::GAMMA).unwrap(), ControlValue::Int(56));
}

#[test]
fn zero_get_len_falls_back_to_standard_size_and_control_still_probes() {
    // WB_TEMP on the real camera answers GET_INFO=0x03 and GET_LEN=0, but
    // GET_CUR/MIN/MAX/DEF work when queried with the standard 2-byte size.
    let mut m = MockIo::new();
    add_control(
        &mut m,
        3,
        pu::WHITE_BALANCE_TEMPERATURE,
        0x03,
        Some(0), // GET_LEN reports 0 bytes
        2,       // standard fallback size
        Some(7156),
        Some(0),
        Some(8192),
        Some(1),
        Some(7156),
    );
    let t = UvcControlTransport::from_io(Box::new(m), 0, None);
    let controls = t.probe_controls();
    assert_eq!(controls.len(), 1);
    let wb = &controls[0];
    assert_eq!(wb.id, ids::WHITE_BALANCE_TEMPERATURE);
    assert_eq!(wb.group, groups::WHITE_BALANCE);
    assert_eq!(
        wb.kind,
        ControlKind::Integer {
            min: 0,
            max: 8192,
            step: 1,
            default: 7156
        }
    );
    assert_eq!(wb.current, ControlValue::Int(7156));
    assert_eq!(
        t.endpoint_for(ids::WHITE_BALANCE_TEMPERATURE).unwrap().size,
        2
    );
    assert_eq!(
        t.get(ids::WHITE_BALANCE_TEMPERATURE).unwrap(),
        ControlValue::Int(7156)
    );
}
