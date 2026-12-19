//! `ON_PlaneSurface`, `ON_RevSurface` and `ON_Extrusion` read from their `Encode()` records,
//! with the parts of their openNURBS evaluation that `bridge._surface_axis_params` reaches.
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
//! * `ON_Extrusion` (opennurbs_beam.cpp): `Read` (chunk version 1.3, the nested 2-D profile
//!   record, the anonymous chunk's CRC over the fields), `Domain`, `IsClosed`, `Evaluate` and
//!   `IsoCurve`: `ON_GetEndCapTransformation` at both ends of the path (`ON_Xform::Rotation`
//!   from the world XY plane onto the end frame, then the miter rotation and scale when a
//!   miter normal is set), blended along the path; along the path an `ON_LineCurve` between
//!   the two transformed profile points, across it the profile under the blended transform.
//!
//! The profile curve may be an `ON_LineCurve`, an `ON_ArcCurve`, an `ON_NurbsCurve`, an
//! `ON_PolylineCurve` (`ON_PolylineCurve::Evaluate`, `ON_Polyline::IsClosed(0)`), read by their
//! own readers, or an `ON_PolyCurve` of these (nested at most eight deep), evaluated as
//! `ON_PolyCurve::Evaluate` does (segment from `ON_NurbsSpanIndex`, the parameter mapped onto
//! the segment, the chain rule on derivatives), closed as `ON_PolyCurve::IsClosed` decides
//! (`ON_Curve::IsClosed`, then `HasGapAt` with its arc allowance) and transformed segment by
//! segment. An extrusion profile is 2-D and held as `ChangeDimension(3)` makes it; a 2-D arc
//! is not recognised (openNURBS may convert one to NURBS to transform it), nor is any other
//! class. Nothing
//! is converted and nothing is approximated: each evaluator is the class's own formula on the
//! class's own numbers. Anything not decided exactly is declined, and Python runs.
use crate::detmath::DetMath;

use crate::curvex::{
    line_closest_point, on_is_valid, on_length3d, span_index, ON_EPSILON, ON_UNSET_VALUE,
    ON_ZERO_TOLERANCE,
};
use crate::nearest::{tuneup_evaluation_parameter, Nurbs};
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
pub(crate) struct Plane {
    pub(crate) origin: P3,
    pub(crate) xaxis: P3,
    pub(crate) yaxis: P3,
    pub(crate) zaxis: P3,
    pub(crate) equation: [f64; 4],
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
    pub(crate) fn is_valid(&self) -> bool {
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
    /// `ON_PolylineCurve`: `m_pline` and `m_t` (strictly increasing, one per point).
    Polyline { points: Vec<P3>, t: Vec<f64> },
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
    /// `m_pline` and `m_t`.
    Polyline(&'a [P3], &'a [f64]),
}

impl Curve {
    /// The curve in one encoded record: an `ON_LineCurve`, `ON_ArcCurve`, `ON_NurbsCurve`, or
    /// an `ON_PolyCurve` of these nested at most [`MAX_NESTING`] deep.
    pub(crate) fn read(data: &[u8]) -> Option<Curve> {
        Curve::read_at(data, 0, 3)
    }

    /// The curve in one record of a curve of dimension `dim`: 3, or 2 for an extrusion
    /// profile, held as `ChangeDimension(3)` makes it (a NURBS curve's points get z = 0; a
    /// line or polyline keeps its points, whose z must then be 0). A 2-D arc is not read.
    fn read_at(data: &[u8], depth: usize, dim: i32) -> Option<Curve> {
        let data = &nurbs_record::without_user_data(data)?[..];
        let flat = |z: &[f64]| dim == 3 || z.iter().all(|z| z.to_bits() == 0);
        if let Some(r) = nurbs_record::read_polyline_dim(data, dim) {
            let (points, t) = r.arrays();
            let ok = points.len() >= 2
                && points.iter().flatten().chain(&t).all(|v| v.is_finite())
                && t.windows(2).all(|w| w[0] < w[1])
                && flat(&points.iter().map(|p| p[2]).collect::<Vec<_>>());
            return ok.then_some(Curve::Polyline { points, t });
        }
        if let Some(r) = nurbs_record::read_line_dim(data, dim) {
            if !flat(&[r.line[2], r.line[5]]) {
                return None;
            }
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
        if dim == 3 {
            if let Some(arc) = read_arc(data) {
                return Some(Curve::Arc(arc));
            }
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
                .map(|s| Curve::read_at(s, depth + 1, dim))
                .collect::<Option<Vec<_>>>()?;
            let curve = Curve::Poly { t, segments };
            return curve.evaluator().is_some().then_some(curve);
        }
        let r = if dim == 3 {
            nurbs_record::read(data)?
        } else {
            nurbs_record::read_dim2(data)?
        };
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
            Curve::Polyline { points, t } => Evaluator::Polyline(points, t),
        })
    }

    /// `Domain()`.
    pub(crate) fn domain(&self) -> Result<(f64, f64), Declined> {
        Ok(match self {
            Curve::Line { t, .. } => *t,
            Curve::Arc(arc) => arc.t,
            Curve::Nurbs { .. } => match self.evaluator() {
                Some(Evaluator::Nurbs(n, ..)) => n.domain(),
                _ => return Err(Declined),
            },
            Curve::Poly { t, .. } => (t[0], t[t.len() - 1]),
            Curve::Polyline { t, .. } => (t[0], t[t.len() - 1]),
        })
    }

    /// Sorted unique span breakpoints across the curve's domain.
    pub(crate) fn span_breaks(&self) -> Result<Vec<f64>, Declined> {
        let (d0, d1) = self.domain()?;
        if !d0.is_finite() || !d1.is_finite() || d1 <= d0 {
            return Err(Declined);
        }
        let eps = (d1 - d0) * 1e-12;
        let mut breaks = vec![d0];
        let mut push_interior = |val: f64| {
            if val.is_finite()
                && val > d0 + eps
                && val < d1 - eps
                && breaks.last().is_none_or(|&prev| val - prev > eps)
            {
                breaks.push(val);
            }
        };
        match self {
            Curve::Line { .. } | Curve::Arc(_) => {}
            Curve::Nurbs {
                order, knots, cvs, ..
            } => {
                let count = cvs.len() / 4;
                if *order >= 2 && count >= *order && knots.len() == count + *order - 2 {
                    for &k in &knots[*order - 1..count - 1] {
                        push_interior(k);
                    }
                }
            }
            Curve::Polyline { t, .. } => {
                for &ti in t {
                    push_interior(ti);
                }
            }
            Curve::Poly { t, segments } => {
                for (i, seg) in segments.iter().enumerate() {
                    let (Some(&a), Some(&b)) = (t.get(i), t.get(i + 1)) else {
                        return Err(Declined);
                    };
                    if i > 0 {
                        push_interior(a);
                    }
                    let (s0, s1) = seg.domain()?;
                    if s1 > s0 {
                        for sb in seg.span_breaks()? {
                            let u = (sb - s0) / (s1 - s0);
                            if u > 1e-12 && u < 1.0 - 1e-12 {
                                push_interior(a + u * (b - a));
                            }
                        }
                    }
                }
            }
        }
        breaks.push(d1);
        Ok(breaks)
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
            Curve::Polyline { points, .. } => points.iter().flatten().all(|v| v.is_finite()),
        }
    }

    /// `ON_Geometry::Rotate(angle, axis, center)` (a non-zero angle): the rotation
    /// `ON_Xform::Rotation` builds, applied by the class's `Transform`.
    fn rotate(&mut self, angle: f64, axis: P3, center: P3) -> Result<(), Declined> {
        let (s, c) = (angle.dsin(), angle.dcos());
        if s == 0.0 && c == 1.0 {
            return Ok(());
        }
        let m = rotation(s, c, axis, center);
        self.transform(&m)
    }

    /// An extrusion profile's `Transform(xform)` (`ON_Extrusion::IsoCurve`): as
    /// [`Curve::transform`], but `ON_TransformPointList` refuses a point whose weight row is 0,
    /// which openNURBS answers by converting the curve; that is declined.
    fn transform_points(&mut self, m: &Xform) -> Result<(), Declined> {
        let zero_w = |p: &[f64]| m[3][0] * p[0] + m[3][1] * p[1] + m[3][2] * p[2] + m[3][3] == 0.0;
        let refused = match &*self {
            Curve::Nurbs {
                cvs,
                rational: false,
                ..
            } => cvs.chunks_exact(4).any(zero_w),
            Curve::Polyline { points, .. } => points.iter().any(|p| zero_w(p)),
            Curve::Nurbs { .. } | Curve::Line { .. } => false,
            Curve::Arc(_) => true,
            Curve::Poly { segments, .. } => {
                let mut segments = segments.clone();
                return {
                    for s in &mut segments {
                        s.transform_points(m)?;
                    }
                    if let Curve::Poly { segments: mine, .. } = self {
                        *mine = segments;
                    }
                    Ok(())
                };
            }
        };
        if refused {
            return Err(Declined);
        }
        self.transform(m)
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
            // `ON_TransformPointList(3, false, ...)` on `m_pline`.
            Curve::Polyline { points, .. } => {
                let mut flat: Vec<f64> = points
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2], 1.0])
                    .collect();
                transform_point_list(m, false, &mut flat);
                for (p, q) in points.iter_mut().zip(flat.chunks_exact(4)) {
                    p.copy_from_slice(&q[..3]);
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
            Evaluator::Polyline(points, knots) => polyline_evaluate(points, knots, t)[0],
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
            Evaluator::Polyline(points, knots) => polyline_evaluate(points, knots, t),
        }
    }

    /// `Evaluate(t, der_count, 3, v, side, nullptr)` for `der_count <= 2`: the point and the
    /// first two derivatives (rows past `der_count` are zero). `side` is openNURBS's: 0, -1 /
    /// +1 from below / above, or -2 / +2 as `ON_PolyCurve::Evaluate` hands a mapped parameter
    /// on (then tuned up onto a span end within `1e-10` of the span). A line, an arc and a
    /// polyline span ignore it beyond the span they pick. Declined where openNURBS would fail.
    pub(crate) fn evaluate(
        &self,
        t: f64,
        der_count: usize,
        side: i32,
    ) -> Result<[P3; 3], Declined> {
        let mut v = [[0.0; 3]; 3];
        match self {
            Evaluator::Line(line, (t0, t1)) => {
                v[0] = line_point(line, *t0, *t1, t);
                if der_count >= 1 {
                    let dt = t1 - t0;
                    v[1] = std::array::from_fn(|k| (line[3 + k] - line[k]) / dt);
                }
            }
            Evaluator::Arc(arc) => {
                let w = arc.evaluate(t);
                v[..=der_count].copy_from_slice(&w[..=der_count]);
            }
            Evaluator::Nurbs(n, ..) => {
                let w = n.evaluate_from_side(t, der_count, side);
                v[..=der_count].copy_from_slice(&w[..=der_count]);
            }
            Evaluator::Poly(knots, segments) => {
                let count = segments.len();
                let mut t = t;
                let mut i = span_index(2, count + 1, knots, t, side, 0);
                if side == -2 || side == 2 {
                    if let Some(a) = tuneup_evaluation_parameter(side, knots[i], knots[i + 1], t) {
                        t = a;
                        i = span_index(2, count + 1, knots, t, side, i);
                    }
                }
                let (segment, (s0, s1)) = &segments[i];
                let (s0, s1) = (*s0, *s1);
                let (t0, t1) = (knots[i], knots[i + 1]);
                let mut side = side;
                let s = if s0 == t0 && s1 == t1 {
                    t
                } else {
                    let s = poly_map(t0, t1, s0, s1, t);
                    if side == -1 {
                        side = -2;
                    } else if side == 1 {
                        side = 2;
                    }
                    s
                };
                v = segment.evaluate(s, der_count, side)?;
                if der_count > 0 && s1 - s0 != t1 - t0 && t0 != t1 {
                    // The chain rule onto the polycurve's parameter.
                    let d = (s1 - s0) / (t1 - t0);
                    let mut f = d;
                    for row in v.iter_mut().take(der_count + 1).skip(1) {
                        *row = row.map(|x| f * x);
                        f *= d;
                    }
                }
            }
            Evaluator::Polyline(points, knots) => {
                let count = points.len();
                let mut t = t;
                let mut i = span_index(2, count, knots, t, side, 0);
                if side == -2 || side == 2 {
                    if let Some(a) = tuneup_evaluation_parameter(side, knots[i], knots[i + 1], t) {
                        t = a;
                        i = span_index(2, count, knots, t, side, i);
                    }
                }
                let w = polyline_span(points, knots, i, t);
                v[..=der_count.min(1)].copy_from_slice(&w[..=der_count.min(1)]);
            }
        }
        if v.iter().flatten().all(|x| x.is_finite()) {
            Ok(v)
        } else {
            Err(Declined)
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
            // `ON_Polyline::IsClosed(0.0)`.
            Evaluator::Polyline(points, _) => {
                let n = points.len() - 1;
                let same = |a: &P3, b: &P3| points_are_coincident(3, false, a, b);
                Ok(n >= 3
                    && same(&points[0], &points[n])
                    && points[1..n]
                        .iter()
                        .any(|p| !same(p, &points[0]) && !same(p, &points[n])))
            }
        }
    }
}

/// `ON_PolylineCurve::Evaluate(t, 1, ...)` at side 0: the segment from
/// `ON_NurbsSpanIndex(2, count, m_t, t, 0, 0)`, the point `(1-s)*P[i] + s*P[i+1]` and the
/// derivative `1/(t1-t0) * (P[i+1] - P[i])`.
fn polyline_evaluate(points: &[P3], knots: &[f64], t: f64) -> [P3; 2] {
    polyline_span(
        points,
        knots,
        span_index(2, points.len(), knots, t, 0, 0),
        t,
    )
}

/// `ON_PolylineCurve::Evaluate` on the segment `i` already found.
fn polyline_span(points: &[P3], knots: &[f64], i: usize, t: f64) -> [P3; 2] {
    let (t0, t1) = (knots[i], knots[i + 1]);
    let s = if t == t1 { 1.0 } else { (t - t0) / (t1 - t0) };
    let (a, b) = (points[i], points[i + 1]);
    let r = 1.0 / (t1 - t0);
    [
        std::array::from_fn(|k| (1.0 - s) * a[k] + s * b[k]),
        std::array::from_fn(|k| r * (b[k] - a[k])),
    ]
}

/// `ON_PolyCurve::Evaluate`'s segment for `t` (`ON_NurbsSpanIndex(2, count + 1, m_t, t, 0, 0)`)
/// and `t` mapped from `[m_t[i], m_t[i+1]]` onto the segment's domain as openNURBS maps it.
fn poly_segment(knots: &[f64], segments: &[(Evaluator<'_>, (f64, f64))], t: f64) -> (usize, f64) {
    let i = span_index(2, segments.len() + 1, knots, t, 0, 0);
    let (s0, s1) = segments[i].1;
    let (t0, t1) = (knots[i], knots[i + 1]);
    let s = if s0 == t0 && s1 == t1 {
        t
    } else {
        poly_map(t0, t1, s0, s1, t)
    };
    (i, s)
}

/// `t` mapped from a polycurve's `[t0, t1]` onto its segment's `[s0, s1]` as
/// `ON_PolyCurve::Evaluate` maps it when the two differ.
fn poly_map(t0: f64, t1: f64, s0: f64, s1: f64, t: f64) -> f64 {
    if (t1 - t0).abs() < ON_ZERO_TOLERANCE + ON_EPSILON * t0.abs() {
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
    }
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

    /// `ON_PlaneSurface::Evaluate(s, t, der_count, ...)` for `der_count <= 2`: the point,
    /// `Ds = ds * xaxis`, `Dt = dt * yaxis` with `ds`, `dt` the extents' lengths over the
    /// domains' where they differ, and zero second partials.
    fn evaluate(&self, s: f64, t: f64, der_count: usize) -> [P3; 6] {
        let mut v = [[0.0; 3]; 6];
        v[0] = self.point(s, t);
        if der_count >= 1 {
            let mut ds = 1.0;
            let mut dt = 1.0;
            if intervals_differ(self.extents[0], self.domain[0]) {
                ds = interval_length(self.extents[0]) / interval_length(self.domain[0]);
            }
            if intervals_differ(self.extents[1], self.domain[1]) {
                dt = interval_length(self.extents[1]) / interval_length(self.domain[1]);
            }
            v[1] = self.xaxis.map(|x| ds * x);
            v[2] = self.yaxis.map(|y| dt * y);
        }
        v
    }
}

/// A side or quadrant as a transposed surface sees it: 2 and 4 swap.
fn swap_side(side: i32) -> i32 {
    match side {
        2 => 4,
        4 => 2,
        s => s,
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
        Ok(self.evaluate(s, t, 0, 0)?[0])
    }

    /// `ON_RevSurface::Evaluate(s, t, der_count, 3, v, side, nullptr)` for `der_count <= 2`:
    /// rows `P, Ds, Dt, Dss, Dst, Dtt`. Transposed, the parameters swap and so do sides 2
    /// and 4; the angle is `m_t` mapped onto `m_angle` (each angular derivative then scaled
    /// by `ds`); the profile is evaluated from above for sides 1 and 2 and from below for 3
    /// and 4, its derivatives taken into the axis frame and rotated, as openNURBS does, with
    /// a mixed or angular partial's axial component written as `0.0 * zaxis`.
    fn evaluate(&self, s: f64, t: f64, der_count: usize, side: i32) -> Result<[P3; 6], Declined> {
        let (mut s, t, side) = if self.transposed {
            (t, s, swap_side(side))
        } else {
            (s, t, side)
        };
        let mut ds = 1.0;
        if intervals_differ(self.t, self.angle) && self.t.1 != self.t.0 {
            ds = (self.angle.1 - self.angle.0) / (self.t.1 - self.t.0);
            s = parameter_at(self.angle, normalized_parameter_at(self.t, s));
        }
        let (a, b) = (s.dcos(), s.dsin());
        let ca = [a, -b, -a, b];
        let sa = [b, a, -b, -a];
        let curve_side = match side {
            1 | 2 => 1,
            3 | 4 => -1,
            _ => 0,
        };
        let c = self.profile()?.evaluate(t, der_count, curve_side)?;
        let zaxis = line_tangent(self.from, self.to);
        let xaxis = unitize_or_zero(perpendicular_to(zaxis)).0;
        let yaxis = cross(zaxis, xaxis);
        let local = |p: P3| [dot(p, xaxis), dot(p, yaxis), dot(p, zaxis)];
        let mut cl = [[0.0; 3]; 3];
        cl[0] = local(sub(c[0], self.from));
        for j in 1..=der_count {
            cl[j] = local(c[j]);
        }
        let mut v = [[0.0; 3]; 6];
        for i in (0..=der_count).rev() {
            let mut f = 1.0;
            for j in (0..=i).rev() {
                let src = cl[j];
                let k = (i - j) % 4;
                let a = f * ca[k];
                let b = f * sa[k];
                f *= ds;
                let x = a * src[0] - b * src[1];
                let y = b * src[0] + a * src[1];
                let z = if j < i { 0.0 } else { src[2] };
                v[i * (i + 1) / 2 + j] =
                    std::array::from_fn(|k| x * xaxis[k] + y * yaxis[k] + z * zaxis[k]);
            }
        }
        v[0] = std::array::from_fn(|k| v[0][k] + self.from[k]);
        if self.transposed {
            v.swap(1, 2);
            v.swap(3, 5);
        }
        for row in &v {
            finite(*row)?;
        }
        Ok(v)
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
                zaxis,
                // Only the evaluator reads this arc, and it never reads the equation.
                equation: [0.0; 4],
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
// ON_Extrusion
// ---------------------------------------------------------------------------

/// 36F53175-72B8-4D47-BF1F-B4E6FC24F4B9 (`ON_Extrusion`), as the archive stores it.
const EXTRUSION_UUID: [u8; 16] = [
    0x75, 0x31, 0xf5, 0x36, 0xb8, 0x72, 0x47, 0x4d, 0xbf, 0x1f, 0xb4, 0xe6, 0xfc, 0x24, 0xf4, 0xb9,
];
/// `TCODE_ANONYMOUS_CHUNK`.
const TCODE_ANONYMOUS_CHUNK: u32 = 0x4000_8000;
/// `ON_Extrusion::m_Nz_min`.
const NZ_MIN: f64 = 1.0 / 64.0;

/// An `ON_Extrusion`: the 2-D profile (held as `ChangeDimension(3)` makes it), `m_path`,
/// `m_t`, `m_up`, the miter normals, `m_path_domain` and `m_bTransposed`.
#[derive(Debug, Clone)]
pub(crate) struct Extrusion {
    profile: Curve,
    path: [P3; 2],
    t: (f64, f64),
    up: P3,
    normal: [Option<P3>; 2],
    path_domain: (f64, f64),
    transposed: bool,
}

/// The extrusion in one encoded `ON_Extrusion` record, or None. The class data
/// (`ON_Extrusion::Write`, chunk version 1.3) is one anonymous chunk: major and minor version,
/// the profile as a whole nested `WriteObject` record, `m_path`, `m_t`, `m_up`,
/// `m_bHaveN[2]`, `m_N[2]`, `m_path_domain`, `m_bTransposed`, `m_profile_count`, `m_bCap[2]`
/// and the mesh cache chunk. The anonymous chunk's CRC-32 covers the versions and the fields,
/// not the nested chunks; nothing is written directly into the class data chunk. Recognised
/// only with finite values, an increasing `m_path_domain`, and a profile this module reads.
pub(crate) fn read_extrusion(data: &[u8]) -> Option<Extrusion> {
    let (payload, crc) = class_payload_and_crc(data, &EXTRUSION_UUID)?;
    if crc != crc32(&[]) {
        return None;
    }
    let header = |b: &[u8], at: usize| -> Option<(u32, usize)> {
        let h = b.get(at..at.checked_add(12)?)?;
        let tcode = u32::from_le_bytes(h[..4].try_into().ok()?);
        let len = usize::try_from(i64::from_le_bytes(h[4..].try_into().ok()?)).ok()?;
        Some((tcode, len))
    };
    let (tcode, len) = header(payload, 0)?;
    if tcode != TCODE_ANONYMOUS_CHUNK || len != payload.len().checked_sub(12)? || len < 4 {
        return None;
    }
    let body = &payload[12..payload.len() - 4];
    let crc = u32::from_le_bytes(payload[payload.len() - 4..].try_into().ok()?);
    let int = |at: usize| -> Option<i32> {
        Some(i32::from_le_bytes(body.get(at..at + 4)?.try_into().ok()?))
    };
    if int(0)? != 1 || int(4)? != 3 {
        return None;
    }
    let (tcode, len) = header(body, 8)?;
    if tcode != 0x0002_7FFA {
        return None;
    }
    let profile_end = 8usize.checked_add(12)?.checked_add(len)?;
    let profile = Curve::read_at(body.get(8..profile_end)?, 0, 2)?;
    const FIXED: usize = 6 * 8 + 2 * 8 + 3 * 8 + 2 + 6 * 8 + 2 * 8 + 1 + 4 + 2;
    let fixed = body.get(profile_end..profile_end.checked_add(FIXED)?)?;
    let mut summed = body[..8].to_vec();
    summed.extend_from_slice(fixed);
    if crc32(&summed) != crc {
        return None;
    }
    let mesh = profile_end + FIXED;
    let (tcode, len) = header(body, mesh)?;
    if tcode != TCODE_ANONYMOUS_CHUNK || mesh.checked_add(12)?.checked_add(len)? != body.len() {
        return None;
    }
    let d = |i: usize| le_f64(fixed, i);
    let flag = |at: usize| match fixed[at] {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    if !(0..14).all(|i| d(i).is_finite()) {
        return None;
    }
    let have = [flag(88)?, flag(89)?];
    let n_at = |k: usize| -> P3 { std::array::from_fn(|j| le_f64(&fixed[90..], 3 * k + j)) };
    let (n0, n1) = (n_at(0), n_at(1));
    let rest = &fixed[138..];
    let path_domain = (le_f64(rest, 0), le_f64(rest, 1));
    let transposed = match rest[16] {
        0 => false,
        1 => true,
        _ => return None,
    };
    let profile_count = i32::from_le_bytes(rest[17..21].try_into().ok()?);
    let ext = Extrusion {
        profile,
        path: [[d(0), d(1), d(2)], [d(3), d(4), d(5)]],
        t: (d(6), d(7)),
        up: [d(8), d(9), d(10)],
        normal: [have[0].then_some(n0), have[1].then_some(n1)],
        path_domain,
        transposed,
    };
    let finite = n0
        .iter()
        .chain(&n1)
        .chain([&path_domain.0, &path_domain.1])
        .all(|v| v.is_finite());
    (finite && profile_count >= 1 && is_increasing(path_domain) && rest[21] <= 1 && rest[22] <= 1)
        .then_some(ext)
}

/// `ON_Xform * ON_Xform`, summed as openNURBS sums.
fn mat_mul(a: &Xform, b: &Xform) -> Xform {
    std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j] + a[i][3] * b[3][j]
        })
    })
}

/// `ON_3dVector::IsUnitVector`.
fn is_unit_vector(v: P3) -> bool {
    v.iter().all(|&x| x != ON_UNSET_VALUE) && (length(v) - 1.0).abs() <= ON_SQRT_EPSILON
}

/// `ON_GetEndCapTransformation(P, T, U, Normal, xform, 0, 0)`.
fn end_cap_transformation(p: P3, t: P3, u: P3, normal: Option<P3>) -> Result<Xform, Declined> {
    let unit = |v: P3| -> Result<P3, Declined> {
        if is_unit_vector(v) {
            Ok(v)
        } else {
            on_unitize(v).ok_or(Declined)
        }
    };
    let (t, u) = (unit(t)?, unit(u)?);
    let n = match normal {
        Some(n) if is_unit_vector(n) => n,
        Some(n) => on_unitize(n).unwrap_or([0.0; 3]),
        None => [0.0; 3],
    };
    let mut x = cross(u, t);
    if !is_unit_vector(x) {
        x = unitize_or_zero(x).0;
    }
    // ON_Xform::Rotation(ON_xy_plane, p0): T1 * R * T0, R = F1 * F0.
    let mut f0 = [[0.0; 4]; 4];
    f0[0][0] = 1.0;
    f0[1][1] = 1.0;
    f0[2][2] = 1.0;
    f0[3][3] = 1.0;
    let mut f1 = [[0.0; 4]; 4];
    for k in 0..3 {
        f1[k][0] = x[k];
        f1[k][1] = u[k];
        f1[k][2] = t[k];
    }
    f1[3][3] = 1.0;
    let r = mat_mul(&f1, &f0);
    // T0 translates by Origin - (0, 0, 0), which is 0.0 in every place: the identity.
    let t0 = identity();
    let mut t1 = identity();
    for k in 0..3 {
        t1[k][3] = p[k] - 0.0;
    }
    let mut xform = mat_mul(&mat_mul(&t1, &r), &t0);
    if n[2] > NZ_MIN && is_unit_vector(n) {
        let cosa = n[2];
        let a = [-n[1], n[0], 0.0];
        let sina = length(a);
        if a.iter().all(|&v| on_is_valid(v)) && on_is_valid(sina) {
            if let Some(a) = on_unitize(a) {
                let mut s = [[0.0; 4]; 4];
                let c = 1.0 - 1.0 / cosa;
                s[0][0] = 1.0 - c * a[1] * a[1];
                s[0][1] = c * a[0] * a[1];
                s[1][0] = s[0][1];
                s[1][1] = 1.0 - c * a[0] * a[0];
                s[2][2] = 1.0;
                s[3][3] = 1.0;
                let r = rotation(sina, cosa, a, [0.0; 3]);
                xform = mat_mul(&mat_mul(&xform, &r), &s);
            }
        }
    }
    Ok(xform)
}

/// `ON_Line::PointAt(t)`.
fn on_line_point_at(from: P3, to: P3, t: f64) -> P3 {
    if t < 0.5 {
        std::array::from_fn(|k| from[k] + t * (to[k] - from[k]))
    } else {
        std::array::from_fn(|k| to[k] + (1.0 - t) * (from[k] - to[k]))
    }
}

impl Extrusion {
    /// `PathParameter()`.
    fn path_dir(&self) -> usize {
        if self.transposed {
            0
        } else {
            1
        }
    }

    /// The transformation of the profile onto the end `end` of the path.
    fn end_cap(&self, end: usize) -> Result<Xform, Declined> {
        let [from, to] = self.path;
        let t = line_tangent(from, to);
        let at = if end == 0 { self.t.0 } else { self.t.1 };
        end_cap_transformation(on_line_point_at(from, to, at), t, self.up, self.normal[end])
    }

    /// The 2-D profile point at `t`, z = 0.
    fn profile_point(&self, t: f64) -> Result<P3, Declined> {
        let p = finite(self.curve()?.point(t))?;
        Ok([p[0], p[1], 0.0])
    }

    fn curve(&self) -> Result<Evaluator<'_>, Declined> {
        self.profile.evaluator().ok_or(Declined)
    }

    /// `ON_Extrusion::Domain(dir)`.
    fn domain(&self, dir: usize) -> Result<(f64, f64), Declined> {
        if dir == self.path_dir() {
            Ok(self.path_domain)
        } else {
            self.profile.domain()
        }
    }

    /// `ON_Extrusion::IsClosed(dir)`.
    fn is_closed(&self, dir: usize) -> Result<bool, Declined> {
        if dir == 1 - self.path_dir() {
            self.curve()?.is_closed()
        } else {
            Ok(false)
        }
    }

    /// `ON_Extrusion::Evaluate(u, v, 0, ...)`.
    fn point(&self, u: f64, v: f64) -> Result<P3, Declined> {
        let (u, v) = if self.transposed { (v, u) } else { (u, v) };
        let p = self.profile_point(u)?;
        let t1 = normalized_parameter_at(self.path_domain, v);
        let t0 = 1.0 - t1;
        let zero = [[0.0; 4]; 4];
        let x0 = if t0 != 0.0 { self.end_cap(0)? } else { zero };
        let x1 = if t1 != 0.0 { self.end_cap(1)? } else { zero };
        let m = |i: usize, j: usize| t0 * x0[i][j] + t1 * x1[i][j];
        finite(std::array::from_fn(|i| {
            m(i, 0) * p[0] + m(i, 1) * p[1] + m(i, 3)
        }))
    }

    /// `ON_Extrusion::Evaluate(u, v, der_count, 3, v, quadrant, nullptr)` for
    /// `der_count <= 2`: rows `P, Du, Dv, Duu, Duv, Dvv`. Transposed, the parameters swap and
    /// so do quadrants 2 and 4; the profile is evaluated from above for quadrants 1 and 4 and
    /// from below for 2 and 3. With derivatives both end transformations are built; the
    /// profile's derivatives go through their blend, its point through their difference over
    /// the path domain, and every partial with two or more path derivatives is zero.
    fn evaluate(
        &self,
        u: f64,
        v: f64,
        der_count: usize,
        quadrant: i32,
    ) -> Result<[P3; 6], Declined> {
        let (u, v, quadrant) = if self.transposed {
            (v, u, swap_side(quadrant))
        } else {
            (u, v, quadrant)
        };
        let curve_side = match quadrant {
            1 | 4 => 1,
            2 | 3 => -1,
            _ => 0,
        };
        let c = self.curve()?.evaluate(u, der_count, curve_side)?;
        let t1 = normalized_parameter_at(self.path_domain, v);
        let t0 = 1.0 - t1;
        let zero = [[0.0; 4]; 4];
        let x0 = if t0 != 0.0 || der_count > 0 {
            self.end_cap(0)?
        } else {
            zero
        };
        let x1 = if t1 != 0.0 || der_count > 0 {
            self.end_cap(1)?
        } else {
            zero
        };
        const COLUMNS: [usize; 3] = [0, 1, 3];
        let xp: [[f64; 3]; 3] = std::array::from_fn(|i| {
            std::array::from_fn(|j| t0 * x0[i][COLUMNS[j]] + t1 * x1[i][COLUMNS[j]])
        });
        let point = |m: &[[f64; 3]; 3], p: P3| -> P3 {
            std::array::from_fn(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2])
        };
        let vector = |m: &[[f64; 3]; 3], p: P3| -> P3 {
            std::array::from_fn(|i| m[i][0] * p[0] + m[i][1] * p[1])
        };
        let mut out = [[0.0; 3]; 6];
        if der_count > 0 {
            let mut d = self.path_domain.1 - self.path_domain.0;
            if d > 0.0 {
                d = 1.0 / d;
            }
            let xd: [[f64; 3]; 3] = std::array::from_fn(|i| {
                std::array::from_fn(|j| d * (x1[i][COLUMNS[j]] - x0[i][COLUMNS[j]]))
            });
            if der_count == 2 {
                out[3] = vector(&xp, c[2]);
                out[4] = vector(&xd, c[1]);
            }
            out[1] = vector(&xp, c[1]);
            out[2] = point(&xd, c[0]);
        }
        out[0] = point(&xp, c[0]);
        if self.transposed && der_count > 0 {
            out.swap(1, 2);
            out.swap(3, 5);
        }
        for row in &out {
            finite(*row)?;
        }
        Ok(out)
    }

    /// `ON_Extrusion::IsoCurve(dir, c)`.
    fn iso_curve(&self, dir: usize, c: f64) -> Result<Curve, Declined> {
        let dir = if self.transposed { 1 - dir } else { dir };
        let x0 = self.end_cap(0)?;
        let x1 = self.end_cap(1)?;
        let curve = if dir == 1 {
            let p = self.profile_point(c)?;
            let (a, b) = (xform_point(&x0, p), xform_point(&x1, p));
            Curve::Line {
                line: [a[0], a[1], a[2], b[0], b[1], b[2]],
                t: self.path_domain,
            }
        } else {
            let s1 = normalized_parameter_at(self.path_domain, c);
            let s0 = 1.0 - s1;
            let m: Xform =
                std::array::from_fn(|i| std::array::from_fn(|j| s0 * x0[i][j] + s1 * x1[i][j]));
            let mut curve = self.profile.clone();
            curve.transform_points(&m)?;
            curve
        };
        if !curve.is_finite() || curve.evaluator().is_none() {
            return Err(Declined);
        }
        Ok(curve)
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
    Extrusion(Extrusion),
}

/// The plane or revolved surface in one encoded record, or None.
pub(crate) fn read(data: &[u8]) -> Option<Analytic> {
    if let Some(p) = read_plane(data) {
        return Some(Analytic::Plane(p));
    }
    if let Some(r) = read_rev(data) {
        return Some(Analytic::Rev(r));
    }
    read_extrusion(data).map(Analytic::Extrusion)
}

impl Analytic {
    /// `Domain(dir)`.
    pub(crate) fn domain(&self, dir: usize) -> Result<(f64, f64), Declined> {
        match self {
            Analytic::Plane(p) => Ok(p.domain[dir]),
            Analytic::Rev(r) => r.domain(dir),
            Analytic::Extrusion(e) => e.domain(dir),
        }
    }

    /// `IsClosed(dir)`.
    pub(crate) fn is_closed(&self, dir: usize) -> Result<bool, Declined> {
        match self {
            Analytic::Plane(_) => Ok(false),
            Analytic::Rev(r) => r.is_closed(dir),
            Analytic::Extrusion(e) => e.is_closed(dir),
        }
    }

    /// `PointAt(s, t)`.
    pub(crate) fn point(&self, s: f64, t: f64) -> Result<P3, Declined> {
        match self {
            Analytic::Plane(p) => finite(p.point(s, t)),
            Analytic::Rev(r) => r.point(s, t),
            Analytic::Extrusion(e) => e.point(s, t),
        }
    }

    /// `Evaluate(s, t, der_count, 3, v, side, nullptr)` for `der_count <= 2`: rows
    /// `P, Ds, Dt, Dss, Dst, Dtt`.
    pub(crate) fn evaluate(
        &self,
        s: f64,
        t: f64,
        der_count: usize,
        side: i32,
    ) -> Result<[P3; 6], Declined> {
        match self {
            Analytic::Plane(p) => {
                let v = p.evaluate(s, t, der_count);
                for row in &v {
                    finite(*row)?;
                }
                Ok(v)
            }
            Analytic::Rev(r) => r.evaluate(s, t, der_count, side),
            Analytic::Extrusion(e) => e.evaluate(s, t, der_count, side),
        }
    }

    /// `NormalAt(s, t)`: `ON_Surface::EvNormal` over this class's `Evaluate`, with its
    /// singular-point branch; the zero vector where openNURBS finds none.
    pub(crate) fn normal(&self, s: f64, t: f64) -> Result<P3, Declined> {
        let domains = (self.domain(0)?, self.domain(1)?);
        crate::surface_offset::ev_normal_at(s, t, domains, |der, side| {
            self.evaluate(s, t, der, side)
                .map_err(|_| crate::surface_offset::Declined)
        })
        .map_err(|_| Declined)
    }

    /// `IsoCurve(dir, c)`; a plane's is declined (never reached: see the module notes).
    pub(crate) fn iso_curve(&self, dir: usize, c: f64) -> Result<Curve, Declined> {
        match self {
            Analytic::Plane(_) => Err(Declined),
            Analytic::Rev(r) => r.iso_curve(dir, c),
            Analytic::Extrusion(e) => e.iso_curve(dir, c),
        }
    }

    /// Sorted unique integration breakpoints along parameter direction `dir` (`0` or `1`).
    pub(crate) fn span_breaks(&self, dir: usize) -> Result<Vec<f64>, Declined> {
        match self {
            Analytic::Plane(p) => {
                let domain = p.domain.get(dir).copied().ok_or(Declined)?;
                Ok(vec![domain.0, domain.1])
            }
            Analytic::Rev(r) => {
                if (dir == 0) != r.transposed {
                    Ok(vec![r.t.0, r.t.1])
                } else {
                    r.curve.span_breaks()
                }
            }
            Analytic::Extrusion(e) => {
                if dir == e.path_dir() {
                    Ok(vec![e.path_domain.0, e.path_domain.1])
                } else {
                    e.profile.span_breaks()
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// An extrusion record is read only as `ON_Extrusion::Write` (1.3) frames it: a field
    /// changed without its CRC, another chunk version, a flag other than 0 or 1, or a broken
    /// mesh cache chunk is declined.
    #[test]
    fn extrusion_records_are_read_only_when_framed_as_written() {
        let rows = include_str!("../tests/fixtures/surface_records_more_linux.txt");
        let row = rows
            .lines()
            .find(|l| l.starts_with("ext-circle\t"))
            .unwrap();
        let record = hex(row.split('\t').nth(2).unwrap());
        assert!(read_extrusion(&record).is_some());
        // The anonymous chunk's body starts at 68; the fixed fields follow the profile.
        let len = |at: usize| i64::from_le_bytes(record[at..at + 8].try_into().unwrap()) as usize;
        let fixed = 68 + 8 + 12 + len(68 + 8 + 4);
        let refit = |r: &mut Vec<u8>| {
            let mut summed = r[68..76].to_vec();
            summed.extend_from_slice(&r[fixed..fixed + 161]);
            let crc_at = 68 + len(60) - 4;
            r[crc_at..crc_at + 4].copy_from_slice(&crc32(&summed).to_le_bytes());
        };
        let mut r = record.clone();
        r[fixed] ^= 1;
        assert!(read_extrusion(&r).is_none(), "field changed, CRC kept");
        refit(&mut r);
        assert!(read_extrusion(&r).is_some(), "CRC refitted");
        let mut r = record.clone();
        r[72] = 2;
        refit(&mut r);
        assert!(read_extrusion(&r).is_none(), "minor version 2");
        for (at, what) in [(fixed + 88, "have N"), (fixed + 154, "transposed")] {
            let mut r = record.clone();
            r[at] = 2;
            refit(&mut r);
            assert!(read_extrusion(&r).is_none(), "{what} flag 2");
        }
        let mut r = record.clone();
        r[fixed + 161] ^= 0xff;
        assert!(read_extrusion(&r).is_none(), "mesh cache chunk");
        let mut r = record.clone();
        let crc_at = 68 + len(60);
        r[crc_at] ^= 1;
        assert!(read_extrusion(&r).is_none(), "class data CRC");
    }

    /// A 2-D line or polyline profile is read only when its stored z is 0, so its 2-D
    /// evaluation and the 3-D curve `ChangeDimension(3)` makes of it agree.
    #[test]
    fn a_2d_profile_line_must_lie_at_z_zero() {
        let line = |z: f64, dim: i32| {
            let mut body = vec![0x10];
            for v in [1.0, 2.0, z, 4.0, -1.0, 0.0, 0.0, 3.0] {
                body.extend(f64::to_le_bytes(v));
            }
            body.extend(dim.to_le_bytes());
            body.extend(crc32(&body).to_le_bytes());
            nurbs_record::framed(&nurbs_record::LINE_CURVE_UUID, &body)
        };
        assert!(Curve::read_at(&line(0.0, 2), 0, 2).is_some());
        assert!(Curve::read_at(&line(0.5, 2), 0, 2).is_none());
        assert!(Curve::read_at(&line(-0.0, 2), 0, 2).is_none());
        assert!(Curve::read_at(&line(0.5, 3), 0, 3).is_some());
        assert!(
            Curve::read_at(&line(0.0, 3), 0, 2).is_none(),
            "a 3-D record as a profile"
        );
        assert!(
            Curve::read_at(&line(0.0, 2), 0, 3).is_none(),
            "a 2-D record as a 3-D curve"
        );
    }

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
        // The original capture plus the portable-math overrides
        // (tests/fixtures/PORTABLE_MATH.md).
        let evals = crate::portable_fixtures::apply_keyed(
            include_str!("../tests/fixtures/surface_records_eval_linux.txt"),
            include_str!("../tests/fixtures/surface_records_eval_linux.portable"),
            '\t',
            2,
        );
        assert_eq!(evaluations(records, evals, 1), 256);
    }

    /// The same for `surface_records_more_linux.txt`: records with user data, polycurve
    /// profiles and bare extrusions.
    #[test]
    fn more_evaluations_match_rhino3dm_bit_for_bit() {
        let records = include_str!("../tests/fixtures/surface_records_more_linux.txt");
        let evals = include_str!("../tests/fixtures/surface_records_more_eval_linux.txt");
        assert_eq!(evaluations(records, evals.lines().collect(), 2), 173);
    }

    /// The rows of `evals` checked against `records`, whose record is field `field`.
    fn evaluations(records: &str, evals: Vec<&str>, field: usize) -> usize {
        let records: Vec<&str> = records.lines().filter(|l| !l.starts_with('#')).collect();
        let mut rows = 0;
        for line in evals.into_iter().filter(|l| !l.starts_with('#')) {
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
            if !matches!(srf, Analytic::Plane(_)) {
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
