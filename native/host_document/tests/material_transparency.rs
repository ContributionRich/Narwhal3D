// SPDX-License-Identifier: GPL-3.0-or-later
//! Render-material transparency (openNURBS ON_Material::Transparency) is read, edited
//! as one Undo step, and survives .3dm and .narwhal save and reopen exactly.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::Document;

#[test]
fn transparency_survives_save_and_reopen_exactly() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("mt1");
    let mut doc = Document::new().unwrap();
    let mut t = doc.begin("Material");
    let id = t.add_material("Glass", [10, 20, 30, 255]).unwrap();
    t.commit();
    assert_eq!(
        doc.materials()[0].transparency,
        0.0,
        "new materials are opaque"
    );
    let mut t = doc.begin("Transparency");
    t.set_material_transparency(id, 0.3).unwrap();
    assert!(
        t.set_material_transparency(id, 1.5).is_err(),
        "outside 0..1 refused"
    );
    t.commit();
    let value = |d: &Document| {
        d.materials()
            .iter()
            .find(|m| m.id == id)
            .unwrap()
            .transparency
    };
    assert_eq!(value(&doc), 0.3);
    doc.undo().unwrap();
    assert_eq!(value(&doc), 0.0, "one Undo step");
    doc.redo().unwrap();
    // A new material (written whole) and then an edited one (flag 1) both round-trip.
    let a = s.file("a.3dm");
    doc.save_3dm(&a).unwrap();
    let mut back = Document::open_3dm(&a).unwrap();
    assert_eq!(value(&back), 0.3);
    let mut t = back.begin("Transparency");
    t.set_material_transparency(id, 0.75).unwrap();
    t.commit();
    let b = s.file("b.3dm");
    back.save_3dm(&b).unwrap();
    assert_eq!(value(&Document::open_3dm(&b).unwrap()), 0.75);
    let n = s.file("c.narwhal");
    back.save_narwhal(&n).unwrap();
    assert_eq!(value(&Document::open_narwhal(&n).unwrap()), 0.75);
}
