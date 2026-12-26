// SPDX-License-Identifier: GPL-3.0-or-later
//! A stored openNURBS mesh cut into several (SplitDisjointMesh, #1386): what belongs to a
//! vertex or a face goes along with it.
mod common;
use common::require_opennurbs;
use narwhal_host_document::{build, testing, Document, Id};
use std::sync::Arc;

/// Two separate squares in planes at right angles, their corners taking turns (0, 2, 4, 6
/// and 1, 3, 5, 7), and a vertex no face uses.
const POINTS: [[f64; 3]; 9] = [
    [0., 0., 0.],
    [9., 0., 0.],
    [1., 0., 0.],
    [9., 1., 0.],
    [1., 1., 0.],
    [9., 1., 1.],
    [0., 1., 0.],
    [9., 0., 1.],
    [5., 5., 5.],
];
/// The first square is a quad, the second two triangles listed around it.
const FACES: [[u32; 4]; 3] = [[1, 3, 5, 5], [0, 2, 4, 6], [1, 5, 7, 7]];
const PIECE: [u32; 3] = [1, 0, 1];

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
fn a_piece_takes_everything_of_its_vertices_and_faces_along() {
    if !require_opennurbs() {
        return;
    }
    let plain = build::mesh(&POINTS, &FACES).unwrap();
    // One n-gon of the two triangles.
    let bytes = testing::mesh_with_normals(&plain, &[1, 3, 5, 7], &[0, 2]).unwrap();
    let normals = testing::mesh_normals(&bytes).unwrap().vertices;
    let (doc, id) = with(testing::mesh_painted(&bytes).unwrap());
    let (mut doc, noted) = (doc, id);
    let object = doc
        .with_geometry_user_string(id, "Part", Some("7"))
        .unwrap();
    let mut t = doc.begin("text");
    t.replace_object(object).unwrap();
    assert!(t.commit());
    let parts = doc.mesh_piece_archives(noted, &PIECE, 2).unwrap();
    assert_eq!(parts.len(), 2);
    let faces = [vec![[0, 1, 2, 3]], vec![[0, 1, 2, 2], [0, 2, 3, 3]]];
    let outlines: [&[Vec<u32>]; 2] = [&[], &[vec![0, 1, 2, 3]]];
    for (k, bytes) in parts.into_iter().enumerate() {
        let from: Vec<usize> = (0..4).map(|i| 2 * i + k).collect();
        let n = testing::mesh_normals(&bytes).unwrap();
        assert_eq!(
            n.vertices,
            from.iter().map(|i| normals[*i]).collect::<Vec<_>>()
        );
        assert_eq!(n.ngons, outlines[k]);
        let (reds, texture) = testing::mesh_paint(&bytes).unwrap();
        let numbers: Vec<u32> = from.iter().map(|i| *i as u32).collect();
        assert_eq!(reds, numbers);
        let pairs: Vec<u32> = numbers.iter().flat_map(|i| [*i, 2 * i]).collect();
        assert_eq!(texture, pairs);
        let (doc, id) = with(bytes);
        let points = from.iter().map(|i| POINTS[*i]).collect();
        assert_eq!(doc.mesh_faces(id).unwrap(), (points, faces[k].clone()));
        assert_eq!(
            doc.object(id).unwrap().geometry.user_strings,
            [("Part".to_string(), "7".to_string())]
        );
    }
}

/// An n-gon whose faces go to two pieces belongs to neither; the faces stay.
#[test]
fn an_ngon_across_two_pieces_is_dropped() {
    if !require_opennurbs() {
        return;
    }
    let plain = build::mesh(&POINTS, &FACES).unwrap();
    let bytes = testing::mesh_with_normals(&plain, &[1, 3, 5, 7, 0, 2, 4, 6], &[0, 2, 1]);
    // openNURBS may refuse such an n-gon itself.
    let Ok(bytes) = bytes else { return };
    let (doc, id) = with(bytes);
    for part in doc.mesh_piece_archives(id, &PIECE, 2).unwrap() {
        testing::mesh_paint(&part).unwrap();
        assert!(testing::mesh_normals(&part).unwrap().ngons.is_empty());
    }
}

#[test]
fn pieces_that_do_not_fit_the_mesh_are_refused() {
    if !require_opennurbs() {
        return;
    }
    let (doc, id) = with(build::mesh(&POINTS, &FACES).unwrap());
    assert!(doc.mesh_piece_archives(id, &PIECE, 2).is_ok());
    for (piece, count) in [
        (&[1, 0][..], 2), // a face without a piece
        (&[1, 0, 2], 2),  // a piece that is not there
        (&[1, 0, 1], 3),  // a piece without faces
        (&[1, 0, 0], 2),  // two pieces with a common vertex
    ] {
        assert!(
            doc.mesh_piece_archives(id, piece, count).is_err(),
            "{piece:?}"
        );
    }
}
