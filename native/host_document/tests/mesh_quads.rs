// SPDX-License-Identifier: GPL-3.0-or-later
//! Quads cut in the stored openNURBS mesh (TriangulateMesh, #1384): the triangles take the
//! quad's place and n-gon, normals and the other faces stay.
mod common;
use common::require_opennurbs;
use narwhal_host_document::{build, testing, Document, Id};
use std::sync::Arc;

const POINTS: [[f64; 3]; 6] = [
    [0., 0., 0.],
    [2., 0., 0.],
    [2., 2., 1.],
    [0., 2., 0.],
    [4., 0., 0.],
    [4., 2., 5.],
];
/// Two quads side by side and a triangle.
const FACES: [[u32; 4]; 3] = [[0, 1, 2, 3], [0, 3, 5, 5], [1, 4, 5, 2]];

fn with(bytes: Arc<[u8]>) -> (Document, Id) {
    let mut doc = Document::new().unwrap();
    let object = doc.new_object(bytes, doc.current_layer()).unwrap();
    let id = object.id;
    let mut t = doc.begin("mesh");
    t.add_object(object).unwrap();
    assert!(t.commit());
    (doc, id)
}

#[test]
fn split_quads_keep_their_ngon_and_the_normals() {
    if !require_opennurbs() {
        return;
    }
    let plain = build::mesh(&POINTS, &FACES).unwrap();
    // One n-gon of both quads.
    let bytes = testing::mesh_with_normals(&plain, &[0, 1, 4, 5, 2, 3], &[0, 2]).unwrap();
    let before = testing::mesh_parts(&bytes).unwrap();
    assert_eq!(before.normals.len(), 6);
    let (doc, id) = with(bytes);
    let cuts = [(0, [[0, 1, 3], [1, 2, 3]]), (2, [[0, 1, 2], [0, 2, 3]])];
    let after = doc.split_quads_archive(id, &cuts).unwrap();
    let after = testing::mesh_parts(&after).unwrap();
    assert_eq!(
        after.faces,
        [
            [0, 1, 3, 3],
            [0, 3, 5, 5],
            [1, 4, 5, 5],
            [1, 2, 3, 3],
            [1, 5, 2, 2]
        ]
    );
    assert_eq!(after.normals, before.normals);
    assert_eq!(after.ngons.len(), 1);
    assert_eq!(after.ngons[0].0, before.ngons[0].0, "the outline stays");
    let mut members = after.ngons[0].1.clone();
    members.sort_unstable();
    assert_eq!(members, [0, 2, 3, 4], "not the triangle, all of the quads");
}

#[test]
fn what_is_not_a_quad_is_refused() {
    if !require_opennurbs() {
        return;
    }
    let (doc, id) = with(build::mesh(&POINTS, &FACES).unwrap());
    let cut = [[0, 1, 2], [0, 2, 3]];
    assert!(doc.split_quads_archive(id, &[(0, cut)]).is_ok());
    assert!(doc.split_quads_archive(id, &[(1, cut)]).is_err());
    assert!(doc.split_quads_archive(id, &[(3, cut)]).is_err());
    assert!(doc
        .split_quads_archive(id, &[(0, [[0, 1, 4], [0, 2, 3]])])
        .is_err());
    // The same quad twice: the second time it is a triangle.
    assert!(doc.split_quads_archive(id, &[(0, cut), (0, cut)]).is_err());
}

#[test]
fn a_mesh_says_how_many_ngons_it_has() {
    if !require_opennurbs() {
        return;
    }
    let plain = build::mesh(&POINTS, &FACES).unwrap();
    let grouped = testing::mesh_with_normals(&plain, &[0, 1, 4, 5, 2, 3], &[0, 2]).unwrap();
    for (bytes, ngons) in [(plain, 0), (grouped, 1)] {
        let (doc, id) = with(bytes);
        assert_eq!(doc.mesh_ngon_count(id).unwrap(), ngons);
        assert_eq!(doc.mesh_face_counts(id).unwrap(), (1, 2));
    }
}
