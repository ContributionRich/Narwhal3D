// SPDX-License-Identifier: GPL-3.0-or-later
//! InsertPoint on mesh edges (reference help: "adds vertices and edges to a mesh along the
//! picked points on edges"; pick points on edges, repeatedly, Undo removes the last).
//!
//! The faces are kept as polygons while the points are picked, so a point on an edge makes
//! the faces beside it one corner longer and two points picked in a row on the same face
//! split it with an edge between them: two points on opposite sides of a quad leave two
//! quads. A face with more than four corners is stored as a fan of triangles from its
//! newest vertex (that vertex lies on a former side, so no triangle of the fan is flat).
use crate::mesh_edit::{corners, Face};

/// The faces of one mesh while points are picked on its edges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain {
    polygons: Vec<Vec<u32>>,
    /// The vertex picked last, which the next one is joined to.
    last: Option<u32>,
}

/// What a pick did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picked {
    /// The vertex went in; `joined`: an edge from the previous one splits a face.
    Added { joined: bool },
    /// No face has that edge.
    NoEdge,
}

impl Chain {
    pub fn new(faces: &[Face]) -> Self {
        Self {
            polygons: faces.iter().map(|f| corners(f).to_vec()).collect(),
            last: None,
        }
    }

    /// Vertex `m` put on edge `a`-`b` of every face with that side, then joined to the
    /// vertex picked before it when they share a face.
    pub fn add_on_edge(&mut self, a: u32, b: u32, m: u32) -> Picked {
        let mut cut = false;
        for p in &mut self.polygons {
            let n = p.len();
            if let Some(i) = (0..n).find(|&i| {
                let (x, y) = (p[i], p[(i + 1) % n]);
                (x == a && y == b) || (x == b && y == a)
            }) {
                p.insert(i + 1, m);
                cut = true;
            }
        }
        if !cut {
            return Picked::NoEdge;
        }
        Picked::Added {
            joined: self.join(m),
        }
    }

    /// A pick on the existing vertex `k`: joined to the previous pick when they share a
    /// face. `false`: nothing joined (and `k` is where the next pick is joined to).
    pub fn at_vertex(&mut self, k: u32) -> bool {
        self.join(k)
    }

    /// Whether a previous pick exists.
    pub fn has_last(&self) -> bool {
        self.last.is_some()
    }

    fn join(&mut self, m: u32) -> bool {
        let prev = self.last.replace(m);
        let Some(l) = prev.filter(|&l| l != m) else {
            return false;
        };
        for k in 0..self.polygons.len() {
            let p = &self.polygons[k];
            let n = p.len();
            let (Some(i), Some(j)) = (
                p.iter().position(|&v| v == l),
                p.iter().position(|&v| v == m),
            ) else {
                continue;
            };
            let (i, j) = (i.min(j), i.max(j));
            if j - i == 1 || (i == 0 && j == n - 1) {
                continue;
            }
            let one: Vec<u32> = p[i..=j].to_vec();
            let two: Vec<u32> = p[j..].iter().chain(&p[..=i]).copied().collect();
            self.polygons[k] = one;
            self.polygons.push(two);
            return true;
        }
        false
    }

    /// The faces to store: triangles and quads as they are, longer faces as a fan.
    pub fn faces(&self) -> Vec<Face> {
        let mut out = Vec::new();
        for p in &self.polygons {
            match p[..] {
                [a, b, c] => out.push([a, b, c, c]),
                [a, b, c, d] => out.push([a, b, c, d]),
                _ => {
                    let n = p.len();
                    let top = (0..n).max_by_key(|&i| p[i]).unwrap_or(0);
                    let r: Vec<u32> = (0..n).map(|k| p[(top + k) % n]).collect();
                    for k in 1..n - 1 {
                        out.push([r[0], r[k], r[k + 1], r[k + 1]]);
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_points_on_opposite_sides_of_a_quad_leave_two_quads() {
        let mut c = Chain::new(&[[0, 1, 2, 3]]);
        assert_eq!(c.add_on_edge(0, 1, 4), Picked::Added { joined: false });
        // One point alone: the quad is a fan of three triangles from it.
        assert_eq!(c.faces(), [[4, 1, 2, 2], [4, 2, 3, 3], [4, 3, 0, 0]]);
        assert_eq!(c.add_on_edge(3, 2, 5), Picked::Added { joined: true });
        assert_eq!(c.faces(), [[4, 1, 2, 5], [5, 3, 0, 4]]);
    }

    #[test]
    fn a_welded_edge_is_split_in_both_faces_and_a_chain_crosses_them() {
        // Two quads side by side, sharing 1-2.
        let mut c = Chain::new(&[[0, 1, 2, 3], [1, 4, 5, 2]]);
        assert_eq!(c.add_on_edge(0, 1, 6), Picked::Added { joined: false });
        assert_eq!(c.add_on_edge(2, 1, 7), Picked::Added { joined: true });
        assert_eq!(c.add_on_edge(4, 5, 8), Picked::Added { joined: true });
        let f = c.faces();
        // The right quad is cut in two by 7-8; the left one by 6-7 (a triangle and a
        // pentagon, stored as a fan of three).
        assert_eq!(f.len(), 6, "{f:?}");
        assert!(
            f.contains(&[8, 5, 2, 7]) && f.contains(&[7, 1, 4, 8]),
            "{f:?}"
        );
        assert!(f.contains(&[6, 1, 7, 7]), "{f:?}");
        assert_eq!(c.add_on_edge(0, 9, 10), Picked::NoEdge);
    }

    #[test]
    fn a_vertex_pick_joins_and_the_same_side_does_not_split() {
        let mut c = Chain::new(&[[0, 1, 2, 3]]);
        assert!(!c.at_vertex(0));
        assert_eq!(c.add_on_edge(1, 2, 4), Picked::Added { joined: true });
        assert_eq!(c.faces(), [[0, 1, 4, 4], [4, 2, 3, 0]]);
        // On the same side as the previous point: nothing to split.
        assert_eq!(c.add_on_edge(4, 2, 5), Picked::Added { joined: false });
    }
}
