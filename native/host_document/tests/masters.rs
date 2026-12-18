// SPDX-License-Identifier: GPL-3.0-or-later
//! Gate 6 equivalent: exact masters and recipes survive save + reload (.narwhal), through
//! Undo, copies and refusals.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::{
    Document, Id, Master, NarwhalContract, ANALYTIC_MASTER, MASTER_DIGEST_KEY, MASTER_KEY,
    RECIPE_KEY, REPRESENTATION_KEY,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

fn contract() -> NarwhalContract {
    let Value::Object(m) = json!({
        "format": "Narwhal 3D Document", "schema": 1, "summary_codec": "schema1-v1",
        "document_member": "document.3dm", "master_encoding": "OCCT BinTools",
        "occt_version": "8.0.1", "bintools_format": 3
    }) else {
        unreachable!()
    };
    NarwhalContract(m)
}

fn summary() -> Map<String, Value> {
    let Value::Object(m) = json!({
        "wrapper_type": "TopoDS_Solid", "shape_enum": 2, "airtight": true,
        "face_types": {"PLANE": 6}, "bounds": [0.0, 0.0, 0.0, 10.0, 10.0, 10.0], "volume": 1000.0
    }) else {
        unreachable!()
    };
    m
}

/// The fixture, with an exact master on the box (whose proxy declares analytic-master).
fn with_master(s: &Scratch) -> (Document, Master) {
    let src = s.file("fixture.3dm");
    narwhal_host_document::testing::write_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    doc.set_narwhal_contract(contract());
    // Opaque bytes stand in for OCCT BinTools: this crate never decodes a master.
    let bytes: Vec<u8> = (0..4096u32).map(|i| (i * 31 % 251) as u8).collect();
    let master = Master::new(Arc::from(bytes), summary());
    let mut boxed = doc.object(oid(5)).unwrap().clone();
    boxed.master = Some(master.clone());
    let mut tx = doc.begin("Bind master");
    tx.replace_object(boxed).unwrap();
    tx.commit();
    (doc, master)
}

#[test]
fn master_and_recipe_survive_save_and_reload() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("m1");
    let (mut doc, master) = with_master(&s);
    let out = s.file("a.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    let b = again.object(oid(5)).unwrap();
    let m = b.master.as_ref().expect("master survives");
    assert_eq!(m.bintools, master.bintools);
    assert_eq!(m.sha256, master.sha256);
    assert_eq!(*m.summary, *master.summary);
    assert_eq!(b.geometry.user_string(MASTER_DIGEST_KEY).unwrap().len(), 64);
    assert_eq!(
        b.geometry.recipe(),
        doc.object(oid(5)).unwrap().geometry.recipe()
    );
    assert_eq!(
        b.geometry.user_string(REPRESENTATION_KEY),
        Some(ANALYTIC_MASTER)
    );
    // the analytic cylinder keeps its recipe without a master
    assert!(again
        .object(oid(4))
        .unwrap()
        .geometry
        .recipe()
        .unwrap()
        .contains("cylinder"));
    assert!(again.object(oid(4)).unwrap().master.is_none());
    assert_eq!(again.narwhal_contract(), Some(&contract()));
    // a second save of the reopened file reopens identically (fixed point)
    let mut again = again;
    let out2 = s.file("b.narwhal");
    again.save_narwhal(&out2).unwrap();
    let third = Document::open_narwhal(&out2).unwrap();
    assert_eq!(
        third.objects().cloned().collect::<Vec<_>>(),
        again.objects().cloned().collect::<Vec<_>>()
    );
}

#[test]
fn deleted_master_comes_back_with_undo_and_is_saved() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("m2");
    let (mut doc, master) = with_master(&s);
    let mut tx = doc.begin("Delete");
    tx.delete_object(oid(5)).unwrap();
    tx.commit();
    doc.undo().unwrap();
    let out = s.file("u.narwhal");
    doc.save_narwhal(&out).unwrap();
    assert_eq!(
        Document::open_narwhal(&out)
            .unwrap()
            .object(oid(5))
            .unwrap()
            .master
            .as_ref()
            .unwrap()
            .bintools,
        master.bintools
    );
    // and undoing the binding itself leaves an analytic-master proxy without a master: refused
    doc.undo().unwrap();
    let err = doc.save_narwhal(&s.file("bad.narwhal")).unwrap_err();
    assert!(
        err.message()
            .contains("claims an exact master but none is registered"),
        "{err}"
    );
    assert!(
        !s.file("bad.narwhal").exists(),
        "a refused save writes nothing"
    );
}

#[test]
fn copied_master_is_rekeyed_and_both_survive() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("m3");
    let (mut doc, master) = with_master(&s);
    let copy = doc.duplicate_object(oid(5)).unwrap();
    let copy_id = copy.id;
    let key_a = doc
        .object(oid(5))
        .unwrap()
        .geometry
        .user_string(MASTER_KEY)
        .unwrap()
        .to_owned();
    let key_b = copy.geometry.user_string(MASTER_KEY).unwrap().to_owned();
    assert_ne!(key_a, key_b, "a key resolves to one master only");
    let mut tx = doc.begin("Copy");
    tx.add_object(copy).unwrap();
    tx.commit();
    let out = s.file("c.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    for id in [oid(5), copy_id] {
        assert_eq!(
            again.object(id).unwrap().master.as_ref().unwrap().bintools,
            master.bintools
        );
    }
    assert_eq!(
        again
            .object(copy_id)
            .unwrap()
            .geometry
            .user_string(MASTER_KEY),
        Some(key_b.as_str())
    );
    assert_eq!(
        again.object(copy_id).unwrap().geometry.recipe(),
        again.object(oid(5)).unwrap().geometry.recipe()
    );
}

#[test]
fn master_on_an_undeclared_proxy_is_refused() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("m4");
    let (mut doc, master) = with_master(&s);
    let mut cyl = doc.object(oid(4)).unwrap().clone();
    cyl.master = Some(master);
    let mut tx = doc.begin("Bad");
    tx.replace_object(cyl).unwrap();
    tx.commit();
    let err = doc.save_narwhal(&s.file("x.narwhal")).unwrap_err();
    assert!(
        err.message().contains("has an exact master but declares"),
        "{err}"
    );
}

#[test]
fn recipe_edit_is_one_undo_record_and_survives() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("m5");
    let (mut doc, _) = with_master(&s);
    let edited = doc
        .with_geometry_user_string(
            oid(4),
            RECIPE_KEY,
            Some("{\"kind\":\"cylinder\",\"radius\":6.0}"),
        )
        .unwrap();
    let mut tx = doc.begin("Edit recipe");
    tx.replace_object(edited).unwrap();
    assert!(tx.commit());
    let out = s.file("r.narwhal");
    doc.save_narwhal(&out).unwrap();
    assert_eq!(
        Document::open_narwhal(&out)
            .unwrap()
            .object(oid(4))
            .unwrap()
            .geometry
            .recipe(),
        Some("{\"kind\":\"cylinder\",\"radius\":6.0}")
    );
    doc.undo().unwrap();
    assert!(doc
        .object(oid(4))
        .unwrap()
        .geometry
        .recipe()
        .unwrap()
        .contains("10.0"));
}

/// An app-written .narwhal (NARWHAL_HOSTDOC_NARWHAL_FILE) opens with its masters verified and
/// saves to a file that reopens identically.
#[test]
fn app_written_narwhal_round_trips() {
    if !require_opennurbs() {
        return;
    }
    let Some(file) = std::env::var_os("NARWHAL_HOSTDOC_NARWHAL_FILE") else {
        eprintln!("skipped: NARWHAL_HOSTDOC_NARWHAL_FILE not set");
        return;
    };
    let s = Scratch::new("app");
    let mut doc = Document::open_narwhal(std::path::Path::new(&file)).unwrap();
    let masters = doc.objects().filter(|o| o.master.is_some()).count();
    let mut checked = 0;
    let mut moved_checked = 0;
    if narwhal_host_document::geometry_core_available() {
        for o in doc.objects() {
            if let Some(m) = &o.master {
                // The app's own Open admission (narwhal_document._hydrate_load): topology and
                // face types exact, volume within 1e-10 and bounds within 1e-9 relative. (A
                // master measured before BinTools serialization differs in the last ULP.)
                let ours = Master::measure(m.bintools.clone()).unwrap().summary;
                let theirs = &m.summary;
                for k in ["shape_enum", "airtight", "face_types"] {
                    assert_eq!(ours[k], theirs[k], "{:?}: {k}", o.id);
                }
                let close = |a: &Value, b: &Value, rel: f64| match (a.as_f64(), b.as_f64()) {
                    (Some(a), Some(b)) => (a - b).abs() <= rel * b.abs().max(1.0),
                    _ => a == b,
                };
                assert!(
                    close(&ours["volume"], &theirs["volume"], 1e-10),
                    "{:?}: volume",
                    o.id
                );
                for (a, b) in ours["bounds"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .zip(theirs["bounds"].as_array().unwrap())
                {
                    assert!(close(a, b, 1e-9), "{:?}: bounds {a} vs {b}", o.id);
                }
                checked += 1;
                // gate 5 on real masters: moved, the proxy and master stay together within the
                // app's Open admission tolerance (max(1e-7, 10 x document tolerance)).
                let tol = (doc.units().1 * 10.0).max(1e-7);
                let proxy_before =
                    narwhal_host_document::geometry_facts(&doc.geometry_archive(o.id).unwrap())
                        .unwrap()
                        .0;
                let master_before: Vec<f64> = ours["bounds"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_f64().unwrap())
                    .collect();
                if proxy_before
                    .iter()
                    .zip(&master_before)
                    .all(|(a, b)| (a - b).abs() <= tol)
                {
                    let mv = [
                        1.0, 0.0, 0.0, 37.5, 0.0, 1.0, 0.0, -12.25, 0.0, 0.0, 1.0, 3.0, 0.0, 0.0,
                        0.0, 1.0,
                    ];
                    let moved = doc.transformed_object(o.id, &mv).unwrap();
                    let p = narwhal_host_document::geometry_facts(match &moved.geometry.payload {
                        narwhal_host_document::Payload::Archive(b) => b,
                        _ => unreachable!(),
                    })
                    .unwrap()
                    .0;
                    let mb: Vec<f64> = moved.master.as_ref().unwrap().summary["bounds"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_f64().unwrap())
                        .collect();
                    for (a, b) in p.iter().zip(&mb) {
                        assert!(
                            (a - b).abs() <= tol,
                            "{:?}: moved proxy {a} vs master {b}",
                            o.id
                        );
                    }
                    moved_checked += 1;
                }
            }
        }
    }
    let out = s.file("app.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    assert_eq!(
        again.objects().cloned().collect::<Vec<_>>(),
        doc.objects().cloned().collect::<Vec<_>>()
    );
    eprintln!("app file: {} objects, {masters} masters round-tripped, {checked} summaries re-measured natively, {moved_checked} moved coherently", doc.object_ids().len());
}

/// A master whose bytes do not match the manifest's SHA-256 is refused, not attached.
#[test]
fn master_with_a_wrong_digest_is_refused() {
    if !require_opennurbs() {
        return;
    }
    use narwhal_document_core::container;
    let s = Scratch::new("m7");
    let (mut doc, _) = with_master(&s);
    let good = s.file("g.narwhal");
    doc.save_narwhal(&good).unwrap();
    let tree = s.file("tree");
    container::unpack(&good, &tree).unwrap();
    let uuid = oid(5).to_uuid_string();
    let member = tree.join(format!("masters/{uuid}.brep"));
    let mut bytes = std::fs::read(&member).unwrap();
    bytes[100] ^= 0xff;
    std::fs::write(&member, bytes).unwrap();
    let bad = s.file("b.narwhal");
    container::pack(&tree, &bad).unwrap();
    let err = Document::open_narwhal(&bad).err().expect("refused");
    assert!(
        err.message().contains("does not match its SHA-256"),
        "{err}"
    );
}
