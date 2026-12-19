// SPDX-License-Identifier: GPL-3.0-or-later
//! DeleteFace on an exact OCCT master through native/geometry_core: the open shell replaces
//! the object as ONE Undo record, reports as an open polysurface, and survives .narwhal
//! save and reopen with its exact faces.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::{
    geometry_core_available, Document, Id, Master, DOCUMENT_FORM_KEY, RECIPE_KEY,
};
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

/// A new document holding one exact OCCT box (with a recipe) as one committed command.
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

/// The object's master summary: (face types, airtight, volume is null).
fn faces(doc: &Document, id: Id) -> (serde_json::Value, bool, bool) {
    let m = doc.object(id).unwrap().master.as_ref().unwrap();
    (
        m.summary["face_types"].clone(),
        m.summary["airtight"].as_bool().unwrap(),
        m.summary["volume"].is_null(),
    )
}

fn open_five(doc: &Document, id: Id) {
    assert_eq!(faces(doc, id), (json!({"PLANE": 5}), false, true));
    assert_eq!(
        doc.what(id).unwrap().type_name,
        "polysurface",
        "open, not a solid"
    );
}

#[test]
fn a_box_without_its_top_is_one_undo_and_survives_save_and_reopen() {
    if !ready() {
        return;
    }
    let s = Scratch::new("df1");
    let (mut doc, id) = boxed();
    assert_eq!(faces(&doc, id), (json!({"PLANE": 6}), true, false));
    assert_eq!(doc.what(id).unwrap().type_name, "closed polysurface");
    let undo_before = doc.undo_count();
    // BRepPrimAPI_MakeBox face order: Xmin, Xmax, Ymin, Ymax, Zmin, Zmax.
    let open = doc.object_without_faces(id, &[5]).unwrap();
    assert_eq!(open.id, id, "the same object, replaced in place");
    assert_eq!(
        open.geometry.user_string(RECIPE_KEY),
        None,
        "the box recipe would rebuild the top"
    );
    assert_eq!(open.geometry.user_string(DOCUMENT_FORM_KEY), Some("exact"));
    let mut tx = doc.begin("DeleteFace");
    tx.replace_object(open).unwrap();
    tx.commit();
    assert_eq!(doc.undo_count(), undo_before + 1, "one Undo record");
    assert_eq!(doc.object_ids(), &[id]);
    open_five(&doc, id);
    let bounds =
        |d: &Document| d.object(id).unwrap().master.as_ref().unwrap().summary["bounds"].clone();
    assert_eq!(bounds(&doc), json!([0.0, 0.0, 0.0, 10.0, 10.0, 10.0]));

    assert_eq!(doc.undo().unwrap(), "DeleteFace");
    assert_eq!(
        faces(&doc, id),
        (json!({"PLANE": 6}), true, false),
        "undo brings the solid back"
    );
    assert_eq!(doc.redo().unwrap(), "DeleteFace");
    open_five(&doc, id);

    let out = s.file("open.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    open_five(&again, id);
    assert_eq!(
        again.object(id).unwrap().master,
        doc.object(id).unwrap().master,
        "the exact open shell survives save and reopen byte for byte"
    );
}

#[test]
fn delete_face_refusals_change_nothing() {
    if !ready() {
        return;
    }
    let (doc, id) = boxed();
    for bad in [&[][..], &[0, 1, 2, 3, 4, 5], &[2, 2], &[6]] {
        let e = doc.object_without_faces(id, bad).unwrap_err();
        assert!(
            e.message().starts_with("refused"),
            "{bad:?}: {}",
            e.message()
        );
    }
    assert!(doc
        .object_without_faces(Id::new_random(), &[0])
        .unwrap_err()
        .message()
        .contains("no such object"));
    assert_eq!(faces(&doc, id), (json!({"PLANE": 6}), true, false));
}
