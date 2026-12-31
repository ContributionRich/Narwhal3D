// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshSelfIntersect (#1680): the polylines where a triangle mesh passes through itself.
//!
//! Every pair of triangles that shares no edge is intersected directly: each triangle is
//! cut by the other's plane, and the two cut segments (both on the line where the planes
//! meet) overlap in the intersection segment. The segments are then chained end to end
//! into polylines; a closed loop repeats its first point at the end.
//!
//! OURS: triangles lying in one plane (coplanar overlaps) and pairs that only touch at a
//! point give no segment; pairs sharing an edge are neighbours, not intersections.
use crate::mesh_path::{cross, dist, dot, Tri, P3};

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// The points where the triangle `t` (signed distances `s` to a plane) meets the plane.
fn plane_cut(t: &[P3; 3], s: [f64; 3], eps: f64) -> Vec<P3> {
    let mut out: Vec<P3> = Vec::new();
    for i in 0..3 {
        let j = (i + 1) % 3;
        if s[i].abs() <= eps {
            out.push(t[i]);
        } else if s[j].abs() > eps && (s[i] > 0.0) != (s[j] > 0.0) {
            let f = s[i] / (s[i] - s[j]);
            out.push([0, 1, 2].map(|k| t[i][k] + (t[j][k] - t[i][k]) * f));
        }
    }
    out
}

/// The intersection segment of two triangles, if it has length.
pub fn tri_tri(a: &[P3; 3], b: &[P3; 3], eps: f64) -> Option<[P3; 2]> {
    let na = cross(sub(a[1], a[0]), sub(a[2], a[0]));
    let nb = cross(sub(b[1], b[0]), sub(b[2], b[0]));
    let (la, lb) = (dot(na, na).sqrt(), dot(nb, nb).sqrt());
    if !(la > 0.0 && lb > 0.0) {
        return None;
    }
    let (na, nb) = (na.map(|x| x / la), nb.map(|x| x / lb));
    let sb = b.map(|p| dot(na, sub(p, a[0])));
    let sa = a.map(|p| dot(nb, sub(p, b[0])));
    let side = |s: [f64; 3]| s.iter().all(|x| *x > eps) || s.iter().all(|x| *x < -eps);
    if side(sb) || side(sa) {
        return None;
    }
    let d = cross(na, nb);
    if dot(d, d).sqrt() <= 1e-12 {
        return None; // coplanar (OURS: not reported)
    }
    let ca = plane_cut(a, sa, eps);
    let cb = plane_cut(b, sb, eps);
    let range = |c: &[P3]| {
        c.iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY, c[0], c[0]), |m, p| {
                let t = dot(d, *p);
                (
                    m.0.min(t),
                    m.1.max(t),
                    if t < m.0 { *p } else { m.2 },
                    if t > m.1 { *p } else { m.3 },
                )
            })
    };
    if ca.len() < 2 || cb.len() < 2 {
        return None;
    }
    let (a0, a1, pa0, pa1) = range(&ca);
    let (b0, b1, pb0, pb1) = range(&cb);
    let (lo, plo) = if a0 >= b0 { (a0, pa0) } else { (b0, pb0) };
    let (hi, phi) = if a1 <= b1 { (a1, pa1) } else { (b1, pb1) };
    (hi > lo && dist(plo, phi) > eps).then_some([plo, phi])
}

/// The self-intersection polylines of mesh (`v`, `tris`).
pub fn self_intersections(v: &[P3], tris: &[Tri]) -> Vec<Vec<P3>> {
    let size = v
        .iter()
        .fold(0.0f64, |m, p| {
            m.max(p[0].abs()).max(p[1].abs()).max(p[2].abs())
        })
        .max(1.0);
    let eps = 1e-10 * size;
    let pts: Vec<[P3; 3]> = tris
        .iter()
        .filter_map(|t| {
            Some([
                *v.get(t[0] as usize)?,
                *v.get(t[1] as usize)?,
                *v.get(t[2] as usize)?,
            ])
        })
        .collect();
    let tri_ix: Vec<&Tri> = tris
        .iter()
        .filter(|t| t.iter().all(|&i| (i as usize) < v.len()))
        .collect();
    // Sweep on x: pairs whose x ranges overlap.
    let bounds: Vec<(P3, P3)> = pts
        .iter()
        .map(|t| {
            let lo = [0, 1, 2].map(|k| t[0][k].min(t[1][k]).min(t[2][k]) - eps);
            let hi = [0, 1, 2].map(|k| t[0][k].max(t[1][k]).max(t[2][k]) + eps);
            (lo, hi)
        })
        .collect();
    let mut order: Vec<usize> = (0..pts.len()).collect();
    order.sort_by(|&i, &j| bounds[i].0[0].total_cmp(&bounds[j].0[0]));
    let mut segs: Vec<[P3; 2]> = Vec::new();
    for (n, &i) in order.iter().enumerate() {
        for &j in &order[n + 1..] {
            if bounds[j].0[0] > bounds[i].1[0] {
                break;
            }
            if (1..3).any(|k| bounds[j].0[k] > bounds[i].1[k] || bounds[i].0[k] > bounds[j].1[k]) {
                continue;
            }
            let shared = tri_ix[i]
                .iter()
                .filter(|x| tri_ix[j].contains(x) || pts[j].contains(&v[**x as usize]))
                .count();
            if shared >= 2 {
                continue;
            }
            if let Some(s) = tri_tri(&pts[i], &pts[j], eps) {
                segs.push(s);
            }
        }
    }
    chain(segs, eps * 100.0)
}

/// Chains segments that share end points (within `tol`) into polylines.
pub fn chain(segs: Vec<[P3; 2]>, tol: f64) -> Vec<Vec<P3>> {
    let mut nodes: Vec<P3> = Vec::new();
    let mut node = |p: P3| -> usize {
        match nodes.iter().position(|q| dist(*q, p) <= tol) {
            Some(k) => k,
            None => {
                nodes.push(p);
                nodes.len() - 1
            }
        }
    };
    let mut edges: Vec<[usize; 2]> = Vec::new();
    for s in &segs {
        let e = [node(s[0]), node(s[1])];
        if e[0] != e[1] && !edges.iter().any(|f| *f == e || *f == [e[1], e[0]]) {
            edges.push(e);
        }
    }
    let mut at: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (k, e) in edges.iter().enumerate() {
        at[e[0]].push(k);
        at[e[1]].push(k);
    }
    let mut used = vec![false; edges.len()];
    let mut out = Vec::new();
    // Open chains start at nodes not of degree 2, then the remaining closed loops.
    let starts: Vec<usize> = (0..nodes.len())
        .filter(|&n| at[n].len() != 2)
        .chain(0..nodes.len())
        .collect();
    for s in starts {
        while let Some(&first) = at[s].iter().find(|&&k| !used[k]) {
            let mut line = vec![nodes[s]];
            let (mut cur, mut k) = (s, first);
            loop {
                used[k] = true;
                cur = if edges[k][0] == cur {
                    edges[k][1]
                } else {
                    edges[k][0]
                };
                line.push(nodes[cur]);
                if at[cur].len() != 2 {
                    break;
                }
                match at[cur].iter().find(|&&e| !used[e]) {
                    Some(&e) => k = e,
                    None => break,
                }
            }
            out.push(line);
        }
    }
    out
}
