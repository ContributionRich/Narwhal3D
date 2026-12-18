// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact geometry decoded for display, and the point/brep builders.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::display::{DisplayGeometry, LoopKind};
use narwhal_host_document::{build, geometry_facts, Document, Id};

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

fn fixture(s: &Scratch) -> Document {
    let p = s.file("f.3dm");
    narwhal_host_document::testing::write_fixture(&p).unwrap();
    Document::open_3dm(&p).unwrap()
}

#[test]
fn every_fixture_object_decodes_exactly() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("d1");
    let doc = fixture(&s);
    match doc.display(oid(1)).unwrap() {
        DisplayGeometry::Curve(c) => {
            assert_eq!(
                (c.dim, c.order, c.cv_count(), c.rational),
                (3, 3, 9, true),
                "a circle is degree-2 rational, 9 CVs"
            );
            assert!(
                (c.cvs[7] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-15,
                "corner weight"
            );
        }
        g => panic!("{g:?}"),
    }
    match doc.display(oid(3)).unwrap() {
        DisplayGeometry::Surface(s) => assert_eq!((s.order, s.count), ([3, 3], [4, 4])),
        g => panic!("{g:?}"),
    }
    match doc.display(oid(4)).unwrap() {
        DisplayGeometry::Brep { faces, edges } => {
            assert_eq!(faces.len(), 3, "2 discs + 1 wrapping surface, never facets");
            assert_eq!(faces.iter().filter(|f| f.planar).count(), 2);
            assert!(faces
                .iter()
                .all(|f| f.loops.len() == 1 && f.loops[0].kind == LoopKind::Outer));
            assert!(faces
                .iter()
                .flat_map(|f| &f.loops)
                .flat_map(|l| &l.trims)
                .all(|t| t.curve.dim == 2));
            assert_eq!(edges.len(), 3, "two circles and a seam");
        }
        g => panic!("{g:?}"),
    }
    match doc.display(oid(6)).unwrap() {
        DisplayGeometry::Mesh {
            vertices,
            triangles,
        } => {
            assert_eq!(vertices.len(), 4);
            assert_eq!(
                triangles,
                [[0, 1, 2], [0, 2, 3], [0, 2, 3]],
                "a quad splits in two"
            );
            assert_eq!(vertices[2], [4.0, 4.0, 20.0]);
        }
        g => panic!("{g:?}"),
    }
    assert_eq!(
        doc.display(oid(7)).unwrap(),
        DisplayGeometry::Points(vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]])
    );
    match doc.display(oid(8)).unwrap() {
        DisplayGeometry::Brep { faces, .. } => {
            assert_eq!(faces.len(), 3, "the extrusion's exact brep form")
        }
        g => panic!("{g:?}"),
    }
    assert_eq!(
        doc.display(oid(9)).unwrap(),
        DisplayGeometry::Point([-1.0, -2.0, -3.0])
    );
}

#[test]
fn planar_face_with_a_hole_keeps_its_inner_loop() {
    if !require_opennurbs() {
        return;
    }
    let square = build::nurbs_curve(
        3,
        false,
        2,
        5,
        &[
            0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 10.0, 10.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0, 0.0,
        ],
        &[0.0, 1.0, 2.0, 3.0, 4.0],
    )
    .unwrap();
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let (cx, cy, r) = (5.0, 5.0, 2.0);
    let mut cv = Vec::new();
    for (i, (x, y)) in [
        (1.0, 0.0),
        (1.0, 1.0),
        (0.0, 1.0),
        (-1.0, 1.0),
        (-1.0, 0.0),
        (-1.0, -1.0),
        (0.0, -1.0),
        (1.0, -1.0),
        (1.0, 0.0),
    ]
    .iter()
    .enumerate()
    {
        let wt = if i % 2 == 1 { w } else { 1.0 };
        cv.extend_from_slice(&[(cx + r * x) * wt, (cy + r * y) * wt, 0.0, wt]);
    }
    let circle = build::nurbs_curve(
        3,
        true,
        3,
        9,
        &cv,
        &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
    )
    .unwrap();
    let face = build::planar_face(&square, &[&circle]).unwrap();
    match narwhal_host_document::display::decode(&face).unwrap() {
        DisplayGeometry::Brep { faces, edges } => {
            assert_eq!(faces.len(), 1);
            let kinds: Vec<_> = faces[0].loops.iter().map(|l| l.kind).collect();
            assert_eq!(kinds, [LoopKind::Outer, LoopKind::Inner]);
            assert_eq!(faces[0].loops[0].trims.len(), 4);
            assert_eq!(
                faces[0].loops[1].trims.len(),
                1,
                "the hole is one exact circle, not segments"
            );
            let hole_edge = &edges[faces[0].loops[1].trims[0].edge.unwrap()];
            assert!(
                hole_edge.rational && hole_edge.order == 3,
                "the hole edge is the exact rational circle"
            );
        }
        g => panic!("{g:?}"),
    }
    // the face survives save and reload with its hole
    let s = Scratch::new("d2");
    let mut doc = Document::new().unwrap();
    let o = doc.new_object(face, doc.layers()[0].id).unwrap();
    let id = o.id;
    let mut tx = doc.begin("Face");
    tx.add_object(o).unwrap();
    tx.commit();
    doc.save_3dm(&s.file("face.3dm")).unwrap();
    let again = Document::open_3dm(&s.file("face.3dm")).unwrap();
    match again.display(id).unwrap() {
        DisplayGeometry::Brep { faces, .. } => assert_eq!(faces[0].loops.len(), 2),
        g => panic!("{g:?}"),
    }
}

#[test]
fn point_box_and_surface_builders_are_exact() {
    if !require_opennurbs() {
        return;
    }
    assert_eq!(
        narwhal_host_document::display::decode(&build::point([1.5, 2.0, -3.0]).unwrap()).unwrap(),
        DisplayGeometry::Point([1.5, 2.0, -3.0])
    );
    assert!(build::point([f64::NAN, 0.0, 0.0]).is_err());
    let c = [
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [2.0, 3.0, 0.0],
        [0.0, 3.0, 0.0],
        [0.0, 0.0, 4.0],
        [2.0, 0.0, 4.0],
        [2.0, 3.0, 4.0],
        [0.0, 3.0, 4.0],
    ];
    let b = build::brep_box(c).unwrap();
    let (bbox, faces, solid) = geometry_facts(&b).unwrap();
    assert_eq!(
        (bbox, faces, solid),
        ([0.0, 0.0, 0.0, 2.0, 3.0, 4.0], 6, true)
    );
    match narwhal_host_document::display::decode(&b).unwrap() {
        DisplayGeometry::Brep { faces, edges } => {
            assert!(faces
                .iter()
                .all(|f| f.planar && f.loops.len() == 1 && f.loops[0].trims.len() == 4));
            assert_eq!(edges.len(), 12);
        }
        g => panic!("{g:?}"),
    }
    let mut flat = c;
    flat[4] = [0.0, 0.0, 0.0];
    assert!(
        build::brep_box(flat).is_err(),
        "a degenerate box is refused"
    );
    let srf = build::nurbs_surface(
        false,
        [2, 2],
        [2, 2],
        &[0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        &[0.0, 1.0],
        &[0.0, 1.0],
    )
    .unwrap();
    match narwhal_host_document::display::decode(&build::brep_from_surface(&srf).unwrap()).unwrap()
    {
        DisplayGeometry::Brep { faces, .. } => {
            assert_eq!(faces.len(), 1);
            assert_eq!(faces[0].loops[0].trims.len(), 4);
            assert!(!faces[0].planar, "the twisted bilinear patch is not planar");
        }
        g => panic!("{g:?}"),
    }
}

/// A polycurve built from exact segments (a line and a rational quarter arc) stays ONE
/// ON_PolyCurve object: displayed as its exact NURBS form, saved, and reopened with the
/// same archive; segments that do not meet are refused.
#[test]
fn poly_curve_of_a_line_and_an_arc_is_exact_and_survives_save() {
    if !require_opennurbs() {
        return;
    }
    let line =
        build::nurbs_curve(3, false, 2, 2, &[0.0, 0.0, 0.0, 2.0, 0.0, 0.0], &[0.0, 2.0]).unwrap();
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let arc = build::nurbs_curve(
        3,
        true,
        3,
        3,
        &[2.0, 0.0, 0.0, 1.0, 3.0 * w, 0.0, 0.0, w, 3.0, 1.0, 0.0, 1.0],
        &[0.0, 0.0, 1.0, 1.0],
    )
    .unwrap();
    let pc = build::poly_curve(&[&line, &arc]).unwrap();
    match narwhal_host_document::display::decode(&pc).unwrap() {
        DisplayGeometry::Curve(c) => {
            assert!(
                c.rational && c.order == 3,
                "the arc stays rational degree 2"
            );
            let n = c.cv_count();
            let end = &c.cvs[(n - 1) * 4..n * 4];
            assert_eq!([end[0] / end[3], end[1] / end[3]], [3.0, 1.0]);
            assert_eq!(&c.cvs[..2], &[0.0, 0.0]);
        }
        g => panic!("{g:?}"),
    }
    let gap =
        build::nurbs_curve(3, false, 2, 2, &[5.0, 0.0, 0.0, 6.0, 0.0, 0.0], &[0.0, 1.0]).unwrap();
    assert!(
        build::poly_curve(&[&line, &gap]).is_err(),
        "segments must meet"
    );
    assert!(build::poly_curve(&[&line]).is_err());
    let s = Scratch::new("d-pc");
    let mut doc = Document::new().unwrap();
    let o = doc.new_object(pc.clone(), doc.layers()[0].id).unwrap();
    let id = o.id;
    assert_eq!(o.geometry.class, "ON_PolyCurve");
    let mut tx = doc.begin("Join");
    tx.add_object(o).unwrap();
    tx.commit();
    doc.save_3dm(&s.file("pc.3dm")).unwrap();
    let again = Document::open_3dm(&s.file("pc.3dm")).unwrap();
    assert_eq!(again.object(id).unwrap().geometry.class, "ON_PolyCurve");
    assert_eq!(
        &*again.geometry_archive(id).unwrap(),
        &*pc,
        "byte-exact after reopen"
    );
    assert_eq!(again.what(id).unwrap().type_name, "polycurve");
}
