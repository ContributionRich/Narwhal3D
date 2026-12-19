// SPDX-License-Identifier: GPL-3.0-or-later
//! One Undo history: property tests over random command sequences.
mod common;
use common::{require_opennurbs, Rng, Scratch};
use narwhal_host_document::{build, Document, Id, Layer, Object};
use std::sync::Arc;

type State = (Vec<Layer>, Vec<Object>);
fn state(doc: &Document) -> State {
    (doc.layers().to_vec(), doc.objects().cloned().collect())
}

fn curve() -> Arc<[u8]> {
    let cv = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 2.0, 0.0, 0.0];
    build::nurbs_curve(3, false, 3, 3, &cv, &[0.0, 0.0, 1.0, 1.0]).unwrap()
}

/// One random command: 1..4 random edits, then commit, cancel or drop.
fn command(doc: &mut Document, rng: &mut Rng, geometry: &Arc<[u8]>) -> (bool, &'static str) {
    let layer0 = doc.layers()[0].id;
    let template = doc.new_object(geometry.clone(), layer0).unwrap();
    let ending = rng.below(10);
    let mut tx = doc.begin("cmd");
    for _ in 0..1 + rng.below(4) {
        let ids: Vec<Id> = tx.document().object_ids().to_vec();
        let layers: Vec<Id> = tx.document().layers().iter().map(|l| l.id).collect();
        match rng.below(6) {
            0 | 1 => {
                let mut o = template.clone();
                o.id = Id::new_random();
                o.attributes.layer = layers[rng.below(layers.len() as u64) as usize];
                o.attributes.name = format!("n{}", rng.below(1000));
                tx.add_object(o).unwrap();
            }
            2 if !ids.is_empty() => {
                tx.delete_object(ids[rng.below(ids.len() as u64) as usize])
                    .unwrap();
            }
            3 if !ids.is_empty() => {
                let mut o = tx
                    .document()
                    .object(ids[rng.below(ids.len() as u64) as usize])
                    .unwrap()
                    .clone();
                o.attributes.name = format!("r{}", rng.below(1000));
                o.attributes.visible = rng.below(2) == 0;
                tx.replace_object(o).unwrap();
            }
            4 => {
                let parent = if rng.below(2) == 0 {
                    Id::NIL
                } else {
                    layers[rng.below(layers.len() as u64) as usize]
                };
                tx.add_layer(Layer {
                    id: Id::new_random(),
                    name: format!("L{}", rng.below(99)),
                    parent,
                    color: [9, 9, 9, 255],
                    visible: true,
                    locked: false,
                    plot_color: None,
                    plot_weight: 0.0,
                })
                .unwrap();
            }
            _ => {
                let mut l = tx.document().layers()[rng.below(layers.len() as u64) as usize].clone();
                l.locked = !l.locked;
                tx.set_layer(l).unwrap();
            }
        }
    }
    match ending {
        0 => {
            tx.cancel();
            (false, "cancel")
        }
        1 => {
            drop(tx);
            (false, "drop")
        }
        _ => (tx.commit(), "commit"),
    }
}

#[test]
fn random_commands_undo_and_redo_exactly() {
    if !require_opennurbs() {
        return;
    }
    let geometry = curve();
    for seed in 1..=40u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut doc = Document::new().unwrap();
        let mut states: Vec<State> = vec![state(&doc)];
        for _ in 0..25 {
            let before = state(&doc);
            let records = doc.undo_count();
            let (recorded, how) = command(&mut doc, &mut rng, &geometry);
            if recorded {
                assert_eq!(doc.undo_count(), records + 1, "one record per command");
                assert!(!doc.can_redo(), "a new command clears Redo");
                states.push(state(&doc));
            } else {
                assert_eq!(doc.undo_count(), records, "{how}: no record");
                assert_eq!(state(&doc), before, "{how}: the document is unchanged");
            }
            // sometimes walk back and forth
            if rng.below(4) == 0 && doc.can_undo() {
                let k = 1 + rng.below(doc.undo_count() as u64) as usize;
                for i in 1..=k {
                    doc.undo().unwrap();
                    assert_eq!(
                        state(&doc),
                        states[states.len() - 1 - i],
                        "seed {seed}: undo {i}"
                    );
                }
                let back = rng.below(k as u64 + 1) as usize;
                for i in (k - back..k).rev() {
                    doc.redo().unwrap();
                    assert_eq!(
                        state(&doc),
                        states[states.len() - 1 - i],
                        "seed {seed}: redo"
                    );
                }
                states.truncate(states.len() - (k - back));
            }
        }
        while doc.can_undo() {
            doc.undo().unwrap();
        }
        assert_eq!(state(&doc), states[0], "seed {seed}: all the way back");
    }
}

#[test]
fn empty_commit_makes_no_record_and_redo_survives_nothing_else() {
    if !require_opennurbs() {
        return;
    }
    let mut doc = Document::new().unwrap();
    assert!(!doc.begin("Nothing").commit());
    assert_eq!(doc.undo_count(), 0);
    let l = doc.layers()[0].clone();
    let mut tx = doc.begin("Same");
    tx.set_layer(l).unwrap(); // unchanged: not a change
    assert!(!tx.commit());
    assert!(!doc.is_modified());
}

#[test]
fn undo_deselects_what_it_removes_and_names_records() {
    if !require_opennurbs() {
        return;
    }
    let mut doc = Document::new().unwrap();
    let o = doc.new_object(curve(), doc.layers()[0].id).unwrap();
    let id = o.id;
    let mut tx = doc.begin("Curve");
    tx.add_object(o).unwrap();
    tx.commit();
    assert!(doc.select(id, true));
    assert_eq!(doc.undo_name(), Some("Curve"));
    assert_eq!(doc.undo().unwrap(), "Curve");
    assert!(doc.selection().is_empty());
    assert!(
        !doc.select(id, true),
        "cannot select an object that is gone"
    );
    assert_eq!(doc.redo().unwrap(), "Curve");
    assert!(doc.object(id).is_some());
    assert_eq!(doc.take_changed(), vec![id]);
}

#[test]
fn undo_limit_drops_oldest() {
    if !require_opennurbs() {
        return;
    }
    let mut doc = Document::new().unwrap();
    doc.set_undo_limit(3);
    for i in 0..5 {
        let mut l = doc.layers()[0].clone();
        l.name = format!("v{i}");
        let mut tx = doc.begin(&format!("c{i}"));
        tx.set_layer(l).unwrap();
        tx.commit();
    }
    assert_eq!(doc.undo_count(), 3);
    while doc.can_undo() {
        doc.undo().unwrap();
    }
    assert_eq!(doc.layers()[0].name, "v1");
}

#[test]
fn undo_after_save_round_trips_through_the_file() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("hist");
    let mut doc = Document::new().unwrap();
    let o = doc.new_object(curve(), doc.layers()[0].id).unwrap();
    let id = o.id;
    let mut tx = doc.begin("Add");
    tx.add_object(o).unwrap();
    tx.commit();
    let mut tx = doc.begin("Delete");
    tx.delete_object(id).unwrap();
    tx.commit();
    doc.undo().unwrap();
    doc.save_3dm(&s.file("u.3dm")).unwrap();
    assert!(Document::open_3dm(&s.file("u.3dm"))
        .unwrap()
        .object(id)
        .is_some());
}

fn layer_named(doc: &Document, name: &str) -> Id {
    doc.layers()
        .iter()
        .find(|l| l.name == name)
        .unwrap_or_else(|| panic!("no layer {name}"))
        .id
}

fn layer_names(doc: &Document) -> Vec<(Id, String)> {
    doc.object_ids()
        .iter()
        .map(|id| {
            let l = doc.object(*id).unwrap().attributes.layer;
            (*id, doc.layer(l).unwrap().name.clone())
        })
        .collect()
}

#[test]
fn deleting_a_layer_of_the_opened_file() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("dlayer");
    let src = s.file("fixture.3dm");
    narwhal_host_document::testing::write_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let (default, parts, bolts) = (
        layer_named(&doc, "Default"),
        layer_named(&doc, "Parts"),
        layer_named(&doc, "Bolts"),
    );
    let before = state(&doc);
    let records = doc.undo_count();
    // refused while it has objects or child layers; a refusal records nothing
    let mut tx = doc.begin("Delete layer");
    let e = tx.delete_layer(bolts).unwrap_err();
    assert!(e.message().contains("holds 1 object"), "{e}");
    let e = tx.delete_layer(parts).unwrap_err();
    assert!(e.message().contains("refused"), "{e}");
    assert!(!tx.commit());
    let lonely = Layer {
        id: Id::new_random(),
        name: "Empty parent".into(),
        parent: Id::NIL,
        ..doc.layers()[0].clone()
    };
    let kid = Layer {
        id: Id::new_random(),
        name: "Kid".into(),
        parent: lonely.id,
        ..doc.layers()[0].clone()
    };
    let mut tx = doc.begin("Delete layer");
    tx.add_layer(lonely.clone()).unwrap();
    tx.add_layer(kid).unwrap();
    let e = tx.delete_layer(lonely.id).unwrap_err();
    assert!(e.message().contains("child layers"), "{e}");
    tx.cancel();
    assert_eq!(state(&doc), before);
    // move the cylinder off Bolts, then delete Bolts: one record
    let cylinder = doc
        .object_ids()
        .iter()
        .copied()
        .find(|id| doc.object(*id).unwrap().attributes.layer == bolts)
        .unwrap();
    let mut tx = doc.begin("Delete layer");
    let mut o = tx.document().object(cylinder).unwrap().clone();
    o.attributes.layer = default;
    tx.replace_object(o).unwrap();
    tx.delete_layer(bolts).unwrap();
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), records + 1, "one Undo record");
    assert!(doc.layer(bolts).is_none());
    let expected = layer_names(&doc);
    let out = s.file("deleted.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert!(
        again.layers().iter().all(|l| l.name != "Bolts"),
        "the layer is gone from the file"
    );
    assert_eq!(again.layers().len(), before.0.len() - 1);
    assert_eq!(
        layer_names(&again),
        expected,
        "every object keeps its layer after the indices shift"
    );
    // Undo restores the layer and the cylinder on it
    doc.undo().unwrap();
    assert_eq!(state(&doc), before);
    doc.save_3dm(&s.file("undone.3dm")).unwrap();
    let undone = Document::open_3dm(&s.file("undone.3dm")).unwrap();
    assert_eq!(undone.object(cylinder).unwrap().attributes.layer, bolts);
}

#[test]
fn the_current_and_the_last_layer_cannot_be_deleted() {
    if !require_opennurbs() {
        return;
    }
    let mut doc = Document::new().unwrap();
    assert_eq!(doc.layers().len(), 1);
    let only = doc.layers()[0].id;
    let mut tx = doc.begin("Delete layer");
    let e = tx.delete_layer(only).unwrap_err();
    assert!(e.message().contains("at least one layer"), "{e}");
    drop(tx);
    let s = Scratch::new("dcur");
    let src = s.file("fixture.3dm");
    narwhal_host_document::testing::write_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let current = doc.current_layer();
    assert_eq!(
        current,
        layer_named(&doc, "Default"),
        "the fixture names Default as current"
    );
    // empty Default, then it is refused only because it is current
    let held: Vec<Id> = doc
        .object_ids()
        .iter()
        .copied()
        .filter(|id| doc.object(*id).unwrap().attributes.layer == current)
        .collect();
    let mut tx = doc.begin("Delete layer");
    for id in held {
        tx.delete_object(id).unwrap();
    }
    let e = tx.delete_layer(current).unwrap_err();
    assert!(e.message().contains("current layer"), "{e}");
}

/// The dirty flag follows the Undo history: Undo back to the saved point is clean, a new
/// edit after Undo is not (even at the same depth), a cancelled command changes nothing,
/// and a save that captured an earlier state leaves later edits dirty.
#[test]
fn modified_tracks_the_saved_point_through_undo_and_redo() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("dirty");
    let f = s.file("dirty.3dm");
    let mut doc = Document::new().unwrap();
    assert!(!doc.is_modified(), "a new document is clean");
    let layer0 = doc.layers()[0].id;
    let add = |doc: &mut Document, name: &str| {
        let layer = doc.layers()[0].id;
        let mut o = doc.new_object(curve(), layer).unwrap();
        o.attributes.name = name.into();
        let mut tx = doc.begin("add");
        tx.add_object(o).unwrap();
        assert!(tx.commit());
    };
    add(&mut doc, "a");
    assert!(doc.is_modified());
    doc.save_3dm(&f).unwrap();
    assert!(!doc.is_modified(), "saved");
    add(&mut doc, "b");
    assert!(doc.is_modified());
    doc.undo().unwrap();
    assert!(!doc.is_modified(), "Undo back to the saved point is clean");
    doc.undo().unwrap();
    assert!(doc.is_modified(), "Undo past the saved point is dirty");
    doc.redo().unwrap();
    assert!(!doc.is_modified(), "Redo back to the saved point is clean");
    // A different edit at the same Undo depth is not the saved state.
    add(&mut doc, "c");
    doc.undo().unwrap();
    add(&mut doc, "d");
    doc.undo().unwrap();
    assert!(!doc.is_modified());
    add(&mut doc, "e");
    assert!(doc.is_modified(), "a new edit after Undo is dirty");
    // A cancelled command leaves the flag alone.
    doc.save_3dm(&f).unwrap();
    let o = doc.new_object(curve(), layer0).unwrap();
    let mut tx = doc.begin("cancelled");
    tx.add_object(o).unwrap();
    tx.cancel();
    assert!(!doc.is_modified());
    // A save that captured an earlier state (written while editing continued).
    let captured = doc.edit_state();
    add(&mut doc, "f");
    doc.mark_saved(captured);
    assert!(
        doc.is_modified(),
        "the edit made during the save is unsaved"
    );
    doc.undo().unwrap();
    assert!(!doc.is_modified());
    // Records trimmed by the Undo limit: an empty Undo stack is not the saved state.
    let mut doc = Document::new().unwrap();
    doc.set_undo_limit(1);
    add(&mut doc, "a");
    add(&mut doc, "b");
    doc.undo().unwrap();
    assert!(!doc.can_undo());
    assert!(doc.is_modified(), "\"a\" is still unsaved");
}
