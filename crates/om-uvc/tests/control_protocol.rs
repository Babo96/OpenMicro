//! Tests for UVC control request encoding and value payload round-trips.

use om_uvc::control::{
    ct, decode_le, decode_selector_value, encode_le, encode_selector_value, pu, pu_spec, request,
    request_type, selector_is_signed, standard_selector_size, ControlRequest, UnitKind,
};

#[test]
fn request_codes_match_uvc_spec() {
    assert_eq!(request::SET_CUR, 0x01);
    assert_eq!(request::GET_CUR, 0x81);
    assert_eq!(request::GET_MIN, 0x82);
    assert_eq!(request::GET_MAX, 0x83);
    assert_eq!(request::GET_RES, 0x84);
    assert_eq!(request::GET_LEN, 0x85);
    assert_eq!(request::GET_INFO, 0x86);
    assert_eq!(request::GET_DEF, 0x87);

    assert_eq!(request_type::GET, 0xA1);
    assert_eq!(request_type::SET, 0x21);
}

#[test]
fn get_request_encoding() {
    // Brightness (PU selector 0x02) on unit 3, VC interface 0, two bytes.
    let req = ControlRequest::get(3, pu::BRIGHTNESS, 0, 2, request::GET_CUR);
    assert_eq!(req.bm_request_type, 0xA1);
    assert_eq!(req.b_request, 0x81);
    assert_eq!(req.w_value, 0x0200);
    assert_eq!(req.w_index, 0x0300);
    assert_eq!(req.w_length, 2);
    assert!(req.is_in());
    assert_eq!(req.selector(), 0x02);
    assert_eq!(req.unit_id(), 3);
    assert_eq!(req.interface(), 0);

    // Setup packet on the wire (little-endian).
    assert_eq!(
        req.to_setup_bytes(),
        [0xA1, 0x81, 0x00, 0x02, 0x00, 0x03, 0x02, 0x00]
    );

    // GET_INFO is one byte.
    let info = ControlRequest::get(3, pu::BRIGHTNESS, 0, 1, request::GET_INFO);
    assert_eq!(info.b_request, 0x86);
    assert_eq!(info.w_value, 0x0200);
    assert_eq!(
        info.to_setup_bytes(),
        [0xA1, 0x86, 0x00, 0x02, 0x00, 0x03, 0x01, 0x00]
    );

    // GET_LEN on a Camera Terminal unit 1, selector 0x04, interface 0.
    let len = ControlRequest::get(1, ct::FOCUS_RELATIVE, 0, 2, request::GET_LEN);
    assert_eq!(len.w_value, 0x0400);
    assert_eq!(len.w_index, 0x0100);
    assert_eq!(len.b_request, 0x85);
}

#[test]
fn set_cur_request_encoding() {
    let req = ControlRequest::set_cur(3, pu::BRIGHTNESS, 0, 2);
    assert_eq!(req.bm_request_type, 0x21);
    assert_eq!(req.b_request, 0x01);
    assert_eq!(req.w_value, 0x0200);
    assert_eq!(req.w_index, 0x0300);
    assert_eq!(req.w_length, 2);
    assert!(!req.is_in());
    assert_eq!(
        req.to_setup_bytes(),
        [0x21, 0x01, 0x00, 0x02, 0x00, 0x03, 0x02, 0x00]
    );

    // Camera Terminal focus auto, 1 byte, interface 2 (non-zero interface).
    let req = ControlRequest::set_cur(1, ct::FOCUS_AUTO, 2, 1);
    assert_eq!(req.w_value, 0x0500);
    assert_eq!(req.w_index, 0x0102);
    assert_eq!(req.w_length, 1);
    assert_eq!(req.interface(), 2);
    assert_eq!(
        req.to_setup_bytes(),
        [0x21, 0x01, 0x00, 0x05, 0x02, 0x01, 0x01, 0x00]
    );
}

#[test]
fn selector_specs_sizes_and_signedness() {
    let brightness = pu_spec(pu::BRIGHTNESS).unwrap();
    assert_eq!(brightness.name, "brightness");
    assert_eq!(brightness.size, 2);
    assert!(brightness.signed);

    let hue = pu_spec(pu::HUE).unwrap();
    assert!(hue.signed);

    let contrast = pu_spec(pu::CONTRAST).unwrap();
    assert_eq!(contrast.size, 2);
    assert!(!contrast.signed);

    let wb_comp = pu_spec(pu::WHITE_BALANCE_COMPONENT).unwrap();
    assert_eq!(wb_comp.size, 4);
    assert!(!wb_comp.signed);

    let power = pu_spec(pu::POWER_LINE_FREQUENCY).unwrap();
    assert_eq!(power.size, 1);
    assert!(!power.signed);

    use UnitKind::{CameraTerminal, ProcessingUnit};
    assert!(selector_is_signed(ProcessingUnit, pu::BRIGHTNESS));
    assert!(selector_is_signed(ProcessingUnit, pu::HUE));
    assert!(!selector_is_signed(
        ProcessingUnit,
        pu::POWER_LINE_FREQUENCY
    ));
    assert!(!selector_is_signed(CameraTerminal, ct::FOCUS_RELATIVE));
    assert!(selector_is_signed(CameraTerminal, ct::PAN_TILT_ABSOLUTE));
    assert_eq!(
        standard_selector_size(ProcessingUnit, pu::WHITE_BALANCE_COMPONENT),
        4
    );
    assert_eq!(
        standard_selector_size(ProcessingUnit, pu::POWER_LINE_FREQUENCY),
        1
    );
    assert_eq!(
        standard_selector_size(CameraTerminal, ct::EXPOSURE_TIME_ABSOLUTE),
        4
    );
    assert_eq!(standard_selector_size(CameraTerminal, ct::FOCUS_AUTO), 1);
    assert_eq!(standard_selector_size(UnitKind::ExtensionUnit, 0x01), 2);
    assert_eq!(standard_selector_size(ProcessingUnit, 0xEE), 2); // unknown fallback
    assert!(pu_spec(0xEE).is_none());
    assert!(om_uvc::control::ct_spec(0xEE).is_none());
}

#[test]
fn signed_and_unsigned_decode() {
    // Signed 2-byte values.
    assert_eq!(decode_le(&[0x32, 0x00], true), 50);
    assert_eq!(decode_le(&[0xfb, 0xff], true), -5);
    assert_eq!(decode_le(&[0x00, 0x80], true), i16::MIN as i64);
    assert_eq!(decode_le(&[0xff, 0x7f], true), i16::MAX as i64);
    // Same bytes unsigned.
    assert_eq!(decode_le(&[0xfb, 0xff], false), 65531);
    assert_eq!(decode_le(&[0x00, 0x80], false), 32768);
    // 1-byte signed/unsigned.
    assert_eq!(decode_le(&[0xff], true), -1);
    assert_eq!(decode_le(&[0xff], false), 255);
    assert_eq!(decode_le(&[0x80], true), -128);
    // 4-byte values.
    assert_eq!(decode_le(&[0x00, 0x00, 0x01, 0x00], false), 65536);
    assert_eq!(decode_le(&[0xff, 0xff, 0xff, 0xff], true), -1);
    assert_eq!(
        decode_le(&[0xff, 0xff, 0xff, 0xff], false),
        0xffff_ffffu32 as i64
    );
    // Empty payload decodes to zero without panicking.
    assert_eq!(decode_le(&[], true), 0);
    // Only the first 8 bytes are considered.
    assert_eq!(decode_le(&[1, 0, 0, 0, 0, 0, 0, 0, 9, 9], false), 1);
}

#[test]
fn encode_round_trip() {
    let cases: &[(i64, usize, bool)] = &[
        (50, 2, true),
        (-5, 2, true),
        (0, 2, false),
        (100, 2, false),
        (255, 1, false),
        (-1, 1, true),
        (-128, 1, true),
        (127, 1, true),
        (65535, 2, false),
        (i16::MIN as i64, 2, true),
        (i16::MAX as i64, 2, true),
        (0x0102_0304, 4, false),
        (-2, 4, true),
    ];
    for &(value, size, signed) in cases {
        let bytes = encode_le(value, size, signed).expect("encodable");
        assert_eq!(bytes.len(), size);
        assert_eq!(decode_le(&bytes, signed), value, "round-trip {value}");
    }
    assert_eq!(encode_le(50, 2, false).unwrap(), vec![0x32, 0x00]);
    assert_eq!(encode_le(50, 2, true).unwrap(), vec![0x32, 0x00]);
    assert_eq!(encode_le(-5, 2, true).unwrap(), vec![0xfb, 0xff]);
    assert_eq!(encode_le(2, 1, false).unwrap(), vec![0x02]);
    assert_eq!(
        encode_le(0x0002_0001, 4, false).unwrap(),
        vec![0x01, 0x00, 0x02, 0x00]
    );
}

#[test]
fn encode_rejects_out_of_range_and_bad_sizes() {
    assert!(encode_le(256, 1, false).is_err());
    assert!(encode_le(-1, 1, false).is_err());
    assert!(encode_le(128, 1, true).is_err());
    assert!(encode_le(-129, 1, true).is_err());
    assert!(encode_le(65536, 2, false).is_err());
    assert!(encode_le(32768, 2, true).is_err());
    assert!(encode_le(-32769, 2, true).is_err());
    assert!(encode_le(0, 0, false).is_err());
    assert!(encode_le(0, 9, false).is_err());
    // i64::MIN fits a signed 8-byte payload; smaller widths reject it.
    assert!(encode_le(i64::MIN, 8, true).is_ok());
    assert!(encode_le(i64::MIN, 4, true).is_err());
}

#[test]
fn selector_value_helpers() {
    use UnitKind::{CameraTerminal, ProcessingUnit};
    // Brightness: signed 2-byte.
    let encoded = encode_selector_value(ProcessingUnit, pu::BRIGHTNESS, -10).unwrap();
    assert_eq!(encoded, vec![0xf6, 0xff]);
    assert_eq!(
        decode_selector_value(ProcessingUnit, pu::BRIGHTNESS, &encoded),
        -10
    );

    // Contrast: unsigned 2-byte.
    let encoded = encode_selector_value(ProcessingUnit, pu::CONTRAST, 100).unwrap();
    assert_eq!(encoded, vec![0x64, 0x00]);
    assert_eq!(
        decode_selector_value(ProcessingUnit, pu::CONTRAST, &encoded),
        100
    );

    // Power line frequency: unsigned 1-byte.
    let encoded = encode_selector_value(ProcessingUnit, pu::POWER_LINE_FREQUENCY, 2).unwrap();
    assert_eq!(encoded, vec![0x02]);
    assert_eq!(
        decode_selector_value(ProcessingUnit, pu::POWER_LINE_FREQUENCY, &encoded),
        2
    );

    // White balance component: unsigned 4-byte.
    let encoded = encode_selector_value(ProcessingUnit, pu::WHITE_BALANCE_COMPONENT, 1).unwrap();
    assert_eq!(encoded, vec![0x01, 0x00, 0x00, 0x00]);
    assert_eq!(encoded.len(), 4);
    assert_eq!(
        decode_selector_value(ProcessingUnit, pu::WHITE_BALANCE_COMPONENT, &encoded),
        1
    );

    // Focus (this camera's firmware answers selector 0x04 with 2 unsigned bytes).
    let encoded = encode_selector_value(CameraTerminal, ct::FOCUS_RELATIVE, 13_000).unwrap();
    assert_eq!(encoded, vec![0xc8, 0x32]);
    assert_eq!(
        decode_selector_value(CameraTerminal, ct::FOCUS_RELATIVE, &[0x13, 0x88]),
        34_835
    );
}
