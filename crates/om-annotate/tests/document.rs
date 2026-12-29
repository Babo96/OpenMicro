use om_annotate::{
    palette, AnnotationDocument, AnnotationKind, MAX_UNDO,
};

fn doc_with_layer() -> AnnotationDocument {
    let mut doc = AnnotationDocument::new();
    doc.add_layer("Net: 3V3", palette::MARKER_YELLOW);
    doc
}

#[test]
fn empty_document_is_empty() {
    let doc = AnnotationDocument::new();
    assert!(doc.layers.is_empty());
    assert_eq!(doc.active_layer_id, None);
    assert_eq!(doc.next_badge, 1);
    assert!(!doc.can_undo());
    assert!(!doc.can_redo());
    assert_eq!(doc.annotations().count(), 0);
    assert_eq!(doc.marking_log_csv(), "index,type,badge,text,layer,x,y\n");
}

#[test]
fn auto_badge_increments_and_can_be_reset() {
    let mut doc = doc_with_layer();
    let a = doc.add_callout([10.0, 20.0], "U3", [8.0, -12.0]);
    let b = doc.add_callout([30.0, 40.0], "C14", [8.0, -12.0]);
    let c = doc.add_callout([50.0, 60.0], "R4", [8.0, -12.0]);
    assert_eq!(doc.annotation(a).unwrap().badge, Some(1));
    assert_eq!(doc.annotation(b).unwrap().badge, Some(2));
    assert_eq!(doc.annotation(c).unwrap().badge, Some(3));
    assert_eq!(doc.next_badge, 4);

    // Same ink as its layer and default stroke width.
    let ann = doc.annotation(a).unwrap();
    assert_eq!(ann.color, palette::MARKER_YELLOW);
    assert_eq!(ann.stroke_width, om_annotate::DEFAULT_STROKE_WIDTH);
    assert_eq!(ann.text.as_deref(), Some("U3"));
    assert_eq!(ann.layer_id, doc.layers[0].id);
    assert_eq!(
        ann.kind,
        AnnotationKind::Callout {
            anchor: [10.0, 20.0],
            label_offset: [8.0, -12.0]
        }
    );

    // Reset restarts numbering.
    doc.reset_badges();
    assert_eq!(doc.next_badge, 1);
    let d = doc.add_callout([0.0, 0.0], "next", [0.0, 0.0]);
    assert_eq!(doc.annotation(d).unwrap().badge, Some(1));

    // Explicit counter.
    doc.set_next_badge(10);
    let e = doc.add_callout([0.0, 0.0], "ten", [0.0, 0.0]);
    assert_eq!(doc.annotation(e).unwrap().badge, Some(10));
    assert_eq!(doc.next_badge, 11);

    // Counters are independent across layers (document-scoped).
    doc.add_layer("Pins U3", palette::SKY);
    let f = doc.add_callout([1.0, 1.0], "pin", [0.0, 0.0]);
    assert_eq!(doc.annotation(f).unwrap().badge, Some(11));
}

#[test]
fn unnumbered_callouts_omit_badge_and_do_not_increment() {
    let mut doc = doc_with_layer();
    let a = doc.add_callout_numbered([1.0, 2.0], "no number", [0.0, 0.0], false);
    assert_eq!(doc.annotation(a).unwrap().badge, None);
    assert_eq!(doc.next_badge, 1);
    assert!(!doc.annotation(a).unwrap().has_badge());

    // Next numbered callout still gets badge 1.
    let b = doc.add_callout_numbered([3.0, 4.0], "one", [0.0, 0.0], true);
    assert_eq!(doc.annotation(b).unwrap().badge, Some(1));

    // Explicit badge (including None) does not advance the counter.
    let c = doc.add_callout_with_badge([5.0, 6.0], "seven", [0.0, 0.0], Some(7));
    assert_eq!(doc.annotation(c).unwrap().badge, Some(7));
    assert_eq!(doc.next_badge, 2);
    let d = doc.add_callout_with_badge([5.0, 6.0], "blank", [0.0, 0.0], None);
    assert_eq!(doc.annotation(d).unwrap().badge, None);

    // Updating a badge (e.g. from the inspector) is undoable.
    assert!(doc.update_annotation_badge(a, Some(42)));
    assert_eq!(doc.annotation(a).unwrap().badge, Some(42));
    assert!(doc.undo());
    assert_eq!(doc.annotation(a).unwrap().badge, None);
}

#[test]
fn adding_without_layer_auto_creates_markings_layer() {
    let mut doc = AnnotationDocument::new();
    let id = doc.add_pin([5.0, 6.0]);
    assert_eq!(doc.layers.len(), 1);
    assert_eq!(doc.layers[0].name, "Markings 1");
    assert!(doc.layers[0].visible);
    assert!(!doc.layers[0].locked);
    assert_eq!(doc.layers[0].color, palette::SILKSCREEN);
    assert_eq!(doc.active_layer_id, Some(doc.layers[0].id));
    assert_eq!(doc.layer_annotations(doc.layers[0].id).unwrap().len(), 1);

    // A second document-level layer is auto-named "Markings 2".
    let mut doc2 = AnnotationDocument::new();
    doc2.add_text([0.0, 0.0], "note");
    doc2.remove_layer(doc2.layers[0].id);
    doc2.add_text([0.0, 0.0], "note 2");
    assert_eq!(doc2.layers.len(), 1);
    assert_eq!(doc2.layers[0].name, "Markings 1");
    let _ = id;

    // Auto layer creation is part of the same undo step as the annotation.
    let mut doc3 = AnnotationDocument::new();
    doc3.add_pin([1.0, 1.0]);
    assert!(doc3.undo());
    assert!(doc3.layers.is_empty());
    assert_eq!(doc3.next_id, 1);
    assert_eq!(doc3.next_layer_id, 1);
}

#[test]
fn undo_redo_restores_document_states() {
    let mut doc = doc_with_layer();
    let layer_id = doc.layers[0].id;

    // Undo the layer creation itself.
    assert!(doc.undo());
    assert!(doc.layers.is_empty());
    assert!(!doc.can_undo());
    assert!(doc.can_redo());

    // Redo brings the layer back, undo returns to empty.
    assert!(doc.redo());
    assert_eq!(doc.layers.len(), 1);
    assert_eq!(doc.active_layer_id, Some(layer_id));

    let a = doc.add_callout([1.0, 1.0], "A", [0.0, 0.0]);
    let b = doc.add_callout([2.0, 2.0], "B", [0.0, 0.0]);
    assert_eq!(doc.annotation_count(), 2);
    assert_eq!(doc.annotation(a).unwrap().badge, Some(1));
    assert_eq!(doc.annotation(b).unwrap().badge, Some(2));

    // Undo twice removes both callouts and rewinds the badge counter.
    assert!(doc.undo());
    assert_eq!(doc.annotation_count(), 1);
    assert!(doc.annotation(b).is_none());
    assert_eq!(doc.next_badge, 2);
    assert!(doc.undo());
    assert_eq!(doc.annotation_count(), 0);
    assert_eq!(doc.next_badge, 1);
    assert_eq!(doc.next_id, 1);

    // Redo restores both with the same ids/badges.
    assert!(doc.redo());
    assert_eq!(doc.annotation_count(), 1);
    assert_eq!(doc.annotation(a).unwrap().badge, Some(1));
    assert!(doc.redo());
    assert_eq!(doc.annotation(b).unwrap().badge, Some(2));
    assert_eq!(doc.annotation_count(), 2);

    // A new mutation clears the redo stack.
    let c = doc.add_text([3.0, 3.0], "C");
    assert!(!doc.can_redo());
    assert!(!doc.redo());
    assert_eq!(doc.annotation(c).unwrap().badge, None);
}

#[test]
fn undo_redo_for_remove_update_and_layers() {
    let mut doc = doc_with_layer();
    let a = doc.add_pin([10.0, 10.0]);
    assert!(doc.update_annotation_text(a, "cold joint"));
    assert_eq!(doc.annotation(a).unwrap().text.as_deref(), Some("cold joint"));
    assert!(doc.undo());
    assert_eq!(doc.annotation(a).unwrap().text, None);
    assert!(doc.redo());
    assert_eq!(doc.annotation(a).unwrap().text.as_deref(), Some("cold joint"));

    assert!(doc.update_annotation_style(a, Some(palette::CORAL), Some(4.0)));
    assert_eq!(doc.annotation(a).unwrap().color, palette::CORAL);
    assert_eq!(doc.annotation(a).unwrap().stroke_width, 4.0);
    // Invalid widths are ignored.
    assert!(doc.update_annotation_style(a, None, Some(-1.0)));
    assert_eq!(doc.annotation(a).unwrap().stroke_width, 4.0);
    assert!(doc.undo());
    assert_eq!(doc.annotation(a).unwrap().color, palette::MARKER_YELLOW);
    assert_eq!(doc.annotation(a).unwrap().stroke_width, 2.5);

    assert!(doc.remove_annotation(a));
    assert!(doc.annotation(a).is_none());
    assert!(!doc.remove_annotation(a));
    assert!(doc.undo());
    assert_eq!(doc.annotation(a).unwrap().id, a);

    // Layer operations return false for unknown ids and are undoable otherwise.
    assert!(!doc.remove_layer(999));
    assert!(!doc.set_layer_visible(999, false));
    assert!(!doc.set_layer_locked(999, true));
    assert!(!doc.set_active_layer(999));
    let layer_id = doc.layers[0].id;
    assert!(doc.rename_layer(layer_id, "Note: cold joint"));
    assert_eq!(doc.layers[0].name, "Note: cold joint");
    assert!(doc.set_layer_color(layer_id, palette::MINT));
    assert_eq!(doc.layers[0].color, palette::MINT);
    assert!(doc.undo());
    assert!(doc.undo());
    assert_eq!(doc.layers[0].name, "Net: 3V3");
    assert_eq!(doc.layers[0].color, palette::MARKER_YELLOW);

    // Removing the active layer selects the remaining last layer.
    let second = doc.add_layer("Pins U3", palette::SKY);
    assert_eq!(doc.active_layer_id, Some(second));
    assert!(doc.remove_layer(second));
    assert_eq!(doc.active_layer_id, Some(layer_id));
    assert!(doc.undo());
    assert_eq!(doc.active_layer_id, Some(second));
}

#[test]
fn undo_history_is_capped() {
    let mut doc = doc_with_layer();
    for i in 0..(MAX_UNDO + 25) {
        doc.add_pin([i as f32, 0.0]);
    }
    assert_eq!(doc.undo_depth(), MAX_UNDO);
    let mut undo_count = 0;
    while doc.undo() {
        undo_count += 1;
    }
    assert_eq!(undo_count, MAX_UNDO);
    // The layer creation was pushed out of the history, so the layer remains.
    assert_eq!(doc.layers.len(), 1);
}

#[test]
fn layer_visibility_and_locking() {
    let mut doc = doc_with_layer();
    let layer_a = doc.layers[0].id;
    let a = doc.add_pin([1.0, 1.0]);

    let layer_b = doc.add_layer("Notes", palette::MINT);
    let b = doc.add_text([2.0, 2.0], "visible?");
    assert_eq!(doc.active_layer_id, Some(layer_b));
    assert_eq!(doc.annotations().count(), 2);
    assert_eq!(doc.visible_annotations().count(), 2);

    assert!(doc.set_layer_visible(layer_a, false));
    assert!(!doc.layer(layer_a).unwrap().visible);
    assert_eq!(doc.annotations().count(), 2);
    assert_eq!(doc.visible_annotations().count(), 1);
    assert_eq!(doc.visible_annotations().next().unwrap().id, b);
    assert!(doc.annotation(a).is_some());

    assert!(doc.set_layer_visible(layer_a, true));
    assert_eq!(doc.visible_annotations().count(), 2);

    assert!(doc.set_layer_locked(layer_b, true));
    assert!(doc.layer(layer_b).unwrap().locked);
    // Advisory lock does not prevent edits in the model.
    assert!(doc.update_annotation_text(b, "edited"));
    assert!(doc.undo());
    assert!(doc.set_layer_locked(layer_b, false));
    assert!(!doc.layer(layer_b).unwrap().locked);
}

#[test]
fn set_active_layer_routes_new_annotations() {
    let mut doc = doc_with_layer();
    let first = doc.layers[0].id;
    let second = doc.add_layer("Pins U3", palette::SKY);
    let a = doc.add_pin([5.0, 5.0]);
    assert_eq!(doc.annotation(a).unwrap().layer_id, second);
    assert!(doc.set_active_layer(first));
    let b = doc.add_arrow([0.0, 0.0], [10.0, 10.0]);
    assert_eq!(doc.annotation(b).unwrap().layer_id, first);
    assert_eq!(doc.layer_annotations(first).unwrap().len(), 1);
    assert_eq!(doc.layer_annotations(second).unwrap().len(), 1);
    assert!(doc.layer_annotations(999).is_none());
    // Changing active layer is not undoable.
    assert!(doc.undo());
    assert_eq!(doc.active_layer_id, Some(first));
}

#[test]
fn all_annotation_kinds_and_centroids() {
    let mut doc = doc_with_layer();
    let callout = doc.add_callout([10.0, 20.0], "U3", [16.0, -16.0]);
    let text = doc.add_text([30.0, 40.0], "cold joint");
    let rect = doc.add_highlight_rect([0.0, 0.0, 100.0, 50.0]);
    let ellipse = doc.add_highlight_ellipse([50.0, 25.0], [20.0, 10.0]);
    let arrow = doc.add_arrow([0.0, 0.0], [10.0, 10.0]);
    let pin = doc.add_pin([7.0, 8.0]);
    let trace = doc.add_trace(vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]);

    assert_eq!(doc.annotation(callout).unwrap().centroid(), Some([10.0, 20.0]));
    assert_eq!(doc.annotation(text).unwrap().centroid(), Some([30.0, 40.0]));
    assert_eq!(doc.annotation(rect).unwrap().centroid(), Some([50.0, 25.0]));
    assert_eq!(doc.annotation(ellipse).unwrap().centroid(), Some([50.0, 25.0]));
    assert_eq!(doc.annotation(arrow).unwrap().centroid(), Some([5.0, 5.0]));
    assert_eq!(doc.annotation(pin).unwrap().centroid(), Some([7.0, 8.0]));
    let t = doc.annotation(trace).unwrap().centroid().unwrap();
    assert!((t[0] - 20.0 / 3.0).abs() < 1e-4 && (t[1] - 10.0 / 3.0).abs() < 1e-4);

    assert_eq!(doc.annotation(callout).unwrap().type_name(), "callout");
    assert_eq!(doc.annotation(text).unwrap().type_name(), "text");
    assert_eq!(doc.annotation(rect).unwrap().type_name(), "highlight_rect");
    assert_eq!(doc.annotation(ellipse).unwrap().type_name(), "highlight_ellipse");
    assert_eq!(doc.annotation(arrow).unwrap().type_name(), "arrow");
    assert_eq!(doc.annotation(pin).unwrap().type_name(), "pin");
    assert_eq!(doc.annotation(trace).unwrap().type_name(), "trace");
    assert_eq!(doc.annotation_count(), 7);

    // Empty trace has no centroid.
    let empty = doc.add_trace(Vec::new());
    assert_eq!(doc.annotation(empty).unwrap().centroid(), None);

    // Generic add_annotation accepts a prebuilt kind.
    let generic = doc.add_annotation(AnnotationKind::Pin { pos: [1.0, 2.0] });
    assert_eq!(doc.annotation(generic).unwrap().type_name(), "pin");
    assert_eq!(doc.annotation(generic).unwrap().badge, None);
}

#[test]
fn json_roundtrip_preserves_document() {
    let mut doc = AnnotationDocument::new();
    let layer_a = doc.add_layer("Net: 3V3", palette::MARKER_YELLOW);
    doc.add_callout([10.0, 20.0], "U3, \"main\" MCU", [16.0, -16.0]);
    doc.add_callout_numbered([30.0, 40.0], "unnumbered", [0.0, 0.0], false);
    doc.add_highlight_rect([1.0, 2.0, 3.0, 4.0]);
    doc.add_highlight_ellipse([5.0, 6.0], [7.0, 8.0]);
    doc.add_arrow([0.0, 0.0], [9.0, 9.0]);
    doc.add_pin([11.0, 12.0]);
    doc.add_trace(vec![[0.0, 0.0], [1.0, 2.0]]);
    let layer_b = doc.add_layer("Note: cold joint", palette::CORAL);
    doc.add_text([50.0, 60.0], "reflow");
    doc.set_layer_visible(layer_a, false);
    doc.set_layer_locked(layer_b, true);
    doc.set_next_badge(12);

    let json = doc.to_json_pretty().unwrap();
    assert!(json.contains("\"callout\""));
    assert!(json.contains("\"highlight_ellipse\""));
    let restored = AnnotationDocument::from_json(&json).unwrap();
    assert_eq!(restored, doc);
    assert_eq!(restored.layers.len(), 2);
    assert_eq!(restored.next_badge, 12);
    assert!(!restored.can_undo());
    assert!(!restored.can_redo());
    assert!(!restored.layer(layer_a).unwrap().visible);
    assert!(restored.layer(layer_b).unwrap().locked);
    assert_eq!(restored.active_layer_id, Some(layer_b));

    // Compact form round-trips too.
    let compact = doc.to_json().unwrap();
    assert_eq!(AnnotationDocument::from_json(&compact).unwrap(), doc);

    // Missing optional fields fall back to sensible defaults.
    let minimal = r#"{"layers":[{"id":1,"name":"L","annotations":[{"id":1,"kind":{"type":"pin","pos":[1,2]},"color":[1,2,3],"stroke_width":2.5,"layer_id":1}]}]}"#;
    let parsed = AnnotationDocument::from_json(minimal).unwrap();
    assert!(parsed.layers[0].visible);
    assert!(!parsed.layers[0].locked);
    assert_eq!(parsed.layers[0].annotations[0].text, None);
    assert_eq!(parsed.layers[0].annotations[0].badge, None);
    assert_eq!(parsed.next_badge, 1);
}

#[test]
fn marking_log_csv_contains_rows_and_escapes() {
    let mut doc = doc_with_layer();
    doc.add_callout([10.0, 20.0], "U3", [16.0, -16.0]);
    doc.add_callout_numbered([30.5, 40.25], "C14, \"decoupling\"", [0.0, 0.0], false);
    doc.add_pin([7.0, 8.0]);
    doc.add_highlight_rect([0.0, 0.0, 100.0, 50.0]);
    let layer_b = doc.add_layer("Note: cold, joint", palette::CORAL);
    doc.add_text([1.5, 2.5], "line1\nline2");

    let csv = doc.marking_log_csv();
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines[0], "index,type,badge,text,layer,x,y");
    // 5 annotations + header (the quoted newline in text spans two physical lines,
    // so count by rows starting with a digit).
    assert_eq!(csv.matches("\n").count(), 7);
    assert!(csv.contains("1,callout,1,U3,Net: 3V3,10.00,20.00\n"), "{csv}");
    assert!(
        csv.contains("2,callout,,\"C14, \"\"decoupling\"\"\",Net: 3V3,30.50,40.25\n"),
        "{csv}"
    );
    assert!(csv.contains("3,pin,,,Net: 3V3,7.00,8.00\n"), "{csv}");
    assert!(
        csv.contains("4,highlight_rect,,,Net: 3V3,50.00,25.00\n"),
        "{csv}"
    );
    assert!(
        csv.contains("5,text,,\"line1\nline2\",\"Note: cold, joint\",1.50,2.50\n"),
        "{csv}"
    );
    // Layer B is active but the rows stay grouped by layer order.
    assert_eq!(doc.annotation_count(), 5);
    let _ = layer_b;
}

#[test]
fn csv_escapes_commas_and_quotes_in_layer_names() {
    let mut doc = AnnotationDocument::new();
    doc.add_layer("Note: \"hot\", joint", palette::MINT);
    doc.add_text([1.0, 2.0], "ok");
    let csv = doc.marking_log_csv();
    assert!(
        csv.contains("1,text,,ok,\"Note: \"\"hot\"\", joint\",1.00,2.00\n"),
        "{csv}"
    );
}

#[test]
fn serde_json_is_reimportable_after_reopen_and_continues_numbering() {
    let mut doc = doc_with_layer();
    doc.add_callout([0.0, 0.0], "first", [0.0, 0.0]);
    let json = doc.to_json().unwrap();
    let mut reopened = AnnotationDocument::from_json(&json).unwrap();
    let second = reopened.add_callout([1.0, 1.0], "second", [0.0, 0.0]);
    assert_eq!(reopened.annotation(second).unwrap().badge, Some(2));
}

#[test]
fn add_trace_with_color_is_one_undo_and_keeps_layer_ink() {
    let mut doc = doc_with_layer();
    let layer_ink = doc.layer(doc.active_layer_id.unwrap()).unwrap().color;
    let depth = doc.undo_depth();
    let id = doc.add_trace_with_color(vec![[0.0, 0.0], [10.0, 0.0]], palette::CORAL);
    assert_eq!(doc.undo_depth(), depth + 1, "single snapshot");
    let ann = doc.annotation(id).unwrap();
    assert_eq!(ann.color, palette::CORAL);
    assert_eq!(doc.layer(doc.active_layer_id.unwrap()).unwrap().color, layer_ink);
    assert!(matches!(&ann.kind, AnnotationKind::Trace { points } if points.len() == 2));
    // Serialization keeps the explicit colour and points.
    let back = AnnotationDocument::from_json(&doc.to_json().unwrap()).unwrap();
    let ann = back.annotation(id).unwrap();
    assert_eq!(ann.color, palette::CORAL);
    assert!(matches!(&ann.kind, AnnotationKind::Trace { points } if points[1] == [10.0, 0.0]));
    // A single undo removes the whole trace.
    assert!(doc.undo());
    assert!(doc.annotation(id).is_none());
    assert_eq!(doc.undo_depth(), depth);
}

#[test]
fn checkpoint_and_live_updates_form_one_undo_redo_step() {
    let mut doc = doc_with_layer();
    let original = vec![[0.0, 0.0], [10.0, 0.0], [20.0, 0.0]];
    let id = doc.add_trace(original.clone());
    let callout = doc.add_callout([5.0, 5.0], "x", [1.0, 1.0]);
    let depth = doc.undo_depth();

    // Starting a drag pushes exactly one snapshot.
    doc.checkpoint();
    assert_eq!(doc.undo_depth(), depth + 1);

    // Multiple live updates mutate the points without touching undo/redo.
    let mut moved = original.clone();
    for step in 1..=4 {
        moved[1] = [10.0, step as f32 * 2.0];
        assert!(doc.update_trace_points_live(id, moved.clone()));
        assert_eq!(doc.undo_depth(), depth + 1, "live update pushed undo");
    }
    // Identical points are a no-op; non-traces are rejected.
    assert!(!doc.update_trace_points_live(id, moved.clone()));
    assert_eq!(doc.undo_depth(), depth + 1);
    assert!(!doc.update_trace_points_live(callout, vec![[0.0, 0.0], [1.0, 1.0]]));
    assert!(!doc.update_trace_points_live(9999, vec![[0.0, 0.0], [1.0, 0.0]]));
    match &doc.annotation(id).unwrap().kind {
        AnnotationKind::Trace { points } => assert_eq!(points, &moved),
        other => panic!("unexpected {other:?}"),
    }

    // One undo restores the pre-drag points, one redo restores the final drag.
    assert!(doc.undo());
    match &doc.annotation(id).unwrap().kind {
        AnnotationKind::Trace { points } => assert_eq!(points, &original),
        other => panic!("unexpected {other:?}"),
    }
    assert!(doc.redo());
    match &doc.annotation(id).unwrap().kind {
        AnnotationKind::Trace { points } => assert_eq!(points, &moved),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn live_trace_update_does_not_clear_redo_stack() {
    let mut doc = doc_with_layer();
    let id = doc.add_trace(vec![[0.0, 0.0], [10.0, 0.0]]);
    assert!(doc.update_trace_points(id, vec![[0.0, 0.0], [10.0, 10.0]]));
    assert!(doc.undo());
    assert!(doc.can_redo());
    // A live update (not preceded by checkpoint) leaves redo intact.
    assert!(doc.update_trace_points_live(id, vec![[0.0, 0.0], [5.0, 5.0]]));
    assert!(doc.can_redo());
    // Checkpoint DOES clear redo (it starts a new undoable edit).
    doc.checkpoint();
    assert!(!doc.can_redo());
}

#[test]
fn update_trace_points_is_single_undo_and_rejects_non_traces_or_noops() {
    let mut doc = doc_with_layer();
    let id = doc.add_trace(vec![[0.0, 0.0], [10.0, 0.0]]);
    let callout = doc.add_callout([5.0, 5.0], "x", [1.0, 1.0]);
    let depth = doc.undo_depth();
    // Extending is one snapshot.
    assert!(doc.update_trace_points(id, vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]));
    assert_eq!(doc.undo_depth(), depth + 1);
    match &doc.annotation(id).unwrap().kind {
        AnnotationKind::Trace { points } => assert_eq!(points.len(), 3),
        other => panic!("unexpected {other:?}"),
    }
    // Identical points are a no-op (no snapshot, false).
    assert!(!doc.update_trace_points(id, vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]));
    assert_eq!(doc.undo_depth(), depth + 1);
    // Non-trace ids and missing ids are rejected.
    assert!(!doc.update_trace_points(callout, vec![[0.0, 0.0], [1.0, 1.0]]));
    assert!(!doc.update_trace_points(9999, vec![[0.0, 0.0], [1.0, 0.0]]));
    assert_eq!(doc.undo_depth(), depth + 1);
    // One undo restores the original points.
    assert!(doc.undo());
    match &doc.annotation(id).unwrap().kind {
        AnnotationKind::Trace { points } => assert_eq!(points, &vec![[0.0, 0.0], [10.0, 0.0]]),
        other => panic!("unexpected {other:?}"),
    }
}
