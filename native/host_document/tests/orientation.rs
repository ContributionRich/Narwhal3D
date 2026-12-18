// SPDX-License-Identifier: GPL-3.0-or-later
//! Signed volume and outward orientation of closed breps with TRIMMED faces, measured
//! exactly through geometry_core's OCCT import (a mirror reverses orientation).
mod common;
use common::require_opennurbs;
use narwhal_host_document::{
    brep_signed_volume, build, geometry_core_available, Document, Payload,
};
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::sync::Arc;

fn ready() -> bool {
    if !require_opennurbs() {
        return false;
    }
    if !geometry_core_available() {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "geometry_core required"
        );
        return false;
    }
    true
}

fn square(side: f64) -> Arc<[u8]> {
    let p = [
        [0.0, 0.0],
        [side, 0.0],
        [side, side],
        [0.0, side],
        [0.0, 0.0],
    ];
    let cv: Vec<f64> = p.iter().flat_map(|q| [q[0], q[1], 0.0]).collect();
    build::nurbs_curve(3, false, 2, 5, &cv, &[0.0, 1.0, 2.0, 3.0, 4.0]).unwrap()
}

/// The exact rational circle (degree 2, 9 CVs).
fn circle(cx: f64, cy: f64, r: f64) -> Arc<[u8]> {
    let d = [
        (1.0, 0.0),
        (1.0, 1.0),
        (0.0, 1.0),
        (-1.0, 1.0),
        (-1.0, 0.0),
        (-1.0, -1.0),
        (0.0, -1.0),
        (1.0, -1.0),
        (1.0, 0.0),
    ];
    let mut cv = Vec::new();
    for (i, (x, y)) in d.iter().enumerate() {
        let w = if i % 2 == 1 { FRAC_1_SQRT_2 } else { 1.0 };
        cv.extend_from_slice(&[(cx + r * x) * w, (cy + r * y) * w, 0.0, w]);
    }
    build::nurbs_curve(
        3,
        true,
        3,
        9,
        &cv,
        &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
    )
    .unwrap()
}

fn archive(o: &narwhal_host_document::Object) -> Arc<[u8]> {
    match &o.geometry.payload {
        Payload::Archive(b) => b.clone(),
        Payload::Source => panic!("expected an archive"),
    }
}

#[test]
fn a_mirrored_drilled_box_keeps_its_volume_and_points_outward() {
    if !ready() {
        return;
    }
    let (side, r, h) = (10.0, 2.0, 5.0);
    let drilled = build::extrusion(&square(side), &[&circle(5.0, 5.0, r)], h).unwrap();
    let want = (side * side - PI * r * r) * h;
    let v = brep_signed_volume(&drilled).unwrap();
    assert!(
        ((v - want) / want).abs() < 1e-9,
        "drilled box {v} vs {want}"
    );

    let mut doc = Document::new().unwrap();
    let o = doc.new_object(drilled.clone(), doc.layers()[0].id).unwrap();
    let id = o.id;
    let mut tx = doc.begin("Add");
    tx.add_object(o).unwrap();
    tx.commit();
    // the untouched solid is already outward: unchanged
    let same = doc
        .object_oriented_outward(doc.object(id).unwrap())
        .unwrap();
    assert_eq!(same.geometry, doc.object(id).unwrap().geometry);
    // mirror in the YZ plane: orientation reverses
    let mirror = [
        -1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let mirrored = doc.transformed_object(id, &mirror).unwrap();
    let inverted = brep_signed_volume(&archive(&mirrored)).unwrap();
    assert!(
        ((inverted + want) / want).abs() < 1e-9,
        "a mirror turns the faces inward: {inverted}"
    );
    let fixed = doc.object_oriented_outward(&mirrored).unwrap();
    let v = brep_signed_volume(&archive(&fixed)).unwrap();
    assert!(
        ((v - want) / want).abs() < 1e-9,
        "outward again, volume preserved: {v} vs {want}"
    );
}

#[test]
fn untrimmed_breps_keep_the_exact_opennurbs_path() {
    if !require_opennurbs() {
        return;
    }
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
    assert!((brep_signed_volume(&b).unwrap() - 24.0).abs() < 1e-12);
}

#[test]
fn revolution_faces_map_their_parameters_exactly() {
    if !ready() {
        return;
    }
    let (r, h) = (3.0, 7.0);
    let want = PI * r * r * h;
    for (t, transposed) in [
        ([0.0, 2.0 * PI], false),
        ([5.0, 6.5], false),
        ([-2.0, 9.0], true),
    ] {
        let b = match narwhal_host_document::testing::revolution_cylinder(r, h, t, transposed) {
            Ok(b) => b,
            Err(e) => panic!("{t:?} transposed={transposed}: {e}"),
        };
        // The expected sign from the planar caps alone (openNURBS face normals, independent
        // of the OCCT path). MEASURED: ON_BrepRevSurface leaves the transposed cylinder
        // inward. A wrong revolution map makes caps and side disagree (+-want/3).
        let sign = caps_outward(&b, h);
        assert_eq!(sign, if transposed { -1.0 } else { 1.0 });
        let v = brep_signed_volume(&b).unwrap();
        assert!(
            ((v - sign * want) / want).abs() < 1e-9,
            "{t:?} transposed={transposed}: {v} vs {}",
            sign * want
        );
    }
}

/// +1 when the planar caps of a z-axis solid on [0, h] point outward, -1 when inward.
fn caps_outward(b: &Arc<[u8]>, h: f64) -> f64 {
    use narwhal_host_document::display::DisplayGeometry;
    let mut doc = Document::new().unwrap();
    let o = doc.new_object(b.clone(), doc.layers()[0].id).unwrap();
    let id = o.id;
    let mut tx = doc.begin("Add");
    tx.add_object(o).unwrap();
    tx.commit();
    let DisplayGeometry::Brep { faces, .. } = doc.display(id).unwrap() else {
        panic!("not a brep")
    };
    let mut signs = Vec::new();
    for f in faces.iter().filter(|f| f.planar) {
        let s = &f.surface;
        let p = |i: usize, j: usize| {
            let k = (i * s.count[1] + j) * 4;
            let w = s.cvs[k + 3];
            [s.cvs[k] / w, s.cvs[k + 1] / w, s.cvs[k + 2] / w]
        };
        let (a, u, v) = (p(0, 0), p(1, 0), p(0, 1));
        let (du, dv) = ([u[0] - a[0], u[1] - a[1]], [v[0] - a[0], v[1] - a[1]]);
        let nz = (du[0] * dv[1] - du[1] * dv[0]) * if f.reversed { -1.0 } else { 1.0 };
        let top = (a[2] - h).abs() < 1e-9;
        signs.push(if (nz > 0.0) == top { 1.0 } else { -1.0 });
    }
    assert_eq!(signs.len(), 2);
    assert_eq!(signs[0], signs[1], "the caps agree");
    signs[0]
}
