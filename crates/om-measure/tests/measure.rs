use om_measure::{
    angle_deg, distance_px, evaluate, evaluate_with_unit, format_length, Calibration, LengthUnit,
    MeasureError, Measurement, MeasurementDocument, MeasurementKind, Tolerance, Verdict,
};

/// 100 px == 2.54 mm (2540 µm) => 25.4 µm/px (a 2.54 mm pin pitch at this scale).
fn calib() -> Calibration {
    Calibration::calibrate_two_point([0.0, 0.0], [100.0, 0.0], 2540.0).unwrap()
}

fn measurement(id: u64, kind: MeasurementKind) -> Measurement {
    Measurement {
        id,
        kind,
        layer_id: None,
        label: None,
        tolerance: None,
    }
}

fn measurement_with_tol(id: u64, kind: MeasurementKind, tolerance: Tolerance) -> Measurement {
    Measurement {
        id,
        kind,
        layer_id: None,
        label: None,
        tolerance: Some(tolerance),
    }
}

#[test]
fn calibration_from_pin_header_pitch() {
    let c = calib();
    assert!((c.microns_per_px - 25.4).abs() < 1e-9, "{}", c.microns_per_px);
    assert!((c.px_to_um(100.0) - 2540.0).abs() < 1e-9);
    assert!((c.px_to_um(1.0) - 25.4).abs() < 1e-9);
    assert!((c.um_to_px(2540.0) - 100.0).abs() < 1e-9);
    assert!((c.um_to_px(c.px_to_um(37.5)) - 37.5).abs() < 1e-9);
    assert!(c.is_valid());
    assert_eq!(c.note, None);

    // Diagonal calibration: 3-5-? distance between (0,0) and (30,40) = 50 px.
    let c2 = Calibration::calibrate_two_point([0.0, 0.0], [30.0, 40.0], 100.0).unwrap();
    assert!((c2.microns_per_px - 2.0).abs() < 1e-9);
    let c3 = c2.with_note("stage micrometer 100 µm");
    assert_eq!(c3.note.as_deref(), Some("stage micrometer 100 µm"));
}

#[test]
fn calibration_rejects_degenerate_inputs() {
    let err = Calibration::calibrate_two_point([5.0, 5.0], [5.0, 5.0], 1000.0).unwrap_err();
    assert!(matches!(err, MeasureError::InvalidGeometry(_)), "{err:?}");

    let err = Calibration::calibrate_two_point([0.0, 0.0], [10.0, 0.0], 0.0).unwrap_err();
    assert!(matches!(err, MeasureError::InvalidCalibration(_)), "{err:?}");
    let err = Calibration::calibrate_two_point([0.0, 0.0], [10.0, 0.0], -5.0).unwrap_err();
    assert!(matches!(err, MeasureError::InvalidCalibration(_)), "{err:?}");
    let err = Calibration::calibrate_two_point([0.0, 0.0], [10.0, 0.0], f64::NAN).unwrap_err();
    assert!(matches!(err, MeasureError::InvalidCalibration(_)), "{err:?}");

    assert!(Calibration::new(0.0, None).is_err());
    assert!(Calibration::new(-1.0, None).is_err());
    assert!(Calibration::new(f64::INFINITY, None).is_err());
    assert!(Calibration::new(1.0, None).is_ok());
}

#[test]
fn length_units_convert_and_format() {
    // 1 mm = 1000 µm, 1 mil = 25.4 µm, 1 inch = 25400 µm.
    assert_eq!(LengthUnit::Micrometers.microns_per_unit(), 1.0);
    assert_eq!(LengthUnit::Millimeters.microns_per_unit(), 1000.0);
    assert_eq!(LengthUnit::Mils.microns_per_unit(), 25.4);
    assert_eq!(LengthUnit::Inches.microns_per_unit(), 25400.0);

    assert_eq!(LengthUnit::Micrometers.to_um(2.5), 2.5);
    assert_eq!(LengthUnit::Millimeters.to_um(2.5), 2500.0);
    assert!((LengthUnit::Mils.to_um(100.0) - 2540.0).abs() < 1e-9);
    assert!((LengthUnit::Inches.to_um(1.0) - 25400.0).abs() < 1e-9);

    // Smart decimals: µm 1, mm 3, mil 2, inch 4.
    assert_eq!(LengthUnit::Micrometers.format(2540.0), "2540.0 µm");
    assert_eq!(LengthUnit::Millimeters.format(2540.0), "2.540 mm");
    assert_eq!(LengthUnit::Mils.format(2540.0), "100.00 mil");
    assert_eq!(LengthUnit::Inches.format(2540.0), "0.1000 in");
    assert_eq!(format_length(2540.0, LengthUnit::Millimeters), "2.540 mm");

    assert_eq!(LengthUnit::Millimeters.symbol(), "mm");
    assert_eq!(LengthUnit::Micrometers.symbol(), "µm");
    assert_eq!(LengthUnit::Mils.symbol(), "mil");
    assert_eq!(LengthUnit::Inches.symbol(), "in");
    assert_eq!(LengthUnit::Millimeters.decimals(), 3);
    assert_eq!(LengthUnit::Millimeters.format_value(1234.6), "1.235");

    assert_eq!(LengthUnit::ALL.len(), 4);
}

#[test]
fn distance_width_diameter_evaluate_in_all_units() {
    let c = calib();
    let p1 = [10.0, 20.0];
    let p2 = [110.0, 20.0]; // 100 px
    assert_eq!(distance_px(p1, p2), 100.0);

    for kind in [
        MeasurementKind::Distance { p1, p2 },
        MeasurementKind::Width { p1, p2 },
        MeasurementKind::Diameter { p1, p2 },
    ] {
        let m = measurement(1, kind);
        let ev = evaluate(&m, Some(&c));
        assert!(ev.valid);
        assert!(ev.calibrated);
        assert!((ev.value_native - 2540.0).abs() < 1e-9, "{ev:?}");
        assert_eq!(ev.value_display, "2.540 mm");
        assert_eq!(ev.unit, "mm");
        assert_eq!(ev.verdict, Verdict::Unset);

        let ev = evaluate_with_unit(&m, Some(&c), LengthUnit::Micrometers);
        assert_eq!(ev.value_display, "2540.0 µm");
        assert_eq!(ev.unit, "µm");

        let ev = evaluate_with_unit(&m, Some(&c), LengthUnit::Mils);
        assert_eq!(ev.value_display, "100.00 mil");

        let ev = evaluate_with_unit(&m, Some(&c), LengthUnit::Inches);
        assert_eq!(ev.value_display, "0.1000 in");
    }

    // Type names.
    assert_eq!(
        MeasurementKind::Distance { p1, p2 }.type_name(),
        "distance"
    );
    assert_eq!(MeasurementKind::Width { p1, p2 }.type_name(), "width");
    assert_eq!(
        MeasurementKind::Diameter { p1, p2 }.type_name(),
        "diameter"
    );
    assert_eq!(
        MeasurementKind::Angle {
            p1,
            vertex: p1,
            p2
        }
        .type_name(),
        "angle"
    );
    assert_eq!(MeasurementKind::Point { p: p1 }.type_name(), "point");
    assert_eq!(
        MeasurementKind::LineProfile { p1, p2 }.type_name(),
        "line_profile"
    );

    // 3-4-5 triangle: 5 px at 25.4 µm/px = 127 µm = 0.127 mm.
    let m = measurement(
        2,
        MeasurementKind::Distance {
            p1: [0.0, 0.0],
            p2: [3.0, 4.0],
        },
    );
    let ev = evaluate(&m, Some(&c));
    assert!((ev.value_native - 127.0).abs() < 1e-9);
    assert_eq!(ev.value_display, "0.127 mm");
}

#[test]
fn angle_measurement_90_45_180_and_uncalibrated() {
    assert!((angle_deg([1.0, 0.0], [0.0, 0.0], [0.0, 1.0]).unwrap() - 90.0).abs() < 1e-9);
    assert!((angle_deg([1.0, 0.0], [0.0, 0.0], [1.0, 1.0]).unwrap() - 45.0).abs() < 1e-9);
    assert!((angle_deg([-1.0, 0.0], [0.0, 0.0], [1.0, 0.0]).unwrap() - 180.0).abs() < 1e-9);
    assert!((angle_deg([1.0, 0.0], [0.0, 0.0], [2.0, 0.0]).unwrap()).abs() < 1e-9);
    // Arm direction does not matter (angle is unsigned): same 90 degrees.
    assert!((angle_deg([0.0, -1.0], [0.0, 0.0], [1.0, 0.0]).unwrap() - 90.0).abs() < 1e-9);
    // Degenerate arms.
    assert_eq!(angle_deg([0.0, 0.0], [0.0, 0.0], [1.0, 0.0]), None);
    assert_eq!(angle_deg([1.0, 0.0], [0.0, 0.0], [0.0, 0.0]), None);

    let m = measurement(
        1,
        MeasurementKind::Angle {
            p1: [10.0, 0.0],
            vertex: [0.0, 0.0],
            p2: [0.0, 10.0],
        },
    );
    // Works without calibration.
    let ev = evaluate(&m, None);
    assert!(ev.valid);
    assert!(!ev.calibrated);
    assert!((ev.value_native - 90.0).abs() < 1e-9);
    assert_eq!(ev.value_display, "90.0°");
    assert_eq!(ev.unit, "deg");
    assert_eq!(ev.verdict, Verdict::Unset);

    // With calibration the angle is unchanged.
    let ev = evaluate(&m, Some(&calib()));
    assert!(ev.calibrated);
    assert!((ev.value_native - 90.0).abs() < 1e-9);

    // Degenerate angle is invalid.
    let bad = measurement(
        2,
        MeasurementKind::Angle {
            p1: [0.0, 0.0],
            vertex: [0.0, 0.0],
            p2: [1.0, 0.0],
        },
    );
    let ev = evaluate(&bad, None);
    assert!(!ev.valid);
    assert_eq!(ev.value_display, "—");
    assert_eq!(ev.verdict, Verdict::Unset);
}

#[test]
fn tolerance_rules_evaluate_pass_fail_unset() {
    // PlusMinus boundaries are inclusive.
    let pm = Tolerance::PlusMinus {
        nominal: 2540.0,
        tol: 100.0,
    };
    assert_eq!(pm.evaluate(2540.0), Verdict::Pass);
    assert_eq!(pm.evaluate(2640.0), Verdict::Pass);
    assert_eq!(pm.evaluate(2440.0), Verdict::Pass);
    assert_eq!(pm.evaluate(2640.001), Verdict::Fail);
    assert_eq!(pm.evaluate(2439.999), Verdict::Fail);
    assert_eq!(pm.evaluate(f64::NAN), Verdict::Unset);

    let min = Tolerance::Min { min: 2500.0 };
    assert_eq!(min.evaluate(2500.0), Verdict::Pass);
    assert_eq!(min.evaluate(2600.0), Verdict::Pass);
    assert_eq!(min.evaluate(2499.9), Verdict::Fail);

    let max = Tolerance::Max { max: 2500.0 };
    assert_eq!(max.evaluate(2500.0), Verdict::Pass);
    assert_eq!(max.evaluate(2400.0), Verdict::Pass);
    assert_eq!(max.evaluate(2500.1), Verdict::Fail);

    assert_eq!(Tolerance::None.evaluate(1.0), Verdict::Unset);
    assert!(Tolerance::None.is_none());
    assert!(!pm.is_none());

    assert_eq!(Verdict::Pass.as_str(), "pass");
    assert_eq!(Verdict::Fail.as_str(), "fail");
    assert_eq!(Verdict::Unset.as_str(), "unset");
    assert!(Verdict::Pass.is_pass());
    assert!(Verdict::Fail.is_fail());

    // Describe / scale helpers.
    assert_eq!(Tolerance::None.describe("mm"), "");
    assert_eq!(pm.scaled(0.001).describe("mm"), "2.54 ±0.1 mm");
    assert_eq!(min.scaled(0.001).describe("mm"), "≥2.5 mm");
    assert_eq!(max.describe("µm"), "≤2500 µm");
}

#[test]
fn measurement_with_tolerance_uses_microns_for_lengths() {
    let c = calib();
    let p1 = [0.0, 0.0];
    let p2 = [100.3, 0.0]; // 2547.62 µm
    let kind = MeasurementKind::Width { p1, p2 };

    let m = measurement_with_tol(
        1,
        kind.clone(),
        Tolerance::PlusMinus {
            nominal: 2540.0,
            tol: 10.0,
        },
    );
    assert_eq!(evaluate(&m, Some(&c)).verdict, Verdict::Pass);

    let m = measurement_with_tol(
        2,
        kind.clone(),
        Tolerance::PlusMinus {
            nominal: 2540.0,
            tol: 5.0,
        },
    );
    assert_eq!(evaluate(&m, Some(&c)).verdict, Verdict::Fail);

    let m = measurement_with_tol(3, kind.clone(), Tolerance::Min { min: 2500.0 });
    assert_eq!(evaluate(&m, Some(&c)).verdict, Verdict::Pass);
    let m = measurement_with_tol(4, kind, Tolerance::Min { min: 2600.0 });
    assert_eq!(evaluate(&m, Some(&c)).verdict, Verdict::Fail);

    // Angle tolerance is in degrees.
    let angle = measurement_with_tol(
        5,
        MeasurementKind::Angle {
            p1: [1.0, 0.0],
            vertex: [0.0, 0.0],
            p2: [1.0, 1.0], // 45 deg
        },
        Tolerance::PlusMinus {
            nominal: 45.0,
            tol: 0.5,
        },
    );
    assert_eq!(evaluate(&angle, None).verdict, Verdict::Pass);
    let angle_fail = measurement_with_tol(
        6,
        MeasurementKind::Angle {
            p1: [1.0, 0.0],
            vertex: [0.0, 0.0],
            p2: [0.0, 1.0], // 90 deg
        },
        Tolerance::PlusMinus {
            nominal: 45.0,
            tol: 0.5,
        },
    );
    assert_eq!(evaluate(&angle_fail, None).verdict, Verdict::Fail);
}

#[test]
fn uncalibrated_lengths_report_pixels_and_no_verdict() {
    let m = measurement_with_tol(
        7,
        MeasurementKind::Distance {
            p1: [0.0, 0.0],
            p2: [3.0, 4.0],
        },
        Tolerance::PlusMinus {
            nominal: 5.0,
            tol: 0.5,
        },
    );
    let ev = evaluate(&m, None);
    assert!(ev.valid);
    assert!(!ev.calibrated);
    assert!((ev.value_native - 5.0).abs() < 1e-9);
    assert_eq!(ev.value_display, "5.00 px");
    assert_eq!(ev.unit, "px");
    // µm tolerance cannot be compared against pixels.
    assert_eq!(ev.verdict, Verdict::Unset);

    // An invalid calibration object is treated as uncalibrated.
    let bad = Calibration {
        microns_per_px: -2.0,
        note: None,
    };
    let ev = evaluate(&m, Some(&bad));
    assert!(!ev.calibrated);
    assert_eq!(ev.unit, "px");
}

#[test]
fn point_and_degenerate_measurements_are_invalid() {
    let pt = measurement(1, MeasurementKind::Point { p: [3.0, 4.0] });
    let ev = evaluate(&pt, Some(&calib()));
    assert!(!ev.valid);
    assert_eq!(ev.value_native, 0.0);
    assert_eq!(ev.value_display, "—");
    assert_eq!(ev.verdict, Verdict::Unset);
    assert_eq!(ev.unit, "");

    let zero = measurement(
        2,
        MeasurementKind::Distance {
            p1: [5.0, 5.0],
            p2: [5.0, 5.0],
        },
    );
    let ev = evaluate(&zero, Some(&calib()));
    assert!(!ev.valid);
    assert_eq!(ev.value_display, "—");
    let ev = evaluate(&zero, None);
    assert!(!ev.valid);
    assert_eq!(ev.unit, "px");

    // LineProfile is currently evaluated as a length.
    let profile = measurement(
        3,
        MeasurementKind::LineProfile {
            p1: [0.0, 0.0],
            p2: [10.0, 0.0],
        },
    );
    let ev = evaluate(&profile, Some(&calib()));
    assert!(ev.valid);
    assert!((ev.value_native - 254.0).abs() < 1e-9);
    assert_eq!(ev.value_display, "0.254 mm");

    // Primary points and endpoints helpers.
    assert_eq!(
        MeasurementKind::Width {
            p1: [0.0, 0.0],
            p2: [10.0, 20.0]
        }
        .primary_point(),
        Some([5.0, 10.0])
    );
    assert_eq!(
        MeasurementKind::Point { p: [3.0, 4.0] }.primary_point(),
        Some([3.0, 4.0])
    );
    assert_eq!(
        MeasurementKind::Angle {
            p1: [0.0, 0.0],
            vertex: [1.0, 2.0],
            p2: [3.0, 4.0]
        }
        .primary_point(),
        Some([1.0, 2.0])
    );
    assert_eq!(
        MeasurementKind::Angle {
            p1: [0.0, 0.0],
            vertex: [1.0, 2.0],
            p2: [3.0, 4.0]
        }
        .endpoints(),
        None
    );
    assert_eq!(
        MeasurementKind::Point { p: [3.0, 4.0] }.endpoints(),
        None
    );
    assert_eq!(
        MeasurementKind::Distance {
            p1: [0.0, 0.0],
            p2: [1.0, 2.0]
        }
        .endpoints(),
        Some(([0.0, 0.0], [1.0, 2.0]))
    );
    assert!(MeasurementKind::Distance {
        p1: [0.0, 0.0],
        p2: [1.0, 2.0]
    }
    .is_length());
    assert!(MeasurementKind::Angle {
        p1: [0.0, 0.0],
        vertex: [1.0, 2.0],
        p2: [3.0, 4.0]
    }
    .is_angle());
}

#[test]
fn document_add_remove_and_evaluate() {
    let mut doc = MeasurementDocument::new();
    assert!(doc.is_empty());
    assert_eq!(doc.default_unit, LengthUnit::Millimeters);
    assert_eq!(doc.calibration, None);
    assert_eq!(doc.next_id, 1);

    let a = doc.add_distance([0.0, 0.0], [100.0, 0.0]);
    let b = doc.add_width([0.0, 0.0], [50.0, 0.0]);
    let c = doc.add_diameter([0.0, 0.0], [20.0, 0.0]);
    let d = doc.add_angle([1.0, 0.0], [0.0, 0.0], [0.0, 1.0]);
    let e = doc.add_point([5.0, 5.0]);
    assert_eq!((a, b, c, d, e), (1, 2, 3, 4, 5));
    assert_eq!(doc.len(), 5);
    assert_eq!(doc.next_id, 6);
    assert_eq!(doc.iter().count(), 5);

    doc.set_calibration(Some(calib()));
    doc.default_unit = LengthUnit::Micrometers;

    let ev = doc.evaluate_one(a).unwrap();
    assert_eq!(ev.value_display, "2540.0 µm");
    assert!(doc.evaluate_one(999).is_none());

    let all = doc.evaluate_all();
    assert_eq!(all.len(), 5);
    assert_eq!(all[1].value_display, "1270.0 µm");
    assert_eq!(all[2].value_display, "508.0 µm");
    assert_eq!(all[3].value_display, "90.0°");
    assert!(!all[4].valid);

    // Mutable access to edit labels/tolerances.
    doc.get_mut(b).unwrap().label = Some("3V3 to GND".to_string());
    doc.get_mut(b).unwrap().tolerance = Some(Tolerance::Min { min: 1000.0 });
    assert_eq!(doc.get(b).unwrap().label.as_deref(), Some("3V3 to GND"));
    let ev = doc.evaluate_one(b).unwrap();
    assert_eq!(ev.verdict, Verdict::Pass);

    assert!(doc.remove(c));
    assert!(!doc.remove(c));
    assert_eq!(doc.len(), 4);
    assert!(doc.get(c).is_none());

    // add_with stores metadata.
    let f = doc.add_with(
        MeasurementKind::Width {
            p1: [0.0, 0.0],
            p2: [10.0, 0.0],
        },
        Some(42),
        Some("gap".to_string()),
        Some(Tolerance::Max { max: 300.0 }),
    );
    let m = doc.get(f).unwrap();
    assert_eq!(m.layer_id, Some(42));
    assert_eq!(m.label.as_deref(), Some("gap"));
    assert_eq!(m.tolerance, Some(Tolerance::Max { max: 300.0 }));
    assert_eq!(doc.evaluate(m).verdict, Verdict::Pass);
}

#[test]
fn json_roundtrip_preserves_document_and_tolerance() {
    let mut doc = MeasurementDocument::with_calibration(calib());
    doc.default_unit = LengthUnit::Mils;
    doc.add_with(
        MeasurementKind::Width {
            p1: [0.0, 0.0],
            p2: [100.0, 0.0],
        },
        Some(7),
        Some("trace".to_string()),
        Some(Tolerance::PlusMinus {
            nominal: 2540.0,
            tol: 100.0,
        }),
    );
    doc.add_angle([1.0, 0.0], [0.0, 0.0], [0.0, 1.0]);
    doc.add_point([2.0, 3.0]);
    let profile_id = doc.add(MeasurementKind::LineProfile {
        p1: [0.0, 0.0],
        p2: [1.0, 1.0],
    });
    doc.get_mut(profile_id).unwrap().tolerance = Some(Tolerance::None);

    let json = doc.to_json_pretty().unwrap();
    assert!(json.contains("\"width\""));
    assert!(json.contains("\"plus_minus\""));
    let restored = MeasurementDocument::from_json(&json).unwrap();
    assert_eq!(restored, doc);
    assert_eq!(restored.default_unit, LengthUnit::Mils);
    assert_eq!(restored.calibration.as_ref().unwrap().microns_per_px, 25.4);
    assert_eq!(restored.evaluate_all(), doc.evaluate_all());

    let compact = doc.to_json().unwrap();
    assert_eq!(MeasurementDocument::from_json(&compact).unwrap(), doc);

    // Defaults for omitted optional fields.
    let minimal =
        r#"{"measurements":[{"id":1,"kind":{"type":"point","p":[1,2]}}]}"#;
    let parsed = MeasurementDocument::from_json(minimal).unwrap();
    assert_eq!(parsed.default_unit, LengthUnit::Millimeters);
    assert!(parsed.calibration.is_none());
    assert_eq!(parsed.next_id, 1);
    assert_eq!(parsed.measurements[0].layer_id, None);
    assert_eq!(parsed.measurements[0].tolerance, None);

    // Tolerance::None is represented explicitly as {"type":"none"}.
    let none_json = serde_json::to_string(&Tolerance::None).unwrap();
    assert_eq!(none_json, r#"{"type":"none"}"#);
    let parsed: Tolerance = serde_json::from_str(&none_json).unwrap();
    assert_eq!(parsed, Tolerance::None);
}

#[test]
fn csv_export_contains_values_units_verdicts_and_tolerances() {
    let mut doc = MeasurementDocument::with_calibration(calib());
    doc.add_with(
        MeasurementKind::Width {
            p1: [0.0, 0.0],
            p2: [100.0, 0.0],
        },
        None,
        Some("Trace, 1".to_string()),
        Some(Tolerance::PlusMinus {
            nominal: 2540.0,
            tol: 100.0,
        }),
    );
    doc.add_with(
        MeasurementKind::Distance {
            p1: [0.0, 0.0],
            p2: [50.0, 0.0],
        },
        None,
        None,
        Some(Tolerance::Min { min: 2000.0 }),
    );
    doc.add_with(
        MeasurementKind::Angle {
            p1: [1.0, 0.0],
            vertex: [0.0, 0.0],
            p2: [0.0, 1.0],
        },
        None,
        None,
        Some(Tolerance::PlusMinus {
            nominal: 90.0,
            tol: 0.5,
        }),
    );
    doc.add_point([1.0, 1.0]);

    let csv = doc.csv();
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(
        lines[0],
        "id,type,label,value,unit,verdict,tolerance"
    );
    assert_eq!(lines.len(), 5, "{csv}");
    assert_eq!(
        lines[1],
        "1,width,\"Trace, 1\",2.54,mm,pass,2.54 ±0.1 mm"
    );
    assert_eq!(lines[2], "2,distance,,1.27,mm,fail,≥2 mm");
    assert_eq!(lines[3], "3,angle,,90,deg,pass,90 ±0.5 deg");
    assert_eq!(lines[4], "4,point,,,,unset,");
    assert_eq!(doc.export_csv(), csv);

    // Uncalibrated document: values in px, verdict unset, tolerance in µm.
    let mut raw = MeasurementDocument::new();
    raw.add_with(
        MeasurementKind::Distance {
            p1: [0.0, 0.0],
            p2: [3.0, 4.0],
        },
        None,
        None,
        Some(Tolerance::PlusMinus {
            nominal: 5.0,
            tol: 0.5,
        }),
    );
    let csv = raw.csv();
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines[1], "1,distance,,5,px,unset,5 ±0.5 µm", "{csv}");

    // Custom default unit (µm) converts values and tolerances.
    let mut um_doc = MeasurementDocument::with_calibration(calib());
    um_doc.default_unit = LengthUnit::Micrometers;
    um_doc.add_with(
        MeasurementKind::Diameter {
            p1: [0.0, 0.0],
            p2: [10.0, 0.0],
        },
        None,
        None,
        Some(Tolerance::Max { max: 300.0 }),
    );
    let csv = um_doc.csv();
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines[1], "1,diameter,,254,µm,pass,≤300 µm", "{csv}");

    // Label escaping.
    let mut esc = MeasurementDocument::new();
    esc.add_with(
        MeasurementKind::Point { p: [0.0, 0.0] },
        None,
        Some("a \"b\", c".to_string()),
        None,
    );
    assert!(esc.csv().contains("1,point,\"a \"\"b\"\", c\",,,unset,"));
}

#[test]
fn json_schema_uses_snake_case_tags() {
    let kind = MeasurementKind::Angle {
        p1: [1.0, 0.0],
        vertex: [0.0, 0.0],
        p2: [0.0, 1.0],
    };
    let json = serde_json::to_value(&kind).unwrap();
    assert_eq!(json["type"], "angle");
    assert_eq!(json["vertex"][0], 0.0);

    let tol = Tolerance::PlusMinus {
        nominal: 1.0,
        tol: 0.1,
    };
    let json = serde_json::to_value(tol).unwrap();
    assert_eq!(json["type"], "plus_minus");
    assert_eq!(json["nominal"], 1.0);

    let verdict = serde_json::to_string(&Verdict::Pass).unwrap();
    assert_eq!(verdict, "\"pass\"");
    let unit = serde_json::to_string(&LengthUnit::Inches).unwrap();
    assert_eq!(unit, "\"inches\"");
}
