// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshSplit (#1654): a triangle mesh cut along its intersection with cutting meshes, each
//! connected piece its own mesh.
//!
//! Every triangle a cutter triangle crosses is split along the cutter's plane where the
//! cut runs inside that cutter triangle, so the pieces partition the original triangles
//! exactly: their areas sum to the original's (to rounding). Two triangles stay in one
//! piece when they share an edge that does not lie on a cutter. A point where a cut ends
//! on a mesh edge is computed from that edge's ends in one order, so the triangles on both
//! sides of the edge get the same point.
//!
//! OURS: a cutter that only nicks the mesh without separating it changes nothing (one piece
//! is no split); faces come out as triangles.
use crate::mesh_path::{closest_on_triangle, cross, dist, dot, key, Tri, P3};
use std::collections::HashMap;

/// One piece of a split mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub vertices: Vec<P3>,
    pub triangles: Vec<Tri>,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

struct Cutter {
    p: [P3; 3],
    n: P3,
}

#[derive(Clone, Copy)]
struct Sub {
    p: [P3; 3],
    orig: usize,
}

/// The point where the plane (signed distances `sa`, `sb`) crosses `a`-`b`, computed
/// from the ends in coordinate order so it is the same for both triangles of an edge.
fn cut_point(a: P3, sa: f64, b: P3, sb: f64) -> P3 {
    let ((a, sa), (b, sb)) = if key(a) <= key(b) {
        ((a, sa), (b, sb))
    } else {
        ((b, sb), (a, sa))
    };
    let t = sa / (sa - sb);
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

/// The length of chord `c0`-`c1` (in the cutter's plane) inside the cutter triangle.
fn inside_length(c: &Cutter, c0: P3, c1: P3) -> f64 {
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    let d = sub(c1, c0);
    for k in 0..3 {
        let (e0, e1) = (c.p[k], c.p[(k + 1) % 3]);
        let inward = cross(c.n, sub(e1, e0));
        let s0 = dot(inward, sub(c0, e0));
        let sd = dot(inward, d);
        if sd.abs() < 1e-300 {
            if s0 < 0.0 {
                return 0.0;
            }
            continue;
        }
        let t = -s0 / sd;
        if sd > 0.0 {
            lo = lo.max(t);
        } else {
            hi = hi.min(t);
        }
    }
    (hi - lo).max(0.0) * dot(d, d).sqrt()
}

/// `s` cut by the plane of `c`, or None when the plane does not cross it inside `c`.
fn split_one(s: &Sub, c: &Cutter, eps: f64) -> Option<Vec<Sub>> {
    let raw = s.p.map(|p| dot(c.n, sub(p, c.p[0])));
    let sd = raw.map(|x| if x.abs() <= eps { 0.0 } else { x });
    let pos = sd.iter().filter(|x| **x > 0.0).count();
    let neg = sd.iter().filter(|x| **x < 0.0).count();
    if pos == 0 || neg == 0 {
        return None;
    }
    let mk = |p: [P3; 3]| Sub { p, orig: s.orig };
    // Rotate so corner 0 is the one alone on its side (or the one on the plane).
    let zero = sd.iter().position(|x| *x == 0.0);
    let r = match zero {
        Some(z) => z,
        None => (0..3)
            .find(|&i| {
                (sd[i] > 0.0) != (sd[(i + 1) % 3] > 0.0) && (sd[i] > 0.0) != (sd[(i + 2) % 3] > 0.0)
            })
            .expect("one corner alone"),
    };
    let p = [s.p[r], s.p[(r + 1) % 3], s.p[(r + 2) % 3]];
    let d = [sd[r], sd[(r + 1) % 3], sd[(r + 2) % 3]];
    if zero.is_some() {
        let m = cut_point(p[1], d[1], p[2], d[2]);
        if inside_length(c, p[0], m) <= eps {
            return None;
        }
        return Some(vec![mk([p[0], p[1], m]), mk([p[0], m, p[2]])]);
    }
    let m1 = cut_point(p[0], d[0], p[1], d[1]);
    let m2 = cut_point(p[0], d[0], p[2], d[2]);
    if inside_length(c, m1, m2) <= eps {
        return None;
    }
    Some(vec![
        mk([p[0], m1, m2]),
        mk([m1, p[1], p[2]]),
        mk([m1, p[2], m2]),
    ])
}

/// Whether segment `a`-`b` lies on the cutters (sampled at its ends, middle and quarters).
fn on_cutters(cutters: &[Cutter], a: P3, b: P3, eps: f64) -> bool {
    [0.0, 0.25, 0.5, 0.75, 1.0].iter().all(|t| {
        let q = [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t);
        cutters
            .iter()
            .any(|c| dist(closest_on_triangle(q, c.p[0], c.p[1], c.p[2]), q) <= eps)
    })
}

/// Whether edges `a` and `b` overlap along a stretch longer than `eps`.
fn overlap(a: [P3; 2], b: [P3; 2], eps: f64) -> bool {
    let d = sub(a[1], a[0]);
    let l = dot(d, d).sqrt();
    if l <= eps {
        return false;
    }
    let off = |p: P3| {
        let e = sub(p, a[0]);
        dot(cross(d, e), cross(d, e)).sqrt() / l
    };
    if off(b[0]) > eps || off(b[1]) > eps {
        return false;
    }
    let t = |p: P3| dot(d, sub(p, a[0])) / l;
    let (t0, t1) = (t(b[0]).min(t(b[1])), t(b[0]).max(t(b[1])));
    t1.min(l) - t0.max(0.0) > eps
}

fn find(parent: &mut [usize], i: usize) -> usize {
    let mut r = i;
    while parent[r] != r {
        r = parent[r];
    }
    let mut i = i;
    while parent[i] != r {
        let n = parent[i];
        parent[i] = r;
        i = n;
    }
    r
}

/// A polyline cutter projected along `dir`: the exact planar wall swept by each segment
/// through `half` either side of the polyline (two triangles a segment), so a mesh within
/// that reach is cut exactly along the polyline's projection. None: `dir` has no length,
/// or a segment runs along it (its wall has no width).
pub fn curtain(points: &[P3], dir: P3, half: f64) -> Option<(Vec<P3>, Vec<Tri>)> {
    let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if len.is_nan() || len <= 0.0 || points.len() < 2 {
        return None;
    }
    let d = [
        dir[0] / len * half,
        dir[1] / len * half,
        dir[2] / len * half,
    ];
    let mut v = Vec::with_capacity(2 * points.len());
    for p in points {
        v.push([p[0] - d[0], p[1] - d[1], p[2] - d[2]]);
        v.push([p[0] + d[0], p[1] + d[1], p[2] + d[2]]);
    }
    let mut t = Vec::with_capacity(2 * points.len());
    for (i, w) in points.windows(2).enumerate() {
        let e = [w[1][0] - w[0][0], w[1][1] - w[0][1], w[1][2] - w[0][2]];
        let c = [
            e[1] * d[2] - e[2] * d[1],
            e[2] * d[0] - e[0] * d[2],
            e[0] * d[1] - e[1] * d[0],
        ];
        let el = (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt();
        if (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt() <= 1e-12 * el * half {
            return None;
        }
        let k = 2 * i as u32;
        t.push([k, k + 2, k + 3]);
        t.push([k, k + 3, k + 1]);
    }
    Some((v, t))
}

/// The pieces of mesh (`v`, `tris`) cut by the cutter meshes, or None when they do not
/// separate it (the cutters miss, or only nick it).
pub fn split(v: &[P3], tris: &[Tri], cutters: &[(Vec<P3>, Vec<Tri>)]) -> Option<Vec<Piece>> {
    let size = v
        .iter()
        .chain(cutters.iter().flat_map(|c| c.0.iter()))
        .fold(0.0f64, |m, p| {
            m.max(p[0].abs()).max(p[1].abs()).max(p[2].abs())
        })
        .max(1.0);
    let eps = 1e-10 * size;
    let cs: Vec<Cutter> = cutters
        .iter()
        .flat_map(|(cv, ct)| {
            ct.iter().filter_map(move |t| {
                let p = [
                    *cv.get(t[0] as usize)?,
                    *cv.get(t[1] as usize)?,
                    *cv.get(t[2] as usize)?,
                ];
                let n = cross(sub(p[1], p[0]), sub(p[2], p[0]));
                let l = dot(n, n).sqrt();
                (l > 0.0).then(|| Cutter {
                    p,
                    n: n.map(|x| x / l),
                })
            })
        })
        .collect();
    let mut subs: Vec<Sub> = tris
        .iter()
        .enumerate()
        .filter_map(|(k, t)| {
            Some(Sub {
                p: [
                    *v.get(t[0] as usize)?,
                    *v.get(t[1] as usize)?,
                    *v.get(t[2] as usize)?,
                ],
                orig: k,
            })
        })
        .collect();
    for c in &cs {
        let mut next = Vec::with_capacity(subs.len());
        for s in &subs {
            match split_one(s, c, eps) {
                Some(parts) => next.extend(parts),
                None => next.push(*s),
            }
        }
        subs = next;
    }
    let cut: Vec<[bool; 3]> = subs
        .iter()
        .map(|s| [0, 1, 2].map(|e| on_cutters(&cs, s.p[e], s.p[(e + 1) % 3], eps)))
        .collect();
    // Original triangles sharing a corner are the candidates for adjacency.
    let mut by_corner: HashMap<[u64; 3], Vec<usize>> = HashMap::new();
    for (k, t) in tris.iter().enumerate() {
        for &i in t {
            if let Some(p) = v.get(i as usize) {
                by_corner.entry(key(*p)).or_default().push(k);
            }
        }
    }
    let mut of_orig: Vec<Vec<usize>> = vec![Vec::new(); tris.len()];
    for (i, s) in subs.iter().enumerate() {
        of_orig[s.orig].push(i);
    }
    let mut parent: Vec<usize> = (0..subs.len()).collect();
    for (o, t) in tris.iter().enumerate() {
        let mut near: Vec<usize> = t
            .iter()
            .filter_map(|&i| v.get(i as usize))
            .flat_map(|p| by_corner.get(&key(*p)).cloned().unwrap_or_default())
            .filter(|&k| k >= o)
            .collect();
        near.sort_unstable();
        near.dedup();
        for &i in &of_orig[o] {
            for &k in &near {
                for &j in &of_orig[k] {
                    if j <= i {
                        continue;
                    }
                    let joined = (0..3).any(|e| {
                        (0..3).any(|f| {
                            !cut[i][e]
                                && !cut[j][f]
                                && overlap(
                                    [subs[i].p[e], subs[i].p[(e + 1) % 3]],
                                    [subs[j].p[f], subs[j].p[(f + 1) % 3]],
                                    eps,
                                )
                        })
                    });
                    if joined {
                        let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                        parent[a.max(b)] = a.min(b);
                    }
                }
            }
        }
    }
    let mut group: HashMap<usize, usize> = HashMap::new();
    let mut pieces: Vec<(Piece, HashMap<[u64; 3], u32>)> = Vec::new();
    for (i, s) in subs.iter().enumerate() {
        let root = find(&mut parent, i);
        let g = *group.entry(root).or_insert_with(|| {
            pieces.push((
                Piece {
                    vertices: Vec::new(),
                    triangles: Vec::new(),
                },
                HashMap::new(),
            ));
            pieces.len() - 1
        });
        let (piece, at) = &mut pieces[g];
        let tri = s.p.map(|p| {
            *at.entry(key(p)).or_insert_with(|| {
                piece.vertices.push(p);
                piece.vertices.len() as u32 - 1
            })
        });
        piece.triangles.push(tri);
    }
    (pieces.len() > 1).then(|| pieces.into_iter().map(|p| p.0).collect())
}

/// The area of a triangle mesh.
pub fn area(v: &[P3], tris: &[Tri]) -> f64 {
    tris.iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| v[i as usize]);
            let n = cross(sub(b, a), sub(c, a));
            dot(n, n).sqrt() / 2.0
        })
        .sum()
}

/// SplitMeshWithCurve (#1678): the pieces of mesh (`v`, `tris`) cut by the polyline `pts`
/// projected along `dir`, or None when the projected polyline does not separate it.
///
/// The cutter is the ribbon the polyline sweeps along `dir`, far past the mesh both ways:
/// one plane per polyline segment holding the segment and `dir`, so every cut point lies
/// on the projected polyline (to rounding) and nothing else is re-meshed. Only polylines
/// are taken: a curved cutter would be approximated, so the caller refuses it by name.
pub fn split_with_polyline(v: &[P3], tris: &[Tri], pts: &[P3], dir: P3) -> Option<Vec<Piece>> {
    let l = dot(dir, dir).sqrt();
    if pts.len() < 2 || l.is_nan() || l <= 0.0 {
        return None;
    }
    let d = dir.map(|x| x / l);
    let (lo, hi) = v.iter().chain(pts).fold(
        ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]),
        |(lo, hi), p| {
            (
                [lo[0].min(p[0]), lo[1].min(p[1]), lo[2].min(p[2])],
                [hi[0].max(p[0]), hi[1].max(p[1]), hi[2].max(p[2])],
            )
        },
    );
    let reach = 2.0 * dist(lo, hi) + 1.0;
    let mut cv = Vec::with_capacity(2 * pts.len());
    for p in pts {
        cv.push([
            p[0] - reach * d[0],
            p[1] - reach * d[1],
            p[2] - reach * d[2],
        ]);
        cv.push([
            p[0] + reach * d[0],
            p[1] + reach * d[1],
            p[2] + reach * d[2],
        ]);
    }
    let mut ct = Vec::new();
    for k in 0..pts.len() as u32 - 1 {
        let (a, b, c, e) = (2 * k, 2 * k + 1, 2 * k + 2, 2 * k + 3);
        ct.push([a, c, e]);
        ct.push([a, e, b]);
    }
    split(v, tris, &[(cv, ct)])
}
