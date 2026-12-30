// SPDX-License-Identifier: GPL-3.0-or-later
//! Booleans of closed polygon meshes for MeshBooleanUnion, MeshBooleanDifference and
//! MeshBooleanIntersection (#1649-#1651).
//!
//! These are mesh commands: the input and the output are meshes by definition, so no
//! analytic geometry is replaced here. The method is plane-splitting with binary space
//! partitioning trees (OURS, the classic CSG-by-BSP construction): every face of one
//! operand is cut by the planes of the other and kept or dropped by which side of the
//! other's closed surface it lies on; faces lying in a common plane are kept once when
//! they face the same way and dropped when they face opposite ways. The kept pieces are
//! welded, the vertices that one piece has on the edge of its neighbour are inserted
//! into the neighbour (no T-junctions), and every piece is cut into triangles.
//!
//! Every result is CHECKED, never assumed: each edge must be used by exactly two
//! triangles running opposite ways ([`closed_problem`]), or the result is refused by
//! name. Input meshes must pass the same check.
//!
//! A cut point on an edge is computed from the edge's end points in one fixed order, so
//! the two faces that share the edge get the same point. Points within [`weld_tolerance`]
//! of one another are one vertex.
use std::collections::HashMap;

pub type P3 = [f64; 3];
pub type Face = [u32; 4];

/// Which boolean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Union,
    Difference,
    Intersection,
}

/// A closed mesh as triangles `[a, b, c, c]` over shared vertices.
#[derive(Clone, Debug, PartialEq)]
pub struct Closed {
    pub vertices: Vec<P3>,
    pub faces: Vec<Face>,
}

impl Closed {
    /// The enclosed volume (positive for outward faces).
    pub fn volume(&self) -> f64 {
        volume(&self.vertices, &self.faces)
    }
    /// How many separate closed pieces (shells) it has.
    pub fn shells(&self) -> usize {
        crate::mesh_pieces::pieces(&self.vertices, &self.faces).1 as usize
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn corners(f: &Face) -> &[u32] {
    if f[2] == f[3] {
        &f[..3]
    } else {
        &f[..]
    }
}

/// The signed enclosed volume of `faces` (divergence theorem, a quad cut from its first
/// corner).
pub fn volume(v: &[P3], faces: &[Face]) -> f64 {
    let mut s = 0.0;
    for f in faces {
        let c = corners(f);
        for i in 1..c.len() - 1 {
            let (a, b, d) = (v[c[0] as usize], v[c[i] as usize], v[c[i + 1] as usize]);
            s += dot(a, cross(b, d));
        }
    }
    s / 6.0
}

/// Why `faces` is not a closed, consistently oriented mesh, or `None` when it is. Corners
/// at equal coordinates count as one vertex, so an unwelded mesh is read like a welded
/// one. Every edge must be used exactly once in each direction.
pub fn closed_problem(v: &[P3], faces: &[Face]) -> Option<&'static str> {
    if faces.is_empty() {
        return Some("it has no faces");
    }
    let mut numbers: HashMap<[u64; 3], u32> = HashMap::new();
    let same: Vec<u32> = v
        .iter()
        .map(|p| {
            let next = numbers.len() as u32;
            *numbers
                .entry(p.map(|x| (x + 0.0).to_bits()))
                .or_insert(next)
        })
        .collect();
    let mut used: HashMap<(u32, u32), i32> = HashMap::new();
    for f in faces {
        let c: Vec<u32> = corners(f).iter().map(|&i| same[i as usize]).collect();
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            if a == b {
                return Some("it has a degenerate face");
            }
            *used.entry((a, b)).or_default() += 1;
        }
    }
    for (&(a, b), &n) in &used {
        if n != 1 {
            return Some("an edge is used by more than two faces or twice the same way");
        }
        if used.get(&(b, a)).copied() != Some(1) {
            return Some("it is open (an edge has only one face) or its normals disagree");
        }
    }
    None
}

/// The distance under which two points are one vertex, for meshes of this size: OURS,
/// a billionth of the largest coordinate extent (at least 1e-12).
pub fn weld_tolerance(meshes: &[&Closed]) -> f64 {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for m in meshes {
        for p in &m.vertices {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    }
    let size = (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f64::max);
    (size * 1e-9).max(1e-12)
}

#[derive(Clone, Debug)]
struct Poly {
    v: Vec<P3>,
    n: P3,
    w: f64,
}

impl Poly {
    fn flip(&mut self) {
        self.v.reverse();
        self.n = self.n.map(|x| -x);
        self.w = -self.w;
    }
}

/// The planar polygons of a closed mesh: a planar quad stays one, anything else is
/// triangles.
fn polys(m: &Closed, eps: f64) -> Vec<Poly> {
    let mut out = Vec::new();
    let tri = |a: P3, b: P3, c: P3| -> Option<Poly> {
        let n = cross(sub(b, a), sub(c, a));
        let l = dot(n, n).sqrt();
        (l > 0.0).then(|| {
            let n = n.map(|x| x / l);
            Poly {
                v: vec![a, b, c],
                n,
                w: dot(n, a),
            }
        })
    };
    for f in &m.faces {
        let c: Vec<P3> = corners(f).iter().map(|&i| m.vertices[i as usize]).collect();
        if c.len() == 4 {
            if let Some(p) = tri(c[0], c[1], c[2]) {
                if (dot(p.n, c[3]) - p.w).abs() <= eps {
                    if let Some(q) = tri(c[0], c[2], c[3]) {
                        if dot(p.n, q.n) > 0.0 {
                            out.push(Poly { v: c.clone(), ..p });
                            continue;
                        }
                    }
                }
            }
            out.extend(tri(c[0], c[1], c[2]));
            out.extend(tri(c[0], c[2], c[3]));
        } else {
            out.extend(tri(c[0], c[1], c[2]));
        }
    }
    out
}

const COPLANAR: u8 = 0;
const FRONT: u8 = 1;
const BACK: u8 = 2;

/// The point where the plane cuts the edge `a`-`b`, computed from the end points in one
/// fixed order so both faces of an edge get the same bits.
fn cut(n: P3, w: f64, a: P3, b: P3) -> P3 {
    let (a, b) = if a <= b { (a, b) } else { (b, a) };
    let d = sub(b, a);
    let t = (w - dot(n, a)) / dot(n, d);
    [a[0] + t * d[0], a[1] + t * d[1], a[2] + t * d[2]]
}

/// Sorts `p` by the plane (n, w): coplanar ones go to `cf` (same facing) or `cb`.
#[allow(clippy::too_many_arguments)]
fn split(
    n: P3,
    w: f64,
    eps: f64,
    p: Poly,
    cf: &mut Vec<Poly>,
    cb: &mut Vec<Poly>,
    f: &mut Vec<Poly>,
    b: &mut Vec<Poly>,
) {
    let types: Vec<u8> =
        p.v.iter()
            .map(|v| {
                let t = dot(n, *v) - w;
                if t < -eps {
                    BACK
                } else if t > eps {
                    FRONT
                } else {
                    COPLANAR
                }
            })
            .collect();
    let all = types.iter().fold(0, |s, t| s | t);
    match all {
        COPLANAR => {
            if dot(n, p.n) > 0.0 {
                cf.push(p)
            } else {
                cb.push(p)
            }
        }
        FRONT => f.push(p),
        BACK => b.push(p),
        _ => {
            let (mut fv, mut bv) = (Vec::new(), Vec::new());
            let k = p.v.len();
            for i in 0..k {
                let j = (i + 1) % k;
                let (ti, tj) = (types[i], types[j]);
                let (vi, vj) = (p.v[i], p.v[j]);
                if ti != BACK {
                    fv.push(vi);
                }
                if ti != FRONT {
                    bv.push(vi);
                }
                if ti | tj == FRONT | BACK {
                    let c = cut(n, w, vi, vj);
                    fv.push(c);
                    bv.push(c);
                }
            }
            if fv.len() >= 3 {
                f.push(Poly { v: fv, ..p.clone() });
            }
            if bv.len() >= 3 {
                b.push(Poly { v: bv, ..p });
            }
        }
    }
}

#[derive(Default)]
struct Node {
    plane: Option<(P3, f64)>,
    front: Option<Box<Node>>,
    back: Option<Box<Node>>,
    polys: Vec<Poly>,
}

impl Node {
    fn new(polys: Vec<Poly>, eps: f64) -> Node {
        let mut n = Node::default();
        n.build(polys, eps);
        n
    }
    fn invert(&mut self) {
        for p in &mut self.polys {
            p.flip();
        }
        if let Some((n, w)) = self.plane.as_mut() {
            *n = n.map(|x| -x);
            *w = -*w;
        }
        if let Some(f) = self.front.as_mut() {
            f.invert();
        }
        if let Some(b) = self.back.as_mut() {
            b.invert();
        }
        std::mem::swap(&mut self.front, &mut self.back);
    }
    /// The parts of `polys` outside this node's solid.
    fn clip_polys(&self, polys: Vec<Poly>, eps: f64) -> Vec<Poly> {
        let Some((n, w)) = self.plane else {
            return polys;
        };
        let (mut f, mut b) = (Vec::new(), Vec::new());
        for p in polys {
            let (mut cf, mut cb) = (Vec::new(), Vec::new());
            split(n, w, eps, p, &mut cf, &mut cb, &mut f, &mut b);
            f.append(&mut cf);
            b.append(&mut cb);
        }
        let mut f = match &self.front {
            Some(node) => node.clip_polys(f, eps),
            None => f,
        };
        let b = match &self.back {
            Some(node) => node.clip_polys(b, eps),
            None => Vec::new(),
        };
        f.extend(b);
        f
    }
    fn clip_to(&mut self, other: &Node, eps: f64) {
        self.polys = other.clip_polys(std::mem::take(&mut self.polys), eps);
        if let Some(f) = self.front.as_mut() {
            f.clip_to(other, eps);
        }
        if let Some(b) = self.back.as_mut() {
            b.clip_to(other, eps);
        }
    }
    fn all(&self, out: &mut Vec<Poly>) {
        out.extend(self.polys.iter().cloned());
        if let Some(f) = &self.front {
            f.all(out);
        }
        if let Some(b) = &self.back {
            b.all(out);
        }
    }
    fn build(&mut self, polys: Vec<Poly>, eps: f64) {
        if polys.is_empty() {
            return;
        }
        let (n, w) = *self.plane.get_or_insert((polys[0].n, polys[0].w));
        let (mut f, mut b) = (Vec::new(), Vec::new());
        let (mut cf, mut cb) = (Vec::new(), Vec::new());
        for p in polys {
            split(n, w, eps, p, &mut cf, &mut cb, &mut f, &mut b);
        }
        self.polys.append(&mut cf);
        self.polys.append(&mut cb);
        if !f.is_empty() {
            self.front
                .get_or_insert_with(Default::default)
                .build(f, eps);
        }
        if !b.is_empty() {
            self.back.get_or_insert_with(Default::default).build(b, eps);
        }
    }
}

/// The polygons of `op(a, b)` (the classic BSP construction).
fn bsp(op: Op, a: Vec<Poly>, b: Vec<Poly>, eps: f64) -> Vec<Poly> {
    let mut a = Node::new(a, eps);
    let mut b = Node::new(b, eps);
    match op {
        Op::Union => {
            a.clip_to(&b, eps);
            b.clip_to(&a, eps);
            b.invert();
            b.clip_to(&a, eps);
            b.invert();
        }
        Op::Difference => {
            a.invert();
            a.clip_to(&b, eps);
            b.clip_to(&a, eps);
            b.invert();
            b.clip_to(&a, eps);
            b.invert();
        }
        Op::Intersection => {
            a.invert();
            b.clip_to(&a, eps);
            b.invert();
            a.clip_to(&b, eps);
            b.clip_to(&a, eps);
        }
    }
    let mut out = Vec::new();
    a.all(&mut out);
    b.all(&mut out);
    if op != Op::Union {
        for p in &mut out {
            p.flip();
        }
    }
    out
}

/// Welds polygon corners within `tol`, inserts T-junction vertices and cuts every polygon
/// into triangles. `None` if a polygon left after welding cannot be cut.
fn mesh_of(polys: &[Poly], tol: f64) -> Closed {
    // Weld: a grid of cells `tol` wide, nearest earlier vertex within `tol`.
    let cell = |p: P3| p.map(|x| (x / tol).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<u32>> = HashMap::new();
    let mut vertices: Vec<P3> = Vec::new();
    let mut loops: Vec<(Vec<u32>, P3)> = Vec::new();
    for p in polys {
        let mut l: Vec<u32> = Vec::with_capacity(p.v.len());
        for &q in &p.v {
            let c = cell(q);
            let mut found = None;
            'near: for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        if let Some(list) = grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]) {
                            for &i in list {
                                let d = sub(vertices[i as usize], q);
                                if dot(d, d) <= tol * tol {
                                    found = Some(i);
                                    break 'near;
                                }
                            }
                        }
                    }
                }
            }
            let i = found.unwrap_or_else(|| {
                vertices.push(q);
                let i = vertices.len() as u32 - 1;
                grid.entry(c).or_default().push(i);
                i
            });
            if l.last() != Some(&i) {
                l.push(i);
            }
        }
        while l.len() > 1 && l.first() == l.last() {
            l.pop();
        }
        if l.len() >= 3 {
            loops.push((l, p.n));
        }
    }
    // T-junctions: a vertex lying inside an edge used only one way is inserted into it.
    for _ in 0..8 {
        let mut used: HashMap<(u32, u32), u32> = HashMap::new();
        for (l, _) in &loops {
            for i in 0..l.len() {
                *used.entry((l[i], l[(i + 1) % l.len()])).or_default() += 1;
            }
        }
        let lonely: Vec<(u32, u32)> = used
            .keys()
            .filter(|(a, b)| !used.contains_key(&(*b, *a)))
            .copied()
            .collect();
        if lonely.is_empty() {
            break;
        }
        // The vertices sorted by x for a range search.
        let mut by_x: Vec<u32> = (0..vertices.len() as u32).collect();
        by_x.sort_by(|a, b| vertices[*a as usize][0].total_cmp(&vertices[*b as usize][0]));
        let xs: Vec<f64> = by_x.iter().map(|i| vertices[*i as usize][0]).collect();
        let mut inserts: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
        for (a, b) in lonely {
            let (pa, pb) = (vertices[a as usize], vertices[b as usize]);
            let d = sub(pb, pa);
            let dd = dot(d, d);
            let lo = pa[0].min(pb[0]) - tol;
            let hi = pa[0].max(pb[0]) + tol;
            let start = xs.partition_point(|x| *x < lo);
            let mut on: Vec<(f64, u32)> = Vec::new();
            for k in start..xs.len() {
                if xs[k] > hi {
                    break;
                }
                let i = by_x[k];
                if i == a || i == b {
                    continue;
                }
                let q = vertices[i as usize];
                let t = dot(sub(q, pa), d) / dd;
                if t <= 0.0 || t >= 1.0 {
                    continue;
                }
                let foot = [pa[0] + t * d[0], pa[1] + t * d[1], pa[2] + t * d[2]];
                let e = sub(q, foot);
                if dot(e, e) <= tol * tol {
                    on.push((t, i));
                }
            }
            if !on.is_empty() {
                on.sort_by(|x, y| x.0.total_cmp(&y.0));
                inserts.insert((a, b), on.into_iter().map(|(_, i)| i).collect());
            }
        }
        if inserts.is_empty() {
            break;
        }
        for (l, _) in &mut loops {
            let mut nl = Vec::with_capacity(l.len());
            for i in 0..l.len() {
                let (a, b) = (l[i], l[(i + 1) % l.len()]);
                nl.push(a);
                if let Some(mid) = inserts.get(&(a, b)) {
                    nl.extend(mid.iter().copied());
                }
            }
            *l = nl;
        }
    }
    // Triangles. Every polygon is convex; T-junction points lie on its edges. With no
    // such point it is a fan from its first corner; with one, a fan from its centre
    // (strictly inside, in its plane), which never makes a zero-area triangle.
    let mut faces = Vec::new();
    for (l, n) in loops {
        let k = l.len();
        let area = |a: P3, b: P3, c: P3| dot(cross(sub(b, a), sub(c, a)), n);
        let pts: Vec<P3> = l.iter().map(|&i| vertices[i as usize]).collect();
        let p = |i: usize| pts[i % k];
        let flat = (0..k).any(|i| area(p(i + k - 1), p(i), p(i + 1)) <= 0.0);
        if !flat {
            for i in 1..k - 1 {
                faces.push([l[0], l[i], l[i + 1], l[i + 1]]);
            }
            continue;
        }
        let mut c = [0.0; 3];
        for i in 0..k {
            c = [c[0] + p(i)[0], c[1] + p(i)[1], c[2] + p(i)[2]];
        }
        let c = c.map(|x| x / k as f64);
        vertices.push(c);
        let ci = vertices.len() as u32 - 1;
        for i in 0..k {
            if area(c, p(i), p(i + 1)) > 0.0 {
                faces.push([ci, l[i], l[(i + 1) % k], l[(i + 1) % k]]);
            }
        }
    }
    // Keep only the vertices used.
    let mut map = vec![u32::MAX; vertices.len()];
    let mut kept = Vec::new();
    for f in &mut faces {
        for i in f.iter_mut() {
            if map[*i as usize] == u32::MAX {
                map[*i as usize] = kept.len() as u32;
                kept.push(vertices[*i as usize]);
            }
            *i = map[*i as usize];
        }
    }
    Closed {
        vertices: kept,
        faces,
    }
}

/// Why a boolean was refused.
#[derive(Clone, Debug, PartialEq)]
pub enum Refused {
    /// The input mesh at this index (in `a` then `b` order) is not closed.
    Open(usize, &'static str),
    /// The computed result failed the closed check: not returned.
    NotClosed(&'static str),
}

/// The outcome of [`boolean`].
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The operands do not overlap: nothing to change.
    NoOverlap,
    /// The result (possibly several shells; empty when nothing is left).
    Result(Closed),
}

/// Checks every input and orients it outward.
fn prepared(meshes: &[&Closed], first: usize) -> Result<Vec<Closed>, Refused> {
    meshes
        .iter()
        .enumerate()
        .map(|(k, m)| {
            if let Some(why) = closed_problem(&m.vertices, &m.faces) {
                return Err(Refused::Open(first + k, why));
            }
            let mut m = (*m).clone();
            if m.volume() < 0.0 {
                for f in &mut m.faces {
                    *f = if f[2] == f[3] {
                        [f[0], f[2], f[1], f[1]]
                    } else {
                        [f[0], f[3], f[2], f[1]]
                    };
                }
            }
            Ok(m)
        })
        .collect()
}

/// `op` of the union of `a` with the union of `b` (Union joins `a` and `b` alike).
/// Every mesh must be closed. The result is checked closed. The operands overlap when
/// the volume changes: Union's differs from the sum of the inputs, Difference's from
/// `a`'s, and Intersection's is not zero (by a millionth of the smallest input volume,
/// OURS). Runs on a thread of its own with a large stack (the trees recurse).
pub fn boolean(op: Op, a: &[&Closed], b: &[&Closed]) -> Result<Outcome, Refused> {
    let a = prepared(a, 0)?;
    let b = prepared(b, a.len())?;
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(1 << 30)
            .spawn_scoped(s, || run(op, &a, &b))
            .expect("a thread for the mesh boolean")
            .join()
            .expect("the mesh boolean thread")
    })
}

fn run(op: Op, a: &[Closed], b: &[Closed]) -> Result<Outcome, Refused> {
    let all: Vec<&Closed> = a.iter().chain(b).collect();
    let tol = weld_tolerance(&all);
    let eps = tol / 10.0;
    let volumes: Vec<f64> = all.iter().map(|m| m.volume()).collect();
    let small = volumes.iter().copied().fold(f64::INFINITY, f64::min) * 1e-6;
    let union_of = |ms: &[Closed]| -> Vec<Poly> {
        let mut acc: Vec<Poly> = Vec::new();
        for m in ms {
            let p = polys(m, eps);
            acc = if acc.is_empty() {
                p
            } else {
                bsp(Op::Union, acc, p, eps)
            };
        }
        acc
    };
    let (polys_out, before) = match op {
        Op::Union => {
            let ms: Vec<Closed> = a.iter().chain(b).cloned().collect();
            (union_of(&ms), volumes.iter().sum::<f64>())
        }
        Op::Difference => (
            bsp(Op::Difference, union_of(a), union_of(b), eps),
            a.iter().map(|m| m.volume()).sum(),
        ),
        Op::Intersection => (bsp(Op::Intersection, union_of(a), union_of(b), eps), 0.0),
    };
    let m = mesh_of(&polys_out, tol);
    let after = m.volume();
    if (after - before).abs() <= small {
        return Ok(Outcome::NoOverlap);
    }
    if !m.faces.is_empty() {
        if let Some(why) = closed_problem(&m.vertices, &m.faces) {
            return Err(Refused::NotClosed(why));
        }
    }
    Ok(Outcome::Result(m))
}

/// MeshBooleanSplit (#1679): closed mesh `a` cut by the union of `b` into the part
/// inside `b` and the part outside it, `(inside, outside)`; both meet on the meshes'
/// intersection and their volumes sum to `a`'s. None when `b` does not divide `a` (no
/// overlap, or `a` lies wholly inside `b`).
pub fn boolean_split(a: &Closed, b: &[&Closed]) -> Result<Option<(Closed, Closed)>, Refused> {
    let inside = match boolean(Op::Intersection, &[a], b)? {
        Outcome::Result(m) if !m.faces.is_empty() => m,
        _ => return Ok(None),
    };
    match boolean(Op::Difference, &[a], b)? {
        Outcome::Result(m) if !m.faces.is_empty() => Ok(Some((inside, m))),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;

    /// An axis box from `lo` to `hi` as 6 quads, outward.
    pub(super) fn cube(lo: P3, hi: P3) -> Closed {
        let v = (0..8)
            .map(|i| {
                [
                    if i & 1 == 0 { lo[0] } else { hi[0] },
                    if i & 2 == 0 { lo[1] } else { hi[1] },
                    if i & 4 == 0 { lo[2] } else { hi[2] },
                ]
            })
            .collect();
        let faces = vec![
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        Closed { vertices: v, faces }
    }

    fn result(o: Outcome) -> Closed {
        match o {
            Outcome::Result(m) => m,
            o => panic!("{o:?}"),
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-9 * b.abs()
    }

    #[test]
    fn the_test_cube_is_closed_and_outward() {
        let c = cube([0.0; 3], [1.0, 2.0, 3.0]);
        assert_eq!(closed_problem(&c.vertices, &c.faces), None);
        assert!(close(c.volume(), 6.0));
    }

    /// Overlapping boxes in general position and sharing face planes: one closed shell of
    /// the exact union volume.
    #[test]
    fn union_of_overlapping_boxes_is_exact_and_closed() {
        let a = cube([0.0; 3], [2.0; 3]);
        let b = cube([1.0; 3], [3.0; 3]);
        let m = result(boolean(Op::Union, &[&a], &[&b]).unwrap());
        assert_eq!(closed_problem(&m.vertices, &m.faces), None);
        assert!(close(m.volume(), 8.0 + 8.0 - 1.0), "{}", m.volume());
        assert_eq!(m.shells(), 1);
        // Coplanar faces: shifted in x only.
        let c = cube([1.0, 0.0, 0.0], [3.0, 2.0, 2.0]);
        let m = result(boolean(Op::Union, &[&a, &c], &[]).unwrap());
        assert_eq!(closed_problem(&m.vertices, &m.faces), None);
        assert!(close(m.volume(), 12.0), "{}", m.volume());
    }

    #[test]
    fn disjoint_boxes_do_not_overlap() {
        let a = cube([0.0; 3], [1.0; 3]);
        let b = cube([5.0; 3], [6.0; 3]);
        for op in [Op::Union, Op::Difference, Op::Intersection] {
            assert_eq!(boolean(op, &[&a], &[&b]), Ok(Outcome::NoOverlap), "{op:?}");
        }
    }

    #[test]
    fn difference_is_exact_and_a_contained_cutter_makes_a_void() {
        let a = cube([0.0; 3], [4.0; 3]);
        let b = cube([3.0, 1.0, 1.0], [5.0, 2.0, 2.5]);
        let m = result(boolean(Op::Difference, &[&a], &[&b]).unwrap());
        assert_eq!(closed_problem(&m.vertices, &m.faces), None);
        assert!(close(m.volume(), 64.0 - 1.5), "{}", m.volume());
        let inner = cube([1.0; 3], [2.0; 3]);
        let m = result(boolean(Op::Difference, &[&a], &[&inner]).unwrap());
        assert_eq!(closed_problem(&m.vertices, &m.faces), None);
        assert!(close(m.volume(), 63.0), "{}", m.volume());
        assert_eq!(m.shells(), 2, "the outside and the void");
    }

    #[test]
    fn intersection_is_the_overlap_box() {
        let a = cube([0.0; 3], [2.0; 3]);
        let b = cube([1.0, 0.5, -1.0], [3.0, 1.5, 1.25]);
        let m = result(boolean(Op::Intersection, &[&a], &[&b]).unwrap());
        assert_eq!(closed_problem(&m.vertices, &m.faces), None);
        assert!(close(m.volume(), 1.0 * 1.0 * 1.25), "{}", m.volume());
    }

    #[test]
    fn an_open_mesh_is_refused_by_index() {
        let a = cube([0.0; 3], [2.0; 3]);
        let mut b = cube([1.0; 3], [3.0; 3]);
        b.faces.pop();
        assert!(matches!(
            boolean(Op::Union, &[&a], &[&b]),
            Err(Refused::Open(1, _))
        ));
    }

    /// Tilted triangles (no shared planes): a box rotated about z unions closed.
    #[test]
    fn union_with_a_rotated_box_is_closed() {
        let a = cube([0.0; 3], [2.0; 3]);
        let mut b = cube([-1.0, -1.0, 0.5], [1.0, 1.0, 1.5]);
        let (s, c) = (0.3f64.dsin(), 0.3f64.dcos());
        for p in &mut b.vertices {
            *p = [c * p[0] - s * p[1] + 2.0, s * p[0] + c * p[1] + 1.0, p[2]];
        }
        b.faces = b
            .faces
            .iter()
            .flat_map(|f| [[f[0], f[1], f[2], f[2]], [f[0], f[2], f[3], f[3]]])
            .collect();
        let m = result(boolean(Op::Union, &[&a], &[&b]).unwrap());
        assert_eq!(closed_problem(&m.vertices, &m.faces), None);
        let i = result(boolean(Op::Intersection, &[&a], &[&b]).unwrap());
        assert_eq!(closed_problem(&i.vertices, &i.faces), None);
        // |A u B| + |A n B| = |A| + |B|.
        assert!(i.volume() > 0.5 && i.volume() < 4.0, "{}", i.volume());
        assert!(close(m.volume() + i.volume(), 8.0 + 4.0), "{}", m.volume());
    }

    fn sphere(c: P3, r: f64) -> Closed {
        let s = crate::mesh_sphere::mesh_sphere(
            c,
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            r,
            12,
            16,
        )
        .unwrap();
        Closed {
            faces: s
                .triangles()
                .iter()
                .map(|t| [t[0], t[1], t[2], t[2]])
                .collect(),
            vertices: s.vertices,
        }
    }

    /// Faceted spheres (every plane tilted): all three booleans are closed, and
    /// |A u B| + |A n B| = |A| + |B|, |A - B| = |A| - |A n B|.
    #[test]
    fn sphere_booleans_are_closed_and_consistent() {
        let a = sphere([0.0; 3], 1.0);
        let b = sphere([0.7, 0.3, 0.2], 0.8);
        let u = result(boolean(Op::Union, &[&a], &[&b]).unwrap());
        let i = result(boolean(Op::Intersection, &[&a], &[&b]).unwrap());
        let d = result(boolean(Op::Difference, &[&a], &[&b]).unwrap());
        for m in [&u, &i, &d] {
            assert_eq!(closed_problem(&m.vertices, &m.faces), None);
        }
        let (va, vb) = (a.volume(), b.volume());
        assert!((u.volume() + i.volume() - va - vb).abs() < 1e-9 * va);
        assert!((d.volume() - (va - i.volume())).abs() < 1e-9 * va);
        assert!(i.volume() > 0.0 && i.volume() < vb);
    }
}
