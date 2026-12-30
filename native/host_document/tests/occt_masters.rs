// SPDX-License-Identifier: GPL-3.0-or-later
//! Gate 5 (coherence) and gate 6 (round trip) for REAL OCCT masters moved, copied and created
//! by the host through native/geometry_core.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::{
    brep_signed_volume, build, geometry_core_available, geometry_facts, testing, Document, Id,
    Master, DOCUMENT_FORM_KEY, MASTER_DIGEST_KEY, MASTER_KEY, RECIPE_KEY, REPRESENTATION_KEY,
};
use serde_json::Value;
use std::sync::Arc;

extern "C" {
    fn narwhal_geometry_core_make_box_brep(
        dx: f64,
        dy: f64,
        dz: f64,
        out: *mut u8,
        capacity: usize,
    ) -> i64;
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

/// An exact OCCT shape replayed from a recipe by geometry_core.
fn replay(recipe: &str) -> Arc<[u8]> {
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
        assert_eq!(
            narwhal_geometry_core_recipe_replay_v1(
                recipe.as_ptr(),
                recipe.len(),
                0,
                b.as_mut_ptr(),
                b.len(),
                std::ptr::null_mut(),
                0
            ),
            n
        );
        b.into()
    }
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

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

const MOVE: [f64; 16] = [
    1.0, 0.0, 0.0, 100.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, -5.0, 0.0, 0.0, 0.0, 1.0,
];

/// The fixture opened as .3dm (NO .narwhal contract) with a real OCCT master on the box.
fn doc(s: &Scratch) -> Document {
    let src = s.file("fixture.3dm");
    narwhal_host_document::testing::write_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let mut boxed = doc.object(oid(5)).unwrap().clone();
    boxed.master = Some(Master::measure(occt_box()).unwrap());
    let mut tx = doc.begin("Bind");
    tx.replace_object(boxed).unwrap();
    tx.commit();
    doc
}

fn bounds(m: &Master) -> Vec<f64> {
    m.summary["bounds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect()
}

/// gate 5: the master's exact bounds are where the proxy is.
fn coherent(doc: &Document, id: Id) {
    let o = doc.object(id).unwrap();
    let proxy = geometry_facts(&doc.geometry_archive(id).unwrap())
        .unwrap()
        .0;
    let master = Master::measure(o.master.as_ref().unwrap().bintools.clone()).unwrap();
    assert_eq!(bounds(&master), proxy.to_vec(), "master follows proxy");
    assert_eq!(
        *master.summary,
        *o.master.as_ref().unwrap().summary,
        "summary is the master's own"
    );
}

#[test]
fn measured_summary_is_the_apps_schema1_record() {
    if !ready() {
        return;
    }
    let m = Master::measure(occt_box()).unwrap();
    let want: Value = serde_json::json!({"wrapper_type": "TopoDS_Shape", "shape_enum": 2, "airtight": true,
        "face_types": {"PLANE": 6}, "bounds": [0.0, 0.0, 0.0, 10.0, 10.0, 10.0],
        // MEASURED: the app's document_schema1_volume (OCP, eps 1e-13) gives exactly this
        "volume": 999.9999999999998});
    assert_eq!(Value::Object(m.summary.as_ref().clone()), want);
}

#[test]
fn open_and_curved_masters_are_summarized_as_the_app_does() {
    if !ready() {
        return;
    }
    let face = Master::measure(replay(r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[9,0,0],[9,9,0],[0,9,0],[0,0,0]]}]]}"#)).unwrap();
    assert_eq!(face.summary["airtight"], false);
    assert_eq!(
        face.summary["volume"],
        Value::Null,
        "an open shape has no volume"
    );
    assert_eq!(face.summary["face_types"], serde_json::json!({"PLANE": 1}));
    let cyl = Master::measure(replay(r#"{"kind":"cylinder","radius":3,"height":5}"#)).unwrap();
    assert_eq!(cyl.summary["airtight"], true);
    assert_eq!(
        cyl.summary["face_types"],
        serde_json::json!({"CYLINDER": 1, "PLANE": 2})
    );
    let v = cyl.summary["volume"].as_f64().unwrap();
    assert!((v - std::f64::consts::PI * 45.0).abs() < 1e-9, "{v}");
}

#[test]
fn moving_a_master_moves_master_key_summary_and_recipe_together() {
    if !ready() {
        return;
    }
    let s = Scratch::new("o1");
    let mut doc = doc(&s);
    let before = doc.object(oid(5)).unwrap().clone();
    let moved = doc.transformed_object(oid(5), &MOVE).unwrap();
    assert_ne!(
        moved.master.as_ref().unwrap().bintools,
        before.master.as_ref().unwrap().bintools
    );
    assert_ne!(
        moved.geometry.user_string(MASTER_KEY),
        before.geometry.user_string(MASTER_KEY),
        "fresh key"
    );
    assert_eq!(
        bounds(moved.master.as_ref().unwrap()),
        [100.0, 0.0, -5.0, 110.0, 10.0, 5.0]
    );
    let recipe: Value = serde_json::from_str(moved.geometry.recipe().unwrap()).unwrap();
    let x: Vec<f64> = recipe["xform"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert_eq!(x, MOVE.to_vec(), "recipe xform = move @ identity");
    assert_eq!(recipe["kind"], "box");
    let mut tx = doc.begin("Move");
    tx.replace_object(moved.clone()).unwrap();
    tx.commit();
    coherent(&doc, oid(5));
    let out = s.file("moved.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    coherent(&again, oid(5));
    assert_eq!(again.object(oid(5)).unwrap().master, moved.master);
    assert_eq!(
        again.object_ids(),
        doc.object_ids(),
        "the moved object keeps its place"
    );
    // Undo puts master, key and recipe back together
    doc.undo().unwrap();
    assert_eq!(*doc.object(oid(5)).unwrap(), before);
    coherent(&doc, oid(5));
}

#[test]
fn a_second_move_composes_and_rotation_is_exact() {
    if !ready() {
        return;
    }
    let s = Scratch::new("o2");
    let mut doc = doc(&s);
    let once = doc.transformed_object(oid(5), &MOVE).unwrap();
    let mut tx = doc.begin("Move");
    tx.replace_object(once).unwrap();
    tx.commit();
    // 90 degrees about z
    let rot = [
        0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let twice = doc.transformed_object(oid(5), &rot).unwrap();
    assert_eq!(
        bounds(twice.master.as_ref().unwrap()),
        [-10.0, 100.0, -5.0, 0.0, 110.0, 5.0]
    );
    let recipe: Value = serde_json::from_str(twice.geometry.recipe().unwrap()).unwrap();
    let x: Vec<f64> = recipe["xform"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert_eq!(
        x,
        vec![0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 100.0, 0.0, 0.0, 1.0, -5.0, 0.0, 0.0, 0.0, 1.0]
    );
    assert_eq!(
        twice.master.as_ref().unwrap().summary["volume"]
            .as_f64()
            .unwrap()
            .round(),
        1000.0
    );
}

#[test]
fn non_uniform_scale_makes_an_exact_elliptic_nurbs_master() {
    if !ready() {
        return;
    }
    let s = Scratch::new("o3");
    let mut doc = doc(&s);
    let (r, h) = (5.0_f64, 10.0_f64);
    let tagged = doc
        .with_geometry_user_string(oid(4), REPRESENTATION_KEY, Some("analytic-master"))
        .unwrap();
    let mut tx = doc.begin("Tag");
    tx.replace_object(tagged).unwrap();
    tx.commit();
    let tagged = doc
        .with_geometry_user_string(oid(4), MASTER_KEY, Some("cyl-1"))
        .unwrap();
    let mut cyl = tagged;
    // the fixture's ON_BrepCylinder (a revolution surface) at centre (25,5,0), replayed exactly
    let at = r#"{"kind":"cylinder","radius":5.0,"height":10.0,"xform":[1,0,0,25,0,1,0,5,0,0,1,0,0,0,0,1]}"#;
    cyl.master = Some(Master::measure(replay(at)).unwrap());
    assert_eq!(
        bounds(cyl.master.as_ref().unwrap()),
        [20.0, 0.0, 0.0, 30.0, 10.0, 10.0]
    );
    let mut tx = doc.begin("Bind");
    tx.replace_object(cyl).unwrap();
    tx.commit();
    // 2x in X about the cylinder's axis (x = 25): a non-similarity
    let stretch = [
        2.0, 0.0, 0.0, -25.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let scaled = doc.transformed_object(oid(4), &stretch).unwrap();
    let m = scaled.master.as_ref().unwrap();
    assert_eq!(m.summary["airtight"], Value::Bool(true), "still a solid");
    let faces = &m.summary["face_types"];
    assert_eq!(
        faces["BSPLINE"].as_u64(),
        Some(1),
        "one exact elliptic NURBS face, not facets: {faces}"
    );
    assert_eq!(faces["PLANE"].as_u64(), Some(2), "{faces}");
    assert_eq!(faces.as_object().unwrap().len(), 2, "{faces}");
    let v = m.summary["volume"].as_f64().unwrap();
    let want = std::f64::consts::PI * r * r * h * 2.0;
    assert!(((v - want) / want).abs() < 1e-9, "volume {v} vs {want}");
    let mb = bounds(m);
    for (got, want) in mb.iter().zip([15.0, 0.0, 0.0, 35.0, 10.0, 10.0]) {
        assert!((got - want).abs() < 1e-6, "master bounds {mb:?}");
    }
    let recipe: Value = serde_json::from_str(scaled.geometry.recipe().unwrap()).unwrap();
    let x: Vec<f64> = recipe["xform"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert_eq!(x, stretch.to_vec());
    // the proxy is exact NURBS too, and coherent with the master
    let mut tx = doc.begin("Scale");
    tx.replace_object(scaled).unwrap();
    tx.commit();
    let proxy = geometry_facts(&doc.geometry_archive(oid(4)).unwrap())
        .unwrap()
        .0;
    for (p, q) in proxy.iter().zip(&mb) {
        assert!((p - q).abs() < 1e-6, "proxy {proxy:?} vs master {mb:?}");
    }
    let out = s.file("scaled.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    let (a, b) = (
        again.object(oid(4)).unwrap().master.as_ref().unwrap(),
        doc.object(oid(4)).unwrap().master.as_ref().unwrap(),
    );
    assert!(
        a.sha256 == b.sha256 && a.bintools == b.bintools,
        "the exact master survives save and reopen"
    );
    assert_eq!(a.summary["face_types"], b.summary["face_types"]);
}

#[test]
fn singular_transform_of_a_master_is_refused_by_name() {
    if !ready() {
        return;
    }
    let s = Scratch::new("o3s");
    let doc = doc(&s);
    let flat = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let err = doc.transformed_object(oid(5), &flat).unwrap_err();
    assert!(err.message().contains("singular"), "{err}");
}

#[test]
fn copy_then_move_gives_two_independent_masters() {
    if !ready() {
        return;
    }
    let s = Scratch::new("o4");
    let mut doc = doc(&s);
    let copy = doc.duplicate_object(oid(5)).unwrap();
    let id = copy.id;
    let mut tx = doc.begin("Copy");
    tx.add_object(copy).unwrap();
    tx.commit();
    let moved = doc.transformed_object(id, &MOVE).unwrap();
    let mut tx = doc.begin("Move");
    tx.replace_object(moved).unwrap();
    tx.commit();
    coherent(&doc, oid(5));
    coherent(&doc, id);
    let out = s.file("copy.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    assert_eq!(
        bounds(again.object(oid(5)).unwrap().master.as_ref().unwrap()),
        [0.0, 0.0, 0.0, 10.0, 10.0, 10.0]
    );
    assert_eq!(
        bounds(again.object(id).unwrap().master.as_ref().unwrap()),
        [100.0, 0.0, -5.0, 110.0, 10.0, 5.0]
    );
}

#[test]
fn new_narwhal_without_an_opened_contract_round_trips() {
    if !ready() {
        return;
    }
    let s = Scratch::new("o5");
    let mut doc = doc(&s);
    assert!(doc.narwhal_contract().is_none());
    let out = s.file("new.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    let c = &again.narwhal_contract().unwrap().0;
    assert_eq!(c["occt_version"], "8.0.1.0");
    assert_eq!(c["bintools_format"], 4);
    assert_eq!(c["schema"], 1);
    assert_eq!(
        again.object(oid(5)).unwrap().master,
        doc.object(oid(5)).unwrap().master
    );
}

/// A `native_master_ref` recipe stays a ref only where it names the object's own master;
/// otherwise its exact bytes are embedded (a moved master, a .3dm save).
#[test]
fn master_refs_are_kept_or_embedded() {
    if !ready() {
        return;
    }
    let s = Scratch::new("o6");
    let mut doc = doc(&s);
    let sha = narwhal_host_document::testing::sha256_hex(
        &doc.object(oid(5))
            .unwrap()
            .master
            .as_ref()
            .unwrap()
            .bintools,
    );
    let r = format!("{{\"encoding\": \"OCCT BinTools\", \"kind\": \"native_master_ref\", \"sha256\": \"{sha}\", \"wrapper_type\": \"TopoDS_Solid\"}}");
    let o = doc
        .with_geometry_user_string(oid(5), RECIPE_KEY, Some(&r))
        .unwrap();
    let mut tx = doc.begin("Ref");
    tx.replace_object(o).unwrap();
    tx.commit();
    let kept = s.file("kept.narwhal");
    doc.save_narwhal(&kept).unwrap();
    let again = Document::open_narwhal(&kept).unwrap();
    assert_eq!(
        again.narwhal_contract().unwrap().0["schema"],
        2,
        "a kept ref is schema 2"
    );
    assert_eq!(
        again.object(oid(5)).unwrap().geometry.recipe(),
        Some(r.as_str())
    );
    assert!(again
        .object(oid(5))
        .unwrap()
        .geometry
        .user_string(MASTER_DIGEST_KEY)
        .is_some());
    // .3dm: the bytes do not travel, so the ref is embedded
    doc.save_3dm(&s.file("ref.3dm")).unwrap();
    let flat = Document::open_3dm(&s.file("ref.3dm")).unwrap();
    let embedded: Value =
        serde_json::from_str(flat.object(oid(5)).unwrap().geometry.recipe().unwrap()).unwrap();
    assert_eq!(embedded["kind"], "native_master");
    assert!(embedded.get("sha256").is_none());
    // moved: the ref names the OLD bytes, which are embedded with the composed xform
    let moved = doc.transformed_object(oid(5), &MOVE).unwrap();
    let mut tx = doc.begin("Move");
    tx.replace_object(moved).unwrap();
    tx.commit();
    let out = s.file("moved.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    assert_eq!(again.narwhal_contract().unwrap().0["schema"], 1);
    let rec: Value =
        serde_json::from_str(again.object(oid(5)).unwrap().geometry.recipe().unwrap()).unwrap();
    assert_eq!(rec["kind"], "native_master");
    assert_eq!(rec["xform"][3], 100.0);
}

/// A boolean master enters as a new object with the app's triangulated display proxy;
/// it saves and reopens in host_document as the one object, honestly tagged as an
/// analytic master with its master bound.
#[test]
fn triangulated_fallback_round_trips_with_the_apps_proxy() {
    if !ready() {
        return;
    }
    let recipe = r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":20,"dy":20,"dz":6},"b":{"kind":"cylinder","radius":3,"height":10,"xform":[1,0,0,10,0,1,0,10,0,0,1,-2,0,0,0,1]}}"#;
    let master = Master::measure(replay(recipe)).unwrap();
    assert_eq!(master.summary["airtight"], Value::Bool(true));
    let mut doc = Document::new().unwrap();
    let object = narwhal_host_document::testing::object_from_master_triangulated(
        &doc,
        master.clone(),
        doc.layers()[0].id,
        Some(recipe),
    )
    .unwrap();
    let g = &object.geometry;
    assert_eq!(g.class, "ON_Brep");
    assert_eq!(g.user_string(REPRESENTATION_KEY), Some("analytic-master"));
    assert_eq!(g.user_string(DOCUMENT_FORM_KEY), Some("triangulated"));
    assert_eq!(g.recipe(), Some(recipe));
    let key = g.user_string(MASTER_KEY).unwrap();
    assert!(key.starts_with("m-") && key.len() == 34, "{key}");
    let id = object.id;
    let mut tx = doc.begin("Boolean");
    tx.add_object(object).unwrap();
    tx.commit();
    let (bbox, faces, solid) = geometry_facts(&doc.geometry_archive(id).unwrap()).unwrap();
    assert!(
        solid,
        "the welded proxy is a closed solid, as rhino3dm's CreateFromMesh makes it"
    );
    assert!(faces > 12, "one planar face per display triangle: {faces}");
    // document_proxy.proxy_triangles' rule: every face is a degree-1 2x2 patch with one
    // collapsed corner (Brep.CreateFromMesh without trimmed triangles), never a trimmed plane
    let narwhal_host_document::display::DisplayGeometry::Brep { faces: shown, .. } =
        doc.display(id).unwrap()
    else {
        panic!("the proxy is not a brep")
    };
    for f in &shown {
        assert_eq!(
            (f.surface.order, f.surface.count, f.loops.len()),
            ([2, 2], [2, 2], 1)
        );
        let mut corners: Vec<[u64; 3]> = f
            .surface
            .cvs
            .chunks(4)
            .map(|c| [c[0].to_bits(), c[1].to_bits(), c[2].to_bits()])
            .collect();
        corners.sort();
        corners.dedup();
        assert_eq!(
            corners.len(),
            3,
            "a triangle is a bilinear patch with one collapsed corner"
        );
    }
    let mb = bounds(&master);
    for (p, m) in bbox.iter().zip(&mb) {
        assert!((p - m).abs() <= 1e-7, "proxy {bbox:?} vs master {mb:?}");
    }
    let s = Scratch::new("o-proxy");
    let out = s.file("boolean.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    let o = again.object(id).unwrap();
    assert_eq!(o.master.as_ref().unwrap().sha256, master.sha256);
    assert_eq!(
        o.geometry.user_string(MASTER_DIGEST_KEY).map(str::to_owned),
        Some(narwhal_host_document::testing::sha256_hex(&master.bintools))
    );
    coherent_within(&again, id, 1e-7);
    // The reopened document holds exactly one object, honestly tagged as an analytic
    // master with its master bound (the app's honesty_problem / representation_of).
    assert_eq!(again.objects().count(), 1);
    assert_eq!(
        o.geometry.user_string(REPRESENTATION_KEY),
        Some("analytic-master")
    );
    assert!(o.geometry.user_string(MASTER_KEY).is_some());
}

fn coherent_within(doc: &Document, id: Id, tol: f64) {
    let o = doc.object(id).unwrap();
    let proxy = geometry_facts(&doc.geometry_archive(id).unwrap())
        .unwrap()
        .0;
    let master = bounds(o.master.as_ref().unwrap());
    for (p, m) in proxy.iter().zip(&master) {
        assert!((p - m).abs() <= tol, "proxy {proxy:?} vs master {master:?}");
    }
}

/// A solid with a master and NO recipe whose document form is the triangulated stand-in
/// moves: the master moves exactly, and the stand-in is rebuilt from the moved master (the
/// exact form when it builds) instead of transforming the triangles. It saves, reopens and
/// stays coherent.
#[test]
fn a_recipe_less_master_with_a_triangulated_stand_in_moves() {
    if !ready() {
        return;
    }
    let recipe = r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":20,"dy":20,"dz":6},"b":{"kind":"cylinder","radius":3,"height":10,"xform":[1,0,0,10,0,1,0,10,0,0,1,-2,0,0,0,1]}}"#;
    let master = Master::measure(replay(recipe)).unwrap();
    let mut doc = Document::new().unwrap();
    let object = narwhal_host_document::testing::object_from_master_triangulated(
        &doc,
        master.clone(),
        doc.layers()[0].id,
        None,
    )
    .unwrap();
    assert_eq!(object.geometry.recipe(), None);
    assert_eq!(
        object.geometry.user_string(DOCUMENT_FORM_KEY),
        Some("triangulated")
    );
    let old_key = object.geometry.user_string(MASTER_KEY).unwrap().to_owned();
    let id = object.id;
    let mut tx = doc.begin("Add");
    tx.add_object(object).unwrap();
    tx.commit();
    let moved = doc.transformed_object(id, &MOVE).unwrap();
    let m = moved.master.clone().unwrap();
    let (b0, b1) = (bounds(&master), bounds(&m));
    let expect: Vec<f64> = b0
        .iter()
        .enumerate()
        .map(|(i, v)| v + [100.0, 0.0, -5.0][i % 3])
        .collect();
    for (a, b) in b1.iter().zip(&expect) {
        assert!((a - b).abs() < 1e-9, "master {b1:?} vs {expect:?}");
    }
    let g = &moved.geometry;
    assert_eq!(
        g.user_string(DOCUMENT_FORM_KEY),
        Some("exact"),
        "rebuilt from the master, exact when it builds"
    );
    assert_eq!(g.user_string(REPRESENTATION_KEY), Some("analytic-master"));
    assert_eq!(g.recipe(), None);
    assert_ne!(g.user_string(MASTER_KEY), Some(old_key.as_str()));
    let mut tx = doc.begin("Move");
    tx.replace_object(moved).unwrap();
    tx.commit();
    coherent_within(&doc, id, 1e-7);
    let (_, faces, solid) = geometry_facts(&doc.geometry_archive(id).unwrap()).unwrap();
    assert!(
        solid && faces == 7,
        "the drilled box: 7 exact faces, closed ({faces}, {solid})"
    );
    let s = Scratch::new("o-norecipe");
    let out = s.file("moved.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    assert_eq!(
        again.object(id).unwrap().master.as_ref().unwrap().sha256,
        m.sha256
    );
    coherent_within(&again, id, 1e-7);
}

#[test]
fn recovery_retains_exact_archives_masters_recipes_and_live_history() {
    assert!(narwhal_host_document::opennurbs_available());
    assert!(geometry_core_available());
    let s = Scratch::new("exact-recovery");
    let mut doc = doc(&s);
    let moved = doc.transformed_object(oid(5), &MOVE).unwrap();
    let mut tx = doc.begin("Move before crash");
    tx.replace_object(moved).unwrap();
    tx.commit();
    let expected = doc.object(oid(5)).unwrap().clone();
    let archive = doc.geometry_archive(oid(5)).unwrap();
    // Saving adds archive-version/master-digest metadata. Compare recovery to an
    // independent ordinary save of the same snapshot, not the pre-save encoding.
    let control_path = s.file("control.narwhal");
    doc.narwhal_snapshot()
        .unwrap()
        .0
        .write(&control_path)
        .unwrap();
    let control = Document::open_narwhal(&control_path).unwrap();
    let saved_archive = control.geometry_archive(oid(5)).unwrap();
    let history = doc.undo_count();

    let folder = s.file("recovery");
    let mut auto = narwhal_host_document::autosave::Autosave::new(
        narwhal_host_document::autosave::AutosaveSettings {
            minutes: 1.0,
            folder: folder.clone(),
            keep: narwhal_host_document::autosave::KEEP,
        },
        &doc,
    )
    .unwrap();
    auto.save_now(&doc).unwrap();
    assert_eq!(doc.undo_count(), history);
    doc.undo().unwrap();
    doc.redo().unwrap();
    assert_eq!(doc.geometry_archive(oid(5)).unwrap(), archive);
    assert_eq!(
        doc.object(oid(5))
            .unwrap()
            .master
            .as_ref()
            .unwrap()
            .bintools,
        expected.master.as_ref().unwrap().bintools
    );
    drop(auto); // crash: no clean-exit cleanup
    let pending = narwhal_host_document::autosave::pending_recoveries(&folder).unwrap();
    let recovered = Document::open_recovery(&pending[0]).unwrap();
    let actual = recovered.object(oid(5)).unwrap();
    assert_eq!(recovered.geometry_archive(oid(5)).unwrap(), saved_archive);
    assert_eq!(
        actual.master.as_ref().unwrap().bintools,
        expected.master.as_ref().unwrap().bintools
    );
    assert_eq!(
        actual.master.as_ref().unwrap().summary,
        expected.master.as_ref().unwrap().summary
    );
    assert_eq!(actual.attributes, expected.attributes);
    assert_eq!(actual.geometry.recipe(), expected.geometry.recipe());
    assert_eq!(
        recovered.undo_count(),
        0,
        "recovery starts a fresh history by contract"
    );
    assert!(recovered.is_modified());
    coherent(&recovered, oid(5));
}

fn exact_faces(geometry: Arc<[u8]>) -> Master {
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let o = doc.new_object(geometry, layer).unwrap();
    let mut tx = doc.begin("Add");
    let id = tx.add_object(o).unwrap();
    tx.commit();
    doc.exact_master(id).unwrap()
}

#[test]
fn bare_opennurbs_box_imports_as_six_exact_planes() {
    if !ready() {
        return;
    }
    // an oblique parallelepiped: every face planar, none axis-aligned
    let c = [
        [0.0, 0.0, 0.0],
        [2.0, 0.5, 0.0],
        [2.5, 3.5, 0.0],
        [0.5, 3.0, 0.0],
        [0.25, 0.5, 4.0],
        [2.25, 1.0, 4.0],
        [2.75, 4.0, 4.0],
        [0.75, 3.5, 4.0],
    ];
    let m = exact_faces(build::brep_box(c).unwrap());
    assert_eq!(m.summary["face_types"], serde_json::json!({"PLANE": 6}));
    assert_eq!(m.summary["airtight"], Value::Bool(true));
    // base parallelogram area |(2,0.5) x (0.5,3)| = 5.75, height 4
    let v = m.summary["volume"].as_f64().unwrap();
    assert!((v - 23.0).abs() < 1e-9, "volume {v}");
}

#[test]
fn curved_bilinear_face_stays_exact_nurbs() {
    if !ready() {
        return;
    }
    let patch = |z11: f64| {
        let cv = [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, z11];
        let s = build::nurbs_surface(false, [2, 2], [2, 2], &cv, &[0.0, 1.0], &[0.0, 1.0]).unwrap();
        exact_faces(build::brep_from_surface(&s).unwrap()).summary["face_types"].clone()
    };
    assert_eq!(
        patch(0.0),
        serde_json::json!({"PLANE": 1}),
        "a flat patch is its plane"
    );
    assert_eq!(
        patch(1e-3),
        serde_json::json!({"BSPLINE": 1}),
        "a twisted patch is never flattened"
    );
}

#[test]
fn trimmed_plane_faces_import_as_exact_planes() {
    if !ready() {
        return;
    }
    // ON_PlaneSurface caps (NHF plane kind) trimmed by a square and a rational circle
    let square = build::nurbs_curve(
        3,
        false,
        2,
        5,
        &[
            0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 10.0, 10.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0, 0.0,
        ],
        &[0.0, 1.0, 2.0, 3.0, 4.0],
    )
    .unwrap();
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let (cx, cy, r) = (6.0, 4.0, 2.0);
    let mut cv = Vec::new();
    for (i, (x, y)) in [
        (1.0, 0.0),
        (1.0, 1.0),
        (0.0, 1.0),
        (-1.0, 1.0),
        (-1.0, 0.0),
        (-1.0, -1.0),
        (0.0, -1.0),
        (1.0, -1.0),
        (1.0, 0.0),
    ]
    .iter()
    .enumerate()
    {
        let wt = if i % 2 == 1 { w } else { 1.0 };
        cv.extend_from_slice(&[(cx + r * x) * wt, (cy + r * y) * wt, 0.0, wt]);
    }
    let circle = build::nurbs_curve(
        3,
        true,
        3,
        9,
        &cv,
        &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
    )
    .unwrap();
    let m = exact_faces(build::extrusion(&square, &[&circle], 3.0).unwrap());
    let faces = &m.summary["face_types"];
    assert_eq!(m.summary["airtight"], Value::Bool(true));
    // the hole's side stays its exact NURBS surface: only planes become planes
    assert_eq!(faces, &serde_json::json!({"BSPLINE": 1, "PLANE": 6}));
    let v = m.summary["volume"].as_f64().unwrap();
    let want = (100.0 - std::f64::consts::PI * r * r) * 3.0;
    assert!(((v - want) / want).abs() < 1e-9, "volume {v} vs {want}");
}

/// ShrinkTrimmedSrfToEdge on a strip of a cylinder whose document surface reaches further than
/// its trims: the surface is cut, the strip is a CYLINDER as before and its size stays.
#[test]
fn a_cylinder_strip_shrunk_to_its_edges_stays_a_cylinder() {
    if !ready() {
        return;
    }
    let strip = replay(
        r#"{"kind":"boolean","op":"INTERSECTION","a":{"kind":"cylinder","radius":3,"height":5},"b":{"kind":"box","dx":9,"dy":9,"dz":9}}"#,
    );
    let mut doc = Document::new().unwrap();
    let mut object = doc
        .object_from_master(Master::measure(strip).unwrap(), doc.current_layer(), None)
        .unwrap();
    let key = object.geometry.user_string(MASTER_KEY).unwrap().to_owned();
    let id = object.id;
    let put = |doc: &mut Document, o| {
        let mut t = doc.begin("put");
        if t.document().object(id).is_some() {
            t.replace_object(o).unwrap();
        } else {
            t.add_object(o).unwrap();
        }
        assert!(t.commit());
    };
    put(&mut doc, object.clone());
    let exact = doc.geometry_archive(id).unwrap();
    let volume = brep_signed_volume(&exact).unwrap();
    let both = [true, true];
    assert!(doc
        .object_with_surfaces_shrunk_to_edges(id, both)
        .unwrap()
        .is_none());
    let long = testing::extended_surfaces(&exact, 0.25).unwrap();
    let long = doc.new_object(long, doc.current_layer()).unwrap();
    object.geometry = doc
        .object_with_geometry_user_string(&long, MASTER_KEY, Some(&key))
        .unwrap()
        .geometry;
    put(&mut doc, object);
    let made = doc.object_with_surfaces_shrunk_to_edges(id, both).unwrap();
    let (shrunk, n) = made.unwrap();
    assert_eq!(n, 5, "every face");
    let types = &shrunk.master.as_ref().unwrap().summary["face_types"];
    assert_eq!(*types, serde_json::json!({"CYLINDER": 1, "PLANE": 4}));
    assert_eq!(shrunk.geometry.user_string(MASTER_KEY), Some(key.as_str()));
    put(&mut doc, shrunk);
    let now = brep_signed_volume(&doc.geometry_archive(id).unwrap()).unwrap();
    assert!((now - volume).abs() < 1e-9 * volume, "{now} {volume}");
    let left = doc.object_with_surfaces_shrunk_to_edges(id, both).unwrap();
    assert!(left.is_none(), "nothing is left to shrink");
}
