// SPDX-License-Identifier: GPL-3.0-or-later
//! WeldVertices (#1652): mesh vertices within a tolerance of one another become one, at
//! their average position; faces that collapse are removed.
//!
//! Vertices closer than the tolerance are linked, and linked vertices are one (a chain
//! of close vertices welds together, OURS). A quad with two adjacent corners welded
//! becomes a triangle; a face left with fewer than three corners is removed.
use std::collections::HashMap;

pub type P3 = [f64; 3];
pub type Face = [u32; 4];

/// What [`weld`] made.
#[derive(Clone, Debug, PartialEq)]
pub struct Welded {
    pub vertices: Vec<P3>,
    pub faces: Vec<Face>,
    /// Vertices that went into another (input count minus output count).
    pub merged: usize,
    /// Faces removed because they collapsed.
    pub removed: usize,
}

fn root(up: &mut [usize], mut i: usize) -> usize {
    while up[i] != i {
        up[i] = up[up[i]];
        i = up[i];
    }
    i
}

/// The groups of vertices linked within `tol` (only those `takes` chooses may link; a
/// chain of close vertices is one group), each group in vertex order and the groups in
/// order of first appearance. Vertices nobody links to are groups of one.
fn linked_groups(vertices: &[P3], tol: f64, takes: impl Fn(usize) -> bool) -> Vec<Vec<usize>> {
    let n = vertices.len();
    let mut up: Vec<usize> = (0..n).collect();
    let size = tol.max(f64::MIN_POSITIVE);
    let cell = |p: &P3| p.map(|x| (x / size).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for (i, p) in vertices.iter().enumerate() {
        if takes(i) {
            grid.entry(cell(p)).or_default().push(i);
        }
    }
    for (i, p) in vertices.iter().enumerate() {
        if !takes(i) {
            continue;
        }
        let c = cell(p);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let Some(list) = grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]) else {
                        continue;
                    };
                    for &j in list {
                        if j <= i {
                            continue;
                        }
                        let q = vertices[j];
                        let d2: f64 = (0..3).map(|k| (p[k] - q[k]) * (p[k] - q[k])).sum();
                        if d2 <= tol * tol {
                            let (a, b) = (root(&mut up, i), root(&mut up, j));
                            if a != b {
                                up[a.max(b)] = a.min(b);
                            }
                        }
                    }
                }
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut at: HashMap<usize, usize> = HashMap::new();
    for i in 0..n {
        let r = root(&mut up, i);
        match at.get(&r) {
            Some(&k) => groups[k].push(i),
            None => {
                at.insert(r, groups.len());
                groups.push(vec![i]);
            }
        }
    }
    groups
}

/// The clusters of at least two vertices linked within `tol` among those `only` marks,
/// each cluster in vertex order, the clusters in order of first appearance. None of the
/// clusters when `tol` is not finite and positive.
pub fn clusters_within(vertices: &[P3], tol: f64, only: &[bool]) -> Vec<Vec<usize>> {
    if !tol.is_finite() || tol <= 0.0 {
        return Vec::new();
    }
    linked_groups(vertices, tol, |i| only.get(i).copied().unwrap_or(false))
        .into_iter()
        .filter(|g| g.len() > 1)
        .collect()
}

/// Welds the vertices of `(vertices, faces)` within `tol`. Only vertices with `only[i]`
/// true take part when `only` is given. `None` when nothing is welded.
pub fn weld(vertices: &[P3], faces: &[Face], tol: f64, only: Option<&[bool]>) -> Option<Welded> {
    let n = vertices.len();
    let takes = |i: usize| only.is_none_or(|o| o.get(i).copied().unwrap_or(false));
    let groups = linked_groups(vertices, tol, takes);
    if groups.iter().all(|g| g.len() == 1) {
        return None;
    }
    // New numbers in order of first appearance; positions are averages.
    let mut new_of = vec![0u32; n];
    let mut out_v: Vec<P3> = Vec::with_capacity(groups.len());
    for (k, g) in groups.iter().enumerate() {
        let mut s = [0.0; 3];
        for &i in g {
            new_of[i] = k as u32;
            s = [
                s[0] + vertices[i][0],
                s[1] + vertices[i][1],
                s[2] + vertices[i][2],
            ];
        }
        let c = g.len() as f64;
        out_v.push(s.map(|x| x / c));
    }
    let mut out_f = Vec::new();
    let mut removed = 0;
    for f in faces {
        let c: &[u32] = if f[2] == f[3] { &f[..3] } else { &f[..] };
        let mut m: Vec<u32> = Vec::new();
        for &i in c {
            let k = new_of[i as usize];
            if m.last() != Some(&k) {
                m.push(k);
            }
        }
        while m.len() > 1 && m.first() == m.last() {
            m.pop();
        }
        let distinct = {
            let mut s = m.clone();
            s.sort_unstable();
            s.dedup();
            s.len() == m.len()
        };
        match (m.len(), distinct) {
            (3, true) => out_f.push([m[0], m[1], m[2], m[2]]),
            (4, true) => out_f.push([m[0], m[1], m[2], m[3]]),
            _ => removed += 1,
        }
    }
    // Drop vertices no face uses any more? They stay: a weld moves no face off a vertex
    // that a face still used; unused ones only arise from removed faces.
    Some(Welded {
        merged: n - out_v.len(),
        vertices: out_v,
        faces: out_f,
        removed,
    })
}

/// What [`stitch`] made.
#[derive(Clone, Debug, PartialEq)]
pub struct Stitched {
    pub vertices: Vec<P3>,
    pub faces: Vec<Face>,
    /// Vertices that went into another (input count minus output count).
    pub merged: usize,
    /// Faces removed because they collapsed.
    pub removed: usize,
    /// The input vertex clusters that merged, each in vertex order.
    pub clusters: Vec<Vec<usize>>,
    /// Naked edges left in the result.
    pub naked_edges: usize,
}

/// Stitch (#1746): welds only the naked vertices of `(vertices, faces)` — the endpoints
/// of edges one face uses — within `tol`, at their average positions, so small gaps along
/// open edges close while interior vertices stay put. `None` when no naked vertices lie
/// within `tol` of one another (or `tol` is not finite and positive).
pub fn stitch(vertices: &[P3], faces: &[Face], tol: f64) -> Option<Stitched> {
    let mut only = vec![false; vertices.len()];
    for e in crate::mesh_edit::naked_edges(faces) {
        for &k in &e {
            if let Some(m) = only.get_mut(k as usize) {
                *m = true;
            }
        }
    }
    let clusters = clusters_within(vertices, tol, &only);
    let w = weld(vertices, faces, tol, Some(&only))?;
    let naked_edges = crate::mesh_edit::naked_edges(&w.faces).len();
    Some(Stitched {
        vertices: w.vertices,
        faces: w.faces,
        merged: w.merged,
        removed: w.removed,
        clusters,
        naked_edges,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh_boolean::closed_problem;

    /// A unit box with 4 vertices of its own per face (24 vertices).
    fn unwelded_box() -> (Vec<P3>, Vec<Face>) {
        let c = |i: u32| -> P3 { [(i & 1) as f64, ((i >> 1) & 1) as f64, ((i >> 2) & 1) as f64] };
        let quads = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        let mut v = Vec::new();
        let mut f = Vec::new();
        for q in quads {
            let at = v.len() as u32;
            v.extend(q.iter().map(|&i| c(i)));
            f.push([at, at + 1, at + 2, at + 3]);
        }
        (v, f)
    }

    #[test]
    fn an_unwelded_box_welds_to_eight_closed() {
        let (v, f) = unwelded_box();
        assert_eq!(v.len(), 24);
        let w = weld(&v, &f, 0.001, None).unwrap();
        assert_eq!((w.vertices.len(), w.merged, w.removed), (8, 16, 0));
        assert_eq!(closed_problem(&w.vertices, &w.faces), None);
        // Every corner of a closed welded box is shared by three faces.
        let mut uses = vec![0; 8];
        for f in &w.faces {
            for &i in f {
                uses[i as usize] += 1;
            }
        }
        assert_eq!(uses, vec![3; 8]);
    }

    #[test]
    fn a_tolerance_below_the_gap_welds_nothing() {
        let v = vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.01]];
        let f = vec![[0, 1, 2, 2], [3, 2, 1, 1]];
        assert_eq!(weld(&v, &f, 0.001, None), None);
        let w = weld(&v, &f, 0.02, None).unwrap();
        assert_eq!(w.vertices[0], [0.0, 0.0, 0.005], "the average");
        assert_eq!(w.merged, 1);
    }

    #[test]
    fn only_the_chosen_vertices_weld_and_collapsed_faces_go() {
        let (v, f) = unwelded_box();
        let mut only = vec![false; 24];
        only[0] = true;
        only[8] = true; // both at the origin
        let w = weld(&v, &f, 0.001, Some(&only)).unwrap();
        assert_eq!((w.vertices.len(), w.merged), (23, 1));
        // A sliver triangle collapses.
        let v = vec![[0.0; 3], [1.0, 0.0, 0.0], [1.0, 1e-6, 0.0]];
        let w = weld(&v, &[[0, 1, 2, 2]], 0.001, None).unwrap();
        assert_eq!((w.faces.len(), w.removed), (0, 1));
    }

    /// Two quads whose shared edge lies 1e-5 apart (eight vertices, the seam corners
    /// duplicated): stitching at 1e-3 welds both seam pairs to their averages, leaving
    /// the six outer edges naked.
    #[test]
    fn stitch_two_quads_apart_welds_the_seam() {
        let v: Vec<P3> = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.00001, 0.0],
            [0.0, 1.00001, 0.0],
            [0.0, 2.00001, 0.0],
            [1.0, 2.00001, 0.0],
        ];
        let f = vec![[0, 1, 2, 3], [4, 5, 6, 7]];
        let s = stitch(&v, &f, 0.001).unwrap();
        assert_eq!((s.vertices.len(), s.merged, s.removed), (6, 2, 0));
        assert_eq!(s.clusters, vec![vec![2, 4], vec![3, 5]]);
        assert_eq!(s.naked_edges, 6, "only the outer boundary is naked now");
        assert!(
            s.vertices
                .iter()
                .any(|p| (p[0] - 1.0).abs() < 1e-12 && (p[1] - 1.000005).abs() < 1e-12),
            "the seam meets at the average: {:?}",
            s.vertices
        );
        // A tolerance below the gap stitches nothing.
        assert_eq!(stitch(&v, &f, 1e-9), None);
    }

    /// Duplicate vertices that no naked edge touches (two closed tetrahedra sharing a
    /// corner place) are not stitched, however close they lie.
    #[test]
    fn stitch_leaves_manifold_duplicates_alone() {
        let tet = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let mut v: Vec<P3> = tet.to_vec();
        v.extend(tet.iter().copied());
        let f: Vec<Face> = [[0, 1, 2, 2], [0, 3, 1, 1], [0, 2, 3, 3], [1, 3, 2, 2]]
            .into_iter()
            .chain([[4, 5, 6, 6], [4, 7, 5, 5], [4, 6, 7, 7], [5, 7, 6, 6]])
            .collect();
        assert!(
            crate::mesh_edit::naked_edges(&f).is_empty(),
            "both tetrahedra closed"
        );
        assert_eq!(stitch(&v, &f, 0.5), None);
        // WeldVertices would weld the four shared corners; stitch must not.
        let w = weld(&v, &f, 0.5, None).unwrap();
        assert_eq!(w.merged, 4);
    }
}
