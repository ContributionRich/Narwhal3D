// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact master lifetime on the native host document.
//!
//! Replaces the host-removed interpreter lifetime suites (lifetime_fixture,
//! test_master_lifetime, test_master_lifetime_product): the interpreter lease,
//! thread-drain and unload checks had no subject once the native host owns every
//! master, but the exactness assertions do, and they are kept here. A Boolean body
//! of independent closed-form volume 480 + 6*pi (box 10x8x6, union of a radius-2
//! side cylinder, difference of a radius-1 drill) must stay airtight, keep its
//! planar + cylindrical faces and its volume through save/reopen, repeated moves,
//! delete/Undo/Redo, a copy whose original is deleted, and a BinTools round trip.
#![cfg(feature = "native-lifetime")]
use narwhal_host_document::{Document, Id, Master, geometry_core_available};
use serde_json::Value;
use std::{f64::consts::PI, path::PathBuf, sync::Arc};

unsafe extern "C" {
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

const BODY_VOLUME: f64 = 480.0 + 6.0 * PI;
const SPHERE_VOLUME: f64 = 32.0 * PI / 3.0;
const BODY: &str = r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"boolean","op":"UNION","a":{"kind":"box","dx":10,"dy":8,"dz":6},"b":{"kind":"cylinder","radius":2,"height":6,"xform":[1,0,0,10, 0,1,0,4, 0,0,1,0, 0,0,0,1]}},"b":{"kind":"cylinder","radius":1,"height":6,"xform":[1,0,0,3, 0,1,0,4, 0,0,1,0, 0,0,0,1]}}"#;
const SPHERE: &str = r#"{"kind":"sphere","radius":2}"#;
const CYCLES: usize = 12;
const STEP: [f64; 16] = [
    1.0, 0.0, 0.0, 0.125, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "nw-native-lifetime-{tag}-{}-{}",
            std::process::id(),
            Id::new_random().to_uuid_string()
        ));
        std::fs::create_dir_all(&p).unwrap();
        Scratch(p)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The gate links openNURBS and geometry_core; a missing kernel there fails, never skips.
fn ready() -> bool {
    let ok = narwhal_host_document::opennurbs_available() && geometry_core_available();
    if !ok {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "openNURBS and geometry_core are required by the gate"
        );
        eprintln!("skipped: openNURBS/geometry_core not linked");
    }
    ok
}

fn replay(recipe: &str) -> Arc<[u8]> {
    // SAFETY: the recipe span is valid; the second call writes into a buffer of the size reported.
    unsafe {
        let n = narwhal_geometry_core_recipe_replay_v1(
            recipe.as_ptr(),
            recipe.len(),
            0,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
        );
        assert!(n > 0, "replay {recipe}: {n}");
        let mut b = vec![0u8; n as usize];
        let written = narwhal_geometry_core_recipe_replay_v1(
            recipe.as_ptr(),
            recipe.len(),
            0,
            b.as_mut_ptr(),
            b.len(),
            std::ptr::null_mut(),
            0,
        );
        assert_eq!(written, n);
        b.into()
    }
}

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

/// Exactness of one master, re-measured from its own BinTools bytes (never the proxy).
fn exact(m: &Master, volume: f64, faces: &Value, label: &str) {
    let again = Master::measure(m.bintools.clone()).unwrap();
    assert_eq!(
        *again.summary, *m.summary,
        "{label}: summary is the master's own"
    );
    let s = &again.summary;
    assert_eq!(s["airtight"], Value::Bool(true), "{label}: airtight");
    assert_eq!(
        &s["face_types"], faces,
        "{label}: analytic face types unchanged"
    );
    let v = s["volume"].as_f64().expect("volume");
    assert!((v - volume).abs() < 1e-8, "{label}: volume {v} != {volume}");
}

fn master_of(doc: &Document, id: Id) -> &Master {
    doc.object(id)
        .unwrap_or_else(|| panic!("object {id:?} missing"))
        .master
        .as_ref()
        .expect("object keeps its exact master")
}

#[test]
fn closed_form_fixture_is_exact_analytic_and_airtight() {
    if !ready() {
        return;
    }
    let body = Master::measure(replay(BODY)).unwrap();
    let faces = body.summary["face_types"].as_object().unwrap();
    assert!(faces.contains_key("PLANE") && faces.contains_key("CYLINDER"));
    assert!(
        faces.keys().all(|k| k == "PLANE" || k == "CYLINDER"),
        "no faceted or freeform substitute: {faces:?}"
    );
    exact(
        &body,
        BODY_VOLUME,
        &body.summary["face_types"].clone(),
        "body",
    );
    let sphere = Master::measure(replay(SPHERE)).unwrap();
    assert_eq!(
        sphere.summary["face_types"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["SPHERE"]
    );
    exact(
        &sphere,
        SPHERE_VOLUME,
        &sphere.summary["face_types"].clone(),
        "sphere",
    );
}

#[test]
fn exact_master_survives_document_lifetime() {
    if !ready() {
        return;
    }
    let s = Scratch::new("lifetime");
    let src = s.file("fixture.3dm");
    narwhal_host_document::testing::write_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let body = Master::measure(replay(BODY)).unwrap();
    let faces = body.summary["face_types"].clone();
    let mut bound = doc.object(oid(5)).unwrap().clone();
    bound.master = Some(body.clone());
    let mut tx = doc.begin("Bind");
    tx.replace_object(bound).unwrap();
    tx.commit();
    exact(master_of(&doc, oid(5)), BODY_VOLUME, &faces, "bound");

    // Save and reopen: a fresh document owns the same exact bytes.
    let saved = s.file("lifetime.narwhal");
    doc.save_narwhal(&saved).unwrap();
    let reopened = Document::open_narwhal(&saved).unwrap();
    assert_eq!(master_of(&reopened, oid(5)).sha256, body.sha256);
    exact(
        master_of(&reopened, oid(5)),
        BODY_VOLUME,
        &faces,
        "reopened",
    );
    drop(reopened);

    // Repeated moves (a redo-shaped workload): each step stays exact, and undoing
    // every step returns the original master bytes.
    let base = doc.undo_count();
    for i in 0..CYCLES {
        let moved = doc.transformed_object(oid(5), &STEP).unwrap();
        let mut tx = doc.begin("Move");
        tx.replace_object(moved).unwrap();
        tx.commit();
        exact(
            master_of(&doc, oid(5)),
            BODY_VOLUME,
            &faces,
            &format!("move {i}"),
        );
    }
    let moved_bytes = master_of(&doc, oid(5)).bintools.clone();
    assert_ne!(
        moved_bytes, body.bintools,
        "the moves really moved the master"
    );
    for _ in 0..CYCLES {
        doc.undo().unwrap();
    }
    assert_eq!(doc.undo_count(), base);
    assert_eq!(
        master_of(&doc, oid(5)).bintools,
        body.bintools,
        "undo restores exact bytes"
    );
    for _ in 0..CYCLES {
        doc.redo().unwrap();
    }
    assert_eq!(
        master_of(&doc, oid(5)).bintools,
        moved_bytes,
        "redo restores exact bytes"
    );

    // A copy outlives its deleted original; delete/Undo/Redo keeps the master exact.
    let copy = doc.duplicate_object(oid(5)).unwrap();
    let copy_id = copy.id;
    let mut tx = doc.begin("Copy");
    tx.add_object(copy).unwrap();
    tx.commit();
    let mut tx = doc.begin("Delete original");
    tx.delete_object(oid(5)).unwrap();
    tx.commit();
    assert!(doc.object(oid(5)).is_none());
    exact(
        master_of(&doc, copy_id),
        BODY_VOLUME,
        &faces,
        "copy after original deleted",
    );
    doc.undo().unwrap();
    exact(
        master_of(&doc, oid(5)),
        BODY_VOLUME,
        &faces,
        "undone delete",
    );
    assert_eq!(master_of(&doc, oid(5)).bintools, moved_bytes);
    doc.redo().unwrap();
    assert!(doc.object(oid(5)).is_none());

    // The surviving copy saves, reopens and round-trips its BinTools bytes exactly.
    let again = s.file("copy.narwhal");
    doc.save_narwhal(&again).unwrap();
    let reopened = Document::open_narwhal(&again).unwrap();
    let kept = master_of(&reopened, copy_id);
    assert_eq!(kept.bintools, moved_bytes);
    exact(kept, BODY_VOLUME, &faces, "reopened copy");
}
