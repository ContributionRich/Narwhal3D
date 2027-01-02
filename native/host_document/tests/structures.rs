// SPDX-License-Identifier: GPL-3.0-or-later
//! Groups, block definitions and instances, annotations, and object attributes (hidden,
//! locked, colour and material by source): read, edit through transactions, save, reopen,
//! and equal to the plain openNURBS re-save.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::display::{AnnotationKind, DisplayGeometry};
use narwhal_host_document::testing::{records, write_structures_fixture};
use narwhal_host_document::{
    Document, Id, MODE_BLOCK_MEMBER, MODE_HIDDEN, MODE_LOCKED, MODE_NORMAL, SOURCE_LAYER,
    SOURCE_OBJECT, SOURCE_PARENT,
};
use std::path::{Path, PathBuf};

fn tid(kind: u8, tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[14] = kind;
    b[15] = tag;
    Id(b)
}
fn oid(tag: u8) -> Id {
    tid(0, tag)
}
const GREEN: [u8; 4] = [0, 128, 0, 255];
const RED: [u8; 4] = [200, 10, 10, 255];
const OWN: [u8; 4] = [1, 2, 3, 255];

fn translation(x: f64, y: f64, z: f64) -> [f64; 16] {
    [
        1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, y, 0.0, 0.0, 1.0, z, 0.0, 0.0, 0.0, 1.0,
    ]
}

fn fixture(s: &Scratch) -> PathBuf {
    let p = s.file("structures.3dm");
    write_structures_fixture(&p).unwrap();
    p
}

fn line(g: &DisplayGeometry) -> ([f64; 3], [f64; 3]) {
    let DisplayGeometry::Curve(c) = g else {
        panic!("not a curve: {g:?}")
    };
    let n = c.cvs.len() / 4;
    let p = |i: usize| [c.cvs[4 * i], c.cvs[4 * i + 1], c.cvs[4 * i + 2]];
    (p(0), p(n - 1))
}

fn apply(m: &[f64; 16], p: [f64; 3]) -> [f64; 3] {
    let r = |i: usize| m[4 * i] * p[0] + m[4 * i + 1] * p[1] + m[4 * i + 2] * p[2] + m[4 * i + 3];
    [r(0), r(1), r(2)]
}

fn reference_resave(src: &Path, out: &Path) {
    narwhal_host_document::testing::reference_resave(src, out).expect("reference re-save");
}

#[test]
fn reads_groups_materials_blocks_and_modes() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("st-read");
    let doc = Document::open_3dm(&fixture(&s)).unwrap();
    let names: Vec<_> = doc
        .groups()
        .iter()
        .map(|g| (g.id, g.name.as_str()))
        .collect();
    assert_eq!(names, [(tid(0xBB, 1), "Pair"), (tid(0xBB, 2), "Solo")]);
    assert_eq!(doc.group_members(tid(0xBB, 1)), [oid(1), oid(2)]);
    assert_eq!(doc.group_members(tid(0xBB, 2)), [oid(3)]);
    assert_eq!(doc.materials().len(), 1);
    assert_eq!(
        (
            doc.materials()[0].id,
            doc.materials()[0].name.as_str(),
            doc.materials()[0].diffuse
        ),
        (tid(0xCC, 1), "Red", RED)
    );
    let blocks: Vec<_> = doc
        .blocks()
        .iter()
        .map(|b| (b.id, b.name.as_str(), b.members.clone()))
        .collect();
    assert_eq!(
        blocks,
        [
            (tid(0xDD, 1), "Inner", vec![oid(0x10)]),
            (tid(0xDD, 2), "Outer", vec![oid(0x11), oid(0x12)])
        ]
    );
    let a = |t: u8| doc.object(oid(t)).unwrap().attributes.clone();
    assert_eq!(
        (a(1).mode, a(2).mode, a(3).mode, a(0x10).mode),
        (MODE_NORMAL, MODE_HIDDEN, MODE_LOCKED, MODE_BLOCK_MEMBER)
    );
    assert!(a(2).hidden() && !a(2).locked() && a(3).locked() && !a(3).hidden());
    assert_eq!(
        (a(1).material_source, a(1).material),
        (SOURCE_OBJECT, tid(0xCC, 1))
    );
    let outer = doc
        .object(oid(4))
        .unwrap()
        .geometry
        .instance
        .clone()
        .unwrap();
    assert_eq!(
        (outer.definition, outer.xform),
        (tid(0xDD, 2), translation(100.0, 0.0, 0.0))
    );
    let nested = doc
        .object(oid(0x12))
        .unwrap()
        .geometry
        .instance
        .clone()
        .unwrap();
    assert_eq!(
        (nested.definition, nested.xform),
        (tid(0xDD, 1), translation(1.0, 0.0, 0.0))
    );
    assert!(doc.object(oid(1)).unwrap().geometry.instance.is_none());
}

#[test]
fn colour_and_material_resolve_by_source() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("st-color");
    let doc = Document::open_3dm(&fixture(&s)).unwrap();
    let red = Some(tid(0xCC, 1));
    let mat =
        |id: u8, parent: Option<Id>| doc.object_material(oid(id), parent).unwrap().map(|m| m.id);
    assert_eq!(doc.object_color(oid(1), None).unwrap(), RED, "by material");
    assert_eq!(mat(1, None), red, "by object");
    assert_eq!(doc.object_color(oid(3), None).unwrap(), GREEN, "by layer");
    assert_eq!(mat(3, None), None, "the layer has no material");
    assert_eq!(doc.object_color(oid(4), None).unwrap(), OWN, "by object");
    // by parent: the instance's, and by layer outside a block
    assert_eq!(doc.object_color(oid(0x10), Some(oid(4))).unwrap(), OWN);
    assert_eq!(doc.object_color(oid(0x10), None).unwrap(), GREEN);
    assert_eq!(mat(0x10, Some(oid(4))), red);
    assert_eq!(mat(0x10, Some(oid(5))), None);
    assert_eq!(mat(0x10, None), None);
}

#[test]
fn instances_draw_their_definition_through_the_placement() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("st-inst");
    let doc = Document::open_3dm(&fixture(&s)).unwrap();
    let parts = doc.instance_display(oid(4)).unwrap();
    assert_eq!(parts.len(), 2);
    // Outer's own line, moved by the instance; then Inner's line through both placements
    assert_eq!(parts[0].0, translation(100.0, 0.0, 0.0));
    assert_eq!(line(&parts[0].1), ([0.0, 0.0, 0.0], [0.0, 1.0, 0.0]));
    assert_eq!(
        parts[0].2, GREEN,
        "a by-layer member keeps its layer colour"
    );
    assert_eq!(parts[1].0, translation(101.0, 0.0, 0.0));
    let (a, b) = line(&parts[1].1);
    assert_eq!(
        (apply(&parts[1].0, a), apply(&parts[1].0, b)),
        ([101.0, 0.0, 0.0], [102.0, 0.0, 0.0])
    );
    assert_eq!(parts[1].2, OWN, "by parent: the top instance's colour");
    let scaled = doc.instance_display(oid(5)).unwrap();
    assert_eq!(scaled.len(), 1);
    let (a, b) = line(&scaled[0].1);
    assert_eq!(
        (apply(&scaled[0].0, a), apply(&scaled[0].0, b)),
        ([0.0, 0.0, 0.0], [2.0, 0.0, 0.0])
    );
    assert_eq!(scaled[0].2, GREEN, "by parent of a by-layer instance");
    assert!(doc
        .instance_display(oid(1))
        .unwrap_err()
        .message()
        .contains("not a block instance"));
}

#[test]
fn annotations_decode_text_and_placement() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("st-ann");
    let doc = Document::open_3dm(&fixture(&s)).unwrap();
    let ann = |t: u8| match doc.display(oid(t)).unwrap() {
        DisplayGeometry::Annotation(a) => a,
        g => panic!("{t}: not an annotation: {g:?}"),
    };
    let text = ann(6);
    assert_eq!(
        (text.kind, text.text.as_str(), text.measurement),
        (AnnotationKind::Text, "Hello", None)
    );
    assert_eq!(
        text.plane,
        [[0.0, 0.0, 50.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
    );
    assert!(text.points.is_empty());
    let dim = ann(7);
    assert_eq!(dim.kind, AnnotationKind::LinearDimension);
    assert!(
        (dim.measurement.unwrap() - 30.0).abs() < 1e-12,
        "{:?}",
        dim.measurement
    );
    assert_eq!(dim.points.len(), 6);
    let near = |p: [f64; 3], q: [f64; 3]| p.iter().zip(q).all(|(a, b)| (a - b).abs() < 1e-9);
    assert!(
        near(dim.points[0], [0.0, 0.0, 0.0]) && near(dim.points[1], [30.0, 0.0, 0.0]),
        "{:?}",
        dim.points
    );
    assert!(
        near(dim.points[4], [15.0, 5.0, 0.0]),
        "dimension line point {:?}",
        dim.points[4]
    );
    let leader = ann(8);
    assert_eq!(
        (leader.kind, leader.text.as_str()),
        (AnnotationKind::Leader, "Note")
    );
    assert_eq!(
        leader.points,
        [[0.0, 0.0, 0.0], [5.0, 5.0, 0.0], [10.0, 5.0, 0.0]]
    );
    let dot = ann(9);
    assert_eq!(
        (dot.kind, dot.text.as_str(), dot.points.clone()),
        (AnnotationKind::TextDot, "Dot", vec![[5.0, 5.0, 5.0]])
    );
    assert_eq!(dot.plane[0], [5.0, 5.0, 5.0]);
}

#[test]
fn unedited_save_is_record_exact_and_equals_the_reference_resave() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("st-save");
    let src = fixture(&s);
    let ours = s.file("ours.3dm");
    let mut doc = Document::open_3dm(&src).unwrap();
    doc.save_3dm(&ours).unwrap();
    assert_eq!(records(&src).unwrap(), records(&ours).unwrap());
    let theirs = s.file("theirs.3dm");
    reference_resave(&src, &theirs);
    assert_eq!(records(&ours).unwrap(), records(&theirs).unwrap());
    // annotations survive byte-exact, and an attribute-only edit keeps the geometry bytes
    let mut doc = Document::open_3dm(&ours).unwrap();
    let before: Vec<_> = (6..=9)
        .map(|t| doc.geometry_archive(oid(t)).unwrap())
        .collect();
    let mut tx = doc.begin("Hide");
    for t in 6..=9 {
        let mut o = tx.document().object(oid(t)).unwrap().clone();
        o.attributes.set_hidden(true).unwrap();
        tx.replace_object(o).unwrap();
    }
    assert!(tx.commit());
    let hidden = s.file("hidden.3dm");
    doc.save_3dm(&hidden).unwrap();
    let again = Document::open_3dm(&hidden).unwrap();
    for (i, t) in (6..=9).enumerate() {
        assert_eq!(
            again.geometry_archive(oid(t)).unwrap(),
            before[i],
            "annotation {t} bytes"
        );
        assert!(again.object(oid(t)).unwrap().attributes.hidden());
    }
}

#[test]
fn group_table_edits_are_one_record_and_survive_reopen() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("st-group");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let (pair, solo) = (tid(0xBB, 1), tid(0xBB, 2));
    let records_before = doc.undo_count();
    let mut tx = doc.begin("Group");
    assert!(tx
        .delete_group(pair)
        .unwrap_err()
        .message()
        .contains("refused"));
    let new = tx.add_group("Bolts").unwrap();
    tx.rename_group(solo, "Single").unwrap();
    let mut o = tx.document().object(oid(1)).unwrap().clone();
    o.attributes.groups.clear();
    tx.replace_object(o).unwrap();
    let mut o = tx.document().object(oid(2)).unwrap().clone();
    o.attributes.groups = vec![new];
    tx.replace_object(o).unwrap();
    // the first group goes: the unedited object 3 keeps its (shifted) group by id
    tx.delete_group(pair).unwrap();
    let mut bad = tx.document().object(oid(1)).unwrap().clone();
    bad.attributes.groups.push(pair);
    assert!(tx
        .replace_object(bad)
        .unwrap_err()
        .message()
        .contains("group"));
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), records_before + 1, "one Undo record");
    let out = s.file("grouped.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    let names: Vec<_> = again
        .groups()
        .iter()
        .map(|g| (g.id, g.name.clone()))
        .collect();
    assert_eq!(
        names,
        [(solo, "Single".to_string()), (new, "Bolts".to_string())]
    );
    assert_eq!(again.group_members(solo), [oid(3)]);
    assert_eq!(again.group_members(new), [oid(2)]);
    assert!(again.object(oid(1)).unwrap().attributes.groups.is_empty());
    // Undo restores the table and membership; the save is then the opened file's records
    doc.undo().unwrap();
    assert_eq!(doc.groups().len(), 2);
    assert_eq!(doc.group_members(pair), [oid(1), oid(2)]);
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
}

#[test]
fn explode_and_insert_are_transactions() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("st-explode");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let count = doc.object_ids().len();
    let mut tx = doc.begin("Explode");
    assert!(tx
        .explode(oid(1))
        .unwrap_err()
        .message()
        .contains("not a block instance"));
    let pieces = tx.explode(oid(4)).unwrap();
    assert!(tx.commit());
    assert_eq!(pieces.len(), 2);
    assert!(doc.object(oid(4)).is_none(), "the instance is gone");
    assert_eq!(doc.object_ids().len(), count + 1);
    let curve = doc.object(pieces[0]).unwrap().clone();
    assert_eq!(curve.attributes.mode, MODE_NORMAL);
    assert_eq!(
        line(&doc.display(pieces[0]).unwrap()),
        ([100.0, 0.0, 0.0], [100.0, 1.0, 0.0])
    );
    assert_eq!(doc.object_color(pieces[0], None).unwrap(), GREEN);
    // one level, as the reference application's Explode: the nested instance stays an instance, placed
    let nested = doc.object(pieces[1]).unwrap().clone();
    assert_eq!(nested.attributes.mode, MODE_NORMAL);
    let placement = nested.geometry.instance.clone().unwrap();
    assert_eq!(
        (placement.definition, placement.xform),
        (tid(0xDD, 1), translation(101.0, 0.0, 0.0))
    );
    assert_eq!(
        nested.attributes.color_source, SOURCE_OBJECT,
        "by parent takes the instance's"
    );
    assert_eq!(doc.object_color(pieces[1], None).unwrap(), OWN);
    assert_eq!(
        doc.object_material(pieces[1], None).unwrap().map(|m| m.id),
        Some(tid(0xCC, 1))
    );
    // Insert: a new instance of Inner
    let layer = doc.current_layer();
    assert!(doc
        .new_instance(Id::new_random(), &translation(0.0, 0.0, 0.0), layer)
        .is_err());
    let inserted = doc
        .new_instance(tid(0xDD, 1), &translation(0.0, 0.0, 7.0), layer)
        .unwrap();
    let mut tx = doc.begin("Insert");
    let inserted = tx.add_object(inserted).unwrap();
    assert!(tx.commit());
    let out = s.file("exploded.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert!(again.object(oid(4)).is_none());
    assert_eq!(
        line(&again.display(pieces[0]).unwrap()),
        ([100.0, 0.0, 0.0], [100.0, 1.0, 0.0])
    );
    let p = again.object(pieces[1]).unwrap();
    assert_eq!(
        p.geometry.instance.as_ref().unwrap().xform,
        translation(101.0, 0.0, 0.0)
    );
    assert_eq!(
        (p.attributes.material_source, p.attributes.material),
        (SOURCE_OBJECT, tid(0xCC, 1))
    );
    assert_eq!(again.object_color(pieces[1], None).unwrap(), OWN);
    let parts = again.instance_display(inserted).unwrap();
    let (a, b) = line(&parts[0].1);
    assert_eq!(
        (apply(&parts[0].0, a), apply(&parts[0].0, b)),
        ([0.0, 0.0, 7.0], [1.0, 0.0, 7.0])
    );
    // Undo both: the opened file's records again
    doc.undo().unwrap();
    doc.undo().unwrap();
    assert_eq!(doc.object_ids().len(), count);
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
}

#[test]
fn hidden_locked_colour_and_material_edits_save() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("st-attr");
    let mut doc = Document::open_3dm(&fixture(&s)).unwrap();
    let mut a = doc.object(oid(3)).unwrap().attributes.clone();
    a.set_hidden(false).unwrap();
    assert!(a.locked(), "clearing hidden leaves a locked object locked");
    assert!(a.visible);
    a.set_hidden(true).unwrap();
    assert!(
        a.hidden() && !a.locked() && !a.visible,
        "hidden is not visible (openNURBS couples them)"
    );
    a.set_locked(false).unwrap();
    assert!(a.hidden(), "clearing locked leaves a hidden object hidden");
    a.set_locked(true).unwrap();
    assert!(a.visible);
    let mut member = doc.object(oid(0x10)).unwrap().attributes.clone();
    assert!(member
        .set_hidden(true)
        .unwrap_err()
        .message()
        .contains("refused"));
    assert!(member
        .set_locked(false)
        .unwrap_err()
        .message()
        .contains("refused"));
    assert!(a.set_color(9, None).is_err() && a.set_material_source(2).is_err());
    let mut tx = doc.begin("Properties");
    let mut o = tx.document().object(oid(2)).unwrap().clone();
    o.attributes.set_hidden(false).unwrap();
    o.attributes.set_locked(true).unwrap();
    o.attributes
        .set_color(SOURCE_OBJECT, Some([9, 8, 7, 255]))
        .unwrap();
    o.attributes.set_material_source(SOURCE_OBJECT).unwrap();
    o.attributes.material = tid(0xCC, 1);
    tx.replace_object(o).unwrap();
    let mut o = tx.document().object(oid(1)).unwrap().clone();
    o.attributes.set_color(SOURCE_LAYER, None).unwrap();
    o.attributes.set_material_source(SOURCE_PARENT).unwrap();
    o.attributes.material = Id::NIL;
    tx.replace_object(o).unwrap();
    // the mode is what saves, even when only the field is set
    let mut o = tx.document().object(oid(3)).unwrap().clone();
    o.attributes.mode = MODE_HIDDEN;
    tx.replace_object(o).unwrap();
    let mut bad = tx.document().object(oid(3)).unwrap().clone();
    bad.attributes.material = Id::new_random();
    assert!(tx
        .replace_object(bad)
        .unwrap_err()
        .message()
        .contains("material"));
    assert!(tx.commit());
    let out = s.file("attrs.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    let two = &again.object(oid(2)).unwrap().attributes;
    assert_eq!(
        (
            two.mode,
            two.color_source,
            two.color,
            two.material_source,
            two.material
        ),
        (
            MODE_LOCKED,
            SOURCE_OBJECT,
            [9, 8, 7, 255],
            SOURCE_OBJECT,
            tid(0xCC, 1)
        )
    );
    assert_eq!(again.object_color(oid(2), None).unwrap(), [9, 8, 7, 255]);
    let one = &again.object(oid(1)).unwrap().attributes;
    assert_eq!(
        (one.color_source, one.material_source, one.material),
        (SOURCE_LAYER, SOURCE_PARENT, Id::NIL)
    );
    assert_eq!(again.object_color(oid(1), None).unwrap(), GREEN);
    assert_eq!(again.object_material(oid(1), None).unwrap(), None);
    assert_eq!(again.object(oid(3)).unwrap().attributes.mode, MODE_HIDDEN);
}

#[test]
fn purge_tables_chooses_what_goes() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("st-purge-tables");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let mut tx = doc.begin("Group");
    let empty = tx.add_group("Empty").unwrap();
    let template = tx.document().layers()[0].clone();
    tx.add_layer(narwhal_host_document::Layer {
        id: narwhal_host_document::Id::new_random(),
        name: "Spare".into(),
        parent: narwhal_host_document::Id::NIL,
        ..template
    })
    .unwrap();
    tx.commit();
    let layers = doc.layers().len();
    // Groups=No and Layers=No: the empty group and every layer stay.
    let mut tx = doc.begin("Purge");
    let r = tx
        .purge_tables(narwhal_host_document::PurgeTables {
            groups: false,
            layers: false,
            ..Default::default()
        })
        .unwrap();
    tx.commit();
    assert!(r.groups.is_empty() && r.layers.is_empty());
    assert!(doc.group(empty).is_some());
    assert_eq!(doc.layers().len(), layers);
    // The default purges the empty group (not the groups that hold objects).
    let mut tx = doc.begin("Purge");
    let r = tx.purge_tables(Default::default()).unwrap();
    tx.commit();
    assert_eq!(r.groups, vec![empty]);
    assert!(!r.layers.is_empty(), "the spare layer goes by default");
    assert!(doc.group(empty).is_none());
    assert!(doc.group(tid(0xBB, 1)).is_some());
}
