// SPDX-License-Identifier: GPL-3.0-or-later
//! Custom units (code 11): metres per unit and a name, set as one Undo step, scaled
//! physically, written into the `.3dm` unit fields on save and read back on open
//! (narwhal3d model.py `set_unit_system`, `write_unit_fields`, `_adopt_unit_fields`).
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::display::DisplayGeometry;
use narwhal_host_document::testing::write_structures_fixture;
use narwhal_host_document::{
    Document, Id, CUSTOM_UNITS, CUSTOM_UNIT_NAME_KEY, CUSTOM_UNIT_SCALE_KEY, UNITS_INCHES,
    UNITS_MILLIMETERS,
};

fn point(doc: &Document) -> [f64; 3] {
    let mut b = [0u8; 16];
    b[15] = 1;
    match doc.display(Id(b)).unwrap() {
        DisplayGeometry::Point(p) => p,
        g => panic!("not a point: {g:?}"),
    }
}

#[test]
fn custom_units_set_scale_undo_save_and_reopen() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("custom-units");
    let src = s.file("structures.3dm");
    write_structures_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    assert_eq!(doc.units().0, UNITS_MILLIMETERS);
    assert_eq!(point(&doc), [1.0, 0.0, 0.0]);

    // Refusals change nothing.
    {
        let mut t = doc.begin("bad");
        let e = t
            .set_unit_system(CUSTOM_UNITS, false, None, None)
            .unwrap_err();
        assert_eq!(
            e.message(),
            "CustomUnits requires a positive finite meters_per_custom scale"
        );
        let e = t
            .set_unit_system(CUSTOM_UNITS, false, Some(0.0), None)
            .unwrap_err();
        assert!(
            e.message()
                .starts_with("custom unit scale must be positive"),
            "{}",
            e.message()
        );
        let e = t
            .set_unit_system(CUSTOM_UNITS, false, Some(1e12), None)
            .unwrap_err();
        assert!(
            e.message().contains("out of supported range"),
            "{}",
            e.message()
        );
        let e = t
            .set_unit_system(UNITS_INCHES, false, Some(0.5), None)
            .unwrap_err();
        assert_eq!(
            e.message(),
            "Inches has a fixed scale and does not accept meters_per_custom"
        );
        let e = t
            .set_unit_system(UNITS_INCHES, false, None, Some("cubit"))
            .unwrap_err();
        assert_eq!(
            e.message(),
            "custom unit Name is only valid with CustomUnits"
        );
        let e = t
            .set_unit_system(CUSTOM_UNITS, false, Some(0.5), Some("a\u{1}"))
            .unwrap_err();
        assert!(e.message().contains("control characters"));
        assert!(!t.commit());
    }
    assert_eq!(doc.units().0, UNITS_MILLIMETERS);

    // mm -> a 0.5 m "cubit", scaled: 1 mm is 0.002 cubits. One Undo step.
    let before = doc.undo_count();
    let mut t = doc.begin("Units");
    let f = t
        .set_unit_system(CUSTOM_UNITS, true, Some(0.5), Some("  cubit "))
        .unwrap();
    assert!(t.commit());
    assert!((f - 0.002).abs() < 1e-15, "{f}");
    assert_eq!(doc.undo_count(), before + 1);
    assert_eq!(doc.units().0, CUSTOM_UNITS);
    assert_eq!(doc.custom_unit_scale().unwrap(), Some(0.5));
    assert_eq!(doc.custom_unit_name().as_deref(), Some("cubit"));
    assert_eq!(doc.unit_display_name(), "cubit");
    assert!((point(&doc)[0] - 0.002).abs() < 1e-15);
    // Reserved texts stay out of the user's document text.
    assert!(doc
        .document_user_text()
        .iter()
        .all(|(k, _)| !k.starts_with("Narwhal3D:")));

    // Save: the file's own unit fields carry scale and name (any openNURBS reader sees them).
    let out = s.file("custom.3dm");
    doc.save_3dm(&out).unwrap();
    let fields = narwhal_document_core::units::read_custom_units(&out, false)
        .unwrap()
        .unwrap();
    assert_eq!(
        (fields.meters_per_unit, fields.name.as_str()),
        (0.5, "cubit")
    );
    let back = Document::open_3dm(&out).unwrap();
    assert_eq!(back.units().0, CUSTOM_UNITS);
    assert_eq!(back.custom_unit_scale().unwrap(), Some(0.5));
    assert_eq!(back.custom_unit_name().as_deref(), Some("cubit"));
    assert!(!back.is_modified());
    // The file's unit fields win over the stored metadata: another application edited them.
    let edited = narwhal_document_core::units::CustomUnits {
        meters_per_unit: 0.125,
        name: "span".into(),
    };
    narwhal_document_core::units::write_custom_units(&out, &edited).unwrap();
    let back = Document::open_3dm(&out).unwrap();
    assert_eq!(back.custom_unit_scale().unwrap(), Some(0.125));
    assert_eq!(back.custom_unit_name().as_deref(), Some("span"));

    // Staying custom without a name keeps it; a new scale rescales physically (0.5 -> 0.25 m).
    let mut t = doc.begin("Units");
    let f = t
        .set_unit_system(CUSTOM_UNITS, true, Some(0.25), None)
        .unwrap();
    assert!(t.commit());
    assert!((f - 2.0).abs() < 1e-15);
    assert_eq!(doc.custom_unit_name().as_deref(), Some("cubit"));
    assert!((point(&doc)[0] - 0.004).abs() < 1e-15);

    // Back to a fixed unit, scaled from the custom size; both texts are cleared.
    let mut t = doc.begin("Units");
    let f = t.set_units(UNITS_MILLIMETERS, true).unwrap();
    assert!(t.commit());
    assert!((f - 250.0).abs() < 1e-12, "{f}");
    assert!((point(&doc)[0] - 1.0).abs() < 1e-12);
    assert_eq!(doc.custom_unit_scale().unwrap(), None);
    assert!(doc
        .document_text_entries()
        .iter()
        .all(|(k, _)| k != CUSTOM_UNIT_SCALE_KEY && k != CUSTOM_UNIT_NAME_KEY));

    // Undo walks back through each unit change.
    doc.undo().unwrap();
    assert_eq!(doc.custom_unit_scale().unwrap(), Some(0.25));
    doc.undo().unwrap();
    assert_eq!(doc.custom_unit_scale().unwrap(), Some(0.5));
    doc.undo().unwrap();
    assert_eq!(doc.units().0, UNITS_MILLIMETERS);
    assert_eq!(point(&doc), [1.0, 0.0, 0.0]);
    assert!(doc
        .document_text_entries()
        .iter()
        .all(|(k, _)| k != CUSTOM_UNIT_SCALE_KEY));
}

#[test]
fn corrupt_custom_scale_is_named_and_refuses_scaling() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("custom-units-corrupt");
    let src = s.file("structures.3dm");
    write_structures_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let mut t = doc.begin("Units");
    t.set_unit_system(CUSTOM_UNITS, false, Some(2.0), None)
        .unwrap();
    assert!(t.commit());
    // A file edited elsewhere with a bad stored scale.
    narwhal_host_document::testing::set_reserved_text(&mut doc, CUSTOM_UNIT_SCALE_KEY, Some("-3"))
        .unwrap();
    let e = doc.custom_unit_scale().unwrap_err();
    assert!(e
        .message()
        .starts_with("corrupt custom unit scale metadata in Narwhal3D:CustomUnitScale"));
    let mut t = doc.begin("Units");
    let e = t.set_units(UNITS_INCHES, true).unwrap_err();
    assert!(
        e.message()
            .ends_with("change units without scaling to overwrite it"),
        "{}",
        e.message()
    );
    // Without scaling it overwrites.
    assert_eq!(t.set_units(UNITS_INCHES, false).unwrap(), 1.0);
    assert!(t.commit());
    assert_eq!(doc.units().0, UNITS_INCHES);
}
