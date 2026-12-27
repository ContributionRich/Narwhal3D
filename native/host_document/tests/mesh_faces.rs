// SPDX-License-Identifier: GPL-3.0-or-later
//! Mesh faces turned in the stored openNURBS mesh (UnifyMeshNormals, #1224): the normals and
//! n-gon outlines follow, everything else stays.
mod common;
use common::require_opennurbs;
use narwhal_host_document::{build, testing, Document, Id};
use std::sync::Arc;

const CORNERS: [[f64; 3]; 8] = [
    [0., 0., 0.],
    [2., 0., 0.],
    [2., 3., 0.],
    [0., 3., 0.],
    [0., 0., 4.],
    [2., 0., 4.],
    [2., 3., 4.],
    [0., 3., 4.],
];
/// A box with its normals outward; faces 4 and 5 are two triangles of one side.
const FACES: [[u32; 4]; 7] = [
    [0, 3, 2, 1],
    [4, 5, 6, 7],
    [0, 1, 5, 4],
    [1, 2, 6, 5],
    [2, 3, 7, 7],
    [2, 7, 6, 6],
    [3, 0, 4, 7],
];

/// A document with `bytes` as its one object.
fn with(bytes: Arc<[u8]>) -> (Document, Id) {
    let mut doc = Document::new().unwrap();
    let object = doc.new_object(bytes, doc.current_layer()).unwrap();
    let id = object.id;
    let mut t = doc.begin("mesh");
    t.add_object(object).unwrap();
    assert!(t.commit());
    (doc, id)
}

fn near(a: &[[f64; 3]], b: &[[f64; 3]]) -> bool {
    a.len() == b.len()
        && a.iter()
            .flatten()
            .zip(b.iter().flatten())
            .all(|(x, y)| (x - y).abs() < 1e-6)
}

#[test]
fn a_plain_mesh_reads_as_built_and_gains_no_normals() {
    if !require_opennurbs() {
        return;
    }
    let (doc, id) = with(build::mesh(&CORNERS, &FACES).unwrap());
    assert_eq!(
        doc.mesh_faces(id).unwrap(),
        (CORNERS.to_vec(), FACES.to_vec())
    );
    let mut turn = [false; 7];
    turn[3] = true;
    turn[4] = true;
    let bytes = doc.turned_mesh_archive(id, &turn).unwrap();
    let n = testing::mesh_normals(&bytes).unwrap();
    assert!(n.vertices.is_empty() && n.ngons.is_empty());
    let (doc, id) = with(bytes);
    let mut want = FACES;
    want[3] = [1, 5, 6, 2];
    want[4] = [2, 7, 3, 3];
    assert_eq!(
        doc.mesh_faces(id).unwrap(),
        (CORNERS.to_vec(), want.to_vec())
    );
    assert!(doc.turned_mesh_archive(id, &turn[1..]).is_err());
}

#[test]
fn stored_normals_and_ngons_follow_the_turned_faces() {
    if !require_opennurbs() {
        return;
    }
    let normals = |faces: &[[u32; 4]], outline: &[u32]| {
        let mesh = build::mesh(&CORNERS, faces).unwrap();
        testing::mesh_with_normals(&mesh, outline, &[4, 5]).unwrap()
    };
    let good = normals(&FACES, &[2, 3, 7, 6]);
    let right = testing::mesh_normals(&good).unwrap();
    assert_eq!(right.vertices.len(), 8);
    assert_eq!(right.ngons, [[2, 3, 7, 6]]);

    // Every face turned: every normal reversed.
    let (doc, id) = with(good);
    let all = doc.turned_mesh_archive(id, &[true; 7]).unwrap();
    let all = testing::mesh_normals(&all).unwrap();
    let minus = |v: &[[f64; 3]]| v.iter().map(|n| n.map(|x| -x)).collect::<Vec<_>>();
    assert_eq!(all.vertices, minus(&right.vertices));
    assert_eq!(all.ngons, [[2, 6, 7, 3]]);

    // One side wrong: turning it gives the right normals, also at its corners, where the
    // wrong side had pulled them over.
    let mut faces = FACES;
    faces[4] = [2, 7, 3, 3];
    faces[5] = [2, 6, 7, 7];
    let (doc, id) = with(normals(&faces, &[2, 6, 7, 3]));
    let mut turn = [false; 7];
    turn[4] = true;
    turn[5] = true;
    let fixed = doc.turned_mesh_archive(id, &turn).unwrap();
    let fixed = testing::mesh_normals(&fixed).unwrap();
    assert!(near(&fixed.vertices, &right.vertices), "{fixed:?}");
    assert_eq!(fixed.ngons, right.ngons);
}

#[test]
fn a_new_mesh_can_have_vertex_normals() {
    if !require_opennurbs() {
        return;
    }
    let roof = [
        [0., 0., 0.],
        [1., 0., 1.],
        [1., 1., 1.],
        [0., 1., 0.],
        [2., 0., 0.],
        [2., 1., 0.],
    ];
    let faces = [[0, 1, 2, 3], [1, 4, 5, 2]];
    let plain = testing::mesh_parts(&build::mesh(&roof, &faces).unwrap()).unwrap();
    assert!(plain.normals.is_empty());
    let bytes = build::mesh_with_vertex_normals(&roof, &faces).unwrap();
    let parts = testing::mesh_parts(&bytes).unwrap();
    assert_eq!(parts.faces, plain.faces);
    let h = 0.5f64.sqrt();
    let want = [[-h, 0., h], [0., 0., 1.], [h, 0., h]];
    for (k, w) in [(0, 0), (3, 0), (1, 1), (2, 1), (4, 2), (5, 2)] {
        let n: [f64; 3] = parts.normals[k];
        assert!(
            (0..3).all(|i| (n[i] - want[w][i]).abs() < 1e-6),
            "{k} {n:?}"
        );
    }
    assert!(build::mesh_with_vertex_normals(&roof, &[]).is_err());
}
