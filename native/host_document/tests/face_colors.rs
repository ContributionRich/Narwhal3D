// SPDX-License-Identifier: GPL-3.0-or-later
//! RemovePerFaceColors (#1795) on stored openNURBS breps and meshes.
mod common;
use common::require_opennurbs;
use narwhal_host_document::{build, testing, Document, FaceColors, Payload};
use std::sync::Arc;

const NONE: u32 = u32::MAX;

fn without(bytes: Arc<[u8]>) -> FaceColors {
    let mut doc = Document::new().unwrap();
    let object = doc.new_object(bytes, doc.current_layer()).unwrap();
    let id = object.id;
    let mut t = doc.begin("object");
    t.add_object(object).unwrap();
    assert!(t.commit());
    let out = doc.without_face_colors(id).unwrap();
    if let FaceColors::Removed { object, .. } = &out {
        assert_eq!(object.id, id);
        assert_eq!(object.attributes, doc.object(id).unwrap().attributes);
    }
    assert_eq!(doc.undo_count(), 1);
    out
}

/// The coloured face count and the exact archive that is left.
fn removed(bytes: Arc<[u8]>) -> (u32, Arc<[u8]>) {
    let FaceColors::Removed { faces, object } = without(bytes) else {
        panic!("no colours removed")
    };
    let Payload::Archive(left) = object.geometry.payload else {
        panic!("no archive")
    };
    assert_eq!(testing::geometry_invalid_reason(&left).unwrap(), None);
    (faces, left)
}

fn cube() -> Arc<[u8]> {
    let c = |i: usize| [[0., 0.], [2., 0.], [2., 3.], [0., 3.]][i % 4];
    build::brep_box(std::array::from_fn(|i| {
        [c(i)[0], c(i)[1], if i < 4 { 0. } else { 4. }]
    }))
    .unwrap()
}

#[test]
fn a_brep_is_what_it_was_before_its_faces_were_coloured() {
    if !require_opennurbs() {
        return;
    }
    let plain = cube();
    // Black is a colour, not the lack of one.
    let colors = [NONE, 0xFF0000, NONE, 0x000000, NONE, NONE];
    let painted = testing::set_face_colors(&plain, &colors).unwrap();
    assert_ne!(painted, plain);
    assert_eq!(testing::face_colors(&painted).unwrap(), colors);
    let (faces, left) = removed(painted);
    assert_eq!(faces, 2);
    assert_eq!(testing::face_colors(&left).unwrap(), [NONE; 6]);
    assert_eq!(left, plain);
    assert_eq!(without(plain), FaceColors::None);
}

#[test]
fn a_mesh_loses_vertex_colours_only_where_each_face_has_one() {
    if !require_opennurbs() {
        return;
    }
    let p = [
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 2., 0.],
        [0., 2., 0.],
        [4., 0., 0.],
        [6., 0., 0.],
        [6., 2., 0.],
    ];
    // A quad and a triangle apart from it.
    let apart = build::mesh(&p, &[[0, 1, 2, 3], [4, 5, 6, 6]]).unwrap();
    let painted = testing::set_face_colors(&apart, &[0x00FF00, 0x0000FF]).unwrap();
    assert_ne!(painted, apart);
    let (faces, left) = removed(painted);
    assert_eq!((faces, left), (2, apart.clone()));
    assert_eq!(without(apart), FaceColors::None);
    // Blended over the quad, then only at its last corner, which the triangle shares.
    let quad = build::mesh(&p[..4], &[[0, 1, 2, 3]]).unwrap();
    let blended = testing::mesh_painted(&quad).unwrap();
    assert_eq!(without(blended), FaceColors::Blended);
    let joined = build::mesh(&p, &[[0, 1, 2, 3], [3, 4, 5, 5]]).unwrap();
    let last = testing::set_face_colors(&joined, &[0x110000, 0x220000]).unwrap();
    assert_eq!(without(last), FaceColors::Blended);
}

#[test]
fn a_subd_loses_its_face_colours() {
    if !require_opennurbs() {
        return;
    }
    let p = [[0., 0., 0.], [2., 0., 0.], [2., 2., 0.], [0., 2., 0.]];
    let quad = build::mesh(&p, &[[0, 1, 2, 3]]).unwrap();
    let red = testing::subd(&quad, true).unwrap();
    assert_eq!(testing::face_colors(&red).unwrap(), [0xFF0000]);
    let (faces, left) = removed(red);
    assert_eq!(faces, 1);
    assert_eq!(testing::face_colors(&left).unwrap(), [NONE]);
    let plain = testing::subd(&quad, false).unwrap();
    assert_eq!(without(plain), FaceColors::None);
}

#[test]
fn a_point_has_no_face_colours() {
    if !require_opennurbs() {
        return;
    }
    let point = build::point([1., 2., 3.]).unwrap();
    assert_eq!(without(point), FaceColors::None);
}
