//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Tolerance-qualified cubic C1 NURBS planning for `Catenary` `Length`,
//! `Parameter`, and `Apex` modes.
//!
//! OURS:
//! - All three modes support both equal-height and inclined endpoints in any 3D
//!   frame defined by `(start, end, axis_point)`, where the gravity (sag) unit
//!   vector points from `midpoint(start, end)` toward `axis_point`.
//! - `Length` solves `sinh(z)/z = sqrt(L^2 - dy^2)/H` for `z = H / (2a)` and
//!   refuses `L <= chord_length`.
//! - `Parameter` takes `a > 0` directly and solves the exact vertex shift `x_a`
//!   satisfying both endpoints.
//! - `Apex` projects the requested apex point onto the gravity axis to obtain
//!   endpoint heights `h0, h1 > 0` above the apex elevation and solves the unique
//!   monotone equation `a * acosh(1 + h0/a) + a * acosh(1 + h1/a) = H`.
//! - Curve evaluation uses `cosh(u) - cosh(u0) = 2 * sinh((u+u0)/2) * sinh((u-u0)/2)`
//!   for cancellation-free accuracy across both small and large `a`.
//! - Every mode returns the analytic vertex `apex`, solved parameter `a`, and
//!   analytic arc length `L` alongside the tolerance-qualified cubic NURBS plan.
use crate::detmath::DetMath;

use std::mem::size_of;
use std::ptr;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_TOLERANCE: i32 = -4;

const MIN_SPANS: usize = 8;
const MAX_SPANS: usize = 128;
const MAX_HYPERBOLIC_ARG: f64 = 700.0;

/// Mode selectors for [`narwhal_pure_core_catenary_mode_plan_v1`].
pub const CATENARY_MODE_LENGTH: u32 = 1;
pub const CATENARY_MODE_PARAMETER: u32 = 2;
pub const CATENARY_MODE_APEX: u32 = 3;

/// Stable reason codes for `narwhal_pure_core_catenary_mode_plan_v1`.
/// Status is `-2` (`ERR_INPUT`) for parameter/frame/domain/arithmetic failures
/// and `-4` (`ERR_TOLERANCE`) when requested tolerance is not achieved.
/// Null/overlap (`-1`) and capacity (`-3`) errors leave reason `0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CatenaryModeReason {
    Parameters = 1,
    Direction = 2,
    Span = 3,
    Mode = 4,
    Length = 5,
    Parameter = 6,
    Apex = 7,
    Tolerance = 8,
    Arithmetic = 9,
}

impl CatenaryModeReason {
    fn status(self) -> i32 {
        if self == Self::Tolerance {
            ERR_TOLERANCE
        } else {
            ERR_INPUT
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct V3([f64; 3]);

impl V3 {
    fn add(self, other: Self) -> Self {
        Self([
            self.0[0] + other.0[0],
            self.0[1] + other.0[1],
            self.0[2] + other.0[2],
        ])
    }

    fn sub(self, other: Self) -> Self {
        Self([
            self.0[0] - other.0[0],
            self.0[1] - other.0[1],
            self.0[2] - other.0[2],
        ])
    }

    fn scale(self, value: f64) -> Self {
        Self([self.0[0] * value, self.0[1] * value, self.0[2] * value])
    }

    fn dot(self, other: Self) -> f64 {
        self.0[0] * other.0[0] + self.0[1] * other.0[1] + self.0[2] * other.0[2]
    }

    fn norm(self) -> f64 {
        self.dot(self).sqrt()
    }

    fn distance(self, other: Self) -> f64 {
        self.sub(other).norm()
    }

    fn is_finite(self) -> bool {
        self.0.iter().all(|v| v.is_finite())
    }
}

fn bezier_point(control: [V3; 4], t: f64) -> V3 {
    let s = 1.0 - t;
    let b0 = s * s * s;
    let b1 = 3.0 * s * s * t;
    let b2 = 3.0 * s * t * t;
    let b3 = t * t * t;
    V3(std::array::from_fn(|i| {
        control[0].0[i] * b0 + control[1].0[i] * b1 + control[2].0[i] * b2 + control[3].0[i] * b3
    }))
}

/// Accurate `acosh(1 + u)` for `u >= 0`, avoiding cancellation for small `u`
/// and overflow for very large `u`.
fn acosh_1p(u: f64) -> f64 {
    if u <= 0.0 {
        0.0
    } else if u > 1.0e100 {
        u.dln() + std::f64::consts::LN_2
    } else {
        (u + (u * (u + 2.0)).sqrt()).dln_1p()
    }
}

/// Accurate `sinh(z) / z - 1` for `z > 0`, using a Taylor series near zero so
/// very taut catenaries (`L` slightly above chord) retain full precision.
fn sinh_over_z_minus_1(z: f64) -> f64 {
    if z <= 0.0 {
        0.0
    } else if z < 1.0e-3 {
        let z2 = z * z;
        z2 * (1.0 / 6.0 + z2 * (1.0 / 120.0 + z2 * (1.0 / 5040.0 + z2 / 362_880.0)))
    } else if z > MAX_HYPERBOLIC_ARG {
        f64::INFINITY
    } else {
        z.dsinh() / z - 1.0
    }
}

struct Frame {
    start: V3,
    horizontal: V3,
    gravity: V3,
    span: f64,
    dy: f64,
    chord: f64,
}

fn build_frame(
    start: [f64; 3],
    end: [f64; 3],
    axis_point: [f64; 3],
) -> Result<Frame, CatenaryModeReason> {
    let start = V3(start);
    let end = V3(end);
    let axis_point = V3(axis_point);
    if !start.is_finite() || !end.is_finite() || !axis_point.is_finite() {
        return Err(CatenaryModeReason::Parameters);
    }
    let middle = start.add(end).scale(0.5);
    let axis_vec = axis_point.sub(middle);
    let axis_len = axis_vec.norm();
    if !axis_len.is_finite() {
        return Err(CatenaryModeReason::Arithmetic);
    }
    if axis_len <= 1.0e-12 {
        return Err(CatenaryModeReason::Direction);
    }
    let gravity = axis_vec.scale(1.0 / axis_len);
    let chord_vec = end.sub(start);
    let chord = chord_vec.norm();
    let drop_along_gravity = chord_vec.dot(gravity);
    let horiz_vec = chord_vec.sub(gravity.scale(drop_along_gravity));
    let span = horiz_vec.norm();
    if !chord.is_finite() || !drop_along_gravity.is_finite() || !span.is_finite() {
        return Err(CatenaryModeReason::Arithmetic);
    }
    if span <= 1.0e-12 {
        return Err(CatenaryModeReason::Span);
    }
    let horizontal = horiz_vec.scale(1.0 / span);
    // In our 2D catenary coordinates (x along `horizontal`, y along `-gravity`),
    // P0 = (0, 0) and P1 = (span, dy) where dy = -drop_along_gravity.
    let dy = -drop_along_gravity;
    Ok(Frame {
        start,
        horizontal,
        gravity,
        span,
        dy,
        chord,
    })
}

struct SolvedParams {
    a: f64,
    q: f64,
    z: f64,
    x_apex: f64,
    arc_length: f64,
}

fn solve_from_parameter(frame: &Frame, a: f64) -> Result<SolvedParams, CatenaryModeReason> {
    if !a.is_finite() || a <= 0.0 {
        return Err(CatenaryModeReason::Parameter);
    }
    let z = frame.span / (2.0 * a);
    if !z.is_finite() || z <= 0.0 || z > MAX_HYPERBOLIC_ARG {
        return Err(CatenaryModeReason::Arithmetic);
    }
    let s_factor = 2.0 * a * z.dsinh();
    if !s_factor.is_finite() || s_factor <= 0.0 {
        return Err(CatenaryModeReason::Arithmetic);
    }
    let q = (frame.dy / s_factor).dasinh();
    let u0 = q - z;
    let u1 = q + z;
    if !q.is_finite()
        || !u0.is_finite()
        || !u1.is_finite()
        || u0.abs() > MAX_HYPERBOLIC_ARG
        || u1.abs() > MAX_HYPERBOLIC_ARG
    {
        return Err(CatenaryModeReason::Arithmetic);
    }
    let x_apex = 0.5 * frame.span - a * q;
    let arc_length = s_factor * q.dcosh();
    if !x_apex.is_finite() || !arc_length.is_finite() {
        return Err(CatenaryModeReason::Arithmetic);
    }
    Ok(SolvedParams {
        a,
        q,
        z,
        x_apex,
        arc_length,
    })
}

fn solve_length_mode(
    frame: &Frame,
    requested_length: f64,
    tolerance: f64,
) -> Result<SolvedParams, CatenaryModeReason> {
    if !requested_length.is_finite() {
        return Err(CatenaryModeReason::Parameters);
    }
    if requested_length <= frame.chord {
        return Err(CatenaryModeReason::Length);
    }
    let abs_dy = frame.dy.abs();
    let diff = requested_length - abs_dy;
    let sum = requested_length + abs_dy;
    if !diff.is_finite() || !sum.is_finite() || diff <= 0.0 {
        return Err(CatenaryModeReason::Length);
    }
    let radical = ((diff / frame.span) * (sum / frame.span)).sqrt();
    if !radical.is_finite() {
        return Err(CatenaryModeReason::Arithmetic);
    }
    let length_excess = ((requested_length - frame.chord) / frame.span)
        * ((requested_length + frame.chord) / frame.span);
    let r_minus_1 = length_excess / (radical + 1.0);
    if !r_minus_1.is_finite() {
        return Err(CatenaryModeReason::Arithmetic);
    }
    if r_minus_1 <= 0.0 {
        return Err(CatenaryModeReason::Length);
    }
    let max_r_minus_1 = sinh_over_z_minus_1(MAX_HYPERBOLIC_ARG);
    if r_minus_1 >= max_r_minus_1 {
        return Err(CatenaryModeReason::Arithmetic);
    }
    let mut low = 0.0_f64;
    let mut high = if r_minus_1 < 1.0 {
        (6.0 * r_minus_1).sqrt().max(1.0e-12)
    } else {
        (2.0 * (r_minus_1 + 1.0)).dln().max(1.0)
    };
    while sinh_over_z_minus_1(high) < r_minus_1 {
        low = high;
        high = (high * 2.0).min(MAX_HYPERBOLIC_ARG);
        if high >= MAX_HYPERBOLIC_ARG && sinh_over_z_minus_1(high) < r_minus_1 {
            return Err(CatenaryModeReason::Arithmetic);
        }
    }
    for _ in 0..100 {
        let mid = 0.5 * (low + high);
        if sinh_over_z_minus_1(mid) < r_minus_1 {
            low = mid;
        } else {
            high = mid;
        }
    }
    let z = 0.5 * (low + high);
    if !z.is_finite() || z <= 0.0 {
        return Err(CatenaryModeReason::Arithmetic);
    }
    let a = frame.span / (2.0 * z);
    let solved = solve_from_parameter(frame, a)?;
    if (solved.arc_length - requested_length).abs() > tolerance {
        return Err(CatenaryModeReason::Tolerance);
    }
    Ok(solved)
}

fn solve_apex_mode(
    frame: &Frame,
    apex_point: [f64; 3],
    tolerance: f64,
) -> Result<SolvedParams, CatenaryModeReason> {
    let apex_in = V3(apex_point);
    if !apex_in.is_finite() {
        return Err(CatenaryModeReason::Parameters);
    }
    // Depth of requested apex below P0 and P1 along `gravity`.
    let h0 = apex_in.sub(frame.start).dot(frame.gravity);
    let h1 = h0 + frame.dy;
    if !h0.is_finite() || !h1.is_finite() {
        return Err(CatenaryModeReason::Arithmetic);
    }
    // Apex must lie strictly below both endpoints along gravity so the hanging
    // catenary achieves its interior minimum at the requested elevation.
    if h0 <= 1.0e-12 || h1 <= 1.0e-12 {
        return Err(CatenaryModeReason::Apex);
    }
    let span_for_a = |a: f64| -> f64 { a * (acosh_1p(h0 / a) + acosh_1p(h1 / a)) };
    let root_sum = h0.sqrt() + h1.sqrt();
    let denom = 2.0 * root_sum * root_sum;
    let a_lower = if denom.is_finite() && denom > 0.0 {
        let est = (frame.span * frame.span) / denom;
        if est.is_finite() && est > 0.0 {
            est
        } else {
            0.0
        }
    } else {
        0.0
    };
    let mut low = a_lower;
    let mut high = a_lower.max(frame.span / MAX_HYPERBOLIC_ARG).max(1.0e-12);
    while span_for_a(high) < frame.span {
        low = high;
        high *= 2.0;
        if !high.is_finite() {
            return Err(CatenaryModeReason::Arithmetic);
        }
    }
    for _ in 0..100 {
        let mid = 0.5 * (low + high);
        if span_for_a(mid) < frame.span {
            low = mid;
        } else {
            high = mid;
        }
    }
    let a = 0.5 * (low + high);
    if !a.is_finite() || a <= 0.0 {
        return Err(CatenaryModeReason::Arithmetic);
    }
    let resolved_span = span_for_a(a);
    if !resolved_span.is_finite() {
        return Err(CatenaryModeReason::Arithmetic);
    }
    if (resolved_span - frame.span).abs() > tolerance {
        return Err(CatenaryModeReason::Tolerance);
    }
    let solved = solve_from_parameter(frame, a)?;
    // Verify the resulting apex depth matches h0 within tolerance.
    let u0 = solved.q - solved.z;
    let half_u0 = 0.5 * u0;
    let sh = half_u0.dsinh();
    let solved_h0 = 2.0 * a * sh * sh;
    if !solved_h0.is_finite() {
        return Err(CatenaryModeReason::Arithmetic);
    }
    if (solved_h0 - h0).abs() > tolerance {
        return Err(CatenaryModeReason::Tolerance);
    }
    Ok(solved)
}

/// Complete planned catenary curve and analytic metadata.
pub struct CatenaryModePlan {
    poles: Vec<V3>,
    knots: Vec<f64>,
    max_deviation: f64,
    spans: usize,
    apex: V3,
    parameter: f64,
    arc_length: f64,
}

/// `Catenary` Length / Parameter / Apex (`native_coil.catenary_mode_plan`): control
/// points, openNURBS knots, achieved deviation and the analytic apex; Err is the reason code.
pub fn catenary_mode_curve(
    mode: u32,
    start: [f64; 3],
    end: [f64; 3],
    axis_point: [f64; 3],
    scalar_value: f64,
    apex_point: Option<[f64; 3]>,
    tolerance: f64,
) -> Result<(crate::coil::CatenaryCurve, [f64; 3]), u32> {
    plan_catenary_mode(
        mode,
        start,
        end,
        axis_point,
        scalar_value,
        apex_point,
        tolerance,
    )
    .map(|p| {
        (
            (
                p.poles.iter().map(|v| v.0).collect(),
                p.knots,
                p.max_deviation,
            ),
            p.apex.0,
        )
    })
    .map_err(|r| r as u32)
}

pub fn plan_catenary_mode(
    mode: u32,
    start: [f64; 3],
    end: [f64; 3],
    axis_point: [f64; 3],
    scalar_value: f64,
    apex_point: Option<[f64; 3]>,
    tolerance: f64,
) -> Result<CatenaryModePlan, CatenaryModeReason> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(CatenaryModeReason::Parameters);
    }
    let frame = build_frame(start, end, axis_point)?;
    let solved = match mode {
        CATENARY_MODE_LENGTH => solve_length_mode(&frame, scalar_value, tolerance)?,
        CATENARY_MODE_PARAMETER => {
            if !scalar_value.is_finite() {
                return Err(CatenaryModeReason::Parameters);
            }
            solve_from_parameter(&frame, scalar_value)?
        }
        CATENARY_MODE_APEX => {
            let pt = apex_point.ok_or(CatenaryModeReason::Parameters)?;
            solve_apex_mode(&frame, pt, tolerance)?
        }
        _ => return Err(CatenaryModeReason::Mode),
    };

    let a = solved.a;
    let q = solved.q;
    let u0 = q - solved.z;
    // Analytic vertex (lowest point of the full catenary where y'(x_apex) = 0):
    // y_apex = -2 * a * sinh(u0 / 2)^2, so depth along +gravity is 2 * a * sinh(u0 / 2)^2.
    let half_u0 = 0.5 * u0;
    let sh0 = half_u0.dsinh();
    let apex_depth = 2.0 * a * sh0 * sh0;
    let apex = frame
        .start
        .add(frame.horizontal.scale(solved.x_apex))
        .add(frame.gravity.scale(apex_depth));
    if !apex.is_finite() {
        return Err(CatenaryModeReason::Arithmetic);
    }

    // Cancellation-free evaluation:
    // y(x) = 2 * a * sinh(q + (x - H/2) / a) * sinh(x / (2*a))
    // P(x) = P0 + x * horizontal - y(x) * gravity
    // P'(x) = horizontal - sinh((x - x_apex) / a) * gravity
    let analytic = |x: f64| -> (V3, V3) {
        let half_step = x / (2.0 * a);
        let avg_u = u0 + half_step;
        let y = 2.0 * a * avg_u.dsinh() * half_step.dsinh();
        let point = frame
            .start
            .add(frame.horizontal.scale(x))
            .sub(frame.gravity.scale(y));
        let u = u0 + x / a;
        let derivative = frame.horizontal.sub(frame.gravity.scale(u.dsinh()));
        (point, derivative)
    };

    let mut spans = MIN_SPANS;
    loop {
        let dx = frame.span / spans as f64;
        let mut poles = Vec::with_capacity(3 * spans + 1);
        let mut maximum = 0.0_f64;
        for span in 0..spans {
            let x0 = dx * span as f64;
            let x1 = if span + 1 == spans {
                frame.span
            } else {
                dx * (span + 1) as f64
            };
            let (p0, d0) = analytic(x0);
            let (p1, d1) = analytic(x1);
            if !p0.distance(p1).is_finite() {
                return Err(CatenaryModeReason::Arithmetic);
            }
            let control = [
                p0,
                p0.add(d0.scale(dx / 3.0)),
                p1.sub(d1.scale(dx / 3.0)),
                p1,
            ];
            if control.iter().any(|v| !v.is_finite()) {
                return Err(CatenaryModeReason::Arithmetic);
            }
            if span == 0 {
                poles.extend(control);
            } else {
                poles.extend_from_slice(&control[1..]);
            }
            for sample in 1..16 {
                let t = sample as f64 / 16.0;
                let error = bezier_point(control, t).sub(analytic(x0 + dx * t).0).norm();
                if !error.is_finite() {
                    return Err(CatenaryModeReason::Arithmetic);
                }
                maximum = maximum.max(error);
            }
        }
        if maximum <= tolerance {
            let mut knots = Vec::with_capacity(3 * spans + 3);
            knots.extend([0.0; 3]);
            for boundary in 1..spans {
                knots.extend([boundary as f64 / spans as f64; 3]);
            }
            knots.extend([1.0; 3]);
            return Ok(CatenaryModePlan {
                poles,
                knots,
                max_deviation: maximum,
                spans,
                apex,
                parameter: solved.a,
                arc_length: solved.arc_length,
            });
        }
        if spans >= MAX_SPANS {
            return Err(CatenaryModeReason::Tolerance);
        }
        spans *= 2;
    }
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some((0, 0));
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Plan a `Length`, `Parameter`, or `Apex` catenary as one tolerance-qualified
/// cubic C1 NURBS curve, also returning the analytic apex, parameter `a`, and
/// arc length `L`.
///
/// No output counts or geometry are published on failure (`ERR_NULL`,
/// `ERR_INPUT`, `ERR_SIZE`, `ERR_TOLERANCE`). Caller-owned output buffers may
/// be uninitialized; this entry point validates all spans and pairwise overlaps
/// before reading or writing, and writes exclusively via raw pointer writes.
///
/// # Safety
///
/// Input triples (`start`, `end`, `axis_point`, and `apex_point` when
/// `mode == CATENARY_MODE_APEX`) must reference 3 initialized `f64` values.
/// Output buffers (`poles`, `knots`, `out_apex`) and scalar out pointers must
/// be writable for their declared capacities and pairwise disjoint from each
/// other and from all inputs.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_catenary_mode_plan_v1(
    mode: u32,
    start: *const f64,
    end: *const f64,
    axis_point: *const f64,
    scalar_value: f64,
    apex_point: *const f64,
    tolerance: f64,
    poles: *mut f64,
    pole_capacity: usize,
    knots: *mut f64,
    knot_capacity: usize,
    out_poles: *mut u64,
    out_knots: *mut u64,
    out_spans: *mut u64,
    out_deviation: *mut f64,
    out_apex: *mut f64,
    out_parameter: *mut f64,
    out_length: *mut f64,
    out_reason: *mut u32,
) -> i32 {
    let Some(r_out_poles) = byte_range(out_poles.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_out_knots) = byte_range(out_knots.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_out_spans) = byte_range(out_spans.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_out_dev) = byte_range(out_deviation.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_out_apex) = byte_range(out_apex.cast_const(), 3) else {
        return ERR_NULL;
    };
    let Some(r_out_param) = byte_range(out_parameter.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_out_len) = byte_range(out_length.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_out_reason) = byte_range(out_reason.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_poles) = byte_range(poles.cast_const(), pole_capacity) else {
        return ERR_NULL;
    };
    let Some(r_knots) = byte_range(knots.cast_const(), knot_capacity) else {
        return ERR_NULL;
    };

    let Some(r_start) = byte_range(start, 3) else {
        return ERR_NULL;
    };
    let Some(r_end) = byte_range(end, 3) else {
        return ERR_NULL;
    };
    let Some(r_axis) = byte_range(axis_point, 3) else {
        return ERR_NULL;
    };
    let need_apex = mode == CATENARY_MODE_APEX;
    let r_apex_in = if need_apex || !apex_point.is_null() {
        match byte_range(apex_point, 3) {
            Some(r) => Some(r),
            None => return ERR_NULL,
        }
    } else {
        None
    };

    let out_ranges = [
        r_out_poles,
        r_out_knots,
        r_out_spans,
        r_out_dev,
        r_out_apex,
        r_out_param,
        r_out_len,
        r_out_reason,
        r_poles,
        r_knots,
    ];
    for i in 0..out_ranges.len() {
        for j in (i + 1)..out_ranges.len() {
            if ranges_overlap(out_ranges[i], out_ranges[j]) {
                return ERR_NULL;
            }
        }
    }
    let in_ranges = [Some(r_start), Some(r_end), Some(r_axis), r_apex_in];
    for out_r in out_ranges {
        for in_r in in_ranges.into_iter().flatten() {
            if ranges_overlap(out_r, in_r) {
                return ERR_NULL;
            }
        }
    }

    // Safe to initialize all scalar/fixed outputs via ptr::write now that all
    // spans are validated and pairwise disjoint.
    unsafe {
        ptr::write(out_poles, 0);
        ptr::write(out_knots, 0);
        ptr::write(out_spans, 0);
        ptr::write(out_deviation, 0.0);
        ptr::write(out_apex, 0.0);
        ptr::write(out_apex.add(1), 0.0);
        ptr::write(out_apex.add(2), 0.0);
        ptr::write(out_parameter, 0.0);
        ptr::write(out_length, 0.0);
        ptr::write(out_reason, 0);
    }

    let read_triple = |p: *const f64| -> Option<[f64; 3]> {
        let s = unsafe { crate::checked_slice(p, 3)? };
        Some([s[0], s[1], s[2]])
    };
    let Some(start_v) = read_triple(start) else {
        return ERR_NULL;
    };
    let Some(end_v) = read_triple(end) else {
        return ERR_NULL;
    };
    let Some(axis_v) = read_triple(axis_point) else {
        return ERR_NULL;
    };
    let apex_v = if need_apex {
        match read_triple(apex_point) {
            Some(v) => Some(v),
            None => return ERR_NULL,
        }
    } else {
        None
    };

    let plan = match plan_catenary_mode(
        mode,
        start_v,
        end_v,
        axis_v,
        scalar_value,
        apex_v,
        tolerance,
    ) {
        Ok(value) => value,
        Err(reason) => {
            unsafe {
                ptr::write(out_reason, reason as u32);
            }
            return reason.status();
        }
    };

    let Some(pole_values) = plan.poles.len().checked_mul(3) else {
        return ERR_SIZE;
    };
    if pole_values > pole_capacity || plan.knots.len() > knot_capacity {
        return ERR_SIZE;
    }

    unsafe {
        for (index, point) in plan.poles.iter().enumerate() {
            ptr::copy_nonoverlapping(point.0.as_ptr(), poles.add(3 * index), 3);
        }
        ptr::copy_nonoverlapping(plan.knots.as_ptr(), knots, plan.knots.len());
        ptr::copy_nonoverlapping(plan.apex.0.as_ptr(), out_apex, 3);
        ptr::write(out_poles, pole_values as u64);
        ptr::write(out_knots, plan.knots.len() as u64);
        ptr::write(out_spans, plan.spans as u64);
        ptr::write(out_deviation, plan.max_deviation);
        ptr::write(out_parameter, plan.parameter);
        ptr::write(out_length, plan.arc_length);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn eval_curve_length_approx(plan: &CatenaryModePlan) -> f64 {
        let mut total = 0.0;
        let samples_per_span = 64;
        for span in 0..plan.spans {
            let base = 3 * span;
            let control = [
                plan.poles[base],
                plan.poles[base + 1],
                plan.poles[base + 2],
                plan.poles[base + 3],
            ];
            let mut prev = bezier_point(control, 0.0);
            for k in 1..=samples_per_span {
                let t = k as f64 / samples_per_span as f64;
                let curr = bezier_point(control, t);
                total += curr.distance(prev);
                prev = curr;
            }
        }
        total
    }

    #[test]
    fn parameter_mode_symmetric_and_inclined_match_analytic_curve() {
        // Symmetric: span = 10, a = 3.0
        let a = 3.0_f64;
        let half = 5.0_f64;
        let expected_sag = a * ((half / a).dcosh() - 1.0);
        let expected_len = 2.0 * a * (half / a).dsinh();
        let sym = plan_catenary_mode(
            CATENARY_MODE_PARAMETER,
            [-5.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            [0.0, -1.0, 0.0],
            a,
            None,
            1.0e-4,
        )
        .expect("symmetric parameter mode");
        assert!(sym.poles[0].distance(V3([-5.0, 0.0, 0.0])) < 1.0e-12);
        assert!(sym.poles.last().unwrap().distance(V3([5.0, 0.0, 0.0])) < 1.0e-12);
        assert!(sym.apex.distance(V3([0.0, -expected_sag, 0.0])) < 1.0e-12);
        assert!((sym.parameter - a).abs() < 1.0e-12);
        assert!((sym.arc_length - expected_len).abs() < 1.0e-12);
        assert!(sym.max_deviation <= 1.0e-4);
        assert!((eval_curve_length_approx(&sym) - expected_len).abs() < 1.0e-3);

        // Inclined endpoints: start=(0,0,0), end=(10, 0, 3), gravity=(0,0,-1)
        let inc = plan_catenary_mode(
            CATENARY_MODE_PARAMETER,
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 3.0],
            [5.0, 0.0, -5.0],
            4.0,
            None,
            1.0e-4,
        )
        .expect("inclined parameter mode");
        assert!(inc.poles[0].distance(V3([0.0, 0.0, 0.0])) < 1.0e-12);
        assert!(inc.poles.last().unwrap().distance(V3([10.0, 0.0, 3.0])) < 1.0e-12);
        assert!(inc.max_deviation <= 1.0e-4);
        assert!((eval_curve_length_approx(&inc) - inc.arc_length).abs() < 1.0e-3);
        // Apex must be closer to the lower endpoint (x=0) than the higher (x=10).
        assert!(inc.apex.0[0] > 0.0 && inc.apex.0[0] < 5.0);
        assert!(inc.apex.0[2] < 0.0);
    }

    #[test]
    fn length_mode_recovers_exact_length_and_refuses_short_length() {
        let sym = plan_catenary_mode(
            CATENARY_MODE_LENGTH,
            [-5.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            [0.0, -1.0, 0.0],
            12.0,
            None,
            1.0e-4,
        )
        .expect("length mode symmetric");
        assert!((sym.arc_length - 12.0).abs() < 1.0e-9);
        assert!((eval_curve_length_approx(&sym) - 12.0).abs() < 1.0e-3);
        assert!(sym.poles[0].distance(V3([-5.0, 0.0, 0.0])) < 1.0e-12);
        assert!(sym.poles.last().unwrap().distance(V3([5.0, 0.0, 0.0])) < 1.0e-12);

        // Inclined endpoints: chord = sqrt(10^2 + 4^2) = 10.7703296...
        let inc = plan_catenary_mode(
            CATENARY_MODE_LENGTH,
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 4.0],
            [5.0, 0.0, -5.0],
            14.0,
            None,
            1.0e-4,
        )
        .expect("length mode inclined");
        assert!((inc.arc_length - 14.0).abs() < 1.0e-9);
        assert!((eval_curve_length_approx(&inc) - 14.0).abs() < 1.0e-3);

        // Very taut catenary (large a, length just barely above chord)
        let taut = plan_catenary_mode(
            CATENARY_MODE_LENGTH,
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [5.0, -1.0, 0.0],
            10.0001,
            None,
            1.0e-5,
        )
        .expect("taut length mode");
        assert!((taut.arc_length - 10.0001).abs() < 1.0e-8);
        assert!(taut.parameter > 100.0);

        // Refusals: length <= chord
        assert_eq!(
            plan_catenary_mode(
                CATENARY_MODE_LENGTH,
                [-5.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [0.0, -1.0, 0.0],
                10.0,
                None,
                1.0e-3,
            )
            .err(),
            Some(CatenaryModeReason::Length)
        );
        assert_eq!(
            plan_catenary_mode(
                CATENARY_MODE_LENGTH,
                [0.0, 0.0, 0.0],
                [3.0, 0.0, 4.0],
                [1.5, 0.0, -5.0],
                5.0,
                None,
                1.0e-3,
            )
            .err(),
            Some(CatenaryModeReason::Length)
        );
    }

    #[test]
    fn apex_mode_matches_lowest_point_and_refuses_unreachable_apex() {
        // Symmetric: apex at (0, -2, 0)
        let sym = plan_catenary_mode(
            CATENARY_MODE_APEX,
            [-5.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            [0.0, -1.0, 0.0],
            0.0,
            Some([0.0, -2.0, 0.0]),
            1.0e-4,
        )
        .expect("apex mode symmetric");
        assert!(sym.apex.distance(V3([0.0, -2.0, 0.0])) < 1.0e-10);
        assert!(sym.poles[0].distance(V3([-5.0, 0.0, 0.0])) < 1.0e-12);
        assert!(sym.poles.last().unwrap().distance(V3([5.0, 0.0, 0.0])) < 1.0e-12);

        // Inclined: start=(0,0,0), end=(10,0,3), gravity=(0,0,-1), apex z=-2
        let inc = plan_catenary_mode(
            CATENARY_MODE_APEX,
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 3.0],
            [5.0, 0.0, -5.0],
            0.0,
            Some([5.0, 0.0, -2.0]),
            1.0e-4,
        )
        .expect("apex mode inclined");
        assert!((inc.apex.0[2] - (-2.0)).abs() < 1.0e-9);
        assert!(inc.apex.0[0] > 0.0 && inc.apex.0[0] < 5.0);
        // Round-trip: passing the solved parameter reproduces the same apex.
        let rt = plan_catenary_mode(
            CATENARY_MODE_PARAMETER,
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 3.0],
            [5.0, 0.0, -5.0],
            inc.parameter,
            None,
            1.0e-4,
        )
        .expect("round-trip parameter");
        assert!(rt.apex.distance(inc.apex) < 1.0e-9);

        // Unreachable apex (above lower endpoint)
        assert_eq!(
            plan_catenary_mode(
                CATENARY_MODE_APEX,
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 3.0],
                [5.0, 0.0, -5.0],
                0.0,
                Some([5.0, 0.0, 1.0]),
                1.0e-3,
            )
            .err(),
            Some(CatenaryModeReason::Apex)
        );
    }

    #[test]
    fn invalid_modes_parameters_and_degenerate_frames_refuse() {
        assert_eq!(
            plan_catenary_mode(
                99,
                [-5.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [0.0, -1.0, 0.0],
                12.0,
                None,
                1.0e-3,
            )
            .err(),
            Some(CatenaryModeReason::Mode)
        );
        assert_eq!(
            plan_catenary_mode(
                CATENARY_MODE_PARAMETER,
                [-5.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [0.0, -1.0, 0.0],
                0.0,
                None,
                1.0e-3,
            )
            .err(),
            Some(CatenaryModeReason::Parameter)
        );
        assert_eq!(
            plan_catenary_mode(
                CATENARY_MODE_PARAMETER,
                [-5.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [0.0, -1.0, 0.0],
                -2.0,
                None,
                1.0e-3,
            )
            .err(),
            Some(CatenaryModeReason::Parameter)
        );
        // Vertically aligned endpoints (zero horizontal span)
        assert_eq!(
            plan_catenary_mode(
                CATENARY_MODE_PARAMETER,
                [0.0, 0.0, 0.0],
                [0.0, -5.0, 0.0],
                [0.0, -10.0, 0.0],
                2.0,
                None,
                1.0e-3,
            )
            .err(),
            Some(CatenaryModeReason::Span)
        );
        // Non-finite input
        assert_eq!(
            plan_catenary_mode(
                CATENARY_MODE_LENGTH,
                [-5.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [0.0, -1.0, 0.0],
                f64::NAN,
                None,
                1.0e-3,
            )
            .err(),
            Some(CatenaryModeReason::Parameters)
        );
    }

    #[test]
    fn ffi_handles_uninitialized_outputs_short_capacity_and_overlaps() {
        let start = [-5.0, 0.0, 0.0];
        let end = [5.0, 0.0, 0.0];
        let axis = [0.0, -1.0, 0.0];
        let apex_in = [0.0, -2.0, 0.0];

        // 1. OK path with completely uninitialized MaybeUninit outputs
        let pole_cap = 3 * (3 * MAX_SPANS + 1);
        let knot_cap = 3 * MAX_SPANS + 3;
        let mut poles = vec![MaybeUninit::<f64>::uninit(); pole_cap];
        let mut knots = vec![MaybeUninit::<f64>::uninit(); knot_cap];
        let mut out_poles = MaybeUninit::<u64>::uninit();
        let mut out_knots = MaybeUninit::<u64>::uninit();
        let mut out_spans = MaybeUninit::<u64>::uninit();
        let mut out_dev = MaybeUninit::<f64>::uninit();
        let mut out_apex = [MaybeUninit::<f64>::uninit(); 3];
        let mut out_param = MaybeUninit::<f64>::uninit();
        let mut out_len = MaybeUninit::<f64>::uninit();
        let mut out_reason = MaybeUninit::<u32>::uninit();

        let rc = unsafe {
            narwhal_pure_core_catenary_mode_plan_v1(
                CATENARY_MODE_APEX,
                start.as_ptr(),
                end.as_ptr(),
                axis.as_ptr(),
                0.0,
                apex_in.as_ptr(),
                1.0e-4,
                poles.as_mut_ptr().cast::<f64>(),
                pole_cap,
                knots.as_mut_ptr().cast::<f64>(),
                knot_cap,
                out_poles.as_mut_ptr(),
                out_knots.as_mut_ptr(),
                out_spans.as_mut_ptr(),
                out_dev.as_mut_ptr(),
                out_apex.as_mut_ptr().cast::<f64>(),
                out_param.as_mut_ptr(),
                out_len.as_mut_ptr(),
                out_reason.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        unsafe {
            assert_eq!(out_reason.assume_init(), 0);
            let np = out_poles.assume_init() as usize;
            let nk = out_knots.assume_init() as usize;
            let ns = out_spans.assume_init() as usize;
            assert_eq!(np, 3 * (3 * ns + 1));
            assert_eq!(nk, 3 * ns + 3);
            assert!(out_dev.assume_init() <= 1.0e-4);
            assert!((out_apex[1].assume_init() - (-2.0)).abs() < 1.0e-10);
            assert!(out_param.assume_init() > 0.0);
            assert!(out_len.assume_init() > 10.0);
            assert!((poles[0].assume_init() - (-5.0)).abs() < 1.0e-12);
        }

        // 2. ERR_SIZE path with uninitialized outputs
        let mut short_poles = [MaybeUninit::<f64>::uninit(); 3];
        let mut short_knots = [MaybeUninit::<f64>::uninit(); 3];
        let mut np2 = MaybeUninit::<u64>::uninit();
        let mut nk2 = MaybeUninit::<u64>::uninit();
        let mut ns2 = MaybeUninit::<u64>::uninit();
        let mut dev2 = MaybeUninit::<f64>::uninit();
        let mut apex2 = [MaybeUninit::<f64>::uninit(); 3];
        let mut param2 = MaybeUninit::<f64>::uninit();
        let mut len2 = MaybeUninit::<f64>::uninit();
        let mut reason2 = MaybeUninit::<u32>::uninit();
        let rc_short = unsafe {
            narwhal_pure_core_catenary_mode_plan_v1(
                CATENARY_MODE_LENGTH,
                start.as_ptr(),
                end.as_ptr(),
                axis.as_ptr(),
                12.0,
                ptr::null(),
                1.0e-3,
                short_poles.as_mut_ptr().cast::<f64>(),
                3,
                short_knots.as_mut_ptr().cast::<f64>(),
                3,
                np2.as_mut_ptr(),
                nk2.as_mut_ptr(),
                ns2.as_mut_ptr(),
                dev2.as_mut_ptr(),
                apex2.as_mut_ptr().cast::<f64>(),
                param2.as_mut_ptr(),
                len2.as_mut_ptr(),
                reason2.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SIZE);
        unsafe {
            assert_eq!(np2.assume_init(), 0);
            assert_eq!(nk2.assume_init(), 0);
            assert_eq!(ns2.assume_init(), 0);
            assert_eq!(reason2.assume_init(), 0);
        }

        // 3. Overlap check: output aliasing input (`out_apex` aliases `start`)
        let mut shared = [-5.0, 0.0, 0.0];
        let mut np3 = 99_u64;
        let mut nk3 = 99_u64;
        let mut ns3 = 99_u64;
        let mut dev3 = 99.0;
        let mut param3 = 99.0;
        let mut len3 = 99.0;
        let mut reason3 = 99_u32;
        let rc_overlap = unsafe {
            narwhal_pure_core_catenary_mode_plan_v1(
                CATENARY_MODE_PARAMETER,
                shared.as_ptr(),
                end.as_ptr(),
                axis.as_ptr(),
                3.0,
                ptr::null(),
                1.0e-3,
                poles.as_mut_ptr().cast::<f64>(),
                pole_cap,
                knots.as_mut_ptr().cast::<f64>(),
                knot_cap,
                &mut np3,
                &mut nk3,
                &mut ns3,
                &mut dev3,
                shared.as_mut_ptr(),
                &mut param3,
                &mut len3,
                &mut reason3,
            )
        };
        assert_eq!(rc_overlap, ERR_NULL);
        // Must not have mutated any buffer before returning ERR_NULL.
        assert_eq!(shared, [-5.0, 0.0, 0.0]);
        assert_eq!(np3, 99);
    }
}
