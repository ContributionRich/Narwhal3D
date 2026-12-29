//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! ReduceMesh: fewer triangles for a mesh by greedy quadric-error edge collapse
//! (Garland-Heckbert). A mesh command: the input and the output are polygon meshes.
//!
//! * Quads are first cut into two triangles (DERIVED, help: "the mesh is first
//!   triangulated"); the result stays triangles (OURS: re-quadrangulation is not
//!   implemented yet).
//! * Each collapse moves the two ends of an edge to whichever of the two ends or their
//!   midpoint has the least summed squared distance to the planes of the original faces
//!   around them (so the reduced mesh keeps to the surface it came from).
//! * OURS: vertices on naked (boundary) edges and non-manifold edges never move, so an
//!   open outline stays exactly where it was; a collapse that would flip or flatten a
//!   face, or join two parts of the surface that only touch (the link condition), is
//!   refused, so a closed manifold mesh stays closed and manifold.
//! * `planar_only`: only collapses that move no vertex off the planes of its faces
//!   (error within `tolerance` squared) are made (help: "Planar only").

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

type P3 = [f64; 3];

/// The cap on input size (vertices or triangles).
pub const MAX_ELEMENTS: usize = 5_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Reduced {
    pub vertices: Vec<P3>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReduceError {
    NonFinite,
    BadIndex,
    TooLarge,
    Empty,
}

impl ReduceError {
    pub fn reason(self) -> &'static str {
        match self {
            Self::NonFinite => "has a vertex that is not finite",
            Self::BadIndex => "has a face that names a missing vertex",
            Self::TooLarge => "is too large to reduce",
            Self::Empty => "has no faces",
        }
    }
}

/// The triangles of openNURBS faces (`[a, b, c, c]` is a triangle), a quad cut along
/// its shorter diagonal.
pub fn triangles_of(vertices: &[P3], faces: &[[u32; 4]]) -> Vec<[u32; 3]> {
    let mut out = Vec::with_capacity(faces.len() * 2);
    for f in faces {
        if f[2] == f[3] {
            out.push([f[0], f[1], f[2]]);
            continue;
        }
        let d = |i: u32, j: u32| {
            let (p, q) = (vertices.get(i as usize), vertices.get(j as usize));
            match (p, q) {
                (Some(p), Some(q)) => dist2(*p, *q),
                _ => 0.0,
            }
        };
        if d(f[1], f[3]) < d(f[0], f[2]) {
            out.push([f[0], f[1], f[3]]);
            out.push([f[1], f[2], f[3]]);
        } else {
            out.push([f[0], f[1], f[2]]);
            out.push([f[0], f[2], f[3]]);
        }
    }
    out
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn dist2(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    dot(d, d)
}

/// A symmetric 4x4 quadric: a, b, c, d of the plane rows summed as outer products.
#[derive(Clone, Copy, Default)]
struct Quadric([f64; 10]);

impl Quadric {
    fn plane(n: P3, d: f64) -> Self {
        let [a, b, c] = n;
        Quadric([
            a * a,
            a * b,
            a * c,
            a * d,
            b * b,
            b * c,
            b * d,
            c * c,
            c * d,
            d * d,
        ])
    }
    fn add(&mut self, o: &Quadric) {
        for (x, y) in self.0.iter_mut().zip(o.0) {
            *x += y;
        }
    }
    fn error(&self, p: P3) -> f64 {
        let q = &self.0;
        let [x, y, z] = p;
        let e = q[0] * x * x
            + 2.0 * q[1] * x * y
            + 2.0 * q[2] * x * z
            + 2.0 * q[3] * x
            + q[4] * y * y
            + 2.0 * q[5] * y * z
            + 2.0 * q[6] * y
            + q[7] * z * z
            + 2.0 * q[8] * z
            + q[9];
        e.max(0.0)
    }
}

#[derive(PartialEq)]
struct Candidate {
    cost: f64,
    u: u32,
    v: u32,
    stamp: (u32, u32),
    at: P3,
}
impl Eq for Candidate {}
impl Ord for Candidate {
    fn cmp(&self, o: &Self) -> Ordering {
        // Least cost first; ties by the lower vertex pair (deterministic).
        o.cost
            .total_cmp(&self.cost)
            .then_with(|| (o.u, o.v).cmp(&(self.u, self.v)))
    }
}
impl PartialOrd for Candidate {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

struct State {
    p: Vec<P3>,
    q: Vec<Quadric>,
    alive_v: Vec<bool>,
    locked: Vec<bool>,
    stamp: Vec<u32>,
    tris: Vec<[u32; 3]>,
    alive_t: Vec<bool>,
    around: Vec<Vec<u32>>,
}

impl State {
    fn neighbours(&self, v: u32) -> Vec<u32> {
        let mut n: Vec<u32> = (self.around[v as usize].iter())
            .filter(|t| self.alive_t[**t as usize])
            .flat_map(|t| self.tris[*t as usize])
            .filter(|w| *w != v)
            .collect();
        n.sort_unstable();
        n.dedup();
        n
    }

    fn candidate(&self, u: u32, v: u32, planar_limit: Option<f64>) -> Option<Candidate> {
        let (lu, lv) = (self.locked[u as usize], self.locked[v as usize]);
        if lu && lv {
            return None;
        }
        let mut q = self.q[u as usize];
        q.add(&self.q[v as usize]);
        let (pu, pv) = (self.p[u as usize], self.p[v as usize]);
        let mid = [
            (pu[0] + pv[0]) / 2.0,
            (pu[1] + pv[1]) / 2.0,
            (pu[2] + pv[2]) / 2.0,
        ];
        let options: Vec<P3> = if lu {
            vec![pu]
        } else if lv {
            vec![pv]
        } else {
            vec![pu, pv, mid]
        };
        let (cost, at) = options
            .into_iter()
            .map(|p| (q.error(p), p))
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        if planar_limit.is_some_and(|l| cost > l) {
            return None;
        }
        let (u, v) = (u.min(v), u.max(v));
        Some(Candidate {
            cost,
            u,
            v,
            stamp: (self.stamp[u as usize], self.stamp[v as usize]),
            at,
        })
    }

    /// Whether collapsing `u`-`v` to `at` keeps the mesh manifold and no face flips.
    fn allowed(&self, u: u32, v: u32, at: P3) -> bool {
        // Link condition: the common neighbours are exactly the third corners of the
        // faces on the edge.
        let (nu, nv) = (self.neighbours(u), self.neighbours(v));
        let common = nu.iter().filter(|w| nv.binary_search(w).is_ok()).count();
        let on_edge = (self.around[u as usize].iter())
            .filter(|t| self.alive_t[**t as usize])
            .filter(|t| self.tris[**t as usize].contains(&v))
            .count();
        if common != on_edge || on_edge == 0 {
            return false;
        }
        // A third corner left with two neighbours would fold two faces onto each other
        // (a tetrahedron collapsed); a closed part keeps at least four faces.
        let thin = |w: &u32| self.neighbours(*w).len() <= 3;
        if nu.iter().filter(|w| nv.binary_search(w).is_ok()).any(thin) {
            return false;
        }
        for w in [u, v] {
            for &t in &self.around[w as usize] {
                if !self.alive_t[t as usize] {
                    continue;
                }
                let f = self.tris[t as usize];
                if f.contains(&u) && f.contains(&v) {
                    continue;
                }
                let old = f.map(|i| self.p[i as usize]);
                let new = f.map(|i| {
                    if i == u || i == v {
                        at
                    } else {
                        self.p[i as usize]
                    }
                });
                let n0 = cross(sub(old[1], old[0]), sub(old[2], old[0]));
                let n1 = cross(sub(new[1], new[0]), sub(new[2], new[0]));
                let (l0, l1) = (dot(n0, n0).sqrt(), dot(n1, n1).sqrt());
                // OURS: no flip and no face turned more than 90 degrees or collapsed.
                if l1 <= 1e-12 * l0 || dot(n0, n1) <= 0.0 {
                    return false;
                }
            }
        }
        true
    }

    /// Moves `v` into `u` at `at`.
    fn collapse(&mut self, u: u32, v: u32, at: P3) -> usize {
        let mut removed = 0;
        let faces_v = std::mem::take(&mut self.around[v as usize]);
        for t in faces_v {
            if !self.alive_t[t as usize] {
                continue;
            }
            let f = &mut self.tris[t as usize];
            if f.contains(&u) {
                self.alive_t[t as usize] = false;
                removed += 1;
            } else {
                for i in f.iter_mut() {
                    if *i == v {
                        *i = u;
                    }
                }
                self.around[u as usize].push(t);
            }
        }
        let alive_t = &self.alive_t;
        self.around[u as usize].retain(|t| alive_t[*t as usize]);
        self.alive_v[v as usize] = false;
        self.p[u as usize] = at;
        let qv = self.q[v as usize];
        self.q[u as usize].add(&qv);
        self.locked[u as usize] |= self.locked[v as usize];
        self.stamp[u as usize] += 1;
        self.stamp[v as usize] += 1;
        removed
    }
}

/// `triangles` reduced toward `target` triangles. `planar_only` with `tolerance` makes only
/// the collapses that keep every vertex on its faces' planes.
pub fn reduce(
    vertices: &[P3],
    triangles: &[[u32; 3]],
    target: usize,
    planar_only: bool,
    tolerance: f64,
) -> Result<Reduced, ReduceError> {
    if vertices.len() > MAX_ELEMENTS || triangles.len() > MAX_ELEMENTS {
        return Err(ReduceError::TooLarge);
    }
    if vertices.iter().flatten().any(|x| !x.is_finite()) {
        return Err(ReduceError::NonFinite);
    }
    if triangles
        .iter()
        .flatten()
        .any(|i| *i as usize >= vertices.len())
    {
        return Err(ReduceError::BadIndex);
    }
    // Degenerate faces (a repeated corner) carry no surface; they are dropped.
    let tris: Vec<[u32; 3]> = (triangles.iter())
        .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
        .copied()
        .collect();
    if tris.is_empty() {
        return Err(ReduceError::Empty);
    }
    let n = vertices.len();
    let mut s = State {
        p: vertices.to_vec(),
        q: vec![Quadric::default(); n],
        alive_v: vec![true; n],
        locked: vec![false; n],
        stamp: vec![0; n],
        alive_t: vec![true; tris.len()],
        around: vec![Vec::new(); n],
        tris,
    };
    let mut edge_faces: HashMap<(u32, u32), u32> = HashMap::new();
    for (k, t) in s.tris.iter().enumerate() {
        let [a, b, c] = t.map(|i| vertices[i as usize]);
        let nrm = cross(sub(b, a), sub(c, a));
        let l = dot(nrm, nrm).sqrt();
        if l > 0.0 {
            let nrm = nrm.map(|x| x / l);
            let plane = Quadric::plane(nrm, -dot(nrm, a));
            for i in *t {
                s.q[i as usize].add(&plane);
            }
        }
        for i in 0..3 {
            s.around[t[i] as usize].push(k as u32);
            let (p, q) = (t[i], t[(i + 1) % 3]);
            *edge_faces.entry((p.min(q), p.max(q))).or_default() += 1;
        }
    }
    for (&(p, q), &count) in &edge_faces {
        if count != 2 {
            s.locked[p as usize] = true;
            s.locked[q as usize] = true;
        }
    }
    let planar_limit = planar_only.then_some(tolerance * tolerance);
    let mut heap = BinaryHeap::new();
    let mut edges: Vec<_> = edge_faces.keys().copied().collect();
    edges.sort_unstable();
    for (p, q) in edges {
        heap.extend(s.candidate(p, q, planar_limit));
    }
    let mut alive = s.tris.len();
    while alive > target {
        let Some(c) = heap.pop() else { break };
        let (u, v) = (c.u, c.v);
        if !(s.alive_v[u as usize] && s.alive_v[v as usize])
            || c.stamp != (s.stamp[u as usize], s.stamp[v as usize])
        {
            continue;
        }
        if !s.allowed(u, v, c.at) {
            continue;
        }
        alive -= s.collapse(u, v, c.at);
        for w in s.neighbours(u) {
            heap.extend(s.candidate(u, w, planar_limit));
        }
        // Neighbours whose stamp did not change still hold candidates to `u`'s old
        // stamp; the fresh ones above replace them.
    }
    // Compact: the live faces on the live vertices, in first-use order.
    let mut map = vec![u32::MAX; n];
    let mut out = Reduced {
        vertices: Vec::new(),
        triangles: Vec::new(),
    };
    for (t, ok) in s.tris.iter().zip(&s.alive_t) {
        if !ok {
            continue;
        }
        let f = t.map(|i| {
            if map[i as usize] == u32::MAX {
                map[i as usize] = out.vertices.len() as u32;
                out.vertices.push(s.p[i as usize]);
            }
            map[i as usize]
        });
        out.triangles.push(f);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;

    /// An `n` x `n` grid of unit quads in z = 0, as triangles.
    fn grid(n: u32) -> (Vec<P3>, Vec<[u32; 3]>) {
        let mut v = Vec::new();
        for j in 0..=n {
            for i in 0..=n {
                v.push([i as f64, j as f64, 0.0]);
            }
        }
        let at = |i: u32, j: u32| j * (n + 1) + i;
        let mut f = Vec::new();
        for j in 0..n {
            for i in 0..n {
                f.push([at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        let t = triangles_of(&v, &f);
        (v, t)
    }

    /// A latitude-longitude sphere of radius 1, closed, outward.
    fn sphere(rings: u32, around: u32) -> (Vec<P3>, Vec<[u32; 3]>) {
        let mut v = vec![[0.0, 0.0, -1.0]];
        for r in 1..rings {
            let th = std::f64::consts::PI * r as f64 / rings as f64 - std::f64::consts::FRAC_PI_2;
            for k in 0..around {
                let ph = std::f64::consts::TAU * k as f64 / around as f64;
                v.push([th.dcos() * ph.dcos(), th.dcos() * ph.dsin(), th.dsin()]);
            }
        }
        v.push([0.0, 0.0, 1.0]);
        let top = v.len() as u32 - 1;
        let ring = |r: u32, k: u32| 1 + (r - 1) * around + k % around;
        let mut t = Vec::new();
        for k in 0..around {
            t.push([0, ring(1, k + 1), ring(1, k)]);
            t.push([top, ring(rings - 1, k), ring(rings - 1, k + 1)]);
        }
        for r in 1..rings - 1 {
            for k in 0..around {
                t.push([ring(r, k), ring(r, k + 1), ring(r + 1, k + 1)]);
                t.push([ring(r, k), ring(r + 1, k + 1), ring(r + 1, k)]);
            }
        }
        (v, t)
    }

    fn closed(t: &[[u32; 3]]) -> bool {
        let mut e: HashMap<(u32, u32), i32> = HashMap::new();
        for f in t {
            for k in 0..3 {
                *e.entry((f[k], f[(k + 1) % 3])).or_default() += 1;
            }
        }
        e.iter()
            .all(|((a, b), n)| *n == 1 && e.get(&(*b, *a)) == Some(&1))
    }

    fn volume(v: &[P3], t: &[[u32; 3]]) -> f64 {
        t.iter()
            .map(|f| {
                let [a, b, c] = f.map(|i| v[i as usize]);
                dot(a, cross(b, c)) / 6.0
            })
            .sum()
    }

    fn signed_area_z(v: &[P3], t: &[[u32; 3]]) -> f64 {
        t.iter()
            .map(|f| {
                let [a, b, c] = f.map(|i| v[i as usize]);
                cross(sub(b, a), sub(c, a))[2] / 2.0
            })
            .sum()
    }

    /// A flat grid reduces to its outline: area and plane exact, every face still facing
    /// +Z, the boundary vertices where they were.
    #[test]
    fn flat_grid_reduces_and_keeps_its_outline() {
        let (v, t) = grid(10);
        assert_eq!(t.len(), 200);
        let r = reduce(&v, &t, 0, false, 0.0).unwrap();
        assert!(r.triangles.len() <= 40, "{}", r.triangles.len());
        assert!(r.vertices.iter().all(|p| p[2] == 0.0));
        assert!((signed_area_z(&r.vertices, &r.triangles) - 100.0).abs() < 1e-9);
        for f in &r.triangles {
            let [a, b, c] = f.map(|i| r.vertices[i as usize]);
            assert!(cross(sub(b, a), sub(c, a))[2] > 0.0, "a face flipped");
        }
        let on_outline = |p: &P3| p[0] == 0.0 || p[1] == 0.0 || p[0] == 10.0 || p[1] == 10.0;
        let outline = r.vertices.iter().filter(|p| on_outline(p)).count();
        assert_eq!(outline, 40, "every boundary vertex kept");
        assert_eq!(r.vertices.len(), 40, "every interior vertex removed");
    }

    /// A closed sphere halves and stays closed and outward, its vertices on or inside the
    /// sphere, its volume within a few percent.
    #[test]
    fn closed_sphere_stays_closed() {
        let (v, t) = sphere(16, 24);
        let before = volume(&v, &t);
        let r = reduce(&v, &t, t.len() / 2, false, 0.0).unwrap();
        assert!(r.triangles.len() <= t.len() / 2, "{}", r.triangles.len());
        assert!(closed(&r.triangles), "closed and manifold");
        let after = volume(&r.vertices, &r.triangles);
        assert!(
            after > 0.0 && (after - before).abs() / before < 0.05,
            "{before} {after}"
        );
        assert!(r.vertices.iter().all(|p| dot(*p, *p).sqrt() <= 1.0 + 1e-12));
        // Pushed to the end, it stops where a further collapse would break the shape.
        let r = reduce(&v, &t, 0, false, 0.0).unwrap();
        assert!(closed(&r.triangles) && r.triangles.len() >= 4);
    }

    /// A torus (genus one) reduced as far as it goes stays a closed manifold torus: a
    /// collapse across the thin tube would join its two sides (the link condition).
    #[test]
    fn torus_keeps_its_hole() {
        let (n, m) = (24u32, 8u32);
        let mut v = Vec::new();
        for i in 0..n {
            let a = std::f64::consts::TAU * i as f64 / n as f64;
            for j in 0..m {
                let b = std::f64::consts::TAU * j as f64 / m as f64;
                let r = 3.0 + b.dcos();
                v.push([r * a.dcos(), r * a.dsin(), b.dsin()]);
            }
        }
        let at = |i: u32, j: u32| (i % n) * m + j % m;
        let mut t = Vec::new();
        for i in 0..n {
            for j in 0..m {
                t.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
                t.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        assert!(closed(&t));
        let r = reduce(&v, &t, 0, false, 0.0).unwrap();
        assert!(closed(&r.triangles), "closed and manifold");
        // Euler characteristic V - E + F = 0 for a torus (E = 3F/2 when closed).
        let (vc, f) = (r.vertices.len() as i64, r.triangles.len() as i64);
        assert_eq!(vc - 3 * f / 2 + f, 0, "{vc} vertices, {f} faces");
    }

    /// Planar only: a flat sheet with one raised point is reduced around the point, which
    /// stays where it is with every vertex on the sheet's planes; without the limit the
    /// point goes.
    #[test]
    fn planar_only_keeps_the_peak() {
        let (mut v, t) = grid(10);
        v[5 * 11 + 5][2] = 1.0;
        let r = reduce(&v, &t, 0, true, 1e-9).unwrap();
        assert!(r.vertices.contains(&[5.0, 5.0, 1.0]), "the peak stays");
        assert!(r.triangles.len() < t.len(), "the flat part is reduced");
        // Only the peak is off z = 0, and its neighbours are where they were.
        assert_eq!(r.vertices.iter().filter(|p| p[2] != 0.0).count(), 1);
        for f in &r.triangles {
            let p = f.map(|i| r.vertices[i as usize]);
            if p.iter().any(|p| p[2] == 1.0) {
                for q in p.iter().filter(|q| q[2] == 0.0) {
                    let d = ((q[0] - 5.0).abs()).max((q[1] - 5.0).abs());
                    assert_eq!(d, 1.0, "{q:?} next to the peak moved");
                }
            }
        }
        let unlimited = reduce(&v, &t, 0, false, 0.0).unwrap();
        assert!(
            unlimited.vertices.iter().all(|p| p[2] < 1.0),
            "no limit takes the peak"
        );
    }

    #[test]
    fn refusals() {
        assert_eq!(
            reduce(&[[f64::NAN, 0.0, 0.0]], &[[0, 0, 0]], 0, false, 0.0),
            Err(ReduceError::NonFinite)
        );
        assert_eq!(
            reduce(&[[0.0; 3]], &[[0, 1, 2]], 0, false, 0.0),
            Err(ReduceError::BadIndex)
        );
        assert_eq!(
            reduce(&[[0.0; 3]], &[[0, 0, 0]], 0, false, 0.0),
            Err(ReduceError::Empty)
        );
    }
}
