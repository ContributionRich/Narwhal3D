// SPDX-License-Identifier: GPL-3.0-or-later
//! Mesh faces replaced and normals rebuilt in the stored openNURBS mesh (the narwhal_host mesh
//! commands CullDegenerateMeshFaces, ExtractMeshFaces, SwapMeshEdge, RebuildMeshNormals).
mod common;
use common::require_opennurbs;
use narwhal_host_document::{build, testing, Document, Id};
use std::sync::Arc;

/// A unit square of two triangles at z=0 and a fifth vertex only face 2 uses.
const CORNERS: [[f64; 3]; 5] = [
    [0., 0., 0.],
    [1., 0., 0.],
    [1., 1., 0.],
    [0., 1., 0.],
    [2., 0., 0.],
];
const FACES: [[u32; 4]; 3] = [[0, 1, 2, 2], [0, 2, 3, 3], [1, 4, 2, 2]];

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
fn replaced_faces_drop_the_vertices_no_face_uses_with_their_normals() {
    if !require_opennurbs() {
        return;
    }
    let normals = testing::mesh_set_normals(
        &build::mesh(&CORNERS, &FACES).unwrap(),
        &[
            [0., 0., 1.],
            [0., 0., 1.],
            [0., 0., 1.],
            [0., 0., 1.],
            [1., 0., 0.],
        ],
    )
    .unwrap();
    let (doc, id) = with(normals);
    let out = doc.mesh_archive_with_faces(id, &FACES[..2]).unwrap();
    let (d2, id2) = with(out.clone());
    assert_eq!(
        d2.mesh_faces(id2).unwrap(),
        (CORNERS[..4].to_vec(), FACES[..2].to_vec())
    );
    // The orphan's normal (1,0,0) went with it; the others stay.
    assert_eq!(
        testing::mesh_normals(&out).unwrap().vertices,
        vec![[0., 0., 1.]; 4]
    );
    // A face on a missing vertex, a repeated corner and no faces are refused.
    assert!(doc.mesh_archive_with_faces(id, &[[0, 1, 9, 9]]).is_err());
    assert!(doc.mesh_archive_with_faces(id, &[[0, 0, 1, 1]]).is_err());
    assert!(doc.mesh_archive_with_faces(id, &[]).is_err());
}

#[test]
fn a_mesh_with_ngons_is_refused() {
    if !require_opennurbs() {
        return;
    }
    let square = build::mesh(&CORNERS, &FACES).unwrap();
    let (doc, id) = with(testing::mesh_with_normals(&square, &[0, 1, 2, 3], &[0, 1]).unwrap());
    let e = doc.mesh_archive_with_faces(id, &FACES[..1]).unwrap_err();
    assert!(e.message().contains("n-gons"), "{}", e.message());
}

#[test]
fn rebuilt_normals_follow_the_faces_and_nothing_else_moves() {
    if !require_opennurbs() {
        return;
    }
    let square = build::mesh(&CORNERS[..4], &FACES[..2]).unwrap();
    let wrong = testing::mesh_set_normals(&square, &[[1., 0., 0.]; 4]).unwrap();
    let (doc, id) = with(wrong);
    let out = doc.mesh_archive_with_rebuilt_normals(id).unwrap().unwrap();
    let n = testing::mesh_normals(&out).unwrap().vertices;
    assert_eq!(n.len(), 4);
    assert!(
        n.iter()
            .all(|v| (v[2] - 1.0).abs() < 1e-6 && v[0].abs() < 1e-6),
        "{n:?}"
    );
    let (d2, id2) = with(out);
    assert_eq!(d2.mesh_faces(id2).unwrap(), doc.mesh_faces(id).unwrap());
    // Built again, they agree already.
    assert!(d2.mesh_archive_with_rebuilt_normals(id2).unwrap().is_none());
    // A mesh stored with no normals gains them.
    let (d3, id3) = with(square);
    assert!(d3.mesh_archive_with_rebuilt_normals(id3).unwrap().is_some());
}
