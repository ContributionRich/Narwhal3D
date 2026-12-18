//! Nearest point on a host curve read once from its encoded record, evaluated in Rust.
//!
//! `narwhal_pure_core_nearest_on_callbacks_v1` searches a curve that is not a `NurbsCurve`
//! by calling the host back for `PointAt` and `DerivativeAt(t, 2)` at every evaluation
//! (hundreds a query). This export runs that same search (the same spans, samples, seeds,
//! Newton steps and candidate order) on the curve's own exact data instead, read once from
//! its `Encode()` record (`base64.b64decode(curve.Encode()["data"])`):
//!
//! * `ON_LineCurve`: `m_line`, `m_t`; `Evaluate` (opennurbs_linecurve.cpp);
//! * `ON_ArcCurve`: the arc's plane, radius and angle interval, `m_t`; `Evaluate`
//!   (opennurbs_arccurve.cpp), angles and all, so the parameter is the arc's own and not
//!   that of its NURBS form;
//! * `ON_PolylineCurve`: `curvex::Polyline`;
//! * `ON_NurbsCurve`: control points, weights and knots; `nearest::Nurbs`;
//! * `ON_PolyCurve`: `m_t` and each segment's record, any of these classes (nested
//!   polycurves too), mapped and its derivatives scaled as `ON_PolyCurve::Evaluate` does.
//!
//! Nothing is converted to a different curve and nothing is approximated: each evaluator
//! is the class's own formula on the class's own numbers. The host passes the SDK's
//! `SpanCount` and `IsClosed`, the two inputs of the callback search it does not read from
//! the record, so both searches use the same spans. A record of any other class (or a
//! polycurve with such a segment) is answered NOT_RECOGNISED and the host keeps its
//! callback search for that curve.
use crate::detmath::DetMath;

use crate::curvex::{
    on_is_valid, span_index, Polyline, ON_EPSILON, ON_UNSET_VALUE, ON_ZERO_TOLERANCE,
};
use crate::nearest::{
    callback_breaks, finite_result, region, search_with, separate, Nurbs, MAX_CALLBACKS,
    MAX_SEARCH_SPANS, MAX_SEARCH_TARGETS, MAX_SEARCH_WORK, SAMPLES_PER_SPAN,
};
use crate::nurbs_record;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const NOT_RECOGNISED: i32 = 1;
/// Deepest segment nesting a polycurve record may have.
const MAX_NESTING: usize = 8;

type P3 = [f64; 3];

/// CF33BE2A-09B4-11d4-BFFB-0010830122F0 (`ON_ArcCurve`), as the archive stores it.
const ARC_CURVE_UUID: [u8; 16] = [
    0x2a, 0xbe, 0x33, 0xcf, 0xb4, 0x09, 0xd4, 0x11, 0xbf, 0xfb, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];

/// An `ON_ArcCurve`: `m_arc` (plane origin and axes, radius, angle interval) and `m_t`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Arc {
    pub(crate) origin: P3,
    pub(crate) xaxis: P3,
    pub(crate) yaxis: P3,
    pub(crate) zaxis: P3,
    /// The plane's `plane_equation` (`x`, `y`, `z`, `d`), which `ON_Plane::IsValid` reads.
    pub(crate) equation: [f64; 4],
    pub(crate) radius: f64,
    pub(crate) angle: (f64, f64),
    pub(crate) t: (f64, f64),
}

/// The arc in one encoded `ON_ArcCurve` record, or None. The payload
/// (`ON_ArcCurve::Write`) is chunk version 1.0, `WriteArc` (`WritePlane`: origin, x, y and
/// z axes and the plane equation; the radius; three legacy points; the angle interval),
/// `m_t` and `m_dim`, which must be 3.
pub(crate) fn read_arc(data: &[u8]) -> Option<Arc> {
    let p = nurbs_record::class_payload(data, &ARC_CURVE_UUID)?;
    if p.len() != 1 + 30 * 8 + 4 || p[0] != 0x10 {
        return None;
    }
    let d = |i: usize| f64::from_le_bytes(p[1 + 8 * i..9 + 8 * i].try_into().unwrap());
    if i32::from_le_bytes(p[241..245].try_into().unwrap()) != 3 {
        return None;
    }
    let arc = Arc {
        origin: [d(0), d(1), d(2)],
        xaxis: [d(3), d(4), d(5)],
        yaxis: [d(6), d(7), d(8)],
        zaxis: [d(9), d(10), d(11)],
        equation: [d(12), d(13), d(14), d(15)],
        radius: d(16),
        angle: (d(26), d(27)),
        t: (d(28), d(29)),
    };
    let values = arc
        .origin
        .iter()
        .chain(&arc.xaxis)
        .chain(&arc.yaxis)
        .chain([&arc.radius, &arc.angle.0, &arc.angle.1, &arc.t.0, &arc.t.1]);
    (values.into_iter().all(|v| v.is_finite()) && arc.t.0 < arc.t.1).then_some(arc)
}

impl Arc {
    /// `m_arc.DomainRadians().ParameterAt(m_t.NormalizedParameterAt(t))`, unset values and
    /// all (`m_t` increases, so `NormalizedParameterAt` never takes its empty-interval
    /// branch).
    fn angle_at(&self, t: f64) -> f64 {
        let (t0, t1) = self.t;
        let (a0, a1) = self.angle;
        let x = if !on_is_valid(t) {
            ON_UNSET_VALUE
        } else if t == t1 {
            1.0
        } else {
            (t - t0) / (t1 - t0)
        };
        let x = if a0 == a1 { 0.0 } else { x };
        if on_is_valid(x) {
            (1.0 - x) * a0 + x * a1
        } else {
            ON_UNSET_VALUE
        }
    }

    /// `ON_ArcCurve::PointAt(t)`: `Evaluate(t, 0, ...)`, whose point does not depend on the
    /// derivative count.
    pub(crate) fn point(&self, t: f64) -> P3 {
        self.evaluate(t)[0]
    }

    /// `ON_ArcCurve::Evaluate(t, 2, 3, v, 0, nullptr)`.
    pub(crate) fn evaluate(&self, t: f64) -> [P3; 3] {
        // ON_PI is f64's pi; the evaluator snaps a cosine or sine this small to zero.
        let sin_of_pi = (4.0 * std::f64::consts::PI)
            .dsin()
            .abs()
            .max(std::f64::consts::PI.dsin().abs());
        let cos_of_pi_over_2 = (4.5 * std::f64::consts::PI)
            .dcos()
            .abs()
            .max((0.5 * std::f64::consts::PI).dcos().abs());
        let (t0, t1) = self.t;
        let (a0, a1) = self.angle;
        let rat = (a1 - a0) / (t1 - t0);
        let a = self.angle_at(t);
        let (mut c, mut s) = (a.dcos(), a.dsin());
        if c.abs() <= cos_of_pi_over_2 {
            c = 0.0;
            s = if s < 0.0 { -1.0 } else { 1.0 };
        } else if s.abs() <= sin_of_pi {
            s = 0.0;
            c = if c < 0.0 { -1.0 } else { 1.0 };
        }
        c *= self.radius;
        s *= self.radius;
        let (o, xa, ya) = (self.origin, self.xaxis, self.yaxis);
        let mut v = [[0.0; 3]; 3];
        v[0] = std::array::from_fn(|k| o[k] + c * xa[k] + s * ya[k]);
        let mut scale = 1.0;
        for slot in v.iter_mut().skip(1) {
            scale *= rat;
            let a = c;
            c = -s;
            s = a;
            *slot = std::array::from_fn(|k| (c * xa[k] + s * ya[k]) * scale);
        }
        v
    }
}

/// `ON_LineCurve::PointAt(t)` for `m_line` (`from`, then `to`) on the increasing `m_t`
/// `(t0, t1)`: `ON_Line::PointAt` at the normalized parameter.
pub(crate) fn line_point(line: &[f64; 6], t0: f64, t1: f64, t: f64) -> P3 {
    let (from, to) = (&line[..3], &line[3..]);
    let s = if t == t1 { 1.0 } else { (t - t0) / (t1 - t0) };
    if s < 0.5 {
        std::array::from_fn(|k| from[k] + s * (to[k] - from[k]))
    } else {
        let r = 1.0 - s;
        std::array::from_fn(|k| to[k] + r * (from[k] - to[k]))
    }
}

/// A curve read from its record.
#[derive(Debug)]
pub(crate) enum Shape {
    Line {
        line: [f64; 6],
        t0: f64,
        t1: f64,
    },
    Arc(Arc),
    Polyline(Polyline),
    Nurbs {
        order: usize,
        rational: bool,
        knots: Vec<f64>,
        cvs: Vec<f64>,
    },
    Poly {
        t: Vec<f64>,
        segments: Vec<Shape>,
    },
}

pub(crate) fn shape_from_record(data: &[u8], depth: usize) -> Option<Shape> {
    if let Some(r) = nurbs_record::read_line(data) {
        let (t0, t1) = r.domain;
        let finite = r.line.iter().chain([&t0, &t1]).all(|v| v.is_finite());
        return (finite && t0 < t1).then_some(Shape::Line {
            line: r.line,
            t0,
            t1,
        });
    }
    if let Some(arc) = read_arc(data) {
        return Some(Shape::Arc(arc));
    }
    if let Some(p) = crate::curvex::polyline_from_record(data) {
        return Some(Shape::Polyline(p));
    }
    if let Some(r) = nurbs_record::read(data) {
        let (mut knots, mut cvs) = (vec![0.0; r.knot_count], vec![0.0; r.cv_doubles()]);
        r.write(&mut knots, &mut cvs);
        let finite = knots.iter().chain(&cvs).all(|v| v.is_finite());
        return finite.then_some(Shape::Nurbs {
            order: r.order,
            rational: r.rational,
            knots,
            cvs,
        });
    }
    if depth > MAX_NESTING {
        return None;
    }
    let r = nurbs_record::read_polycurve(data)?;
    let t = r.params();
    if !t.iter().all(|v| v.is_finite()) || !t.windows(2).all(|w| w[0] < w[1]) {
        return None;
    }
    let segments = r
        .segments
        .iter()
        .map(|s| shape_from_record(s, depth + 1))
        .collect::<Option<Vec<_>>>()?;
    (segments.len() + 1 == t.len()).then_some(Shape::Poly { t, segments })
}

/// A [`Shape`] ready to evaluate, with its `Domain()`.
pub(crate) enum Eval<'a> {
    Line(&'a [f64; 6], f64, f64),
    Arc(&'a Arc),
    Polyline(&'a Polyline),
    Nurbs(Nurbs<'a>),
    Poly(&'a [f64], Vec<(Eval<'a>, f64, f64)>),
}

impl Shape {
    /// The evaluator and domain, or None where openNURBS's `Evaluate` would fail (a
    /// domain that does not increase) or the NURBS data is not a curve.
    pub(crate) fn eval(&self) -> Option<(Eval<'_>, f64, f64)> {
        let out = match self {
            Shape::Line { line, t0, t1 } => (Eval::Line(line, *t0, *t1), *t0, *t1),
            Shape::Arc(a) => (Eval::Arc(a), a.t.0, a.t.1),
            Shape::Polyline(p) => {
                let (t0, t1) = p.ends();
                (Eval::Polyline(p), t0, t1)
            }
            Shape::Nurbs {
                order,
                rational,
                knots,
                cvs,
            } => {
                let c = Nurbs::new(*order, knots, cvs, *rational)?;
                let (t0, t1) = c.domain();
                (Eval::Nurbs(c), t0, t1)
            }
            Shape::Poly { t, segments } => {
                let segs = segments
                    .iter()
                    .map(Shape::eval)
                    .collect::<Option<Vec<_>>>()?;
                (Eval::Poly(t, segs), t[0], t[t.len() - 1])
            }
        };
        (out.1 < out.2 && (out.2 - out.1).is_finite()).then_some(out)
    }

    /// What the host's `_segment_breaks` hands the callback search for a polycurve (its
    /// segment starts and each NURBS segment's knots mapped into its own parameter); empty
    /// for any other curve. The search brackets at these, so no sample interval straddles
    /// a joint.
    pub(crate) fn segment_breaks(&self) -> Vec<f64> {
        let Shape::Poly { t, segments } = self else {
            return vec![];
        };
        let mut out = vec![];
        for (i, seg) in segments.iter().enumerate() {
            let (a, b) = (t[i], t[i + 1]);
            out.push(a);
            if let Shape::Nurbs { order, knots, .. } = seg {
                let count = knots.len() + 2 - order;
                let (s0, s1) = (knots[order - 2], knots[count - 1]);
                if s1 > s0 && out.len() + knots.len() < 100_000 {
                    out.extend(knots.iter().map(|k| a + (b - a) * (k - s0) / (s1 - s0)));
                }
            }
        }
        out.retain(|v| v.is_finite());
        out
    }

    /// `SpanCount()`: one for a line or an arc, the segments of a polyline, the non-empty
    /// knot spans of a NURBS curve and the sum over a polycurve's segments.
    pub(crate) fn span_count(&self) -> usize {
        match self {
            Shape::Line { .. } | Shape::Arc(_) => 1,
            Shape::Polyline(p) => p.span_count(),
            Shape::Nurbs { order, knots, .. } => {
                let k = &knots[order - 2..knots.len() - order + 2];
                k.windows(2).filter(|w| w[0] < w[1]).count()
            }
            Shape::Poly { segments, .. } => segments.iter().map(Shape::span_count).sum(),
        }
    }

    /// Sorted unique interior parameter breaks where `C'(t)` may lose smoothness
    /// (NURBS knots, polyline vertices, polycurve segment joints and mapped sub-knots).
    pub(crate) fn interior_knots(&self, t0: f64, t1: f64) -> Vec<f64> {
        let eps = (t1 - t0) * 1e-12;
        let mut raw = Vec::new();
        match self {
            Shape::Line { .. } | Shape::Arc(_) => {}
            Shape::Polyline(p) => raw.extend_from_slice(p.params()),
            Shape::Nurbs { knots, .. } => raw.extend_from_slice(knots),
            Shape::Poly { t, segments } => {
                for (i, seg) in segments.iter().enumerate() {
                    let (a, b) = (t[i], t[i + 1]);
                    raw.push(a);
                    if let Some((_, s0, s1)) = seg.eval() {
                        if s1 > s0 {
                            for k in seg.interior_knots(s0, s1) {
                                raw.push(a + (b - a) * (k - s0) / (s1 - s0));
                            }
                        }
                    }
                }
            }
        }
        raw.retain(|&v| v.is_finite() && v > t0 + eps && v < t1 - eps);
        raw.sort_by(f64::total_cmp);
        raw.dedup_by(|a, b| (*a - *b).abs() <= eps);
        raw
    }
}

impl Eval<'_> {
    /// `Evaluate(t, 2, 3, v, 0, nullptr)`: the point and two derivatives.
    pub(crate) fn derivatives(&self, t: f64) -> [P3; 3] {
        self.evaluate(t, 2)
    }

    /// `Evaluate(t, der_count, 3, v, 0, nullptr)` for `der_count` <= 2: the point and
    /// `der_count` derivatives (later rows are not meaningful). Only a NURBS curve's
    /// evaluator depends on the count (`ON_EvaluateNurbsSpan` and the quotient rule work
    /// to it); `ON_PolyCurve::Evaluate` passes it to its segment and scales that many
    /// derivatives.
    pub(crate) fn evaluate(&self, t: f64, der_count: usize) -> [P3; 3] {
        match self {
            Eval::Line(line, t0, t1) => {
                let (from, to) = (&line[..3], &line[3..]);
                let p = line_point(line, *t0, *t1, t);
                let dt = t1 - t0;
                [p, std::array::from_fn(|k| (to[k] - from[k]) / dt), [0.0; 3]]
            }
            Eval::Arc(a) => a.evaluate(t),
            Eval::Polyline(p) => p.derivatives(t),
            Eval::Nurbs(c) => c.evaluate(t, der_count),
            Eval::Poly(m_t, segments) => {
                let i = span_index(2, segments.len() + 1, m_t, t, 0, 0);
                let (eval, s0, s1) = &segments[i];
                let (s0, s1) = (*s0, *s1);
                let (t0, t1) = (m_t[i], m_t[i + 1]);
                let s = if s0 == t0 && s1 == t1 {
                    t
                } else if (t1 - t0).abs() < ON_ZERO_TOLERANCE + ON_EPSILON * t0.abs() {
                    if (t - t0).abs() < (t - t1).abs() {
                        s0
                    } else {
                        s1
                    }
                } else {
                    let d = t1 - t0;
                    let mut a = (t - t0) / d;
                    let mut b = (t1 - t) / d;
                    if 0.0 == b {
                        a = 1.0;
                    } else if 1.0 == b {
                        a = 0.0;
                    } else if 0.0 == a {
                        b = 1.0;
                    } else if 1.0 == a {
                        b = 0.0;
                    }
                    b * s0 + a * s1
                };
                let mut v = eval.evaluate(s, der_count);
                if s1 - s0 != t1 - t0 && t0 != t1 {
                    let d = (s1 - s0) / (t1 - t0);
                    let mut scale = d;
                    for slot in v.iter_mut().skip(1).take(der_count) {
                        for x in slot.iter_mut() {
                            *x *= scale;
                        }
                        scale *= d;
                    }
                }
                v
            }
        }
    }
}

/// `DerivativeAt(t, 2)` of the curve whose encoded record is `data`: the point and its
/// first two derivatives, or None for a record [`narwhal_pure_core_nearest_on_curve_record`]
/// does not read. The evaluator the search uses, for tests against the SDK.
pub fn derivatives_at(data: &[u8], t: f64) -> Option<[[f64; 3]; 3]> {
    let shape = shape_from_record(data, 0)?;
    let (curve, _, _) = shape.eval()?;
    Some(curve.derivatives(t))
}

/// Search `targets` against a decoded [`Shape`] using [`crate::nearest::search_with`].
pub(crate) fn search_shape_targets(
    shape: &Shape,
    span_count: usize,
    closed: bool,
    targets: &[P3],
) -> Result<Vec<crate::nearest::Closest>, i32> {
    if targets.len() > MAX_SEARCH_TARGETS || !(1..=MAX_SEARCH_SPANS).contains(&span_count) {
        return Err(ERR_INPUT);
    }
    let Some((curve, t0, t1)) = shape.eval() else {
        return Err(NOT_RECOGNISED);
    };
    // The joints are added to, never instead of, the equal spans (as the host does).
    let mut joints = shape.segment_breaks();
    if !joints.is_empty() {
        joints.extend((1..span_count).map(|i| t0 + (t1 - t0) * i as f64 / span_count as f64));
    }
    let Some(breaks) = callback_breaks(t0, t1, &joints, span_count) else {
        return Err(ERR_INPUT);
    };
    let samples = (breaks.len() - 1) * SAMPLES_PER_SPAN + 1;
    if !targets.iter().flatten().all(|v| v.is_finite())
        || samples
            .checked_mul(targets.len())
            .is_none_or(|w| w > MAX_SEARCH_WORK)
    {
        return Err(ERR_INPUT);
    }
    let mut results = Vec::with_capacity(targets.len());
    for &target in targets {
        let mut calls = 0;
        let mut eval = |t, order| {
            calls += 1;
            if calls > MAX_CALLBACKS {
                return Err(ERR_INPUT);
            }
            let v = curve.derivatives(t);
            let count = if order == 0 { 1 } else { 3 };
            if !v[..count].iter().flatten().all(|x| x.is_finite()) {
                return Err(ERR_INPUT);
            }
            Ok(Some(if order == 0 {
                [v[0], [0.; 3], [0.; 3]]
            } else {
                v
            }))
        };
        let r = search_with(&mut eval, target, closed, t0, t1, &breaks)?;
        if !finite_result(&r) {
            return Err(ERR_INPUT);
        }
        results.push(r);
    }
    Ok(results)
}

/// [`crate::nearest::narwhal_pure_core_nearest_on_callbacks_v1`] for the curve whose
/// encoded record is `record[..record_len]`, for each of `target_count` targets, with
/// every evaluation made in Rust from the record's exact data (see the module docs).
///
/// `span_count` and `closed` are the SDK's `SpanCount` and `IsClosed`; the domain is the
/// record's. Each target's five values (t, x, y, z, distance) and end flag go to
/// `out_values[5 * i..]` and `out_at_end[i]`. With no targets the call only reports
/// whether the record is read.
///
/// Returns 0; 1, writing nothing, for a record this does not read; -2, writing nothing,
/// for a bad span count or closed flag, a non-finite target, an over-budget batch or a
/// non-finite evaluation; -1 for a bad pointer or overlapping buffers.
///
/// # Safety
/// `record` is readable for `record_len` bytes, `targets` for `target_count * 3` values,
/// `out_values` writable for `target_count * 5` and `out_at_end` for `target_count` bytes.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_nearest_on_curve_record(
    record: *const u8,
    record_len: usize,
    span_count: usize,
    closed: u8,
    targets: *const f64,
    target_count: usize,
    out_values: *mut f64,
    out_at_end: *mut u8,
) -> i32 {
    if closed > 1
        || target_count > MAX_SEARCH_TARGETS
        || !(1..=MAX_SEARCH_SPANS).contains(&span_count)
    {
        return ERR_INPUT;
    }
    let (Some(rr), Some(tr), Some(or), Some(er)) = (
        region(record, record_len),
        region(targets, target_count * 3),
        region(out_values, target_count * 5),
        region(out_at_end, target_count),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[rr, tr], &[or, er]) {
        return ERR_NULL;
    }
    let (Some(data), Some(points)) = (
        crate::checked_slice(record, record_len),
        crate::checked_slice(targets, target_count * 3),
    ) else {
        return ERR_NULL;
    };
    let Some(shape) = shape_from_record(data, 0) else {
        return NOT_RECOGNISED;
    };
    let targets: Vec<P3> = points.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
    // Stage the complete batch so a refusal cannot publish a prefix.
    let results = match search_shape_targets(&shape, span_count, closed == 1, &targets) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let (Some(out), Some(ends)) = (
        crate::checked_slice_mut(out_values, target_count * 5),
        crate::checked_slice_mut(out_at_end, target_count),
    ) else {
        return ERR_NULL;
    };
    for ((slot, end), r) in out.chunks_exact_mut(5).zip(ends.iter_mut()).zip(&results) {
        slot.copy_from_slice(&[r.t, r.point[0], r.point[1], r.point[2], r.distance]);
        *end = u8::from(r.at_end);
    }
    0
}

#[cfg(test)]
pub(crate) const TEST_ARC_RECORD_HEX: &str = "fa7f02003101000000000000fbff020014000000000000002abe33cfb409d411bffb0010830122f0961cce81fcff0200f90000000000000010000000000000f03f00000000000000000000000000000080000000000000f0bf000000000000000000000000000000000000000000000000000000000000f03f000000000000000000000000000000000000000000000000000000000000f0bf00000000000000000000000000000000000000000000f0bf0000000000000080000000000000f03f000000000000000000000000000000000000000000000000ffffffffffffef3f000000000000f03f00000000000000000000000000000040075c143326a6a13c00000000000000000000000000000000182d4454fb2109400000000000000000182d4454fb21094003000000a34137b9ff7f02800000000000000000";

#[cfg(test)]
#[allow(clippy::needless_range_loop)]
mod tests {
    /// `LineCurve(Point3d(0.1, -3.7, 2.9), Point3d(7.3, 1.1, -0.3))` on `Interval(-1.3, 2.9)`:
    /// `PointAt` bits from rhino3dm 8.35.0 Linux x86_64. The normalized parameters are past
    /// 0.5, where `ON_Line::PointAt` runs from `to`; `from + s * (to - from)` rounds most of
    /// these differently.
    #[test]
    fn line_point_is_on_line_point_at_bit_for_bit() {
        let line = [0.1, -3.7, 2.9, 7.3, 1.1, -0.3];
        let rows: [(u64, [u64; 3]); 6] = [
            (
                0x3ff50f1a39588249,
                [0x401256edfb51d170, 0xbfe6b8e8a17ed634, 0x3fed03ce4987c1fe],
            ),
            (
                0x3ffd0c4f57cfcb75,
                [0x4015c372761739f0, 0xbfc1d8984add4e28, 0x3fe0d74c9502c03a],
            ),
            (
                0x4000518977199186,
                [0x40174d33ffaf840c, 0x3fbdef1103a71308, 0x3fd6be8e3b1fe339],
            ),
            (
                0x4005442e2c226480,
                [0x401b8ae5bf6defbd, 0x3fea5c40c9c1cb68, 0xbfbda7bfefc54de6],
            ),
            (
                0x3ffcebd2baad5437,
                [0x4015b58632bf4ffa, 0xbfc3019de78622a8, 0x3fe108cd847438fa],
            ),
            (
                0x4004971218d37fb4,
                [0x401af6848a4ee27c, 0x3fe744e503c6da0e, 0xbfaa56579fc08d68],
            ),
        ];
        for (t, want) in rows {
            let p = line_point(&line, -1.3, 2.9, f64::from_bits(t));
            assert_eq!(p.map(f64::to_bits), want, "t = {}", f64::from_bits(t));
        }
    }

    use super::*;

    fn central(curve: &Eval, t: f64, h: f64, k: usize) -> P3 {
        let a = curve.derivatives(t + h)[k - 1];
        let b = curve.derivatives(t - h)[k - 1];
        std::array::from_fn(|i| (a[i] - b[i]) / (2.0 * h))
    }

    fn arc() -> Arc {
        let s = 0.5f64.sqrt();
        Arc {
            origin: [1.0, -2.0, 0.5],
            xaxis: [s, s, 0.0],
            yaxis: [0.0, 0.0, 1.0],
            zaxis: [s, -s, 0.0],
            equation: [s, -s, 0.0, -s * 1.0 - s * 2.0],
            radius: 3.0,
            angle: (0.3, 2.5),
            t: (-4.0, 7.0),
        }
    }

    #[test]
    fn arc_points_lie_on_the_circle_at_the_mapped_angle_and_derivatives_match() {
        let a = arc();
        let e = Eval::Arc(&a);
        for i in 1..20 {
            let t = -4.0 + 11.0 * i as f64 / 20.0;
            let v = e.derivatives(t);
            let ang = 0.3 + 2.2 * (t + 4.0) / 11.0;
            let want: P3 = std::array::from_fn(|k| {
                a.origin[k] + 3.0 * ang.dcos() * a.xaxis[k] + 3.0 * ang.dsin() * a.yaxis[k]
            });
            for k in 0..3 {
                assert!((v[0][k] - want[k]).abs() < 1e-14, "point {t}");
            }
            for d in 1..3 {
                let c = central(&e, t, 1e-5, d);
                for k in 0..3 {
                    assert!(
                        (v[d][k] - c[k]).abs() < 1e-6,
                        "d{d} at {t}: {:?} vs {c:?}",
                        v[d]
                    );
                }
            }
        }
    }

    #[test]
    fn line_and_polycurve_derivatives_match_central_differences() {
        let line = [0.0, 1.0, 2.0, 4.0, -1.0, 3.0];
        let a = arc();
        // A polycurve whose segment domains differ from its m_t, so the chain rule applies.
        let poly = Eval::Poly(
            &[0.0, 1.0, 3.5][..],
            vec![
                (Eval::Line(&line, 10.0, 12.0), 10.0, 12.0),
                (Eval::Arc(&a), -4.0, 7.0),
            ],
        );
        for i in 1..40 {
            let t = 3.5 * i as f64 / 40.0;
            if (t - 1.0).abs() < 1e-3 {
                continue;
            }
            let v = poly.derivatives(t);
            for d in 1..3 {
                let c = central(&poly, t, 1e-6, d);
                for k in 0..3 {
                    assert!(
                        (v[d][k] - c[k]).abs() < 1e-5,
                        "d{d} at {t}: {:?} vs {c:?}",
                        v[d]
                    );
                }
            }
        }
    }

    #[test]
    fn arc_records_are_read_and_others_refused() {
        // `ArcCurve.CreateFromArc(Arc((0,0,0), (1,1,0), (2,0,0))).Encode()`, rhino3dm 8.35.0.
        let hex = "fa7f02003101000000000000fbff020014000000000000002abe33cfb409d411bffb0010830122f0961cce81fcff0200f90000000000000010000000000000f03f00000000000000000000000000000080000000000000f0bf000000000000000000000000000000000000000000000000000000000000f03f000000000000000000000000000000000000000000000000000000000000f0bf00000000000000000000000000000000000000000000f0bf0000000000000080000000000000f03f000000000000000000000000000000000000000000000000ffffffffffffef3f000000000000f03f00000000000000000000000000000040075c143326a6a13c00000000000000000000000000000000182d4454fb2109400000000000000000182d4454fb21094003000000a34137b9ff7f02800000000000000000";
        let data: Vec<u8> = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        let a = read_arc(&data).expect("arc record");
        assert_eq!(a.origin, [1.0, 0.0, -0.0]);
        assert_eq!(a.radius, 1.0);
        assert_eq!(a.t, (0.0, std::f64::consts::PI));
        let shape = shape_from_record(&data, 0).unwrap();
        assert_eq!(shape.span_count(), 1);
        let mut bad = data.clone();
        bad[100] ^= 1; // CRC fails
        assert!(read_arc(&bad).is_none());
        assert!(shape_from_record(&bad, 0).is_none());
    }
}
