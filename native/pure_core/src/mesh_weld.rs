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

/// Welds the vertices of `(vertices, faces)` within `tol`. Only vertices with `only[i]`
/// true take part when `only` is given. `None` when nothing is welded.
pub fn weld(vertices: &[P3], faces: &[Face], tol: f64, only: Option<&[bool]>) -> Option<Welded> {
    let n = vertices.len();
    let takes = |i: usize| only.is_none_or(|o| o.get(i).copied().unwrap_or(false));
    let mut up: Vec<usize> = (0..n).collect();
    let size = tol.max(f64::MIN_POSITIVE);
    let cell = |p: &P3| p.map(|x| (x / size).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for (i, p) in vertices.iter().enumerate() {
        if takes(i) {
            grid.entry(cell(p)).or_default().push(i);
        }
    }
    let mut linked = false;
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
                                linked = true;
                            }
                        }
                    }
                }
            }
        }
    }
    if !linked {
        return None;
    }
    // New numbers in order of first appearance; positions are averages.
    let mut number = vec![u32::MAX; n];
    let mut sums: Vec<(P3, f64)> = Vec::new();
    let mut new_of = vec![0u32; n];
    for i in 0..n {
        let r = root(&mut up, i);
        if number[r] == u32::MAX {
            number[r] = sums.len() as u32;
            sums.push(([0.0; 3], 0.0));
        }
        let k = number[r];
        new_of[i] = k;
        let s = &mut sums[k as usize];
        s.0 = [
            s.0[0] + vertices[i][0],
            s.0[1] + vertices[i][1],
            s.0[2] + vertices[i][2],
        ];
        s.1 += 1.0;
    }
    let out_v: Vec<P3> = sums.iter().map(|(s, c)| s.map(|x| x / c)).collect();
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
}
