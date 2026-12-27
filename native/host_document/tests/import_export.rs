// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Import/Export: STEP of exact masters (mesh-derived refused), STEP import to exact
//! masters, STL of meshes only; Insert of a file as loose objects or a block; Purge.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{records, write_fixture, write_structures_fixture};
use narwhal_host_document::{
    geometry_core_available, iges_read, Document, Id, IgesImportOptions, IgesOptions, Master,
    MESH_DERIVED, MODE_BLOCK_MEMBER, REPRESENTATION_KEY, SOURCE_OBJECT, UNITS_INCHES,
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

/// Distances of `p` from the vertical axis through (cx, cy).
fn radial(p: [f64; 3], cx: f64, cy: f64) -> f64 {
    ((p[0] - cx).powi(2) + (p[1] - cy).powi(2)).sqrt()
}

/// The facets of a binary STL as [normal, a, b, c].
fn stl_facets(b: &[u8]) -> Vec<[[f64; 3]; 4]> {
    let n = u32::from_le_bytes(b[80..84].try_into().unwrap()) as usize;
    assert_eq!(b.len(), 84 + 50 * n);
    let f = |at: usize| f32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as f64;
    (0..n)
        .map(|k| {
            let at = 84 + 50 * k;
            let p = |q: usize| [f(at + 12 * q), f(at + 12 * q + 4), f(at + 12 * q + 8)];
            [p(0), p(1), p(2), p(3)]
        })
        .collect()
}

#[test]
fn stl_and_obj_export_meshes_as_the_app_does() {
    // export_commands._export_stl / _export_obj: a mesh object as itself, a brep meshed
    // from its exact shape, anything else skipped by name; header "Narwhal 3D".
    if !ready() {
        return;
    }
    let s = Scratch::new("io-stl");
    let fixture = s.file("f.3dm");
    write_fixture(&fixture).unwrap();
    let doc = Document::open_3dm(&fixture).unwrap();
    let out = s.file("m.stl");
    let message = doc.export_mesh_file(&[oid(6)], &out, None, None).unwrap();
    assert!(
        message.contains("(STL, 3 triangles, mesh tolerance"),
        "{message}"
    );
    assert!(message.contains("angle 15 deg"), "{message}");
    let default_tol = format!("mesh tolerance {} ", doc.units().1);
    assert!(
        message.contains(&default_tol),
        "defaults to the absolute tolerance: {message}"
    );
    let b = std::fs::read(&out).unwrap();
    let mut header = b"Narwhal 3D".to_vec();
    header.resize(80, b' ');
    assert_eq!(&b[..80], &header[..], "the app's binary STL header");
    let facets = stl_facets(&b);
    assert_eq!(facets.len(), 3, "a quad and a triangle are three facets");
    assert_eq!(facets[0][0], [0.0, 0.0, 1.0], "normal");
    assert_eq!(facets[0][1][2], 20.0, "first vertex z");
    // A curve is skipped by name; nothing but curves is refused.
    let message = doc
        .export_mesh_file(&[oid(6), oid(1)], &s.file("n.stl"), None, None)
        .unwrap();
    assert!(
        message.ends_with(". NOT written (STL holds meshes only): circle"),
        "{message}"
    );
    let e = doc
        .export_mesh_file(&[oid(1)], &s.file("c.stl"), None, None)
        .unwrap_err();
    assert!(
        e.message()
            .starts_with("nothing to export -- STL and OBJ hold meshes"),
        "{e}"
    );
    assert!(!s.file("c.stl").exists());
    // As the app (`bridge._occt_operand`): a master-less brep or extrusion has no exact
    // shape to mesh, so the export is refused by name and nothing is written (the meshing
    // of exact masters is held by `mesh_export_of_exact_masters_uses_the_master`).
    let cyl = s.file("cyl.stl");
    let e = doc
        .export_mesh_file(&[oid(6), oid(4), oid(8)], &cyl, None, None)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains(
            "mesh export REFUSED, nothing written: no exact shape behind cylinder, extrusion"
        ),
        "{e}"
    );
    assert!(!cyl.exists());
    // OBJ: one o-record per object, its name, faces cumulative in the file.
    let obj = s.file("m.obj");
    let message = doc
        .export_mesh_file(&[oid(6), oid(1)], &obj, None, None)
        .unwrap();
    assert!(message.contains("(OBJ, "), "{message}");
    let back = narwhal_pure_core::obj::decode_obj_meshes(&std::fs::read(&obj).unwrap()).unwrap();
    let names: Vec<&[u8]> = back.iter().map(|m| m.name.as_slice()).collect();
    assert_eq!(names, [&b"mesh"[..]]);
    assert_eq!(back[0].faces.len(), 3);
    assert!(
        message.contains("NOT written (OBJ holds meshes only): "),
        "{message}"
    );
    assert!(!std::fs::read_dir(s.file("")).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".tmp")));
}

#[test]
fn mesh_export_of_exact_masters_uses_the_master() {
    if !ready() {
        return;
    }
    let (doc, ids) = doc_with_masters();
    let s = Scratch::new("io-stl-masters");
    let out = s.file("x.stl");
    doc.export_mesh_file(&ids, &out, Some(0.01), None).unwrap();
    let facets = stl_facets(&std::fs::read(&out).unwrap());
    // The cylinder (r 3 about the z axis, z 0..5) and the box (4 x 5 x 6 at the origin).
    let mut chords = 0;
    for [_, a, b, c] in &facets {
        let on_box = [a, b, c].iter().all(|p| {
            (-1e-5..=4.0 + 1e-5).contains(&p[0])
                && (-1e-5..=5.0 + 1e-5).contains(&p[1])
                && (-1e-5..=6.0 + 1e-5).contains(&p[2])
                && radial(**p, 0.0, 0.0) > 3.0 + 1e-5
        });
        let on_cyl = [a, b, c]
            .iter()
            .all(|p| radial(**p, 0.0, 0.0) <= 3.0 + 1e-5);
        assert!(
            on_box || on_cyl || [a, b, c].iter().all(|p| p[0] >= -1e-5),
            "a stray facet"
        );
        let wall = [a, b, c]
            .iter()
            .all(|p| (radial(**p, 0.0, 0.0) - 3.0).abs() < 1e-5 && p[2] <= 5.0 + 1e-5)
            && (a[2] - b[2]).abs().max((a[2] - c[2]).abs()) > 1e-6;
        if wall {
            for (p, q) in [(a, b), (b, c), (c, a)] {
                let m = [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0, 0.0];
                assert!(radial(m, 0.0, 0.0) >= 3.0 - 0.01 - 1e-5);
                chords += 1;
            }
        }
    }
    assert!(chords > 0);
}

#[test]
fn stl_and_obj_import_as_mesh_objects_in_one_record() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("io-mesh-import");
    let fixture = s.file("f.3dm");
    write_fixture(&fixture).unwrap();
    let doc = Document::open_3dm(&fixture).unwrap();
    let stl = s.file("m.stl");
    doc.export_mesh_file(&[oid(6)], &stl, None, None).unwrap();
    let mut target = Document::new().unwrap();
    let layer = target.layers()[0].id;
    let mut tx = target.begin("Import");
    let (ids, note) = tx.import_mesh_file(&stl, layer).unwrap();
    tx.commit();
    assert_eq!(
        note,
        "imported as a MESH object (STL carries no units: taken as model units)"
    );
    assert_eq!(ids.len(), 1);
    assert_eq!(target.object(ids[0]).unwrap().geometry.class, "ON_Mesh");
    let narwhal_host_document::display::DisplayGeometry::Mesh {
        vertices,
        triangles,
    } = target.display(ids[0]).unwrap()
    else {
        panic!("not a mesh")
    };
    assert_eq!(triangles.len(), 3);
    assert!(vertices.len() < 9, "STL corners are welded");
    // OBJ: two named meshes; a quad stays a quad (2 display triangles), a pentagon fans.
    let obj = s.file("t.obj");
    std::fs::write(
        &obj,
        "o a\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1 2 3 4\n\
         o b\nv 0 0 1\nv 2 0 1\nv 3 1 1\nv 1 2 1\nv -1 1 1\nf 5 6 7 8 9\n",
    )
    .unwrap();
    let mut tx = target.begin("Import");
    let (ids, note) = tx.import_mesh_file(&obj, layer).unwrap();
    tx.commit();
    assert_eq!(
        note,
        "imported as MESH objects (OBJ carries no units: taken as model units)"
    );
    let counts: Vec<usize> = ids
        .iter()
        .map(|id| match target.display(*id).unwrap() {
            narwhal_host_document::display::DisplayGeometry::Mesh { triangles, .. } => {
                triangles.len()
            }
            _ => panic!("not a mesh"),
        })
        .collect();
    assert_eq!(counts, [2, 3]);
    // Stored as the app stores them: the quad stays ONE quad, the pentagon a 3-triangle fan.
    let faces: Vec<(u32, u32)> = ids
        .iter()
        .map(|id| target.mesh_face_counts(*id).unwrap())
        .collect();
    assert_eq!(faces, [(0, 1), (3, 0)]);
    assert!(target.undo().unwrap().contains("Import"));
    assert!(
        target.object(ids[0]).is_none(),
        "the whole OBJ import is one record"
    );
    // A face naming a missing vertex refuses the file; nothing is added.
    let bad = s.file("bad.obj");
    std::fs::write(&bad, "v 0 0 0\nv 1 0 0\nf 1 2 3\n").unwrap();
    let before = target.object_ids().len();
    let mut tx = target.begin("Import");
    assert!(tx.import_mesh_file(&bad, layer).is_err());
    tx.cancel();
    assert_eq!(target.object_ids().len(), before);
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

/// .3dm export (the app's `_export_3dm`): a new file with the model units, every layer in
/// order, and ONLY the selected objects with their attributes; exact bytes embedded, not
/// referenced; written via a temporary file.
#[test]
fn export_3dm_writes_the_selected_objects_with_every_layer() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-3dm");
    let fixture = s.file("f.3dm");
    write_fixture(&fixture).unwrap();
    let doc = Document::open_3dm(&fixture).unwrap();
    let out = s.file("part.3dm");
    let message = doc.export_3dm(&[oid(6), oid(4)], &out).unwrap();
    assert_eq!(
        message,
        format!("Exported 2 object(s) to {}", out.display())
    );
    let back = Document::open_3dm(&out).unwrap();
    assert_eq!(back.units().0, doc.units().0);
    let names = |d: &Document| {
        d.layers()
            .iter()
            .map(|l| (l.id, l.name.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&back), names(&doc), "every layer, in order");
    let ids: Vec<Id> = back.objects().map(|o| o.id).collect();
    assert_eq!(ids, [oid(6), oid(4)], "only the selection, in order");
    for id in ids {
        let (a, b) = (doc.object(id).unwrap(), back.object(id).unwrap());
        assert_eq!(a.geometry.class, b.geometry.class);
        assert_eq!(a.attributes.name, b.attributes.name);
        assert_eq!(a.attributes.layer, b.attributes.layer);
    }
    assert!(!std::fs::read_dir(s.file("")).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".tmp")));
    assert_eq!(
        doc.export_3dm(&[], &s.file("none.3dm"))
            .unwrap_err()
            .to_string(),
        "nothing to export"
    );
    // A master named by a native_master_ref recipe leaves with its exact bytes embedded
    // (kernel.embed_recipe): the file never points back into this document.
    let mut mdoc = Document::new().unwrap();
    let layer = mdoc.layers()[0].id;
    let master = Master::measure(replay(CYL)).unwrap();
    let hex: String = master.sha256.iter().map(|b| format!("{b:02x}")).collect();
    let r = format!(
        r#"{{"encoding": "OCCT BinTools", "kind": "native_master_ref", "sha256": "{hex}"}}"#
    );
    let mut tx = mdoc.begin("Add");
    let o = tx
        .document()
        .object_from_master(master, layer, Some(&r))
        .unwrap();
    let mid = tx.add_object(o).unwrap();
    tx.commit();
    let solid = s.file("solid.3dm");
    mdoc.export_3dm(&[mid], &solid).unwrap();
    let back = Document::open_3dm(&solid).unwrap();
    assert_eq!(back.objects().count(), 1);
    let recipe = back
        .objects()
        .next()
        .unwrap()
        .geometry
        .recipe()
        .unwrap_or_default()
        .to_string();
    assert!(
        !recipe.contains("native_master_ref"),
        "embedded, never a reference: {recipe}"
    );
    assert!(
        recipe.contains("\"native_master\"") && recipe.contains("\"data\""),
        "{recipe}"
    );
}

/// (entity type, colour field) of every entity in an IGES file's directory.
fn iges_directory(text: &str) -> Vec<(u32, String)> {
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.as_bytes().get(72) == Some(&b'D'))
        .collect();
    lines
        .chunks(2)
        .map(|e| {
            (
                e[0][..8].trim().parse().unwrap(),
                e[1][16..24].trim().to_string(),
            )
        })
        .collect()
}

fn iges_count(text: &str, kind: u32) -> usize {
    iges_directory(text).iter().filter(|e| e.0 == kind).count()
}

/// #969: the master is written, not the document's stand-in: a cylinder is two planes and one
/// cylindrical surface (entity 192), a box six planes.
#[test]
fn iges_export_writes_the_exact_masters() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-iges");
    let (doc, ids) = doc_with_masters();
    let out = s.file("parts.igs");
    let undo = doc.undo_count();
    let message = doc
        .export_iges(&ids, &out, &IgesOptions::default())
        .unwrap();
    assert!(
        message.starts_with("Exported 2 object(s) to ")
            && message.ends_with("(IGES, solids, Millimeters)"),
        "{message}"
    );
    assert_eq!(doc.undo_count(), undo);
    let text = std::fs::read_to_string(&out).unwrap();
    let n = |k| iges_count(&text, k);
    assert_eq!((n(186), n(510)), (2, 9), "two solids, 3 + 6 faces");
    assert_eq!((n(192), n(190)), (1, 8), "one cylinder, 2 + 6 planes");
    assert_eq!((n(128), n(144)), (0, 0), "no spline or trimmed surface");
    let folder = s.file("");
    let folder = folder.to_str().unwrap().trim_end_matches('/');
    let flat: String = text.lines().map(|l| &l[..l.len().min(72)]).collect();
    assert!(!flat.contains(folder), "no path in the file");
    assert!(flat.contains("9Hparts.igs"));
    assert!(flat.contains("19700101.000000"));

    let surfaces = IgesOptions {
        solids: false,
        units: Some(UNITS_INCHES),
        ..Default::default()
    };
    let message = doc.export_iges(&ids[..1], &out, &surfaces).unwrap();
    assert!(message.ends_with("(IGES, surfaces, Inches)"), "{message}");
    let text = std::fs::read_to_string(&out).unwrap();
    let n = |k| iges_count(&text, k);
    assert_eq!((n(144), n(120), n(108), n(186)), (3, 1, 2, 0));
    assert!(text.contains("4HINCH"));
}

#[test]
fn iges_export_skips_meshes_by_name_and_refuses_a_missing_master() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-iges-skip");
    let fixture = s.file("f.3dm");
    write_fixture(&fixture).unwrap();
    let doc = Document::open_3dm(&fixture).unwrap();
    let out = s.file("x.igs");
    let all = IgesOptions::default();
    // A circle, an exact openNURBS cylinder, an extrusion and a point cloud; the mesh is named.
    let message = doc
        .export_iges(&[oid(1), oid(4), oid(6), oid(7), oid(8)], &out, &all)
        .unwrap();
    assert!(message.starts_with("Exported 4 object(s)"), "{message}");
    assert!(
        message
            .ends_with(". NOT written (IGES export carries exact geometry only): \"mesh\" (mesh)"),
        "{message}"
    );
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(iges_count(&text, 116) > 0, "points");
    assert!(iges_count(&text, 186) > 0, "a solid");
    std::fs::remove_file(&out).unwrap();
    let e = doc.export_iges(&[oid(6)], &out, &all).unwrap_err();
    assert!(
        e.message()
            .starts_with("refused: nothing to export. NOT written"),
        "{e}"
    );
    let e = doc.export_iges(&[oid(1), oid(5)], &out, &all).unwrap_err();
    assert!(e.message().contains("master that is missing"), "{e}");
    assert!(!out.exists(), "nothing written");
}

#[test]
fn iges_colors_come_from_the_object_or_its_layer() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-iges-color");
    let (mut doc, ids) = doc_with_masters();
    let mut tx = doc.begin("Colour");
    tx.set_object_color(ids[1], SOURCE_OBJECT, [255, 0, 51, 255])
        .unwrap();
    tx.commit();
    let out = s.file("c.igs");
    let mut options = IgesOptions::default();
    doc.export_iges(&ids[1..], &out, &options).unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    let record = |text: &str| -> String {
        text.lines()
            .filter(|l| l.as_bytes().get(72) == Some(&b'P'))
            .skip_while(|l| !l.starts_with("314,"))
            .take(2)
            .map(|l| l[..64].trim())
            .collect()
    };
    assert_eq!(
        record(&text),
        "314,1.000000000000000E+02,0.000000000000000E+00,2.000000000000000E+01,;"
    );
    assert!(iges_directory(&text)
        .iter()
        .filter(|e| e.0 == 510)
        .all(|e| e.1.starts_with('-')));
    options.object_colors = false;
    doc.export_iges(&ids[1..], &out, &options).unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(
        record(&text),
        "314,0.000000000000000E+00,0.000000000000000E+00,0.000000000000000E+00,;",
        "the layer is black"
    );
}

#[test]
fn iges_refusals_name_the_object_and_write_nothing() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-iges-refuse");
    let (doc, ids) = doc_with_masters();
    let out = s.file("r.igs");
    let options = IgesOptions {
        author: "J\u{f6}rg".into(),
        ..Default::default()
    };
    let e = doc.export_iges(&ids, &out, &options).unwrap_err();
    assert_eq!(e.message(), "refused: author must be plain ASCII text");
    let fixture = s.file("f.3dm");
    write_fixture(&fixture).unwrap();
    let doc = Document::open_3dm(&fixture).unwrap();
    let options = IgesOptions {
        max_degree: Some(1),
        ..Default::default()
    };
    let e = doc.export_iges(&[oid(3)], &out, &options).unwrap_err();
    assert!(
        e.message().starts_with("refused: \"") && e.message().contains("above MaxDegree=1"),
        "{e}"
    );
    assert!(!out.exists());
}

/// An IGES file of (type, form, level, parameters after the type number); entity `i` has
/// directory number `2 * i + 1`.
fn iges_text(unit: &str, resolution: &str, entities: &[(u32, u32, i32, &str)]) -> String {
    let mut out = format!("{:<72}S{:>7}\n", "test", 1);
    let global = format!(
        "1H,,1H;,4Htest,8Htest.igs,1Ha,1Ha,32,38,6,308,15,4Htest,1.,{unit},1,0.,\
         15H19700101.000000,{resolution},0.,,,11,0,15H19700101.000000,;"
    );
    let cut = |text: &str, n: usize| -> Vec<String> {
        text.as_bytes()
            .chunks(n)
            .map(|c| String::from_utf8(c.to_vec()).unwrap())
            .collect()
    };
    let header = cut(&global, 72);
    for (i, part) in header.iter().enumerate() {
        out += &format!("{part:<72}G{:>7}\n", i + 1);
    }
    let (mut parameters, mut row) = (String::new(), 0);
    for (i, (kind, form, level, values)) in entities.iter().enumerate() {
        let (de, first) = (2 * i + 1, row + 1);
        for part in cut(&format!("{kind},{values};"), 64) {
            row += 1;
            parameters += &format!("{part:<64}{de:>8}P{row:>7}\n");
        }
        out += &format!(
            "{kind:>8}{first:>8}{0:>8}{0:>8}{level:>8}{0:>8}{0:>8}{0:>8}00000000D{de:>7}\n",
            0
        );
        out += &format!(
            "{kind:>8}{0:>8}{0:>8}{2:>8}{form:>8}{1:>8}{1:>8}{1:>8}{0:>8}D{3:>7}\n",
            0,
            "",
            row + 1 - first,
            de + 1
        );
    }
    let counts = format!(
        "S{:>7}G{:>7}D{:>7}P{row:>7}",
        1,
        header.len(),
        2 * entities.len()
    );
    out + &parameters + &format!("{counts:<72}T{:>7}\n", 1)
}

/// `text` with every entity of type `kind` on `level` (directory field 5).
fn on_level(text: &str, kind: u32, level: i32) -> String {
    let mut first = false;
    text.lines()
        .map(|l| {
            if l.as_bytes().get(72) != Some(&b'D') {
                return format!("{l}\n");
            }
            first = !first;
            if first && l[..8].trim() == kind.to_string() {
                format!("{}{level:>8}{}\n", &l[..32], &l[40..])
            } else {
                format!("{l}\n")
            }
        })
        .collect()
}

/// #970: a cylinder arrives as three analytic faces, an analytic master without a recipe,
/// as one Undo record; the document's units and tolerance stay.
#[test]
fn iges_import_makes_exact_masters_in_one_record() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-iges-in");
    let (doc, ids) = doc_with_masters();
    let file = s.file("part.igs");
    doc.export_iges(&ids[..1], &file, &IgesOptions::default())
        .unwrap();
    let mut doc = Document::new().unwrap();
    let units = doc.units();
    let layer = doc.current_layer();
    let mut tx = doc.begin("Import");
    let (made, message) = tx
        .import_iges(&file, layer, &IgesImportOptions::default(), &iges_read)
        .unwrap();
    tx.commit();
    assert_eq!(
        message,
        "Imported 1 object(s) from part.igs (IGES, Millimeters)"
    );
    assert_eq!((doc.undo_count(), doc.units()), (1, units));
    let o = doc.object(made[0]).unwrap();
    let m = o.master.as_ref().expect("an exact master");
    assert_eq!(
        m.summary["face_types"],
        serde_json::json!({"PLANE": 2, "CYLINDER": 1})
    );
    assert_eq!(m.summary["airtight"], Value::Bool(true));
    let wanted = num(&Master::measure(replay(CYL)).unwrap(), "volume");
    assert!((num(m, "volume") - wanted).abs() <= 1e-9 * wanted);
    assert_eq!(
        o.geometry.user_string(REPRESENTATION_KEY),
        Some(narwhal_host_document::ANALYTIC_MASTER)
    );
    assert_eq!(o.geometry.recipe(), None, "no recipe");
    assert_eq!(o.attributes.layer, layer);
    doc.undo().unwrap();
    assert_eq!(doc.objects().count(), 0);
}

#[test]
fn iges_import_scales_to_the_document_and_open_takes_the_units_of_the_file() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-iges-unit");
    let file = s.file("inch.igs");
    // A line and a point in a file in inches, resolution 0.002 in.
    let line = [(110, 0, 0, "0.,0.,0.,2.,0.,0."), (116, 0, 0, "1.,2.,3.,0")];
    std::fs::write(&file, iges_text("1,4HINCH", "2.E-3", &line)).unwrap();
    let import = |doc: &mut Document, options: &IgesImportOptions, file: &std::path::Path| {
        let layer = doc.current_layer();
        let mut tx = doc.begin("Import");
        let done = tx.import_iges(file, layer, options, &iges_read).unwrap();
        tx.commit();
        done
    };
    let end = |doc: &Document, id: Id| doc.placement_bounds(id).unwrap()[3];
    let mut doc = Document::new().unwrap();
    let units = doc.units();
    let (ids, message) = import(&mut doc, &IgesImportOptions::default(), &file);
    assert!(
        message.ends_with("(IGES, Inches scaled to Millimeters)"),
        "{message}"
    );
    assert!((end(&doc, ids[0]) - 50.8).abs() < 1e-12);
    assert!((end(&doc, ids[1]) - 25.4).abs() < 1e-12);
    assert_eq!(doc.units(), units);
    // Custom units: 0.5 m.
    let mut doc = Document::new().unwrap();
    let mut tx = doc.begin("Units");
    tx.set_unit_system(11, false, Some(0.5), None).unwrap();
    tx.commit();
    let (ids, message) = import(&mut doc, &IgesImportOptions::default(), &file);
    assert!(message.contains("scaled to custom units"), "{message}");
    assert!((end(&doc, ids[0]) - 0.1016).abs() < 1e-14);
    // The same unit on both sides changes no number.
    for (unit, given) in [
        (1, "9,2HUM"),
        (3, "10,2HCM"),
        (6, "11,3HUIN"),
        (8, "1,4HINCH"),
        (10, "5,2HMI"),
    ] {
        std::fs::write(&file, iges_text(given, "1.E-3", &line)).unwrap();
        let mut doc = Document::new().unwrap();
        let mut tx = doc.begin("Units");
        tx.set_units(unit, false).unwrap();
        tx.commit();
        let (ids, _) = import(&mut doc, &IgesImportOptions::default(), &file);
        assert_eq!(end(&doc, ids[0]), 2.0, "{given}");
    }
    std::fs::write(&file, iges_text("1,4HINCH", "2.E-3", &line)).unwrap();

    let open = IgesImportOptions {
        open: true,
        ..Default::default()
    };
    let mut doc = Document::new().unwrap();
    let (ids, message) = import(&mut doc, &open, &file);
    assert!(
        message.ends_with("(IGES, Inches, tolerance 0.002)"),
        "{message}"
    );
    assert_eq!(end(&doc, ids[0]), 2.0);
    assert_eq!(doc.units(), (UNITS_INCHES, 0.002));
    // Tolerances out of range, or missing.
    for (unit, given, units, tolerance) in [
        ("2,2HMM", "5.", 2, 0.1),
        ("2,2HMM", "1.E-12", 2, 1e-6),
        ("2,2HMM", "0.", 2, 0.001),
        ("6,1HM", "1.", 4, 0.0001),
        ("7,2HKM", "1.", 5, 1e-6),
    ] {
        std::fs::write(&file, iges_text(unit, given, &line)).unwrap();
        let mut doc = Document::new().unwrap();
        import(&mut doc, &open, &file);
        assert_eq!(doc.units(), (units, tolerance), "{unit} {given}");
    }
}

#[test]
fn iges_levels_become_layers_with_their_numbers_when_asked() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-iges-level");
    let file = s.file("levels.igs");
    let entities = [
        (110, 0, 15, "0.,0.,0.,1.,0.,0."),
        (110, 0, 0, "0.,0.,0.,2.,0.,0."),
        (116, 0, 7, "1.,2.,3.,0"),
        (406, 3, 15, "2,0,5HWalls"),
        (116, 0, 15, "1.,2.,3.,0"),
    ];
    std::fs::write(&file, iges_text("2,2HMM", "1.E-3", &entities)).unwrap();
    let mut doc = Document::new().unwrap();
    let current = doc.layer(doc.current_layer()).unwrap().name.clone();
    for (append_level, wanted) in [
        (false, ["Walls", &current, "Level 7", "Walls"]),
        (true, ["Walls [15]", &current, "Level 7 [7]", "Walls [15]"]),
        // The layers exist now.
        (true, ["Walls [15]", &current, "Level 7 [7]", "Walls [15]"]),
    ] {
        let layer = doc.current_layer();
        let options = IgesImportOptions {
            append_level,
            open: false,
        };
        let mut tx = doc.begin("Import");
        let (ids, _) = tx.import_iges(&file, layer, &options, &iges_read).unwrap();
        tx.commit();
        let names: Vec<&str> = ids
            .iter()
            .map(|id| doc.object(*id).unwrap().attributes.layer)
            .map(|l| doc.layer(l).unwrap().name.as_str())
            .collect();
        assert_eq!(names, wanted);
    }
    assert_eq!(doc.layers().len(), 5);
    // A solid's own level.
    let (parts, ids) = doc_with_masters();
    parts
        .export_iges(&ids[..1], &file, &IgesOptions::default())
        .unwrap();
    let text = on_level(&std::fs::read_to_string(&file).unwrap(), 186, 3);
    std::fs::write(&file, text).unwrap();
    let layer = doc.current_layer();
    let mut tx = doc.begin("Import");
    let (ids, _) = tx
        .import_iges(&file, layer, &IgesImportOptions::default(), &iges_read)
        .unwrap();
    tx.commit();
    let layer = doc.object(ids[0]).unwrap().attributes.layer;
    assert_eq!(doc.layer(layer).unwrap().name, "Level 3");
}

#[test]
fn iges_import_joins_composite_curves_and_reports_what_is_left_out() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-iges-report");
    let file = s.file("mixed.igs");
    let entities = [
        (110, 0, 0, "0.,0.,0.,1.,0.,0."),
        (100, 0, 0, "0.,0.,0.,1.,0.,0.,1."),
        (102, 0, 0, "2,1,3"),
        (110, 0, 0, "0.,0.,5.,1.,0.,5."),
        (130, 0, 0, "7,1,0,0,0,0.5,0.,0.,0.,0.,0.,1.,0.,1."),
        (158, 0, 0, "2.,0.,0.,0."),
        (110, 0, 0, "0.,0.,6.,1.,0.,6."),
    ];
    std::fs::write(&file, iges_text("2,2HMM", "1.E-3", &entities)).unwrap();
    let mut doc = Document::new().unwrap();
    let layer = doc.current_layer();
    let mut tx = doc.begin("Import");
    let (ids, message) = tx
        .import_iges(&file, layer, &IgesImportOptions::default(), &iges_read)
        .unwrap();
    tx.commit();
    assert_eq!(
        message,
        "Imported 2 object(s) from mixed.igs (IGES, Millimeters). NOT imported: type 130 at D9 \
         (not transferred exactly). NOT read (annotation, finite elements, CSG): 1 of type 158"
    );
    let class = |id: &Id| doc.object(*id).unwrap().geometry.class.clone();
    assert_eq!(class(&ids[0]), "ON_PolyCurve");
    assert_eq!(class(&ids[1]), "ON_NurbsCurve");

    // Nothing usable: an error, and nothing changes.
    std::fs::write(&file, iges_text("2,2HMM", "1.E-3", &entities[5..6])).unwrap();
    let revision = doc.revision();
    for (path, said) in [
        (file.clone(), "nothing in mixed.igs could be imported"),
        (
            s.file("none.igs"),
            "refused: none.igs: it could not be read as IGES",
        ),
    ] {
        let mut tx = doc.begin("Import");
        let e = tx
            .import_iges(&path, layer, &IgesImportOptions::default(), &iges_read)
            .unwrap_err();
        tx.cancel();
        assert!(e.message().starts_with(said), "{e}");
    }
    assert_eq!(doc.revision(), revision);
}

#[test]
fn iges_inserts_as_a_block_in_the_units_of_the_document() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-iges-block");
    let file = s.file("inch.iges");
    let line = [(110, 0, 0, "0.,0.,0.,2.,0.,0.")];
    std::fs::write(&file, iges_text("1,4HINCH", "1.E-3", &line)).unwrap();
    let mut doc = Document::new().unwrap();
    let units = doc.units();
    let identity: [f64; 16] = std::array::from_fn(|i| f64::from(i % 5 == 0));
    let other = doc.iges_document(&file, &iges_read).unwrap();
    let mut tx = doc.begin("Insert");
    let ids = tx.insert_document(other, Some(("part", identity))).unwrap();
    tx.commit();
    assert_eq!((ids.len(), doc.units()), (1, units));
    assert_eq!(doc.blocks()[0].name, "part");
    let member = doc.blocks()[0].members[0];
    assert!((doc.placement_bounds(member).unwrap()[3] - 50.8).abs() < 1e-12);
}

/// An invalid solid is not imported and is named; the rest of the file arrives.
#[test]
fn iges_import_names_an_invalid_solid() {
    if !ready() {
        return;
    }
    let s = Scratch::new("io-iges-invalid");
    let (doc, ids) = doc_with_masters();
    let file = s.file("two.igs");
    doc.export_iges(&ids, &file, &IgesOptions::default())
        .unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    // The box's shell is `514,6,face,1,face,1,...;`. Its first face goes in again in place of
    // the second: the second is loose then, and the solid is not a valid one.
    let at = text.find("\n514,6,").unwrap() + 7;
    let v: Vec<&str> = text[at..].splitn(4, ',').collect();
    let twice = format!("{:>1$}", v[0], v[2].len());
    let broken = [&text[..at], v[0], ",", v[1], ",", &twice, ",", v[3]].concat();
    std::fs::write(&file, broken).unwrap();
    let mut doc = Document::new().unwrap();
    let layer = doc.current_layer();
    let mut tx = doc.begin("Import");
    let (made, message) = tx
        .import_iges(&file, layer, &IgesImportOptions::default(), &iges_read)
        .unwrap();
    tx.commit();
    let faces = |id: &Id| -> u64 {
        let summary = &doc.object(*id).unwrap().master.as_ref().unwrap().summary;
        let types = summary["face_types"].as_object().unwrap();
        types.values().filter_map(Value::as_u64).sum()
    };
    assert_eq!(made.iter().map(faces).collect::<Vec<_>>(), [3, 1]);
    assert!(
        message.contains(". NOT imported: solid of type 186 at D")
            && message.ends_with(" (the master is an invalid exact OCCT shape)"),
        "{message}"
    );
}
