// SPDX-License-Identifier: GPL-3.0-or-later
//! ShrinkTrimmedSrf: surfaces cut back to their trims in the stored openNURBS brep.
mod common;
use common::require_opennurbs;
use narwhal_host_document::display::{decode, DisplayGeometry, NurbsSurface};
use narwhal_host_document::{
    build, testing, Document, Id, Master, DOCUMENT_FORM_KEY, MASTER_KEY, RECIPE_KEY,
};
use std::sync::Arc;

fn with(bytes: Arc<[u8]>) -> (Document, Id) {
    let mut doc = Document::new().unwrap();
    let object = doc.new_object(bytes, doc.current_layer()).unwrap();
    let id = object.id;
    let mut t = doc.begin("brep");
    t.add_object(object).unwrap();
    assert!(t.commit());
    (doc, id)
}

fn surface(bytes: &[u8]) -> NurbsSurface {
    match decode(bytes).unwrap() {
        DisplayGeometry::Brep { mut faces, .. } => faces.remove(0).surface,
        g => panic!("{g:?}"),
    }
}

/// A rational patch of degree 3 by 2 with one inner knot in u.
fn patch() -> Arc<[u8]> {
    let mut cvs = Vec::new();
    for i in 0..5 {
        for j in 0..3 {
            let (x, y) = (f64::from(i), f64::from(j));
            let w = if (i, j) == (2, 1) { 0.7 } else { 1.0 };
            let z = 0.3 * x * (4.0 - x) + 0.5 * y * y;
            cvs.extend([x * w, 1.5 * y * w, z * w, w]);
        }
    }
    let (u, v) = ([0., 0., 0., 1., 2., 2., 2.], [0., 0., 3., 3.]);
    let s = build::nurbs_surface(true, [4, 3], [5, 3], &cvs, &u, &v).unwrap();
    build::brep_from_surface(&s).unwrap()
}

/// A patch on its own longer surface gets the patch back, to rounding.
#[test]
fn a_curved_surface_is_cut_exactly_at_its_trims() {
    if !require_opennurbs() {
        return;
    }
    let want = surface(&patch());
    let long = testing::extended_surfaces(&patch(), 0.25).unwrap();
    assert_eq!(surface(&long).knots[0][0], -0.5, "made longer");
    let (doc, id) = with(long);
    let (object, n) = doc.object_with_shrunk_surfaces(id).unwrap().unwrap();
    assert_eq!((object.id, n), (id, 1));
    let (doc, id) = with(doc_archive(doc, object));
    let got = surface(&doc.geometry_archive(id).unwrap());
    assert_eq!((got.order, got.count), (want.order, want.count));
    let near = |a: &[f64], b: &[f64]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9);
    assert!(near(&got.knots[0], &want.knots[0]) && near(&got.knots[1], &want.knots[1]));
    let points = |s: &NurbsSurface| -> Vec<f64> {
        let h = s.cvs.chunks(4);
        h.flat_map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect()
    };
    assert!(near(&points(&got), &points(&want)), "{got:?}");
    // Nothing is left to cut, and an untrimmed surface has nothing to cut.
    assert!(doc.object_with_shrunk_surfaces(id).unwrap().is_none());
    let (doc, id) = with(patch());
    assert!(doc.object_with_shrunk_surfaces(id).unwrap().is_none());
}

fn doc_archive(mut doc: Document, object: narwhal_host_document::Object) -> Arc<[u8]> {
    let id = object.id;
    let mut t = doc.begin("shrink");
    t.replace_object(object).unwrap();
    assert!(t.commit());
    doc.geometry_archive(id).unwrap()
}

/// The recipe would rebuild the old surfaces, so it goes; other texts stay. Without OCCT a
/// solid's master cannot be measured again, and display triangles are never shrunk.
#[test]
fn a_recipe_goes_and_what_cannot_stay_exact_is_refused() {
    if !require_opennurbs() {
        return;
    }
    let long = testing::extended_surfaces(&patch(), 0.25).unwrap();
    let (mut doc, id) = with(long.clone());
    let set = |doc: &mut Document, key: &str, value: &str| {
        let o = doc.object(id).unwrap();
        let o = doc.object_with_geometry_user_string(o, key, Some(value));
        let o = o.unwrap();
        let mut t = doc.begin("text");
        t.replace_object(o).unwrap();
        t.commit();
    };
    set(&mut doc, RECIPE_KEY, "{}");
    set(&mut doc, "Note", "kept");
    let (object, _) = doc.object_with_shrunk_surfaces(id).unwrap().unwrap();
    assert_eq!(object.geometry.recipe(), None);
    assert_eq!(object.geometry.user_string("Note"), Some("kept"));
    set(&mut doc, DOCUMENT_FORM_KEY, "triangulated");
    let e = doc.object_with_shrunk_surfaces(id).unwrap_err();
    assert!(e.message().contains("no exact openNURBS form"), "{e:?}");
    set(&mut doc, DOCUMENT_FORM_KEY, "exact");
    set(&mut doc, MASTER_KEY, "old");
    let mut object = doc.object(id).unwrap().clone();
    let old = Master::new(vec![1u8].into(), Default::default());
    object.master = Some(old.clone());
    let mut t = doc.begin("master");
    t.replace_object(object).unwrap();
    t.commit();
    match doc.object_with_shrunk_surfaces(id) {
        Err(_) => assert!(!narwhal_host_document::geometry_core_available()),
        Ok(o) => {
            let object = o.unwrap().0;
            assert_ne!(object.master, Some(old));
            assert_ne!(object.geometry.user_string(MASTER_KEY), Some("old"));
        }
    }
}

/// ShrinkTrimmedSrfToEdge: a trim whose control points lie outside it is reached itself, not
/// its control points, and never cut short.
#[test]
fn the_edge_itself_bounds_the_surface_in_the_direction_asked_for() {
    if !require_opennurbs() {
        return;
    }
    // Two cubic arcs: x reaches 0..4 at the ends, y three quarters of the way to +-4.
    let cvs: Vec<f64> = [
        [0., 0.],
        [0., 4.],
        [4., 4.],
        [4., 0.],
        [4., -4.],
        [0., -4.],
        [0., 0.],
    ]
    .iter()
    .flat_map(|[x, y]| [*x, *y, 0., 1.])
    .collect();
    let knots = [0., 0., 0., 1., 1., 1., 2., 2., 2.];
    let rim = build::nurbs_curve(3, true, 4, 7, &cvs, &knots).unwrap();
    let face = build::planar_face(&rim, &[]).unwrap();
    let long = testing::extended_surfaces(&face, 1.0).unwrap();
    let sizes = |s: &NurbsSurface| {
        let side = |k: usize| s.knots[k].last().unwrap() - s.knots[k][0];
        [side(0), side(1)]
    };
    let old = sizes(&surface(&long));
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let shrunk = |uv: [bool; 2]| {
        let (doc, id) = with(long.clone());
        let made = doc.object_with_surfaces_shrunk_to_edges(id, uv).unwrap();
        let (object, n) = made.unwrap();
        assert_eq!((object.id, n), (id, 1));
        let (doc, id) = with(doc_archive(doc, object));
        let left = doc.object_with_surfaces_shrunk_to_edges(id, uv).unwrap();
        assert!(left.is_none(), "nothing is left to shrink");
        sizes(&surface(&doc.geometry_archive(id).unwrap()))
    };
    let both = shrunk([true, true]);
    let mut sorted = both;
    sorted.sort_by(f64::total_cmp);
    assert!(near(sorted[0], 4.0) && near(sorted[1], 6.0), "{both:?}");
    let (u, v) = (shrunk([true, false]), shrunk([false, true]));
    assert!(near(u[0], both[0]) && u[1] == old[1], "{u:?} {old:?}");
    assert!(near(v[1], both[1]) && v[0] == old[0], "{v:?} {old:?}");
}

/// A closed cylinder whose wall and caps reach further than it: all three are cut back and it
/// stays closed; an untrimmed surface has nothing to shrink.
#[test]
fn a_closed_solid_shrunk_to_its_edges_stays_closed() {
    if !require_opennurbs() {
        return;
    }
    let solid = testing::revolution_cylinder(2.0, 5.0, [0.0, 1.0], false).unwrap();
    let (doc, id) = with(testing::extended_surfaces(&solid, 0.5).unwrap());
    let (object, n) = doc
        .object_with_surfaces_shrunk_to_edges(id, [true, true])
        .unwrap()
        .unwrap();
    assert_eq!(n, 3);
    let bytes = doc_archive(doc, object);
    let DisplayGeometry::Brep { faces, .. } = decode(&bytes).unwrap() else {
        panic!("not a brep")
    };
    let mut reach: Vec<f64> = (faces.iter())
        .map(|f| {
            let h = f.surface.cvs.chunks(4);
            h.map(|h| (h[2] / h[3] - 2.5).abs()).fold(0.0, f64::max)
        })
        .collect();
    reach.sort_by(f64::total_cmp);
    assert!(reach.iter().all(|z| (z - 2.5).abs() < 1e-9), "{reach:?}");
    let (doc, id) = with(bytes);
    assert!(doc.what(id).unwrap().facts.solid);
    let (doc, id) = with(patch());
    let none = doc.object_with_surfaces_shrunk_to_edges(id, [true, true]);
    assert!(none.unwrap().is_none());
}
