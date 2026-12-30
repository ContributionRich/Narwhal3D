// SPDX-License-Identifier: GPL-3.0-or-later
//! Mesh vertices moved in the stored openNURBS mesh (narwhal_host AlignVertices, #1518).
mod common;
use common::require_opennurbs;
use narwhal_host_document::{build, testing, Document, Id};
use std::sync::Arc;

const POINTS: [[f64; 3]; 4] = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
const FACES: [[u32; 4]; 2] = [[0, 1, 2, 2], [0, 2, 3, 3]];

fn with(bytes: Arc<[u8]>) -> (Document, Id) {
    let mut doc = Document::new().unwrap();
    let object = doc.new_object(bytes, doc.current_layer()).unwrap();
    let id = object.id;
    let mut t = doc.begin("mesh");
    t.add_object(object).unwrap();
    assert!(t.commit());
    (doc, id)
}

/// Only the places change: the normals (which no longer fit the faces), colours, texture
/// coordinates, the n-gon, the faces and the user text are the stored ones.
#[test]
fn moved_vertices_keep_everything_else_of_the_mesh() {
    if !require_opennurbs() {
        return;
    }
    let plain = build::mesh(&POINTS, &FACES).unwrap();
    let bytes = testing::mesh_with_normals(&plain, &[0, 1, 2, 3], &[0, 1]).unwrap();
    let normals = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.], [0., 0., -1.]];
    let bytes = testing::mesh_set_normals(&bytes, &normals).unwrap();
    let bytes = testing::mesh_painted(&bytes).unwrap();
    let before = testing::mesh_normals(&bytes).unwrap();
    assert_eq!(before.vertices, normals);
    let (mut doc, id) = with(bytes.clone());
    let object = doc
        .with_geometry_user_string(id, "Part", Some("7"))
        .unwrap();
    let mut t = doc.begin("text");
    t.replace_object(object).unwrap();
    assert!(t.commit());

    // The first, one in the middle and the last.
    let mut to = POINTS;
    to[0] = [-0.5, 0., 0.];
    to[2] = [1.5, 1.25, 0.5];
    to[3] = [0., 2., 0.];
    let out = doc.mesh_archive_with_vertices(id, &to).unwrap();
    assert_eq!(testing::mesh_normals(&out).unwrap(), before);
    assert_eq!(
        testing::mesh_paint(&out).unwrap(),
        testing::mesh_paint(&bytes).unwrap()
    );
    let (moved, id2) = with(out);
    assert_eq!(
        moved.mesh_faces(id2).unwrap(),
        (to.to_vec(), FACES.to_vec())
    );
    assert_eq!(
        moved.object(id2).unwrap().geometry.user_strings,
        [("Part".to_string(), "7".to_string())]
    );
}

#[test]
fn a_place_per_vertex_is_needed_and_must_be_a_number() {
    if !require_opennurbs() {
        return;
    }
    let (doc, id) = with(build::mesh(&POINTS, &FACES).unwrap());
    assert!(doc.mesh_archive_with_vertices(id, &POINTS[..3]).is_err());
    let mut to = POINTS;
    to[1][2] = f64::NAN;
    assert!(doc.mesh_archive_with_vertices(id, &to).is_err());
}
