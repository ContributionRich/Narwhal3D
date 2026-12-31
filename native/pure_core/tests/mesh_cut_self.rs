// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshBooleanSplit, SplitMeshWithCurve and MeshSelfIntersect geometry (#1678-#1680).
use narwhal_pure_core::mesh_boolean::{boolean_split, closed_problem, Closed};
use narwhal_pure_core::mesh_self_intersect::self_intersections;
use narwhal_pure_core::mesh_split::{area, split_with_polyline};

type P3 = [f64; 3];

fn cube(lo: P3, hi: P3) -> Closed {
    let vertices = (0..8)
        .map(|i| {
            [
                if i & 1 == 0 { lo[0] } else { hi[0] },
                if i & 2 == 0 { lo[1] } else { hi[1] },
                if i & 4 == 0 { lo[2] } else { hi[2] },
            ]
        })
        .collect();
    let q = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let faces = q
        .iter()
        .flat_map(|f: &[u32; 4]| [[f[0], f[1], f[2], f[2]], [f[0], f[2], f[3], f[3]]])
        .collect();
    Closed { vertices, faces }
}

#[test]
fn box_split_by_overlapping_box_volumes_sum() {
    let a = cube([0.0; 3], [2.0, 3.0, 4.0]);
    let b = cube([1.0, -1.0, 1.5], [5.0, 5.0, 3.0]);
    let (inside, outside) = boolean_split(&a, &[&b]).unwrap().expect("divides");
    assert!(closed_problem(&inside.vertices, &inside.faces).is_none());
    assert!(closed_problem(&outside.vertices, &outside.faces).is_none());
    // inside = 1 x 3 x 1.5
    assert!((inside.volume() - 4.5).abs() < 1e-9, "{}", inside.volume());
    assert!((inside.volume() + outside.volume() - 24.0).abs() < 1e-9);
    // Apart, or wholly inside: no split.
    let far = cube([10.0; 3], [11.0; 3]);
    assert!(boolean_split(&a, &[&far]).unwrap().is_none());
    let big = cube([-1.0; 3], [9.0; 3]);
    assert!(boolean_split(&a, &[&big]).unwrap().is_none());
}

/// A 2 x 2 square of two triangles.
fn square() -> (Vec<P3>, Vec<[u32; 3]>) {
    (
        vec![
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
        ],
        vec![[0, 1, 2], [0, 2, 3]],
    )
}

#[test]
fn square_split_by_straight_line_areas_sum() {
    let (v, t) = square();
    let line = [[0.7, -1.0, 5.0], [0.7, 3.0, 5.0]];
    let p = split_with_polyline(&v, &t, &line, [0.0, 0.0, -1.0]).expect("splits");
    assert_eq!(p.len(), 2);
    let areas: Vec<f64> = p.iter().map(|p| area(&p.vertices, &p.triangles)).collect();
    assert!((areas.iter().sum::<f64>() - 4.0).abs() < 1e-12, "{areas:?}");
    let mut a = areas.clone();
    a.sort_by(f64::total_cmp);
    assert!((a[0] - 1.4).abs() < 1e-12, "{areas:?}");
    // Every new vertex lies on the projected line x = 0.7 or is an original corner.
    for piece in &p {
        for q in &piece.vertices {
            assert!(
                (q[0] - 0.7).abs() < 1e-12 || q[0] == 0.0 || q[0] == 2.0,
                "{q:?}"
            );
        }
    }
    // A bent polyline: an L corner cut off.
    let bent = [[1.0, -1.0, 0.0], [1.0, 1.0, 0.0], [3.0, 1.0, 0.0]];
    let p = split_with_polyline(&v, &t, &bent, [0.0, 0.0, 1.0]).expect("splits");
    let mut a: Vec<f64> = p.iter().map(|p| area(&p.vertices, &p.triangles)).collect();
    a.sort_by(f64::total_cmp);
    assert!(
        (a[0] - 1.0).abs() < 1e-12 && (a[1] - 3.0).abs() < 1e-12,
        "{a:?}"
    );
    // Missing the square, or projected edge-on along the line: no split.
    let off = [[5.0, -1.0, 0.0], [5.0, 3.0, 0.0]];
    assert!(split_with_polyline(&v, &t, &off, [0.0, 0.0, 1.0]).is_none());
    assert!(split_with_polyline(&v, &t, &line, [0.0, 0.0, 0.0]).is_none());
}

#[test]
fn crossing_triangles_give_one_segment_and_a_box_none() {
    let v = vec![
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        [0.0, 4.0, 0.0],
        [1.0, 1.0, -1.0],
        [1.0, 1.0, 1.0],
        [5.0, 1.0, 0.0],
    ];
    let lines = self_intersections(&v, &[[0, 1, 2], [3, 4, 5]]);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].len(), 2);
    // The segment is y = 1, z = 0, from x = 1 to x = 3 (where the first triangle ends).
    let mut xs: Vec<f64> = lines[0].iter().map(|p| p[0]).collect();
    xs.sort_by(f64::total_cmp);
    assert!(
        (xs[0] - 1.0).abs() < 1e-12 && (xs[1] - 3.0).abs() < 1e-12,
        "{lines:?}"
    );
    for p in &lines[0] {
        assert!((p[1] - 1.0).abs() < 1e-12 && p[2].abs() < 1e-12, "{p:?}");
    }
    // Each crosses the other's plane, but apart along the planes' line: nothing.
    // (their boxes overlap; B meets z = 0 at x 3.5..3.9, A meets y = 1 at x 0..3).
    let mut apart = v.clone();
    apart[3..].copy_from_slice(&[[3.5, 1.0, -1.0], [3.5, 1.0, 1.0], [3.9, 1.0, 0.0]]);
    assert!(self_intersections(&apart, &[[0, 1, 2], [3, 4, 5]]).is_empty());
    let b = cube([0.0; 3], [1.0; 3]);
    let tris: Vec<[u32; 3]> = b.faces.iter().map(|f| [f[0], f[1], f[2]]).collect();
    assert!(self_intersections(&b.vertices, &tris).is_empty());
    // Two boxes in one mesh crossing: one closed loop per crossing ring.
    let c = cube([0.5, 0.5, -1.0], [0.7, 0.7, 2.0]);
    let mut v2 = b.vertices.clone();
    v2.extend(&c.vertices);
    let mut t2 = tris.clone();
    t2.extend(c.faces.iter().map(|f| [f[0] + 8, f[1] + 8, f[2] + 8]));
    let lines = self_intersections(&v2, &t2);
    assert_eq!(lines.len(), 2, "{lines:?}");
    for l in &lines {
        assert_eq!(l.first(), l.last(), "closed loop {l:?}");
        assert!(l.len() >= 5, "{l:?}");
    }
}
