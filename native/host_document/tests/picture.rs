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
