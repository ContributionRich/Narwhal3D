// SPDX-License-Identifier: GPL-3.0-or-later
//! Control points of a trimmed surface through native/geometry_core: the edited face (its hole
//! kept exact) replaces the object as ONE Undo record and survives .narwhal save and reopen.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::{
    geometry_core_available, Document, Id, Master, DOCUMENT_FORM_KEY, MASTER_KEY,
};

extern "C" {
    fn narwhal_geometry_core_recipe_replay_v1(
        input: *const u8,
        length: usize,
        flags: u32,
        out: *mut u8,
        capacity: usize,
        detail: *mut u8,
        detail_capacity: usize,
    ) -> i64;
}

/// A 9 x 9 plane face with a circular hole (centre (4, 4), radius 2).
const HOLED: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[9,0,0],[9,9,0],[0,9,0],[0,0,0]]}],[{"ctype":"circle","center":[4,4,0],"normal":[0,0,1],"xaxis":[1,0,0],"radius":2}]]}"#;

fn holed() -> Vec<u8> {
    let call = |out: *mut u8, cap: usize| unsafe {
        narwhal_geometry_core_recipe_replay_v1(
            HOLED.as_ptr(),
            HOLED.len(),
            0,
            out,
            cap,
            std::ptr::null_mut(),
            0,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    assert!(n > 0, "{n}");
    let mut b = vec![0u8; n as usize];
    assert_eq!(call(b.as_mut_ptr(), b.len()), n);
    b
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

#[test]
fn moving_a_point_of_a_holed_surface_is_one_undo_and_survives_reopen() {
    if !ready() {
        return;
    }
    let s = Scratch::new("fp1");
    let mut doc = Document::new().unwrap();
    let layer = doc.current_layer();
    let o = doc
        .object_from_master(Master::measure(holed().into()).unwrap(), layer, None)
        .unwrap();
    let mut tx = doc.begin("Surface");
    let id = tx.add_object(o).unwrap();
    tx.commit();
    let before = doc.undo_count();
    let edited = doc
        .object_with_moved_points(id, &[[1.0, 1.0, 0.0, 0.0, 3.0]])
        .unwrap();
    assert_eq!(edited.id, id);
    assert_eq!(
        edited.geometry.user_string(DOCUMENT_FORM_KEY),
        Some("exact")
    );
    let mut tx = doc.begin("MovePoint");
    tx.replace_object(edited).unwrap();
    tx.commit();
    assert_eq!(doc.undo_count(), before + 1, "one Undo record");
    // the hole's exactness is proved in geometry_core (face_points tests); here: the
    // document keeps the edited face as one exact NURBS face and Undo/save carry it
    let faces =
        |d: &Document| d.object(id).unwrap().master.as_ref().unwrap().summary["face_types"].clone();
    assert_eq!(faces(&doc), serde_json::json!({"BSPLINE": 1}));
    let edited_master = doc.object(id).unwrap().master.clone();
    doc.undo().unwrap();
    assert_eq!(
        faces(&doc),
        serde_json::json!({"PLANE": 1}),
        "undo brings the plane back"
    );
    doc.redo().unwrap();
    let out = s.file("points.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    assert_eq!(
        again.object(id).unwrap().master,
        edited_master,
        "byte for byte after reopen"
    );
    let e = doc
        .object_with_moved_points(id, &[[5.0, 0.0, 0.0, 0.0, 1.0]])
        .unwrap_err();
    assert_eq!(
        e.message(),
        "refused: no such control point on this surface"
    );
}

/// A host that chooses its object ids (to keep runs reproducible) gets a master key that
/// follows the id, so the same edit saves the same bytes on every run and platform.
#[test]
fn a_chosen_object_id_names_the_master_key() {
    if !ready() {
        return;
    }
    let doc = Document::new().unwrap();
    let layer = doc.current_layer();
    let id = Id([
        1, 0, 0, 0, 0, 0, 0, 0, b'n', b'w', b'h', b'o', b's', b't', 0x40, 0x80,
    ]);
    let made = |id| {
        doc.object_from_master_with_id(Master::measure(holed().into()).unwrap(), layer, None, id)
            .unwrap()
    };
    let (a, b) = (made(id), made(id));
    assert_eq!(a.id, id);
    let key = a.geometry.user_string(MASTER_KEY).unwrap();
    assert_eq!(key, format!("m-{}", id.to_uuid_string().replace('-', "")));
    assert_eq!(b.geometry.user_string(MASTER_KEY), Some(key));
}
