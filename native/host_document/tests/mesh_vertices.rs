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

/// Far from the origin a float cannot hold a typed place (floats are 1/16 apart near 1e6):
/// the stored mesh keeps double-precision vertices (ON_Mesh::m_dV, as the
/// document stores them) through a move, save and reopen.
#[test]
fn far_vertices_keep_double_precision_through_a_move_save_and_reopen() {
    if !require_opennurbs() {
        return;
    }
    let far: Vec<[f64; 3]> = POINTS
        .iter()
        .map(|p| [1e6 + 0.1 + p[0], -2e6 + 0.3 + p[1], 1e6 + 0.7])
        .collect();
    assert!(far.iter().flatten().any(|&c| f64::from(c as f32) != c));
    let (doc, id) = with(build::mesh(&far, &FACES).unwrap());
    assert_eq!(doc.mesh_faces(id).unwrap(), (far.clone(), FACES.to_vec()));

    // A move of 0.25 in x, as openNURBS transforms a mesh.
    let mut m = [0.0; 16];
    (m[0], m[5], m[10], m[15], m[3]) = (1.0, 1.0, 1.0, 1.0, 0.25);
    let (mut doc, id) = with(build::transformed(&doc.geometry_archive(id).unwrap(), &m).unwrap());
    let moved: Vec<[f64; 3]> = far.iter().map(|p| [p[0] + 0.25, p[1], p[2]]).collect();
    let (got, _) = doc.mesh_faces(id).unwrap();
    for (g, w) in got.iter().zip(&moved) {
        for k in 0..3 {
            assert!((g[k] - w[k]).abs() <= 1e-9, "{g:?} {w:?}");
        }
    }

    let dir = common::Scratch::new("mesh-dv");
    for name in ["far.3dm", "far.narwhal"] {
        let path = dir.file(name);
        let back = if name.ends_with("3dm") {
            doc.save_3dm(&path).unwrap();
            Document::open_3dm(&path).unwrap()
        } else {
            doc.save_narwhal(&path).unwrap();
            Document::open_narwhal(&path).unwrap()
        };
        let ids: Vec<Id> = back.object_ids().to_vec();
        assert_eq!(ids.len(), 1, "{name}");
        assert_eq!(
            back.mesh_faces(ids[0]).unwrap(),
            (got.clone(), FACES.to_vec()),
            "{name}"
        );
    }
}

/// A mesh read with single-precision vertices only (as older files store it) holds the
/// places it is moved or offset to in double precision, to the last bit; one moved to places
/// that floats hold stays as it was stored.
#[test]
fn a_single_precision_mesh_takes_double_precision_places() {
    if !require_opennurbs() {
        return;
    }
    let single = testing::mesh_single(&build::mesh(&POINTS, &FACES).unwrap()).unwrap();
    let (doc, id) = with(single.clone());
    let third = POINTS.map(|p| [p[0] / 3.0, p[1] / 3.0, 0.1]);
    for out in [
        doc.mesh_archive_with_vertices(id, &third).unwrap(),
        doc.mesh_archive_offset(id, &third, None).unwrap(),
    ] {
        let (moved, id) = with(out);
        assert_eq!(
            moved.mesh_faces(id).unwrap(),
            (third.to_vec(), FACES.to_vec())
        );
    }
    let same = doc.mesh_archive_with_vertices(id, &POINTS).unwrap();
    assert_eq!(same, single);
}

/// OffsetMesh (#1742): the copy of vertex k (index 4 + k) has its colour and texture
/// coordinates, the places and faces are the given ones, and the normals fit them.
#[test]
fn an_offset_shell_copies_every_vertex_with_its_data() {
    if !require_opennurbs() {
        return;
    }
    let bytes = testing::mesh_painted(&build::mesh(&POINTS, &FACES).unwrap()).unwrap();
    let (doc, id) = with(bytes.clone());
    let up = POINTS.map(|p| [p[0], p[1], 0.1]);
    let points = [up, POINTS].concat();
    let faces = [[0, 1, 2, 3], [4, 7, 6, 5]];
    let out = doc.mesh_archive_offset(id, &points, Some(&faces)).unwrap();
    let (colours, texture) = testing::mesh_paint(&bytes).unwrap();
    let twice = (colours.repeat(2), texture.repeat(2));
    assert_eq!(testing::mesh_paint(&out).unwrap(), twice);
    let normals = testing::mesh_normals(&out).unwrap().vertices;
    assert_eq!(normals[..4], [[0., 0., 1.]; 4]);
    assert_eq!(normals[4..], [[0., 0., -1.]; 4]);
    let (made, id) = with(out);
    assert_eq!(made.mesh_faces(id).unwrap(), (points, faces.to_vec()));
}
