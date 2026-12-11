//! `ON_PlaneSurface` and `ON_RevSurface` read from their `Encode()` records, with the parts of
//! their openNURBS evaluation that `bridge._surface_axis_params` reaches.
//!
//! A cylinder's wall and a sphere are `ON_RevSurface`s and an extrusion's caps are
//! `ON_PlaneSurface`s, so their display grid lines used to come only from the Python route.
//! This module ports, from openNURBS at eb92af3 (the commit rhino3dm 8.35.0 pins) and in its
//! operation order:
//!
//! * `ON_PlaneSurface`: `Read` (chunk version 1.1), `Domain`, `IsClosed` (always false) and
//!   `Evaluate` at order 0 (opennurbs_planesurface.cpp). A plane is straight in both
//!   directions, so `_iso_segments` gives one segment and no iso-curve is ever read; were one
//!   needed, the call is declined rather than answered.
//! * `ON_RevSurface`: `Read` (chunk version 2.0), `Domain`, `IsClosed` and `Evaluate` at
//!   order 0, transposed or not, with `m_t` mapped onto `m_angle` (opennurbs_revsurface.cpp);
//!   `IsoCurve`: around the axis an `ON_ArcCurve` built as openNURBS builds it
//!   (`ON_Line::ClosestPointTo`, `ON_3dVector::Unitize` and `PerpendicularTo`,
//!   `ON_Arc::Create`), and along the axis the profile curve rotated by
//!   `ON_Geometry::Rotate` (`ON_Xform::Rotation` with its noise snapping, then the curve's
//!   own `Transform`: `ON_TransformPointList`, `ON_Line::Transform`, or `ON_Circle::Transform`
//!   with `ON_Plane::CreateFromFrame` and `ON_Plane::IsValid`).
//!
//! The profile curve may be an `ON_LineCurve`, an `ON_ArcCurve`, an `ON_NurbsCurve`, read by
//! their own readers, or an `ON_PolyCurve` of these (nested at most eight deep), evaluated as
//! `ON_PolyCurve::Evaluate` does (segment from `ON_NurbsSpanIndex`, the parameter mapped onto
//! the segment, the chain rule on derivatives), closed as `ON_PolyCurve::IsClosed` decides
//! (`ON_Curve::IsClosed`, then `HasGapAt` with its arc allowance) and transformed segment by
//! segment. Any other class (a polyline segment, a 2-D curve) is not recognised. Nothing
//! is converted and nothing is approximated: each evaluator is the class's own formula on the
//! class's own numbers. Anything not decided exactly is declined, and Python runs.

use crate::curvex::{
    line_closest_point, on_is_valid, on_length3d, span_index, ON_EPSILON, ON_UNSET_VALUE,
    ON_ZERO_TOLERANCE,
};
use crate::nearest::Nurbs;
use crate::nearest_record::{line_point, read_arc, Arc};
use crate::nurbs_record::{self, class_payload, class_payload_and_crc, crc32};
use crate::offset::{is_closed, on_unitize, points_are_coincident};

type P3 = [f64; 3];
type Xform = [[f64; 4]; 4];

const ON_PI: f64 = std::f64::consts::PI;
const ON_SQRT_EPSILON: f64 = 1.490116119385e-8;
const ON_DBL_MIN: f64 = f64::MIN_POSITIVE;
/// `ON_2dVector::Unitize`'s renormalising factor, 2^1023.
const UNITIZE_SCALE: f64 = f64::from_bits(0x7FE0_0000_0000_0000);

/// DFD4D74E-47E9-D311-BFE5-0010830122F0 (`ON_PlaneSurface`, 4ED7D4DF-E947-11d3-...), as the
/// archive stores it.
pub(crate) const PLANE_SURFACE_UUID: [u8; 16] = [
    0xdf, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
/// A16220D3-163B-11d4-8000-0010830122F0 (`ON_RevSurface`), as the archive stores it.
const REV_SURFACE_UUID: [u8; 16] = [
    0xd3, 0x20, 0x62, 0xa1, 0x3b, 0x16, 0xd4, 0x11, 0x80, 0x00, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];

/// A refusal: Python decides.
#[derive(Debug, PartialEq)]
pub(crate) struct Declined;

fn finite(p: P3) -> Result<P3, Declined> {
    if p.iter().all(|v| v.is_finite()) {
        Ok(p)
    } else {
        Err(Declined)
    }
}

fn le_f64(b: &[u8], i: usize) -> f64 {
    f64::from_le_bytes(b[8 * i..8 * i + 8].try_into().unwrap())
}

// ---------------------------------------------------------------------------
// openNURBS vector, interval and transformation arithmetic
// ---------------------------------------------------------------------------

/// `ON_3dVector * ON_3dVector` and `ON_DotProduct`.
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `ON_CrossProduct(a, b)`.
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - b[1] * a[2],
        a[2] * b[0] - b[2] * a[0],
        a[0] * b[1] - b[0] * a[1],
    ]
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// `ON_3dVector::Unitize`, which zeroes the vector where it fails.
fn unitize_or_zero(v: P3) -> (P3, bool) {
    match on_unitize(v) {
        Some(u) => (u, true),
        None => ([0.0; 3], false),
    }
}

fn length(v: P3) -> f64 {
    on_length3d(v[0], v[1], v[2])
}

/// `ON_Length2d`.
fn length2d(x: f64, y: f64) -> f64 {
    let (mut x, mut y) = (x.abs(), y.abs());
    if y > x {
        std::mem::swap(&mut x, &mut y);
    }
    if x > ON_DBL_MIN {
        y /= x;
        x * (1.0 + y * y).sqrt()
    } else if x > 0.0 && x.is_finite() {
        x
    } else {
        0.0
    }
}

/// `ON_2dVector::Unitize`; None where it fails.
fn unitize2d(x: f64, y: f64) -> Option<(f64, f64)> {
    let d = length2d(x, y);
    if d.is_finite() {
        if d > ON_DBL_MIN {
            return Some((x / d, y / d));
        }
        if d > 0.0 {
            let (tx, ty) = (x * UNITIZE_SCALE, y * UNITIZE_SCALE);
            let d = length2d(tx, ty);
            if d.is_finite() && d > ON_DBL_MIN {
                return Some((tx / d, ty / d));
            }
        }
    }
    None
}

/// `ON_3dVector::PerpendicularTo(v)` on any vector: the result, whose own value is ignored.
fn perpendicular_to(v: P3) -> P3 {
    let (i, j, k, a, b);
    if v[1].abs() > v[0].abs() {
        if v[2].abs() > v[1].abs() {
            (i, j, k, a, b) = (2, 1, 0, v[2], -v[1]);
        } else if v[2].abs() >= v[0].abs() {
            (i, j, k, a, b) = (1, 2, 0, v[1], -v[2]);
        } else {
            (i, j, k, a, b) = (1, 0, 2, v[1], -v[0]);
        }
    } else if v[2].abs() > v[0].abs() {
        (i, j, k, a, b) = (2, 0, 1, v[2], -v[0]);
    } else if v[2].abs() > v[1].abs() {
        (i, j, k, a, b) = (0, 2, 1, v[0], -v[2]);
    } else {
        (i, j, k, a, b) = (0, 1, 2, v[0], -v[1]);
    }
    let mut out = [0.0; 3];
    out[i] = b;
    out[j] = a;
    out[k] = 0.0;
    out
}

/// `ON_Line::Tangent()` of `from`, `to` (finite).
fn line_tangent(from: P3, to: P3) -> P3 {
    unitize_or_zero(sub(to, from)).0
}

/// `ON_Interval::NormalizedParameterAt(t)`.
fn normalized_parameter_at(d: (f64, f64), t: f64) -> f64 {
    if !on_is_valid(t) {
        return ON_UNSET_VALUE;
    }
    if d.0 != d.1 {
        if t == d.1 {
            1.0
        } else {
            (t - d.0) / (d.1 - d.0)
        }
    } else {
        0.0
    }
}

/// `ON_Interval::ParameterAt(x)`.
fn parameter_at(d: (f64, f64), x: f64) -> f64 {
    let x = if d.0 == d.1 { 0.0 } else { x };
    if on_is_valid(x) {
        (1.0 - x) * d.0 + x * d.1
    } else {
        ON_UNSET_VALUE
    }
}

/// `ON_Interval::Length()`.
fn interval_length(d: (f64, f64)) -> f64 {
    if on_is_valid(d.0) && on_is_valid(d.1) {
        d.1 - d.0
    } else {
        0.0
    }
}

/// `ON_Interval::IsIncreasing()`.
fn is_increasing(d: (f64, f64)) -> bool {
    ON_UNSET_VALUE < d.0 && d.0 < d.1 && d.1 < -ON_UNSET_VALUE
}

/// `ON_Interval::operator!=` of finite intervals.
fn intervals_differ(a: (f64, f64), b: (f64, f64)) -> bool {
    a.0 != b.0 || a.1 != b.1
}

/// `ON_Xform::Rotation(sin_angle, cos_angle, axis, center)`.
fn rotation(mut sin_angle: f64, mut cos_angle: f64, axis: P3, center: P3) -> Xform {
    let mut m = identity();
    let sign = |x: f64| if x < 0.0 { -1.0 } else { 1.0 };
    'snap: {
        if sin_angle.abs() >= 1.0 - ON_SQRT_EPSILON && cos_angle.abs() <= ON_SQRT_EPSILON {
            cos_angle = 0.0;
            sin_angle = sign(sin_angle);
            break 'snap;
        }
        if cos_angle.abs() >= 1.0 - ON_SQRT_EPSILON && sin_angle.abs() <= ON_SQRT_EPSILON {
            cos_angle = sign(cos_angle);
            sin_angle = 0.0;
            break 'snap;
        }
        if (cos_angle * cos_angle + sin_angle * sin_angle - 1.0).abs() > ON_SQRT_EPSILON {
            match unitize2d(cos_angle, sin_angle) {
                Some((c, s)) => {
                    cos_angle = c;
                    sin_angle = s;
                }
                None => {
                    cos_angle = 1.0;
                    sin_angle = 0.0;
                    break 'snap;
                }
            }
        }
        if cos_angle.abs() > 1.0 - ON_EPSILON || sin_angle.abs() < ON_EPSILON {
            cos_angle = sign(cos_angle);
            sin_angle = 0.0;
            break 'snap;
        }
        if sin_angle.abs() > 1.0 - ON_EPSILON || cos_angle.abs() < ON_EPSILON {
            cos_angle = 0.0;
            sin_angle = sign(sin_angle);
        }
    }
    if sin_angle != 0.0 || cos_angle != 1.0 {
        let omc = 1.0 - cos_angle;
        let mut a = axis;
        if (dot(a, a) - 1.0).abs() > ON_EPSILON {
            a = unitize_or_zero(a).0;
        }
        let s = sin_angle;
        m[0][0] = a[0] * a[0] * omc + cos_angle;
        m[0][1] = a[0] * a[1] * omc - a[2] * s;
        m[0][2] = a[0] * a[2] * omc + a[1] * s;
        m[1][0] = a[1] * a[0] * omc + a[2] * s;
        m[1][1] = a[1] * a[1] * omc + cos_angle;
        m[1][2] = a[1] * a[2] * omc - a[0] * s;
        m[2][0] = a[2] * a[0] * omc - a[1] * s;
        m[2][1] = a[2] * a[1] * omc + a[0] * s;
        m[2][2] = a[2] * a[2] * omc + cos_angle;
        let c = center;
        if c[0] != 0.0 || c[1] != 0.0 || c[2] != 0.0 {
            m[0][3] = -((m[0][0] - 1.0) * c[0] + m[0][1] * c[1] + m[0][2] * c[2]);
            m[1][3] = -(m[1][0] * c[0] + (m[1][1] - 1.0) * c[1] + m[1][2] * c[2]);
            m[2][3] = -(m[2][0] * c[0] + m[2][1] * c[1] + (m[2][2] - 1.0) * c[2]);
        }
        m[3] = [0.0, 0.0, 0.0, 1.0];
    }
    m
}

fn identity() -> Xform {
    let mut m = [[0.0; 4]; 4];
    for (i, row) in m.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    m
}

/// `ON_Xform::IsIdentity(0.0)`.
fn is_identity(m: &Xform) -> bool {
    (0..4).all(|i| (0..4).all(|j| m[i][j] == if i == j { 1.0 } else { 0.0 }))
}

/// `ON_Xform * ON_3dPoint`.
fn xform_point(m: &Xform, p: P3) -> P3 {
    let h: [f64; 4] =
        std::array::from_fn(|r| m[r][0] * p[0] + m[r][1] * p[1] + m[r][2] * p[2] + m[r][3]);
    let w = if h[3] != 0.0 { 1.0 / h[3] } else { 1.0 };
    [w * h[0], w * h[1], w * h[2]]
}

/// `ON_Xform * ON_3dVector`.
fn xform_vector(m: &Xform, v: P3) -> P3 {
    std::array::from_fn(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

/// `ON_TransformPointList(3, is_rat, ...)` over homogeneous `(x*w, y*w, z*w, w)` points (w = 1
/// stored for a non-rational curve, and untouched).
fn transform_point_list(m: &Xform, rational: bool, cvs: &mut [f64]) {
    for p in cvs.chunks_exact_mut(4) {
        if rational {
            let r: [f64; 4] = std::array::from_fn(|i| {
                m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2] + m[i][3] * p[3]
            });
            p.copy_from_slice(&r);
        } else {
            let w = m[3][0] * p[0] + m[3][1] * p[1] + m[3][2] * p[2] + m[3][3];
            let w = if w == 0.0 { 1.0 } else { 1.0 / w };
            let r: [f64; 3] =
                std::array::from_fn(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2] + m[i][3]);
            p[0] = w * r[0];
            p[1] = w * r[1];
            p[2] = w * r[2];
        }
    }
}

/// `ON_IsOrthogonalFrame(X, Y, Z)`.
fn is_orthogonal_frame(x: P3, y: P3, z: P3) -> bool {
    if ![x, y, z].iter().flatten().all(|&v| on_is_valid(v)) {
        return false;
    }
    let (mut lx, mut ly, mut lz) = (length(x), length(y), length(z));
    if lx <= ON_SQRT_EPSILON || ly <= ON_SQRT_EPSILON || lz <= ON_SQRT_EPSILON {
        return false;
    }
    lx = 1.0 / lx;
    ly = 1.0 / ly;
    lz = 1.0 / lz;
    let xy = dot(x, y) * lx * ly;
    let yz = dot(y, z) * ly * lz;
    let zx = dot(z, x) * lz * lx;
    if xy.abs() > ON_SQRT_EPSILON || yz.abs() > ON_SQRT_EPSILON || zx.abs() > ON_SQRT_EPSILON {
        let t = 0.0000152587890625;
        if xy.abs() >= t || yz.abs() >= t || zx.abs() >= t {
            return false;
        }
        for (a, b, c, la, lb, lc) in [
            (x, y, z, lx, ly, lz),
            (y, z, x, ly, lz, lx),
            (z, x, y, lz, lx, ly),
        ] {
            let s = la * lb;
            let cr = cross(a, b);
            let v = [s * cr[0], s * cr[1], s * cr[2]];
            let t = (dot(v, c) * lc).abs();
            if (t - 1.0).abs() > ON_SQRT_EPSILON {
                return false;
            }
        }
    }
    true
}

/// `ON_IsRightHandFrame(X, Y, Z)`.
fn is_right_hand_frame(x: P3, y: P3, z: P3) -> bool {
    is_orthogonal_frame(x, y, z)
        && [x, y, z]
            .iter()
            .all(|&v| (length(v) - 1.0).abs() <= ON_SQRT_EPSILON)
        && dot(cross(x, y), z) > ON_SQRT_EPSILON
}

/// An `ON_Plane`'s origin, axes and `plane_equation`.
struct Plane {
    origin: P3,
    xaxis: P3,
    yaxis: P3,
    zaxis: P3,
    equation: [f64; 4],
}

impl Plane {
    /// `ON_PlaneEquation::Create(origin, zaxis)` (`UpdateEquation`); None where it leaves the
    /// equation as it was (an invalid point or normal).
    fn update_equation(&mut self) -> Option<()> {
        let (p, n) = (self.origin, self.zaxis);
        if !p.iter().chain(&n).all(|&v| on_is_valid(v)) {
            return None;
        }
        let n = if (1.0 - length(n)).abs() > ON_ZERO_TOLERANCE {
            unitize_or_zero(n).0
        } else {
            n
        };
        let d = -(n[0] * p[0] + n[1] * p[1] + n[2] * p[2]);
        self.equation = [n[0], n[1], n[2], d];
        Some(())
    }

    /// `ON_Plane::IsValid()`.
    fn is_valid(&self) -> bool {
        let [ex, ey, ez, ed] = self.equation;
        if !self.equation.iter().all(|&v| on_is_valid(v)) {
            return false;
        }
        let o = self.origin;
        let x = ex * o[0] + ey * o[1] + ez * o[2] + ed;
        if x.is_nan() {
            return false;
        }
        if x.abs() > ON_ZERO_TOLERANCE {
            let max = o[0].abs().max(o[1].abs()).max(o[2].abs());
            let mut tol = max + ed.abs();
            if tol > 1000.0 && o.iter().all(|&v| on_is_valid(v)) {
                tol *= ON_EPSILON * 10.0;
                if x.abs() > tol {
                    return false;
                }
            } else {
                return false;
            }
        }
        if !is_right_hand_frame(self.xaxis, self.yaxis, self.zaxis) {
            return false;
        }
        // `ON_PlaneEquation::UnitNormal`.
        let n = [ex, ey, ez];
        let unit =
            n.iter().all(|&v| v != ON_UNSET_VALUE) && (length(n) - 1.0).abs() <= ON_SQRT_EPSILON;
        let n = if unit { n } else { unitize_or_zero(n).0 };
        (dot(n, self.zaxis) - 1.0).abs() <= ON_SQRT_EPSILON
    }

    /// `ON_Plane::CreateFromFrame(P, X, Y)`; Err where the equation update would keep the old
    /// equation (never for finite input).
    fn from_frame(p: P3, x: P3, y: P3) -> Result<(Plane, bool), Declined> {
        let xaxis = unitize_or_zero(x).0;
        let d = dot(y, xaxis);
        let yaxis = unitize_or_zero(std::array::from_fn(|k| y[k] - d * xaxis[k])).0;
        let (zaxis, mut ok) = unitize_or_zero(cross(xaxis, yaxis));
        let mut plane = Plane {
            origin: p,
            xaxis,
            yaxis,
            zaxis,
            equation: [0.0; 4],
        };
        plane.update_equation().ok_or(Declined)?;
        if ok {
            ok = plane.is_valid();
            if ok && dot(y, zaxis).abs() > ON_SQRT_EPSILON * length(y) {
                ok = false;
            }
        }
        Ok((plane, ok))
    }
}

// ---------------------------------------------------------------------------
// Curves: a revolved profile and the iso-curves of a revolved surface
// ---------------------------------------------------------------------------

/// A 3-D curve of one of the classes this module evaluates.
#[derive(Debug, Clone)]
pub(crate) enum Curve {
    /// `ON_LineCurve`: `m_line` (`from`, then `to`) and the increasing `m_t`.
    Line { line: [f64; 6], t: (f64, f64) },
    /// `ON_ArcCurve`.
    Arc(Arc),
    /// `ON_NurbsCurve`: homogeneous `(x*w, y*w, z*w, w)` control points (w = 1 when not
    /// rational).
    Nurbs {
        order: usize,
        knots: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
    },
    /// `ON_PolyCurve`: `m_t` (strictly increasing, one more than the segments) and the
    /// segments, each a curve of these classes.
    Poly { t: Vec<f64>, segments: Vec<Curve> },
}

/// Deepest segment nesting a polycurve record may have (Append of a PolyCurve nests it).
const MAX_NESTING: usize = 8;

/// A curve ready to evaluate.
pub(crate) enum Evaluator<'a> {
    Line(&'a [f64; 6], (f64, f64)),
    Arc(&'a Arc),
    Nurbs(Nurbs<'a>, &'a [f64], bool),
    /// `m_t` and each segment with its `Domain()`.
    Poly(&'a [f64], Vec<(Evaluator<'a>, (f64, f64))>),
}

impl Curve {
    /// The curve in one encoded record: an `ON_LineCurve`, `ON_ArcCurve`, `ON_NurbsCurve`, or
    /// an `ON_PolyCurve` of these nested at most [`MAX_NESTING`] deep.
    fn read(data: &[u8]) -> Option<Curve> {
        Curve::read_at(data, 0)
    }

    fn read_at(data: &[u8], depth: usize) -> Option<Curve> {
        let data = &nurbs_record::without_user_data(data)?[..];
        if let Some(r) = nurbs_record::read_line(data) {
            let ok = r
                .line
                .iter()
                .chain([&r.domain.0, &r.domain.1])
                .all(|v| v.is_finite())
                && r.domain.0 < r.domain.1;
            return ok.then_some(Curve::Line {
                line: r.line,
                t: r.domain,
            });
        }
        if let Some(arc) = read_arc(data) {
            return Some(Curve::Arc(arc));
        }
        if let Some(r) = nurbs_record::read_polycurve(data) {
            let t = r.params();
            if depth >= MAX_NESTING
                || !t.iter().all(|v| v.is_finite())
                || !t.windows(2).all(|w| w[0] < w[1])
            {
                return None;
            }
            let segments = r
                .segments
                .iter()
                .map(|s| Curve::read_at(s, depth + 1))
                .collect::<Option<Vec<_>>>()?;
            let curve = Curve::Poly { t, segments };
            return curve.evaluator().is_some().then_some(curve);
        }
        let r = nurbs_record::read(data)?;
        let mut knots = vec![0.0; r.knot_count];
        let mut cvs = vec![0.0; r.cv_doubles()];
        r.write(&mut knots, &mut cvs);
        if !knots.iter().chain(&cvs).all(|v| v.is_finite()) {
            return None;
        }
        let curve = Curve::Nurbs {
            order: r.order,
            knots,
            cvs,
            rational: r.rational,
        };
        curve.evaluator().is_some().then_some(curve)
    }

    pub(crate) fn evaluator(&self) -> Option<Evaluator<'_>> {
        Some(match self {
            Curve::Line { line, t } => Evaluator::Line(line, *t),
            Curve::Arc(arc) => Evaluator::Arc(arc),
            Curve::Nurbs {
                order,
                knots,
                cvs,
                rational,
            } => Evaluator::Nurbs(Nurbs::new(*order, knots, cvs, *rational)?, cvs, *rational),
            // `ON_PolyCurve::Evaluate` fails on a segment whose domain is not increasing.
            Curve::Poly { t, segments } => Evaluator::Poly(
                t,
                segments
                    .iter()
                    .map(|c| {
                        let d = c.domain().ok()?;
                        (d.0 < d.1).then_some((c.evaluator()?, d))
                    })
                    .collect::<Option<Vec<_>>>()?,
            ),
        })
    }

    /// `Domain()`.
    fn domain(&self) -> Result<(f64, f64), Declined> {
        Ok(match self {
            Curve::Line { t, .. } => *t,
            Curve::Arc(arc) => arc.t,
            Curve::Nurbs { .. } => match self.evaluator() {
                Some(Evaluator::Nurbs(n, ..)) => n.domain(),
                _ => return Err(Declined),
            },
            Curve::Poly { t, .. } => (t[0], t[t.len() - 1]),
        })
    }

    /// Every number the curve carries is finite.
    fn is_finite(&self) -> bool {
        match self {
            Curve::Line { line, .. } => line.iter().all(|v| v.is_finite()),
            Curve::Arc(arc) => arc
                .origin
                .iter()
                .chain(&arc.xaxis)
                .chain(&arc.yaxis)
                .chain([&arc.radius])
                .all(|v| v.is_finite()),
            Curve::Nurbs { cvs, .. } => cvs.iter().all(|v| v.is_finite()),
            Curve::Poly { segments, .. } => segments.iter().all(Curve::is_finite),
        }
    }

    /// `ON_Geometry::Rotate(angle, axis, center)` (a non-zero angle): the rotation
    /// `ON_Xform::Rotation` builds, applied by the class's `Transform`.
    fn rotate(&mut self, angle: f64, axis: P3, center: P3) -> Result<(), Declined> {
        let (s, c) = (angle.sin(), angle.cos());
        if s == 0.0 && c == 1.0 {
            return Ok(());
        }
        let m = rotation(s, c, axis, center);
        self.transform(&m)
    }

    /// The class's `Transform(xform)`; a polycurve transforms each segment
    /// (`ON_PolyCurve::Transform`).
    fn transform(&mut self, m: &Xform) -> Result<(), Declined> {
        match self {
            Curve::Line { line, .. } => {
                let from = xform_point(m, [line[0], line[1], line[2]]);
                let to = xform_point(m, [line[3], line[4], line[5]]);
                line[..3].copy_from_slice(&from);
                line[3..].copy_from_slice(&to);
            }
            Curve::Nurbs { cvs, rational, .. } => transform_point_list(m, *rational, cvs),
            Curve::Arc(arc) => transform_arc(arc, m)?,
            Curve::Poly { segments, .. } => {
                for segment in segments {
                    segment.transform(m)?;
                }
            }
        }
        Ok(())
    }
}

/// `ON_Circle::Transform(xform)` on an arc.
///
/// The identity (a rotation by a whole turn, snapped to none) makes `ON_Plane::Transform`
/// return the arc plane's `IsValid()`, which this record does not carry in full: the plane is
/// kept either way, and the radius too unless a valid plane's scale factor is more than
/// `ON_SQRT_EPSILON` from 1, which is declined.
fn transform_arc(arc: &mut Arc, m: &Xform) -> Result<(), Declined> {
    let (x0, y0) = (arc.xaxis, arc.yaxis);
    if is_identity(m) {
        let s = radius_scale(m, x0, y0, x0, y0);
        return if s > 0.0 && (s - 1.0).abs() > ON_SQRT_EPSILON {
            Err(Declined)
        } else {
            Ok(())
        };
    }
    let origin = xform_point(m, arc.origin);
    let vector_xform = m[3] == [0.0, 0.0, 0.0, 1.0];
    let axis = |v: P3| {
        if vector_xform {
            xform_vector(m, v)
        } else {
            let tip: P3 = std::array::from_fn(|k| arc.origin[k] + v[k]);
            sub(xform_point(m, tip), origin)
        }
    };
    let (plane, ok) = Plane::from_frame(origin, axis(x0), axis(y0))?;
    if !ok {
        return Ok(()); // openNURBS restores the original plane and keeps the radius
    }
    arc.origin = plane.origin;
    arc.xaxis = plane.xaxis;
    arc.yaxis = plane.yaxis;
    let s = radius_scale(m, x0, y0, plane.xaxis, plane.yaxis);
    if s > 0.0 && (s - 1.0).abs() > ON_SQRT_EPSILON {
        arc.radius *= s;
    }
    Ok(())
}

/// `ON_Circle::Transform`'s scale factor `s` in the circle's plane: `xform` applied to the old
/// axes `x0`, `y0`, measured against the new axes `x1`, `y1`.
fn radius_scale(m: &Xform, x0: P3, y0: P3, x1: P3, y1: P3) -> f64 {
    const ZTOL: f64 = 1.0e-12;
    let sign = |x: f64| if x > 0.0 { 1.0 } else { -1.0 };
    let v = xform_vector(m, x0);
    let (mut a, mut b) = (dot(v, x1), dot(v, y1));
    let mut r1;
    if a.abs() >= b.abs() {
        r1 = a.abs();
        if r1 > 0.0 {
            a = sign(a);
            b /= r1;
            if b.abs() <= ZTOL {
                b = 0.0;
                if (1.0 - r1).abs() <= ZTOL {
                    r1 = 1.0;
                }
            }
        }
    } else {
        r1 = b.abs();
        b = sign(b);
        a /= r1;
        if a.abs() <= ZTOL {
            a = 0.0;
            if (1.0 - r1).abs() <= ZTOL {
                r1 = 1.0;
            }
        }
    }
    let v = xform_vector(m, y0);
    let (mut c, mut d) = (dot(v, x1), dot(v, y1));
    let mut r2;
    if d.abs() >= c.abs() {
        r2 = d.abs();
        if r2 > 0.0 {
            d = sign(d);
            c /= r2;
            if c.abs() <= ZTOL {
                c = 0.0;
                if (1.0 - r2).abs() <= ZTOL {
                    r2 = 1.0;
                }
            }
        }
    } else {
        r2 = c.abs();
        c = sign(c);
        d /= r2;
        if d.abs() <= ZTOL {
            d = 0.0;
            if (1.0 - r2).abs() <= ZTOL {
                r2 = 1.0;
            }
        }
    }
    if b == 0.0 && c == 0.0 && (r1 - r2).abs() <= ON_SQRT_EPSILON * (r1 + r2) {
        if r1 == r2 {
            r1
        } else {
            0.5 * (r1 + r2)
        }
    } else {
        (r1 * r2 * (a * d - b * c)).abs().sqrt()
    }
}

impl Evaluator<'_> {
    /// `PointAt(t)`.
    pub(crate) fn point(&self, t: f64) -> P3 {
        match self {
            Evaluator::Line(line, (t0, t1)) => line_point(line, *t0, *t1, t),
            Evaluator::Arc(arc) => arc.point(t),
            Evaluator::Nurbs(n, ..) => n.point(t),
            Evaluator::Poly(knots, segments) => {
                let (i, s) = poly_segment(knots, segments, t);
                segments[i].0.point(s)
            }
        }
    }

    /// `DerivativeAt(t, 1)`: the point and the first derivative.
    pub(crate) fn point_and_tangent(&self, t: f64) -> [P3; 2] {
        match self {
            Evaluator::Line(line, (t0, t1)) => {
                let dt = t1 - t0;
                let d: P3 = std::array::from_fn(|k| (line[3 + k] - line[k]) / dt);
                [line_point(line, *t0, *t1, t), d]
            }
            Evaluator::Arc(arc) => {
                let [p, d, _] = arc.evaluate(t);
                [p, d]
            }
            Evaluator::Nurbs(n, ..) => n.point_and_tangent(t),
            Evaluator::Poly(knots, segments) => {
                let (i, s) = poly_segment(knots, segments, t);
                let (segment, (s0, s1)) = &segments[i];
                let [p, mut v] = segment.point_and_tangent(s);
                let (t0, t1) = (knots[i], knots[i + 1]);
                // The chain rule onto the polycurve's parameter.
                if s1 - s0 != t1 - t0 && t0 != t1 {
                    let d = (s1 - s0) / (t1 - t0);
                    v = v.map(|x| d * x);
                }
                [p, v]
            }
        }
    }

    /// `IsClosed`.
    pub(crate) fn is_closed(&self) -> Result<bool, Declined> {
        match self {
            Evaluator::Line(..) => Ok(false),
            Evaluator::Arc(arc) => Ok(arc_is_circle(arc)),
            Evaluator::Nurbs(n, cvs, rational) => {
                is_closed(n, cvs, *rational).map_err(|_| Declined)
            }
            Evaluator::Poly(knots, segments) => {
                if segments.len() == 1 {
                    return segments[0].0.is_closed();
                }
                // `ON_Curve::IsClosed()` and then no gap (`FindNextGap(0) <= 0`). The ends are
                // evaluated from inside the domain; at an exact end the side changes nothing.
                let d = (knots[0], knots[knots.len() - 1]);
                let same = |a: P3, b: P3| points_are_coincident(3, false, &a, &b);
                let (a, p) = (
                    self.point(parameter_at(d, 0.0)),
                    self.point(parameter_at(d, 1.0)),
                );
                if !same(a, p) {
                    return Ok(false);
                }
                let b = self.point(parameter_at(d, 1.0 / 3.0));
                let c = self.point(parameter_at(d, 2.0 / 3.0));
                if same(a, b) || same(a, c) || same(p, b) || same(p, c) {
                    return Ok(false);
                }
                Ok(!segments.windows(2).any(|w| has_gap(&w[0], &w[1])))
            }
        }
    }
}

/// `ON_PolyCurve::Evaluate`'s segment for `t` (`ON_NurbsSpanIndex(2, count + 1, m_t, t, 0, 0)`)
/// and `t` mapped from `[m_t[i], m_t[i+1]]` onto the segment's domain as openNURBS maps it.
fn poly_segment(knots: &[f64], segments: &[(Evaluator<'_>, (f64, f64))], t: f64) -> (usize, f64) {
    let i = span_index(2, segments.len() + 1, knots, t, 0, 0);
    let (s0, s1) = segments[i].1;
    let (t0, t1) = (knots[i], knots[i + 1]);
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
    (i, s)
}

/// `ON_PolyCurve::HasGapAt`: the first segment's end and the next one's start are not
/// coincident, beyond an arc's small allowance.
fn has_gap(c0: &(Evaluator<'_>, (f64, f64)), c1: &(Evaluator<'_>, (f64, f64))) -> bool {
    let p0 = c0.0.point(c0.1 .1);
    let p1 = c1.0.point(c1.1 .0);
    if points_are_coincident(3, false, &p0, &p1) {
        return false;
    }
    let arc_tol = |e: &Evaluator<'_>| match e {
        Evaluator::Arc(arc) => Some(arc.radius * (arc.angle.1 - arc.angle.0) * 1.0e-10),
        _ => None,
    };
    let (a0, a1) = (arc_tol(&c0.0), arc_tol(&c1.0));
    if a0.is_none() && a1.is_none() {
        return true;
    }
    let mut tol = ON_ZERO_TOLERANCE;
    for t in [a0.unwrap_or(0.0), a1.unwrap_or(0.0)] {
        if tol < t {
            tol = t;
        }
    }
    on_length3d(p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]) > tol
}

/// `ON_Arc::IsCircle()`.
fn arc_is_circle(arc: &Arc) -> bool {
    ((arc.angle.1 - arc.angle.0).abs() - 2.0 * ON_PI).abs() <= ON_ZERO_TOLERANCE
}

// ---------------------------------------------------------------------------
// ON_PlaneSurface
// ---------------------------------------------------------------------------

/// An `ON_PlaneSurface`: the plane's origin and axes, `m_domain` and `m_extents`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlaneSurface {
    origin: P3,
    xaxis: P3,
    yaxis: P3,
    domain: [(f64, f64); 2],
    extents: [(f64, f64); 2],
}

/// The plane surface in one encoded `ON_PlaneSurface` record, or None. The payload
/// (`ON_PlaneSurface::Write`) is chunk version 1.1, `WritePlane` (origin, x, y and z axes and
/// the plane equation), the two domains and the two extents. Only finite values on increasing
/// intervals are recognised.
pub(crate) fn read_plane(data: &[u8]) -> Option<PlaneSurface> {
    let p = class_payload(data, &PLANE_SURFACE_UUID)?;
    if p.len() != 1 + 24 * 8 || p[0] != 0x11 {
        return None;
    }
    let body = &p[1..];
    let d = |i: usize| le_f64(body, i);
    if !(0..24).all(|i| d(i).is_finite()) {
        return None;
    }
    let plane = PlaneSurface {
        origin: [d(0), d(1), d(2)],
        xaxis: [d(3), d(4), d(5)],
        yaxis: [d(6), d(7), d(8)],
        domain: [(d(16), d(17)), (d(18), d(19))],
        extents: [(d(20), d(21)), (d(22), d(23))],
    };
    plane
        .domain
        .iter()
        .chain(&plane.extents)
        .all(|&i| is_increasing(i))
        .then_some(plane)
}

impl PlaneSurface {
    /// `ON_PlaneSurface::Evaluate(s, t, 0, ...)`: `m_plane.PointAt` at the parameters mapped
    /// from `m_domain` onto `m_extents`.
    fn point(&self, mut s: f64, mut t: f64) -> P3 {
        if intervals_differ(self.extents[0], self.domain[0]) {
            s = parameter_at(self.extents[0], normalized_parameter_at(self.domain[0], s));
        }
        if intervals_differ(self.extents[1], self.domain[1]) {
            t = parameter_at(self.extents[1], normalized_parameter_at(self.domain[1], t));
        }
        let (o, x, y) = (self.origin, self.xaxis, self.yaxis);
        std::array::from_fn(|k| o[k] + s * x[k] + t * y[k])
    }
}

// ---------------------------------------------------------------------------
// ON_RevSurface
// ---------------------------------------------------------------------------

/// An `ON_RevSurface`: `m_axis`, `m_angle`, `m_t`, `m_bTransposed` and the profile curve.
#[derive(Debug, Clone)]
pub(crate) struct RevSurface {
    from: P3,
    to: P3,
    angle: (f64, f64),
    t: (f64, f64),
    transposed: bool,
    curve: Curve,
}

/// The fixed part of an `ON_RevSurface::Write` payload: chunk version, `m_axis`, `m_angle`,
/// `m_t`, `m_bbox`, `m_bTransposed` and the have-curve flag.
const REV_FIXED: usize = 1 + 16 * 8 + 4 + 1;

/// The surface of revolution in one encoded `ON_RevSurface` record, or None. The payload
/// (`ON_RevSurface::Write`) is chunk version 2.0, `m_axis` (6 doubles), `m_angle`, `m_t`, a
/// bounding box, `m_bTransposed` as an int, a char that must be 1, and the profile curve as a
/// whole nested `WriteObject` record. As for a polycurve, the payload's CRC-32 covers the bytes
/// before the nested record, which carries its own. Recognised only with finite values, an
/// increasing `m_angle` no longer than a turn, an increasing `m_t`, and a profile this module
/// reads.
pub(crate) fn read_rev(data: &[u8]) -> Option<RevSurface> {
    let (payload, crc) = class_payload_and_crc(data, &REV_SURFACE_UUID)?;
    if payload.len() <= REV_FIXED || payload[0] != 0x20 {
        return None;
    }
    if crc32(&payload[..REV_FIXED]) != crc {
        return None;
    }
    let body = &payload[1..];
    let d = |i: usize| le_f64(body, i);
    if !(0..10).all(|i| d(i).is_finite()) {
        return None;
    }
    let transposed = match i32::from_le_bytes(payload[129..133].try_into().unwrap()) {
        0 => false,
        1 => true,
        _ => return None,
    };
    if payload[133] != 1 {
        return None;
    }
    let curve = Curve::read(&payload[REV_FIXED..])?;
    let rev = RevSurface {
        from: [d(0), d(1), d(2)],
        to: [d(3), d(4), d(5)],
        angle: (d(6), d(7)),
        t: (d(8), d(9)),
        transposed,
        curve,
    };
    let turn = interval_length(rev.angle);
    (is_increasing(rev.angle)
        && turn <= 2.0 * ON_PI + ON_ZERO_TOLERANCE
        && turn > ON_ZERO_TOLERANCE
        && is_increasing(rev.t))
    .then_some(rev)
}

impl RevSurface {
    fn profile(&self) -> Result<Evaluator<'_>, Declined> {
        self.curve.evaluator().ok_or(Declined)
    }

    /// `ON_RevSurface::Domain(dir)`.
    fn domain(&self, dir: usize) -> Result<(f64, f64), Declined> {
        if (dir == 0) != self.transposed {
            Ok(self.t)
        } else {
            self.curve.domain()
        }
    }

    /// `ON_RevSurface::IsClosed(dir)`.
    fn is_closed(&self, dir: usize) -> Result<bool, Declined> {
        if (dir == 0) != self.transposed {
            Ok(interval_length(self.angle) >= 2.0 * ON_PI - ON_ZERO_TOLERANCE)
        } else {
            self.profile()?.is_closed()
        }
    }

    /// `ON_RevSurface::Evaluate(s, t, 0, ...)`.
    fn point(&self, s: f64, t: f64) -> Result<P3, Declined> {
        let (mut s, t) = if self.transposed { (t, s) } else { (s, t) };
        if intervals_differ(self.t, self.angle) && self.t.1 != self.t.0 {
            s = parameter_at(self.angle, normalized_parameter_at(self.t, s));
        }
        let (a, b) = (s.cos(), s.sin());
        let c = finite(self.profile()?.point(t))?;
        let zaxis = line_tangent(self.from, self.to);
        let xaxis = unitize_or_zero(perpendicular_to(zaxis)).0;
        let yaxis = cross(zaxis, xaxis);
        let pt = sub(c, self.from);
        let (v0, v1, v2) = (dot(pt, xaxis), dot(pt, yaxis), dot(pt, zaxis));
        let x = a * v0 - b * v1;
        let y = b * v0 + a * v1;
        let z = v2;
        finite(std::array::from_fn(|k| {
            x * xaxis[k] + y * yaxis[k] + z * zaxis[k] + self.from[k]
        }))
    }

    /// `ON_RevSurface::IsoCurve(dir, c)`.
    fn iso_curve(&self, dir: usize, c: f64) -> Result<Curve, Declined> {
        if (dir == 0) != self.transposed {
            // The circle (arc) through the profile point at `c`, about the axis.
            let profile = self.profile()?;
            let closest = |p: P3| line_closest_point(self.from, self.to, p);
            let p = finite(profile.point(c))?;
            let origin = closest(p);
            let zaxis = line_tangent(self.from, self.to);
            let radial = sub(p, origin);
            let radius = length(radial);
            let xaxis = match on_unitize(radial) {
                Some(x) => x,
                None => {
                    let p = finite(profile.point(parameter_at(self.curve.domain()?, 0.5)))?;
                    match on_unitize(sub(p, closest(p))) {
                        Some(x) => x,
                        None => perpendicular_to(zaxis),
                    }
                }
            };
            let yaxis = unitize_or_zero(cross(zaxis, xaxis)).0;
            // `ON_Arc::Create(circle, m_angle)`: m_angle increases (`read_rev`).
            let mut angle = self.angle;
            if interval_length(angle) > 2.0 * ON_PI {
                angle.1 = angle.0 + 2.0 * ON_PI;
            }
            let arc = Arc {
                origin,
                xaxis,
                yaxis,
                radius,
                angle,
                t: self.t,
            };
            if ![origin, xaxis, yaxis]
                .iter()
                .flatten()
                .chain([&radius])
                .all(|v| v.is_finite())
            {
                return Err(Declined);
            }
            Ok(Curve::Arc(arc))
        } else {
            // The profile, rotated about the axis.
            let mut curve = self.curve.clone();
            let mut a = c;
            if intervals_differ(self.t, self.angle) {
                a = parameter_at(self.angle, normalized_parameter_at(self.t, c));
            }
            if a != 0.0 {
                curve.rotate(a, sub(self.to, self.from), self.from)?;
            }
            if !curve.is_finite() || curve.evaluator().is_none() {
                return Err(Declined);
            }
            Ok(curve)
        }
    }
}

// ---------------------------------------------------------------------------
// The surfaces surface_display reads
// ---------------------------------------------------------------------------

/// A non-NURBS surface whose display grid lines Rust places.
#[derive(Debug, Clone)]
pub(crate) enum Analytic {
    Plane(PlaneSurface),
    Rev(RevSurface),
}

/// The plane or revolved surface in one encoded record, or None.
pub(crate) fn read(data: &[u8]) -> Option<Analytic> {
    if let Some(p) = read_plane(data) {
        return Some(Analytic::Plane(p));
    }
    read_rev(data).map(Analytic::Rev)
}

impl Analytic {
    /// `Domain(dir)`.
    pub(crate) fn domain(&self, dir: usize) -> Result<(f64, f64), Declined> {
        match self {
            Analytic::Plane(p) => Ok(p.domain[dir]),
            Analytic::Rev(r) => r.domain(dir),
        }
    }

    /// `IsClosed(dir)`.
    pub(crate) fn is_closed(&self, dir: usize) -> Result<bool, Declined> {
        match self {
            Analytic::Plane(_) => Ok(false),
            Analytic::Rev(r) => r.is_closed(dir),
        }
    }

    /// `PointAt(s, t)`.
    pub(crate) fn point(&self, s: f64, t: f64) -> Result<P3, Declined> {
        match self {
            Analytic::Plane(p) => finite(p.point(s, t)),
            Analytic::Rev(r) => r.point(s, t),
        }
    }

    /// `IsoCurve(dir, c)`; a plane's is declined (never reached: see the module notes).
    pub(crate) fn iso_curve(&self, dir: usize, c: f64) -> Result<Curve, Declined> {
        match self {
            Analytic::Plane(_) => Err(Declined),
            Analytic::Rev(r) => r.iso_curve(dir, c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_snaps_noise_and_keeps_the_center_fixed() {
        // A quarter turn about z whose sine and cosine carry noise is snapped exact.
        let m = rotation(1.0 - 1e-12, 1e-12, [0.0, 0.0, 2.0], [1.0, 2.0, 3.0]);
        assert_eq!(m[0][..3], [0.0, -1.0, 0.0]);
        assert_eq!(m[1][..3], [1.0, 0.0, 0.0]);
        assert_eq!(xform_point(&m, [1.0, 2.0, 3.0]), [1.0, 2.0, 3.0]);
        // A rotation snapped to none stays the identity, translation and all.
        let m = rotation(1e-9, 1.0 - 1e-17, [0.0, 0.0, 1.0], [5.0, 0.0, 0.0]);
        assert!(is_identity(&m));
        // Noise below ON_SQRT_EPSILON (but above ON_EPSILON) is snapped by the first test.
        let m = rotation(1e-9, 1.0 - 1e-12, [0.0, 0.0, 1.0], [5.0, 0.0, 0.0]);
        assert!(is_identity(&m));
        // An unnormalised sine and cosine are unitized first.
        let m = rotation(0.6 * 2.0, 0.8 * 2.0, [0.0, 0.0, 1.0], [0.0; 3]);
        assert_eq!(m[0][0], 0.8);
        assert_eq!(m[1][0], 0.6);
    }

    #[test]
    fn perpendicular_to_follows_the_largest_coordinate() {
        let bits = |v: P3| v.map(f64::to_bits);
        // |z| > |x| >= |y|: (a, b) = (z, -x) into (x, z).
        assert_eq!(
            bits(perpendicular_to([0.0, 0.0, 1.0])),
            bits([1.0, 0.0, -0.0])
        );
        // |x| >= |y| >= |z|: (a, b) = (x, -y) into (y, x).
        assert_eq!(
            bits(perpendicular_to([3.0, 2.0, 1.0])),
            bits([-2.0, 3.0, 0.0])
        );
        // |y| > |z| >= |x|.
        assert_eq!(
            bits(perpendicular_to([1.0, 3.0, 2.0])),
            bits([0.0, -2.0, 3.0])
        );
    }

    fn fnv(values: &[f64]) -> u64 {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .fold(0xcbf2_9ce4_8422_2325, |h, b| {
                (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
            })
    }

    /// Each frozen record's `IsClosed`, `PointAt`, and its iso-curves' `IsClosed`, `PointAt`
    /// and `DerivativeAt(t, 1)`, bit for bit with rhino3dm 8.35.0 (captured twice, and under the
    /// gate's libm preload, byte-identical).
    #[test]
    fn evaluations_match_rhino3dm_bit_for_bit() {
        let records = include_str!("../tests/fixtures/surface_records_frozen_linux.txt");
        let evals = include_str!("../tests/fixtures/surface_records_eval_linux.txt");
        assert_eq!(evaluations(records, evals, 1), 256);
    }

    /// The same for `surface_records_more_linux.txt`: records with user data, polycurve
    /// profiles and bare extrusions.
    #[test]
    fn more_evaluations_match_rhino3dm_bit_for_bit() {
        let records = include_str!("../tests/fixtures/surface_records_more_linux.txt");
        let evals = include_str!("../tests/fixtures/surface_records_more_eval_linux.txt");
        assert_eq!(evaluations(records, evals, 2), 101);
    }

    /// The rows of `evals` checked against `records`, whose record is field `field`.
    fn evaluations(records: &str, evals: &str, field: usize) -> usize {
        let records: Vec<&str> = records.lines().filter(|l| !l.starts_with('#')).collect();
        let mut rows = 0;
        for line in evals.lines().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = line.split('\t').collect();
            let r: Vec<&str> = records[f[0].parse::<usize>().unwrap()]
                .split('\t')
                .collect();
            assert_eq!(r[0], f[1]);
            let hex = r[field];
            let data: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            let srf = read(&nurbs_record::without_user_data(&data).unwrap()).unwrap();
            let lerp = |d: (f64, f64), x: f64| d.0 + (d.1 - d.0) * x;
            let mut vals = Vec::new();
            for d in 0..2 {
                vals.push(if srf.is_closed(d).unwrap() { 1.0 } else { 0.0 });
            }
            let (du, dv) = (srf.domain(0).unwrap(), srf.domain(1).unwrap());
            for (fu, fv) in [(0.0, 0.0), (0.3, 0.7), (1.0, 0.45)] {
                vals.extend(srf.point(lerp(du, fu), lerp(dv, fv)).unwrap());
            }
            if let Analytic::Rev(_) = srf {
                for d in 0..2 {
                    let (dom, oth) = (srf.domain(d).unwrap(), srf.domain(1 - d).unwrap());
                    for fc in [0.0, 0.37, 1.0] {
                        let iso = srf.iso_curve(d, lerp(oth, fc)).unwrap();
                        let e = iso.evaluator().unwrap();
                        vals.push(if e.is_closed().unwrap() { 1.0 } else { 0.0 });
                        for ft in [0.0, 0.37, 1.0] {
                            let t = lerp(dom, ft);
                            vals.extend(e.point(t));
                            let [p, v] = e.point_and_tangent(t);
                            vals.extend(p);
                            vals.extend(v);
                        }
                    }
                }
            }
            assert_eq!(vals.len(), f[2].parse::<usize>().unwrap(), "{line}");
            assert_eq!(
                format!("{:016x}", fnv(&vals)),
                f[3],
                "row {} {}",
                f[0],
                f[1]
            );
            rows += 1;
        }
        rows
    }
}
