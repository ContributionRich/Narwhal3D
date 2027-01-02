//! Limit surface evaluation of a control cage (Catmull-Clark with the openNURBS
//! `ON_SubD` crease, corner and dart rules of [`crate::subdivide`]).
//!
//! Two exact evaluators, both derived here from the subdivision rules (no
//! copied tables):
//!
//! * [`limit_points`]: the limit point of every cage vertex and the limit
//!   normal of every sector around it. The cage is subdivided once (so every
//!   face is a quad and the level-0 `SmoothX` rule is spent); at each vertex the
//!   sector's point ring (vertex, edge neighbours, opposite quad corners) then
//!   maps to the next level's ring by one fixed matrix `S`. The limit point is
//!   the dominant left eigenvector of `S` (eigenvalue 1) applied to the ring;
//!   the tangent plane is spanned by the two dominant left eigenvectors of `S`
//!   on the sum-zero subspace (Stam's eigen-analysis, computed numerically per
//!   sector so darts and corners of any angle need no table).
//! * [`regular_patch`]: a quad whose limit is exactly one uniform bicubic
//!   B-spline patch, returned as its 16 control points. Crease sides of the
//!   quad use mirrored ("phantom") control rows `2 P_crease - P_inner`, which
//!   reproduce the crease curve, crease vertex and corner rules exactly.
//!
//! A vertex on creases has one limit point but a normal per sector; sectors are
//! reported with the cage faces they hold, so a caller can pick the sector of
//! any face at the vertex.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::cage::{Cage, CageError, EdgeTag, FaceId, HalfEdge, VertexId, VertexTag};
use crate::subdivide::{
    coefficient_from_theta, corner_angle, corner_sector_theta, subdivide, SubdivideError,
};

type P3 = [f64; 3];

/// A limit evaluation refusal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LimitError {
    Subdivide(SubdivideError),
    Cage(CageError),
    /// The sector has no well defined tangent plane (its subdominant
    /// eigenvectors did not converge, e.g. a valence-2 smooth vertex).
    NoTangentPlane {
        vertex: u32,
    },
}

impl fmt::Display for LimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Subdivide(e) => write!(f, "{e}"),
            Self::Cage(e) => write!(f, "{e}"),
            Self::NoTangentPlane { vertex } => {
                write!(f, "SubD vertex {vertex} has no defined limit tangent plane")
            }
        }
    }
}

impl std::error::Error for LimitError {}

impl From<SubdivideError> for LimitError {
    fn from(e: SubdivideError) -> Self {
        Self::Subdivide(e)
    }
}

impl From<CageError> for LimitError {
    fn from(e: CageError) -> Self {
        Self::Cage(e)
    }
}

/// One sector around a vertex: the cage faces it holds and its limit normal
/// (unit, on the side the faces' winding points to).
#[derive(Clone, Debug, PartialEq)]
pub struct SectorLimit {
    pub faces: Vec<FaceId>,
    pub normal: P3,
}

/// The limit point of a cage vertex and the normal of each sector at it.
#[derive(Clone, Debug, PartialEq)]
pub struct VertexLimit {
    pub vertex: VertexId,
    pub point: P3,
    pub sectors: Vec<SectorLimit>,
}

impl VertexLimit {
    /// The normal of the sector holding `face`, if `face` is at this vertex.
    pub fn normal_at(&self, face: FaceId) -> Option<P3> {
        self.sectors
            .iter()
            .find(|s| s.faces.contains(&face))
            .map(|s| s.normal)
    }
}

fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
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

/// The halfedge of `face` that starts at `v`.
fn halfedge_from(cage: &Cage, face: FaceId, v: VertexId) -> Result<HalfEdge, CageError> {
    let side = cage
        .face_vertices(face)?
        .iter()
        .position(|&x| x == v)
        .expect("vertex on face");
    Ok(HalfEdge {
        face,
        side: side as u32,
    })
}

fn is_crease(cage: &Cage, h: HalfEdge) -> Result<bool, CageError> {
    Ok(cage.edge_tag(cage.halfedge_edge(h)?)? == EdgeTag::Crease)
}

/// A sector walked in winding order: face `i` is the quad
/// `(v, edges[i], opposite[i], edges[(i + 1) % edges.len()])`.
struct Sector {
    v: VertexId,
    faces: Vec<FaceId>,
    edges: Vec<VertexId>,
    opposite: Vec<VertexId>,
    /// Bounded by two crease edges (`edges[0]`, `edges[last]`); otherwise it
    /// wraps all the way round.
    bounded: bool,
}

/// The sector at `v` holding the face of `start` (a halfedge leaving `v`).
fn sector(cage: &Cage, start: HalfEdge) -> Result<Sector, CageError> {
    let v = cage.origin(start)?;
    // Back up to the crease edge that opens the sector.
    let mut h = start;
    loop {
        if is_crease(cage, h)? {
            break;
        }
        let back = cage.next(cage.twin(h)?.expect("smooth edge has two faces"))?;
        if back == start {
            break;
        }
        h = back;
    }
    let first = h;
    let mut s = Sector {
        v,
        faces: Vec::new(),
        edges: Vec::new(),
        opposite: Vec::new(),
        bounded: false,
    };
    loop {
        let n = cage.next(h)?;
        let p = cage.prev(h)?;
        s.faces.push(h.face);
        s.edges.push(cage.origin(n)?);
        s.opposite.push(cage.origin(cage.next(n)?)?);
        let twin = cage.twin(p)?;
        if twin == Some(first) {
            break;
        }
        if is_crease(cage, p)? {
            s.edges.push(cage.origin(p)?);
            s.bounded = true;
            break;
        }
        h = twin.expect("smooth edge has two faces");
    }
    Ok(s)
}

/// The sector coefficient of the smooth edges at tagged vertex `v`.
fn coefficient(cage: &Cage, s: &Sector, tag: VertexTag) -> Result<f64, LimitError> {
    let n = s.faces.len();
    let theta = match tag {
        VertexTag::Smooth => return Ok(0.5),
        VertexTag::Crease => std::f64::consts::PI / n as f64,
        VertexTag::Dart => 2.0 * std::f64::consts::PI / n as f64,
        VertexTag::Corner => {
            let p = cage.point(s.v)?;
            let a = cage.point(s.edges[0])?;
            let b = cage.point(*s.edges.last().expect("edges"))?;
            corner_sector_theta(n, corner_angle(sub(a, p), sub(b, p))).ok_or(
                LimitError::Subdivide(SubdivideError::CornerSectorUnbounded { vertex: s.v.index }),
            )?
        }
    };
    Ok(coefficient_from_theta(theta))
}

/// Ring points `[v, edges.., opposite..]` and the ring-to-ring subdivision
/// matrix `S` (row `i` gives new ring point `i` from the old ring).
fn ring_matrix(cage: &Cage, s: &Sector) -> Result<(Vec<P3>, Vec<Vec<f64>>), LimitError> {
    let tag = cage.vertex_tag(s.v)?;
    let ne = s.edges.len();
    let nf = s.faces.len();
    let r = 1 + ne + nf;
    let ei = |i: usize| 1 + i % ne;
    let qi = |i: usize| 1 + ne + i % nf;
    let mut ring = vec![cage.point(s.v)?];
    for &e in &s.edges {
        ring.push(cage.point(e)?);
    }
    for &q in &s.opposite {
        ring.push(cage.point(q)?);
    }
    let mut m = vec![vec![0.0; r]; r];
    match tag {
        VertexTag::Corner => m[0][0] = 1.0,
        VertexTag::Crease => {
            m[0][0] = 0.75;
            m[0][ei(0)] += 0.125;
            m[0][ei(ne - 1)] += 0.125;
        }
        VertexTag::Smooth | VertexTag::Dart => {
            let n = ne as f64;
            m[0][0] = 1.0 - 2.0 / n + 1.0 / (4.0 * n);
            for i in 0..ne {
                m[0][ei(i)] += 1.5 / (n * n);
            }
            for i in 0..nf {
                m[0][qi(i)] += 0.25 / (n * n);
            }
        }
    }
    let w = coefficient(cage, s, tag)?;
    for i in 0..ne {
        let row = &mut m[ei(i)];
        // A dart's one crease edge opens its (unbounded) sector walk.
        let crease =
            (i == 0 && (s.bounded || tag == VertexTag::Dart)) || (s.bounded && i == ne - 1);
        if crease {
            row[0] += 0.5;
            row[ei(i)] += 0.5;
            continue;
        }
        row[0] += 0.75 * w;
        row[ei(i)] += 0.75 * (1.0 - w);
        // Quad i holds (q_i, e_{i+1}); quad i-1 holds (e_{i-1}, q_{i-1}).
        let prev = (i + nf - 1) % nf;
        row[qi(i)] += 1.0 / 16.0;
        row[ei(i + 1)] += 1.0 / 16.0;
        row[ei(i + ne - 1)] += 1.0 / 16.0;
        row[qi(prev)] += 1.0 / 16.0;
    }
    for i in 0..nf {
        let row = &mut m[qi(i)];
        for k in [0, ei(i), qi(i), ei(i + 1)] {
            row[k] += 0.25;
        }
    }
    Ok((ring, m))
}

/// `S^T x`.
fn left_apply(m: &[Vec<f64>], x: &[f64]) -> Vec<f64> {
    let mut y = vec![0.0; x.len()];
    for (row, &xi) in m.iter().zip(x) {
        if xi != 0.0 {
            for (yj, &mij) in y.iter_mut().zip(row) {
                *yj += mij * xi;
            }
        }
    }
    y
}

fn normalize(x: &mut [f64]) -> f64 {
    let n = x.iter().map(|a| a * a).sum::<f64>().sqrt();
    if n > 0.0 {
        for a in x.iter_mut() {
            *a /= n;
        }
    }
    n
}

/// Removes the rounding drift toward the eigenvalue-1 direction.
fn sum_zero(mut x: Vec<f64>) -> Vec<f64> {
    let mean = x.iter().sum::<f64>() / x.len() as f64;
    for a in &mut x {
        *a -= mean;
    }
    x
}

const ITERATIONS: usize = 400;

/// Limit point of the ring: the eigenvalue-1 left eigenvector of `S`.
fn limit_weights(m: &[Vec<f64>]) -> Vec<f64> {
    let mut l = vec![0.0; m.len()];
    l[0] = 1.0;
    for _ in 0..ITERATIONS {
        let next = left_apply(m, &l);
        let done = next.iter().zip(&l).all(|(a, b)| (a - b).abs() <= 1e-17);
        l = next;
        if done {
            break;
        }
    }
    l
}

/// Two functionals spanning the limit tangent plane: orthogonal iteration of
/// `S^T` on the sum-zero subspace (which `S^T` keeps, as `S 1 = 1`).
fn tangent_weights(m: &[Vec<f64>]) -> [Vec<f64>; 2] {
    let r = m.len();
    let mut a = vec![0.0; r];
    let mut b = vec![0.0; r];
    a[0] = -1.0;
    a[1] = 1.0;
    b[0] = -1.0;
    b[r - 1] = 1.0;
    if r > 3 {
        b[2] = 0.5;
        b[0] = -1.5;
    }
    for _ in 0..ITERATIONS {
        a = sum_zero(left_apply(m, &a));
        b = sum_zero(left_apply(m, &b));
        normalize(&mut a);
        let d: f64 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
        for (bj, aj) in b.iter_mut().zip(&a) {
            *bj -= d * aj;
        }
        normalize(&mut b);
    }
    [a, b]
}

fn combine(w: &[f64], ring: &[P3]) -> P3 {
    w.iter()
        .zip(ring)
        .fold([0.0; 3], |s, (&k, &p)| add(s, scale(p, k)))
}

/// The eigenvectors of each ring matrix met (its bits): a mesh has few
/// distinct ones and the iteration is most of the cost.
type Weights = HashMap<Vec<u64>, (Vec<f64>, [Vec<f64>; 2])>;

/// Limit point and unit normal of one sector of an all-quad cage (level >= 1).
fn sector_limit(cage: &Cage, s: &Sector, known: &mut Weights) -> Result<(P3, P3), LimitError> {
    let (ring, m) = ring_matrix(cage, s)?;
    let key = m.iter().flatten().map(|x| x.to_bits()).collect();
    let (point, [ta, tb]) = known
        .entry(key)
        .or_insert_with(|| (limit_weights(&m), tangent_weights(&m)));
    let point = combine(point, &ring);
    let n = cross(combine(ta, &ring), combine(tb, &ring));
    let len = dot(n, n).sqrt();
    if !(len > 0.0 && len.is_finite()) {
        return Err(LimitError::NoTangentPlane { vertex: s.v.index });
    }
    let v = ring[0];
    let mut area = [0.0; 3];
    for i in 0..s.faces.len() {
        let a = sub(ring[1 + i], v);
        let b = sub(ring[1 + (i + 1) % s.edges.len()], v);
        area = add(area, cross(a, b));
    }
    let sign = if dot(n, area) < 0.0 { -1.0 } else { 1.0 };
    Ok((point, scale(n, sign / len)))
}

/// Limit point and per-sector limit normals of every vertex of `cage`, in
/// [`Cage::vertex_ids`] order.
pub fn limit_points(cage: &Cage) -> Result<Vec<VertexLimit>, LimitError> {
    let fine = subdivide(cage)?;
    let fine_vertices: Vec<VertexId> = fine.vertex_ids().collect();
    let fine_faces: Vec<FaceId> = fine.face_ids().collect();
    // Child `k` of a face is built at its corner `k`, faces in cage order.
    let mut parent = Vec::with_capacity(fine_faces.len());
    let mut child_at: BTreeMap<VertexId, Vec<(FaceId, FaceId)>> = BTreeMap::new();
    for f in cage.face_ids() {
        let vs = cage.face_vertices(f)?;
        for &v in &vs {
            let child = fine_faces[parent.len()];
            child_at.entry(v).or_default().push((f, child));
            parent.push(f);
        }
    }
    let mut out = Vec::with_capacity(cage.vertex_count());
    let mut known = Weights::new();
    for (i, v) in cage.vertex_ids().enumerate() {
        let fv = fine_vertices[i];
        let mut sectors: Vec<SectorLimit> = Vec::new();
        let mut point = None;
        for &(f, child) in child_at.get(&v).map_or(&[][..], Vec::as_slice) {
            if sectors.iter().any(|s| s.faces.contains(&f)) {
                continue;
            }
            let s = sector(&fine, halfedge_from(&fine, child, fv)?)?;
            let (p, normal) = sector_limit(&fine, &s, &mut known)?;
            point.get_or_insert(p);
            let faces = s
                .faces
                .iter()
                .map(|c| parent[fine_faces.binary_search(c).expect("child")])
                .collect();
            sectors.push(SectorLimit { faces, normal });
        }
        out.push(VertexLimit {
            vertex: v,
            point: point.expect("vertex on a face"),
            sectors,
        });
    }
    Ok(out)
}

/// Uniform cubic B-spline basis at `t` in `[0, 1]`.
fn basis(t: f64) -> [f64; 4] {
    let s = 1.0 - t;
    [
        s * s * s / 6.0,
        (3.0 * t * t * t - 6.0 * t * t + 4.0) / 6.0,
        (-3.0 * t * t * t + 3.0 * t * t + 3.0 * t + 1.0) / 6.0,
        t * t * t / 6.0,
    ]
}

/// Evaluates a uniform bicubic B-spline patch (`cp[4 * j + i]`, `i` along `u`).
pub fn eval_bicubic(cp: &[P3; 16], u: f64, v: f64) -> P3 {
    let bu = basis(u);
    let bv = basis(v);
    let mut p = [0.0; 3];
    for (j, wv) in bv.iter().enumerate() {
        for (i, wu) in bu.iter().enumerate() {
            p = add(p, scale(cp[4 * j + i], wu * wv));
        }
    }
    p
}

/// In quad `g` holding edge `a`-`b`, the vertices next to `a` and to `b` on
/// the far side.
fn far_side(
    cage: &Cage,
    g: FaceId,
    a: VertexId,
    b: VertexId,
) -> Result<Option<[VertexId; 2]>, CageError> {
    let vs = cage.face_vertices(g)?;
    if vs.len() != 4 {
        return Ok(None);
    }
    let ia = vs.iter().position(|&x| x == a).expect("a on g");
    let ib = vs.iter().position(|&x| x == b).expect("b on g");
    let (na, nb) = if (ia + 1) % 4 == ib {
        (vs[(ia + 3) % 4], vs[(ib + 1) % 4])
    } else {
        (vs[(ia + 1) % 4], vs[(ib + 3) % 4])
    };
    Ok(Some([na, nb]))
}

/// The face other than `f` on edge `a`-`b` (`None` on a boundary).
fn across(cage: &Cage, f: FaceId, a: VertexId, b: VertexId) -> Result<Option<FaceId>, CageError> {
    let e = cage.edge_between(a, b).expect("edge");
    Ok(cage
        .edge_halfedges(e)?
        .into_iter()
        .map(|h| h.face)
        .find(|&g| g != f))
}

/// The 16 control points of the uniform bicubic B-spline patch that is exactly
/// the limit surface over quad `face` (`u` from its vertex 0 to 1, `v` from 0
/// to 3), or `None` when the face is not regular: a non-quad, a corner that is
/// an extraordinary vertex, a dart, a corner whose sector coefficient is not
/// 1/2, a crease touching the face other than along its sides, or a tagged
/// neighbour that changes an edge rule.
pub fn regular_patch(cage: &Cage, face: FaceId) -> Result<Option<[P3; 16]>, LimitError> {
    let q = cage.face_vertices(face)?;
    if q.len() != 4 {
        return Ok(None);
    }
    let edges = cage.face_edges(face)?;
    let side_crease: Vec<bool> = edges
        .iter()
        .map(|&e| cage.edge_tag(e).map(|t| t == EdgeTag::Crease))
        .collect::<Result<_, _>>()?;
    // Corner k sits between side k-1 (before) and side k (after).
    for k in 0..4 {
        let (before, after) = (side_crease[(k + 3) % 4], side_crease[k]);
        let tag = cage.vertex_tag(q[k])?;
        let s = sector(cage, halfedge_from(cage, face, q[k])?)?;
        let ok = match (before as u8 + after as u8, tag) {
            (0, VertexTag::Smooth) => s.faces.len() == 4 && s.edges.len() == 4,
            (1, VertexTag::Crease) => s.faces.len() == 2,
            (2, VertexTag::Corner) => s.faces.len() == 1 && coefficient(cage, &s, tag)? == 0.5,
            _ => false,
        };
        if !ok
            || s.faces
                .iter()
                .any(|&f| cage.face_vertices(f).map(|v| v.len() != 4).unwrap_or(true))
        {
            return Ok(None);
        }
        // A smooth edge from a smooth corner to a tagged neighbour takes that
        // neighbour's sector coefficient, which must be the regular 1/2.
        if tag == VertexTag::Smooth {
            for (i, &r) in s.edges.iter().enumerate() {
                let rt = cage.vertex_tag(r)?;
                if rt == VertexTag::Smooth || q.contains(&r) {
                    continue;
                }
                let rs = sector(cage, halfedge_from(cage, s.faces[i], r)?)?;
                if coefficient(cage, &rs, rt)? != 0.5 {
                    return Ok(None);
                }
            }
        }
    }
    let mut grid: [Option<VertexId>; 16] = [None; 16];
    let at = |i: usize, j: usize| 4 * j + i;
    grid[at(1, 1)] = Some(q[0]);
    grid[at(2, 1)] = Some(q[1]);
    grid[at(2, 2)] = Some(q[2]);
    grid[at(1, 2)] = Some(q[3]);
    // Side k runs q[k] -> q[k+1]; its far row in grid cells.
    let rows = [
        [at(1, 0), at(2, 0)],
        [at(3, 1), at(3, 2)],
        [at(2, 3), at(1, 3)],
        [at(0, 2), at(0, 1)],
    ];
    for k in 0..4 {
        if side_crease[k] {
            continue;
        }
        let (a, b) = (q[k], q[(k + 1) % 4]);
        let Some(g) = across(cage, face, a, b)? else {
            return Ok(None);
        };
        let Some([na, nb]) = far_side(cage, g, a, b)? else {
            return Ok(None);
        };
        grid[rows[k][0]] = Some(na);
        grid[rows[k][1]] = Some(nb);
    }
    // Diagonal cells: corner k, through the face across side k's far edge.
    let diag = [at(0, 0), at(3, 0), at(3, 3), at(0, 3)];
    for k in 0..4 {
        if side_crease[k] || side_crease[(k + 3) % 4] {
            continue;
        }
        let c = q[k];
        let below = grid[rows[k][0]].expect("row");
        let g = across(cage, face, c, q[(k + 1) % 4])?.expect("across");
        let Some(h) = across(cage, g, c, below)? else {
            return Ok(None);
        };
        // A smooth valence-4 corner has exactly four quads, so `h` also holds
        // the side neighbour and its far corner is the diagonal cell.
        let Some([_, n_below]) = far_side(cage, h, c, below)? else {
            return Ok(None);
        };
        grid[diag[k]] = Some(n_below);
    }
    let mut cp = [[f64::NAN; 3]; 16];
    for (c, g) in cp.iter_mut().zip(&grid) {
        if let Some(v) = g {
            *c = cage.point(*v)?;
        }
    }
    // Phantom rows across crease sides: P_far = 2 P_side - P_inner. Columns
    // of the real rows first, then whole crease rows, then leftover corners.
    let mirror = |cp: &mut [P3; 16], far: usize, side: usize, inner: usize| {
        if cp[far][0].is_nan() {
            cp[far] = sub(scale(cp[side], 2.0), cp[inner]);
        }
    };
    let columns = |cp: &mut [P3; 16], js: &[usize]| {
        for &j in js {
            if side_crease[3] {
                mirror(cp, at(0, j), at(1, j), at(2, j));
            }
            if side_crease[1] {
                mirror(cp, at(3, j), at(2, j), at(1, j));
            }
        }
    };
    columns(&mut cp, &[1, 2]);
    for i in 0..4 {
        if side_crease[0] {
            mirror(&mut cp, at(i, 0), at(i, 1), at(i, 2));
        }
        if side_crease[2] {
            mirror(&mut cp, at(i, 3), at(i, 2), at(i, 1));
        }
    }
    columns(&mut cp, &[0, 3]);
    if cp.iter().flatten().any(|c| !c.is_finite()) {
        return Ok(None);
    }
    Ok(Some(cp))
}
