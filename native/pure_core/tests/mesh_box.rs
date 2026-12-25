//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshBox` (#1222) generator acceptance tests.

use narwhal_pure_core::mesh_box::{mesh_box, MeshBoxError};
use std::collections::HashMap;

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];
const Z: [f64; 3] = [0.0, 0.0, 1.0];

#[test]
fn counts_two_three_four_give_52_shared_outward_quads() {
    let corner = [1.0, -2.0, 0.5];
    let size = [3.0, 7.0, 0.3];
    let m = mesh_box(corner, X, Y, Z, size, [2, 3, 4]).unwrap();
    assert_eq!(m.faces.len(), 52);
    assert_eq!(m.vertices.len(), 3 * 4 * 5 - 1 * 2 * 3);
    assert_eq!(m.triangles().len(), 104);

    // Closed and consistently wound: every directed edge once, with its reverse.
    let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
    for f in &m.faces {
        for k in 0..4 {
            *edges.entry((f[k], f[(k + 1) % 4])).or_default() += 1;
        }
    }
    for (&(a, b), &n) in &edges {
        assert_eq!(n, 1);
        assert_eq!(edges.get(&(b, a)), Some(&1));
    }

    // Outward: each face normal points away from the box centre.
    let centre: [f64; 3] = std::array::from_fn(|i| corner[i] + size[i] / 2.0);
    for f in &m.faces {
        let p = f.map(|i| m.vertices[i as usize]);
        let d1: [f64; 3] = std::array::from_fn(|i| p[2][i] - p[0][i]);
        let d2: [f64; 3] = std::array::from_fn(|i| p[3][i] - p[1][i]);
        let n = [
            d1[1] * d2[2] - d1[2] * d2[1],
            d1[2] * d2[0] - d1[0] * d2[2],
            d1[0] * d2[1] - d1[1] * d2[0],
        ];
        let out: f64 = (0..3).map(|i| n[i] * (p[0][i] - centre[i])).sum();
        assert!(out > 0.0, "inward face {f:?}");
    }

    for i in 0..3 {
        let lo = m.vertices.iter().map(|v| v[i]).fold(f64::MAX, f64::min);
        let hi = m.vertices.iter().map(|v| v[i]).fold(f64::MIN, f64::max);
        assert_eq!((lo, hi), (corner[i], corner[i] + size[i]));
    }
}

#[test]
fn bad_input_is_refused() {
    let build = |size, counts| mesh_box([0.0; 3], X, Y, Z, size, counts);
    for axis in 0..3 {
        let mut counts = [1; 3];
        counts[axis] = 0;
        assert_eq!(build([1.0; 3], counts), Err(MeshBoxError::ZeroCount));
        for bad in [0.0, -1.0] {
            let mut size = [1.0; 3];
            size[axis] = bad;
            assert_eq!(build(size, [1; 3]), Err(MeshBoxError::EmptySize));
        }
    }
    assert_eq!(
        build([f64::NAN, 1.0, 1.0], [1; 3]),
        Err(MeshBoxError::NonFiniteInput)
    );
    assert_eq!(build([1.0; 3], [u32::MAX; 3]), Err(MeshBoxError::TooLarge));
    assert_eq!(
        mesh_box([0.0; 3], X, Y, [0.0, 0.0, -1.0], [1.0; 3], [1; 3]),
        Err(MeshBoxError::InvalidFrame)
    );
}
