// SPDX-License-Identifier: GPL-3.0-or-later
//! Units and tolerance, document and object user text, named construction planes and
//! views, and the material table: read, edit as transactions (one Undo record each), save,
//! reopen.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::display::DisplayGeometry;
use narwhal_host_document::testing::{records, write_structures_fixture};
use narwhal_host_document::{
    Document, Id, NamedCPlane, NamedView, SOURCE_OBJECT, UNITS_INCHES, UNITS_METERS,
    UNITS_MILLIMETERS,
};
use std::path::PathBuf;

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}
fn fixture(s: &Scratch) -> PathBuf {
    let p = s.file("structures.3dm");
    write_structures_fixture(&p).unwrap();
    p
}
fn point(doc: &Document, tag: u8) -> [f64; 3] {
    match doc.display(oid(tag)).unwrap() {
        DisplayGeometry::Point(p) => p,
        g => panic!("not a point: {g:?}"),
    }
}
fn near(a: &[f64], b: &[f64]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-12)
}
fn tilted() -> NamedCPlane {
    NamedCPlane {
        name: "Tilted".into(),
        origin: [1.0, 2.0, 3.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 0.6, 0.8],
        grid_spacing: 2.5,
        snap_spacing: 0.5,
        grid_line_count: 40,
        thick_line_frequency: 4,
        depth_buffered: false,
    }
}

#[test]
fn reads_units_text_cplanes_and_views() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("set-read");
    let doc = Document::open_3dm(&fixture(&s)).unwrap();
    assert_eq!(doc.units(), (UNITS_MILLIMETERS, 0.001));
    let all = doc.document_user_text();
    let text: Vec<_> = all.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(text, [("Owner", "Shop"), ("Job", "42")]);
    assert_eq!(doc.named_cplanes().len(), 1);
    let c = &doc.named_cplanes()[0];
    assert_eq!(
        (
            c.name.as_str(),
            c.origin,
            c.grid_spacing,
            c.snap_spacing,
            c.grid_line_count,
            c.thick_line_frequency
        ),
        ("Tilted", [1.0, 2.0, 3.0], 2.5, 0.5, 40, 4)
    );
    assert!(near(&c.y_axis, &[0.0, 0.6, 0.8]), "{:?}", c.y_axis);
    let v = &doc.named_views()[0];
    let mut vid = [0u8; 16];
    vid[14] = 0xEE;
    vid[15] = 1;
    assert_eq!(
        (v.id, v.name.as_str(), v.parallel),
        (Id(vid), "Front", true)
    );
    assert_eq!(
        (v.location, v.direction, v.up),
        ([0.0, -100.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
    );
    assert_eq!(v.frustum, [-20.0, 20.0, -10.0, 10.0, 1.0, 1000.0]);
    vid[15] = 2;
    assert_eq!(v.display_mode, Id(vid));
}

#[test]
fn unit_change_scales_on_yes_keeps_numbers_on_no_and_keeps_the_tolerance() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("set-units");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    assert!(
        (Document::unit_scale(UNITS_MILLIMETERS, UNITS_INCHES).unwrap() - 1.0 / 25.4).abs() < 1e-15
    );
    assert!(
        Document::unit_scale(0, UNITS_METERS).is_err()
            && Document::unit_scale(UNITS_METERS, 255).is_err()
    );
    let records_before = doc.undo_count();
    let mut tx = doc.begin("Units");
    assert!(tx.set_units(0, true).is_err());
    assert_eq!(tx.set_units(UNITS_METERS, true).unwrap(), 0.001);
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), records_before + 1, "one Undo record");
    assert_eq!(
        doc.units(),
        (UNITS_METERS, 0.001),
        "the tolerance is not converted"
    );
    assert!(near(&point(&doc, 1), &[0.001, 0.0, 0.0]));
    // an instance's translation scales and its definition's members scale: the drawn
    // block is the original scaled about the origin
    let outer = doc
        .object(oid(4))
        .unwrap()
        .geometry
        .instance
        .clone()
        .unwrap();
    assert!(
        near(&[outer.xform[3]], &[0.1]) && outer.xform[0] == 1.0,
        "{:?}",
        outer.xform
    );
    let scaled = doc
        .object(oid(5))
        .unwrap()
        .geometry
        .instance
        .clone()
        .unwrap();
    assert_eq!(
        scaled.xform[0], 2.0,
        "a placement's linear part does not scale"
    );
    let parts = doc.instance_display(oid(4)).unwrap();
    let DisplayGeometry::Curve(c) = &parts[1].1 else {
        panic!()
    };
    let m = parts[1].0;
    let end = [m[0] * c.cvs[4] + m[3], m[5] * c.cvs[5] + m[7]];
    assert!(near(&end, &[0.102, 0.0]), "nested end {end:?}");
    let DisplayGeometry::Annotation(text) = doc.display(oid(6)).unwrap() else {
        panic!()
    };
    assert!(near(&text.plane[0], &[0.0, 0.0, 0.05]));
    let out = s.file("meters.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.units(), (UNITS_METERS, 0.001));
    assert!(near(&point(&again, 1), &[0.001, 0.0, 0.0]));
    // Yes scales geometry only: the named CPlane origin and dimension-style text heights
    // keep their numbers
    for d in [&doc, &again] {
        assert_eq!(
            d.named_cplanes()[0].origin,
            [1.0, 2.0, 3.0],
            "CPlane origin is not scaled"
        );
        assert_eq!(
            d.dim_styles()
                .iter()
                .map(|s| (s.text_height, s.arrow_size))
                .collect::<Vec<_>>()[..1],
            [(3.5, 2.5)],
            "dimension text height is not scaled"
        );
    }
    // No: the numbers stay
    let mut tx = doc.begin("Units");
    assert_eq!(tx.set_units(UNITS_INCHES, false).unwrap(), 1.0);
    assert!(tx.commit());
    assert_eq!(doc.units().0, UNITS_INCHES);
    assert!(near(&point(&doc, 1), &[0.001, 0.0, 0.0]));
    // Undo restores units and geometry together
    doc.undo().unwrap();
    doc.undo().unwrap();
    assert_eq!(doc.units(), (UNITS_MILLIMETERS, 0.001));
    assert_eq!(point(&doc, 1), [1.0, 0.0, 0.0]);
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
    let mut tx = doc.begin("Tolerance");
    assert!(tx.set_tolerance(0.0).is_err());
    tx.set_tolerance(0.01).unwrap();
    assert!(tx.commit());
    doc.save_3dm(&out).unwrap();
    assert_eq!(
        Document::open_3dm(&out).unwrap().units(),
        (UNITS_MILLIMETERS, 0.01)
    );
}

#[test]
fn document_settings_updates_units_and_tolerances_atomically_in_one_undo_record() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("set-doc-settings");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let orig_angle = doc.angle_tolerance_degrees();
    let orig_rel = doc.relative_tolerance();
    let before = doc.undo_count();

    // Invalid tolerance refuses without changing units, tolerances, geometry, or Undo.
    {
        let mut tx = doc.begin("Bad settings");
        assert!(tx
            .set_document_settings(Some(UNITS_INCHES), true, Some(-0.01), None, None)
            .is_err());
        assert!(tx
            .set_document_settings(Some(UNITS_INCHES), true, None, Some(0.0), None)
            .is_err());
        assert!(tx
            .set_document_settings(Some(UNITS_INCHES), true, None, None, Some(f64::NAN))
            .is_err());
        assert!(!tx.commit());
    }
    assert_eq!(doc.undo_count(), before);
    assert_eq!(doc.units(), (UNITS_MILLIMETERS, 0.001));
    assert_eq!(point(&doc, 1), [1.0, 0.0, 0.0]);

    // Combined units + scaling + all tolerances commits in ONE Undo record.
    let mut tx = doc.begin("Document settings");
    let factor = tx
        .set_document_settings(
            Some(UNITS_METERS),
            true,
            Some(0.0005),
            Some(0.5),
            Some(0.005),
        )
        .unwrap();
    assert!((factor - 0.001).abs() < 1e-12);
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), before + 1);
    assert_eq!(doc.units(), (UNITS_METERS, 0.0005));
    assert!((doc.angle_tolerance_degrees() - 0.5).abs() < 1e-12);
    assert!((doc.relative_tolerance() - 0.005).abs() < 1e-12);
    assert!(near(&point(&doc, 1), &[0.001, 0.0, 0.0]));

    // Save + reopen persists all tolerances.
    let out = s.file("doc-settings.3dm");
    doc.save_3dm(&out).unwrap();
    let reopened = Document::open_3dm(&out).unwrap();
    assert_eq!(reopened.units(), (UNITS_METERS, 0.0005));
    assert!((reopened.angle_tolerance_degrees() - 0.5).abs() < 1e-12);
    assert!((reopened.relative_tolerance() - 0.005).abs() < 1e-12);

    // One Undo restores units, all tolerances, and geometry together; Redo reapplies all.
    doc.undo().unwrap();
    assert_eq!(doc.units(), (UNITS_MILLIMETERS, 0.001));
    assert!((doc.angle_tolerance_degrees() - orig_angle).abs() < 1e-12);
    assert!((doc.relative_tolerance() - orig_rel).abs() < 1e-12);
    assert_eq!(point(&doc, 1), [1.0, 0.0, 0.0]);
    doc.redo().unwrap();
    assert_eq!(doc.units(), (UNITS_METERS, 0.0005));
    assert!((doc.angle_tolerance_degrees() - 0.5).abs() < 1e-12);
    assert!((doc.relative_tolerance() - 0.005).abs() < 1e-12);
    assert!(near(&point(&doc, 1), &[0.001, 0.0, 0.0]));
}

#[test]
fn document_and_object_user_text() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("set-text");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let mut tx = doc.begin("User text");
    assert!(tx.set_document_user_text("", Some("x")).is_err());
    tx.set_document_user_text("Job", Some("43")).unwrap();
    tx.set_document_user_text("Owner", None).unwrap();
    tx.set_document_user_text("Rev", Some("B")).unwrap();
    tx.set_object_user_text(oid(1), "Part", Some("P-1"))
        .unwrap();
    tx.set_object_user_text(oid(1), "Finish", Some("anodised"))
        .unwrap();
    tx.set_object_user_text(oid(1), "Finish", None).unwrap();
    assert!(tx
        .set_object_user_text(Id::new_random(), "k", Some("v"))
        .is_err());
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), 1);
    let out = s.file("text.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    let all = again.document_user_text();
    let text: Vec<_> = all.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(text, [("Job", "43"), ("Rev", "B")]);
    assert_eq!(
        again.object(oid(1)).unwrap().attributes.user_strings,
        [("Part".to_string(), "P-1".to_string())]
    );
    doc.undo().unwrap();
    assert_eq!(doc.document_user_text().len(), 2);
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
    let back = Document::open_3dm(&undone).unwrap();
    assert_eq!(
        back.document_user_text(),
        Document::open_3dm(&src).unwrap().document_user_text()
    );
}

#[test]
fn user_text_keys_are_matched_without_case() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("set-text-case");
    let mut doc = Document::open_3dm(&fixture(&s)).unwrap();
    let mut tx = doc.begin("User text");
    for (key, value) in [("Part", "1"), ("part", "2")] {
        tx.set_document_user_text(key, Some(value)).unwrap();
        tx.set_object_user_text(oid(1), key, Some(value)).unwrap();
    }
    assert!(tx.commit());
    let written = |d: &Document| {
        (
            d.document_user_text(),
            d.object(oid(1)).unwrap().attributes.user_strings.clone(),
        )
    };
    let expect = |d: &Document| {
        let (text, object) = written(d);
        let last = ("part".to_string(), "2".to_string());
        assert_eq!(object, std::slice::from_ref(&last));
        assert!(text.contains(&last), "{text:?}");
        assert!(!text.iter().any(|(k, _)| k == "Part"), "{text:?}");
    };
    let out = s.file("case.3dm");
    doc.save_3dm(&out).unwrap();
    expect(&doc);
    expect(&Document::open_3dm(&out).unwrap());

    let mut tx = doc.begin("Remove");
    tx.set_document_user_text("PART", None).unwrap();
    tx.set_object_user_text(oid(1), "PART", None).unwrap();
    assert!(tx.commit());
    let (text, object) = written(&doc);
    assert!(object.is_empty(), "{object:?}");
    assert!(!text.iter().any(|(k, _)| k.eq_ignore_ascii_case("part")));
    assert!(doc
        .begin("Reserved")
        .set_document_user_text("narwhal3d:customunitscale", Some("x"))
        .is_err());
}

#[test]
fn named_cplanes_and_views_edit_save_and_undo() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("set-views");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let mut moved = tilted();
    moved.origin = [5.0, 5.0, 5.0];
    moved.grid_line_count = 10;
    let second = NamedCPlane {
        name: "Second".into(),
        y_axis: [0.0, 1.0, 0.0],
        ..tilted()
    };
    let mut front = doc.named_views()[0].clone();
    front.name = "Front 2".into();
    front.location = [0.0, -50.0, 0.0];
    let top = NamedView::new(
        "Top",
        true,
        [0.0, 0.0, 100.0],
        [0.0, 0.0, -1.0],
        [0.0, 1.0, 0.0],
        [-5.0, 5.0, -5.0, 5.0, 0.5, 500.0],
        [0.0, 0.0, 0.0],
    );
    let mut tx = doc.begin("Named");
    let flat = NamedCPlane {
        y_axis: [2.0, 0.0, 0.0],
        ..tilted()
    };
    assert!(tx
        .set_named_cplanes(vec![flat])
        .unwrap_err()
        .message()
        .contains("no plane"));
    assert!(tx
        .set_named_cplanes(vec![tilted(), tilted()])
        .unwrap_err()
        .message()
        .contains("two"));
    tx.set_named_cplanes(vec![moved.clone(), second.clone()])
        .unwrap();
    let mut bad = top.clone();
    bad.frustum = [1.0, -1.0, -1.0, 1.0, 1.0, 10.0];
    assert!(tx
        .set_named_views(vec![bad])
        .unwrap_err()
        .message()
        .contains("frustum"));
    let mut twin = front.clone();
    twin.name = "Twin".into();
    assert!(tx
        .set_named_views(vec![front.clone(), twin])
        .unwrap_err()
        .message()
        .contains("id"));
    tx.set_named_views(vec![front.clone(), top.clone()])
        .unwrap();
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), 1);
    let out = s.file("named.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.named_cplanes(), [moved, second]);
    let views = again.named_views();
    assert_eq!(views.len(), 2);
    assert_eq!(
        (views[0].id, views[0].name.as_str(), views[0].location),
        (front.id, "Front 2", [0.0, -50.0, 0.0])
    );
    assert_eq!(
        views[0].display_mode, front.display_mode,
        "an edited view keeps its other settings"
    );
    assert_ne!(front.display_mode, Id::NIL);
    assert_eq!(
        (views[1].id, views[1].name.as_str(), views[1].parallel),
        (top.id, "Top", true)
    );
    assert_eq!(
        (views[1].location, views[1].direction, views[1].frustum),
        (top.location, top.direction, top.frustum)
    );
    doc.undo().unwrap();
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
}

#[test]
fn material_table_add_rename_colour_and_assign() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("set-mat");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let red = doc.materials()[0].id;
    let mut tx = doc.begin("Materials");
    assert!(tx
        .add_material("Red", [0, 0, 255, 255])
        .unwrap_err()
        .message()
        .contains("two"));
    assert!(tx.add_material("", [0, 0, 255, 255]).is_err());
    let blue = tx.add_material("Blue", [0, 0, 255, 255]).unwrap();
    tx.edit_material(red, "Crimson", [150, 0, 20, 255]).unwrap();
    assert!(tx.edit_material(red, "Blue", [0, 0, 0, 255]).is_err());
    assert!(tx
        .edit_material(Id::new_random(), "Ghost", [0, 0, 0, 255])
        .is_err());
    let mut o = tx.document().object(oid(3)).unwrap().clone();
    o.attributes.set_material_source(SOURCE_OBJECT).unwrap();
    o.attributes.material = blue;
    tx.replace_object(o).unwrap();
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), 1);
    let out = s.file("materials.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    let mats: Vec<_> = again
        .materials()
        .iter()
        .map(|m| (m.id, m.name.as_str(), m.diffuse))
        .collect();
    assert_eq!(
        mats,
        [
            (red, "Crimson", [150, 0, 20, 255]),
            (blue, "Blue", [0, 0, 255, 255])
        ]
    );
    assert_eq!(
        again.object_material(oid(3), None).unwrap().map(|m| m.id),
        Some(blue)
    );
    assert_eq!(
        again.object_color(oid(1), None).unwrap(),
        [150, 0, 20, 255],
        "colour by material follows the edit"
    );
    doc.undo().unwrap();
    assert_eq!(doc.materials().len(), 1);
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
}

#[test]
fn material_delete_refuses_or_reassigns_and_layers_take_materials() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("set-matdel");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let red = doc.materials()[0].id;
    let layer = doc.layers()[0].id;
    assert!(doc.layer_material(layer).is_none());
    let mut tx = doc.begin("Materials");
    let e = tx.delete_material(red, None).unwrap_err();
    assert!(
        e.message().contains("2 object(s)") && e.message().contains("replacement"),
        "{e}"
    );
    assert!(tx.delete_material(red, Some(red)).is_err());
    let blue = tx.add_material("Blue", [0, 0, 255, 255]).unwrap();
    let spare = tx.add_material("Spare", [9, 9, 9, 255]).unwrap();
    tx.delete_material(spare, None).unwrap();
    assert!(tx
        .set_layer_material(layer, Some(Id::new_random()))
        .is_err());
    assert!(tx.set_layer_material(Id::new_random(), Some(blue)).is_err());
    tx.set_layer_material(layer, Some(red)).unwrap();
    // reassignment: objects 1 and 4 and the layer move to Blue, Red goes
    tx.delete_material(red, Some(blue)).unwrap();
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), 1);
    assert_eq!(doc.object(oid(1)).unwrap().attributes.material, blue);
    let out = s.file("deleted.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    let mats: Vec<_> = again
        .materials()
        .iter()
        .map(|m| (m.id, m.name.as_str()))
        .collect();
    assert_eq!(mats, [(blue, "Blue")]);
    for t in [1, 4] {
        assert_eq!(
            again.object_material(oid(t), None).unwrap().map(|m| m.id),
            Some(blue),
            "object {t}"
        );
    }
    assert_eq!(again.layer_material(layer).map(|m| m.id), Some(blue));
    assert_eq!(
        again.object_material(oid(3), None).unwrap().map(|m| m.id),
        Some(blue),
        "by layer"
    );
    // clearing a saved layer material saves too
    let mut reopened = Document::open_3dm(&out).unwrap();
    let mut tx = reopened.begin("Layer material");
    tx.set_layer_material(layer, None).unwrap();
    assert!(tx.commit());
    let cleared = s.file("cleared.3dm");
    reopened.save_3dm(&cleared).unwrap();
    assert!(Document::open_3dm(&cleared)
        .unwrap()
        .layer_material(layer)
        .is_none());
    doc.undo().unwrap();
    assert_eq!(doc.materials().len(), 1);
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
}

/// Today's new document (model.NarwhalModel): millimeters, absolute tolerance 0.01.
#[test]
fn a_new_document_is_millimeters_at_today_s_tolerance() {
    if !require_opennurbs() {
        return;
    }
    let doc = Document::new().unwrap();
    assert_eq!(doc.units(), (UNITS_MILLIMETERS, 0.01));
}

/// The bytes of `text` as UTF-8 or as openNURBS' UTF-16LE strings.
fn holds_text(bytes: &[u8], text: &str) -> bool {
    let utf16: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let has = |n: &[u8]| bytes.windows(n.len()).any(|w| w == n);
    has(text.as_bytes()) || has(&utf16)
}

#[test]
fn hatch_scaling_saves_in_the_annotation_settings_and_reopens() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("hatch-scaling");
    let mut doc = Document::new().unwrap();
    assert_eq!(doc.hatch_scaling(), (true, 1.0));
    let mut t = doc.begin("HatchScale");
    t.set_hatch_scaling(false, 2.5).unwrap();
    assert!(t.commit());
    let out = s.file("hatch.3dm");
    doc.save_3dm(&out).unwrap();
    // no reserved document text in the file: the value can only come back from openNURBS'
    // ON_3dmAnnotationSettings, which every openNURBS reader sees
    let bytes = std::fs::read(&out).unwrap();
    assert!(!holds_text(
        &bytes,
        narwhal_host_document::HATCH_SCALING_KEY
    ));
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.hatch_scaling(), (false, 2.5));
    assert!(again.document_user_text().is_empty());
    // a plain openNURBS read + write (another program) keeps the fields
    let other = s.file("other.3dm");
    narwhal_host_document::testing::reference_resave(&out, &other).unwrap();
    assert_eq!(
        Document::open_3dm(&other).unwrap().hatch_scaling(),
        (false, 2.5)
    );
    // an unedited resave of the reopened file keeps them; an edit back to the default saves it
    let mut again = again;
    let kept = s.file("kept.3dm");
    again.save_3dm(&kept).unwrap();
    assert_eq!(
        Document::open_3dm(&kept).unwrap().hatch_scaling(),
        (false, 2.5)
    );
    let mut t = again.begin("HatchScale");
    t.set_hatch_scaling(true, 1.0).unwrap();
    assert!(t.commit());
    let reset = s.file("reset.3dm");
    again.save_3dm(&reset).unwrap();
    assert_eq!(
        Document::open_3dm(&reset).unwrap().hatch_scaling(),
        (true, 1.0)
    );
}

#[test]
fn an_old_save_with_reserved_hatch_text_migrates_to_the_annotation_settings() {
    if !require_opennurbs() {
        return;
    }
    // written by the save before the annotation settings (c-par-b38c): "Disabled,2.5" as
    // reserved document text, the annotation settings left at their default
    let old = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hatch_scaling/legacy_reserved_text.3dm");
    assert!(holds_text(
        &std::fs::read(&old).unwrap(),
        narwhal_host_document::HATCH_SCALING_KEY
    ));
    let mut doc = Document::open_3dm(&old).unwrap();
    assert_eq!(doc.hatch_scaling(), (false, 2.5));
    assert!(!doc.is_modified());
    let s = Scratch::new("hatch-legacy");
    let out = s.file("migrated.3dm");
    doc.save_3dm(&out).unwrap();
    assert!(!holds_text(
        &std::fs::read(&out).unwrap(),
        narwhal_host_document::HATCH_SCALING_KEY
    ));
    let other = s.file("other.3dm");
    narwhal_host_document::testing::reference_resave(&out, &other).unwrap();
    assert_eq!(
        Document::open_3dm(&other).unwrap().hatch_scaling(),
        (false, 2.5)
    );
}
