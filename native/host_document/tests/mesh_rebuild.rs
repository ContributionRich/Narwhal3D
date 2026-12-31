// SPDX-License-Identifier: GPL-3.0-or-later
//! RebuildMesh (#1591) and SplitMeshEdge's added vertex (#1592) on stored openNURBS meshes.
mod common;
use common::require_opennurbs;
use narwhal_host_document::{build, testing, Document, Id};
use std::sync::Arc;

/// A unit square of two triangles (0, 1, 2) and (0, 2, 3).
const POINTS: [[f64; 3]; 4] = [[0., 0., 0.], [2., 0., 0.], [2., 2., 0.], [0., 2., 0.]];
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

fn painted() -> Arc<[u8]> {
    let plain = build::mesh(&POINTS, &FACES).unwrap();
    let normals = testing::mesh_set_normals(&plain, &[[0., 0., 1.]; 4]).unwrap();
    testing::mesh_painted(&normals).unwrap()
}

#[test]
fn rebuild_strips_colours_and_texture_unless_kept_and_keeps_normals() {
    if !require_opennurbs() {
        return;
    }
    let (doc, id) = with(painted());
    let before = doc.mesh_faces(id).unwrap();
    let all = doc.mesh_archive_rebuilt(id, false, false).unwrap().unwrap();
    assert_eq!(testing::mesh_paint(&all).unwrap(), (vec![], vec![]));
    assert_eq!(
        testing::mesh_normals(&all).unwrap().vertices,
        [[0., 0., 1.]; 4]
    );
    let (doc2, id2) = with(all);
    assert_eq!(doc2.mesh_faces(id2).unwrap(), before);
    // Nothing left to remove and the normals current: no change.
    assert_eq!(doc2.mesh_archive_rebuilt(id2, false, false).unwrap(), None);
    let colours = doc.mesh_archive_rebuilt(id, false, true).unwrap().unwrap();
    assert_eq!(
        testing::mesh_paint(&colours).unwrap(),
        (vec![0, 1, 2, 3], vec![])
    );
    let texture = doc.mesh_archive_rebuilt(id, true, false).unwrap().unwrap();
    assert_eq!(
        testing::mesh_paint(&texture).unwrap(),
        (vec![], vec![0, 0, 1, 2, 2, 4, 3, 6])
    );
}

#[test]
fn an_edge_vertex_is_interpolated_and_the_new_faces_use_it() {
    if !require_opennurbs() {
        return;
    }
    let (doc, id) = with(painted());
    // The diagonal 0-2 split in the middle: four triangles round vertex 4.
    let faces = [[0, 1, 4, 4], [4, 1, 2, 2], [0, 4, 3, 3], [4, 2, 3, 3]];
    let bytes = doc
        .mesh_archive_with_edge_vertex(id, [0, 2], 0.5, &faces)
        .unwrap();
    let (reds, texture) = testing::mesh_paint(&bytes).unwrap();
    assert_eq!(reds, [0, 1, 2, 3, 1]);
    assert_eq!(texture, [0, 0, 1, 2, 2, 4, 3, 6, 1, 2]);
    assert_eq!(testing::mesh_normals(&bytes).unwrap().vertices.len(), 5);
    let (doc2, id2) = with(bytes);
    let (v, f) = doc2.mesh_faces(id2).unwrap();
    assert_eq!(v[4], [1., 1., 0.]);
    assert_eq!(f, faces);
    // The ends of an edge are not inside it.
    assert!(doc
        .mesh_archive_with_edge_vertex(id, [0, 2], 1.0, &faces)
        .is_err());
    assert!(doc
        .mesh_archive_with_edge_vertex(id, [0, 9], 0.5, &faces)
        .is_err());
}

#[test]
fn a_face_vertex_is_mixed_from_three_corners() {
    if !require_opennurbs() {
        return;
    }
    let (doc, id) = with(painted());
    let faces = [[0, 1, 4, 4], [1, 2, 4, 4], [2, 0, 4, 4], [0, 2, 3, 3]];
    let add = |w| doc.mesh_archive_with_vertex(id, [0, 1, 2], w, &faces);
    let bytes = add([0.25, 0.25, 0.5]).unwrap();
    let (reds, texture) = testing::mesh_paint(&bytes).unwrap();
    assert_eq!(reds, [0, 1, 2, 3, 1]);
    assert_eq!(texture[..8], [0, 0, 1, 2, 2, 4, 3, 6]);
    assert_eq!(testing::mesh_normals(&bytes).unwrap().vertices.len(), 5);
    let (doc2, id2) = with(bytes);
    let (v, f) = doc2.mesh_faces(id2).unwrap();
    let want = [0, 1, 2].map(|k| 0.25 * v[0][k] + 0.25 * v[1][k] + 0.5 * v[2][k]);
    assert_eq!((v[4], f), (want, faces.to_vec()));
    assert!(add([0.0, 0.5, 0.5]).is_ok(), "on a side");
    assert!(add([0.0, 0.0, 1.0]).is_err(), "at a corner");
    assert!(add([0.5, 0.5, 0.5]).is_err(), "off the face");
}
