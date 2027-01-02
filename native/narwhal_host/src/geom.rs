// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact geometry for command effects, in openNURBS conventions (homogeneous CVs,
//! `order + count - 2` knots, curve domains = arc length as the reference application makes them):
//!
//! * circle: rational degree 2, 9 CVs, corner weights sqrt(2)/2 (as the reference application);
//! * arc: rational degree 2, one quadratic segment per <= 90 degrees;
//! * rectangle: closed degree-1 curve, 5 CVs;
//! * box: a closed brep of 6 planar bilinear faces with 12 line edges.
//!
//! Transforms act on control points, so they stay exact (translation is affine:
//! homogeneous CVs move by `w * v`).

use crate::document::{Face, Geometry, NurbsCurve, NurbsSurface};
use crate::tess::P3;

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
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
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> Option<P3> {
    let n = len(a);
    (n > 1e-12).then(|| mul(a, 1.0 / n))
}

fn hcv(out: &mut Vec<f64>, p: P3, w: f64) {
    out.extend_from_slice(&[p[0] * w, p[1] * w, p[2] * w, w]);
}

/// Rational quadratic arc about `c` in the frame (x, y), radius `r`, from angle 0 to
/// `sweep` (0 < sweep <= 2 pi). Domain [0, r * sweep].
pub(crate) fn arc_curve(c: P3, x: P3, y: P3, r: f64, sweep: f64) -> NurbsCurve {
    let n = (sweep / std::f64::consts::FRAC_PI_2 - 1e-9).ceil().max(1.0) as usize;
    let phi = sweep / n as f64;
    let w = (phi / 2.0).cos();
    let at = |t: f64, rr: f64| add(c, add(mul(x, rr * t.cos()), mul(y, rr * t.sin())));
    let mut cvs = Vec::new();
    for i in 0..n {
        let t0 = phi * i as f64;
        if i == 0 {
            hcv(&mut cvs, at(t0, r), 1.0);
        }
        hcv(&mut cvs, at(t0 + phi / 2.0, r / w), w);
        hcv(&mut cvs, at(t0 + phi, r), 1.0);
    }
    let seg = r * phi;
    let mut knots = vec![0.0, 0.0];
    for i in 1..n {
        knots.extend([seg * i as f64; 2]);
    }
    knots.extend([seg * n as f64; 2]);
    NurbsCurve {
        order: 3,
        knots,
        cvs,
        rational: true,
    }
}

/// Full circle: 4 quadratic segments, 9 CVs (the first equals the last).
pub fn circle(c: P3, r: f64, x: P3, y: P3) -> NurbsCurve {
    arc_curve(c, x, y, r, std::f64::consts::TAU)
}

/// Arc from `start` through `mid` to `end` (the 3-point circle's arc), or `None`
/// for collinear points.
pub fn arc3(start: P3, mid: P3, end: P3) -> Option<NurbsCurve> {
    let (a, b) = (sub(mid, start), sub(end, start));
    let n = cross(a, b);
    let nn = dot(n, n);
    if nn < 1e-24 {
        return None;
    }
    // Circumcentre of the triangle.
    let c = add(
        start,
        mul(
            add(mul(cross(b, n), dot(a, a)), mul(cross(n, a), dot(b, b))),
            0.5 / nn,
        ),
    );
    let x = unit(sub(start, c))?;
    let y = unit(cross(unit(n)?, x))?;
    let r = len(sub(start, c));
    let ang = |p: P3| {
        let v = sub(p, c);
        let t = dot(v, y).atan2(dot(v, x));
        if t < 0.0 {
            t + std::f64::consts::TAU
        } else {
            t
        }
    };
    // `y` is oriented so the arc runs counter-clockwise from start through mid.
    let (tm, te) = (ang(mid), ang(end));
    debug_assert!(tm < te);
    Some(arc_curve(c, x, y, r, te))
}

/// Closed degree-1 curve through the corners and back to the first.
pub fn polyline(points: &[P3]) -> NurbsCurve {
    let mut cvs = Vec::new();
    let mut knots = vec![0.0];
    for (i, p) in points.iter().enumerate() {
        hcv(&mut cvs, *p, 1.0);
        if i > 0 {
            let d = len(sub(*p, points[i - 1]));
            knots.push(knots[i - 1] + d);
        }
    }
    NurbsCurve {
        order: 2,
        knots,
        cvs,
        rational: false,
    }
}

pub fn rectangle(c: [P3; 4]) -> NurbsCurve {
    polyline(&[c[0], c[1], c[2], c[3], c[0]])
}

fn line(a: P3, b: P3) -> NurbsCurve {
    polyline(&[a, b])
}

/// Planar bilinear face over the quad `q` (counter-clockwise seen from outside).
fn quad_face(q: [P3; 4]) -> Face {
    let (du, dv) = (len(sub(q[1], q[0])), len(sub(q[3], q[0])));
    let mut cvs = Vec::new();
    // Index (i * count[1] + j): i along u (q0 -> q1), j along v (q0 -> q3).
    for p in [q[0], q[3], q[1], q[2]] {
        hcv(&mut cvs, p, 1.0);
    }
    Face {
        surface: NurbsSurface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, du], vec![0.0, dv]],
            cvs,
            rational: false,
        },
        planar: true,
        outer_loop: (0..4).map(|i| line(q[i], q[(i + 1) % 4])).collect(),
        inner_loops: Vec::new(),
        uv_loops: Vec::new(),
    }
}

/// The display face of a planar surface on four corners (the document keeps the
/// exact openNURBS planar face).
pub fn planar_quad(c: [P3; 4]) -> Geometry {
    Geometry::Brep {
        faces: vec![quad_face(c)],
        edges: (0..4).map(|i| line(c[i], c[(i + 1) % 4])).collect(),
    }
}

pub fn cross3(a: P3, b: P3) -> P3 {
    cross(a, b)
}

/// Box on the base corners `c1`, `c2` (projected into the CPlane `x`, `y`) with
/// `height` along `z` (negative: below the base).
/// The box's 8 corners in openNURBS `ON_BrepBox` order: the bottom four counter-clockwise
/// about the height direction (so the brep's faces point outward), then the top four.
pub fn box_corners(c1: P3, c2: P3, height: f64, x: P3, y: P3, z: P3) -> Option<[P3; 8]> {
    let d = sub(c2, c1);
    let (dx, dy) = (mul(x, dot(d, x)), mul(y, dot(d, y)));
    let h = mul(z, height);
    if len(dx) < 1e-12 || len(dy) < 1e-12 || height.abs() < 1e-12 {
        return None;
    }
    let mut b = [c1, add(c1, dx), add(add(c1, dx), dy), add(c1, dy)];
    if dot(cross(dx, dy), h) < 0.0 {
        b.swap(1, 3);
    }
    let t = b.map(|p| add(p, h));
    Some([b[0], b[1], b[2], b[3], t[0], t[1], t[2], t[3]])
}

pub fn boxed(c1: P3, c2: P3, height: f64, x: P3, y: P3, z: P3) -> Option<Geometry> {
    let d = sub(c2, c1);
    let (dx, dy) = (mul(x, dot(d, x)), mul(y, dot(d, y)));
    let h = mul(z, height);
    if len(dx) < 1e-12 || len(dy) < 1e-12 || height.abs() < 1e-12 {
        return None;
    }
    let b = [c1, add(c1, dx), add(add(c1, dx), dy), add(c1, dy)];
    let t = b.map(|p| add(p, h));
    // Orient faces outward whatever the signs of the extents.
    let outward = dot(cross(dx, dy), h) > 0.0;
    let mut quads = vec![
        [b[0], b[3], b[2], b[1]],
        [t[0], t[1], t[2], t[3]],
        [b[0], b[1], t[1], t[0]],
        [b[1], b[2], t[2], t[1]],
        [b[2], b[3], t[3], t[2]],
        [b[3], b[0], t[0], t[3]],
    ];
    if !outward {
        for q in &mut quads {
            q.reverse();
        }
    }
    let mut edges = Vec::new();
    for i in 0..4 {
        edges.push(line(b[i], b[(i + 1) % 4]));
        edges.push(line(t[i], t[(i + 1) % 4]));
        edges.push(line(b[i], t[i]));
    }
    Some(Geometry::Brep {
        faces: quads.into_iter().map(quad_face).collect(),
        edges,
    })
}

fn move_cvs(cvs: &mut [f64], v: P3) {
    for h in cvs.chunks_exact_mut(4) {
        for k in 0..3 {
            h[k] += h[3] * v[k];
        }
    }
}

/// Exact translation of any geometry by `v` (an OCCT master refuses by name).
pub fn translate(g: &mut Geometry, v: P3) -> Result<(), String> {
    match g {
        Geometry::Solid(s) => *s = crate::exact::translate(s, v)?,
        Geometry::Instance(parts) => {
            for (p, _) in parts {
                translate(p, v)?;
            }
        }
        Geometry::Annotation {
            lines,
            text,
            strokes,
            mask,
        } => {
            for q in lines
                .iter_mut()
                .chain(strokes.iter_mut())
                .flatten()
                .chain(mask.iter_mut().flat_map(|m| &mut m.corners))
                .chain(text.iter_mut().map(|t| &mut t.0))
            {
                *q = add(*q, v);
            }
        }
        Geometry::Point(p) => *p = add(*p, v),
        Geometry::Points(ps) => ps.iter_mut().for_each(|p| *p = add(*p, v)),
        Geometry::Curve(c) => move_cvs(&mut c.cvs, v),
        Geometry::Brep { faces, edges } => {
            for f in faces {
                move_cvs(&mut f.surface.cvs, v);
                for e in f
                    .outer_loop
                    .iter_mut()
                    .chain(f.inner_loops.iter_mut().flatten())
                {
                    move_cvs(&mut e.cvs, v);
                }
            }
            for e in edges {
                move_cvs(&mut e.cvs, v);
            }
        }
        Geometry::Mesh { vertices, .. } => {
            for p in vertices {
                *p = add(*p, v);
            }
        }
        Geometry::SubD(d) => transform_subd(std::sync::Arc::make_mut(d), &translation(v)),
    }
    Ok(())
}

/// Row-major 4x4 of a pure translation.
pub fn translation(v: P3) -> [f64; 16] {
    [
        1.0, 0.0, 0.0, v[0], 0.0, 1.0, 0.0, v[1], 0.0, 0.0, 1.0, v[2], 0.0, 0.0, 0.0, 1.0,
    ]
}

/// Row-major 4x4 from command_core's affine columns `[x, y, z, translation]`.
pub fn from_columns(c: [[f64; 3]; 4]) -> [f64; 16] {
    let mut m = [0.0; 16];
    for r in 0..3 {
        for (k, col) in c.iter().enumerate() {
            m[4 * r + k] = col[r];
        }
    }
    m[15] = 1.0;
    m
}

/// Row-major 4x4 from a 3x4 row-major affine.
pub fn from_rows(r: [[f64; 4]; 3]) -> [f64; 16] {
    let mut m = [0.0; 16];
    for (i, row) in r.iter().enumerate() {
        m[4 * i..4 * i + 4].copy_from_slice(row);
    }
    m[15] = 1.0;
    m
}

pub fn apply(m: &[f64; 16], p: P3) -> P3 {
    let r = |i: usize| m[4 * i] * p[0] + m[4 * i + 1] * p[1] + m[4 * i + 2] * p[2] + m[4 * i + 3];
    [r(0), r(1), r(2)]
}

/// A drawn SubD under an affine map: the limit surface of the moved cage is the moved
/// limit surface. Normals go by the inverse transpose (the cofactor matrix with the
/// determinant's sign); a mirror also turns the triangles' winding.
fn transform_subd(d: &mut narwhal_subd_core::DisplayMesh, m: &[f64; 16]) {
    let row = |i: usize| [m[4 * i], m[4 * i + 1], m[4 * i + 2]];
    let cross = |a: P3, b: P3| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let cofactor = [
        cross(row(1), row(2)),
        cross(row(2), row(0)),
        cross(row(0), row(1)),
    ];
    let det: f64 = (0..3).map(|k| row(0)[k] * cofactor[0][k]).sum();
    for p in &mut d.positions {
        *p = apply(m, *p);
    }
    for p in d.edges.iter_mut().flat_map(|e| &mut e.points) {
        *p = apply(m, *p);
    }
    for n in &mut d.normals {
        let q = [0, 1, 2].map(|i| (0..3).map(|k| cofactor[i][k] * n[k]).sum::<f64>());
        let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt();
        *n = if len > 0.0 {
            q.map(|c| c / len.copysign(det))
        } else {
            q
        };
    }
    if det < 0.0 {
        for t in &mut d.triangles {
            t.swap(1, 2);
        }
    }
}

/// Homogeneous control points under an AFFINE map: exact for rational NURBS (the
/// weights are unchanged; `x*w` maps linearly plus the translation times `w`).
fn xform_cvs(cvs: &mut [f64], m: &[f64; 16]) {
    for h in cvs.chunks_exact_mut(4) {
        let (x, y, z, w) = (h[0], h[1], h[2], h[3]);
        for i in 0..3 {
            h[i] = m[4 * i] * x + m[4 * i + 1] * y + m[4 * i + 2] * z + m[4 * i + 3] * w;
        }
    }
}

/// True when `m` is affine (last row 0 0 0 1).
pub fn is_affine(m: &[f64; 16]) -> bool {
    m[12] == 0.0 && m[13] == 0.0 && m[14] == 0.0 && m[15] == 1.0
}

/// Exact affine transform of any geometry (rotate, scale, mirror, shear). A
/// projective matrix is refused by name: it would change the weights.
pub fn transform(g: &mut Geometry, m: &[f64; 16]) -> Result<(), String> {
    if !is_affine(m) {
        return Err("only affine transforms are supported".into());
    }
    match g {
        Geometry::Solid(s) => *s = crate::exact::transform(s, m)?,
        Geometry::Instance(parts) => {
            for (p, _) in parts {
                transform(p, m)?;
            }
        }
        Geometry::Annotation {
            lines,
            text,
            strokes,
            mask,
        } => {
            for q in lines
                .iter_mut()
                .chain(strokes.iter_mut())
                .flatten()
                .chain(mask.iter_mut().flat_map(|m| &mut m.corners))
                .chain(text.iter_mut().map(|t| &mut t.0))
            {
                *q = apply(m, *q);
            }
        }
        Geometry::Point(p) => *p = apply(m, *p),
        Geometry::Points(ps) => ps.iter_mut().for_each(|p| *p = apply(m, *p)),
        Geometry::Curve(c) => xform_cvs(&mut c.cvs, m),
        Geometry::Brep { faces, edges } => {
            for f in faces {
                xform_cvs(&mut f.surface.cvs, m);
                for e in f
                    .outer_loop
                    .iter_mut()
                    .chain(f.inner_loops.iter_mut().flatten())
                {
                    xform_cvs(&mut e.cvs, m);
                }
            }
            for e in edges {
                xform_cvs(&mut e.cvs, m);
            }
        }
        Geometry::Mesh { vertices, .. } => {
            for p in vertices {
                *p = apply(m, *p);
            }
        }
        Geometry::SubD(d) => transform_subd(std::sync::Arc::make_mut(d), m),
    }
    Ok(())
}

/// Validate packed homogeneous `[x*w, y*w, z*w, w]` control points with finite coordinates,
/// `w > 0`, and finite dehomogenized `[x/w, y/w, z/w]`, passing each point to `visit`.
fn validate_homogeneous_cvs_with(cvs: &[f64], mut visit: impl FnMut(P3)) -> Option<()> {
    let (quads, rem) = cvs.as_chunks::<4>();
    if !rem.is_empty() {
        return None;
    }
    for &[x, y, z, w] in quads {
        if !x.is_finite() || !y.is_finite() || !z.is_finite() || !w.is_finite() || w <= 0.0 {
            return None;
        }
        let p = [x / w, y / w, z / w];
        if !p.iter().all(|v| v.is_finite()) {
            return None;
        }
        visit(p);
    }
    Some(())
}

/// Expand an axis-aligned bounding box accumulator by one point.
fn merge_point(acc: Option<(P3, P3)>, p: P3) -> Option<(P3, P3)> {
    Some(match acc {
        None => (p, p),
        Some((lo, hi)) => (
            [0, 1, 2].map(|i| lo[i].min(p[i])),
            [0, 1, 2].map(|i| hi[i].max(p[i])),
        ),
    })
}

/// Exact tight bounding box of a NURBS curve via `pure_core::bounding_box`.
/// Falls back to the validated control-point hull when the parameter domain is degenerate (`!(t0 < t1)`).
fn curve_tight_bounds(c: &NurbsCurve) -> Option<(P3, P3)> {
    if !c.knots.iter().all(|v| v.is_finite())
        || c.knots.windows(2).any(|w| matches!(w, [a, b] if b < a))
    {
        return None;
    }
    let mut hull: Option<(P3, P3)> = None;
    validate_homogeneous_cvs_with(&c.cvs, |p| {
        hull = merge_point(hull, p);
    })?;
    let nurbs = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
    let (t0, t1) = nurbs.domain();
    if t0.is_nan() || t1.is_nan() || t0 >= t1 {
        return hull;
    }
    let [x0, y0, z0, x1, y1, z1] =
        narwhal_pure_core::bounding_box::nurbs_curve_bounding_box(&nurbs)?;
    Some(([x0, y0, z0], [x1, y1, z1]))
}

/// Tight exact bounding box for points, NURBS curves (`pure_core`), and exact OCCT
/// solids (`exact::tight_bounds`), including block instance members; control-point
/// hull for NURBS brep faces and vertex/anchor bounds for meshes and annotations.
pub fn bounds(g: &Geometry) -> Option<(P3, P3)> {
    let mut pts: Vec<P3> = Vec::new();
    match g {
        Geometry::Point(p) => return p.iter().all(|v| v.is_finite()).then_some((*p, *p)),
        Geometry::Points(ps) => pts.extend(ps.iter().copied()),
        Geometry::Curve(c) => return curve_tight_bounds(c),
        Geometry::Brep { faces, .. } => {
            for f in faces {
                validate_homogeneous_cvs_with(&f.surface.cvs, |p| pts.push(p))?;
            }
        }
        Geometry::Mesh { vertices, .. } => pts.extend(vertices.iter().copied()),
        Geometry::SubD(d) => pts.extend(d.positions.iter().copied()),
        // Exact solids: the OCCT shape's exact bounds (instance members included).
        Geometry::Solid(src) => return crate::exact::tight_bounds(src).ok(),
        Geometry::Annotation {
            lines,
            text,
            strokes,
            mask,
        } => {
            pts.extend(lines.iter().chain(strokes).flatten().copied());
            pts.extend(mask.iter().flat_map(|m| m.corners));
            pts.extend(text.iter().map(|t| t.0));
        }
        Geometry::Instance(parts) => {
            for (lo, hi) in parts.iter().filter_map(|(p, _)| bounds(p)) {
                pts.push(lo);
                pts.push(hi);
            }
        }
    }
    pts.into_iter().fold(None, merge_point)
}

/// Splits a clamped NURBS curve EXACTLY at `u`, an interior knot of full multiplicity
/// (= degree): the knot vector and control points are partitioned, so both parts trace
/// the original's points and keep its parameter. `None` when `u` is no such knot.
pub fn split_at_full_knot(c: &NurbsCurve, u: f64) -> Option<(NurbsCurve, NurbsCurve)> {
    let p = c.order.checked_sub(1).filter(|&p| p > 0)?;
    let n = c.cvs.len() / 4;
    let k = &c.knots;
    if n < 2 || k.len() != n + p - 1 {
        return None;
    }
    let tol = 1e-9 * (1.0 + k.iter().fold(0.0f64, |m, x| m.max(x.abs())));
    let same = |x: f64| (x - u).abs() <= tol;
    // A run K[t..t+p] of u strictly inside the domain is a C0 break at CV t.
    let t = (p..n - 1).find(|&t| t + p < n && k[t..t + p].iter().all(|&x| same(x)))?;
    if same(k[p - 1]) || same(k[n - 1]) || same(k[t - 1]) || (t + p < k.len() && same(k[t + p])) {
        return None;
    }
    let left = NurbsCurve {
        order: c.order,
        knots: k[..t + p].to_vec(),
        cvs: c.cvs[..(t + 1) * 4].to_vec(),
        rational: c.rational,
    };
    let right = NurbsCurve {
        order: c.order,
        knots: k[t..].to_vec(),
        cvs: c.cvs[t * 4..].to_vec(),
        rational: c.rational,
    };
    Some((left, right))
}

/// The interior full-multiplicity knot values of a curve (its C0 break candidates).
pub fn full_knots(c: &NurbsCurve) -> Vec<f64> {
    let mut out = Vec::new();
    let mut rest = c.clone();
    let mut knots: Vec<f64> = c.knots.clone();
    knots.dedup();
    for u in knots {
        if let Some((_, r)) = split_at_full_knot(&rest, u) {
            out.push(u);
            rest = r;
        }
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tess;

    fn eval(c: &NurbsCurve, _: usize) -> Vec<P3> {
        tess::sample_curve(c, 0.0)
    }

    #[test]
    fn circle_is_exact_rational_quadratic() {
        let c = circle([1.0, 2.0, 0.0], 3.0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert_eq!((c.order, c.cvs.len() / 4, c.knots.len()), (3, 9, 10));
        assert!((c.knots[9] - std::f64::consts::TAU * 3.0).abs() < 1e-12);
        for p in eval(&c, 0) {
            let r = ((p[0] - 1.0).powi(2) + (p[1] - 2.0).powi(2)).sqrt();
            assert!((r - 3.0).abs() < 1e-12, "on the circle: {r}");
        }
    }

    #[test]
    fn arc_passes_through_its_three_points_and_stays_on_the_circle() {
        let (s, m, e) = ([2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [-2.0, 0.0, 0.0]);
        let c = arc3(s, m, e).unwrap();
        let pts = eval(&c, 0);
        assert!(len(sub(pts[0], s)) < 1e-12 && len(sub(*pts.last().unwrap(), e)) < 1e-12);
        for p in &pts {
            assert!((len(*p) - 2.0).abs() < 1e-12);
            assert!(p[1] >= -1e-12, "the half through mid, not the other half");
        }
        assert!(arc3(s, [1.0, 0.0, 0.0], e).is_none());
    }

    #[test]
    fn box_faces_point_outward_for_any_sign_of_extents() {
        let (x, y, z) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        for (c2, h) in [
            ([3.0, 2.0, 0.0], 4.0),
            ([3.0, 2.0, 0.0], -4.0),
            ([-3.0, 2.0, 0.0], 4.0),
        ] {
            let g = boxed([0.0; 3], c2, h, x, y, z).unwrap();
            let (lo, hi) = bounds(&g).unwrap();
            let mid = mul(add(lo, hi), 0.5);
            let Geometry::Brep { faces, .. } = &g else {
                panic!()
            };
            for f in faces {
                let c = &f.surface.cvs;
                let q = |i: usize| [c[4 * i], c[4 * i + 1], c[4 * i + 2]];
                // cvs are [q0, q3, q1, q2]: u runs q0 -> q1, v runs q0 -> q3.
                let n = cross(sub(q(2), q(0)), sub(q(1), q(0)));
                let centre = mul(add(q(0), q(3)), 0.5);
                assert!(
                    dot(n, sub(centre, mid)) > 0.0,
                    "inward face for {c2:?} h={h}"
                );
            }
        }
    }

    #[test]
    fn box_is_six_planar_faces_and_translation_is_exact() {
        let z = [0.0, 0.0, 1.0];
        let mut g = boxed(
            [0.0; 3],
            [3.0, 2.0, 0.0],
            4.0,
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            z,
        )
        .unwrap();
        let Geometry::Brep { faces, edges } = &g else {
            panic!()
        };
        assert_eq!((faces.len(), edges.len()), (6, 12));
        assert!(faces.iter().all(|f| f.planar && f.outer_loop.len() == 4));
        assert_eq!(bounds(&g), Some(([0.0; 3], [3.0, 2.0, 4.0])));
        translate(&mut g, [1.0, -1.0, 0.5]).unwrap();
        assert_eq!(bounds(&g), Some(([1.0, -1.0, 0.5], [4.0, 1.0, 4.5])));
        let mut c = Geometry::Curve(circle([0.0; 3], 1.0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]));
        translate(&mut c, [5.0, 0.0, 0.0]).unwrap();
        let Geometry::Curve(c) = c else { panic!() };
        for p in eval(&c, 0) {
            assert!(((p[0] - 5.0).hypot(p[1]) - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn nurbs_curve_and_instance_bounds_are_tight_not_control_hull() {
        // Degree-3 NURBS curve whose control hull overhangs [-4, 6] in Z while the
        // curve itself satisfies z(t) = 18t - 48t^2 + 30t^3 with exact extrema at
        // t = (8 +- sqrt(19)) / 15.
        let wave = NurbsCurve {
            order: 4,
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            cvs: vec![
                0.0, 0.0, 0.0, 1.0, //
                2.0, 0.0, 6.0, 1.0, //
                5.0, 0.0, -4.0, 1.0, //
                8.0, 0.0, 0.0, 1.0, //
            ],
            rational: false,
        };
        let s19 = 19.0_f64.sqrt();
        let eval_z = |t: f64| 18.0 * t - 48.0 * t * t + 30.0 * t * t * t;
        let want_zmin = eval_z((8.0 + s19) / 15.0);
        let want_zmax = eval_z((8.0 - s19) / 15.0);
        let (lo, hi) = bounds(&Geometry::Curve(wave.clone())).expect("tight curve bounds");
        assert!(want_zmin - (-4.0) >= 3.0);
        assert!(6.0 - want_zmax >= 3.0);
        for (a, b) in lo
            .iter()
            .chain(&hi)
            .zip([0.0, 0.0, want_zmin, 8.0, 0.0, want_zmax].iter())
        {
            assert!((a - b).abs() < 1e-12, "{lo:?}..{hi:?} vs {b}");
        }

        // 45-degree rotated rational circle of radius 5: corner CVs lie at +-5*sqrt(2)
        // (~7.071), while the tight exact circle box is [-5, 5] in X and Y.
        let d = std::f64::consts::FRAC_1_SQRT_2;
        let rot_circle = circle([0.0, 0.0, 0.0], 5.0, [d, d, 0.0], [-d, d, 0.0]);
        let (clo, chi) = bounds(&Geometry::Curve(rot_circle.clone())).expect("tight circle bounds");
        for (a, b) in clo
            .iter()
            .chain(&chi)
            .zip([-5.0, -5.0, 0.0, 5.0, 5.0, 0.0].iter())
        {
            assert!((a - b).abs() < 1e-12, "{clo:?}..{chi:?} vs {b}");
        }

        // Block instances propagate tight curve bounds across members.
        let inst = Geometry::Instance(vec![
            (Geometry::Curve(wave), [0, 0, 0, 255]),
            (Geometry::Curve(rot_circle), [0, 0, 0, 255]),
        ]);
        let (ilo, ihi) = bounds(&inst).expect("tight instance bounds");
        for (a, b) in ilo
            .iter()
            .chain(&ihi)
            .zip([-5.0, -5.0, want_zmin, 8.0, 5.0, want_zmax].iter())
        {
            assert!((a - b).abs() < 1e-12, "{ilo:?}..{ihi:?} vs {b}");
        }
    }

    #[test]
    fn bounds_rejects_invalid_cvs_weights_and_knots() {
        let base_curve = NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0],
            rational: false,
        };

        // NaN / Inf coordinates return None instead of leaking or dropping CVs.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut c = base_curve.clone();
            c.cvs[1] = bad;
            assert_eq!(bounds(&Geometry::Curve(c)), None);

            let mut b = planar_quad([
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ]);
            if let Geometry::Brep { ref mut faces, .. } = b {
                faces[0].surface.cvs[0] = bad;
            }
            assert_eq!(bounds(&b), None);
        }

        // Zero, negative, NaN, and Inf weights return None.
        for bad_w in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let mut c = base_curve.clone();
            c.rational = true;
            c.cvs[3] = bad_w;
            assert_eq!(bounds(&Geometry::Curve(c)), None);

            let mut b = planar_quad([
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ]);
            if let Geometry::Brep { ref mut faces, .. } = b {
                faces[0].surface.cvs[3] = bad_w;
            }
            assert_eq!(bounds(&b), None);
        }

        // Non-monotone and non-finite knots return None.
        for bad_knots in [
            vec![1.0, 0.0],
            vec![0.0, f64::NAN],
            vec![0.0, f64::INFINITY],
        ] {
            let mut c = base_curve.clone();
            c.knots = bad_knots;
            assert_eq!(bounds(&Geometry::Curve(c)), None);
        }
    }

    #[test]
    fn bounds_handles_zero_domain_clamped_and_unclamped_curves() {
        // Clamped zero-domain polyline (`order = 2`, `knots = [0.0, 0.0]`) preserves `Some((p, p))`.
        let p = [3.5, -2.25, 7.0];
        let clamped_zero = polyline(&[p, p]);
        assert_eq!(clamped_zero.knots, vec![0.0, 0.0]);
        assert_eq!(bounds(&Geometry::Curve(clamped_zero)), Some((p, p)));

        // Unclamped zero-domain curve (`domain() == (0.0, 0.0)`) must not panic in `pure_core`
        // and returns the finite validated CV hull.
        let unclamped_zero = NurbsCurve {
            order: 3,
            knots: vec![-1.0, 0.0, 0.0, 0.0, 1.0],
            cvs: vec![
                0.0, 0.0, 0.0, 1.0, //
                2.0, -1.0, 3.0, 1.0, //
                4.0, 5.0, -2.0, 1.0, //
                1.0, 2.0, 1.0, 1.0, //
            ],
            rational: false,
        };
        assert_eq!(
            bounds(&Geometry::Curve(unclamped_zero)),
            Some(([0.0, -1.0, -2.0], [4.0, 5.0, 3.0]))
        );
    }
}
