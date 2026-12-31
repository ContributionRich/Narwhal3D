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
    let e = (doc.mesh_archive_cut(id, &[], &[], &[], &FACES)).unwrap_err();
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

/// MeshTrim (#1744): a new vertex has the normal, colour and texture coordinate of the three
/// it lies between, in its shares; vertices no face uses go with their data.
#[test]
fn a_cut_mesh_mixes_the_data_of_its_new_vertices() {
    if !require_opennurbs() {
        return;
    }
    let points = [[0., 0., 0.], [3., 0., 0.], [3., 3., 0.], [0., 3., 0.]];
    let bytes = build::mesh(&points, &[[0, 1, 2, 3]]).unwrap();
    let normals = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.], [1., 0., 0.]];
    let bytes = testing::mesh_set_normals(&bytes, &normals).unwrap();
    let bytes = testing::mesh_painted(&bytes).unwrap();
    let (doc, id) = with(bytes);
    let third = 1.0 / 3.0;
    // On the side 0 3 at two thirds, and in the middle between 1 and 3.
    let out = doc
        .mesh_archive_cut(
            id,
            &[[0, 3, 1], [1, 3, 2]],
            &[[third, 2.0 * third, 0.0], [0.5, 0.5, 0.0]],
            &[[0., 2., 0.], [1.5, 1.5, 0.]],
            &[[0, 1, 5, 5], [0, 5, 4, 4]],
        )
        .unwrap();
    let (reds, coordinates) = testing::mesh_paint(&out).unwrap();
    assert_eq!(reds, [0, 1, 2, 2]);
    // Vertex i has (i, 2 i), and both new ones come to (2, 4).
    assert_eq!(coordinates, [0, 0, 1, 2, 2, 4, 2, 4]);
    let n = testing::mesh_normals(&out).unwrap().vertices;
    let half = std::f64::consts::FRAC_1_SQRT_2;
    for (got, want) in n
        .iter()
        .zip([normals[0], normals[1], [1., 0., 0.], [half, half, 0.]])
    {
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-6, "{n:?}");
        }
    }
    let (doc, id) = with(out);
    let (v, f) = doc.mesh_faces(id).unwrap();
    assert_eq!(v, [points[0], points[1], [0., 2., 0.], [1.5, 1.5, 0.]]);
    assert_eq!(f, [[0, 1, 3, 3], [0, 3, 2, 2]]);
}

#[test]
fn a_cut_mesh_refuses_vertices_that_lie_nowhere() {
    if !require_opennurbs() {
        return;
    }
    let points = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.]];
    let (doc, id) = with(build::mesh(&points, &[[0, 1, 2, 2]]).unwrap());
    let cut = |corners: [u32; 3], shares: [f64; 3], x: f64| {
        doc.mesh_archive_cut(id, &[corners], &[shares], &[[x, 0., 0.]], &[[0, 3, 2, 2]])
    };
    assert!(cut([0, 1, 2], [0.5, 0.5, 0.0], 0.5).is_ok());
    assert!(cut([0, 1, 3], [0.5, 0.5, 0.0], 0.5).is_err());
    assert!(cut([0, 1, 2], [0.5, 0.4, 0.0], 0.5).is_err());
    assert!(cut([0, 1, 2], [1.5, -0.5, 0.0], 0.5).is_err());
    assert!(cut([0, 1, 2], [0.5, 0.5, 0.0], f64::NAN).is_err());
}
