// SPDX-License-Identifier: GPL-3.0-or-later
//! The openNURBS reader (cpp/doc3dm.cpp) hands over brep INNER trim loops: a plate with a
//! circular hole, written by openNURBS to a real .3dm and read back, keeps the hole -- a
//! ray through its centre hits nothing, while the plate material around it is picked.
#![cfg(has_opennurbs)]

use narwhal_host::document::{self, Geometry};
use narwhal_host::Scene;
use narwhal_host_document as hd;

const W: u32 = 800;
const H: u32 = 500;

fn plate_with_hole() -> std::path::PathBuf {
    // 10 x 10 square (degree 1) with an exact circle of radius 2 at (5, 5) (degree 2,
    // rational, 9 control points) as the hole.
    let square = [
        0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 10.0, 10.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0, 0.0,
    ];
    let outer =
        hd::build::nurbs_curve(3, false, 2, 5, &square, &[0.0, 1.0, 2.0, 3.0, 4.0]).unwrap();
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let (cx, cy, r) = (5.0, 5.0, 2.0);
    let mut cv = Vec::new();
    for (k, (dx, dy)) in [
        (1., 0.),
        (1., 1.),
        (0., 1.),
        (-1., 1.),
        (-1., 0.),
        (-1., -1.),
        (0., -1.),
        (1., -1.),
        (1., 0.),
    ]
    .into_iter()
    .enumerate()
    {
        let wt = if k % 2 == 1 { w } else { 1.0 };
        cv.extend([(cx + r * dx) * wt, (cy + r * dy) * wt, 0.0, wt]);
    }
    let knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
    let hole = hd::build::nurbs_curve(3, true, 3, 9, &cv, &knots).unwrap();
    let face = hd::build::planar_face(&outer, &[&hole]).unwrap();
    let mut doc = hd::Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let object = doc.new_object(face, layer).unwrap();
    let mut t = doc.begin("Plate");
    t.add_object(object).unwrap();
    t.commit();
    let dir = std::env::temp_dir().join(format!("nh-inner-loops-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plate.3dm");
    doc.save_3dm(&path).unwrap();
    path
}

#[test]
fn reader_keeps_the_hole_of_a_plate() {
    let path = plate_with_hole();
    let doc = document::open(&path).unwrap();
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    assert_eq!(doc.objects.len(), 1);
    let Geometry::Brep { faces, .. } = &doc.objects[0].geometry else {
        panic!("not a brep")
    };
    assert_eq!(faces.len(), 1);
    assert_eq!(faces[0].inner_loops.len(), 1, "the hole's 3-D loop");
    assert_eq!(faces[0].uv_loops.len(), 2, "outer + hole (u, v) trims");
    // The hole is the exact circle: one rational degree-2 edge, not a polygon.
    let circle = &faces[0].inner_loops[0];
    assert!(
        circle.iter().all(|c| c.rational && c.order == 3),
        "{circle:?}"
    );

    let mut scene = Scene::new(doc, W as f64, H as f64);
    scene.maximize(true);
    let (lo, hi) = narwhal_host::tess::bounds(&scene.shaded, &scene.wires).unwrap();
    let cam = scene.camera_mut();
    cam.rotation = narwhal_host::camera::Camera::new(1.0, 1.0).rotation;
    cam.zoom_extents(lo, hi);
    let project = |p: [f64; 3]| {
        let m = scene.camera().view_projection();
        let v = [p[0], p[1], p[2], 1.0];
        let row = |r: usize| (0..4).map(|k| m[r * 4 + k] * v[k]).sum::<f64>();
        let w = row(3);
        (
            (row(0) / w + 1.0) * W as f64 / 2.0,
            (1.0 - row(1) / w) * H as f64 / 2.0,
        )
    };
    let pick = |p: [f64; 3]| {
        let (x, y) = project(p);
        scene.pick(x, y).map(|h| h.by_wire)
    };
    assert_eq!(
        pick([5.0, 5.0, 0.0]),
        None,
        "a ray through the hole hits nothing"
    );
    assert_eq!(
        pick([1.5, 5.0, 0.0]),
        Some(false),
        "the plate material is a face hit"
    );
    assert_eq!(
        pick([8.5, 8.5, 0.0]),
        Some(false),
        "the plate material is a face hit"
    );
}
