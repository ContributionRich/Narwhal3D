// SPDX-License-Identifier: GPL-3.0-or-later
//! Rotate/scale parts of an exact OCCT master through native/geometry_core: the rebuilt
//! solid replaces the object as ONE Undo record and survives .narwhal save and reopen.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::{geometry_core_available, Document, Id, Master, RECIPE_KEY};
use serde_json::json;
use std::sync::Arc;

extern "C" {
    fn narwhal_geometry_core_make_box_brep(
        dx: f64,
        dy: f64,
        dz: f64,
        out: *mut u8,
        capacity: usize,
    ) -> i64;
}

fn occt_box() -> Arc<[u8]> {
    unsafe {
        let n = narwhal_geometry_core_make_box_brep(10.0, 10.0, 10.0, std::ptr::null_mut(), 0);
        let mut b = vec![0u8; n as usize];
        assert_eq!(
            narwhal_geometry_core_make_box_brep(10.0, 10.0, 10.0, b.as_mut_ptr(), b.len()),
            n
        );
        b.into()
    }
}

fn ready() -> bool {
    if !require_opennurbs() {
        return false;
    }
    if !geometry_core_available() {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "geometry_core required"
        );
        eprintln!("skipped: geometry_core not linked");
        return false;
    }
    true
}

fn boxed() -> (Document, Id) {
    let mut doc = Document::new().unwrap();
    let layer = doc.current_layer();
    let o = doc
        .object_from_master(
            Master::measure(occt_box()).unwrap(),
            layer,
            Some(r#"{"kind":"box","size":[10,10,10]}"#),
        )
        .unwrap();
    let mut tx = doc.begin("Box");
    let id = tx.add_object(o).unwrap();
    tx.commit();
    (doc, id)
}

/// Rotation by `a` about the X axis through `p`, row-major 4x4.
fn tilt(a: f64, p: [f64; 3]) -> [f64; 16] {
    let (s, c) = a.sin_cos();
    [
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        c,
        -s,
        p[1] - (c * p[1] - s * p[2]),
        0.0,
        s,
        c,
        p[2] - (s * p[1] + c * p[2]),
        0.0,
        0.0,
        0.0,
        1.0,
    ]
}

fn summary(doc: &Document, id: Id) -> (serde_json::Value, bool, f64) {
    let m = doc.object(id).unwrap().master.as_ref().unwrap();
    (
        m.summary["face_types"].clone(),
        m.summary["airtight"].as_bool().unwrap(),
        m.summary["volume"].as_f64().unwrap(),
    )
}

#[test]
fn tilting_a_box_top_is_one_undo_and_survives_save_and_reopen() {
    if !ready() {
        return;
    }
    let s = Scratch::new("pt1");
    let (mut doc, id) = boxed();
    let before = doc.undo_count();
    // BRepPrimAPI_MakeBox face order: Xmin, Xmax, Ymin, Ymax, Zmin, Zmax.
    let o = doc
        .object_with_transformed_parts(id, 1, &[5], &tilt(10f64.to_radians(), [5.0, 5.0, 10.0]))
        .unwrap();
    assert_eq!(o.id, id);
    assert_eq!(
        o.geometry.user_string(RECIPE_KEY),
        None,
        "the box recipe is gone"
    );
    let mut tx = doc.begin("RotatePart");
    tx.replace_object(o).unwrap();
    tx.commit();
    assert_eq!(doc.undo_count(), before + 1, "one Undo record");
    let (faces, airtight, volume) = summary(&doc, id);
    assert_eq!((faces, airtight), (json!({"PLANE": 6}), true));
    assert!(
        (volume - 1000.0).abs() > 1e-6,
        "the solid changed: {volume}"
    );
    assert_eq!(doc.what(id).unwrap().type_name, "closed polysurface");

    doc.undo().unwrap();
    assert_eq!(
        summary(&doc, id).2,
        999.9999999999998,
        "undo brings the box back"
    );
    doc.redo().unwrap();
    let out = s.file("tilted.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    let (a, b) = (
        again.object(id).unwrap().master.as_ref().unwrap(),
        doc.object(id).unwrap().master.as_ref().unwrap(),
    );
    assert_eq!(
        a.bintools, b.bintools,
        "the exact solid survives byte for byte"
    );
    // MEASURED: the reopened summary's volume may differ in the last bit (re-integrated)
    let (faces, airtight, again_volume) = summary(&again, id);
    assert_eq!((faces, airtight), (json!({"PLANE": 6}), true));
    assert!(
        (again_volume - volume).abs() < 1e-9,
        "{again_volume} vs {volume}"
    );
}

#[test]
fn a_twist_that_cannot_stay_flat_is_refused_by_name() {
    if !ready() {
        return;
    }
    let (doc, id) = boxed();
    let (s, c) = 10f64.to_radians().sin_cos();
    let spin = [
        c,
        -s,
        0.0,
        5.0 - (c * 5.0 - s * 5.0),
        s,
        c,
        0.0,
        5.0 - (s * 5.0 + c * 5.0),
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ];
    let e = doc
        .object_with_transformed_parts(id, 1, &[5], &spin)
        .unwrap_err();
    assert_eq!(
        e.message(),
        "refused: an adjacent flat face would no longer be flat"
    );
    let e = doc
        .object_with_transformed_parts(id, 1, &[], &spin)
        .unwrap_err();
    assert!(
        e.message().starts_with("refused: choose"),
        "{}",
        e.message()
    );
}
