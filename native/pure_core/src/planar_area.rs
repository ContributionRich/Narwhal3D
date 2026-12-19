//! The existing quadrature policy for area and area centroid on an exact closed planar curve:
//! `analysis.planar_curve_area_centroid`, read from the curve's `Encode()` record.
//!
//! Area, AreaCentroid and the object details measure a closed planar curve with Green's
//! theorem on the exact NURBS. The plane is Newell's normal of 64 points on the curve
//! (`analysis.curve_plane`), and `analysis._green_moments` integrates
//! `A = 1/2 ∮ (x dy - y dx)`, `Mx = 1/2 ∮ x² dy` and `My = -1/2 ∮ y² dx` with 12- and
//! 24-point Gauss-Legendre per knot span; the answer is the 24-point one and the error the
//! difference. Python ran it through rhino3dm: 64 `PointAt` and 36 `DerivativeAt` calls per
//! knot span, about 0.67 ms a span (200 ms for a 300-span curve).
//!
//! `PointAt` and `DerivativeAt(t, 1)` are `nearest::Nurbs` (openNURBS `ON_NurbsCurve::Evaluate`
//! at eb92af3, the commit rhino3dm 8.35.0 pins, in its operation order). The Gauss-Legendre
//! nodes and weights are `arclength._gauss_legendre`'s Newton iteration from libm `cos`
//! starting points, as CPython's `math.cos` calls it. The rest is `analysis.py`'s arithmetic in
//! its order; `max` keeps the first argument on a tie and a knot `set` keeps the first of
//! equal values. Rust never fuses a multiply and an add, so the results match the retired
//! Python quadrature bit for bit. This module is the required native implementation on all
//! platforms (no Python fallback): `native_nearest` checks `IsClosed` and `IsPlanar` with
//! rhino3dm and delegates planar area/centroid, Newell plane fit, shoelace fallback, centroid
//! combination, and angle calculation directly to these exports.
use crate::detmath::DetMath;

use crate::curvex::{polyline_from_record, Polyline};
use crate::line_samples::{polycurve_from_record, PolyEval};
use crate::nearest::{region, separate, Nurbs};
use crate::nurbs_record;
use crate::offset::knot_vector_is_valid;

const ERR_NULL: i32 = -1;
/// Non-finite or malformed numeric input.
const ERR_INPUT: i32 = -2;
/// Record not recognised by this crate's evaluators.
const NOT_RECOGNISED: i32 = 1;
/// No planar region, degenerate/zero area, or zero-length direction.
const NO_REGION: i32 = 3;

/// `curve_plane`'s default `samples`.
const PLANE_SAMPLES: usize = 64;
/// The two Gauss-Legendre orders `planar_curve_area_centroid` compares.
const LOW_ORDER: usize = 12;
const HIGH_ORDER: usize = 24;
/// The most knots a record may carry here (36 evaluations per span).
const MAX_KNOTS: usize = 1 << 16;
/// The values the export writes: area, its error, the centroid and its error.
pub const RESULT_LEN: usize = 8;

type P3 = [f64; 3];

/// An internal refusal mapped to `NOT_RECOGNISED` at the C ABI boundary.
#[derive(Debug, PartialEq)]
struct Declined;

/// Python `max(a, b)`: `a` unless `b > a`.
fn py_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// `analysis._dot`.
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `analysis._cross`.
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// `analysis._norm`.
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}

fn finite(p: P3) -> Result<P3, Declined> {
    if p.iter().all(|x| x.is_finite()) {
        Ok(p)
    } else {
        Err(Declined)
    }
}

/// `arclength._gauss_legendre(n)`: the nodes and weights of the n-point rule on [-1, 1].
pub(crate) fn gauss_legendre(n: usize) -> (Vec<f64>, Vec<f64>) {
    let mut nodes = vec![0.0; n];
    let mut weights = vec![0.0; n];
    let nf = n as f64;
    for i in 0..n {
        // CPython's `math.cos` is libm `cos`, as Rust's.
        let mut x = (std::f64::consts::PI * (i as f64 + 0.75) / (nf + 0.5)).dcos();
        let mut dp = 0.0;
        for _ in 0..100 {
            let (mut p0, mut p1) = (1.0, 0.0);
            for k in 1..=n {
                let kf = k as f64;
                let next = ((2.0 * kf - 1.0) * x * p0 - (kf - 1.0) * p1) / kf;
                p1 = p0;
                p0 = next;
            }
            dp = nf * (x * p0 - p1) / (x * x - 1.0);
            let dx = p0 / dp;
            x -= dx;
            if dx.abs() <= 1e-15 {
                break;
            }
        }
        nodes[i] = x;
        weights[i] = 2.0 / ((1.0 - x * x) * dp * dp);
    }
    (nodes, weights)
}

/// The curve `curve_plane` samples: the Python object itself, whose `PointAt` is its own
/// class's `Evaluate`.
enum PlaneCurve<'a> {
    Nurbs(&'a Nurbs<'a>),
    Poly(PolyEval<'a>, (f64, f64)),
    Polyline(&'a Polyline),
}

impl PlaneCurve<'_> {
    /// `Domain()`.
    fn domain(&self) -> (f64, f64) {
        match self {
            PlaneCurve::Nurbs(c) => c.domain(),
            PlaneCurve::Poly(_, ends) => *ends,
            PlaneCurve::Polyline(p) => p.ends(),
        }
    }

    /// `PointAt(t)`.
    fn point(&self, t: f64) -> P3 {
        match self {
            PlaneCurve::Nurbs(c) => c.point(t),
            PlaneCurve::Poly(p, _) => p.point(t),
            PlaneCurve::Polyline(p) => p.point(t),
        }
    }
}

/// Newell plane fit of 3-D points: `(origin, unit normal)`, or `None` if degenerate
/// (collinear/zero-area) or non-planar.
pub(crate) fn newell_plane(pts: &[P3]) -> Option<(P3, P3)> {
    if pts.len() < 3 {
        return None;
    }
    let mut n = [0.0; 3];
    for (i, &p) in pts.iter().enumerate() {
        let q = pts[(i + 1) % pts.len()];
        n[0] += (p[1] - q[1]) * (p[2] + q[2]);
        n[1] += (p[2] - q[2]) * (p[0] + q[0]);
        n[2] += (p[0] - q[0]) * (p[1] + q[1]);
    }
    let ln = norm(n);
    if !ln.is_finite() || ln <= 1e-300 {
        return None;
    }
    let origin = pts[0];
    let nrm = [n[0] / ln, n[1] / ln, n[2] / ln];
    if !nrm.iter().all(|v| v.is_finite()) {
        return None;
    }
    // Reject non-planar loops: every sampled point must lie in the fitted plane.
    let mut max_extent = 0.0_f64;
    let mut max_dev = 0.0_f64;
    for &p in pts {
        let d = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
        max_extent = py_max(max_extent, norm(d));
        max_dev = py_max(max_dev, dot(d, nrm).abs());
    }
    let tol = py_max(1e-7, max_extent * 1e-6);
    if !max_dev.is_finite() || max_dev > tol {
        return None;
    }
    Some((origin, nrm))
}

/// `analysis.curve_plane(curve)` after `IsPlanar`: `(origin, unit normal)`, or None.
fn curve_plane(curve: &PlaneCurve) -> Result<Option<(P3, P3)>, Declined> {
    let (t0, t1) = curve.domain();
    let mut pts = Vec::with_capacity(PLANE_SAMPLES);
    for i in 0..PLANE_SAMPLES {
        pts.push(finite(
            curve.point(t0 + (t1 - t0) * i as f64 / PLANE_SAMPLES as f64),
        )?);
    }
    Ok(newell_plane(&pts))
}

/// Sampled shoelace area of a closed planar curve (`analysis.closed_curve_area`).
fn shoelace_area(pts: &[P3]) -> Option<f64> {
    let m = pts.len();
    if m < 3 {
        return None;
    }
    let (v0, v1, v2) = (pts[0], pts[m / 3], pts[(2 * m) / 3]);
    let u = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
    let w = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];
    let normal = cross(u, w);
    let max_comp = py_max(py_max(normal[0].abs(), normal[1].abs()), normal[2].abs());
    if !max_comp.is_finite() || max_comp < 1e-9 {
        return None;
    }
    let mut dominant = 0usize;
    let mut best_val = normal[0].abs();
    for (k, &c) in normal.iter().enumerate().skip(1) {
        if c.abs() > best_val {
            dominant = k;
            best_val = c.abs();
        }
    }
    let (k0, k1) = match dominant {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    let nlen = norm(normal);
    if !nlen.is_finite() || nlen <= 1e-300 {
        return None;
    }
    let unit_n = [normal[0] / nlen, normal[1] / nlen, normal[2] / nlen];
    let mut max_extent = 0.0_f64;
    let mut max_dev = 0.0_f64;
    for &p in pts {
        let d = [p[0] - v0[0], p[1] - v0[1], p[2] - v0[2]];
        max_extent = py_max(max_extent, norm(d));
        max_dev = py_max(max_dev, dot(d, unit_n).abs());
    }
    if !max_dev.is_finite() || max_dev > py_max(1e-7, max_extent * 1e-6) {
        return None;
    }
    let scale = normal[dominant].abs() / nlen;
    let mut area = 0.0;
    for i in 0..m {
        let p = pts[i];
        let q = pts[(i + 1) % m];
        area += p[k0] * q[k1] - q[k0] * p[k1];
    }
    let res = area.abs() / 2.0 / scale;
    res.is_finite().then_some(res)
}

/// Cumulative centroid with first-order error propagation (`analysis.combine_centroids`).
fn combine_centroids_slice(parts: &[[f64; RESULT_LEN]]) -> Option<[f64; RESULT_LEN]> {
    if parts.is_empty() {
        return None;
    }
    let mut total = 0.0;
    let mut total_err = 0.0;
    for p in parts {
        total += p[0];
        total_err += p[1];
    }
    if !total.is_finite() || total <= 0.0 || !total_err.is_finite() {
        return None;
    }
    let mut c = [0.0; 3];
    for (axis, ci) in c.iter_mut().enumerate() {
        let mut acc = 0.0;
        for p in parts {
            acc += p[0] * p[2 + axis];
        }
        *ci = acc / total;
    }
    let mut c_err = [0.0; 3];
    for (axis, ei) in c_err.iter_mut().enumerate() {
        let mut acc = 0.0;
        for p in parts {
            acc += p[0] * p[5 + axis] + (p[2 + axis] - c[axis]).abs() * p[1];
        }
        *ei = acc / total;
    }
    let out = [
        total, total_err, c[0], c[1], c[2], c_err[0], c_err[1], c_err[2],
    ];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// Angle between two direction vectors in degrees `[0, 180]` (`analysis.angle_between`).
fn angle_between_vecs(u: P3, v: P3) -> Option<f64> {
    if norm(u) <= 1e-300 || norm(v) <= 1e-300 {
        return None;
    }
    let deg = norm(cross(u, v)).datan2(dot(u, v)).to_degrees();
    deg.is_finite().then_some(deg)
}

/// `arclength._interior_knots(curve)` of a NurbsCurve.
fn interior_knots(curve: &Nurbs) -> Vec<f64> {
    let (t0, t1) = curve.domain();
    let eps = (t1 - t0) * 1e-12;
    let (_, knots) = curve.degree_and_knots();
    // The knots are non-decreasing (`Nurbs::new` checks), so the sorted set keeps the first of
    // each run of equal values.
    let mut out: Vec<f64> = Vec::new();
    for &v in knots {
        if t0 + eps < v && v < t1 - eps && out.last() != Some(&v) {
            out.push(v);
        }
    }
    out
}

/// `analysis._green_moments(curve, origin, ex, ey, order)`: `(A, Mx, My)`.
fn green_moments(
    curve: &Nurbs,
    cuts: &[f64],
    origin: P3,
    ex: P3,
    ey: P3,
    rule: &(Vec<f64>, Vec<f64>),
) -> Result<(f64, f64, f64), Declined> {
    let (nodes, weights) = rule;
    let (mut a, mut mx, mut my) = (0.0, 0.0, 0.0);
    for w2 in cuts.windows(2) {
        let (lo, hi) = (w2[0], w2[1]);
        let (half, mid) = (0.5 * (hi - lo), 0.5 * (hi + lo));
        for (&xi, &w) in nodes.iter().zip(weights) {
            let t = mid + half * xi;
            let [p, dp] = curve.point_and_tangent(t);
            let (p, dp) = (finite(p)?, finite(dp)?);
            let r = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
            let (x, y) = (dot(r, ex), dot(r, ey));
            let (dx, dy) = (dot(dp, ex), dot(dp, ey));
            let ww = w * half;
            a += ww * 0.5 * (x * dy - y * dx);
            mx += ww * 0.5 * x * x * dy;
            my -= ww * 0.5 * y * y * dx;
        }
    }
    Ok((a, mx, my))
}

/// `planar_curve_area_centroid` after `IsClosed` and `IsPlanar`: `(area, area_err,
/// centroid, centroid_err)`, or None where Python returns None. `shape` is the curve the plane
/// is sampled on, `curve` its NURBS form (`curve.ToNurbsCurve()` unless it is a NurbsCurve).
fn area_centroid(
    shape: &PlaneCurve,
    curve: &Nurbs,
) -> Result<Option<(f64, f64, P3, P3)>, Declined> {
    let Some((origin, nrm)) = curve_plane(shape)? else {
        return Ok(None);
    };
    let seed = if nrm[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let ex = cross(seed, nrm);
    let ex = [ex[0] / norm(ex), ex[1] / norm(ex), ex[2] / norm(ex)];
    let ey = cross(nrm, ex);
    let (t0, t1) = curve.domain();
    let mut cuts = vec![t0];
    cuts.extend(interior_knots(curve));
    cuts.push(t1);
    let solve = |order: usize| -> Result<Option<(f64, P3)>, Declined> {
        let (a, mx, my) = green_moments(curve, &cuts, origin, ex, ey, &gauss_legendre(order))?;
        if a.abs() <= 1e-300 {
            return Ok(None);
        }
        let (cx, cy) = (mx / a, my / a);
        let c = std::array::from_fn(|i| origin[i] + cx * ex[i] + cy * ey[i]);
        Ok(Some((a.abs(), c)))
    };
    let (Some(lo), Some(hi)) = (solve(LOW_ORDER)?, solve(HIGH_ORDER)?) else {
        return Ok(None);
    };
    let size = hi.0.sqrt();
    let floor = size * 1e-12;
    let area_err = py_max((hi.0 - lo.0).abs(), hi.0 * 1e-12);
    let c_err = std::array::from_fn(|i| py_max((hi.1[i] - lo.1[i]).abs(), floor));
    Ok(Some((hi.0, area_err, hi.1, c_err)))
}

/// Result of internal exact planar-curve area evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanarCurveAreaError {
    Unrecognised,
    OpenCurve,
    NoPlanarRegion,
}

struct DecodedNurbsRecord {
    rational: bool,
    knots: Vec<f64>,
    cvs: Vec<f64>,
}

struct DecodedArea {
    area: f64,
    area_err: f64,
    centroid: P3,
    centroid_err: P3,
    origin: P3,
    normal: P3,
}

fn decode_nurbs_record(record: &[u8]) -> Result<DecodedNurbsRecord, Declined> {
    let rec = nurbs_record::read(record).ok_or(Declined)?;
    if rec.knot_count > MAX_KNOTS {
        return Err(Declined);
    }
    let mut knots = vec![0.0; rec.knot_count];
    let mut cvs = vec![0.0; rec.cv_doubles()];
    rec.write(&mut knots, &mut cvs);
    if !knots.iter().chain(&cvs).all(|v| v.is_finite())
        || !knot_vector_is_valid(rec.order, rec.cv_count, &knots)
    {
        return Err(Declined);
    }
    if Nurbs::new(rec.order, &knots, &cvs, rec.rational).is_none() {
        return Err(Declined);
    }
    Ok(DecodedNurbsRecord {
        rational: rec.rational,
        knots,
        cvs,
    })
}

fn decide_from_decoded(
    shape_record: &[u8],
    curve: &Nurbs,
) -> Result<Option<DecodedArea>, Declined> {
    // The curve itself: the NURBS record when no other is given, else a PolyCurve or a
    // PolylineCurve.
    let poly;
    let polyline;
    let shape = if shape_record.is_empty() {
        PlaneCurve::Nurbs(curve)
    } else if let Some(p) = polycurve_from_record(shape_record) {
        poly = p;
        PlaneCurve::Poly(poly.eval().ok_or(Declined)?, poly.ends())
    } else if let Some(p) = polyline_from_record(shape_record) {
        polyline = p;
        PlaneCurve::Polyline(&polyline)
    } else {
        return Err(Declined);
    };
    let Some((origin, normal)) = curve_plane(&shape)? else {
        return Ok(None);
    };
    let Some((area, area_err, centroid, centroid_err)) = area_centroid(&shape, curve)? else {
        return Ok(None);
    };
    Ok(Some(DecodedArea {
        area,
        area_err,
        centroid,
        centroid_err,
        origin,
        normal,
    }))
}

fn decide(shape_record: &[u8], record: &[u8]) -> Result<Option<[f64; RESULT_LEN]>, Declined> {
    let rec = nurbs_record::read(record).ok_or(Declined)?;
    let decoded = decode_nurbs_record(record)?;
    let curve =
        Nurbs::new(rec.order, &decoded.knots, &decoded.cvs, decoded.rational).ok_or(Declined)?;
    let Some(res) = decide_from_decoded(shape_record, &curve)? else {
        return Ok(None);
    };
    let out = [
        res.area,
        res.area_err,
        res.centroid[0],
        res.centroid[1],
        res.centroid[2],
        res.centroid_err[0],
        res.centroid_err[1],
        res.centroid_err[2],
    ];
    if out.iter().all(|v| v.is_finite()) {
        Ok(Some(out))
    } else {
        Err(Declined)
    }
}

fn validate_nurbs_spans_in_plane(curve: &Nurbs, origin: P3, nrm: P3) -> Result<bool, Declined> {
    let (t0, t1) = curve.domain();
    let mut cuts = vec![t0];
    cuts.extend(interior_knots(curve));
    cuts.push(t1);
    let mut max_extent = 0.0_f64;
    let mut max_dev = 0.0_f64;
    for w in cuts.windows(2) {
        let (lo, hi) = (w[0], w[1]);
        for k in 0..=4 {
            let t = lo + (hi - lo) * (k as f64 / 4.0);
            let p = finite(curve.point(t))?;
            let d = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
            max_extent = py_max(max_extent, norm(d));
            max_dev = py_max(max_dev, dot(d, nrm).abs());
        }
    }
    let tol = py_max(1e-7, max_extent * 1e-6);
    Ok(max_dev.is_finite() && max_dev <= tol)
}

/// Exact planar area and fitted plane `(area, origin, unit_normal)` for a closed `Nurbs`.
pub(crate) fn nurbs_planar_area_and_plane(
    curve: &Nurbs,
) -> Result<(f64, P3, P3), PlanarCurveAreaError> {
    let shape = PlaneCurve::Nurbs(curve);
    let Some((origin, nrm)) =
        curve_plane(&shape).map_err(|_| PlanarCurveAreaError::Unrecognised)?
    else {
        return Err(PlanarCurveAreaError::NoPlanarRegion);
    };
    if !validate_nurbs_spans_in_plane(curve, origin, nrm)
        .map_err(|_| PlanarCurveAreaError::Unrecognised)?
    {
        return Err(PlanarCurveAreaError::NoPlanarRegion);
    }
    let Some((area, _, _, _)) =
        area_centroid(&shape, curve).map_err(|_| PlanarCurveAreaError::Unrecognised)?
    else {
        return Err(PlanarCurveAreaError::NoPlanarRegion);
    };
    if !area.is_finite() || area <= 0.0 {
        return Err(PlanarCurveAreaError::NoPlanarRegion);
    }
    Ok((area, origin, nrm))
}

/// Exact planar area and fitted plane `(area, origin, unit_normal)` for an encoded
/// `ON_NurbsCurve` record (with optional `ON_PolyCurve` / `ON_PolylineCurve` `shape_record`),
/// verifying closedness before Green's theorem integration.
pub(crate) fn record_planar_area_and_plane(
    shape_record: &[u8],
    record: &[u8],
) -> Result<(f64, P3, P3), PlanarCurveAreaError> {
    let rec = nurbs_record::read(record).ok_or(PlanarCurveAreaError::Unrecognised)?;
    let decoded = decode_nurbs_record(record).map_err(|_| PlanarCurveAreaError::Unrecognised)?;
    let curve = Nurbs::new(rec.order, &decoded.knots, &decoded.cvs, decoded.rational)
        .ok_or(PlanarCurveAreaError::Unrecognised)?;
    if !crate::offset::is_closed(&curve, &decoded.cvs, decoded.rational)
        .map_err(|_| PlanarCurveAreaError::Unrecognised)?
    {
        return Err(PlanarCurveAreaError::OpenCurve);
    }
    let Some(res) = decide_from_decoded(shape_record, &curve)
        .map_err(|_| PlanarCurveAreaError::Unrecognised)?
    else {
        return Err(PlanarCurveAreaError::NoPlanarRegion);
    };
    if !validate_nurbs_spans_in_plane(&curve, res.origin, res.normal)
        .map_err(|_| PlanarCurveAreaError::Unrecognised)?
    {
        return Err(PlanarCurveAreaError::NoPlanarRegion);
    }
    if !res.area.is_finite() || res.area <= 0.0 {
        return Err(PlanarCurveAreaError::NoPlanarRegion);
    }
    Ok((res.area, res.origin, res.normal))
}

/// `analysis.planar_curve_area_centroid(curve)` for a closed, planar curve (the caller checks
/// `IsClosed` and `IsPlanar`). `record` is the `Encode()` record of its NURBS form: the curve
/// itself when it is a `NurbsCurve`, with `shape_len` 0, else `curve.ToNurbsCurve()`, with the
/// curve's own `PolyCurve` or `PolylineCurve` record in `shape`, on which the plane is
/// sampled.
///
/// Returns 0 with `area, area_err, cx, cy, cz, cx_err, cy_err, cz_err` in `out`; NO_REGION (3)
/// when there is no plane, the curve is non-planar, or the area is zero; NOT_RECOGNISED (1)
/// when the record is not a valid 3-D `ON_NurbsCurve`, `shape` is not a polycurve or polyline
/// this crate evaluates, there are more than 2^16 knots, or a value is not finite; ERR_NULL
/// (-1) for a null, misaligned or overlapping pointer. `out` is written only on 0.
///
/// # Safety
/// `shape` is readable for `shape_len` bytes, `record` for `record_len` bytes and `out`
/// writable for 8 doubles.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_planar_area_centroid(
    shape: *const u8,
    shape_len: usize,
    record: *const u8,
    record_len: usize,
    out: *mut f64,
) -> i32 {
    let ranges = (
        region(shape, shape_len),
        region(record, record_len),
        region(out.cast_const(), RESULT_LEN),
    );
    let (Some(sr), Some(rr), Some(or)) = ranges else {
        return ERR_NULL;
    };
    if out.is_null()
        || !crate::raw_span_is_valid(out.cast_const(), RESULT_LEN)
        || !separate(&[sr, rr], &[or])
    {
        return ERR_NULL;
    }
    let (Some(shape_data), Some(data)) = (
        (unsafe { crate::checked_slice(shape, shape_len) }),
        (unsafe { crate::checked_slice(record, record_len) }),
    ) else {
        return ERR_NULL;
    };
    match decide(shape_data, data) {
        Ok(Some(values)) => {
            unsafe {
                std::ptr::copy_nonoverlapping(values.as_ptr(), out, RESULT_LEN);
            }
            0
        }
        Ok(None) => NO_REGION,
        Err(Declined) => NOT_RECOGNISED,
    }
}

/// Newell plane fit of `point_count` 3-D points (`[x0, y0, z0, ...]`).
///
/// Writes `[origin_x, origin_y, origin_z, normal_x, normal_y, normal_z]` into `out` and
/// returns 0. Returns `NO_REGION` (3) if fewer than 3 points, degenerate/collinear, or
/// non-planar; `ERR_INPUT` (-2) if any coordinate is non-finite; `ERR_NULL` (-1) for null,
/// misaligned, overflowing, or overlapping buffers. `out` is written only on 0.
///
/// # Safety
/// `points` is readable for `point_count * 3` doubles and `out` is writable for 6 doubles.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_plane_v1(
    points: *const f64,
    point_count: usize,
    out: *mut f64,
) -> i32 {
    let Some(total) = point_count.checked_mul(3) else {
        return ERR_NULL;
    };
    let (Some(pr), Some(or)) = (region(points, total), region(out.cast_const(), 6)) else {
        return ERR_NULL;
    };
    if out.is_null() || !crate::raw_span_is_valid(out.cast_const(), 6) || !separate(&[pr], &[or]) {
        return ERR_NULL;
    }
    let Some(raw) = (unsafe { crate::checked_slice(points, total) }) else {
        return ERR_NULL;
    };
    if !raw.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let pts: Vec<P3> = raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let Some((origin, nrm)) = newell_plane(&pts) else {
        return NO_REGION;
    };
    let values = [origin[0], origin[1], origin[2], nrm[0], nrm[1], nrm[2]];
    unsafe {
        std::ptr::copy_nonoverlapping(values.as_ptr(), out, 6);
    }
    0
}

/// Sampled shoelace area of a closed planar curve from `point_count` 3-D points.
///
/// Writes the area into `out_area` and returns 0. Returns `NO_REGION` (3) if fewer than 3
/// points, degenerate, or non-planar; `ERR_INPUT` (-2) for non-finite coordinates; `ERR_NULL`
/// (-1) for null, misaligned, overflowing, or overlapping buffers. `out_area` is written only
/// on 0.
///
/// # Safety
/// `points` is readable for `point_count * 3` doubles and `out_area` is writable for 1 double.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_closed_curve_area_v1(
    points: *const f64,
    point_count: usize,
    out_area: *mut f64,
) -> i32 {
    let Some(total) = point_count.checked_mul(3) else {
        return ERR_NULL;
    };
    let (Some(pr), Some(or)) = (region(points, total), region(out_area.cast_const(), 1)) else {
        return ERR_NULL;
    };
    if out_area.is_null()
        || !crate::raw_span_is_valid(out_area.cast_const(), 1)
        || !separate(&[pr], &[or])
    {
        return ERR_NULL;
    }
    let Some(raw) = (unsafe { crate::checked_slice(points, total) }) else {
        return ERR_NULL;
    };
    if !raw.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let pts: Vec<P3> = raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let Some(area) = shoelace_area(&pts) else {
        return NO_REGION;
    };
    unsafe {
        std::ptr::write(out_area, area);
    }
    0
}

/// Combine `part_count` centroid measurements (`8` doubles each:
/// `[mass, mass_err, cx, cy, cz, cx_err, cy_err, cz_err]`).
///
/// Writes the combined 8-double result into `out` and returns 0. Returns `NO_REGION` (3) if
/// `part_count == 0` or total mass is not positive; `ERR_INPUT` (-2) for non-finite inputs or
/// overflow; `ERR_NULL` (-1) for null, misaligned, overflowing, or overlapping buffers. `out` is
/// written only on 0.
///
/// # Safety
/// `parts` is readable for `part_count * 8` doubles and `out` is writable for 8 doubles.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_combine_centroids_v1(
    parts: *const f64,
    part_count: usize,
    out: *mut f64,
) -> i32 {
    let Some(total) = part_count.checked_mul(RESULT_LEN) else {
        return ERR_NULL;
    };
    let (Some(pr), Some(or)) = (region(parts, total), region(out.cast_const(), RESULT_LEN)) else {
        return ERR_NULL;
    };
    if out.is_null()
        || !crate::raw_span_is_valid(out.cast_const(), RESULT_LEN)
        || !separate(&[pr], &[or])
    {
        return ERR_NULL;
    }
    let Some(raw) = (unsafe { crate::checked_slice(parts, total) }) else {
        return ERR_NULL;
    };
    if !raw.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let rows: Vec<[f64; RESULT_LEN]> = raw
        .chunks_exact(RESULT_LEN)
        .map(|c| std::array::from_fn(|i| c[i]))
        .collect();
    let Some(values) = combine_centroids_slice(&rows) else {
        return NO_REGION;
    };
    unsafe {
        std::ptr::copy_nonoverlapping(values.as_ptr(), out, RESULT_LEN);
    }
    0
}

/// Angle in degrees (`[0, 180]`) between two 3-D direction vectors `u` and `v`.
///
/// Writes the angle into `out_degrees` and returns 0. Returns `NO_REGION` (3) if either vector
/// has length `<= 1e-300`; `ERR_INPUT` (-2) for non-finite components; `ERR_NULL` (-1) for
/// null, misaligned, or overlapping buffers (`u` and `v` may alias each other). `out_degrees`
/// is written only on 0.
///
/// # Safety
/// `u` and `v` are readable for 3 doubles each and `out_degrees` is writable for 1 double.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_angle_between_v1(
    u: *const f64,
    v: *const f64,
    out_degrees: *mut f64,
) -> i32 {
    let (Some(ur), Some(vr), Some(or)) = (
        region(u, 3),
        region(v, 3),
        region(out_degrees.cast_const(), 1),
    ) else {
        return ERR_NULL;
    };
    if u.is_null()
        || v.is_null()
        || out_degrees.is_null()
        || !crate::raw_span_is_valid(out_degrees.cast_const(), 1)
        || !separate(&[ur, vr], &[or])
    {
        return ERR_NULL;
    }
    let (Some(us), Some(vs)) = (
        (unsafe { crate::checked_slice(u, 3) }),
        (unsafe { crate::checked_slice(v, 3) }),
    ) else {
        return ERR_NULL;
    };
    if !us.iter().chain(vs).all(|x| x.is_finite()) {
        return ERR_INPUT;
    }
    let Some(deg) = angle_between_vecs([us[0], us[1], us[2]], [vs[0], vs[1], vs[2]]) else {
        return NO_REGION;
    };
    unsafe {
        std::ptr::write(out_degrees, deg);
    }
    0
}

/// `analysis.planar_curve_area_centroid` on a closed planar NURBS curve given as arrays
/// (`cvs` homogeneous `[x*w, y*w, z*w, w]`, openNURBS knots): the same quadrature as the
/// record export, for hosts that hold the curve itself. `Ok(None)`: no plane, non-planar or
/// zero area; `Err(())`: not a valid curve.
#[allow(clippy::result_unit_err)]
pub fn nurbs_area_centroid(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<Option<[f64; RESULT_LEN]>, ()> {
    if !cvs.len().is_multiple_of(4) || knots.len() > MAX_KNOTS {
        return Err(());
    }
    let cv_count = cvs.len() / 4;
    if !knots.iter().chain(cvs).all(|v| v.is_finite())
        || !knot_vector_is_valid(order, cv_count, knots)
    {
        return Err(());
    }
    let curve = Nurbs::new(order, knots, cvs, rational).ok_or(())?;
    match area_centroid(&PlaneCurve::Nurbs(&curve), &curve) {
        Ok(Some((area, area_err, c, c_err))) => Ok(Some([
            area, area_err, c[0], c[1], c[2], c_err[0], c_err[1], c_err[2],
        ])),
        Ok(None) => Ok(None),
        Err(Declined) => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nurbs_record::nurbs_record;

    /// A closed degree-1 polygon: the square [0, 2] x [0, 3] in the plane z = 1.
    fn rectangle() -> Vec<u8> {
        let pts = [
            [0.0, 0.0, 1.0],
            [2.0, 0.0, 1.0],
            [2.0, 3.0, 1.0],
            [0.0, 3.0, 1.0],
            [0.0, 0.0, 1.0],
        ];
        nurbs_record(2, &[0.0, 1.0, 2.0, 3.0, 4.0], &pts)
    }

    unsafe fn call(record: &[u8]) -> (i32, [f64; RESULT_LEN]) {
        let mut out = [-7.0; RESULT_LEN];
        let code = unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                0,
                record.as_ptr(),
                record.len(),
                out.as_mut_ptr(),
            )
        };
        (code, out)
    }

    #[test]
    fn gauss_legendre_integrates_polynomials_exactly() {
        for n in [LOW_ORDER, HIGH_ORDER] {
            let (x, w) = gauss_legendre(n);
            assert!((w.iter().sum::<f64>() - 2.0).abs() < 1e-14);
            // ∫ x^(2n-2) over [-1, 1] = 2 / (2n - 1)
            let p = (2 * n - 2) as i32;
            let got: f64 = x.iter().zip(&w).map(|(x, w)| w * x.dpowi(p)).sum();
            assert!((got - 2.0 / (2 * n - 1) as f64).abs() < 1e-13, "{n}: {got}");
        }
    }

    #[test]
    fn a_rectangle_has_its_area_and_centre() {
        let (code, out) = unsafe { call(&rectangle()) };
        assert_eq!(code, 0);
        assert!((out[0] - 6.0).abs() < 1e-12, "{out:?}");
        assert!((out[2] - 1.0).abs() < 1e-12 && (out[3] - 1.5).abs() < 1e-12);
        assert!((out[4] - 1.0).abs() < 1e-12);
        assert!(out[1] < 1e-9 && out[5..].iter().all(|&e| e < 1e-9));
    }

    unsafe fn call_shape(shape: &[u8], record: &[u8]) -> (i32, [f64; RESULT_LEN]) {
        let mut out = [-7.0; RESULT_LEN];
        let code = unsafe {
            narwhal_pure_core_planar_area_centroid(
                shape.as_ptr(),
                shape.len(),
                record.as_ptr(),
                record.len(),
                out.as_mut_ptr(),
            )
        };
        (code, out)
    }

    #[test]
    fn a_polyline_or_polycurve_samples_its_plane_on_itself() {
        let corners = [
            [0.0, 0.0, 1.0],
            [2.0, 0.0, 1.0],
            [2.0, 3.0, 1.0],
            [0.0, 3.0, 1.0],
            [0.0, 0.0, 1.0],
        ];
        let polyline = crate::curvex::polyline_record(&corners, &[0.0, 1.0, 2.0, 3.0, 4.0]);
        let lines: Vec<Vec<u8>> = corners
            .windows(2)
            .enumerate()
            .map(|(i, w)| {
                let line = [w[0][0], w[0][1], w[0][2], w[1][0], w[1][1], w[1][2]];
                crate::nurbs_record::line_record(&line, (i as f64, i as f64 + 1.0))
            })
            .collect();
        let joined = crate::nurbs_record::polycurve_record(&[0.0, 1.0, 2.0, 3.0, 4.0], &lines);
        let nurbs = rectangle();
        let (code, alone) = unsafe { call(&nurbs) };
        assert_eq!(code, 0);
        for shape in [&polyline, &joined] {
            let (code, out) = unsafe { call_shape(shape, &nurbs) };
            assert_eq!(code, 0);
            for (a, b) in out.iter().zip(&alone).take(5) {
                assert!((a - b).abs() < 1e-12, "{out:?} {alone:?}");
            }
        }
        // A shape that is neither is not recognised; the NURBS record must be a NURBS curve.
        let (code, out) = unsafe { call_shape(b"not a record", &nurbs) };
        assert_eq!((code, out), (NOT_RECOGNISED, [-7.0; RESULT_LEN]));
        let (code, _) = unsafe { call_shape(&polyline, &polyline) };
        assert_eq!(code, NOT_RECOGNISED);
    }

    #[test]
    fn a_rational_circle_has_area_pi_r_squared() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let (r, cx, cy) = (2.5, 1.0, -3.0);
        let ring = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, s),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, s),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, s),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, s),
            (1.0, 0.0, 1.0),
        ];
        let mut body = Vec::new();
        for &(x, y, w) in &ring {
            body.extend_from_slice(&[(cx + r * x) * w, (cy + r * y) * w, 0.0, w]);
        }
        let knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        let curve = Nurbs::new(3, &knots, &body, true).unwrap();
        let (area, _, c, _) = area_centroid(&PlaneCurve::Nurbs(&curve), &curve)
            .unwrap()
            .unwrap();
        assert!(
            (area - std::f64::consts::PI * r * r).abs() < 1e-12,
            "{area}"
        );
        assert!((c[0] - cx).abs() < 1e-12 && (c[1] - cy).abs() < 1e-12);
    }

    #[test]
    fn a_line_has_no_plane_and_refusals_write_nothing() {
        let line = nurbs_record(2, &[0.0, 1.0], &[[0.0, 0.0, 0.0], [1.0, 2.0, 3.0]]);
        let (code, out) = unsafe { call(&line) };
        assert_eq!(code, NO_REGION);
        assert_eq!(out, [-7.0; RESULT_LEN]);
        let (code, out) = unsafe { call(b"not a record") };
        assert_eq!(code, NOT_RECOGNISED);
        assert_eq!(out, [-7.0; RESULT_LEN]);
        let record = rectangle();
        let code = unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                0,
                record.as_ptr(),
                record.len(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(code, ERR_NULL);
        let mut buf = record.clone();
        buf.resize(record.len() + 128, 0);
        let base = buf.as_mut_ptr();
        let aligned = unsafe { base.add(base.align_offset(8)) };
        let code = unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                0,
                base,
                buf.len(),
                aligned.cast(),
            )
        };
        assert_eq!(code, ERR_NULL);
    }

    #[test]
    fn l_shape_centroid_matches_closed_form() {
        // [0,4]x[0,4] minus [2,4]x[2,4] in z = 2.0:
        // Area = 16 - 4 = 12; centroid = ((16*2 - 4*3)/12, (16*2 - 4*3)/12, 2) = (5/3, 5/3, 2).
        let pts = [
            [0.0, 0.0, 2.0],
            [4.0, 0.0, 2.0],
            [4.0, 2.0, 2.0],
            [2.0, 2.0, 2.0],
            [2.0, 4.0, 2.0],
            [0.0, 4.0, 2.0],
            [0.0, 0.0, 2.0],
        ];
        let rec = nurbs_record(2, &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0], &pts);
        let (code, out) = unsafe { call(&rec) };
        assert_eq!(code, 0);
        assert!((out[0] - 12.0).abs() < 1e-12, "{out:?}");
        assert!((out[2] - 5.0 / 3.0).abs() < 1e-12, "{out:?}");
        assert!((out[3] - 5.0 / 3.0).abs() < 1e-12, "{out:?}");
        assert!((out[4] - 2.0).abs() < 1e-12, "{out:?}");
    }

    #[test]
    fn clockwise_curve_keeps_positive_area_and_flips_newell_normal() {
        let ccw = [
            [0.0, 0.0, 1.0],
            [2.0, 0.0, 1.0],
            [2.0, 3.0, 1.0],
            [0.0, 3.0, 1.0],
            [0.0, 0.0, 1.0],
        ];
        let cw = [
            [0.0, 0.0, 1.0],
            [0.0, 3.0, 1.0],
            [2.0, 3.0, 1.0],
            [2.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
        ];
        let (_, n_ccw) = newell_plane(&ccw[..4]).unwrap();
        let (_, n_cw) = newell_plane(&cw[..4]).unwrap();
        assert!((n_ccw[2] - 1.0).abs() < 1e-12, "{n_ccw:?}");
        assert!((n_cw[2] + 1.0).abs() < 1e-12, "{n_cw:?}");

        let rec_cw = nurbs_record(2, &[0.0, 1.0, 2.0, 3.0, 4.0], &cw);
        let (code, out) = unsafe { call(&rec_cw) };
        assert_eq!(code, 0);
        assert!((out[0] - 6.0).abs() < 1e-12, "{out:?}");
        assert!((out[2] - 1.0).abs() < 1e-12 && (out[3] - 1.5).abs() < 1e-12);
        assert!((out[4] - 1.0).abs() < 1e-12);
    }

    #[test]
    fn non_planar_curve_is_refused_as_no_region() {
        // A 3-D saddle loop whose vertices do not lie in any single plane.
        let saddle = [
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 2.0, 1.0],
            [0.0, 2.0, 0.0],
            [0.0, 0.0, 0.0],
        ];
        let rec = nurbs_record(2, &[0.0, 1.0, 2.0, 3.0, 4.0], &saddle);
        let (code, out) = unsafe { call(&rec) };
        assert_eq!(code, NO_REGION);
        assert_eq!(out, [-7.0; RESULT_LEN]);
        assert!(newell_plane(&saddle[..4]).is_none());
        assert!(shoelace_area(&saddle[..4]).is_none());
    }

    #[test]
    fn newell_normal_of_tilted_square() {
        // Square in the plane x + y + z = 0 with unit normal (1, 1, 1)/sqrt(3).
        let u = [1.0 / 2.0_f64.sqrt(), -1.0 / 2.0_f64.sqrt(), 0.0];
        let v = [
            1.0 / 6.0_f64.sqrt(),
            1.0 / 6.0_f64.sqrt(),
            -2.0 / 6.0_f64.sqrt(),
        ];
        let side = 3.0;
        let pt = |a: f64, b: f64| {
            [
                a * u[0] + b * v[0],
                a * u[1] + b * v[1],
                a * u[2] + b * v[2],
            ]
        };
        let sq = [pt(0.0, 0.0), pt(side, 0.0), pt(side, side), pt(0.0, side)];
        let flat: Vec<f64> = sq.iter().flat_map(|p| *p).collect();
        let mut out = std::mem::MaybeUninit::<[f64; 6]>::uninit();
        let code = unsafe {
            narwhal_pure_core_curve_plane_v1(flat.as_ptr(), sq.len(), out.as_mut_ptr().cast())
        };
        assert_eq!(code, 0);
        let got = unsafe { out.assume_init() };
        let inv_sqrt3 = 1.0 / 3.0_f64.sqrt();
        // u x v = (1/sqrt(3), 1/sqrt(3), 1/sqrt(3)).
        assert!((got[3] - inv_sqrt3).abs() < 1e-12, "{got:?}");
        assert!((got[4] - inv_sqrt3).abs() < 1e-12, "{got:?}");
        assert!((got[5] - inv_sqrt3).abs() < 1e-12, "{got:?}");
    }

    #[test]
    fn closed_curve_area_v1_tilted_polygon_and_refusals() {
        // Tilted 3x4 rectangle rotated 40 degrees around X has exact area 12.
        let ang = 40.0_f64.to_radians();
        let (c, s) = (ang.dcos(), ang.dsin());
        let rot = |x: f64, y: f64| [x, y * c, y * s];
        let pts = [rot(0.0, 0.0), rot(3.0, 0.0), rot(3.0, 4.0), rot(0.0, 4.0)];
        let flat: Vec<f64> = pts.iter().flat_map(|p| *p).collect();
        let mut area = std::mem::MaybeUninit::<f64>::uninit();
        let code = unsafe {
            narwhal_pure_core_closed_curve_area_v1(flat.as_ptr(), pts.len(), area.as_mut_ptr())
        };
        assert_eq!(code, 0);
        assert!((unsafe { area.assume_init() } - 12.0).abs() < 1e-12);

        // Degenerate collinear points -> NO_REGION.
        let line = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0];
        let mut sentinel = -9.0;
        let code =
            unsafe { narwhal_pure_core_closed_curve_area_v1(line.as_ptr(), 3, &mut sentinel) };
        assert_eq!((code, sentinel), (NO_REGION, -9.0));

        // Non-finite -> ERR_INPUT.
        let bad = [0.0, 0.0, f64::NAN, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let code =
            unsafe { narwhal_pure_core_closed_curve_area_v1(bad.as_ptr(), 3, &mut sentinel) };
        assert_eq!((code, sentinel), (ERR_INPUT, -9.0));
    }

    #[test]
    fn combine_centroids_v1_error_propagation_and_refusals() {
        // Part 1: mass 2 +/- 0.1 at (0, 0, 0) +/- (0.01, 0.01, 0.01)
        // Part 2: mass 6 +/- 0.3 at (4, 0, 0) +/- (0.02, 0.02, 0.02)
        // Total mass = 8 +/- 0.4, C = (3, 0, 0)
        // dCx = (2*0.01 + |0-3|*0.1 + 6*0.02 + |4-3|*0.3) / 8 = (0.02 + 0.3 + 0.12 + 0.3) / 8 = 0.74 / 8 = 0.0925
        let parts = [
            2.0, 0.1, 0.0, 0.0, 0.0, 0.01, 0.01, 0.01, 6.0, 0.3, 4.0, 0.0, 0.0, 0.02, 0.02, 0.02,
        ];
        let mut out = std::mem::MaybeUninit::<[f64; RESULT_LEN]>::uninit();
        let code = unsafe {
            narwhal_pure_core_combine_centroids_v1(parts.as_ptr(), 2, out.as_mut_ptr().cast())
        };
        assert_eq!(code, 0);
        let got = unsafe { out.assume_init() };
        assert!((got[0] - 8.0).abs() < 1e-12);
        assert!((got[1] - 0.4).abs() < 1e-12);
        assert!((got[2] - 3.0).abs() < 1e-12 && got[3].abs() < 1e-12 && got[4].abs() < 1e-12);
        assert!((got[5] - 0.0925).abs() < 1e-12, "{got:?}");

        // Empty -> NO_REGION, nothing written.
        let mut sentinel = [-5.0; RESULT_LEN];
        let code = unsafe {
            narwhal_pure_core_combine_centroids_v1(std::ptr::null(), 0, sentinel.as_mut_ptr())
        };
        assert_eq!((code, sentinel), (NO_REGION, [-5.0; RESULT_LEN]));
    }

    #[test]
    fn angle_between_v1_exact_tiny_and_refusals() {
        let mut deg = std::mem::MaybeUninit::<f64>::uninit();
        let u = [1.0, 0.0, 0.0];
        let v = [1.0, 1e-9, 0.0];
        let code =
            unsafe { narwhal_pure_core_angle_between_v1(u.as_ptr(), v.as_ptr(), deg.as_mut_ptr()) };
        assert_eq!(code, 0);
        let got = unsafe { deg.assume_init() };
        let want = (1e-9_f64).datan().to_degrees();
        assert!((got - want).abs() / want < 1e-12, "{got} vs {want}");

        // Same pointer for u and v is allowed (0 degrees).
        let code =
            unsafe { narwhal_pure_core_angle_between_v1(u.as_ptr(), u.as_ptr(), deg.as_mut_ptr()) };
        assert_eq!(code, 0);
        assert_eq!(unsafe { deg.assume_init() }, 0.0);

        // Zero vector -> NO_REGION.
        let zero = [0.0, 0.0, 0.0];
        let mut sentinel = -3.0;
        let code =
            unsafe { narwhal_pure_core_angle_between_v1(zero.as_ptr(), u.as_ptr(), &mut sentinel) };
        assert_eq!((code, sentinel), (NO_REGION, -3.0));

        // Overlapping output -> ERR_NULL.
        let mut overlap = [1.0, 0.0, 0.0];
        let code = unsafe {
            narwhal_pure_core_angle_between_v1(overlap.as_ptr(), u.as_ptr(), overlap.as_mut_ptr())
        };
        assert_eq!(code, ERR_NULL);
    }

    #[test]
    fn planar_area_centroid_writes_uninitialized_buffer() {
        let rec = rectangle();
        let mut out = std::mem::MaybeUninit::<[f64; RESULT_LEN]>::uninit();
        let code = unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                0,
                rec.as_ptr(),
                rec.len(),
                out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(code, 0);
        let got = unsafe { out.assume_init() };
        assert!((got[0] - 6.0).abs() < 1e-12);
    }

    #[test]
    fn flipped_records_never_panic() {
        let record = rectangle();
        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        for _ in 0..300 {
            let mut copy = record.clone();
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let at = (seed as usize) % copy.len();
            copy[at] ^= 1 << (seed >> 61);
            let (code, _) = unsafe { call(&copy) };
            assert!([0, NOT_RECOGNISED, NO_REGION].contains(&code), "{code}");
        }
    }
}
