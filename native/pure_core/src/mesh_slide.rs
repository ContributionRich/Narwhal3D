// SPDX-License-Identifier: GPL-3.0-or-later
//! Mesh vertices moved along their own edges (`Slide`, #1991).
//!
//! Each picked vertex goes along the one of its edges that runs nearest to the direction, as
//! far as asked, and never past the vertex at the other end. Vertices at one position are one
//! corner: they share their edges and move together, so an unwelded mesh does not tear open.
//! Every corner is moved from where it was before the slide, whatever else is picked.
use std::collections::{BTreeSet, HashMap};

use crate::mesh_edit::{edges, Face, P3};

/// How far a corner goes along its edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Amount {
    /// A distance, at most the length of the edge.
    Distance(f64),
    /// A share of the edge, from 0 to 1.
    Share(f64),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slid {
    /// Every vertex of the mesh, in order.
    pub vertices: Vec<P3>,
    /// The corners that moved.
    pub moved: usize,
    /// Those of them that stopped at the far end of an edge shorter than the distance.
    pub stopped: usize,
    /// The picked corners none of whose edges goes that way; they stay.
    pub stuck: usize,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
/// A position as a key; -0 and 0 are the same place.
fn key(p: P3) -> [u64; 3] {
    p.map(|x| (x + 0.0).to_bits())
}

/// An edge whose direction is this near to a right angle does not go that way.
const ACROSS: f64 = 1e-9;

/// `picked` vertices of the mesh slid towards `direction` (of any length above 0).
pub fn slide(v: &[P3], faces: &[Face], picked: &[u32], direction: P3, amount: Amount) -> Slid {
    let mut ends: HashMap<[u64; 3], Vec<P3>> = HashMap::new();
    for [a, b] in edges(faces).into_keys() {
        let (p, q) = (v[a as usize], v[b as usize]);
        if key(p) != key(q) {
            ends.entry(key(p)).or_default().push(q);
            ends.entry(key(q)).or_default().push(p);
        }
    }
    let long = dot(direction, direction).sqrt();
    let corners: BTreeSet<[u64; 3]> = (picked.iter())
        .filter_map(|&k| v.get(k as usize).map(|p| key(*p)))
        .collect();
    let mut out = Slid {
        vertices: v.to_vec(),
        ..Slid::default()
    };
    let mut to: HashMap<[u64; 3], P3> = HashMap::new();
    for corner in corners {
        let p = corner.map(f64::from_bits);
        // The first of edges at the same angle.
        let mut best: Option<(f64, P3, f64)> = None;
        for &q in ends.get(&corner).into_iter().flatten() {
            let along = sub(q, p);
            let length = dot(along, along).sqrt();
            let cos = dot(along, direction) / (length * long);
            if cos > ACROSS && best.is_none_or(|(c, ..)| cos > c) {
                best = Some((cos, q, length));
            }
        }
        let Some((_, q, length)) = best else {
            out.stuck += 1;
            continue;
        };
        let (share, past) = match amount {
            Amount::Distance(d) => (d / length, d > length),
            Amount::Share(s) => (s, false),
        };
        let at = if share >= 1.0 {
            q
        } else {
            [0, 1, 2].map(|k| p[k] + (q[k] - p[k]) * share)
        };
        out.stopped += usize::from(past);
        if key(at) != corner {
            out.moved += 1;
            to.insert(corner, at);
        }
    }
    for p in &mut out.vertices {
        if let Some(at) = to.get(&key(*p)) {
            *p = *at;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat grid of 2 x 2 unit quads: vertex `i + 3 j` is at (i, j, 0).
    fn grid() -> (Vec<P3>, Vec<Face>) {
        let v = (0..9).map(|k| [f64::from(k % 3), f64::from(k / 3), 0.0]);
        let f = [0u32, 1, 3, 4].map(|k| [k, k + 1, k + 4, k + 3]);
        (v.collect(), f.to_vec())
    }
    const X: P3 = [1.0, 0.0, 0.0];

    #[test]
    fn a_vertex_goes_along_the_edge_nearest_the_direction_and_nothing_else_moves() {
        let (v, f) = grid();
        // The direction is 20 degrees or so off the edge, and its length does not matter.
        for direction in [X, [9.0, 3.0, 0.0], [0.1, -0.03, 0.02]] {
            let s = slide(&v, &f, &[4], direction, Amount::Distance(0.5));
            let mut want = v.clone();
            want[4] = [1.5, 1.0, 0.0];
            assert_eq!(s.vertices, want, "{direction:?}");
            assert_eq!((s.moved, s.stopped, s.stuck), (1, 0, 0));
        }
        let s = slide(&v, &f, &[4], [3.0, 9.0, 0.0], Amount::Share(0.25));
        assert_eq!(s.vertices[4], [1.0, 1.25, 0.0]);
    }

    /// The edge nearest in angle wins over a longer one, and a distance is measured along it.
    #[test]
    fn edges_of_other_lengths_are_chosen_by_angle_and_measured_by_distance() {
        let (mut v, f) = grid();
        v[5] = [3.0, 1.0, 0.0];
        v[7] = [1.0, 9.0, 0.0];
        // 5 is 2 away along X and 7 is 8 away along Y.
        let s = slide(&v, &f, &[4], [2.0, 1.0, 0.0], Amount::Distance(0.5));
        assert_eq!((s.vertices[4], s.stopped), ([1.5, 1.0, 0.0], 0));
        let s = slide(&v, &f, &[4], X, Amount::Distance(1.5));
        assert_eq!((s.vertices[4], s.stopped), ([2.5, 1.0, 0.0], 0));
        let s = slide(&v, &f, &[4], X, Amount::Share(0.5));
        assert_eq!((s.vertices[4], s.stopped), ([2.0, 1.0, 0.0], 0));
    }

    #[test]
    fn a_long_slide_stops_exactly_at_the_far_vertex() {
        let (mut v, f) = grid();
        v[5] = [2.1, 1.3, 0.7];
        let s = slide(&v, &f, &[4], X, Amount::Distance(50.0));
        assert_eq!(s.vertices[4], v[5]);
        assert_eq!((s.moved, s.stopped), (1, 1));
        let s = slide(&v, &f, &[4], X, Amount::Share(1.0));
        assert_eq!((s.vertices[4], s.stopped), (v[5], 0));
        let (v, f) = grid();
        let s = slide(&v, &f, &[4], X, Amount::Distance(1.0));
        assert_eq!((s.vertices[4], s.stopped), (v[5], 0), "just reached");
    }

    #[test]
    fn a_vertex_without_an_edge_that_way_stays() {
        let (v, f) = grid();
        // 2, 5 and 8 are the right side; 2 has edges to the left and up only.
        let s = slide(&v, &f, &[2, 4], X, Amount::Distance(0.5));
        assert_eq!((s.moved, s.stuck), (1, 1));
        assert_eq!(s.vertices[2], v[2]);
    }

    #[test]
    fn neighbours_slide_from_where_they_were_in_any_order() {
        let (v, f) = grid();
        for picked in [[3, 4], [4, 3]] {
            let s = slide(&v, &f, &picked, X, Amount::Share(0.5));
            assert_eq!(s.vertices[3], [0.5, 1.0, 0.0]);
            assert_eq!(s.vertices[4], [1.5, 1.0, 0.0]);
        }
    }

    /// Two unwelded quads side by side: each has its own copy of the shared side. The edge to
    /// the right belongs to the other copy.
    #[test]
    fn vertices_at_one_place_move_together() {
        let v = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, -0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
        ];
        let f = [[0, 1, 2, 3], [4, 5, 6, 7]];
        for picked in [&[1][..], &[4], &[1, 4]] {
            let s = slide(&v, &f, picked, X, Amount::Distance(0.25));
            assert_eq!(s.moved, 1);
            assert_eq!(s.vertices[1], [1.25, 0.0, 0.0]);
            assert_eq!(s.vertices[4], [1.25, 0.0, 0.0]);
            assert_eq!(s.vertices[2], v[2]);
        }
    }
}
