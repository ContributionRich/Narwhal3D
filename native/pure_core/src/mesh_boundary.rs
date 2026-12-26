// SPDX-License-Identifier: GPL-3.0-or-later
//! The edges of a polygon mesh and the open boundary an edge lies on
//! (`DupMeshHoleBoundary`, #1388).
//!
//! Corners are the same when their coordinates are equal, so a mesh with its own vertices
//! per face is read like a welded one; nothing is moved and no tolerance is used. An edge is
//! naked when exactly one face uses it. Faces that collapse to a line or a point have no
//! edges.
//!
//! The walk turns through the faces at a corner until it meets the next naked edge, so faces
//! that only meet at a corner have outlines of their own. Holes that touch at a corner are
//! walked in one go; when the walk comes back to a corner, the loop it closed there is
//! another boundary and is left out.

use std::collections::HashMap;

/// Why an edge gives no boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// More than one face uses the edge, so it is not on an open boundary.
    Interior,
    /// The mesh has no such edge, or the boundary meets an edge of three or more faces or a
    /// face that touches itself, so there is no single way to go on.
    Unclear,
}

/// One edge: its two vertices and how many faces use it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub ends: [u32; 2],
    pub faces: usize,
}

type Key = (usize, usize);

/// A mesh prepared for questions about its edges.
pub struct Edges {
    /// The number of each vertex; equal positions share one.
    same: Vec<usize>,
    /// The corners of each face without repeated ones.
    rings: Vec<Vec<u32>>,
    /// Per edge, the faces that use it.
    uses: HashMap<Key, Vec<usize>>,
    /// Each edge once, in the order of the faces.
    order: Vec<[u32; 2]>,
}

fn key(a: usize, b: usize) -> Key {
    (a.min(b), a.max(b))
}

impl Edges {
    /// Every index in `faces` must be below `vertices.len()`; a triangle repeats its last
    /// index.
    pub fn new(vertices: &[[f64; 3]], faces: &[[u32; 4]]) -> Self {
        // Adding 0.0 makes -0.0 equal to 0.0.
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
        let mut out = Edges {
            same,
            rings: Vec::with_capacity(faces.len()),
            uses: HashMap::new(),
            order: Vec::new(),
        };
        for (i, f) in faces.iter().enumerate() {
            let mut ring = f.to_vec();
            ring.dedup_by_key(|v| out.same[*v as usize]);
            while ring.len() > 1 && out.number(ring[0]) == out.number(ring[ring.len() - 1]) {
                ring.pop();
            }
            if ring.len() < 3 {
                ring.clear();
            }
            for k in 0..ring.len() {
                let ends = [ring[k], ring[(k + 1) % ring.len()]];
                let uses = out
                    .uses
                    .entry(key(out.same[ends[0] as usize], out.same[ends[1] as usize]))
                    .or_default();
                if uses.is_empty() {
                    out.order.push(ends);
                }
                uses.push(i);
            }
            out.rings.push(ring);
        }
        out
    }

    fn number(&self, v: u32) -> usize {
        self.same[v as usize]
    }

    fn users(&self, a: u32, b: u32) -> &[usize] {
        self.uses
            .get(&key(self.number(a), self.number(b)))
            .map_or(&[], Vec::as_slice)
    }

    /// Every edge once.
    pub fn iter(&self) -> impl Iterator<Item = Edge> + '_ {
        self.order.iter().map(|&ends| Edge {
            ends,
            faces: self.users(ends[0], ends[1]).len(),
        })
    }

    /// The vertices of the open boundary the edge between the vertices `ends` lies on, in
    /// order, starting with that edge. The last one is joined to the first.
    pub fn boundary(&self, ends: [u32; 2]) -> Result<Vec<u32>, Refusal> {
        let mut face = match *self.users(ends[0], ends[1]) {
            [f] => f,
            [] => return Err(Refusal::Unclear),
            _ => return Err(Refusal::Interior),
        };
        let start = self.number(ends[0]);
        let [mut from, mut at] = ends;
        let mut out = vec![from];
        // Each step enters one corner of one face, and none twice.
        for _ in 0..4 * self.rings.len() {
            // The side of `face` that leaves the corner `at`, coming from `from`.
            let ring = &self.rings[face];
            let corner = |v: u32| {
                let mut hits = (0..ring.len()).filter(|k| self.number(ring[*k]) == self.number(v));
                hits.next().filter(|_| hits.next().is_none())
            };
            let k = corner(at).ok_or(Refusal::Unclear)?;
            let around = [
                ring[(k + 1) % ring.len()],
                ring[(k + ring.len() - 1) % ring.len()],
            ];
            let to = if self.number(around[0]) == self.number(from) {
                around[1]
            } else {
                around[0]
            };
            match *self.users(at, to) {
                [_] => {
                    let again = out.iter().position(|v| self.number(*v) == self.number(at));
                    out.truncate(again.unwrap_or(out.len()));
                    out.push(at);
                    if self.number(to) == start {
                        return Ok(out);
                    }
                    (from, at) = (at, to);
                }
                [f, g] if f != g => {
                    face = if f == face { g } else { f };
                    from = to;
                }
                _ => return Err(Refusal::Unclear),
            }
        }
        Err(Refusal::Unclear)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORNERS: [[f64; 3]; 8] = [
        [0., 0., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
        [0., 1., 0.],
        [0., 0., 1.],
        [1., 0., 1.],
        [1., 1., 1.],
        [0., 1., 1.],
    ];
    /// A cube with its normals outward; the second face is the top.
    const CUBE: [[u32; 4]; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];

    /// The cube without the faces `gone`.
    fn without(gone: &[usize]) -> Vec<[u32; 4]> {
        (0..6)
            .filter(|i| !gone.contains(i))
            .map(|i| CUBE[i])
            .collect()
    }

    fn sorted(mut v: Vec<u32>) -> Vec<u32> {
        v.sort_unstable();
        v
    }

    /// A flat grid of `n` x `n` unit quads without the ones in `gone`.
    fn grid(n: u32, gone: &[(u32, u32)]) -> (Vec<[f64; 3]>, Vec<[u32; 4]>) {
        let m = n + 1;
        let v = (0..m * m)
            .map(|i| [f64::from(i % m), f64::from(i / m), 0.0])
            .collect();
        let f = (0..n * n)
            .map(|i| (i % n, i / n))
            .filter(|c| !gone.contains(c))
            .map(|(x, y)| {
                let a = y * m + x;
                [a, a + 1, a + m + 1, a + m]
            })
            .collect();
        (v, f)
    }

    #[test]
    fn an_open_cube_has_one_boundary_of_four_edges() {
        let e = Edges::new(&CORNERS, &without(&[1]));
        assert_eq!(e.iter().count(), 12);
        assert_eq!(e.iter().filter(|e| e.faces == 1).count(), 4);
        // From every one of its edges, both ways round.
        for k in 0..4 {
            let (a, b) = (4 + k, 4 + (k + 1) % 4);
            let ring: Vec<u32> = (0..4).map(|i| 4 + (k + i) % 4).collect();
            assert_eq!(e.boundary([a, b]).unwrap(), ring);
            let back: Vec<u32> = (0..4).map(|i| 4 + (k + 5 - i) % 4).collect();
            assert_eq!(e.boundary([b, a]).unwrap(), back);
        }
        assert_eq!(e.boundary([0, 1]), Err(Refusal::Interior));
        assert_eq!(
            e.boundary([0, 4]),
            Err(Refusal::Interior),
            "ends at the hole"
        );
        assert_eq!(e.boundary([4, 6]), Err(Refusal::Unclear), "no such edge");
        let closed = Edges::new(&CORNERS, &CUBE);
        assert!(closed
            .iter()
            .all(|e| e.faces == 2 && closed.boundary(e.ends) == Err(Refusal::Interior)));
    }

    /// Every face with vertices of its own, some of them the other way round, and triangles.
    #[test]
    fn unwelded_and_turned_faces_are_read_like_welded_ones() {
        let mut v = Vec::new();
        let mut f = Vec::new();
        for (i, q) in without(&[1]).into_iter().enumerate() {
            let n = v.len() as u32;
            v.extend(q.map(|c| CORNERS[c as usize].map(|x| if i % 2 == 0 { -x } else { 0.0 - x })));
            match i % 3 {
                0 => f.push([n, n + 1, n + 2, n + 3]),
                1 => f.push([n + 3, n + 2, n + 1, n]),
                _ => f.extend([[n, n + 1, n + 2, n + 2], [n, n + 2, n + 3, n + 3]]),
            }
        }
        let e = Edges::new(&v, &f);
        let naked: Vec<Edge> = e.iter().filter(|e| e.faces == 1).collect();
        assert_eq!(naked.len(), 4);
        for edge in naked {
            let b = e.boundary(edge.ends).unwrap();
            assert_eq!(b.len(), 4, "{b:?}");
            assert!(b.iter().all(|i| v[*i as usize][2] == -1.0), "the open side");
        }
    }

    /// Two holes that touch at a corner are two boundaries, and the outside is a third.
    #[test]
    fn holes_that_touch_at_a_corner_stay_apart() {
        let (v, f) = grid(4, &[(1, 1), (2, 2)]);
        let e = Edges::new(&v, &f);
        // From every edge, both ways round, so the common corner comes first, last and between.
        for ring in [[6, 7, 12, 11], [12, 13, 18, 17]] {
            for k in 0..4 {
                let (a, b) = (ring[k], ring[(k + 1) % 4]);
                let around: Vec<u32> = (0..4).map(|i| ring[(k + i) % 4]).collect();
                assert_eq!(e.boundary([a, b]).unwrap(), around);
                let back: Vec<u32> = (0..4).map(|i| ring[(k + 5 - i) % 4]).collect();
                assert_eq!(e.boundary([b, a]).unwrap(), back);
            }
        }
        assert_eq!(e.boundary([0, 1]).unwrap().len(), 16, "the outside");
        // Two quads that only meet at a corner: each has its own outline.
        let (v, f) = grid(2, &[(1, 0), (0, 1)]);
        let e = Edges::new(&v, &f);
        assert_eq!(sorted(e.boundary([0, 1]).unwrap()), [0, 1, 3, 4]);
        assert_eq!(sorted(e.boundary([4, 5]).unwrap()), [4, 5, 7, 8]);
    }

    /// A hole of two quads side by side: the corners along a straight side stay.
    #[test]
    fn a_long_hole_keeps_its_corners() {
        let (v, f) = grid(4, &[(1, 1), (2, 1)]);
        let e = Edges::new(&v, &f);
        let b = e.boundary([6, 7]).unwrap();
        assert_eq!(b, [6, 7, 8, 13, 12, 11]);
    }

    #[test]
    fn a_boundary_without_a_single_way_on_is_refused() {
        // A third face on the edge 1-2, which the boundary of 0-1 meets.
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [2., 0., 0.],
            [2., 1., 0.],
            [1., 0., 1.],
        ];
        let f = [[0, 1, 2, 3], [1, 4, 5, 2], [1, 2, 6, 6]];
        let e = Edges::new(&v, &f);
        assert_eq!(e.boundary([0, 1]), Err(Refusal::Unclear));
        assert_eq!(e.boundary([1, 2]), Err(Refusal::Interior));
        // Faces collapsed to a line or a point add no edge.
        let e = Edges::new(
            &v,
            &[[0, 1, 2, 2], [0, 1, 1, 1], [3, 3, 3, 3], [0, 1, 0, 1]],
        );
        assert_eq!(e.boundary([0, 1]).map(|b| b.len()), Err(Refusal::Interior));
        let e = Edges::new(&v, &[[0, 1, 2, 2], [0, 1, 1, 1], [3, 3, 3, 3]]);
        assert_eq!(e.boundary([0, 1]), Ok(vec![0, 1, 2]));
    }
}
