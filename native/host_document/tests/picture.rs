// SPDX-License-Identifier: GPL-3.0-or-later
//! The Picture command: an exact planar rectangle with a "Picture" material whose bitmap
//! texture names an image embedded in the document; placement, material and image bytes
//! survive .3dm and .narwhal save and reopen exactly, as one Undo step.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::{Document, Id};

#[test]
fn a_picture_is_placed_exactly_and_its_image_is_saved_in_the_document() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("pic1");
    let image: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
    let mut doc = Document::new().unwrap();
    let layer = doc.current_layer();
    let n = doc.undo_count();
    let mut t = doc.begin("Picture");
    let id = t
        .add_picture(
            [1.0, 2.0, 3.0],
            [4.0, 0.0, 0.0],
            [0.0, 3.0, 0.0],
            "ref.png",
            &image,
            layer,
        )
        .unwrap();
    assert!(
        t.add_picture(
            [0.0; 3],
            [1.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            "x.png",
            &image,
            layer
        )
        .is_err(),
        "a degenerate rectangle is refused"
    );
    assert!(
        t.add_picture(
            [0.0; 3],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            "ref.png",
            b"other",
            layer
        )
        .is_err(),
        "another image under the same name is refused"
    );
    t.commit();
    assert_eq!(doc.undo_count(), n + 1);
    let check = |d: &Document, id: Id| {
        let (name, bytes) = d.picture_image(id).unwrap().expect("the picture's image");
        assert_eq!(name, "ref.png");
        assert_eq!(bytes, &image[..]);
        let m = d.object_material(id, None).unwrap().unwrap();
        assert_eq!(m.name, "Picture");
        let g = d.display(id).unwrap();
        let text = format!("{g:?}");
        // The exact corners: (1,2,3) .. (5,5,3).
        for c in ["1.0, 2.0, 3.0", "5.0, 5.0, 3.0"] {
            assert!(text.contains(c), "{c} in {text:.400}");
        }
    };
    check(&doc, id);
    let a = s.file("a.3dm");
    doc.save_3dm(&a).unwrap();
    check(&Document::open_3dm(&a).unwrap(), id);
    let b = s.file("b.narwhal");
    doc.save_narwhal(&b).unwrap();
    check(&Document::open_narwhal(&b).unwrap(), id);
    doc.undo().unwrap();
    assert!(doc.object(id).is_none());
    assert!(
        doc.embedded_file("ref.png").is_none(),
        "the embedding is undone too"
    );
}

#[test]
fn inserted_picture_assets_resolve_collisions_and_follow_the_one_transaction() {
    assert!(narwhal_host_document::opennurbs_available());
    let scratch = Scratch::new("picture-insert");
    let add = |doc: &mut Document, bytes: &[u8]| {
        let layer = doc.current_layer();
        let mut t = doc.begin("Picture");
        let id = t
            .add_picture(
                [1.0, 2.0, 3.0],
                [4.0, 0.0, 0.0],
                [0.0, 3.0, 0.0],
                "ref.png",
                bytes,
                layer,
            )
            .unwrap();
        t.commit();
        id
    };
    let mut source = Document::new().unwrap();
    let source_id = add(&mut source, b"incoming");
    let source_material = source
        .object_material(source_id, None)
        .unwrap()
        .unwrap()
        .clone();
    let path = scratch.file("source.narwhal");
    source.save_narwhal(&path).unwrap();
    let mut dest = Document::new().unwrap();
    let resident = add(&mut dest, b"resident");
    let snapshot = |d: &Document| {
        (
            d.objects().cloned().collect::<Vec<_>>(),
            d.materials().to_vec(),
            d.embedded_file("ref.png").cloned(),
            d.embedded_file("ref.png (1)").cloned(),
        )
    };
    let before = snapshot(&dest);
    let count = dest.undo_count();
    let mut t = dest.begin("Paste");
    let made = t.insert_file(&path, None).unwrap();
    t.commit();
    assert_eq!(made.len(), 1);
    assert_eq!(dest.undo_count(), count + 1);
    assert_eq!(
        dest.picture_image(resident).unwrap().unwrap(),
        ("ref.png", &b"resident"[..])
    );
    assert_eq!(
        dest.picture_image(made[0]).unwrap().unwrap(),
        ("ref.png (1)", &b"incoming"[..])
    );
    assert_eq!(dest.materials().len(), 2);
    assert_eq!(
        dest.object_material(made[0], None).unwrap().unwrap().name,
        "Picture (1)"
    );
    for extension in ["3dm", "narwhal"] {
        let path = scratch.file(&format!("dest.{extension}"));
        let reopened = if extension == "3dm" {
            dest.save_3dm(&path).unwrap();
            Document::open_3dm(&path).unwrap()
        } else {
            dest.save_narwhal(&path).unwrap();
            Document::open_narwhal(&path).unwrap()
        };
        assert_eq!(
            reopened.picture_image(resident).unwrap().unwrap().1,
            b"resident"
        );
        assert_eq!(
            reopened.picture_image(made[0]).unwrap().unwrap().1,
            b"incoming"
        );
    }
    dest.undo().unwrap();
    assert_eq!(snapshot(&dest), before);
    dest.redo().unwrap();
    assert_eq!(dest.picture_image(made[0]).unwrap().unwrap().1, b"incoming");
    // A cancelled insert must also remove its newly imported tables/assets.
    let before = snapshot(&dest);
    let mut t = dest.begin("Cancelled paste");
    t.insert_file(&path, None).unwrap();
    t.cancel();
    assert_eq!(snapshot(&dest), before);
    // Same-document payload: an existing UUID must not create duplicate material IDs.
    let mut t = source.begin("Paste");
    let made = t.insert_file(&path, None).unwrap();
    t.commit();
    let copied = source.object_material(made[0], None).unwrap().unwrap();
    assert_ne!(copied.id, source_material.id);
    assert_eq!(
        source.picture_image(made[0]).unwrap().unwrap(),
        ("ref.png", &b"incoming"[..])
    );
}
