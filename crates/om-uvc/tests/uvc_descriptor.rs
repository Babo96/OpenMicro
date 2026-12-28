//! Tests for the pure UVC descriptor parser, using the captured 706-byte
//! configuration descriptor of the connected 0ac8:3420 camera.

use om_uvc::{
    control::{ct, pu},
    FormatKind, FrameIntervals, UvcConfig, UvcError,
};

const FIXTURE: &[u8] = include_bytes!("fixtures/uvc_config.bin");

fn parsed() -> UvcConfig {
    UvcConfig::parse(FIXTURE).expect("fixture must parse")
}

#[test]
fn fixture_is_706_bytes() {
    assert_eq!(FIXTURE.len(), 706);
}

#[test]
fn top_level_interfaces() {
    let cfg = parsed();
    assert_eq!(cfg.total_length, 706);
    assert_eq!(cfg.num_interfaces, 2);
    assert_eq!(cfg.vc_interface(), Some(0));
    assert_eq!(cfg.vs_interface(), Some(1));
    assert_eq!(cfg.bcd_uvc(), Some(0x0100));

    let vc = cfg.video_control().expect("video control interface");
    assert_eq!(vc.interface_number, 0);
    assert_eq!(vc.bcd_uvc, 0x0100);
    assert_eq!(vc.clock_frequency, 48_000_000);
    assert_eq!(vc.in_collection, vec![1]);
    assert_eq!(vc.header_total_length, Some(0x0069));

    let ep = vc.interrupt_endpoint.as_ref().expect("interrupt endpoint");
    assert_eq!(ep.address, 0x86);
    assert_eq!(ep.max_packet_size, 16);
    assert_eq!(ep.interval, 8);
    assert_eq!(ep.attributes & 0x03, 0x03);
}

#[test]
fn video_control_units_and_terminals() {
    let cfg = parsed();
    let vc = cfg.video_control().unwrap();

    // Camera Terminal 1 (ITT_CAMERA).
    assert_eq!(vc.camera_terminals.len(), 1);
    let ct = cfg.default_camera_terminal().expect("camera terminal");
    assert_eq!(ct.id, 1);
    assert_eq!(ct.terminal_type, 0x0201);
    assert_eq!(ct.assoc_terminal, 0);
    assert_eq!(ct.bm_controls, vec![0xff, 0x00, 0x00]);
    assert_eq!(ct.control_size, 3);
    assert_eq!(ct.advertised_selectors(), (1..=8).collect::<Vec<u8>>());

    // Processing Unit 3: source 1, bmControls 0xFFFF, max multiplier 0x4000.
    assert_eq!(vc.processing_units.len(), 1);
    let pu = cfg.default_processing_unit().expect("processing unit");
    assert_eq!(pu.id, 3);
    assert_eq!(pu.source_id, 1);
    assert_eq!(pu.max_multiplier, 0x4000);
    assert_eq!(pu.control_size, 2);
    assert_eq!(pu.bm_controls, vec![0xff, 0xff]);
    assert_eq!(pu.bm_controls_u32(), 0xFFFF);
    assert_eq!(pu.advertised_selectors(), (1..=16).collect::<Vec<u8>>());

    // Two Extension Units with the same GUID (inconsistent bmControls tolerated).
    assert_eq!(vc.extension_units.len(), 2);
    let xu6 = cfg.extension_unit(6).expect("XU 6");
    let xu2 = cfg.extension_unit(2).expect("XU 2");
    let expected_guid = "63610682-5070-49ab-b8cc-b3855e8d221d";
    assert_eq!(xu6.guid_string(), expected_guid);
    assert_eq!(xu2.guid_string(), expected_guid);
    assert_eq!(xu6.num_controls, 0);
    assert_eq!(xu6.source_ids, vec![2]);
    assert_eq!(xu6.bm_controls, vec![0xff, 0xff]);
    assert_eq!(xu2.num_controls, 6);
    assert_eq!(xu2.source_ids, vec![2]);
    assert_eq!(xu2.control_size, 2);
    assert_eq!(xu2.bm_controls, vec![0x3f, 0x00]);
    assert_eq!(xu2.advertised_selectors(), (1..=6).collect::<Vec<u8>>());

    // Output Terminal 7 (USB streaming).
    assert_eq!(vc.output_terminals.len(), 1);
    let ot = cfg.output_terminal(7).expect("output terminal 7");
    assert_eq!(ot.id, 7);
    assert_eq!(ot.terminal_type, 0x0101);
    assert_eq!(ot.i_terminal, 2);
    assert_eq!(ot.source_id, 0); // raw descriptor fact (not rewritten)
}

#[test]
fn mjpeg_format_and_frames() {
    let cfg = parsed();
    let vs = cfg.video_streaming().expect("video streaming");

    let header = vs.header.as_ref().expect("VS input header");
    assert_eq!(header.num_formats, 1);
    assert_eq!(header.total_length, 0x013a);
    assert_eq!(header.endpoint_address, 0x81);
    assert_eq!(header.terminal_link, 7);
    assert_eq!(header.still_capture_method, 2);
    assert_eq!(header.control_size, 1);
    assert_eq!(header.controls, vec![4]);

    assert_eq!(vs.formats.len(), 1);
    let fmt = &vs.formats[0];
    assert_eq!(fmt.format_index, 1);
    assert_eq!(fmt.kind, FormatKind::Mjpeg);
    assert!(fmt.kind.is_mjpeg());
    assert_eq!(fmt.num_frame_descriptors, 7);
    assert_eq!(fmt.frames.len(), 7);

    let resolutions: Vec<(u16, u16)> = fmt.frames.iter().map(|f| (f.width, f.height)).collect();
    assert_eq!(
        resolutions,
        vec![
            (320, 240),
            (640, 480),
            (1280, 720),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
            (424, 240),
        ]
    );
    // Exact resolutions as a set too (order independent check of the spec).
    for expected in [
        (320, 240),
        (424, 240),
        (640, 480),
        (1280, 720),
        (1920, 1080),
        (2560, 1440),
        (3840, 2160),
    ] {
        assert!(
            resolutions.contains(&expected),
            "missing resolution {expected:?}"
        );
    }

    // Frame indices 1..=7.
    let indices: Vec<u8> = fmt.frames.iter().map(|f| f.frame_index).collect();
    assert_eq!(indices, vec![1, 2, 3, 4, 5, 6, 7]);

    for frame in &fmt.frames {
        assert_eq!(frame.default_interval, 333_333, "default interval 30 fps");
        assert_eq!(
            frame.intervals,
            FrameIntervals::Discrete(vec![333_333, 666_666, 1_000_000])
        );
        assert_eq!(frame.default_fps().round(), 30.0);
        let fps: Vec<i32> = frame.fps().iter().map(|v| v.round() as i32).collect();
        assert_eq!(fps, vec![30, 15, 10]);
    }

    // Key sizes/bitrates from the findings doc.
    let f1 = &fmt.frames[0];
    assert_eq!(f1.max_frame_buffer, 153_600);
    assert_eq!(f1.min_bit_rate, 12_288_000);
    assert_eq!(f1.max_bit_rate, 36_864_000);
    let f2 = &fmt.frames[1];
    assert_eq!(f2.max_frame_buffer, 614_400);
    let f5 = &fmt.frames[4];
    assert_eq!(f5.max_frame_buffer, 7_372_800);
    let f6 = &fmt.frames[5];
    assert_eq!(f6.max_frame_buffer, 16_588_800);
    let f7 = &fmt.frames[6];
    assert_eq!(f7.max_frame_buffer, 203_520);

    // Only MJPEG: no uncompressed or H264 formats on the wire.
    assert!(vs.formats.iter().all(|f| f.kind == FormatKind::Mjpeg));

    // Flattened frame info helper lists all 7 frames.
    let infos = cfg.frame_infos();
    assert_eq!(infos.len(), 7);
    assert_eq!(infos[0].format_index, 1);
    assert_eq!((infos[0].width, infos[0].height), (320, 240));
    assert_eq!(infos[0].fps.len(), 3);
}

#[test]
fn still_image_and_streaming_alts() {
    let cfg = parsed();
    let vs = cfg.video_streaming().unwrap();

    let still = vs.still_image.as_ref().expect("still image descriptor");
    assert_eq!(still.endpoint_address, 0);
    assert_eq!(
        still.patterns,
        vec![(3840, 2160), (2560, 1440), (1920, 1080), (1280, 720)]
    );
    assert_eq!(still.compression_patterns, vec![3]);

    // Alt 0 plus 15 active streaming alternate settings.
    assert_eq!(vs.streaming_alts.len(), 16);
    let active: Vec<_> = vs.active_streaming_alts().collect();
    assert_eq!(active.len(), 15);
    let alts: Vec<u8> = active.iter().map(|a| a.alt_setting).collect();
    assert_eq!(alts, (1..=15).collect::<Vec<u8>>());

    for alt in &active {
        let ep = alt.endpoint.as_ref().expect("active alt endpoint");
        assert_eq!(ep.address, 0x81);
        assert_eq!(ep.attributes & 0x03, 0x01); // isochronous
        assert_eq!(ep.interval, 1);
        assert_eq!(alt.interface_number, 1);
        assert_eq!(alt.num_endpoints, 1);
        assert_eq!(alt.format_index, Some(1));
    }
    let max_packets: Vec<u16> = active
        .iter()
        .map(|a| a.endpoint.as_ref().unwrap().max_packet_size)
        .collect();
    assert_eq!(max_packets[0], 64);
    assert_eq!(*max_packets.last().unwrap(), 5120);
}

#[test]
fn frame_intervals_fps_math() {
    let discrete = FrameIntervals::Discrete(vec![333_333, 666_666, 1_000_000]);
    let fps: Vec<i32> = discrete.fps().iter().map(|v| v.round() as i32).collect();
    assert_eq!(fps, vec![30, 15, 10]);
    let cont = FrameIntervals::Continuous {
        min: 333_333,
        max: 1_000_000,
        step: 333_333,
    };
    assert_eq!(cont.raw(), vec![333_333, 1_000_000, 333_333]);
    assert_eq!(cont.fps().len(), 3);
}

#[test]
fn malformed_and_truncated_inputs_error_without_panicking() {
    assert!(matches!(UvcConfig::parse(&[]), Err(UvcError::Empty)));
    assert!(UvcConfig::parse(&[0u8; 8]).is_err());
    assert!(UvcConfig::parse(&[0xff; 64]).is_err());
    assert!(UvcConfig::parse(&[0x09, 0x02, 0xc2]).is_err());
    // Truncated inside a descriptor at several points in the config blob.
    for cut in [10, 20, 30, 50, 100, 333, 705] {
        let res = UvcConfig::parse(&FIXTURE[..cut]);
        assert!(res.is_err(), "truncation at {cut} must fail");
    }
    // A cut exactly at a descriptor boundary (after the config descriptor
    // alone) is still structurally valid and yields an empty UVC config.
    let cfg_only = UvcConfig::parse(&FIXTURE[..9]).expect("config descriptor alone");
    assert!(cfg_only.video_control().is_none());
    assert!(cfg_only.video_streaming().is_none());
    // Valid framing but not a configuration descriptor.
    let not_config = [0x04, 0x03, 0x09, 0x04];
    assert!(matches!(
        UvcConfig::parse(&not_config),
        Err(UvcError::NotConfigurationDescriptor)
    ));
    // Zero-length descriptor inside an otherwise valid header.
    let zero_len = [0x09, 0x02, 0x09, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00];
    assert!(UvcConfig::parse(&zero_len).is_err());
    // A descriptor whose bLength runs past the end.
    let overrun = [
        0x09, 0x02, 0x0c, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x05, 0x04,
    ];
    assert!(UvcConfig::parse(&overrun).is_err());
}

#[test]
fn tolerant_of_inconsistent_or_short_class_descriptors() {
    // Minimal configuration with a VC interface and a truncated/odd class
    // descriptor: parser should not reject the config.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&[0x09, 0x02, 0x1d, 0x00, 0x01, 0x01, 0x00, 0x80, 0x32]);
    // Interface 0: class 0x0E / subclass 0x01.
    bytes.extend_from_slice(&[0x09, 0x04, 0x00, 0x00, 0x00, 0x0e, 0x01, 0x00, 0x00]);
    // VC header (short, only 4 bytes: bcdUVC only).
    bytes.extend_from_slice(&[0x04, 0x24, 0x01, 0x00]);
    // Extension unit descriptor truncated right after bUnitID + GUID.
    bytes.extend_from_slice(&[
        0x14, 0x24, 0x06, 0x09, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
    ]);
    let cfg = UvcConfig::parse(&bytes).expect("tolerant parse");
    let vc = cfg.video_control().unwrap();
    assert_eq!(vc.extension_units.len(), 1);
    let xu = &vc.extension_units[0];
    assert_eq!(xu.id, 9);
    assert!(xu.bm_controls.is_empty());
    assert_eq!(xu.advertised_selectors(), Vec::<u8>::new());
}

#[test]
fn selectors_constants_are_stable() {
    assert_eq!(pu::BRIGHTNESS, 0x02);
    assert_eq!(pu::CONTRAST, 0x03);
    assert_eq!(pu::GAIN, 0x04);
    assert_eq!(pu::POWER_LINE_FREQUENCY, 0x05);
    assert_eq!(pu::HUE, 0x06);
    assert_eq!(pu::SATURATION, 0x07);
    assert_eq!(pu::SHARPNESS, 0x08);
    assert_eq!(pu::GAMMA, 0x09);
    assert_eq!(pu::WHITE_BALANCE_TEMPERATURE, 0x0A);
    assert_eq!(pu::WHITE_BALANCE_COMPONENT, 0x0B);
    assert_eq!(pu::BACKLIGHT_COMPENSATION, 0x01);
    assert_eq!(pu::DIGITAL_MULTIPLIER, 0x0C);

    assert_eq!(ct::EXPOSURE_TIME_ABSOLUTE, 0x01);
    assert_eq!(ct::EXPOSURE_TIME_RELATIVE, 0x02);
    assert_eq!(ct::FOCUS_ABSOLUTE, 0x03);
    assert_eq!(ct::FOCUS_RELATIVE, 0x04);
    assert_eq!(ct::FOCUS_AUTO, 0x05);
    assert_eq!(ct::ZOOM_ABSOLUTE, 0x08);
    assert_eq!(ct::PAN_TILT_ABSOLUTE, 0x0B);
}
