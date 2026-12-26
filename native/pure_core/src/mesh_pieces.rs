// SPDX-License-Identifier: GPL-3.0-or-later
//! Which faces of a polygon mesh hang together (`SplitDisjointMesh`, #1386).
//!
//! Two faces are connected when they use a common vertex (it is welded) or when they share
//! an edge: two corners at equal coordinates, so a mesh with its own vertices per face is
//! read like a welded one. Faces that only meet at a corner without a common vertex are not
//! connected. Nothing is moved and no tolerance is used.

use std::collections::HashMap;

/// The first face of `f`'s piece so far.
fn root(up: &mut [usize], mut f: usize) -> usize {
    while up[f] != f {
        up[f] = up[up[f]];
        f = up[f];
    }
    f
}

fn join(up: &mut [usize], a: usize, b: usize) {
    let (a, b) = (root(up, a), root(up, b));
    up[a.max(b)] = a.min(b);
}

/// The piece of every face, numbered from 0 in the order of each piece's first face, and the
/// number of pieces. A triangle repeats its last index. Every index must be below
/// `vertices.len()`.
pub fn pieces(vertices: &[[f64; 3]], faces: &[[u32; 4]]) -> (Vec<u32>, u32) {
    // Equal positions share one number (adding 0.0 makes -0.0 equal to 0.0).
    let mut numbers = HashMap::new();
    let same: Vec<usize> = vertices
        .iter()
        .map(|v| {
            let next = numbers.len();
            *numbers
                .entry(v.map(|x| (x + 0.0).to_bits()))
                .or_insert(next)
        })
        .collect();
    let mut up: Vec<usize> = (0..faces.len()).collect();
    let mut at_vertex: Vec<Option<usize>> = vec![None; vertices.len()];
    let mut at_edge: HashMap<(usize, usize), usize> = HashMap::new();
    for (i, f) in faces.iter().enumerate() {
        for k in 0..4 {
            let (v, w) = (f[k] as usize, f[(k + 1) % 4] as usize);
            let first = *at_vertex[v].get_or_insert(i);
            join(&mut up, first, i);
            let (a, b) = (same[v], same[w]);
            if a != b {
                let first = *at_edge.entry((a.min(b), a.max(b))).or_insert(i);
                join(&mut up, first, i);
            }
        }
    }
    let mut number: Vec<Option<u32>> = vec![None; faces.len()];
    let mut count = 0;
    let piece = (0..faces.len())
        .map(|i| {
            *number[root(&mut up, i)].get_or_insert_with(|| {
                count += 1;
                count - 1
            })
        })
        .collect();
    (piece, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUBE: [[u32; 4]; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];

    /// The corners of a unit cube with its lowest corner at `o`.
    fn cube(o: [f64; 3]) -> Vec<[f64; 3]> {
        let c = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
        (0..8)
            .map(|i| {
                let [x, y] = c[i % 4];
                [o[0] + x, o[1] + y, o[2] + if i < 4 { 0.0 } else { 1.0 }]
            })
            .collect()
    }

    /// Two cubes as one mesh, their faces taking turns.
    fn two(second: [f64; 3]) -> (Vec<[f64; 3]>, Vec<[u32; 4]>) {
        let mut v = cube([0.0; 3]);
        v.extend(cube(second));
        let f = CUBE.iter().flat_map(|f| [*f, f.map(|i| i + 8)]).collect();
        (v, f)
    }

    #[test]
    fn faces_that_hang_together_are_one_piece() {
        let v = cube([0.0; 3]);
        assert_eq!(pieces(&v, &CUBE), (vec![0; 6], 1));
        let (v, f) = two([3., 0., 0.]);
        assert_eq!(pieces(&v, &f), ([0, 1].repeat(6), 2));
        assert_eq!(pieces(&[], &[]), (vec![], 0));
    }

    /// Every face with vertices of its own: the shared edges connect them. -0.0 is 0.0.
    #[test]
    fn edges_connect_faces_without_common_vertices() {
        let corners = cube([0.0; 3]);
        let mut v = Vec::new();
        let mut f = Vec::new();
        for face in CUBE {
            let n = v.len() as u32;
            // Every second face writes its zeros as -0.0.
            let sign = if f.len() % 2 == 0 { 1.0 } else { -1.0 };
            v.extend(
                face.map(|i| corners[i as usize].map(|x| if x == 0.0 { 0.0 * sign } else { x })),
            );
            f.push([n, n + 1, n + 2, n + 3]);
        }
        assert_eq!(pieces(&v, &f), (vec![0; 6], 1));
    }

    /// Cubes that touch along an edge are one piece; at a corner only when it is welded.
    #[test]
    fn a_corner_connects_only_when_it_is_welded() {
        let (v, f) = two([1., 1., 0.]);
        assert_eq!(pieces(&v, &f).1, 1, "a common edge");
        let (v, mut f) = two([1., 1., 1.]);
        assert_eq!(pieces(&v, &f).1, 2, "a common corner, not welded");
        for i in f.iter_mut().flatten().filter(|i| **i == 8) {
            *i = 6;
        }
        assert_eq!(pieces(&v, &f).1, 1, "a welded corner");
    }

    /// A strip whose faces are listed out of order: pieces met late still become one.
    #[test]
    fn the_order_of_the_faces_does_not_matter() {
        let v: Vec<[f64; 3]> = (0..12)
            .map(|i| [f64::from(i / 2), f64::from(i % 2), 0.0])
            .collect();
        let quad = |k: u32| [2 * k, 2 * k + 2, 2 * k + 3, 2 * k + 1];
        let f = [quad(4), quad(0), quad(2), quad(1), quad(3)];
        assert_eq!(pieces(&v, &f), (vec![0; 5], 1));
        // Without the middle one: two pieces, numbered by their first face.
        let f = [quad(4), quad(0), quad(1), quad(3)];
        assert_eq!(pieces(&v, &f), (vec![0, 1, 1, 0], 2));
    }

    #[test]
    fn triangles_count_like_quads() {
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [1., 1., 0.],
            [9., 9., 9.],
        ];
        assert_eq!(pieces(&v, &[[0, 1, 2, 2], [1, 3, 2, 2]]).1, 1);
        let far = [[0, 1, 2, 2], [4, 4, 4, 4]];
        assert_eq!(pieces(&v, &far), (vec![0, 1], 2), "a face of one point");
    }
}
