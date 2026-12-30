// SPDX-License-Identifier: GPL-3.0-or-later
//! DivideAlongCreases: a surface stored as one polysurface of the pieces it is divided into.
mod common;
use common::require_opennurbs;
use narwhal_host_document::display::NurbsSurface;
use narwhal_host_document::{build, Document, Id, RECIPE_KEY};
use std::sync::Arc;

fn with(bytes: Arc<[u8]>) -> (Document, Id) {
    let mut doc = Document::new().unwrap();
    let object = doc.new_object(bytes, doc.current_layer()).unwrap();
    let id = object.id;
    let mut t = doc.begin("surface");
    t.add_object(object).unwrap();
    assert!(t.commit());
    (doc, id)
}

/// The flat sheet from `x0` to `x1`, 3 deep, over the parameters `x0` to `x1`.
fn sheet(x0: f64, x1: f64) -> NurbsSurface {
    NurbsSurface {
        order: [2, 2],
        count: [2, 2],
        knots: [vec![x0, x1], vec![0.0, 3.0]],
        cvs: [[x0, 0.0], [x0, 3.0], [x1, 0.0], [x1, 3.0]]
            .iter()
            .flat_map(|p| [p[0], p[1], 0.0, 1.0])
            .collect(),
        rational: false,
    }
}

fn whole() -> Arc<[u8]> {
    let cv = [[0., 0., 0.], [0., 3., 0.], [2., 0., 0.], [2., 3., 0.]].concat();
    build::nurbs_surface(false, [2, 2], [2, 2], &cv, &[0., 2.], &[0., 3.]).unwrap()
}

#[test]
fn the_pieces_take_the_surfaces_place_with_a_shared_edge() {
    if !require_opennurbs() {
        return;
    }
    let bytes = build::with_user_string(&whole(), "note", Some("kept")).unwrap();
    let bytes = build::with_user_string(&bytes, RECIPE_KEY, Some("{}")).unwrap();
    let (doc, id) = with(bytes);
    let pieces = [sheet(0.0, 0.5), sheet(0.5, 2.0)];
    let object = doc
        .object_with_surface_grid(id, &pieces, [2, 1], [false; 2])
        .unwrap();
    assert_eq!(object.id, id);
    assert_eq!(object.geometry.user_string("note"), Some("kept"));
    assert_eq!(object.geometry.user_string(RECIPE_KEY), None);
    let mut doc = doc;
    let mut t = doc.begin("divide");
    t.replace_object(object).unwrap();
    assert!(t.commit());
    let facts = doc.what(id).unwrap().facts;
    assert_eq!(
        (facts.faces, facts.vertices),
        (2, 6),
        "six corners, not eight"
    );
}

#[test]
fn a_wrong_grid_and_a_trimmed_surface_are_refused() {
    if !require_opennurbs() {
        return;
    }
    let (doc, id) = with(whole());
    let pieces = [sheet(0.0, 0.5), sheet(0.5, 2.0)];
    for grid in [[1, 1], [2, 2], [usize::MAX, 2]] {
        assert!(doc
            .object_with_surface_grid(id, &pieces, grid, [false; 2])
            .is_err());
    }
    assert!(doc
        .object_with_surface_grid(id, &[], [0, 0], [false; 2])
        .is_err());
    let corners = [[0., 0.], [2., 0.], [0., 3.], [0., 0.]];
    let cv: Vec<f64> = corners.iter().flat_map(|p| [p[0], p[1], 0.0]).collect();
    let triangle = build::nurbs_curve(3, false, 2, 4, &cv, &[0., 1., 2., 3.]).unwrap();
    let (doc, id) = with(build::planar_face(&triangle, &[]).unwrap());
    let refused = doc.object_with_surface_grid(id, &pieces, [2, 1], [false; 2]);
    assert!(refused.is_err(), "trimmed");
}
