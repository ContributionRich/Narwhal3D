// SPDX-License-Identifier: GPL-3.0-or-later
//! Texture coordinates read from the stored openNURBS mesh (narwhal_host ApplyMesh, #1947).
mod common;
use common::require_opennurbs;
use narwhal_host_document::{build, testing, Document, Id};
use std::sync::Arc;

const POINTS: [[f64; 3]; 4] = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
const UV: [[f64; 2]; 4] = [[0., 0.25], [1., -2.], [0.5, 1.], [3.5, 0.75]];

fn with(bytes: Arc<[u8]>) -> (Document, Id) {
    let mut doc = Document::new().unwrap();
    let object = doc.new_object(bytes, doc.current_layer()).unwrap();
    let id = object.id;
    let mut t = doc.begin("object");
    t.add_object(object).unwrap();
    assert!(t.commit());
    (doc, id)
}

/// One per vertex, in order and as stored; a list that does not fit the vertices is none.
#[test]
fn texture_coordinates_are_read_as_stored() {
    if !require_opennurbs() {
        return;
    }
    let plain = build::mesh(&POINTS, &[[0, 1, 2, 3]]).unwrap();
    let read = |bytes: &Arc<[u8]>| {
        let (doc, id) = with(bytes.clone());
        doc.mesh_texture_coordinates(id).unwrap()
    };
    assert_eq!(read(&plain), Vec::<[f64; 2]>::new());
    assert_eq!(read(&testing::mesh_set_texture(&plain, &UV).unwrap()), UV);
    let few = testing::mesh_set_texture(&plain, &UV[..3]).unwrap();
    assert_eq!(read(&few), Vec::<[f64; 2]>::new());

    let (doc, id) = with(build::point([1., 2., 3.]).unwrap());
    assert!(doc.mesh_texture_coordinates(id).is_err());
}
