// SPDX-License-Identifier: GPL-3.0-or-later
//! Layer states and named selections: saved in the file, restored, one record per edit.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::write_structures_fixture;
use narwhal_host_document::{Document, Id};

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

#[test]
fn layer_states_save_restore_and_persist() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("layer-states");
    let src = s.file("st.3dm");
    write_structures_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let template = doc.layers()[0].clone();
    let mut tx = doc.begin("Layers");
    let a = tx.add_layer_path("A", &template).unwrap();
    let b = tx.add_layer_path("B", &template).unwrap();
    tx.commit();
    let snapshot = doc.layers().to_vec();
    let records = doc.undo_count();
    let mut tx = doc.begin("Save layer state");
    assert!(tx.save_layer_state("").is_err());
    tx.save_layer_state("Plot").unwrap();
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), records + 1);
    assert!(
        doc.document_user_text()
            .iter()
            .all(|(k, _)| !k.starts_with("Narwhal3D:")),
        "kept out of user text"
    );
    // change visibility, lock and colour, then restore in one record
    let mut tx = doc.begin("Edit");
    let la = tx.document().layer(a).unwrap().clone();
    tx.set_layer(narwhal_host_document::Layer {
        visible: false,
        ..la
    })
    .unwrap();
    let lb = tx.document().layer(b).unwrap().clone();
    tx.set_layer(narwhal_host_document::Layer {
        locked: true,
        color: [9, 9, 9, 255],
        ..lb
    })
    .unwrap();
    tx.commit();
    let records = doc.undo_count();
    let mut tx = doc.begin("Restore layer state");
    assert_eq!(tx.restore_layer_state("Plot").unwrap(), 2);
    assert!(tx.restore_layer_state("Missing").is_err());
    assert!(tx.commit());
    assert_eq!(
        (doc.layers(), doc.undo_count()),
        (snapshot.as_slice(), records + 1)
    );
    doc.undo().unwrap();
    assert!(
        !doc.layer(a).unwrap().visible,
        "Undo of a restore brings the edits back"
    );
    // stored in the file
    let out = s.file("states.3dm");
    doc.save_3dm(&out).unwrap();
    let mut again = Document::open_3dm(&out).unwrap();
    let states = again.layer_states();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].layers.len(), snapshot.len());
    let mut tx = again.begin("Restore layer state");
    assert_eq!(tx.restore_layer_state("Plot").unwrap(), 2);
    tx.commit();
    assert_eq!(again.layers(), snapshot.as_slice());
    // a layer deleted since is skipped; replacing and deleting states
    let mut tx = again.begin("Delete layer");
    tx.delete_layer(b).unwrap();
    tx.save_layer_state("Plot").unwrap();
    tx.save_layer_state("Other").unwrap();
    tx.commit();
    assert_eq!(
        again
            .layer_states()
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["Plot", "Other"]
    );
    let mut tx = again.begin("Delete layer state");
    tx.delete_layer_state("Plot").unwrap();
    assert!(tx.delete_layer_state("Plot").is_err());
    tx.commit();
    assert_eq!(again.layer_states().len(), 1);
    // users cannot write the reserved entries
    let mut tx = again.begin("Text");
    assert!(tx
        .set_document_user_text("Narwhal3D:LayerStates", Some("[]"))
        .is_err());
}

#[test]
fn named_selections_save_restore_and_persist() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("named-selections");
    let src = s.file("st.3dm");
    write_structures_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let mut tx = doc.begin("Save selection");
    assert!(
        tx.save_named_selection("Empty").is_err(),
        "nothing selected"
    );
    drop(tx);
    doc.select(oid(1), true);
    doc.select(oid(3), true);
    let records = doc.undo_count();
    let mut tx = doc.begin("Save selection");
    tx.save_named_selection("Pair").unwrap();
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), records + 1);
    doc.clear_selection();
    assert_eq!(doc.restore_named_selection("Pair").unwrap(), 2);
    assert_eq!(
        doc.selection().iter().copied().collect::<Vec<_>>(),
        [oid(1), oid(3)]
    );
    assert!(doc.restore_named_selection("Nope").is_err());
    let out = s.file("sel.3dm");
    doc.save_3dm(&out).unwrap();
    let mut again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.named_selections()[0].objects, [oid(1), oid(3)]);
    // an object deleted since is skipped
    let mut tx = again.begin("Delete");
    tx.delete_object(oid(3)).unwrap();
    tx.commit();
    assert_eq!(again.restore_named_selection("Pair").unwrap(), 1);
    assert_eq!(
        again.selection().iter().copied().collect::<Vec<_>>(),
        [oid(1)]
    );
    let mut tx = again.begin("Delete selection");
    tx.delete_named_selection("Pair").unwrap();
    tx.commit();
    assert!(again.named_selections().is_empty());
}
