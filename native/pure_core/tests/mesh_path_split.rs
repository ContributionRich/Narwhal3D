//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Acceptance tests for PolylineOnMesh (`mesh_path`, #1648) and MeshSplit (`mesh_split`,
//! #1654).
use narwhal_pure_core::mesh_path::{closest_point, polyline_on_mesh, PathRefused, Tri, P3};
use narwhal_pure_core::mesh_split::{area, curtain, split};

/// A box [0,2]x[0,3]x[0,1] meshed as openNURBS stores MeshBox: each side its own four
/// vertices (unwelded), two triangles.
fn mesh_box() -> (Vec<P3>, Vec<Tri>) {
    let c = |i: usize| {
        [
            2.0 * (i & 1) as f64,
            3.0 * ((i >> 1) & 1) as f64,
            ((i >> 2) & 1) as f64,
        ]
    };
    let sides = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let (mut v, mut t) = (Vec::new(), Vec::new());
    for s in sides {
        let b = v.len() as u32;
        v.extend(s.map(c));
        t.push([b, b + 1, b + 2]);
        t.push([b, b + 2, b + 3]);
    }
    (v, t)
}

/// An n x n grid of the square [x0,x1]x[y0,y1] in plane z (or the other axes, `axes`).
fn sheet(n: u32, lo: [f64; 2], hi: [f64; 2], at: f64, axes: [usize; 3]) -> (Vec<P3>, Vec<Tri>) {
    let mut v = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            let mut p = [0.0; 3];
            p[axes[0]] = lo[0] + (hi[0] - lo[0]) * i as f64 / n as f64;
            p[axes[1]] = lo[1] + (hi[1] - lo[1]) * j as f64 / n as f64;
            p[axes[2]] = at;
            v.push(p);
        }
    }
    let mut t = Vec::new();
    for j in 0..n {
        for i in 0..n {
            let a = j * (n + 1) + i;
            t.push([a, a + 1, a + n + 2]);
            t.push([a, a + n + 2, a + n + 1]);
        }
    }
    (v, t)
}

#[test]
fn polyline_on_flat_mesh_is_straight() {
    let (v, t) = sheet(4, [0.0, 0.0], [4.0, 4.0], 0.0, [0, 1, 2]);
    let p = polyline_on_mesh(&v, &t, [0.3, 0.2, 0.0], [3.7, 2.9, 0.0], 1e-6).unwrap();
    assert_eq!(p, vec![[0.3, 0.2, 0.0], [3.7, 2.9, 0.0]]);
}

#[test]
fn polyline_on_box_bends_over_the_shared_edge() {
    let (v, t) = mesh_box();
    // Top (z = 1) to the side x = 2.
    let a = [0.5, 1.0, 1.0];
    let b = [2.0, 2.0, 0.4];
    let p = polyline_on_mesh(&v, &t, a, b, 1e-6).unwrap();
    assert_eq!(p.len(), 3, "{p:?}");
    let near = |x: P3, y: P3| (0..3).all(|i| (x[i] - y[i]).abs() < 1e-12);
    assert!(near(p[0], a) && near(p[2], b), "{p:?}");
    // The bend is on the edge x = 2, z = 1.
    assert!(
        (p[1][0] - 2.0).abs() < 1e-12 && (p[1][2] - 1.0).abs() < 1e-12,
        "{p:?}"
    );
    for q in &p {
        assert!(closest_point(&v, &t, *q).unwrap().distance <= 1e-9);
    }
    // Every segment lies on the mesh (its middle too).
    for w in p.windows(2) {
        let m = [0, 1, 2].map(|i| (w[0][i] + w[1][i]) / 2.0);
        assert!(closest_point(&v, &t, m).unwrap().distance <= 1e-9);
    }
}

#[test]
fn polyline_off_mesh_is_refused() {
    let (v, t) = mesh_box();
    let r = polyline_on_mesh(&v, &t, [0.5, 1.0, 1.5], [2.0, 2.0, 0.4], 1e-6);
    assert_eq!(r, Err(PathRefused::OffMesh));
}

#[test]
fn split_sheet_by_crossing_sheet_keeps_area() {
    let (v, t) = sheet(3, [0.0, 0.0], [3.0, 3.0], 0.0, [0, 1, 2]);
    // The plane x = 1.3 (spanning y in [-1, 4], z in [-1, 1]).
    let cutter = sheet(1, [-1.0, -1.0], [4.0, 1.0], 1.3, [1, 2, 0]);
    let pieces = split(&v, &t, &[cutter]).expect("split");
    assert_eq!(pieces.len(), 2);
    let areas: Vec<f64> = pieces
        .iter()
        .map(|p| area(&p.vertices, &p.triangles))
        .collect();
    assert!((areas.iter().sum::<f64>() - 9.0).abs() < 1e-9, "{areas:?}");
    let mut sorted = areas.clone();
    sorted.sort_by(f64::total_cmp);
    assert!(
        (sorted[0] - 3.9).abs() < 1e-9 && (sorted[1] - 5.1).abs() < 1e-9,
        "{areas:?}"
    );
    for p in &pieces {
        let left = p.vertices.iter().all(|q| q[0] <= 1.3 + 1e-12);
        let right = p.vertices.iter().all(|q| q[0] >= 1.3 - 1e-12);
        assert!(left || right, "a piece crosses the cut");
    }
}

#[test]
fn split_cutter_that_misses_is_none() {
    let (v, t) = sheet(3, [0.0, 0.0], [3.0, 3.0], 0.0, [0, 1, 2]);
    let away = sheet(1, [-1.0, -1.0], [4.0, 1.0], 7.0, [1, 2, 0]);
    assert!(split(&v, &t, &[away]).is_none());
    // A cutter that only reaches halfway across does not separate it either.
    let nick = sheet(1, [-1.0, -1.0], [1.5, 1.0], 1.3, [1, 2, 0]);
    assert!(split(&v, &t, &[nick]).is_none());
}

#[test]
fn split_box_by_plane_is_two_closed_halves() {
    let (v, t) = mesh_box();
    let cutter = sheet(2, [-1.0, -1.0], [4.0, 2.0], 1.0, [1, 2, 0]);
    let pieces = split(&v, &t, &[cutter]).expect("split");
    assert_eq!(pieces.len(), 2);
    let total: f64 = pieces.iter().map(|p| area(&p.vertices, &p.triangles)).sum();
    assert!((total - 22.0).abs() < 1e-9);
}

/// A polyline's wall along Z cuts a sheet exactly along the polyline's projection; a
/// segment along the direction has no wall and is refused.
#[test]
fn a_polyline_curtain_cuts_exactly_along_its_projection() {
    let (v, t) = sheet(4, [0.0, 0.0], [4.0, 4.0], 0.0, [0, 1, 2]);
    let wall = curtain(
        &[[-1.0, 1.3, 9.0], [2.7, 1.3, 9.0], [2.7, -1.0, 9.0]],
        [0.0, 0.0, 1.0],
        20.0,
    )
    .expect("a wall");
    let pieces = split(&v, &t, &[wall]).expect("split");
    assert_eq!(pieces.len(), 2);
    let mut a: Vec<f64> = pieces
        .iter()
        .map(|p| area(&p.vertices, &p.triangles))
        .collect();
    a.sort_by(f64::total_cmp);
    assert!((a[0] - 2.7 * 1.3).abs() < 1e-12, "{a:?}");
    assert!((a[0] + a[1] - 16.0).abs() < 1e-12, "{a:?}");
    assert!(curtain(&[[0.0; 3], [0.0, 0.0, 1.0]], [0.0, 0.0, 1.0], 5.0).is_none());
    assert!(curtain(&[[0.0; 3], [1.0, 0.0, 0.0]], [0.0; 3], 5.0).is_none());
}
