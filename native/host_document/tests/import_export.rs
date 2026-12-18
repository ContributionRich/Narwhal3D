// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Import/Export: STEP of exact masters (mesh-derived refused), STEP import to exact
//! masters, STL of meshes only; Insert of a file as loose objects or a block; Purge.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{records, write_fixture, write_structures_fixture};
use narwhal_host_document::{
    geometry_core_available, Document, Id, Master, MESH_DERIVED, MODE_BLOCK_MEMBER,
    REPRESENTATION_KEY, SOURCE_OBJECT, STL_HEADER, UNITS_INCHES,
};
use serde_json::Value;
use std::sync::Arc;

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
fn ready() -> bool {
    if !require_opennurbs() {
        return false;
    }
    if !geometry_core_available() {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "geometry_core required"
        );
        return false;
    }
    true
}
fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}
fn num(m: &Master, k: &str) -> f64 {
    m.summary[k].as_f64().unwrap()
}
fn bounds(m: &Master) -> Vec<f64> {
    m.summary["bounds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect()
}
const CYL: &str = r#"{"kind":"cylinder","radius":3,"height":5}"#;
const BOX: &str = r#"{"kind":"box","dx":4,"dy":5,"dz":6}"#;

fn doc_with_masters() -> (Document, Vec<Id>) {
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let mut ids = Vec::new();
    let mut tx = doc.begin("Add");
    for r in [CYL, BOX] {
        let o = tx
            .document()
            .object_from_master(Master::measure(replay(r)).unwrap(), layer, Some(r))
            .unwrap();
        ids.push(tx.add_object(o).unwrap());
    }
    tx.commit();
    (doc, ids)
}

#[test]
fn step_round_trip_keeps_exact_analytic_masters_and_converts_units() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-step");
    let (doc, ids) = doc_with_masters();
    let step = s.file("parts.step");
    doc.export_step(&ids, &step).unwrap();
    let text = String::from_utf8_lossy(&std::fs::read(&step).unwrap()).to_string();
    assert!(
        text.contains("CYLINDRICAL_SURFACE"),
        "analytic faces stay analytic"
    );
    assert!(text.contains("MILLI"), "declared in millimetres");
    // import: one exact master per item, one Undo record
    let mut into = Document::new().unwrap();
    let layer = into.layers()[0].id;
    let mut tx = into.begin("Import");
    let made = tx.import_step(&step, layer).unwrap();
    assert!(tx.commit());
    assert_eq!((made.len(), into.undo_count()), (2, 1));
    let mut vols: Vec<f64> = made
        .iter()
        .map(|id| num(into.object(*id).unwrap().master.as_ref().unwrap(), "volume"))
        .collect();
    vols.sort_by(f64::total_cmp);
    let mut want = vec![std::f64::consts::PI * 9.0 * 5.0, 120.0];
    want.sort_by(f64::total_cmp);
    for (a, b) in vols.iter().zip(&want) {
        assert!((a - b).abs() < 1e-6 * b, "volumes {vols:?} vs {want:?}");
    }
    for id in &made {
        let o = into.object(*id).unwrap();
        assert_eq!(
            o.master.as_ref().unwrap().summary["airtight"],
            Value::Bool(true)
        );
        assert_eq!(
            o.geometry.user_string(REPRESENTATION_KEY),
            Some("analytic-master")
        );
        assert_eq!(
            into.what(*id).unwrap().representation,
            narwhal_host_document::Representation::ExactMaster
        );
    }
    let cyl = made
        .iter()
        .map(|id| into.object(*id).unwrap())
        .find(|o| {
            o.master.as_ref().unwrap().summary["face_types"]
                .to_string()
                .contains("CYLINDER")
        })
        .expect("the cylinder stays a cylinder");
    let b = bounds(cyl.master.as_ref().unwrap());
    assert!((b[3] - b[0] - 6.0).abs() < 1e-7, "{b:?}");
    // into an inch document the numbers convert
    let mut inches = Document::new().unwrap();
    let mut tx = inches.begin("Units");
    tx.set_units(UNITS_INCHES, false).unwrap();
    tx.commit();
    let layer = inches.layers()[0].id;
    let mut tx = inches.begin("Import");
    let made = tx.import_step(&step, layer).unwrap();
    tx.commit();
    let widths: Vec<f64> = made
        .iter()
        .map(|id| {
            let b = bounds(inches.object(*id).unwrap().master.as_ref().unwrap());
            b[3] - b[0]
        })
        .collect();
    assert!(
        widths.iter().any(|w| (w - 6.0 / 25.4).abs() < 1e-7),
        "{widths:?}"
    );
    assert!(
        widths.iter().any(|w| (w - 4.0 / 25.4).abs() < 1e-7),
        "{widths:?}"
    );
}

#[test]
fn step_export_refuses_mesh_derived_and_master_less_objects_by_name() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-refuse");
    let (mut doc, ids) = doc_with_masters();
    let tagged = doc
        .with_geometry_user_string(ids[1], REPRESENTATION_KEY, Some(MESH_DERIVED))
        .unwrap();
    let mut tx = doc.begin("Tag");
    tx.replace_object(tagged).unwrap();
    tx.commit();
    let out = s.file("x.step");
    let e = doc.export_step(&ids, &out).unwrap_err();
    assert!(e.message().contains("mesh-derived"), "{e}");
    assert!(!out.exists(), "nothing written");
    let structures = s.file("st.3dm");
    write_structures_fixture(&structures).unwrap();
    let annotations = Document::open_3dm(&structures).unwrap();
    let e = annotations.export_step(&[oid(6)], &out).unwrap_err();
    assert!(
        e.message().contains("is not implemented yet"),
        "an annotation: {e}"
    );
    assert!(doc.export_step(&[], &out).is_err());
}

#[test]
fn stl_exports_meshes_only_with_a_mesh_header() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("io-stl");
    let fixture = s.file("f.3dm");
    write_fixture(&fixture).unwrap();
    let doc = Document::open_3dm(&fixture).unwrap();
    let out = s.file("m.stl");
    doc.export_stl(&[oid(6)], &out).unwrap();
    let b = std::fs::read(&out).unwrap();
    assert!(b.starts_with(STL_HEADER.as_bytes()));
    let n = u32::from_le_bytes(b[80..84].try_into().unwrap()) as usize;
    assert_eq!(
        (n, b.len()),
        (3, 84 + 50 * 3),
        "a quad and a triangle are three facets"
    );
    let f = |at: usize| f32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    assert_eq!((f(84), f(88), f(92)), (0.0, 0.0, 1.0), "normal");
    assert_eq!(f(84 + 12 + 8), 20.0, "first vertex z");
    let e = doc
        .export_stl(&[oid(6), oid(1)], &s.file("n.stl"))
        .unwrap_err();
    assert!(e.message().contains("not a mesh"), "{e}");
    assert!(!s.file("n.stl").exists());
}

#[test]
fn insert_file_as_objects_or_block_in_one_record() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("io-insert");
    let fixture = s.file("f.3dm");
    write_fixture(&fixture).unwrap();
    // a source whose object names a material and linetype the target lacks
    let mut src = Document::open_3dm(&fixture).unwrap();
    let mut tx = src.begin("Tables");
    let m = tx.add_material("Gold", [200, 180, 0, 255]).unwrap();
    let lt = tx
        .add_linetype("Dots", vec![(0.2, true), (0.8, false)])
        .unwrap();
    let mut o = tx.document().object(oid(1)).unwrap().clone();
    o.attributes.material = m;
    o.attributes.material_source = SOURCE_OBJECT;
    o.attributes.linetype = lt;
    o.attributes.linetype_source = SOURCE_OBJECT;
    tx.replace_object(o).unwrap();
    tx.commit();
    let source = s.file("source.3dm");
    src.save_3dm(&source).unwrap();
    let count = src.object_ids().len();

    let target_path = s.file("target.3dm");
    write_structures_fixture(&target_path).unwrap();
    let mut doc = Document::open_3dm(&target_path).unwrap();
    let before = doc.object_ids().len();
    let mut tx = doc.begin("Insert");
    let made = tx.insert_file(&source, None).unwrap();
    assert!(tx.commit());
    assert_eq!(
        (made.len(), doc.object_ids().len(), doc.undo_count()),
        (count, before + count, 1)
    );
    let bolts = doc
        .layer_by_path("Parts::Bolts")
        .expect("the file's layer tree is created");
    let cyl = made
        .iter()
        .find(|id| doc.object(**id).unwrap().attributes.name == "cylinder")
        .unwrap();
    assert_eq!(doc.object(*cyl).unwrap().attributes.layer, bolts);
    let circle = made
        .iter()
        .find(|id| doc.object(**id).unwrap().attributes.name == "circle")
        .unwrap();
    let a = &doc.object(*circle).unwrap().attributes;
    assert_eq!(
        (a.material, a.linetype),
        (Id::NIL, Id::NIL),
        "unknown material and linetype fall back to the layer"
    );
    assert_eq!((a.material_source, a.linetype_source), (0, 0));
    let out = s.file("inserted.3dm");
    doc.save_3dm(&out).unwrap();
    assert_eq!(
        Document::open_3dm(&out).unwrap().object_ids().len(),
        before + count
    );
    doc.undo().unwrap();
    assert!(
        doc.layer_by_path("Parts::Bolts").is_none(),
        "Undo removes the created layers too"
    );
    // as a block placed by a transform
    let mut tx = doc.begin("Insert");
    let place = [
        1.0, 0.0, 0.0, 50.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let inst = tx.insert_file(&source, Some(("Fixture", place))).unwrap();
    assert!(tx.commit());
    assert_eq!(inst.len(), 1);
    let placement = doc
        .object(inst[0])
        .unwrap()
        .geometry
        .instance
        .clone()
        .unwrap();
    assert_eq!(placement.xform, place);
    assert_eq!(
        doc.block(placement.definition).unwrap().members.len(),
        count
    );
    assert_eq!(doc.instance_display(inst[0]).unwrap().len(), count);
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.block(placement.definition).unwrap().name, "Fixture");
}

#[test]
fn insert_file_with_blocks_remaps_definitions_and_renames_clashes() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("io-insert-blocks");
    let fixture = s.file("f.3dm");
    write_fixture(&fixture).unwrap();
    let source = s.file("structures.3dm");
    write_structures_fixture(&source).unwrap();
    let other = Document::open_3dm(&source).unwrap();
    // the target already defines a block named "Inner"
    let mut doc = Document::open_3dm(&fixture).unwrap();
    let mut tx = doc.begin("Block");
    let (own_inner, _) = tx.create_block("Inner", [0.0; 3], &[oid(1)]).unwrap();
    tx.commit();
    let objects = doc.object_ids().len();
    let records = doc.undo_count();
    let mut tx = doc.begin("Insert");
    let made = tx.insert_file(&source, None).unwrap();
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), records + 1, "one Undo record");
    assert_eq!(
        doc.object_ids().len(),
        objects + other.object_ids().len(),
        "members come along"
    );
    let top = other
        .object_ids()
        .iter()
        .filter(|id| other.object(**id).unwrap().attributes.mode != MODE_BLOCK_MEMBER)
        .count();
    assert_eq!(made.len(), top, "only top-level objects are returned");
    let mut names: Vec<&str> = doc.blocks().iter().map(|b| b.name.as_str()).collect();
    names.sort();
    assert_eq!(
        names,
        ["Inner", "Inner (2)", "Outer"],
        "a clashing name takes the first free suffix"
    );
    assert_eq!(
        doc.block(own_inner).unwrap().members,
        [oid(1)],
        "the existing definition is untouched"
    );
    let inner2 = doc
        .blocks()
        .iter()
        .find(|b| b.name == "Inner (2)")
        .unwrap()
        .clone();
    let outer = doc
        .blocks()
        .iter()
        .find(|b| b.name == "Outer")
        .unwrap()
        .clone();
    assert!(
        other.blocks().iter().all(|b| doc.block(b.id).is_none()),
        "definitions are re-keyed"
    );
    assert_eq!((inner2.members.len(), outer.members.len()), (1, 2));
    assert!(inner2.members.iter().chain(&outer.members).all(|m| doc
        .object(*m)
        .unwrap()
        .attributes
        .mode
        == MODE_BLOCK_MEMBER));
    // Outer's nested instance now names the inserted Inner, never the target's own Inner
    let nested: Vec<Id> = outer
        .members
        .iter()
        .filter_map(|m| {
            doc.object(*m)
                .unwrap()
                .geometry
                .instance
                .as_ref()
                .map(|i| i.definition)
        })
        .collect();
    assert_eq!(nested, [inner2.id]);
    // each inserted instance draws exactly what it drew in its own file
    for old in [oid(4), oid(5)] {
        let want = other.instance_display(old).unwrap();
        let xform = other
            .object(old)
            .unwrap()
            .geometry
            .instance
            .as_ref()
            .unwrap()
            .xform;
        let new = *made
            .iter()
            .find(|id| {
                doc.object(**id)
                    .unwrap()
                    .geometry
                    .instance
                    .as_ref()
                    .is_some_and(|i| i.xform == xform)
            })
            .unwrap();
        let got = doc.instance_display(new).unwrap();
        assert_eq!(
            got.iter().map(|p| p.0).collect::<Vec<_>>(),
            want.iter().map(|p| p.0).collect::<Vec<_>>()
        );
        assert_eq!(got.len(), want.len());
    }
    let out = s.file("inserted.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.blocks().len(), 3);
    assert_eq!(again.block(inner2.id).unwrap().members, inner2.members);
    doc.undo().unwrap();
    assert_eq!(
        (doc.blocks().len(), doc.object_ids().len()),
        (1, objects),
        "Undo removes definitions and members"
    );
    // as one block: the nested definitions come along under the new one
    let mut tx = doc.begin("Insert");
    let place = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 9.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let inst = tx
        .insert_file(&source, Some(("Structures", place)))
        .unwrap();
    assert!(tx.commit());
    let def = doc
        .object(inst[0])
        .unwrap()
        .geometry
        .instance
        .clone()
        .unwrap()
        .definition;
    assert_eq!(doc.block(def).unwrap().members.len(), top);
    assert_eq!(doc.blocks().len(), 4);
    assert!(
        doc.instance_display(inst[0]).unwrap().len() > top,
        "nested instances draw through"
    );
}

#[test]
fn purge_removes_unused_tables_and_blocks_in_one_record() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("io-purge");
    let src = s.file("s.3dm");
    write_structures_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let red = doc.materials()[0].id;
    let dashed = doc.linetypes()[0].id;
    let template = doc.layers()[0].clone();
    let mut tx = doc.begin("Setup");
    let spare = tx.add_material("Spare", [1, 1, 1, 255]).unwrap();
    let dots = tx
        .add_linetype("Dots", vec![(0.2, true), (0.8, false)])
        .unwrap();
    let empty = narwhal_host_document::Layer {
        id: Id::new_random(),
        name: "Empty".into(),
        parent: narwhal_host_document::Id::NIL,
        ..template
    };
    tx.add_layer(empty.clone()).unwrap();
    let used = tx
        .add_layer(narwhal_host_document::Layer {
            id: Id::new_random(),
            name: "Used".into(),
            ..empty.clone()
        })
        .unwrap();
    let mut on_used = tx.document().duplicate_object(oid(1)).unwrap();
    on_used.attributes.layer = used;
    tx.add_object(on_used).unwrap();
    tx.commit();
    let mut tx = doc.begin("Purge");
    let report = tx.purge().unwrap();
    assert!(tx.commit());
    assert_eq!(
        (
            report.materials.clone(),
            report.linetypes.clone(),
            report.layers.clone()
        ),
        (vec![spare], vec![dots], vec![empty.id])
    );
    assert!(report.blocks.is_empty(), "Inner and Outer are in use");
    assert!(doc.layer(used).is_some(), "a layer holding objects is kept");
    assert!(
        doc.materials().iter().any(|m| m.id == red)
            && doc.linetypes().iter().any(|l| l.id == dashed)
    );
    // with the Outer instance gone, Outer (and its members) purge; Inner is still used by 5
    let mut tx = doc.begin("Delete");
    tx.delete_object(oid(4)).unwrap();
    tx.commit();
    let records_before = doc.undo_count();
    let mut tx = doc.begin("Purge");
    let report = tx.purge().unwrap();
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), records_before + 1);
    assert_eq!(report.blocks.len(), 1);
    assert!(doc.object(oid(0x11)).is_none() && doc.object(oid(0x12)).is_none());
    assert!(doc.object(oid(0x10)).is_some());
    let out = s.file("purged.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(
        again
            .blocks()
            .iter()
            .map(|b| b.name.as_str())
            .collect::<Vec<_>>(),
        ["Inner"]
    );
    // nested: removing 5 frees Inner too
    let mut tx = doc.begin("Delete");
    tx.delete_object(oid(5)).unwrap();
    tx.commit();
    let mut tx = doc.begin("Purge");
    assert_eq!(tx.purge().unwrap().blocks.len(), 1);
    tx.commit();
    doc.save_3dm(&out).unwrap();
    assert!(Document::open_3dm(&out).unwrap().blocks().is_empty());
    for _ in 0..doc.undo_count() {
        doc.undo().unwrap();
    }
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
    // linetype purge saves
    let mut d2 = Document::open_3dm(&src).unwrap();
    let mut tx = d2.begin("Layer linetype");
    tx.set_layer_linetype(d2_layer(&tx), None).unwrap();
    let report = tx.purge().unwrap();
    assert!(report.linetypes.contains(&dashed));
    tx.commit();
    d2.save_3dm(&out).unwrap();
    assert!(Document::open_3dm(&out).unwrap().linetypes().is_empty());
}

fn d2_layer(tx: &narwhal_host_document::Transaction<'_>) -> Id {
    tx.document().layers()[0].id
}

#[test]
fn step_export_of_plain_opennurbs_geometry_is_exact() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-plain");
    let fixture = s.file("f.3dm");
    write_fixture(&fixture).unwrap();
    let doc = Document::open_3dm(&fixture).unwrap();
    let import = |path: &std::path::Path| {
        let mut into = Document::new().unwrap();
        let layer = into.layers()[0].id;
        let mut tx = into.begin("Import");
        let made = tx.import_step(path, layer).unwrap();
        tx.commit();
        assert_eq!(made.len(), 1);
        into.object(made[0])
            .unwrap()
            .master
            .as_ref()
            .unwrap()
            .summary
            .clone()
    };
    let faces = |m: &serde_json::Map<String, Value>| {
        m["face_types"]
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_u64().unwrap())
            .sum::<u64>()
    };
    // a brep cylinder (radius 5, height 10): 3 faces, airtight, the closed-form volume
    let out = s.file("cylinder.step");
    doc.export_step(&[oid(4)], &out).unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("SURFACE_OF_REVOLUTION") && text.contains("MANIFOLD_SOLID_BREP"));
    let m = import(&out);
    assert_eq!(
        (m["airtight"].clone(), faces(&m)),
        (Value::Bool(true), 3),
        "{m:?}"
    );
    let v = m["volume"].as_f64().unwrap();
    assert!((v - std::f64::consts::PI * 250.0).abs() < 1e-8 * v, "{v}");
    // the same conversion as a master: an outward solid, positive closed-form volume
    let exact = doc.exact_master(oid(4)).unwrap();
    assert_eq!(exact.summary["airtight"], Value::Bool(true));
    assert!(
        (exact.summary["volume"].as_f64().unwrap() - std::f64::consts::PI * 250.0).abs()
            < 1e-8 * 785.0,
        "{:?}",
        exact.summary
    );
    assert!(doc
        .exact_master(oid(1))
        .unwrap_err()
        .message()
        .contains("no exact brep form"));
    // an extrusion (radius 2, height 3)
    doc.export_step(&[oid(8)], &out).unwrap();
    let m = import(&out);
    assert_eq!(
        (m["airtight"].clone(), faces(&m)),
        (Value::Bool(true), 3),
        "{m:?}"
    );
    assert!((m["volume"].as_f64().unwrap() - std::f64::consts::PI * 12.0).abs() < 1e-8);
    // an untrimmed NURBS surface: one exact face, an open shell
    doc.export_step(&[oid(3)], &out).unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("B_SPLINE_SURFACE") && !text.contains("MANIFOLD_SOLID_BREP"));
    let m = import(&out);
    assert_eq!((m["airtight"].clone(), faces(&m)), (Value::Bool(false), 1));
    // never faceted, never a stand-in: refused by name and nothing written
    let none = s.file("none.step");
    for (tag, why) in [(6u8, "is a mesh"), (5, "master that is missing")] {
        let e = doc.export_step(&[oid(tag)], &none).unwrap_err();
        assert!(e.message().contains(why), "{tag}: {e}");
        assert!(!none.exists());
    }
}

#[test]
fn step_export_of_curves_and_points_is_exact_edges_and_vertices() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-curves");
    let fixture = s.file("f.3dm");
    write_fixture(&fixture).unwrap();
    let doc = Document::open_3dm(&fixture).unwrap();
    let out = s.file("curves.step");
    doc.export_step(&[oid(1), oid(2), oid(7)], &out).unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    // the circle stays a rational NURBS curve, the cubic a degree-3 B-spline: no polylines
    assert!(
        text.contains("RATIONAL_B_SPLINE_CURVE"),
        "the circle is rational"
    );
    assert!(text.contains("B_SPLINE_CURVE_WITH_KNOTS"));
    assert!(!text.contains("POLYLINE"));
    assert!(
        text.contains("B_SPLINE_CURVE_WITH_KNOTS((3,2,2,2,3),"),
        "the circle: degree 2, 9 control points"
    );
    assert!(
        text.contains("B_SPLINE_CURVE_WITH_KNOTS('',3,(#"),
        "the cubic keeps degree 3"
    );
    for p in ["(4.,5.,6.)", "(1.,2.,3.)"] {
        assert!(text.contains(p), "point cloud vertex {p}");
    }
}
