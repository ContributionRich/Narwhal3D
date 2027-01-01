//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: exact edits of polysurfaces whose faces are planar and edges straight
//! (`cpp/polyhedron_edit.inc`), and RefitTrim's refit of a trimmed surface.
//!
//! * op 0 describes the polyhedron (its vertices, edges, faces with their planes and loops);
//! * op 1 / op 2 rebuild it with its vertices at new points (SolidPtOn): every face is
//!   rebuilt exactly by OCCT from its corners -- a plane where they stay coplanar; with op 2
//!   a four-sided face that does not is the exact bilinear surface through its corners;
//! * op 3 (RefitTrim) refits the one face of a trimmed surface so that the picked trimmed
//!   edge (`index`), which crosses the full U or V range of its surface, becomes an
//!   untrimmed boundary: params [tolerance, degree]. The new surface is an OCCT B-spline
//!   fit of the kept side (never facets), its degree in the fitting direction at least the
//!   original's and `degree`; report [that degree, largest distance from the original
//!   edge, new area, largest distance from the original surface]. DERIVED from the
//!   command's help (a trimmed edge across the full range becomes untrimmed, the max
//!   deviation is shown, Degree is not below the default); the sampled fit is OURS;
//! * op 4 folds a planar face about one of its straight edges (FoldFace): the face's plane
//!   turns exactly about the edge and the corners off the edge move to where the turned
//!   plane meets the planes of their other faces, so the neighbours keep their planes and
//!   are extended or trimmed. The fold math is here, the rebuild is op 1.
//! * op 6 folds a planar face about an axis through two points on it (FoldFace, MEASURED
//!   help "Pick the start of the folding axis ... Pick rotation angles for face A and B"):
//!   the axis splits the face into A (left of the axis direction seen from outside, OURS)
//!   and B; each turns exactly about the axis by its angle and the corners off the axis move
//!   to where the turned plane meets their other faces' planes. The new topology is built
//!   by the adapter from planar polygons (op 5). An axis along one edge of the face is op 4
//!   (the face is A); a face with holes is refused (not implemented yet).
//!
//! Curved faces and edges, and anything that would not be one valid closed solid, are
//! refused by reason (`ERROR_POLICY_REFUSED`, `*reason`), never approximated.
use crate::*;
use narwhal_detmath::DetMath;

extern "C" {
    fn narwhal_occt_adapter_polyhedron_edit(
        input: *const u8,
        length: usize,
        op: u32,
        index: u32,
        params: *const f64,
        param_count: usize,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        report: *mut f64,
        reason: *mut i32,
    ) -> i32;
}

pub const OP_DESCRIBE: u32 = 0;
pub const OP_REBUILD_PLANAR: u32 = 1;
pub const OP_REBUILD: u32 = 2;
pub const OP_REFIT_TRIM: u32 = 3;
pub const OP_FOLD_FACE: u32 = 4;
/// Internal (adapter): a solid from planar polygons (`poly_build`).
const OP_BUILD: u32 = 5;
pub const OP_FOLD_AXIS: u32 = 6;

/// Refusal reasons written to `*reason` with `ERROR_POLICY_REFUSED`.
pub const REASON_CURVED_FACE: i32 = 1;
pub const REASON_CURVED_EDGE: i32 = 2;
pub const REASON_NOT_PLANAR: i32 = 3;
pub const REASON_INVALID: i32 = 4;
pub const REASON_NOT_CLOSED: i32 = 5;
pub const REASON_NO_SUCH_FACE: i32 = 6;
pub const REASON_UNTRIMMED: i32 = 7;
pub const REASON_POINT_COUNT: i32 = 9;
pub const REASON_NOT_AN_EDGE_OF_FACE: i32 = 10;
pub const REASON_PLANES_DO_NOT_MEET: i32 = 11;
pub const REASON_INSIDE_OUT: i32 = 12;
pub const REASON_AXIS_OFF_FACE: i32 = 13;
pub const REASON_FACE_HAS_HOLES: i32 = 14;
/// RefitTrim: the edge does not cross the full U or V range of its surface.
pub const REASON_NOT_ACROSS: i32 = 20;
/// RefitTrim: the edge turns back in the direction it crosses.
pub const REASON_TURNS_BACK: i32 = 21;
/// RefitTrim: the face is not on exactly one side of the edge.
pub const REASON_NO_KEPT_SIDE: i32 = 22;
/// RefitTrim: the face has holes.
pub const REASON_HOLES: i32 = 23;
/// RefitTrim: the face has trims other than the picked edge.
pub const REASON_OTHER_TRIMS: i32 = 24;
/// RefitTrim: the B-spline fit failed.
pub const REASON_FIT_FAILED: i32 = 25;

type P3 = [f64; 3];

/// One face of a polyhedron description.
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub planar: bool,
    pub point: P3,
    /// Outward unit normal (planar faces).
    pub normal: P3,
    /// Loops of 0-based vertex indices, the outer first.
    pub loops: Vec<Vec<usize>>,
}

/// What op 0 describes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Polyhedron {
    pub vertices: Vec<P3>,
    /// (first vertex, last vertex, straight).
    pub edges: Vec<(usize, usize, bool)>,
    pub faces: Vec<Face>,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn u32(&mut self) -> Option<u32> {
        let (h, t) = self.0.split_first_chunk::<4>()?;
        self.0 = t;
        Some(u32::from_le_bytes(*h))
    }
    fn f64(&mut self) -> Option<f64> {
        let (h, t) = self.0.split_first_chunk::<8>()?;
        self.0 = t;
        Some(f64::from_le_bytes(*h))
    }
    fn p3(&mut self) -> Option<P3> {
        Some([self.f64()?, self.f64()?, self.f64()?])
    }
}

impl Polyhedron {
    /// Parses op 0's bytes; None when malformed.
    pub fn parse(bytes: &[u8]) -> Option<Polyhedron> {
        let mut r = Reader(bytes);
        let nv = r.u32()? as usize;
        let vertices = (0..nv).map(|_| r.p3()).collect::<Option<Vec<_>>>()?;
        let ne = r.u32()? as usize;
        let edges = (0..ne)
            .map(|_| Some((r.u32()? as usize, r.u32()? as usize, r.u32()? == 1)))
            .collect::<Option<Vec<_>>>()?;
        let nf = r.u32()? as usize;
        let mut faces = Vec::new();
        for _ in 0..nf {
            let planar = r.u32()? == 1;
            let (point, normal) = (r.p3()?, r.p3()?);
            let nl = r.u32()? as usize;
            let mut loops = Vec::new();
            for _ in 0..nl {
                let n = r.u32()? as usize;
                let l = (0..n)
                    .map(|_| r.u32().map(|v| v as usize))
                    .collect::<Option<Vec<_>>>()?;
                if l.iter().any(|v| *v >= nv) {
                    return None;
                }
                loops.push(l);
            }
            faces.push(Face {
                planar,
                point,
                normal,
                loops,
            });
        }
        (r.0.is_empty() && edges.iter().all(|e| e.0 < nv && e.1 < nv)).then_some(Polyhedron {
            vertices,
            edges,
            faces,
        })
    }

    fn scale(&self) -> f64 {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for p in &self.vertices {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        norm(sub(hi, lo)).max(1.0)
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
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn scaled(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn unit(a: P3) -> Option<P3> {
    let l = norm(a);
    (l > 1e-300 && l.is_finite()).then(|| scaled(a, 1.0 / l))
}

/// Newell's normal of a loop at `points` (not unit; its length is twice the area).
fn newell(points: &[P3], l: &[usize]) -> P3 {
    let mut n = [0.0; 3];
    for k in 0..l.len() {
        let (a, b) = (points[l[k]], points[l[(k + 1) % l.len()]]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    n
}

/// The point on three planes (point, normal), or None when they do not meet in one point.
fn meet(planes: [(P3, P3); 3]) -> Option<(P3, f64)> {
    let [(p0, n0), (p1, n1), (p2, n2)] = planes;
    let det = dot(n0, cross(n1, n2));
    if det.abs() <= 1e-9 || det.is_nan() {
        return None;
    }
    let (d0, d1, d2) = (dot(n0, p0), dot(n1, p1), dot(n2, p2));
    let x = add(
        add(scaled(cross(n1, n2), d0), scaled(cross(n2, n0), d1)),
        scaled(cross(n0, n1), d2),
    );
    Some((scaled(x, 1.0 / det), det.abs()))
}

/// No face may turn over: each face's new loop must still face its old normal's way.
pub fn faces_keep_their_side(p: &Polyhedron, points: &[P3]) -> bool {
    p.faces.iter().all(|f| {
        let Some(l) = f.loops.first() else {
            return true;
        };
        let (old, new) = (newell(&p.vertices, l), newell(points, l));
        dot(old, new) > 0.0
    })
}

/// FoldFace: the new vertex points of `p` with face `face` turned by `degrees` about its
/// edge `edge` (both 0-based). A positive angle moves the face's far side outward (along
/// its outward normal). Err: a refusal reason.
pub fn fold_points(p: &Polyhedron, face: usize, edge: usize, degrees: f64) -> Result<Vec<P3>, i32> {
    let f = p.faces.get(face).ok_or(REASON_NO_SUCH_FACE)?;
    if p.faces.iter().any(|f| !f.planar) {
        return Err(REASON_CURVED_FACE);
    }
    if p.edges.iter().any(|e| !e.2) {
        return Err(REASON_CURVED_EDGE);
    }
    let &(a, b, _) = p.edges.get(edge).ok_or(REASON_NOT_AN_EDGE_OF_FACE)?;
    let on_face = f.loops.iter().any(|l| {
        (0..l.len()).any(|k| {
            let (x, y) = (l[k], l[(k + 1) % l.len()]);
            (x, y) == (a, b) || (x, y) == (b, a)
        })
    });
    if !on_face || a == b || !degrees.is_finite() || degrees.abs() >= 180.0 {
        return Err(if on_face {
            REASON_INVALID
        } else {
            REASON_NOT_AN_EDGE_OF_FACE
        });
    }
    let origin = p.vertices[a];
    let u = unit(sub(p.vertices[b], origin)).ok_or(REASON_INVALID)?;
    let n = f.normal;
    // The in-plane direction from the edge into the face.
    let mut w = cross(n, u);
    let centre = f.loops[0]
        .iter()
        .fold([0.0; 3], |c, v| add(c, p.vertices[*v]));
    let centre = scaled(centre, 1.0 / f.loops[0].len() as f64);
    if dot(w, sub(centre, origin)) < 0.0 {
        w = scaled(w, -1.0);
    }
    let t = degrees.to_radians();
    let turned = sub(scaled(n, t.dcos()), scaled(w, t.dsin()));
    let scale = p.scale();
    let mut points = p.vertices.clone();
    let mut moved = std::collections::BTreeSet::new();
    for l in &f.loops {
        moved.extend(l.iter().copied().filter(|v| *v != a && *v != b));
    }
    for &v in &moved {
        let others: Vec<(P3, P3)> = p
            .faces
            .iter()
            .enumerate()
            .filter(|(i, g)| *i != face && g.loops.iter().any(|l| l.contains(&v)))
            .map(|(_, g)| (g.point, g.normal))
            .collect();
        let mut best: Option<(P3, f64)> = None;
        for i in 0..others.len() {
            for j in i + 1..others.len() {
                if let Some(m) = meet([(origin, turned), others[i], others[j]]) {
                    if best.is_none_or(|b| m.1 > b.1) {
                        best = Some(m);
                    }
                }
            }
        }
        let (x, _) = best.ok_or(REASON_PLANES_DO_NOT_MEET)?;
        // Every plane at the corner must pass through it (more than three faces meeting).
        if others
            .iter()
            .any(|(o, nn)| dot(sub(x, *o), *nn).abs() > 1e-9 * scale)
        {
            return Err(REASON_PLANES_DO_NOT_MEET);
        }
        points[v] = x;
    }
    if !faces_keep_their_side(p, &points) {
        return Err(REASON_INSIDE_OUT);
    }
    Ok(points)
}

/// What op 6 builds: new vertex points with the face loops (outer first) of every face.
#[derive(Clone, Debug, PartialEq)]
pub enum AxisFold {
    /// The axis is the face's edge `0`: op 4 with angle A.
    Edge(usize),
    /// A new topology: points and per-face loops.
    Split(Vec<P3>, Vec<Vec<Vec<usize>>>),
}

/// The corner of `others`' planes and `(origin, turned)`, checked against every plane.
fn corner(origin: P3, turned: P3, others: &[(P3, P3)], scale: f64) -> Result<P3, i32> {
    let mut best: Option<(P3, f64)> = None;
    for i in 0..others.len() {
        for j in i + 1..others.len() {
            if let Some(m) = meet([(origin, turned), others[i], others[j]]) {
                if best.is_none_or(|b| m.1 > b.1) {
                    best = Some(m);
                }
            }
        }
    }
    let (x, _) = best.ok_or(REASON_PLANES_DO_NOT_MEET)?;
    if others
        .iter()
        .any(|(o, nn)| dot(sub(x, *o), *nn).abs() > 1e-9 * scale)
    {
        return Err(REASON_PLANES_DO_NOT_MEET);
    }
    Ok(x)
}

/// FoldFace about the axis `a0`..`a1` on face `face`: face A (left of the axis, seen from
/// outside) turns `deg_a`, B turns `deg_b`; positive opens outward. Err: a refusal reason.
pub fn fold_axis(
    p: &Polyhedron,
    face: usize,
    a0: P3,
    a1: P3,
    deg_a: f64,
    deg_b: f64,
) -> Result<AxisFold, i32> {
    let f = p.faces.get(face).ok_or(REASON_NO_SUCH_FACE)?;
    if p.faces.iter().any(|f| !f.planar) {
        return Err(REASON_CURVED_FACE);
    }
    if p.edges.iter().any(|e| !e.2) {
        return Err(REASON_CURVED_EDGE);
    }
    if f.loops.len() != 1 {
        return Err(REASON_FACE_HAS_HOLES);
    }
    for d in [deg_a, deg_b] {
        if !d.is_finite() || d.abs() >= 180.0 {
            return Err(REASON_INVALID);
        }
    }
    let scale = p.scale();
    let eps = 1e-9 * scale;
    let n = f.normal;
    // The axis points, on the face's plane.
    let onto = |q: P3| sub(q, scaled(n, dot(sub(q, f.point), n)));
    for q in [a0, a1] {
        if dot(sub(q, f.point), n).abs() > 1e-7 * scale {
            return Err(REASON_AXIS_OFF_FACE);
        }
    }
    let (o, e) = (onto(a0), onto(a1));
    let u = unit(sub(e, o)).ok_or(REASON_INVALID)?;
    let w = cross(n, u); // into A
    let side = |q: P3| dot(sub(q, o), w);
    let outer = &f.loops[0];
    let m = outer.len();
    // An axis along one edge of the face: the old edge fold.
    for k in 0..m {
        let (x, y) = (outer[k], outer[(k + 1) % m]);
        if side(p.vertices[x]).abs() <= eps && side(p.vertices[y]).abs() <= eps {
            let edge = (p.edges.iter())
                .position(|&(a, b, _)| (a, b) == (x, y) || (a, b) == (y, x))
                .ok_or(REASON_INVALID)?;
            return Ok(AxisFold::Edge(edge));
        }
    }
    // The face's loop with the crossings inserted (new vertices after the old ones).
    let mut points = p.vertices.clone();
    let mut faces: Vec<Vec<Vec<usize>>> = p.faces.iter().map(|g| g.loops.clone()).collect();
    let mut lp: Vec<usize> = Vec::new();
    for k in 0..m {
        let (x, y) = (outer[k], outer[(k + 1) % m]);
        lp.push(x);
        let (sx, sy) = (side(p.vertices[x]), side(p.vertices[y]));
        if sx.abs() > eps && sy.abs() > eps && (sx > 0.0) != (sy > 0.0) {
            let t = sx / (sx - sy);
            let q = add(p.vertices[x], scaled(sub(p.vertices[y], p.vertices[x]), t));
            let v = points.len();
            points.push(q);
            lp.push(v);
            // Into the neighbour face(s) through this edge.
            for (g, loops) in faces.iter_mut().enumerate() {
                if g == face {
                    continue;
                }
                for l in loops.iter_mut() {
                    let c = l.len();
                    if let Some(i) = (0..c).find(|&i| {
                        (l[i], l[(i + 1) % c]) == (y, x) || (l[i], l[(i + 1) % c]) == (x, y)
                    }) {
                        l.insert(i + 1, v);
                    }
                }
            }
        }
    }
    let on: Vec<usize> = (0..lp.len())
        .filter(|&i| side(points[lp[i]]).abs() <= eps)
        .collect();
    let c = lp.len();
    if on.len() != 2 || (on[1] - on[0]) == 1 || (on[0] + c - on[1]) == 1 {
        return Err(REASON_AXIS_OFF_FACE);
    }
    let (i, j) = (on[0], on[1]);
    let half_a: Vec<usize> = (i..=j).map(|k| lp[k]).collect();
    let half_b: Vec<usize> = (j..i + c + 1).map(|k| lp[k % c]).collect();
    let probe = |h: &[usize]| side(points[h[1]]);
    let (ha, hb) = if probe(&half_a) > 0.0 {
        (half_a, half_b)
    } else {
        (half_b, half_a)
    };
    if probe(&ha) <= 0.0 || probe(&hb) >= 0.0 {
        return Err(REASON_AXIS_OFF_FACE);
    }
    let old = points.clone();
    for (half, deg, into) in [(&ha, deg_a, w), (&hb, deg_b, scaled(w, -1.0))] {
        let t = deg.to_radians();
        let turned = sub(scaled(n, t.dcos()), scaled(into, t.dsin()));
        for &v in half.iter().filter(|v| side(old[**v]).abs() > eps) {
            let others: Vec<(P3, P3)> = (p.faces.iter().enumerate())
                .filter(|(g, h)| *g != face && h.loops.iter().any(|l| l.contains(&v)))
                .map(|(_, h)| (h.point, h.normal))
                .collect();
            points[v] = corner(o, turned, &others, scale)?;
        }
    }
    // No face may turn over (A and B against the face's own normal).
    let mut normals: Vec<P3> = p.faces.iter().map(|g| g.normal).collect();
    faces[face] = vec![ha];
    faces.push(vec![hb]);
    normals.push(n);
    if !(faces.iter().zip(&normals)).all(|(l, nn)| dot(newell(&points, &l[0]), *nn) > 0.0) {
        return Err(REASON_INSIDE_OUT);
    }
    Ok(AxisFold::Split(points, faces))
}

/// op 5's parameters for `points` and `faces`.
fn build_params(points: &[P3], faces: &[Vec<Vec<usize>>]) -> Vec<f64> {
    let mut v = vec![points.len() as f64];
    v.extend(points.iter().flatten());
    v.push(faces.len() as f64);
    for f in faces {
        v.push(f.len() as f64);
        for l in f {
            v.push(l.len() as f64);
            v.extend(l.iter().map(|i| *i as f64));
        }
    }
    v
}

/// One adapter call through the two-pass buffer contract; (status, bytes).
fn adapter(
    input: &[u8],
    op: u32,
    index: u32,
    params: &[f64],
    format: u32,
    report: &mut [f64; 4],
    reason: &mut i32,
) -> Result<Vec<u8>, i64> {
    let call = |out: *mut u8, cap: usize, req: &mut usize, rep: &mut [f64; 4], why: &mut i32| unsafe {
        narwhal_occt_adapter_polyhedron_edit(
            input.as_ptr(),
            input.len(),
            op,
            index,
            if params.is_empty() {
                std::ptr::null()
            } else {
                params.as_ptr()
            },
            params.len(),
            format,
            out,
            cap,
            req,
            rep.as_mut_ptr(),
            why,
        )
    };
    let mut required = 0;
    let status = call(ptr::null_mut(), 0, &mut required, report, reason);
    if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
        return Err(adapter_error(status));
    }
    if required > MAX_BUFFER_BYTES {
        return Err(ERROR_LIMIT_EXCEEDED);
    }
    let mut out = vec![0u8; required];
    let status = call(out.as_mut_ptr(), out.len(), &mut required, report, reason);
    if status != ADAPTER_OK {
        return Err(adapter_error(status));
    }
    out.truncate(required);
    Ok(out)
}

/// The work of `narwhal_geometry_core_polyhedron_edit_v1`; Ok(empty): nothing changed.
pub fn polyhedron_edit(
    input: &[u8],
    op: u32,
    index: u32,
    params: &[f64],
    format: u32,
    report: &mut [f64; 4],
    reason: &mut i32,
) -> Result<Vec<u8>, i64> {
    let refuse = |reason: &mut i32, r: i32| {
        *reason = r;
        Err(ERROR_POLICY_REFUSED)
    };
    match op {
        OP_DESCRIBE | OP_REFIT_TRIM => adapter(input, op, index, params, format, report, reason),
        OP_REBUILD_PLANAR | OP_REBUILD => {
            let d = adapter(input, OP_DESCRIBE, 0, &[], format, report, reason)?;
            let p = Polyhedron::parse(&d).ok_or(ERROR_UNEXPECTED_FAILURE)?;
            if params.len() != 3 * p.vertices.len() {
                return refuse(reason, REASON_POINT_COUNT);
            }
            let points: Vec<P3> = params.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            if p.faces.iter().any(|f| !f.planar) {
                return refuse(reason, REASON_CURVED_FACE);
            }
            if p.edges.iter().any(|e| !e.2) {
                return refuse(reason, REASON_CURVED_EDGE);
            }
            if points == p.vertices {
                return Ok(Vec::new());
            }
            if !faces_keep_their_side(&p, &points) {
                return refuse(reason, REASON_INSIDE_OUT);
            }
            adapter(input, op, index, params, format, report, reason)
        }
        OP_FOLD_FACE => {
            let [edge, degrees] = params else {
                return Err(ERROR_INVALID_ARGUMENT);
            };
            if !(edge.is_finite() && *edge >= 0.0 && edge.fract() == 0.0) {
                return Err(ERROR_INVALID_ARGUMENT);
            }
            if *degrees == 0.0 {
                return Ok(Vec::new());
            }
            let d = adapter(input, OP_DESCRIBE, 0, &[], format, report, reason)?;
            let p = Polyhedron::parse(&d).ok_or(ERROR_UNEXPECTED_FAILURE)?;
            let points = match fold_points(&p, index as usize, *edge as usize, *degrees) {
                Ok(points) => points,
                Err(r) => return refuse(reason, r),
            };
            let flat: Vec<f64> = points.iter().flatten().copied().collect();
            adapter(input, OP_REBUILD_PLANAR, 0, &flat, format, report, reason)
        }
        OP_FOLD_AXIS => {
            let [x0, y0, z0, x1, y1, z1, deg_a, deg_b] = params else {
                return Err(ERROR_INVALID_ARGUMENT);
            };
            if params.iter().any(|v| !v.is_finite()) {
                return Err(ERROR_INVALID_ARGUMENT);
            }
            if *deg_a == 0.0 && *deg_b == 0.0 {
                return Ok(Vec::new());
            }
            let d = adapter(input, OP_DESCRIBE, 0, &[], format, report, reason)?;
            let p = Polyhedron::parse(&d).ok_or(ERROR_UNEXPECTED_FAILURE)?;
            let (a0, a1) = ([*x0, *y0, *z0], [*x1, *y1, *z1]);
            match fold_axis(&p, index as usize, a0, a1, *deg_a, *deg_b) {
                Ok(AxisFold::Edge(edge)) => polyhedron_edit(
                    input,
                    OP_FOLD_FACE,
                    index,
                    &[edge as f64, *deg_a],
                    format,
                    report,
                    reason,
                ),
                Ok(AxisFold::Split(points, faces)) => {
                    let flat = build_params(&points, &faces);
                    adapter(input, OP_BUILD, 0, &flat, format, report, reason)
                }
                Err(r) => refuse(reason, r),
            }
        }
        _ => Err(ERROR_INVALID_ARGUMENT),
    }
}

/// Polyhedron edit `op` (see the module) of BinTools `input`: face `index`, `params`
/// (`param_count` doubles), output at BinTools `format` (1..=4; op 0 writes its
/// description). Returns the bytes written (`capacity == 0`: the size needed; 0: nothing
/// changed) or a negative error; refusals are `ERROR_POLICY_REFUSED` with `*reason` set.
/// `report[4]`: op 1/2/4 [faces changed, bilinear faces, volume, 0]; op 3 [degree in the
/// fitting direction, edge deviation, new area, surface deviation].
/// # Safety
/// `input` readable for `length`, `params` for `param_count` doubles, `output` writable for
/// `capacity`, `report` for 4 doubles, `reason` writable.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_polyhedron_edit_v1(
    input: *const u8,
    length: usize,
    op: u32,
    index: u32,
    params: *const f64,
    param_count: usize,
    format: u32,
    output: *mut u8,
    capacity: usize,
    report: *mut f64,
    reason: *mut i32,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(params, param_count)
        || (param_count != 0 && params.is_null())
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(input, length, output, capacity)
        || report.is_null()
        || reason.is_null()
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let input = unsafe { std::slice::from_raw_parts(input, length) };
        let params = if param_count == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(params, param_count) }
        };
        let mut rep = [0.0f64; 4];
        let mut why = 0i32;
        let result = polyhedron_edit(input, op, index, params, format, &mut rep, &mut why);
        unsafe {
            std::ptr::copy_nonoverlapping(rep.as_ptr(), report, 4);
            *reason = why;
        }
        match result {
            Ok(bytes) => {
                if capacity != 0 {
                    if bytes.len() > capacity {
                        return ERROR_BUFFER_TOO_SMALL;
                    }
                    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
                }
                bytes.len() as i64
            }
            Err(e) => e,
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

extern "C" {
    #[cfg(any(test, feature = "test-fixtures"))]
    fn narwhal_occt_adapter_polyhedron_fixture(
        kind: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites): a polyhedron edit input, BinTools v3 (kinds in
/// `cpp/polyhedron_edit.inc`). Returns the byte count (`capacity == 0`: the size needed).
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_polyhedron_fixture_v1(
    kind: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 6 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status =
        unsafe { narwhal_occt_adapter_polyhedron_fixture(kind, output, capacity, &mut required) };
    if status == ADAPTER_OK || (status == ADAPTER_BUFFER_TOO_SMALL && capacity == 0) {
        required as i64
    } else {
        adapter_error(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(kind: u32) -> Vec<u8> {
        let n = unsafe { narwhal_geometry_core_polyhedron_fixture_v1(kind, ptr::null_mut(), 0) };
        assert!(n > 0, "{n}");
        let mut b = vec![0u8; n as usize];
        assert_eq!(
            unsafe { narwhal_geometry_core_polyhedron_fixture_v1(kind, b.as_mut_ptr(), b.len()) },
            n
        );
        b
    }

    fn edit(input: &[u8], op: u32, index: u32, params: &[f64]) -> Result<(Vec<u8>, [f64; 4]), i32> {
        let (mut report, mut reason) = ([0.0; 4], 0);
        match polyhedron_edit(input, op, index, params, 3, &mut report, &mut reason) {
            Ok(b) => Ok((b, report)),
            Err(e) => {
                assert_eq!(e, ERROR_POLICY_REFUSED, "status {e}, reason {reason}");
                Err(reason)
            }
        }
    }

    fn describe(b: &[u8]) -> Polyhedron {
        Polyhedron::parse(&edit(b, OP_DESCRIBE, 0, &[]).unwrap().0).unwrap()
    }

    fn inspect(b: &[u8]) -> NarwhalBrepInspectionV1 {
        let mut i = NarwhalBrepInspectionV1 {
            struct_size: size_of::<NarwhalBrepInspectionV1>() as u32,
            abi_version: 1,
            ..Default::default()
        };
        assert_eq!(
            unsafe { narwhal_geometry_core_inspect_brep(b.as_ptr(), b.len(), &mut i) },
            0
        );
        i
    }

    fn angle(a: P3, b: P3) -> f64 {
        (dot(a, b) / (norm(a) * norm(b)))
            .clamp(-1.0, 1.0)
            .dacos()
            .to_degrees()
    }

    /// The face of `p` whose plane has outward normal `n`, and its index.
    fn face_with(p: &Polyhedron, n: P3) -> usize {
        p.faces
            .iter()
            .position(|f| angle(f.normal, n) < 1e-9)
            .unwrap()
    }

    /// The edge joining two vertices at `a` and `b`.
    fn edge_at(p: &Polyhedron, a: P3, b: P3) -> usize {
        let at = |q: P3| {
            p.vertices
                .iter()
                .position(|v| norm(sub(*v, q)) < 1e-9)
                .unwrap()
        };
        let (a, b) = (at(a), at(b));
        p.edges
            .iter()
            .position(|e| (e.0, e.1) == (a, b) || (e.0, e.1) == (b, a))
            .unwrap()
    }

    /// #1726: the box's -y side folded 10 degrees about its bottom edge: the dihedral with the
    /// bottom changes by exactly 10 degrees, the top and sides keep their planes, and the
    /// solid stays closed and valid with only planes.
    #[test]
    fn fold_box_side_by_ten_degrees() {
        let b = fixture(0);
        let p = describe(&b);
        let side = face_with(&p, [0.0, -1.0, 0.0]);
        let bottom = face_with(&p, [0.0, 0.0, -1.0]);
        let axis = edge_at(&p, [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
        let (out, report) = edit(&b, OP_FOLD_FACE, side as u32, &[axis as f64, 10.0]).unwrap();
        let q = describe(&out);
        assert_eq!(q.faces.len(), 6);
        let i = inspect(&out);
        assert_eq!((i.valid, i.airtight), (1, 1));
        assert_eq!(i.plane_faces, 6, "six planes");
        // Folded outward: the inside dihedral with the bottom opens from 90 to 100 degrees.
        let folded = q
            .faces
            .iter()
            .find(|f| {
                angle(f.normal, [0.0, -1.0, 0.0]) > 1.0 && angle(f.normal, [0.0, -1.0, 0.0]) < 20.0
            })
            .unwrap();
        let dihedral = |a: P3, b: P3| 180.0 - angle(a, b);
        let before = dihedral(p.faces[side].normal, p.faces[bottom].normal);
        let after = dihedral(folded.normal, [0.0, 0.0, -1.0]);
        assert!((after - before - 10.0).abs() < 1e-9, "{before} -> {after}");
        assert!((angle(folded.normal, [0.0, -1.0, 0.0]) - 10.0).abs() < 1e-9);
        // The top keeps z = 10: extended to meet the turned face.
        let top = q
            .faces
            .iter()
            .find(|f| angle(f.normal, [0.0, 0.0, 1.0]) < 1e-9)
            .unwrap();
        assert!((top.point[2] - 10.0).abs() < 1e-9);
        let volume = 1000.0 + 0.5 * 10.0 * 10.0 * 10.0 * 10f64.to_radians().dtan();
        assert!((i.volume - volume).abs() < 1e-7, "{} vs {volume}", i.volume);
        assert_eq!(
            report[0], 4.0,
            "the side, the top and the two sides at x = 0 and 10"
        );
    }

    /// Curved faces are refused by name; an edge of another face is refused; 0 degrees
    /// changes nothing.
    /// FoldFace about an axis across the box's top (x = 5, along +y): the top splits into A
    /// (x < 5, left of the axis seen from outside) and B, each turned exactly; seven planes,
    /// airtight, the volume in closed form.
    #[test]
    fn fold_top_about_an_axis_into_a_and_b() {
        let b = fixture(0);
        let p = describe(&b);
        let top = face_with(&p, [0.0, 0.0, 1.0]);
        let axis = [5.0, 0.0, 10.0, 5.0, 10.0, 10.0];
        for (da, db) in [(10.0, 10.0), (10.0, -20.0)] {
            let mut params = axis.to_vec();
            params.extend([da, db]);
            let (out, report) = edit(&b, OP_FOLD_AXIS, top as u32, &params).unwrap();
            let i = inspect(&out);
            assert_eq!((i.valid, i.airtight), (1, 1), "{da} {db}");
            assert_eq!(i.plane_faces, 7, "{da} {db}: seven planes");
            let ta = |d: f64| d.to_radians().dtan();
            let volume = 1000.0 + 125.0 * ta(da) + 125.0 * ta(db);
            assert!((i.volume - volume).abs() < 1e-7, "{} vs {volume}", i.volume);
            assert_eq!(report[0], 7.0);
            let q = describe(&out);
            // A rises toward x = 0 by its angle: its normal tilts toward +x.
            let want_a = [da.to_radians().dsin(), 0.0, da.to_radians().dcos()];
            assert!(q.faces.iter().any(|f| angle(f.normal, want_a) < 1e-9), "A");
            let want_b = [-db.to_radians().dsin(), 0.0, db.to_radians().dcos()];
            assert!(q.faces.iter().any(|f| angle(f.normal, want_b) < 1e-9), "B");
        }
        // An axis along an edge of the face is the edge fold (the face is A).
        let (out, _) = edit(
            &b,
            OP_FOLD_AXIS,
            top as u32,
            &[0.0, 0.0, 10.0, 10.0, 0.0, 10.0, 10.0, 99.0],
        )
        .unwrap();
        assert_eq!(inspect(&out).plane_faces, 6);
        // Off the face's plane, or not across it: refused by reason.
        assert_eq!(
            edit(
                &b,
                OP_FOLD_AXIS,
                top as u32,
                &[5.0, 0.0, 11.0, 5.0, 10.0, 11.0, 10.0, 10.0]
            ),
            Err(REASON_AXIS_OFF_FACE)
        );
        assert_eq!(
            edit(
                &b,
                OP_FOLD_AXIS,
                top as u32,
                &[20.0, 0.0, 10.0, 20.0, 10.0, 10.0, 10.0, 10.0]
            ),
            Err(REASON_AXIS_OFF_FACE)
        );
    }

    #[test]
    fn fold_refuses_curved_faces_and_foreign_edges() {
        let c = fixture(1);
        let p = describe(&c);
        let side = p.faces.iter().position(|f| !f.planar).unwrap();
        assert_eq!(
            edit(&c, OP_FOLD_FACE, side as u32, &[0.0, 10.0]),
            Err(REASON_CURVED_FACE)
        );
        let b = fixture(0);
        let p = describe(&b);
        let side = face_with(&p, [0.0, -1.0, 0.0]);
        let far = edge_at(&p, [0.0, 10.0, 0.0], [10.0, 10.0, 0.0]);
        assert_eq!(
            edit(&b, OP_FOLD_FACE, side as u32, &[far as f64, 10.0]),
            Err(REASON_NOT_AN_EDGE_OF_FACE)
        );
        assert_eq!(
            edit(&b, OP_FOLD_FACE, side as u32, &[0.0, 0.0]).unwrap().0,
            Vec::<u8>::new()
        );
    }

    /// #1723: a top corner of the box up 1 along z: its three faces are rebuilt -- the two
    /// sides stay planes (the corner moves within them), the top becomes the exact bilinear
    /// surface through its corners -- and the solid stays closed. Planar-only rebuild refuses
    /// the same move by name.
    #[test]
    fn solid_point_up_one_rebuilds_its_faces() {
        let b = fixture(0);
        let p = describe(&b);
        let k = p
            .vertices
            .iter()
            .position(|v| norm(sub(*v, [10.0, 10.0, 10.0])) < 1e-9)
            .unwrap();
        let mut pts: Vec<f64> = p.vertices.iter().flatten().copied().collect();
        pts[3 * k + 2] += 1.0;
        let (out, report) = edit(&b, OP_REBUILD, 0, &pts).unwrap();
        let i = inspect(&out);
        assert_eq!((i.valid, i.airtight), (1, 1));
        assert_eq!(report[0], 3.0);
        assert_eq!(report[1], 1.0);
        assert_eq!((i.face_count, i.plane_faces, i.bspline_faces), (6, 5, 1));
        // The bilinear top over the 10 x 10 square adds the mean of its corner heights, 1/4.
        assert!((i.volume - (1000.0 + 25.0)).abs() < 1e-6, "{}", i.volume);
        assert_eq!(edit(&b, OP_REBUILD_PLANAR, 0, &pts), Err(REASON_NOT_PLANAR));
        // A move that keeps the faces planar stays all planes: the whole top up 1.
        let mut up = p.vertices.iter().flatten().copied().collect::<Vec<f64>>();
        for (v, q) in p.vertices.iter().enumerate() {
            if q[2] > 5.0 {
                up[3 * v + 2] += 1.0;
            }
        }
        let (out, report) = edit(&b, OP_REBUILD_PLANAR, 0, &up).unwrap();
        assert_eq!(report[1], 0.0);
        assert!((inspect(&out).volume - 1100.0).abs() < 1e-7);
        assert_eq!(edit(&b, OP_REBUILD, 0, &pts[..3]), Err(REASON_POINT_COUNT));
        let c = fixture(1);
        let q = describe(&c);
        let flat: Vec<f64> = q.vertices.iter().flatten().map(|x| x + 1.0).collect();
        assert_eq!(edit(&c, OP_REBUILD, 0, &flat), Err(REASON_CURVED_FACE));
    }

    /// A pyramid's apex is where four faces meet; moving it keeps the triangles planar.
    #[test]
    fn pyramid_apex_moves_with_planar_triangles() {
        let b = fixture(4);
        let p = describe(&b);
        let k = p.vertices.iter().position(|v| v[2] > 1.0).unwrap();
        let mut pts: Vec<f64> = p.vertices.iter().flatten().copied().collect();
        pts[3 * k] += 0.5;
        pts[3 * k + 2] += 1.0;
        let (out, report) = edit(&b, OP_REBUILD_PLANAR, 0, &pts).unwrap();
        assert_eq!(report[0], 4.0);
        assert!((inspect(&out).volume - 4.0 * 3.0 / 3.0).abs() < 1e-9);
    }

    /// One edit's result: the shape and its report, or the refusal reason.
    type Edited = Result<(Vec<u8>, [f64; 4]), i32>;

    /// The fixture's edges, each tried as RefitTrim's edge: (index, result).
    fn refit_each(b: &[u8], degree: f64) -> Vec<(u32, Edited)> {
        let n = inspect(b).edge_count as u32;
        (0..n)
            .map(|e| (e, edit(b, OP_REFIT_TRIM, e, &[0.001, degree])))
            .collect()
    }

    /// RefitTrim (DERIVED from its help): on the flat patch trimmed by u(v) across the full
    /// V range, the trim is the only edge that refits; the result is one untrimmed B-spline
    /// face of the kept side's exact area 8 (1 - 0.35) = 5.2, every edge of which is then
    /// refused as not trimmed. The boundary edges are refused by name.
    #[test]
    fn refit_trim_flat_patch_becomes_untrimmed_with_its_area() {
        let all = refit_each(&fixture(6), 0.0);
        let made: Vec<_> = all
            .iter()
            .filter_map(|(e, r)| r.as_ref().ok().map(|r| (*e, r)))
            .collect();
        assert_eq!(made.len(), 1, "{all:?}");
        let (out, report) = made[0].1;
        assert!((report[2] - 5.2).abs() < 1e-6, "{report:?}");
        assert!(report[1] <= 1e-4 && report[3] < 1e-9, "{report:?}");
        assert_eq!(report[0], 3.0, "the patch's own degree");
        let i = inspect(out);
        assert_eq!((i.valid, i.face_count, i.bspline_faces), (1, 1, 1), "{i:?}");
        let mut reasons: Vec<i32> = all.iter().filter_map(|(_, r)| r.clone().err()).collect();
        reasons.sort_unstable();
        // u = 1, v = 0 and v = 1 lie on the patch's own boundary: not trims.
        assert_eq!(reasons, vec![REASON_UNTRIMMED; 3]);
        for (_, r) in refit_each(out, 0.0) {
            assert_eq!(
                r.map(|_| ()),
                Err(REASON_UNTRIMMED),
                "the refit face is untrimmed"
            );
        }
    }

    /// On the curved patch the refit stays within the tolerance of the original surface and
    /// edge; Degree raises the fitting direction's degree and never lowers it.
    #[test]
    fn refit_trim_curved_patch_within_tolerance_and_degree() {
        let d = fixture(5);
        let trim = refit_each(&d, 0.0)
            .into_iter()
            .find(|(_, r)| r.is_ok())
            .expect("the trim refits")
            .0;
        let (out, report) = edit(&d, OP_REFIT_TRIM, trim, &[0.001, 0.0]).unwrap();
        assert!(report[1] <= 0.001 && report[3] <= 0.001, "{report:?}");
        assert_eq!(inspect(&out).bspline_faces, 1);
        let (_, r5) = edit(&d, OP_REFIT_TRIM, trim, &[0.001, 5.0]).unwrap();
        assert!(r5[0] >= 5.0, "{r5:?}");
        let (_, r1) = edit(&d, OP_REFIT_TRIM, trim, &[0.001, 1.0]).unwrap();
        assert!(r1[0] >= 3.0, "{r1:?}");
    }

    /// Refused by name: the disc's circle (does not cross a full range), a face of a
    /// polysurface (the cylinder), a missing edge.
    #[test]
    fn refit_trim_refusals() {
        assert_eq!(
            edit(&fixture(2), OP_REFIT_TRIM, 0, &[0.001, 0.0]).map(|_| ()),
            Err(REASON_NOT_ACROSS)
        );
        assert_eq!(
            edit(&fixture(1), OP_REFIT_TRIM, 0, &[0.001, 0.0]).map(|_| ()),
            Err(REASON_NO_SUCH_FACE)
        );
        assert_eq!(
            edit(&fixture(6), OP_REFIT_TRIM, 9, &[0.001, 0.0]).map(|_| ()),
            Err(REASON_NOT_AN_EDGE_OF_FACE)
        );
    }
}
