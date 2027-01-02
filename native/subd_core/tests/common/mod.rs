#![allow(dead_code)]
use narwhal_subd_core::{Cage, EdgeId, VertexId};

pub fn cube_points() -> Vec<[f64; 3]> {
    (0..8)
        .map(|i| {
            [
                f64::from(i & 1),
                f64::from((i >> 1) & 1),
                f64::from((i >> 2) & 1),
            ]
        })
        .collect()
}

/// Outward-wound unit cube; vertex `i` is at its bits (x, y, z).
pub const CUBE_FACES: [[usize; 4]; 6] = [
    [0, 2, 3, 1],
    [4, 5, 7, 6],
    [0, 1, 5, 4],
    [2, 6, 7, 3],
    [0, 4, 6, 2],
    [1, 3, 7, 5],
];

pub fn cube() -> Cage {
    Cage::from_faces(&cube_points(), &CUBE_FACES).expect("cube cage")
}

/// A flat `nx` by `ny` quad sheet; vertex (i, j) is number `j * (nx + 1) + i`.
pub fn grid(nx: usize, ny: usize) -> Cage {
    let mut points = Vec::new();
    for j in 0..=ny {
        for i in 0..=nx {
            points.push([i as f64, j as f64, 0.0]);
        }
    }
    let at = |i: usize, j: usize| j * (nx + 1) + i;
    let mut faces = Vec::new();
    for j in 0..ny {
        for i in 0..nx {
            faces.push([at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    Cage::from_faces(&points, &faces).expect("grid cage")
}

pub fn vertex(cage: &Cage, n: usize) -> VertexId {
    cage.vertex_ids().nth(n).expect("vertex")
}

pub fn edge(cage: &Cage, a: usize, b: usize) -> EdgeId {
    cage.edge_between(vertex(cage, a), vertex(cage, b))
        .expect("edge")
}
