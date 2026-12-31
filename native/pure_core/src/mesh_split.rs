// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshSplit (#1654): a triangle mesh cut along its intersection with cutting meshes, each
//! connected piece its own mesh. A curve cuts as the [`wall`] it sweeps along the view.
//!
//! Every triangle a cutter triangle crosses is split along the cutter's plane where the
//! cut runs inside that cutter triangle, so the pieces partition the original triangles
//! exactly: their areas sum to the original's (to rounding). Two triangles stay in one
//! piece when they share a stretch of an edge that does not lie on a cutter. A point where a cut ends
//! on a mesh edge is computed from that edge's ends in one order, and points that differ by
//! rounding are made one. A corner that lies on the side of another triangle of its piece
//! divides that triangle too, so a piece is open only along the cut and where the mesh was.
//!
//! OURS: a cutter that only nicks the mesh without separating it changes nothing (one piece
//! is no split); faces come out as triangles.
use crate::mesh_path::{closest_on_triangle, cross, dist, dot, key, Tri, P3};
use crate::nearest::Nurbs;
use std::collections::HashMap;

/// One piece of a split mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub vertices: Vec<P3>,
    pub triangles: Vec<Tri>,
    /// Which triangle of the mesh each of `triangles` is a part of.
    pub sources: Vec<u32>,
}

/// A stretch of the cut: an edge of the pieces that lies on cutter `by`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cut {
    pub ends: [P3; 2],
    pub by: usize,
}

/// A split mesh and where it was cut.
#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    pub pieces: Vec<Piece>,
    pub cuts: Vec<Cut>,
    /// Places nearer than this are one corner.
    pub round: f64,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[derive(Clone, Copy)]
struct Cutter {
    p: [P3; 3],
    n: P3,
    /// Which cutting mesh the triangle is of.
    by: usize,
}

/// The lowest and highest coordinates of some points.
type Span = [P3; 2];

fn span(points: &[P3]) -> Span {
    let mut s = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
    for p in points {
        for (k, x) in p.iter().enumerate() {
            s[0][k] = s[0][k].min(*x);
            s[1][k] = s[1][k].max(*x);
        }
    }
    s
}

fn meet(a: &Span, b: &Span, eps: f64) -> bool {
    (0..3).all(|k| a[0][k] <= b[1][k] + eps && b[0][k] <= a[1][k] + eps)
}

/// The cutter triangles in slabs along one axis, to find those near a triangle of the mesh
/// without trying every one.
struct Slabs {
    spans: Vec<Span>,
    axis: usize,
    low: f64,
    width: f64,
    slabs: Vec<Vec<usize>>,
}

impl Slabs {
    fn new(cutters: &[Cutter]) -> Self {
        let spans: Vec<Span> = cutters.iter().map(|c| span(&c.p)).collect();
        let ends: Vec<P3> = spans.iter().flatten().copied().collect();
        let all = span(&ends);
        // The axis along which the triangles are shortest for the length they cover.
        let crowd = |k: usize| {
            let long: f64 = spans.iter().map(|s| s[1][k] - s[0][k]).sum();
            let cover = all[1][k] - all[0][k];
            if cover > 0.0 {
                long / cover
            } else {
                f64::INFINITY
            }
        };
        let axis = (0..3)
            .min_by(|a, b| crowd(*a).total_cmp(&crowd(*b)))
            .expect("three axes");
        let n = cutters.len().clamp(1, 4096);
        let cover = all[1][axis] - all[0][axis];
        let mut out = Slabs {
            axis,
            low: all[0][axis],
            width: if cover > 0.0 { cover / n as f64 } else { 1.0 },
            slabs: vec![Vec::new(); n],
            spans: Vec::new(),
        };
        for (i, s) in spans.iter().enumerate() {
            for k in out.range(s, 0.0) {
                out.slabs[k].push(i);
            }
        }
        out.spans = spans;
        out
    }

    fn range(&self, s: &Span, eps: f64) -> std::ops::RangeInclusive<usize> {
        let last = self.slabs.len() - 1;
        // A negative float becomes slab 0.
        let at = |x: f64| (((x - self.low) / self.width) as usize).min(last);
        at(s[0][self.axis] - eps)..=at(s[1][self.axis] + eps)
    }

    /// The cutters whose spans meet `s`, in their order.
    fn near(&self, s: &Span, eps: f64) -> Vec<usize> {
        let mut out: Vec<usize> = self
            .range(s, eps)
            .flat_map(|k| self.slabs[k].iter().copied())
            .filter(|&i| meet(&self.spans[i], s, eps))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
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

/// The stretches of an edge that lie on the cutters, as distances from its start, in
/// order and apart from each other.
struct Cover {
    on: Vec<[f64; 2]>,
    /// The cutting mesh at the middle of an edge that is covered from end to end.
    by: Option<usize>,
}

/// Where segment `a`-`b` lies within `eps` of the plane of `c` and inside `c`.
fn stretch(c: &Cutter, a: P3, b: P3, long: f64, eps: f64) -> Option<[f64; 2]> {
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    // Keeps the part where a value that goes evenly from `x` to `y` is not negative.
    let mut keep = |x: f64, y: f64| {
        if x < 0.0 && y < 0.0 {
            hi = -1.0;
        } else if x < 0.0 {
            lo = lo.max(x / (x - y));
        } else if y < 0.0 {
            hi = hi.min(x / (x - y));
        }
    };
    let off = [a, b].map(|p| dot(c.n, sub(p, c.p[0])));
    keep(eps - off[0], eps - off[1]);
    keep(eps + off[0], eps + off[1]);
    for k in 0..3 {
        let (e0, e1) = (c.p[k], c.p[(k + 1) % 3]);
        let inward = cross(c.n, sub(e1, e0));
        let slack = eps * dist(e0, e1);
        let [x, y] = [a, b].map(|p| dot(inward, sub(p, e0)) + slack);
        keep(x, y);
    }
    (lo <= hi).then_some([lo * long, hi * long])
}

fn cover(cutters: &[Cutter], a: P3, b: P3, eps: f64) -> Cover {
    let (s, long) = (span(&[a, b]), dist(a, b));
    let mut found: Vec<([f64; 2], usize)> = cutters
        .iter()
        .filter(|c| meet(&span(&c.p), &s, eps))
        .filter_map(|c| Some((stretch(c, a, b, long, eps)?, c.by)))
        .collect();
    found.sort_by(|x, y| x.0[0].total_cmp(&y.0[0]));
    let mut on: Vec<[f64; 2]> = Vec::new();
    for ([lo, hi], _) in &found {
        match on.last_mut() {
            Some(last) if *lo <= last[1] + eps => last[1] = last[1].max(*hi),
            _ => on.push([*lo, *hi]),
        }
    }
    let whole = matches!(on[..], [[lo, hi]] if lo <= eps && hi >= long - eps);
    let middle = 0.5 * long;
    let by = found
        .iter()
        .find(|(at, _)| whole && at[0] <= middle + eps && at[1] >= middle - eps)
        .map(|(_, by)| *by);
    Cover { on, by }
}

/// The stretch that edges `a` and `b` share, as distances from the start of `a`; None when
/// it is not longer than `eps`.
fn shared(a: [P3; 2], b: [P3; 2], eps: f64) -> Option<[f64; 2]> {
    let d = sub(a[1], a[0]);
    let l = dot(d, d).sqrt();
    if l <= eps {
        return None;
    }
    let off = |p: P3| {
        let e = sub(p, a[0]);
        dot(cross(d, e), cross(d, e)).sqrt() / l
    };
    if off(b[0]) > eps || off(b[1]) > eps {
        return None;
    }
    let t = |p: P3| dot(d, sub(p, a[0])) / l;
    let (lo, hi) = (t(b[0]).min(t(b[1])).max(0.0), t(b[0]).max(t(b[1])).min(l));
    (hi - lo > eps).then_some([lo, hi])
}

impl Cover {
    /// Whether more than `eps` of a stretch of the edge is on no cutter.
    fn open(&self, [lo, hi]: [f64; 2], eps: f64) -> bool {
        let mut from = lo;
        for [on, off] in &self.on {
            if on.min(hi) - from > eps {
                return true;
            }
            from = from.max(*off);
        }
        hi - from > eps
    }
}

/// One point for all that lie within `eps` of it.
struct Weld {
    eps: f64,
    cells: HashMap<[i64; 3], Vec<P3>>,
}

impl Weld {
    fn one(&mut self, p: P3) -> P3 {
        let cell = p.map(|x| (x / self.eps).floor() as i64);
        for k in 0..27 {
            let at = [k % 3, k / 3 % 3, k / 9].map(|d| d as i64 - 1);
            let at = [0, 1, 2].map(|i| cell[i].saturating_add(at[i]));
            let near = self.cells.get(&at).into_iter().flatten();
            if let Some(q) = near.copied().find(|q| dist(*q, p) <= self.eps) {
                return q;
            }
        }
        self.cells.entry(cell).or_default().push(p);
        p
    }
}

/// Triangle `p` divided at the points `on` that lie on its sides (side `e` starts at corner
/// `e`), so that each of them is a corner of every triangle it touches.
fn divide(p: [P3; 3], mut on: [Vec<P3>; 3], out: &mut Vec<[P3; 3]>) {
    let Some(e) = (0..3).find(|e| !on[*e].is_empty()) else {
        out.push(p);
        return;
    };
    let (a, b, c) = (p[e], p[(e + 1) % 3], p[(e + 2) % 3]);
    // The one in the middle, so that the parts are not needles more than they must be.
    let mut side = std::mem::take(&mut on[e]);
    side.sort_by(|x, y| dist(*x, a).total_cmp(&dist(*y, a)));
    let half = side.len() / 2;
    let after = side.split_off(half + 1);
    let m = side.pop().expect("a point");
    let (bc, ca) = (
        std::mem::take(&mut on[(e + 1) % 3]),
        std::mem::take(&mut on[(e + 2) % 3]),
    );
    divide([a, m, c], [side, Vec::new(), ca], out);
    divide([m, b, c], [after, bc, Vec::new()], out);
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
    split_and_cuts(v, tris, cutters).map(|s| s.pieces)
}

/// [`split`], with the cuts themselves (to measure how far they are from what was meshed).
pub fn split_and_cuts(v: &[P3], tris: &[Tri], cutters: &[(Vec<P3>, Vec<Tri>)]) -> Option<Split> {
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
        .enumerate()
        .flat_map(|(by, (cv, ct))| {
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
                    by,
                })
            })
        })
        .collect();
    // A corner this near a cutter's plane is taken to be on it. Far less than `eps`: where
    // two chords meet at a small angle the gap this leaves in the cut is many times as long.
    let snap = 1e-3 * eps;
    if cs.is_empty() {
        return None;
    }
    let slabs = Slabs::new(&cs);
    let mut subs: Vec<Sub> = Vec::with_capacity(tris.len());
    let mut cut: Vec<[Cover; 3]> = Vec::with_capacity(tris.len());
    for (orig, t) in tris.iter().enumerate() {
        let [Some(a), Some(b), Some(c)] = t.map(|i| v.get(i as usize).copied()) else {
            continue;
        };
        let near: Vec<Cutter> = slabs
            .near(&span(&[a, b, c]), eps)
            .into_iter()
            .map(|i| cs[i])
            .collect();
        let mut parts = vec![Sub { p: [a, b, c], orig }];
        for c in &near {
            let on = span(&c.p);
            let mut next = Vec::with_capacity(parts.len());
            for s in &parts {
                let split = meet(&on, &span(&s.p), eps).then(|| split_one(s, c, snap));
                match split.flatten() {
                    Some(parts) => next.extend(parts),
                    None => next.push(*s),
                }
            }
            parts = next;
        }
        cut.extend(
            parts
                .iter()
                .map(|s| [0, 1, 2].map(|e| cover(&near, s.p[e], s.p[(e + 1) % 3], eps))),
        );
        subs.extend(parts);
    }
    // Far more than the rounding of a cut point, far less than `eps`.
    let round = 1e-2 * eps;
    let mut weld = Weld {
        eps: round,
        cells: HashMap::new(),
    };
    for p in v {
        weld.one(*p);
    }
    for s in &mut subs {
        s.p = s.p.map(|p| weld.one(p));
    }
    let spans: Vec<Span> = subs.iter().map(|s| span(&s.p)).collect();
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
    let nearby = |t: &Tri| {
        let mut near: Vec<usize> = t
            .iter()
            .filter_map(|&i| v.get(i as usize))
            .flat_map(|p| by_corner.get(&key(*p)).cloned().unwrap_or_default())
            .collect();
        near.sort_unstable();
        near.dedup();
        near
    };
    let side = |s: &Sub, e: usize| [s.p[e], s.p[(e + 1) % 3]];
    for (o, t) in tris.iter().enumerate() {
        let mut near = nearby(t);
        near.retain(|&k| k >= o);
        for &i in &of_orig[o] {
            for &k in &near {
                for &j in &of_orig[k] {
                    if j <= i || !meet(&spans[i], &spans[j], eps) {
                        continue;
                    }
                    let joined = (0..3).any(|e| {
                        (0..3).any(|f| {
                            shared(side(&subs[i], e), side(&subs[j], f), eps)
                                .is_some_and(|at| cut[i][e].open(at, eps))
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
    // Beside the meeting point of two chords at a small angle, a speck can have all its sides
    // on cutters. What is nowhere wider than rounding is no piece: it goes to the piece it
    // shares the longest side with.
    let speck = 100.0 * eps;
    for _ in 0..8 {
        let mut sizes: HashMap<usize, [f64; 2]> = HashMap::new();
        for (i, s) in subs.iter().enumerate() {
            let [a, b, c] = s.p;
            let n = cross(sub(b, a), sub(c, a));
            let long = dist(a, b).max(dist(b, c)).max(dist(c, a));
            let size = sizes.entry(find(&mut parent, i)).or_insert([0.0; 2]);
            size[0] += dot(n, n).sqrt() / 2.0;
            size[1] = size[1].max(long);
        }
        sizes.retain(|_, [area, long]| *area <= speck * *long);
        // The longest side shared with another piece, for each speck.
        let mut beside: Vec<(usize, f64, usize)> = Vec::new();
        for i in 0..subs.len() {
            let own = find(&mut parent, i);
            if !sizes.contains_key(&own) {
                continue;
            }
            for j in (nearby(&tris[subs[i].orig]).iter()).flat_map(|k| &of_orig[*k]) {
                let other = find(&mut parent, *j);
                if other == own || !meet(&spans[i], &spans[*j], eps) {
                    continue;
                }
                for (e, f) in (0..9).map(|k| (k / 3, k % 3)) {
                    if let Some([lo, hi]) = shared(side(&subs[i], e), side(&subs[*j], f), eps) {
                        match beside.iter_mut().find(|b| b.0 == own) {
                            Some(b) if b.1 >= hi - lo => {}
                            Some(b) => *b = (own, hi - lo, other),
                            None => beside.push((own, hi - lo, other)),
                        }
                    }
                }
            }
        }
        if beside.is_empty() {
            break;
        }
        for (own, _, other) in beside {
            let (a, b) = (find(&mut parent, own), find(&mut parent, other));
            parent[a.max(b)] = a.min(b);
        }
    }
    let roots: Vec<usize> = (0..subs.len()).map(|i| find(&mut parent, i)).collect();
    if roots.iter().all(|r| *r == roots[0]) {
        return None;
    }
    let mut group: HashMap<usize, usize> = HashMap::new();
    let mut pieces: Vec<(Piece, HashMap<[u64; 3], u32>)> = Vec::new();
    let mut around: (usize, Vec<usize>) = (usize::MAX, Vec::new());
    for (i, s) in subs.iter().enumerate() {
        if around.0 != s.orig {
            around = (s.orig, nearby(&tris[s.orig]));
        }
        // The corners of its piece that lie on its sides.
        let mut on = [Vec::new(), Vec::new(), Vec::new()];
        for &j in around.1.iter().flat_map(|k| &of_orig[*k]) {
            if roots[j] != roots[i] || !meet(&spans[i], &spans[j], eps) {
                continue;
            }
            for q in subs[j].p {
                if s.p.contains(&q) {
                    continue;
                }
                for (e, on) in on.iter_mut().enumerate() {
                    let (a, b) = (s.p[e], s.p[(e + 1) % 3]);
                    if dist(closest_on_triangle(q, a, b, b), q) <= round && !on.contains(&q) {
                        on.push(q);
                    }
                }
            }
        }
        let g = *group.entry(roots[i]).or_insert_with(|| {
            pieces.push((
                Piece {
                    vertices: Vec::new(),
                    triangles: Vec::new(),
                    sources: Vec::new(),
                },
                HashMap::new(),
            ));
            pieces.len() - 1
        });
        let (piece, at) = &mut pieces[g];
        let mut parts = Vec::new();
        divide(s.p, on, &mut parts);
        for part in parts {
            let tri = part.map(|p| {
                *at.entry(key(p)).or_insert_with(|| {
                    piece.vertices.push(p);
                    piece.vertices.len() as u32 - 1
                })
            });
            piece.triangles.push(tri);
            piece.sources.push(s.orig as u32);
        }
    }
    // Each stretch once: the triangles on both sides of it have it.
    let mut seen = std::collections::HashSet::new();
    let mut cuts = Vec::new();
    for (s, by) in subs.iter().zip(&cut) {
        for (e, by) in by.iter().enumerate() {
            let ends = [s.p[e], s.p[(e + 1) % 3]];
            let (a, b) = (key(ends[0]), key(ends[1]));
            if let Some(by) = by.by {
                if seen.insert((a.min(b), a.max(b))) {
                    cuts.push(Cut { ends, by });
                }
            }
        }
    }
    Some(Split {
        pieces: pieces.into_iter().map(|p| p.0).collect(),
        cuts,
        round,
    })
}

/// A vertex [`trim`] adds: inside or on the side of a triangle of the mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct Added {
    pub point: P3,
    /// Vertices of the mesh, and the share each has in `point` (0 to 1, together 1).
    pub corners: Tri,
    pub shares: [f64; 3],
}

/// What [`trim`] leaves of a mesh: faces on its own vertices and, after them, on `added`.
/// A triangle repeats its last index.
#[derive(Clone, Debug, PartialEq)]
pub struct Trimmed {
    pub added: Vec<Added>,
    pub faces: Vec<[u32; 4]>,
}

/// MeshTrim (#1744): the mesh `v`, `faces` without piece `gone` of `split`, which cut its
/// triangles (a quad is two, from its first corner). None when nothing would go or stay.
///
/// Only the faces the piece takes a part of are cut. The others keep their corners, also
/// where a cutter crosses them, unless a new vertex lies on one of their sides: there the
/// face is divided, so that no slit opens. Faces that share no vertices (an unwelded edge)
/// share no new one either.
pub fn trim(v: &[P3], faces: &[[u32; 4]], split: &Split, gone: usize) -> Option<Trimmed> {
    let mut tris: Vec<(Tri, usize)> = Vec::with_capacity(2 * faces.len());
    for (k, f) in faces.iter().enumerate() {
        tris.push(([f[0], f[1], f[2]], k));
        if f[2] != f[3] {
            tris.push(([f[0], f[2], f[3]], k));
        }
    }
    let mut touched = vec![false; faces.len()];
    for s in &split.pieces.get(gone)?.sources {
        touched[tris.get(*s as usize)?.1] = true;
    }
    // What stays, face by face: its corners and the triangle it is a part of.
    let mut kept: Vec<Vec<([P3; 3], usize)>> = vec![Vec::new(); faces.len()];
    for (k, (t, face)) in tris.iter().enumerate() {
        if !touched[*face] {
            let [Some(a), Some(b), Some(c)] = t.map(|i| v.get(i as usize).copied()) else {
                return None;
            };
            kept[*face].push(([a, b, c], k));
        }
    }
    for (_, piece) in split.pieces.iter().enumerate().filter(|(k, _)| *k != gone) {
        for (t, s) in piece.triangles.iter().zip(&piece.sources) {
            let (s, face) = (*s as usize, tris.get(*s as usize)?.1);
            if touched[face] {
                kept[face].push((t.map(|i| piece.vertices[i as usize]), s));
            }
        }
    }
    if !touched.contains(&true) || kept.iter().all(|k| k.is_empty()) {
        return None;
    }
    // Faces sharing a corner are the candidates for sharing a side.
    let mut by_corner: HashMap<[u64; 3], Vec<usize>> = HashMap::new();
    // Vertices joined by faces.
    let mut parent: Vec<usize> = (0..v.len()).collect();
    for (k, f) in faces.iter().enumerate() {
        for &i in f {
            by_corner
                .entry(key(*v.get(i as usize)?))
                .or_default()
                .push(k);
            let (a, b) = (
                find(&mut parent, f[0] as usize),
                find(&mut parent, i as usize),
            );
            parent[a.max(b)] = a.min(b);
        }
    }
    let round = split.round;
    let mut out = Trimmed {
        added: Vec::new(),
        faces: Vec::with_capacity(faces.len()),
    };
    let mut at: HashMap<(usize, [u64; 3]), u32> = HashMap::new();
    for (k, f) in faces.iter().enumerate() {
        let mut near: Vec<usize> = f
            .iter()
            .flat_map(|&i| by_corner[&key(v[i as usize])].iter().copied())
            .filter(|&n| touched[n] && !kept[n].is_empty())
            .collect();
        near.sort_unstable();
        near.dedup();
        let mut parts = Vec::new();
        for (p, s) in &kept[k] {
            let mut on = [Vec::new(), Vec::new(), Vec::new()];
            for q in near.iter().flat_map(|n| &kept[*n]).flat_map(|t| t.0) {
                if p.iter().any(|c| dist(*c, q) <= round) {
                    continue;
                }
                for (e, on) in on.iter_mut().enumerate() {
                    let (a, b) = (p[e], p[(e + 1) % 3]);
                    if dist(closest_on_triangle(q, a, b, b), q) <= round
                        && !on.iter().any(|o| dist(*o, q) <= round)
                    {
                        on.push(q);
                    }
                }
            }
            let mut divided = Vec::new();
            divide(*p, on, &mut divided);
            parts.extend(divided.into_iter().map(|p| (p, *s)));
        }
        if !touched[k] && parts.len() == kept[k].len() {
            out.faces.push(*f);
            continue;
        }
        for (p, s) in parts {
            let t = tris[s].0;
            let c = t.map(|i| v[i as usize]);
            let tri = p.map(|q| {
                if let Some(e) = (0..3).find(|e| dist(c[*e], q) <= round) {
                    return t[e];
                }
                let group = find(&mut parent, t[0] as usize);
                *at.entry((group, key(q))).or_insert_with(|| {
                    out.added.push(Added {
                        point: q,
                        corners: t,
                        shares: shares(c, q),
                    });
                    (v.len() + out.added.len() - 1) as u32
                })
            });
            // A needle no wider than rounding is no face.
            if tri[0] != tri[1] && tri[1] != tri[2] && tri[2] != tri[0] {
                out.faces.push([tri[0], tri[1], tri[2], tri[2]]);
            }
        }
    }
    Some(out)
}

/// The share of each corner of `c` in the place `q` in its plane.
fn shares(c: [P3; 3], q: P3) -> [f64; 3] {
    let n = cross(sub(c[1], c[0]), sub(c[2], c[0]));
    let part = |a: P3, b: P3| dot(cross(sub(a, q), sub(b, q)), n).max(0.0);
    let w = [part(c[1], c[2]), part(c[2], c[0]), part(c[0], c[1])];
    let sum = w[0] + w[1] + w[2];
    if sum > 0.0 {
        w.map(|x| x / sum)
    } else {
        [1.0, 0.0, 0.0]
    }
}

/// A curve as a cutter: the wall it sweeps along the view, and how far, across the view,
/// the wall's chords are from the curve (0 for a polyline).
#[derive(Clone, Debug, PartialEq)]
pub struct Wall {
    pub vertices: Vec<P3>,
    pub triangles: Vec<Tri>,
    pub deviation: f64,
}

/// Halvings of a knot span at most.
const DEPTH: u32 = 14;

/// The wall of `curve` along the unit direction `view`, right through every point of
/// `mesh`: flat strips along chords within `tol` of the curve. None when the curve is a
/// point in this view or anything is not finite.
pub fn wall(curve: &Nurbs, view: P3, mesh: &[P3], tol: f64) -> Option<Wall> {
    let along = |p: P3, s: f64| [0, 1, 2].map(|k| p[k] + view[k] * s);
    let flat = |t: f64| {
        let p = curve.point(t);
        along(p, -dot(p, view))
    };
    let off = |p: P3, a: P3, b: P3| dist(closest_on_triangle(p, a, b, b), p);
    let far = |t0: f64, t1: f64, n: u32| {
        let (a, b) = (flat(t0), flat(t1));
        (1..n)
            .map(|k| off(flat(t0 + (t1 - t0) * f64::from(k) / f64::from(n)), a, b))
            .fold(0.0, f64::max)
    };
    let (lo, hi) = curve.domain();
    let (degree, knots) = curve.degree_and_knots();
    let mut at = vec![lo];
    at.extend(knots.iter().copied().filter(|k| *k > lo && *k < hi));
    at.push(hi);
    at.dedup();
    let mut ts = vec![lo];
    for w in at.windows(2) {
        // As many parts as the degree, so that a span that crosses its chord is not taken
        // for a straight one.
        let part = |k: usize| w[0] + (w[1] - w[0]) * k as f64 / degree as f64;
        let mut todo: Vec<(f64, f64, u32)> = (0..degree)
            .rev()
            .map(|k| {
                let end = if k + 1 == degree { w[1] } else { part(k + 1) };
                (part(k), end, 0)
            })
            .collect();
        while let Some((a, b, depth)) = todo.pop() {
            let mid = (a + b) / 2.0;
            if depth < DEPTH && far(a, b, 8) > 0.5 * tol && a < mid && mid < b {
                todo.push((mid, b, depth + 1));
                todo.push((a, mid, depth + 1));
            } else {
                ts.push(b);
            }
        }
    }
    let deviation = ts
        .windows(2)
        .map(|w| far(w[0], w[1], 16))
        .fold(0.0, f64::max);
    let heights = mesh.iter().map(|p| dot(*p, view));
    let (low, high) = heights.fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), x| {
        (l.min(x), h.max(x))
    });
    let [a, b] = span(mesh);
    let room = 0.1 * dist(a, b);
    let mut line: Vec<P3> = Vec::new();
    for t in ts {
        let p = flat(t);
        if line.last().is_none_or(|q| dist(*q, p) > 0.0) {
            line.push(p);
        }
    }
    let finite = |p: &P3| p.iter().all(|x| x.is_finite());
    if line.len() < 2 || !line.iter().all(finite) || !(low - room).is_finite() || room <= 0.0 {
        return None;
    }
    let vertices = line
        .iter()
        .flat_map(|p| [along(*p, low - room), along(*p, high + room)])
        .collect();
    let triangles = (0..line.len() as u32 - 1)
        .map(|k| 2 * k)
        .flat_map(|k| [[k, k + 2, k + 3], [k, k + 3, k + 1]])
        .collect();
    Some(Wall {
        vertices,
        triangles,
        deviation,
    })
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
