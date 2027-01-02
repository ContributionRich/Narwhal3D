// SPDX-License-Identifier: GPL-3.0-or-later
//! Block (definition from objects) and Insert as transactions; the layer tree: sublayers,
//! moving, full paths, deleting a tree.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::display::DisplayGeometry;
use narwhal_host_document::testing::{records, write_structures_fixture};
use narwhal_host_document::{Document, Id, Layer, MODE_BLOCK_MEMBER};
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
fn t(x: f64, y: f64, z: f64) -> [f64; 16] {
    [
        1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, y, 0.0, 0.0, 1.0, z, 0.0, 0.0, 0.0, 1.0,
    ]
}
fn drawn_points(doc: &Document, instance: Id) -> Vec<[f64; 3]> {
    doc.instance_display(instance)
        .unwrap()
        .iter()
        .map(|(m, g, _)| {
            let DisplayGeometry::Point(p) = g else {
                panic!("not a point: {g:?}")
            };
            [
                m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
                m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
                m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
            ]
        })
        .collect()
}

#[test]
fn block_from_objects_and_insert_are_one_record_each() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("bl-block");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let mut tx = doc.begin("Block");
    assert!(tx.create_block("Empty", [0.0; 3], &[]).is_err());
    assert!(tx
        .create_block("Inner", [0.0; 3], &[oid(1)])
        .unwrap_err()
        .message()
        .contains("two"));
    assert!(tx
        .create_block("Again", [0.0; 3], &[oid(0x10)])
        .unwrap_err()
        .message()
        .contains("member"));
    assert!(tx
        .create_block("Twice", [0.0; 3], &[oid(1), oid(1)])
        .is_err());
    let (def, instance) = tx
        .create_block("Pair", [1.0, 0.0, 0.0], &[oid(1), oid(3)])
        .unwrap();
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), 1);
    assert_eq!(doc.block(def).unwrap().members, [oid(1), oid(3)]);
    let one = doc.object(oid(1)).unwrap();
    assert_eq!(one.attributes.mode, MODE_BLOCK_MEMBER);
    assert_eq!(
        doc.display(oid(1)).unwrap(),
        DisplayGeometry::Point([0.0, 0.0, 0.0]),
        "moved so the base is the origin"
    );
    assert_eq!(
        doc.object(instance)
            .unwrap()
            .geometry
            .instance
            .as_ref()
            .unwrap()
            .xform,
        t(1.0, 0.0, 0.0)
    );
    assert_eq!(
        drawn_points(&doc, instance),
        [[1.0, 0.0, 0.0], [3.0, 0.0, 0.0]],
        "drawn where the objects were"
    );
    let mut tx = doc.begin("Insert");
    assert!(tx
        .insert(Id::new_random(), &t(0.0, 0.0, 0.0), doc_layer(&tx))
        .is_err());
    let layer = doc_layer(&tx);
    let second = tx.insert(def, &t(0.0, 0.0, 9.0), layer).unwrap();
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), 2);
    let out = s.file("block.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    let b = again.block(def).unwrap();
    assert_eq!(
        (b.name.as_str(), b.members.clone()),
        ("Pair", vec![oid(1), oid(3)])
    );
    assert_eq!(
        again.object(oid(3)).unwrap().attributes.mode,
        MODE_BLOCK_MEMBER
    );
    assert_eq!(
        drawn_points(&again, instance),
        [[1.0, 0.0, 0.0], [3.0, 0.0, 0.0]]
    );
    assert_eq!(
        drawn_points(&again, second),
        [[0.0, 0.0, 9.0], [2.0, 0.0, 9.0]]
    );
    doc.undo().unwrap();
    doc.undo().unwrap();
    assert!(doc.block(def).is_none());
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
}

/// CreateUniqueBlock / ReplaceBlock / BlockResetScale's document edits: a definition copied
/// exactly under a new name, an instance repointed and re-placed keeping its id, and both
/// saved and reopened.
#[test]
fn duplicate_block_and_set_instance_keep_ids_and_survive_save() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("bl-unique");
    let mut doc = Document::open_3dm(&fixture(&s)).unwrap();
    let mut tx = doc.begin("Block");
    let (def, instance) = tx
        .create_block("Pair", [1.0, 0.0, 0.0], &[oid(1), oid(3)])
        .unwrap();
    assert!(tx.commit());
    let mut tx = doc.begin("CreateUniqueBlock");
    assert!(tx.duplicate_block(def, "Pair").is_err(), "a taken name");
    let copy = tx.duplicate_block(def, "Pair_1").unwrap();
    tx.set_instance(instance, copy, &t(5.0, 0.0, 0.0)).unwrap();
    assert!(tx.set_instance(oid(0x10), copy, &t(0.0, 0.0, 0.0)).is_err());
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), 2);
    let members = doc.block(copy).unwrap().members.clone();
    assert_eq!(members.len(), 2);
    assert!(!members.contains(&oid(1)) && !members.contains(&oid(3)));
    for (m, src) in members.iter().zip([oid(1), oid(3)]) {
        let (a, b) = (doc.object(*m).unwrap(), doc.object(src).unwrap());
        assert_eq!(a.geometry.class, b.geometry.class);
        assert_eq!(doc.display(*m).unwrap(), doc.display(src).unwrap());
        assert_eq!(
            a.master.as_ref().map(|m| &m.bintools),
            b.master.as_ref().map(|m| &m.bintools)
        );
        assert_eq!(a.attributes.mode, MODE_BLOCK_MEMBER);
    }
    let i = doc
        .object(instance)
        .unwrap()
        .geometry
        .instance
        .clone()
        .unwrap();
    assert_eq!((i.definition, i.xform), (copy, t(5.0, 0.0, 0.0)));
    assert_eq!(
        drawn_points(&doc, instance),
        [[5.0, 0.0, 0.0], [7.0, 0.0, 0.0]]
    );
    let out = s.file("unique.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.block(copy).unwrap().name, "Pair_1");
    assert_eq!(
        again
            .object(instance)
            .unwrap()
            .geometry
            .instance
            .as_ref()
            .unwrap()
            .definition,
        copy
    );
    doc.undo().unwrap();
    assert!(doc.block(copy).is_none());
    let i = doc
        .object(instance)
        .unwrap()
        .geometry
        .instance
        .clone()
        .unwrap();
    assert_eq!((i.definition, i.xform), (def, t(1.0, 0.0, 0.0)));
}

fn doc_layer(tx: &narwhal_host_document::Transaction<'_>) -> Id {
    tx.document().layers()[0].id
}

fn layer(name: &str, parent: Id, template: &Layer) -> Layer {
    Layer {
        id: Id::new_random(),
        name: name.into(),
        parent,
        ..template.clone()
    }
}

#[test]
fn layer_tree_sublayers_moves_paths_and_tree_delete() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("bl-layers");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let template = doc.layers()[0].clone();
    let frame = layer("Frame", Id::NIL, &template);
    let bolts = layer("Bolts", frame.id, &template);
    let m6 = layer("M6", bolts.id, &template);
    let mut tx = doc.begin("Layers");
    for l in [&frame, &bolts, &m6] {
        tx.add_layer(l.clone()).unwrap();
    }
    assert!(
        tx.move_layer(frame.id, m6.id)
            .unwrap_err()
            .message()
            .contains("sublayer"),
        "no cycles"
    );
    assert!(tx.move_layer(frame.id, frame.id).is_err());
    assert!(tx.commit());
    assert_eq!(
        doc.layer_full_path(m6.id).as_deref(),
        Some("Frame::Bolts::M6")
    );
    assert_eq!(doc.layer_by_path("Frame::Bolts"), Some(bolts.id));
    let out = s.file("tree.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(
        again.layer_full_path(m6.id).as_deref(),
        Some("Frame::Bolts::M6")
    );
    // move M6 to the top level, then under Frame
    let mut tx = doc.begin("Move layer");
    tx.move_layer(m6.id, Id::NIL).unwrap();
    assert!(tx.commit());
    assert_eq!(doc.layer_full_path(m6.id).as_deref(), Some("M6"));
    let mut tx = doc.begin("Move layer");
    tx.move_layer(m6.id, frame.id).unwrap();
    assert!(tx.commit());
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.layer_full_path(m6.id).as_deref(), Some("Frame::M6"));
    // a parent with children: refused alone; a tree with an object: refused; else one record
    let mut tx = doc.begin("Delete");
    assert!(tx
        .delete_layer(frame.id)
        .unwrap_err()
        .message()
        .contains("child"));
    let mut o = tx.document().object(oid(2)).unwrap().clone();
    o.attributes.layer = bolts.id;
    tx.replace_object(o).unwrap();
    let e = tx.delete_layer_tree(frame.id).unwrap_err();
    assert!(
        e.message().contains("Frame::Bolts") && e.message().contains("1 object"),
        "{e}"
    );
    tx.cancel();
    let count = doc.layers().len();
    let records_before = doc.undo_count();
    let mut tx = doc.begin("Delete");
    tx.delete_layer_tree(frame.id).unwrap();
    assert!(tx.commit());
    assert_eq!(
        (doc.layers().len(), doc.undo_count()),
        (count - 3, records_before + 1)
    );
    let gone = s.file("gone.3dm");
    doc.save_3dm(&gone).unwrap();
    assert_eq!(Document::open_3dm(&gone).unwrap().layers().len(), count - 3);
    for _ in 0..4 {
        doc.undo().unwrap();
    }
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
}

#[test]
fn layer_path_creates_parents_and_duplicate_copies_one_layer_only() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("layer-path-dup");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let template = doc.layers()[0].clone();
    let layers_before = doc.layers().len();
    let records = doc.undo_count();
    let mut tx = doc.begin("New layer");
    let bolts = tx.add_layer_path("Parts::Bolts", &template).unwrap();
    assert!(
        tx.add_layer_path("Parts::Bolts", &template).is_err(),
        "an existing path is refused"
    );
    assert!(tx.add_layer_path("Parts::", &template).is_err());
    assert!(tx.commit());
    assert_eq!(
        (doc.layers().len(), doc.undo_count()),
        (layers_before + 2, records + 1),
        "parent and child in one record"
    );
    let parts = doc.layer_by_path("Parts").unwrap();
    assert_eq!(doc.layer(bolts).unwrap().parent, parts);
    // a third level under an existing parent adds only the missing one
    let mut tx = doc.begin("New layer");
    let nuts = tx.add_layer_path("Parts::Bolts::Nuts", &template).unwrap();
    tx.commit();
    assert_eq!(
        (doc.layers().len(), doc.layer(nuts).unwrap().parent),
        (layers_before + 3, bolts)
    );
    // objects on Parts and on its sublayer; Parts carries a linetype
    let dashed = doc.linetypes()[0].id;
    let mut tx = doc.begin("Fill");
    for (tag, on) in [(1, parts), (3, bolts)] {
        let mut o = tx.document().object(oid(tag)).unwrap().clone();
        o.attributes.layer = on;
        tx.replace_object(o).unwrap();
    }
    tx.set_layer_linetype(parts, Some(dashed)).unwrap();
    tx.commit();
    let objects = doc.object_ids().len();
    let mut tx = doc.begin("Duplicate layer");
    let copy = tx.duplicate_layer(parts).unwrap();
    assert!(tx.commit());
    assert_eq!(
        doc.layers().len(),
        layers_before + 4,
        "only the layer itself is copied"
    );
    assert!(
        !doc.layers().iter().any(|l| l.parent == copy),
        "no sublayers copied"
    );
    assert_eq!(doc.layer(copy).unwrap().parent, Id::NIL);
    let on_copy: Vec<Id> = doc
        .object_ids()
        .iter()
        .copied()
        .filter(|id| doc.object(*id).unwrap().attributes.layer == copy)
        .collect();
    assert_eq!(
        (on_copy.len(), doc.object_ids().len()),
        (1, objects + 1),
        "only the layer's own objects"
    );
    assert_eq!(doc.layer_linetype(copy).map(|l| l.id), Some(dashed));
    assert_eq!(
        doc.layer(copy).unwrap().name,
        "Layer 01",
        "the next free default name"
    );
    assert_eq!(doc.current_layer(), copy, "the duplicate becomes current");
    let mut tx = doc.begin("Duplicate layer");
    let second = tx.duplicate_layer(parts).unwrap();
    assert_eq!(tx.document().layer(second).unwrap().name, "Layer 02");
    tx.cancel();
    let out = s.file("dup.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.layer_by_path("Layer 01"), Some(copy));
    assert_eq!(again.current_layer(), copy, "the current layer is saved");
    assert_eq!(again.layer_linetype(copy).map(|l| l.id), Some(dashed));
    doc.undo().unwrap();
    assert!(
        doc.layer(copy).is_none() && doc.object_ids().len() == objects,
        "one Undo removes layer and objects"
    );
    assert_eq!(
        doc.current_layer(),
        Document::open_3dm(&src).unwrap().current_layer(),
        "Undo restores the current layer"
    );
}

/// #1554: a sublayer listed before its parent keeps the parent through .3dm and .narwhal
/// save and reopen -- both layers new, and both layers already in the opened file.
#[test]
fn sublayer_listed_before_its_parent_keeps_the_parent_on_save_and_reopen() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("bl-child-first");
    let src = fixture(&s);
    let reopened = |doc: &mut Document, child: Id, name: &str| {
        let out = s.file(&format!("{name}.3dm"));
        doc.save_3dm(&out).unwrap();
        let a = Document::open_3dm(&out).unwrap().layer_full_path(child);
        let nw = s.file(&format!("{name}.narwhal"));
        doc.save_narwhal(&nw).unwrap();
        let b = Document::open_narwhal(&nw).unwrap().layer_full_path(child);
        (a, b)
    };
    let both = |p: &str| (Some(p.to_string()), Some(p.to_string()));
    // row 1: parent first
    let mut doc = Document::open_3dm(&src).unwrap();
    let template = doc.layers()[0].clone();
    let (p, c) = (
        layer("P", Id::NIL, &template),
        layer("C", Id::NIL, &template),
    );
    let mut tx = doc.begin("Layers");
    tx.add_layer(p.clone()).unwrap();
    tx.add_layer(c.clone()).unwrap();
    tx.move_layer(c.id, p.id).unwrap();
    assert!(tx.commit());
    assert_eq!(reopened(&mut doc, c.id, "r1"), both("P::C"));
    // row 2: child first, both new
    let mut doc = Document::open_3dm(&src).unwrap();
    let (p, c) = (
        layer("P", Id::NIL, &template),
        layer("C", Id::NIL, &template),
    );
    let mut tx = doc.begin("Layers");
    tx.add_layer(c.clone()).unwrap();
    tx.add_layer(p.clone()).unwrap();
    tx.move_layer(c.id, p.id).unwrap();
    assert!(tx.commit());
    assert_eq!(doc.layer_full_path(c.id).as_deref(), Some("P::C"));
    assert_eq!(reopened(&mut doc, c.id, "r2"), both("P::C"));
}

/// #1554 row 3: both layers already in the opened file, child first, then moved under the
/// parent -- the read side must keep a parent stored after its sublayer.
#[test]
fn sublayer_stored_before_its_parent_in_the_opened_file_keeps_the_parent() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("bl-child-first-file");
    let src = fixture(&s);
    let doc = Document::open_3dm(&src).unwrap();
    let template = doc.layers()[0].clone();
    let mut doc = Document::open_3dm(&src).unwrap();
    let (p, c) = (
        layer("P", Id::NIL, &template),
        layer("C", Id::NIL, &template),
    );
    let mut tx = doc.begin("Layers");
    tx.add_layer(c.clone()).unwrap();
    tx.add_layer(p.clone()).unwrap();
    assert!(tx.commit());
    let flat = s.file("flat.3dm");
    doc.save_3dm(&flat).unwrap();
    let mut doc = Document::open_3dm(&flat).unwrap();
    let mut tx = doc.begin("Move layer");
    tx.move_layer(c.id, p.id).unwrap();
    assert!(tx.commit());
    assert_eq!(doc.layer_full_path(c.id).as_deref(), Some("P::C"));
    let out = s.file("r3.3dm");
    doc.save_3dm(&out).unwrap();
    let a = Document::open_3dm(&out).unwrap().layer_full_path(c.id);
    let nw = s.file("r3.narwhal");
    doc.save_narwhal(&nw).unwrap();
    let b = Document::open_narwhal(&nw).unwrap().layer_full_path(c.id);
    assert_eq!((a.as_deref(), b.as_deref()), (Some("P::C"), Some("P::C")));
}
