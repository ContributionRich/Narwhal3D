//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-core geometry for curve `Offset` open-end caps (`Cap=None|Flat|Round`).
//!
//! Owns:
//! - closed-input refusal (`ClosedInput` -> `"Offset: Cap cannot be applied to a closed curve"`),
//! - pairing open curve ends (`reverse_second` when two open curves are joined),
//! - building exact `Flat` line caps and exact degree-2 rational `Round` half-circle caps,
//! - verifying closed-loop continuity, G1 tangency at joints, and exact planar area.
//!
//! DERIVED:
//! - `BothSides=No` (`BothSidesMode::No`): caps join the original open curve and its offset curve.
//! - `BothSides=Yes` (`BothSidesMode::Yes`): caps join the `+distance` and `-distance` offset curves.

use crate::{checked_slice, raw_span_is_valid};
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI};
use std::mem::size_of;
use std::ops::{Add, Sub};

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_INVALID: i32 = -1;
pub const ERR_CLOSED: i32 = -2;

pub const CAP_NONE: u32 = 0;
pub const CAP_FLAT: u32 = 1;
pub const CAP_ROUND: u32 = 2;

pub const SEG_LINE: u32 = 0;
pub const SEG_ARC: u32 = 1;

const EPS_LEN: f64 = 1e-12;
const EPS_CLOSE: f64 = 1e-9;
const EPS_ANGLE: f64 = 1e-9;

/// 3-D Cartesian point or vector used across `offset_cap` calculations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec3(pub f64, pub f64, pub f64);

impl Add for Vec3 {
    type Output = Vec3;

    #[inline]
    fn add(self, other: Vec3) -> Vec3 {
        Vec3(self.0 + other.0, self.1 + other.1, self.2 + other.2)
    }
}

impl Sub for Vec3 {
    type Output = Vec3;

    #[inline]
    fn sub(self, other: Vec3) -> Vec3 {
        Vec3(self.0 - other.0, self.1 - other.1, self.2 - other.2)
    }
}

impl Vec3 {
    #[inline]
    pub fn is_finite(self) -> bool {
        self.0.is_finite() && self.1.is_finite() && self.2.is_finite()
    }

    #[inline]
    pub fn scale(self, s: f64) -> Vec3 {
        Vec3(self.0 * s, self.1 * s, self.2 * s)
    }

    #[inline]
    pub fn dot(self, other: Vec3) -> f64 {
        self.0 * other.0 + self.1 * other.1 + self.2 * other.2
    }

    #[inline]
    pub fn cross(self, other: Vec3) -> Vec3 {
        Vec3(
            self.1 * other.2 - self.2 * other.1,
            self.2 * other.0 - self.0 * other.2,
            self.0 * other.1 - self.1 * other.0,
        )
    }

    #[inline]
    pub fn norm(self) -> f64 {
        self.dot(self).sqrt()
    }

    #[inline]
    pub fn unit(self) -> Option<Vec3> {
        let m = self.norm();
        if !m.is_finite() || m <= EPS_LEN {
            return None;
        }
        let u = self.scale(1.0 / m);
        u.is_finite().then_some(u)
    }

    #[inline]
    pub fn dist(self, other: Vec3) -> f64 {
        (self - other).norm()
    }
}

/// Supported `Offset Cap` modes that produce closing segments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapStyle {
    Flat,
    Round,
}

impl CapStyle {
    /// Decode a C ABI `cap_style` integer into `CapStyle`.
    pub fn from_u32(code: u32) -> Result<Self, CapRefusal> {
        match code {
            CAP_FLAT => Ok(Self::Flat),
            CAP_ROUND => Ok(Self::Round),
            _ => Err(CapRefusal::UnsupportedStyle),
        }
    }
}

/// DERIVED: Identifies which pair of curves is joined by open-end caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BothSidesMode {
    /// Caps join the original open curve and its single offset curve.
    No,
    /// Caps join the `+distance` and `-distance` offset curves.
    Yes,
}

/// Endpoint geometry and closure state of an input curve for cap planning.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpenCurveEnds {
    pub start: Vec3,
    pub end: Vec3,
    pub start_tangent: Vec3,
    pub end_tangent: Vec3,
    pub is_closed: bool,
}

impl OpenCurveEnds {
    #[inline]
    pub fn is_finite(&self) -> bool {
        self.start.is_finite()
            && self.end.is_finite()
            && self.start_tangent.is_finite()
            && self.end_tangent.is_finite()
    }
}

/// Exact 2-span degree-2 rational NURBS semicircle in openNURBS homogeneous form `[w*x, w*y, w*z, w]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RationalHalfCircleNurbs {
    pub order: usize,
    pub rational: bool,
    pub knots: [f64; 6],
    pub control_points_4d: [[f64; 4]; 5],
    pub center: Vec3,
    pub radius: f64,
}

/// Exact cap segment produced by Rust (`Line` for `Flat`, `Arc` + degree-2 rational NURBS for `Round`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CapSegment {
    Line {
        start: Vec3,
        end: Vec3,
    },
    Arc {
        start: Vec3,
        mid: Vec3,
        end: Vec3,
        center: Vec3,
        radius: f64,
    },
}

impl CapSegment {
    /// Convert an `Arc` cap segment into its exact 2-span degree-2 rational NURBS semicircle.
    pub fn to_rational_nurbs(&self) -> Option<RationalHalfCircleNurbs> {
        match *self {
            CapSegment::Line { .. } => None,
            CapSegment::Arc {
                start,
                mid,
                end,
                center,
                radius,
            } => {
                let u = (start - center).unit()?;
                let v = (mid - center).unit()?;
                let q1 = center + (u + v).scale(radius);
                let q3 = center + (v - u).scale(radius);
                let w = FRAC_1_SQRT_2;
                Some(RationalHalfCircleNurbs {
                    order: 3,
                    rational: true,
                    knots: [0.0, 0.0, FRAC_PI_2, FRAC_PI_2, PI, PI],
                    control_points_4d: [
                        [start.0, start.1, start.2, 1.0],
                        [q1.0 * w, q1.1 * w, q1.2 * w, w],
                        [mid.0, mid.1, mid.2, 1.0],
                        [q3.0 * w, q3.1 * w, q3.2 * w, w],
                        [end.0, end.1, end.2, 1.0],
                    ],
                    center,
                    radius,
                })
            }
        }
    }

    pub fn start(&self) -> Vec3 {
        match *self {
            CapSegment::Line { start, .. } => start,
            CapSegment::Arc { start, .. } => start,
        }
    }

    pub fn end(&self) -> Vec3 {
        match *self {
            CapSegment::Line { end, .. } => end,
            CapSegment::Arc { end, .. } => end,
        }
    }

    pub fn kind(&self) -> u32 {
        match self {
            CapSegment::Line { .. } => SEG_LINE,
            CapSegment::Arc { .. } => SEG_ARC,
        }
    }

    pub fn double_count(&self) -> usize {
        match self {
            CapSegment::Line { .. } => 6,
            CapSegment::Arc { .. } => 9,
        }
    }

    pub fn push_doubles(&self, out: &mut Vec<f64>) {
        match *self {
            CapSegment::Line { start, end } => {
                out.extend_from_slice(&[start.0, start.1, start.2, end.0, end.1, end.2]);
            }
            CapSegment::Arc {
                start, mid, end, ..
            } => {
                out.extend_from_slice(&[
                    start.0, start.1, start.2, mid.0, mid.1, mid.2, end.0, end.1, end.2,
                ]);
            }
        }
    }

    /// Tangent at the start of this cap segment (unit vector), or `None` if degenerate.
    pub fn start_tangent(&self) -> Option<Vec3> {
        match *self {
            CapSegment::Line { start, end } => (end - start).unit(),
            CapSegment::Arc {
                start, center, mid, ..
            } => {
                let _ = (start - center).unit()?;
                (mid - center).unit()
            }
        }
    }

    /// Tangent at the end of this cap segment (unit vector), or `None` if degenerate.
    pub fn end_tangent(&self) -> Option<Vec3> {
        match *self {
            CapSegment::Line { start, end } => (end - start).unit(),
            CapSegment::Arc { mid, center, .. } => (center - mid).unit(),
        }
    }
}

/// Refusal reason returned by cap planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapRefusal {
    ClosedInput,
    UnsupportedStyle,
    NonFiniteInput,
    DegenerateChord,
    DegenerateTangent,
    NotClosedLoop,
}

impl CapRefusal {
    /// Human-readable diagnostic for command/API reporting.
    pub fn message(self) -> &'static str {
        match self {
            Self::ClosedInput => "Offset: Cap cannot be applied to a closed curve",
            Self::UnsupportedStyle => "Offset: unsupported cap style",
            Self::NonFiniteInput => "Offset: Cap received non-finite curve endpoint or tangent",
            Self::DegenerateChord => "Offset: Cap chord length between ends is zero",
            Self::DegenerateTangent => "Offset: Cap outward tangent is parallel to end chord",
            Self::NotClosedLoop => "Offset: Cap loop failed closure verification",
        }
    }
}

/// Complete closed-loop cap plan for joining two open curves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CapPairPlan {
    /// Whether `second` must be reversed when appended after `end_cap`.
    pub reverse_second: bool,
    /// Cap segment connecting `first.end` to the selected start of oriented `second`.
    pub end_cap: CapSegment,
    /// Cap segment connecting the selected end of oriented `second` back to `first.start`.
    pub start_cap: CapSegment,
    /// True iff all four loop joints close within `EPS_CLOSE`.
    pub is_closed: bool,
}

/// Build an exact 2-span degree-2 rational NURBS semicircle from `p0` to `p1`
/// bulging along the component of `outward_tangent` perpendicular to `p1 - p0`.
pub fn build_rational_half_circle(
    p0: Vec3,
    p1: Vec3,
    outward_tangent: Vec3,
) -> Result<(Vec3, Vec3, f64, RationalHalfCircleNurbs), CapRefusal> {
    if !p0.is_finite() || !p1.is_finite() || !outward_tangent.is_finite() {
        return Err(CapRefusal::NonFiniteInput);
    }
    let chord = p1 - p0;
    let chord_len = chord.norm();
    if !chord_len.is_finite() || chord_len <= EPS_LEN {
        return Err(CapRefusal::DegenerateChord);
    }
    let chord_dir = chord.unit().ok_or(CapRefusal::DegenerateChord)?;
    let tan = outward_tangent
        .unit()
        .ok_or(CapRefusal::DegenerateTangent)?;
    let perp = tan - chord_dir.scale(tan.dot(chord_dir));
    let perp_dir = perp.unit().ok_or(CapRefusal::DegenerateTangent)?;

    let center = (p0 + p1).scale(0.5);
    let radius = 0.5 * chord_len;
    let mid = center + perp_dir.scale(radius);
    if !center.is_finite() || !radius.is_finite() || !mid.is_finite() {
        return Err(CapRefusal::NonFiniteInput);
    }

    // Radial unit vector u from center to p0 (= -chord_dir) and v (= perp_dir).
    let u = (p0 - center).unit().ok_or(CapRefusal::DegenerateChord)?;
    let v = perp_dir;

    let q1 = center + (u + v).scale(radius);
    let q3 = center + (v - u).scale(radius);
    let w = FRAC_1_SQRT_2;

    let nurbs = RationalHalfCircleNurbs {
        order: 3,
        rational: true,
        knots: [0.0, 0.0, FRAC_PI_2, FRAC_PI_2, PI, PI],
        control_points_4d: [
            [p0.0, p0.1, p0.2, 1.0],
            [q1.0 * w, q1.1 * w, q1.2 * w, w],
            [mid.0, mid.1, mid.2, 1.0],
            [q3.0 * w, q3.1 * w, q3.2 * w, w],
            [p1.0, p1.1, p1.2, 1.0],
        ],
        center,
        radius,
    };
    Ok((mid, center, radius, nurbs))
}

/// Evaluate a `RationalHalfCircleNurbs` at parameter `t` in `[0, PI]` via Cox-de Boor.
pub fn eval_rational_half_circle(nurbs: &RationalHalfCircleNurbs, t: f64) -> Option<Vec3> {
    if !t.is_finite() {
        return None;
    }
    let t_clamped = t.clamp(0.0, PI);
    let (span_knots, p0, p1, p2) = if t_clamped <= FRAC_PI_2 {
        (
            0.0_f64,
            nurbs.control_points_4d.first()?,
            nurbs.control_points_4d.get(1)?,
            nurbs.control_points_4d.get(2)?,
        )
    } else {
        (
            FRAC_PI_2,
            nurbs.control_points_4d.get(2)?,
            nurbs.control_points_4d.get(3)?,
            nurbs.control_points_4d.get(4)?,
        )
    };
    let u = (t_clamped - span_knots) / FRAC_PI_2;
    let one_minus_u = 1.0 - u;
    let b0 = one_minus_u * one_minus_u;
    let b1 = 2.0 * one_minus_u * u;
    let b2 = u * u;

    let hx = b0 * p0[0] + b1 * p1[0] + b2 * p2[0];
    let hy = b0 * p0[1] + b1 * p1[1] + b2 * p2[1];
    let hz = b0 * p0[2] + b1 * p1[2] + b2 * p2[2];
    let hw = b0 * p0[3] + b1 * p1[3] + b2 * p2[3];
    if !hw.is_finite() || hw.abs() <= EPS_LEN {
        return None;
    }
    let out = Vec3(hx / hw, hy / hw, hz / hw);
    out.is_finite().then_some(out)
}

/// Build a single cap segment (`Line` or `Arc` semicircle) from `p0` to `p1`.
pub fn build_cap_segment(
    p0: Vec3,
    p1: Vec3,
    outward_tangent: Vec3,
    cap_style: CapStyle,
) -> Result<CapSegment, CapRefusal> {
    if !p0.is_finite() || !p1.is_finite() || !outward_tangent.is_finite() {
        return Err(CapRefusal::NonFiniteInput);
    }
    let chord_len = p1.dist(p0);
    if !chord_len.is_finite() || chord_len <= EPS_LEN {
        return Err(CapRefusal::DegenerateChord);
    }
    match cap_style {
        CapStyle::Flat => Ok(CapSegment::Line { start: p0, end: p1 }),
        CapStyle::Round => {
            let (mid, center, radius, _nurbs) =
                build_rational_half_circle(p0, p1, outward_tangent)?;
            Ok(CapSegment::Arc {
                start: p0,
                mid,
                end: p1,
                center,
                radius,
            })
        }
    }
}

/// Decide which ends of two open curves connect, construct both cap pieces, and
/// verify closed-loop continuity (`is_closed`).
pub fn plan_cap_pair(
    first: OpenCurveEnds,
    second: OpenCurveEnds,
    cap_style: CapStyle,
) -> Result<CapPairPlan, CapRefusal> {
    if !first.is_finite() || !second.is_finite() {
        return Err(CapRefusal::NonFiniteInput);
    }
    if first.is_closed || second.is_closed {
        return Err(CapRefusal::ClosedInput);
    }

    // Decide whether `second` runs parallel to `first` (so `first.end` connects to
    // `second.end` and `second` must be reversed) or anti-parallel (`first.end` -> `second.start`).
    let d_parallel = first.end.dist(second.end) + second.start.dist(first.start);
    let d_antiparallel = first.end.dist(second.start) + second.end.dist(first.start);
    if !d_parallel.is_finite() || !d_antiparallel.is_finite() {
        return Err(CapRefusal::NonFiniteInput);
    }
    let reverse_second = if (d_parallel - d_antiparallel).abs() <= EPS_CLOSE {
        first.end_tangent.dot(second.end_tangent) >= 0.0
    } else {
        d_parallel < d_antiparallel
    };

    let (second_join_start, second_join_end) = if reverse_second {
        (second.end, second.start)
    } else {
        (second.start, second.end)
    };

    let end_cap = build_cap_segment(first.end, second_join_start, first.end_tangent, cap_style)?;
    let start_cap = build_cap_segment(
        second_join_end,
        first.start,
        first.start_tangent.scale(-1.0),
        cap_style,
    )?;

    let is_closed = first.end.dist(end_cap.start()) <= EPS_CLOSE
        && end_cap.end().dist(second_join_start) <= EPS_CLOSE
        && second_join_end.dist(start_cap.start()) <= EPS_CLOSE
        && start_cap.end().dist(first.start) <= EPS_CLOSE;
    if !is_closed {
        return Err(CapRefusal::NotClosedLoop);
    }

    Ok(CapPairPlan {
        reverse_second,
        end_cap,
        start_cap,
        is_closed,
    })
}

/// Check G1 tangent continuity (angle between `outgoing_tan` and `incoming_tan` < `EPS_ANGLE`).
pub fn verify_g1_at_joint(outgoing_tan: Vec3, incoming_tan: Vec3) -> bool {
    let Some(a) = outgoing_tan.unit() else {
        return false;
    };
    let Some(b) = incoming_tan.unit() else {
        return false;
    };
    let cross_norm = a.cross(b).norm();
    let dot_val = a.dot(b);
    cross_norm.atan2(dot_val) <= EPS_ANGLE
}

/// Exact planar signed area magnitude for a closed sequence of `Line` and `Arc` segments
/// lying in a plane with unit normal `plane_normal`.
pub fn planar_cap_loop_area(segments: &[CapSegment], plane_normal: Vec3) -> Option<f64> {
    if segments.len() < 2 {
        return None;
    }
    let n = plane_normal.unit()?;
    let origin = segments.first()?.start();
    let mut signed_area = 0.0_f64;

    for (idx, seg) in segments.iter().enumerate() {
        let next = segments.get((idx + 1) % segments.len())?;
        if seg.end().dist(next.start()) > EPS_CLOSE {
            return None;
        }
        let a = seg.start() - origin;
        let b = seg.end() - origin;
        signed_area += 0.5 * a.cross(b).dot(n);

        if let CapSegment::Arc {
            start,
            mid,
            end,
            center,
            radius,
        } = *seg
        {
            let u = (start - center).unit()?;
            let v = (end - center).unit()?;
            let cos_theta = u.dot(v).clamp(-1.0, 1.0);
            let sin_theta = u.cross(v).norm();
            let mut theta = sin_theta.atan2(cos_theta);
            let chord_dir = (end - start).unit()?;
            let mid_offset = mid - start;
            // If midpoint projects onto the opposite side from the minor-arc chord, theta >= PI;
            // for our semicircle caps theta is PI.
            if (mid_offset.dot(chord_dir.cross(n))).abs() < EPS_LEN && theta < 1e-6 {
                theta = PI;
            }
            let sagitta_vec = mid - (start + end).scale(0.5);
            // In Green's theorem around n, a CCW arc (bulging right of chord_dir, so
            // chord_dir x sagitta points along -n) adds +area, while a CW arc adds -area.
            let sign = if chord_dir.cross(sagitta_vec).dot(n) >= 0.0 {
                -1.0
            } else {
                1.0
            };
            signed_area += sign * 0.5 * radius * radius * (theta - theta.sin());
        }
    }

    let area = signed_area.abs();
    area.is_finite().then_some(area)
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

fn read_vec3(slice: &[f64]) -> Option<Vec3> {
    match slice {
        [x, y, z] => Some(Vec3(*x, *y, *z)),
        _ => None,
    }
}

/// C ABI: plan and validate open-end caps for two open curves (`CAP_FLAT` or `CAP_ROUND`).
///
/// Decides whether `second` must be reversed (`out_reverse_second`), constructs both end caps
/// (`[end_cap, start_cap]`), refuses closed inputs with `ERR_CLOSED`, and reports closed-loop
/// status (`out_is_closed`). Follows the two-pass sizing protocol (`ERR_SHORT` when
/// `kind_cap < 2 || point_double_cap < needed`).
///
/// # Safety
/// Caller must pass valid, disjoint buffers for all non-empty spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_offset_cap_pair_v1(
    a_start: *const f64,
    a_end: *const f64,
    a_start_tan: *const f64,
    a_end_tan: *const f64,
    a_closed: u32,
    b_start: *const f64,
    b_end: *const f64,
    b_start_tan: *const f64,
    b_end_tan: *const f64,
    b_closed: u32,
    cap_style: u32,
    out_reverse_second: *mut u32,
    out_is_closed: *mut u32,
    out_kinds: *mut u32,
    kind_cap: usize,
    out_points: *mut f64,
    point_double_cap: usize,
    out_point_doubles: *mut usize,
) -> i32 {
    if a_closed > 1
        || b_closed > 1
        || out_reverse_second.is_null()
        || out_is_closed.is_null()
        || out_point_doubles.is_null()
        || !raw_span_is_valid(out_reverse_second.cast_const(), 1)
        || !raw_span_is_valid(out_is_closed.cast_const(), 1)
        || !raw_span_is_valid(out_point_doubles.cast_const(), 1)
        || !raw_span_is_valid(out_kinds.cast_const(), kind_cap)
        || !raw_span_is_valid(out_points.cast_const(), point_double_cap)
    {
        return ERR_INVALID;
    }

    let in_ptrs = [
        a_start,
        a_end,
        a_start_tan,
        a_end_tan,
        b_start,
        b_end,
        b_start_tan,
        b_end_tan,
    ];
    for &inp in &in_ptrs {
        if ranges_overlap(inp, 3, out_reverse_second.cast_const(), 1)
            || ranges_overlap(inp, 3, out_is_closed.cast_const(), 1)
            || ranges_overlap(inp, 3, out_kinds.cast_const(), kind_cap)
            || ranges_overlap(inp, 3, out_points.cast_const(), point_double_cap)
            || ranges_overlap(inp, 3, out_point_doubles.cast_const(), 1)
        {
            return ERR_INVALID;
        }
    }
    if ranges_overlap(
        out_reverse_second.cast_const(),
        1,
        out_is_closed.cast_const(),
        1,
    ) || ranges_overlap(
        out_reverse_second.cast_const(),
        1,
        out_kinds.cast_const(),
        kind_cap,
    ) || ranges_overlap(
        out_reverse_second.cast_const(),
        1,
        out_points.cast_const(),
        point_double_cap,
    ) || ranges_overlap(
        out_reverse_second.cast_const(),
        1,
        out_point_doubles.cast_const(),
        1,
    ) || ranges_overlap(
        out_is_closed.cast_const(),
        1,
        out_kinds.cast_const(),
        kind_cap,
    ) || ranges_overlap(
        out_is_closed.cast_const(),
        1,
        out_points.cast_const(),
        point_double_cap,
    ) || ranges_overlap(
        out_is_closed.cast_const(),
        1,
        out_point_doubles.cast_const(),
        1,
    ) || ranges_overlap(
        out_kinds.cast_const(),
        kind_cap,
        out_points.cast_const(),
        point_double_cap,
    ) || ranges_overlap(
        out_kinds.cast_const(),
        kind_cap,
        out_point_doubles.cast_const(),
        1,
    ) || ranges_overlap(
        out_points.cast_const(),
        point_double_cap,
        out_point_doubles.cast_const(),
        1,
    ) {
        return ERR_INVALID;
    }

    let Some(s_a0) = (unsafe { checked_slice(a_start, 3) }).and_then(read_vec3) else {
        return ERR_INVALID;
    };
    let Some(s_a1) = (unsafe { checked_slice(a_end, 3) }).and_then(read_vec3) else {
        return ERR_INVALID;
    };
    let Some(s_at0) = (unsafe { checked_slice(a_start_tan, 3) }).and_then(read_vec3) else {
        return ERR_INVALID;
    };
    let Some(s_at1) = (unsafe { checked_slice(a_end_tan, 3) }).and_then(read_vec3) else {
        return ERR_INVALID;
    };
    let Some(s_b0) = (unsafe { checked_slice(b_start, 3) }).and_then(read_vec3) else {
        return ERR_INVALID;
    };
    let Some(s_b1) = (unsafe { checked_slice(b_end, 3) }).and_then(read_vec3) else {
        return ERR_INVALID;
    };
    let Some(s_bt0) = (unsafe { checked_slice(b_start_tan, 3) }).and_then(read_vec3) else {
        return ERR_INVALID;
    };
    let Some(s_bt1) = (unsafe { checked_slice(b_end_tan, 3) }).and_then(read_vec3) else {
        return ERR_INVALID;
    };

    let Ok(style) = CapStyle::from_u32(cap_style) else {
        return ERR_INVALID;
    };
    let first = OpenCurveEnds {
        start: s_a0,
        end: s_a1,
        start_tangent: s_at0,
        end_tangent: s_at1,
        is_closed: a_closed == 1,
    };
    let second = OpenCurveEnds {
        start: s_b0,
        end: s_b1,
        start_tangent: s_bt0,
        end_tangent: s_bt1,
        is_closed: b_closed == 1,
    };

    let plan = match plan_cap_pair(first, second, style) {
        Ok(p) => p,
        Err(CapRefusal::ClosedInput) => return ERR_CLOSED,
        Err(_) => return ERR_INVALID,
    };

    let needed = plan.end_cap.double_count() + plan.start_cap.double_count();
    unsafe {
        out_reverse_second.write(u32::from(plan.reverse_second));
        out_is_closed.write(u32::from(plan.is_closed));
        out_point_doubles.write(needed);
    }

    if kind_cap < 2 || point_double_cap < needed {
        return ERR_SHORT;
    }

    let mut flat = Vec::with_capacity(needed);
    plan.end_cap.push_doubles(&mut flat);
    plan.start_cap.push_doubles(&mut flat);
    if flat.len() != needed {
        return ERR_INVALID;
    }

    unsafe {
        out_kinds.write(plan.end_cap.kind());
        out_kinds.add(1).write(plan.start_cap.kind());
        std::ptr::copy_nonoverlapping(flat.as_ptr(), out_points, needed);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rational_half_circle_points_stay_exact_on_circle() {
        let p0 = Vec3(10.0, 1.0, 0.0);
        let p1 = Vec3(10.0, -1.0, 0.0);
        let tan = Vec3(1.0, 0.0, 0.0);
        let (mid, center, radius, nurbs) = build_rational_half_circle(p0, p1, tan).unwrap();
        assert_eq!(nurbs.order, 3);
        assert!(nurbs.rational);
        assert!(center.dist(Vec3(10.0, 0.0, 0.0)) < 1e-12);
        assert!((radius - 1.0).abs() < 1e-12);
        assert!(mid.dist(Vec3(11.0, 0.0, 0.0)) < 1e-12);

        for i in 0..=32 {
            let t = PI * (i as f64) / 32.0;
            let pt = eval_rational_half_circle(&nurbs, t).unwrap();
            assert!((pt.dist(center) - radius).abs() < 1e-12);
        }
    }

    #[test]
    fn pair_end_matching_handles_reversed_second_curve() {
        let first = OpenCurveEnds {
            start: Vec3(0.0, 1.0, 0.0),
            end: Vec3(10.0, 1.0, 0.0),
            start_tangent: Vec3(1.0, 0.0, 0.0),
            end_tangent: Vec3(1.0, 0.0, 0.0),
            is_closed: false,
        };
        let second_reversed = OpenCurveEnds {
            start: Vec3(10.0, -1.0, 0.0),
            end: Vec3(0.0, -1.0, 0.0),
            start_tangent: Vec3(-1.0, 0.0, 0.0),
            end_tangent: Vec3(-1.0, 0.0, 0.0),
            is_closed: false,
        };
        let plan = plan_cap_pair(first, second_reversed, CapStyle::Flat).unwrap();
        assert!(!plan.reverse_second);
        assert!(plan.is_closed);
        assert!(plan.end_cap.start().dist(Vec3(10.0, 1.0, 0.0)) < 1e-12);
        assert!(plan.end_cap.end().dist(Vec3(10.0, -1.0, 0.0)) < 1e-12);
        assert!(plan.start_cap.start().dist(Vec3(0.0, -1.0, 0.0)) < 1e-12);
        assert!(plan.start_cap.end().dist(Vec3(0.0, 1.0, 0.0)) < 1e-12);
    }

    #[test]
    fn closed_input_refused_without_building_caps() {
        let closed = OpenCurveEnds {
            start: Vec3(2.0, 0.0, 0.0),
            end: Vec3(2.0, 0.0, 0.0),
            start_tangent: Vec3(0.0, 1.0, 0.0),
            end_tangent: Vec3(0.0, 1.0, 0.0),
            is_closed: true,
        };
        let open = OpenCurveEnds {
            start: Vec3(3.0, 0.0, 0.0),
            end: Vec3(3.0, 0.0, 0.0),
            start_tangent: Vec3(0.0, 1.0, 0.0),
            end_tangent: Vec3(0.0, 1.0, 0.0),
            is_closed: false,
        };
        assert_eq!(
            plan_cap_pair(closed, open, CapStyle::Flat),
            Err(CapRefusal::ClosedInput)
        );
        assert_eq!(
            plan_cap_pair(open, closed, CapStyle::Round),
            Err(CapRefusal::ClosedInput)
        );
    }
}
