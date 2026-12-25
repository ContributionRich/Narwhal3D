// SPDX-License-Identifier: GPL-3.0-or-later
//! Triangles added to a stored openNURBS mesh (FillMeshHoles, #1225): what was stored stays.
mod common;
use common::require_opennurbs;
use narwhal_host_document::{build, display::DisplayGeometry, Document};

const CORNERS: [[f64; 3]; 5] = [
    [0., 0., 0.],
    [2., 0., 0.],
    [2., 3., 0.],
    [0., 3., 0.],
    [1., 1., 4.],
];

#[test]
fn triangles_are_added_after_the_stored_faces() {
    if !require_opennurbs() {
        return;
    }
    let mut doc = Document::new().unwrap();
    // A pyramid's quad base and one of its sides.
    let bytes = build::mesh(&CORNERS, &[[0, 3, 2, 1], [0, 1, 4, 4]]).unwrap();
    let object = doc.new_object(bytes, doc.current_layer()).unwrap();
    let id = object.id;
    let mut t = doc.begin("mesh");
    t.add_object(object).unwrap();
    assert!(t.commit());

    let new = [[1, 2, 4], [2, 3, 4], [3, 0, 4]];
    let bytes = doc.mesh_archive_with_triangles(id, 5, &new).unwrap();
    let object = doc.new_object(bytes, doc.current_layer()).unwrap();
    let full = object.id;
    let mut t = doc.begin("filled");
    t.add_object(object).unwrap();
    assert!(t.commit());
    assert_eq!(doc.mesh_face_counts(id).unwrap(), (1, 1), "a copy");
    assert_eq!(doc.mesh_face_counts(full).unwrap(), (4, 1));
    let DisplayGeometry::Mesh {
        vertices,
        triangles,
    } = doc.display(full).unwrap()
    else {
        panic!("not a mesh");
    };
    assert_eq!(vertices, CORNERS);
    assert_eq!(triangles[..3], [[0, 3, 2], [0, 2, 1], [0, 1, 4]]);
    assert_eq!(triangles[3..], new);

    assert!(doc
        .mesh_archive_with_triangles(id, 4, &[[0, 1, 2]])
        .is_err());
    assert!(doc
        .mesh_archive_with_triangles(id, 5, &[[0, 1, 5]])
        .is_err());
}
