//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure rational quadratic Bezier conic constraint solver for `Conic`
//! `Tangent` and `Perpendicular` modes.
//!
//! Computes the exact constrained direction (tangent or perpendicular to a
//! selected curve at a picked point), intersects the constrained tangent line
//! with the opposite-end tangent guide line to obtain the unique apex `P1`,
//! and solves the rational weight `w = rho / (1 - rho)` from either an explicit
//! `rho` in `(0, 1)` or an interior 3D through-point. Python owns curve lookup,
//! `File3dm` NURBS creation, and single-step Undo recording.
use crate::detmath::DetMath;

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

pub const OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
pub const ERR_DEGENERATE_TANGENT: i32 = -2;
pub const ERR_NO_APEX: i32 = -3;
pub const ERR_INVALID_THROUGH_POINT: i32 = -4;
pub const ERR_HYPERBOLA_END_ON_AXIS: i32 = -5;
pub const ERR_HYPERBOLA_DEGENERATE: i32 = -6;
pub const ERR_SHORT: i32 = -7;
pub const ERR_COINCIDENT_ENDS: i32 = -8;

pub const HYPERBOLA_MODE_CENTER: u32 = 0;
pub const HYPERBOLA_MODE_FROM_FOCI: u32 = 1;
pub const HYPERBOLA_MODE_FROM_VERTEX: u32 = 2;
pub const HYPERBOLA_MODE_FROM_COEFFICIENT: u32 = 3;

pub const CONSTRAINT_TANGENT: u32 = 0;
pub const CONSTRAINT_PERPENDICULAR: u32 = 1;

pub const END_START: u32 = 0;
pub const END_END: u32 = 1;

pub const SHAPE_RHO: u32 = 0;
pub const SHAPE_THROUGH_POINT: u32 = 1;

pub const CONIC_KIND_CONIC: u32 = 0;
pub const CONIC_KIND_RHO_FROM_POINT: u32 = 1;
pub const CONIC_KIND_PARABOLA_VERTEX: u32 = 2;
pub const CONIC_KIND_PARABOLA_FOCUS: u32 = 3;
pub const CONIC_KIND_PARABOLA_THREE: u32 = 4;
pub const CONIC_KIND_PARABOLA_THROUGH_DIR: u32 = 5;
pub const CONIC_KIND_HYPERBOLA_CENTER: u32 = 6;
/// Start, end, apex and the middle weight of a solved conic; `p3`, when given, is a centre
/// the net is reflected through (the other branch of a hyperbola).
pub const CONIC_KIND_WEIGHTED: u32 = 7;

pub const CONIC_FLAG_HALF: u32 = 1;

pub const CONIC_NET_HOMOGENEOUS_LEN: usize = 12;
pub const CONIC_NET_KNOTS_LEN: usize = 4;
pub const CONIC_NET_META_LEN: usize = 9;

const EPS_LEN: f64 = 1e-12;
const EPS_PARALLEL_DENOM: f64 = 1e-16;
const EPS_PLANE_TOL: f64 = 1e-8;
const EPS_BARY_DET: f64 = 1e-14;
const EPS_APEX_PARAM: f64 = 1e-9;
const MAX_SAMPLE_SEGMENTS: usize = 100_000;

/// Exact rational quadratic Bezier conic `(P0, P1, P2)` with weights `(1, w, 1)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConicModeSolution {
    pub p0: [f64; 3],
    pub p1: [f64; 3],
    pub p2: [f64; 3],
    pub weights: [f64; 3],
    pub rho: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConicModeError {
    InvalidInput,
    DegenerateTangent,
    NoFiniteApex,
    InvalidThroughPoint,
}

impl ConicModeError {
    pub const fn code(self) -> i32 {
        match self {
            Self::InvalidInput => ERR_INVALID,
            Self::DegenerateTangent => ERR_DEGENERATE_TANGENT,
            Self::NoFiniteApex => ERR_NO_APEX,
            Self::InvalidThroughPoint => ERR_INVALID_THROUGH_POINT,
        }
    }
}

#[inline]
fn is_finite_vec(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

#[inline]
fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

#[inline]
fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm(sub(a, b))
}

#[inline]
fn normalize(a: [f64; 3]) -> Option<[f64; 3]> {
    let len = norm(a);
    if !len.is_finite() || len <= EPS_LEN {
        return None;
    }
    Some([a[0] / len, a[1] / len, a[2] / len])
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

/// Solve a `Conic` `Tangent` or `Perpendicular` curve-constrained rational
/// quadratic Bezier conic.
///
/// OURS:
/// - In `Perpendicular` mode, the constrained start/end direction is chosen
///   perpendicular to `curve_tangent` inside the active CPlane (`plane_normal x
///   curve_tangent`). When `curve_tangent` is parallel to `plane_normal` (or
///   `plane_normal` is zero), the perpendicular direction falls back to the
///   component of `other_end - curve_point` orthogonal to `curve_tangent`.
/// - The apex `P1` is the exact intersection of the constrained tangent line
///   `curve_point + s * d0` and the opposite-end tangent guide line
///   `other_end + u * (apex_guide - other_end)`. Picking a point already on the
///   constrained tangent line preserves `P1 == apex_guide` identically.
#[allow(clippy::too_many_arguments)]
pub fn solve_conic_mode(
    constraint_mode: u32,
    constrained_end: u32,
    curve_point: [f64; 3],
    curve_tangent: [f64; 3],
    plane_normal: [f64; 3],
    other_end: [f64; 3],
    apex_guide: [f64; 3],
    shape_mode: u32,
    rho_in: f64,
    through_point: Option<[f64; 3]>,
) -> Result<ConicModeSolution, ConicModeError> {
    if constraint_mode != CONSTRAINT_TANGENT && constraint_mode != CONSTRAINT_PERPENDICULAR {
        return Err(ConicModeError::InvalidInput);
    }
    if constrained_end != END_START && constrained_end != END_END {
        return Err(ConicModeError::InvalidInput);
    }
    if shape_mode != SHAPE_RHO && shape_mode != SHAPE_THROUGH_POINT {
        return Err(ConicModeError::InvalidInput);
    }
    if !is_finite_vec(curve_point)
        || !is_finite_vec(curve_tangent)
        || !is_finite_vec(plane_normal)
        || !is_finite_vec(other_end)
        || !is_finite_vec(apex_guide)
    {
        return Err(ConicModeError::InvalidInput);
    }
    if shape_mode == SHAPE_RHO {
        if !(rho_in > 0.0 && rho_in < 1.0) {
            return Err(ConicModeError::InvalidInput);
        }
    } else {
        let Some(tp) = through_point else {
            return Err(ConicModeError::InvalidInput);
        };
        if !is_finite_vec(tp) {
            return Err(ConicModeError::InvalidInput);
        }
    }

    let chord = sub(other_end, curve_point);
    let chord_len = norm(chord);
    if !chord_len.is_finite() || chord_len <= EPS_LEN {
        return Err(ConicModeError::NoFiniteApex);
    }

    let t_unit = normalize(curve_tangent).ok_or(ConicModeError::DegenerateTangent)?;

    let d0 = if constraint_mode == CONSTRAINT_TANGENT {
        t_unit
    } else {
        let n_len = norm(plane_normal);
        let raw_perp = if n_len > EPS_LEN {
            let c = cross(plane_normal, t_unit);
            if norm(c) > EPS_LEN * n_len {
                Some(c)
            } else {
                None
            }
        } else {
            None
        };
        let candidate = match raw_perp {
            Some(v) => v,
            None => {
                let proj = dot(chord, t_unit);
                let v = sub(chord, scale(t_unit, proj));
                if norm(v) > EPS_LEN * chord_len {
                    v
                } else {
                    return Err(ConicModeError::DegenerateTangent);
                }
            }
        };
        // Gram-Schmidt polish to guarantee exact orthogonality to `t_unit`.
        let unit_cand = normalize(candidate).ok_or(ConicModeError::DegenerateTangent)?;
        let ortho = sub(unit_cand, scale(t_unit, dot(unit_cand, t_unit)));
        normalize(ortho).ok_or(ConicModeError::DegenerateTangent)?
    };

    let d2_raw = sub(apex_guide, other_end);
    let d2 = normalize(d2_raw).ok_or(ConicModeError::NoFiniteApex)?;

    let b = dot(d0, d2);
    let denom = 1.0 - b * b;
    if !denom.is_finite() || denom <= EPS_PARALLEL_DENOM {
        return Err(ConicModeError::NoFiniteApex);
    }

    let d = dot(d0, chord);
    let e = dot(d2, chord);
    let s = (d - b * e) / denom;
    let u = (b * d - e) / denom;
    if !s.is_finite() || !u.is_finite() {
        return Err(ConicModeError::NoFiniteApex);
    }

    let q0 = add(curve_point, scale(d0, s));
    let q2 = add(other_end, scale(d2, u));
    let scale_ref = 1.0_f64.max(chord_len).max(s.abs()).max(u.abs());
    if dist(q0, q2) > EPS_PLANE_TOL * scale_ref {
        return Err(ConicModeError::NoFiniteApex);
    }
    if s.abs() <= EPS_APEX_PARAM * scale_ref || u.abs() <= EPS_APEX_PARAM * scale_ref {
        return Err(ConicModeError::NoFiniteApex);
    }

    // Place apex strictly on the constrained tangent line `L0(s)` so the
    // resulting conic tangent at `curve_point` is exact to machine precision.
    let apex = q0;
    let area2 = norm(cross(sub(apex, curve_point), chord));
    if !area2.is_finite() || area2 <= EPS_LEN * s.abs() * chord_len {
        return Err(ConicModeError::NoFiniteApex);
    }

    let (p0, p1, p2) = if constrained_end == END_START {
        (curve_point, apex, other_end)
    } else {
        (other_end, apex, curve_point)
    };

    let (rho, w) = if shape_mode == SHAPE_RHO {
        let w = rho_in / (1.0 - rho_in);
        if !w.is_finite() || w <= 0.0 {
            return Err(ConicModeError::InvalidInput);
        }
        (rho_in, w)
    } else {
        let tp = through_point.ok_or(ConicModeError::InvalidInput)?;
        let v0 = sub(p1, p0);
        let v1 = sub(p2, p0);
        let v2 = sub(tp, p0);
        let d00 = dot(v0, v0);
        let d01 = dot(v0, v1);
        let d11 = dot(v1, v1);
        let d20 = dot(v2, v0);
        let d21 = dot(v2, v1);
        let det = d00 * d11 - d01 * d01;
        let det_scale = (d00 * d11).max(1.0);
        if !det.is_finite() || det.abs() <= EPS_BARY_DET * det_scale {
            return Err(ConicModeError::NoFiniteApex);
        }
        let l1 = (d11 * d20 - d01 * d21) / det;
        let l2 = (d00 * d21 - d01 * d20) / det;
        let l0 = 1.0 - l1 - l2;
        if !l0.is_finite() || !l1.is_finite() || !l2.is_finite() {
            return Err(ConicModeError::InvalidThroughPoint);
        }
        let reconstructed = add(scale(p0, l0), add(scale(p1, l1), scale(p2, l2)));
        let plane_scale = 1.0_f64.max(norm(v0)).max(norm(v1));
        if dist(reconstructed, tp) > EPS_PLANE_TOL * plane_scale {
            return Err(ConicModeError::InvalidThroughPoint);
        }
        if l0 <= EPS_LEN || l1 <= EPS_LEN || l2 <= EPS_LEN {
            return Err(ConicModeError::InvalidThroughPoint);
        }
        let w = l1 / (2.0 * (l0 * l2).sqrt());
        if !w.is_finite() || w <= 0.0 {
            return Err(ConicModeError::InvalidThroughPoint);
        }
        let rho = w / (1.0 + w);
        if !(rho > 0.0 && rho < 1.0) {
            return Err(ConicModeError::InvalidThroughPoint);
        }
        (rho, w)
    };

    Ok(ConicModeSolution {
        p0,
        p1,
        p2,
        weights: [1.0, w, 1.0],
        rho,
    })
}

/// Evaluate a rational quadratic Bezier conic `(p0, p1, p2)` with weights `(1, weight, 1)`.
#[inline]
pub fn eval_rational_quadratic(
    p0: [f64; 3],
    p1: [f64; 3],
    p2: [f64; 3],
    weight: f64,
    t: f64,
) -> [f64; 3] {
    let s = 1.0 - t;
    let w0 = s * s;
    let w1 = 2.0 * s * t * weight;
    let w2 = t * t;
    let denom = w0 + w1 + w2;
    [
        (w0 * p0[0] + w1 * p1[0] + w2 * p2[0]) / denom,
        (w0 * p0[1] + w1 * p1[1] + w2 * p2[1]) / denom,
        (w0 * p0[2] + w1 * p1[2] + w2 * p2[2]) / denom,
    ]
}

/// Sample a rational quadratic Bezier conic `(p0, p1, p2)` with weights `(1, weight, 1)`
/// into `segments + 1` uniform-parameter display points for live preview.
pub fn sample_rational_quadratic(
    p0: [f64; 3],
    p1: [f64; 3],
    p2: [f64; 3],
    weight: f64,
    segments: usize,
) -> Result<Vec<[f64; 3]>, ConicModeError> {
    if !is_finite_vec(p0)
        || !is_finite_vec(p1)
        || !is_finite_vec(p2)
        || !weight.is_finite()
        || weight <= 0.0
        || !(1..=MAX_SAMPLE_SEGMENTS).contains(&segments)
    {
        return Err(ConicModeError::InvalidInput);
    }
    let mut out = Vec::with_capacity(segments + 1);
    let denom = segments as f64;
    for i in 0..=segments {
        let t = i as f64 / denom;
        let pt = eval_rational_quadratic(p0, p1, p2, weight, t);
        if !is_finite_vec(pt) {
            return Err(ConicModeError::InvalidInput);
        }
        out.push(pt);
    }
    Ok(out)
}

#[cfg(test)]
fn eval_conic(sol: &ConicModeSolution, t: f64) -> [f64; 3] {
    eval_rational_quadratic(sol.p0, sol.p1, sol.p2, sol.weights[1], t)
}

/// Sample a rational quadratic Bezier conic across the C ABI into a caller-owned
/// disjoint output buffer for live preview rendering.
///
/// Returns:
/// - `0`: success; writes `(segments + 1) * 3` `f64` values to `out_points`.
/// - `-1`: invalid input, null/misaligned/overlapping buffers, non-finite values,
///   non-positive weight, invalid `segments`, or insufficient `out_capacity`.
///
/// # Safety
/// - `control_points` must reference 9 initialized `f64` values (`P0, P1, P2`).
/// - `out_points` must reference at least `(segments + 1) * 3` writable `f64`
///   slots (and `out_capacity` must accurately describe its capacity in `f64`s).
/// - `control_points` and `out_points` must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_conic_sample_v1(
    control_points: *const f64,
    weight: f64,
    segments: usize,
    out_points: *mut f64,
    out_capacity: usize,
) -> i32 {
    if !(1..=MAX_SAMPLE_SEGMENTS).contains(&segments) {
        return ERR_INVALID;
    }
    let Some(point_count) = segments.checked_add(1) else {
        return ERR_INVALID;
    };
    let Some(required_values) = point_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if out_capacity < required_values
        || control_points.is_null()
        || out_points.is_null()
        || !raw_span_is_valid(out_points.cast_const(), required_values)
    {
        return ERR_INVALID;
    }
    if ranges_overlap(control_points, 9, out_points.cast_const(), required_values) {
        return ERR_INVALID;
    }
    let Some(cp_s) = (unsafe { checked_slice(control_points, 9) }) else {
        return ERR_INVALID;
    };
    let p0 = [cp_s[0], cp_s[1], cp_s[2]];
    let p1 = [cp_s[3], cp_s[4], cp_s[5]];
    let p2 = [cp_s[6], cp_s[7], cp_s[8]];
    let Ok(samples) = sample_rational_quadratic(p0, p1, p2, weight, segments) else {
        return ERR_INVALID;
    };
    let mut flat = Vec::with_capacity(required_values);
    for pt in samples {
        flat.extend_from_slice(&pt);
    }
    unsafe {
        ptr::copy_nonoverlapping(flat.as_ptr(), out_points, required_values);
    }
    OK
}

/// Solve a `Conic` `Tangent` or `Perpendicular` rational quadratic Bezier
/// across the C ABI into caller-owned disjoint output buffers.
///
/// Returns:
/// - `0`: success; writes `out_control_points[0..9]` (`P0, P1, P2`),
///   `out_weights[0..3]` (`1.0, w, 1.0`), and `*out_rho`.
/// - `-1`: invalid input, null/misaligned/overlapping buffers, non-finite
///   values, invalid mode flags, or invalid `rho`.
/// - `-2`: degenerate curve tangent or perpendicular direction.
/// - `-3`: parallel, skew, or degenerate tangent rays (no finite apex).
/// - `-4`: through-point not in conic plane or not strictly inside triangle.
///
/// # Safety
/// - `curve_point`, `curve_tangent`, `plane_normal`, `other_end`, and
///   `apex_guide` must each reference 3 initialized `f64` values.
/// - When `shape_mode == 1`, `through_point` must reference 3 initialized `f64`
///   values; when `shape_mode == 0`, `through_point` may be null.
/// - `out_control_points` must reference 9 writable `f64` slots, `out_weights`
///   3 writable `f64` slots, and `out_rho` 1 writable `f64` slot.
/// - All output buffers must be disjoint from all input buffers and from each
///   other.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_conic_mode_solve_v1(
    constraint_mode: u32,
    constrained_end: u32,
    curve_point: *const f64,
    curve_tangent: *const f64,
    plane_normal: *const f64,
    other_end: *const f64,
    apex_guide: *const f64,
    shape_mode: u32,
    rho_in: f64,
    through_point: *const f64,
    out_control_points: *mut f64,
    out_weights: *mut f64,
    out_rho: *mut f64,
) -> i32 {
    if out_control_points.is_null()
        || !raw_span_is_valid(out_control_points.cast_const(), 9)
        || out_weights.is_null()
        || !raw_span_is_valid(out_weights.cast_const(), 3)
        || out_rho.is_null()
        || !raw_span_is_valid(out_rho.cast_const(), 1)
    {
        return ERR_INVALID;
    }

    if curve_point.is_null()
        || curve_tangent.is_null()
        || plane_normal.is_null()
        || other_end.is_null()
        || apex_guide.is_null()
    {
        return ERR_INVALID;
    }

    let tp_len = if shape_mode == SHAPE_THROUGH_POINT {
        if through_point.is_null() {
            return ERR_INVALID;
        }
        3
    } else if !through_point.is_null() {
        3
    } else {
        0
    };

    let inputs: [(*const f64, usize); 6] = [
        (curve_point, 3),
        (curve_tangent, 3),
        (plane_normal, 3),
        (other_end, 3),
        (apex_guide, 3),
        (through_point, tp_len),
    ];
    let outputs: [(*const f64, usize); 3] = [
        (out_control_points.cast_const(), 9),
        (out_weights.cast_const(), 3),
        (out_rho.cast_const(), 1),
    ];

    // Check all input-vs-output and output-vs-output overlaps before any read or write.
    for &(in_ptr, in_len) in &inputs {
        for &(out_ptr, out_len) in &outputs {
            if ranges_overlap(in_ptr, in_len, out_ptr, out_len) {
                return ERR_INVALID;
            }
        }
    }
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            if ranges_overlap(outputs[i].0, outputs[i].1, outputs[j].0, outputs[j].1) {
                return ERR_INVALID;
            }
        }
    }

    let Some(cp_s) = (unsafe { checked_slice(curve_point, 3) }) else {
        return ERR_INVALID;
    };
    let Some(ct_s) = (unsafe { checked_slice(curve_tangent, 3) }) else {
        return ERR_INVALID;
    };
    let Some(pn_s) = (unsafe { checked_slice(plane_normal, 3) }) else {
        return ERR_INVALID;
    };
    let Some(oe_s) = (unsafe { checked_slice(other_end, 3) }) else {
        return ERR_INVALID;
    };
    let Some(ag_s) = (unsafe { checked_slice(apex_guide, 3) }) else {
        return ERR_INVALID;
    };
    let tp_opt = if shape_mode == SHAPE_THROUGH_POINT {
        let Some(tp_s) = (unsafe { checked_slice(through_point, 3) }) else {
            return ERR_INVALID;
        };
        Some([tp_s[0], tp_s[1], tp_s[2]])
    } else {
        None
    };

    let sol = match solve_conic_mode(
        constraint_mode,
        constrained_end,
        [cp_s[0], cp_s[1], cp_s[2]],
        [ct_s[0], ct_s[1], ct_s[2]],
        [pn_s[0], pn_s[1], pn_s[2]],
        [oe_s[0], oe_s[1], oe_s[2]],
        [ag_s[0], ag_s[1], ag_s[2]],
        shape_mode,
        rho_in,
        tp_opt,
    ) {
        Ok(s) => s,
        Err(err) => return err.code(),
    };

    let flat_pts: [f64; 9] = [
        sol.p0[0], sol.p0[1], sol.p0[2], sol.p1[0], sol.p1[1], sol.p1[2], sol.p2[0], sol.p2[1],
        sol.p2[2],
    ];
    unsafe {
        ptr::copy_nonoverlapping(flat_pts.as_ptr(), out_control_points, 9);
        ptr::copy_nonoverlapping(sol.weights.as_ptr(), out_weights, 3);
        ptr::write(out_rho, sol.rho);
    }
    OK
}

/// Exact hyperbola parameters and rational-quadratic Bezier control net for one
/// symmetric branch.
///
/// The branch runs from `p0 = center + x * axis - y * side` through the vertex
/// `center + a * axis` to `p2 = center + x * axis + y * side`, with middle
/// control point `p1 = center + (a^2 / x) * axis` and middle weight
/// `weight = x / a > 1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HyperbolaModeSolution {
    pub center: [f64; 3],
    pub axis: [f64; 3],
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub p0: [f64; 3],
    pub p1: [f64; 3],
    pub p2: [f64; 3],
    pub weight: f64,
    pub focus1: [f64; 3],
    pub focus2: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyperbolaModeError {
    InvalidInput,
    EndOnAxis,
    Degenerate,
}

impl HyperbolaModeError {
    pub const fn code(self) -> i32 {
        match self {
            Self::InvalidInput => ERR_INVALID,
            Self::EndOnAxis => ERR_HYPERBOLA_END_ON_AXIS,
            Self::Degenerate => ERR_HYPERBOLA_DEGENERATE,
        }
    }
}

fn build_hyperbola_branch(
    center: [f64; 3],
    axis: [f64; 3],
    side: [f64; 3],
    a: f64,
    b: f64,
    x: f64,
    y: f64,
) -> Result<HyperbolaModeSolution, HyperbolaModeError> {
    if !a.is_finite()
        || !b.is_finite()
        || !x.is_finite()
        || !y.is_finite()
        || a <= EPS_LEN
        || b <= EPS_LEN
        || y <= EPS_LEN
        || x <= a * (1.0 + EPS_LEN)
    {
        return Err(HyperbolaModeError::Degenerate);
    }
    let c = a.dhypot(b);
    let weight = x / a;
    if !c.is_finite() || !weight.is_finite() || weight <= 1.0 {
        return Err(HyperbolaModeError::Degenerate);
    }
    let a2_over_x = (a * a) / x;
    let p0 = add(center, sub(scale(axis, x), scale(side, y)));
    let p1 = add(center, scale(axis, a2_over_x));
    let p2 = add(center, add(scale(axis, x), scale(side, y)));
    let focus1 = add(center, scale(axis, c));
    let focus2 = sub(center, scale(axis, c));
    if !is_finite_vec(p0)
        || !is_finite_vec(p1)
        || !is_finite_vec(p2)
        || !is_finite_vec(focus1)
        || !is_finite_vec(focus2)
    {
        return Err(HyperbolaModeError::Degenerate);
    }
    Ok(HyperbolaModeSolution {
        center,
        axis,
        a,
        b,
        c,
        p0,
        p1,
        p2,
        weight,
        focus1,
        focus2,
    })
}

/// Solve hyperbola parameters `(center, axis, a, b, c)` and exact rational
/// quadratic Bezier control net `(p0, p1, p2, weight)` for all four `Hyperbola`
/// construction modes:
///
/// - `HYPERBOLA_MODE_CENTER` (`0`): `p_a = center`, `p_b = focus`, `p_end = end`.
/// - `HYPERBOLA_MODE_FROM_FOCI` (`1`): `p_a = focus1`, `p_b = focus2`, `p_end = end`.
/// - `HYPERBOLA_MODE_FROM_VERTEX` (`2`): `p_a = vertex`, `p_b = focus`, `p_end = end`.
/// - `HYPERBOLA_MODE_FROM_COEFFICIENT` (`3`): `p_a = center`, `p_b = direction`,
///   `p_end = end`, with explicit positive `coeff_a` (`A`) and `coeff_b` (`B`).
pub fn solve_hyperbola_mode(
    mode: u32,
    p_a: [f64; 3],
    p_b: [f64; 3],
    p_end: [f64; 3],
    coeff_a: f64,
    coeff_b: f64,
) -> Result<HyperbolaModeSolution, HyperbolaModeError> {
    if !is_finite_vec(p_a) || !is_finite_vec(p_b) || !is_finite_vec(p_end) {
        return Err(HyperbolaModeError::InvalidInput);
    }
    match mode {
        HYPERBOLA_MODE_CENTER => {
            let c = dist(p_a, p_b);
            let axis = normalize(sub(p_b, p_a)).ok_or(HyperbolaModeError::Degenerate)?;
            let delta = sub(p_end, p_a);
            let x = dot(delta, axis);
            let side_vec = sub(delta, scale(axis, x));
            let y = norm(side_vec);
            if !y.is_finite() || y <= EPS_LEN {
                return Err(HyperbolaModeError::EndOnAxis);
            }
            if !x.is_finite() || x <= 0.0 {
                return Err(HyperbolaModeError::Degenerate);
            }
            let side = scale(side_vec, 1.0 / y);
            let x2 = x * x;
            let y2 = y * y;
            let c2 = c * c;
            let total = x2 + y2 + c2;
            let diff = x2 + y2 - c2;
            let disc = diff * diff + 4.0 * y2 * c2;
            if !disc.is_finite() || disc <= 0.0 {
                return Err(HyperbolaModeError::Degenerate);
            }
            let a2 = (total - disc.sqrt()) * 0.5;
            let b2 = c2 - a2;
            if !a2.is_finite() || !b2.is_finite() || a2 <= 0.0 || b2 <= 0.0 {
                return Err(HyperbolaModeError::Degenerate);
            }
            build_hyperbola_branch(p_a, axis, side, a2.sqrt(), b2.sqrt(), x, y)
        }
        HYPERBOLA_MODE_FROM_FOCI => {
            let center = scale(add(p_a, p_b), 0.5);
            let chord = sub(p_b, p_a);
            let two_c = norm(chord);
            if !two_c.is_finite() || two_c <= 2.0 * EPS_LEN {
                return Err(HyperbolaModeError::Degenerate);
            }
            let c = two_c * 0.5;
            let axis0 = scale(chord, 1.0 / two_c);
            let delta = sub(p_end, center);
            let x_signed = dot(delta, axis0);
            let side_vec = sub(delta, scale(axis0, x_signed));
            let y = norm(side_vec);
            if !y.is_finite() || y <= EPS_LEN {
                return Err(HyperbolaModeError::EndOnAxis);
            }
            if !x_signed.is_finite() || x_signed.abs() <= EPS_LEN {
                return Err(HyperbolaModeError::Degenerate);
            }
            let (axis, x) = if x_signed > 0.0 {
                (axis0, x_signed)
            } else {
                (scale(axis0, -1.0), -x_signed)
            };
            let side = scale(side_vec, 1.0 / y);
            let d1 = dist(p_end, p_a);
            let d2 = dist(p_end, p_b);
            let a = (d1 - d2).abs() * 0.5;
            let b2 = c * c - a * a;
            if !a.is_finite() || !b2.is_finite() || a <= EPS_LEN || b2 <= 0.0 {
                return Err(HyperbolaModeError::Degenerate);
            }
            build_hyperbola_branch(center, axis, side, a, b2.sqrt(), x, y)
        }
        HYPERBOLA_MODE_FROM_VERTEX => {
            let fv = sub(p_b, p_a);
            let p = norm(fv);
            if !p.is_finite() || p <= EPS_LEN {
                return Err(HyperbolaModeError::Degenerate);
            }
            let axis = scale(fv, 1.0 / p);
            let delta = sub(p_end, p_a);
            let xi = dot(delta, axis);
            let side_vec = sub(delta, scale(axis, xi));
            let y = norm(side_vec);
            if !y.is_finite() || y <= EPS_LEN {
                return Err(HyperbolaModeError::EndOnAxis);
            }
            if !xi.is_finite() || xi <= EPS_LEN {
                return Err(HyperbolaModeError::Degenerate);
            }
            let side = scale(side_vec, 1.0 / y);
            let y2 = y * y;
            let denom = y2 - 4.0 * p * xi;
            if !denom.is_finite() || denom <= EPS_LEN * y2.max(1.0) {
                return Err(HyperbolaModeError::Degenerate);
            }
            let d_f = (xi - p).dhypot(y);
            let a = p * xi * (d_f + p + xi) / denom;
            let b2 = p * (2.0 * a + p);
            if !a.is_finite() || !b2.is_finite() || a <= EPS_LEN || b2 <= 0.0 {
                return Err(HyperbolaModeError::Degenerate);
            }
            let center = sub(p_a, scale(axis, a));
            let x = a + xi;
            build_hyperbola_branch(center, axis, side, a, b2.sqrt(), x, y)
        }
        HYPERBOLA_MODE_FROM_COEFFICIENT => {
            if !coeff_a.is_finite()
                || !coeff_b.is_finite()
                || coeff_a <= EPS_LEN
                || coeff_b <= EPS_LEN
            {
                return Err(HyperbolaModeError::InvalidInput);
            }
            let axis = normalize(sub(p_b, p_a)).ok_or(HyperbolaModeError::Degenerate)?;
            let delta = sub(p_end, p_a);
            let x_pick = dot(delta, axis);
            let side_vec = sub(delta, scale(axis, x_pick));
            let y_pick = norm(side_vec);
            if !y_pick.is_finite() || y_pick <= EPS_LEN {
                return Err(HyperbolaModeError::EndOnAxis);
            }
            if !x_pick.is_finite() || x_pick <= 0.0 {
                return Err(HyperbolaModeError::Degenerate);
            }
            let side = scale(side_vec, 1.0 / y_pick);
            let (x, y) = if x_pick > coeff_a * (1.0 + EPS_LEN) {
                let ratio = x_pick / coeff_a;
                (x_pick, coeff_b * (ratio * ratio - 1.0).sqrt())
            } else {
                let ratio = y_pick / coeff_b;
                (coeff_a * (1.0 + ratio * ratio).sqrt(), y_pick)
            };
            build_hyperbola_branch(p_a, axis, side, coeff_a, coeff_b, x, y)
        }
        _ => Err(HyperbolaModeError::InvalidInput),
    }
}

/// Solve a `Hyperbola` construction mode across the C ABI into caller-owned
/// disjoint output buffers.
///
/// Returns:
/// - `0`: success; writes:
///   - `out_control_points[0..9]`: `P0, P1, P2`
///   - `out_scalars[0..4]`: `a, b, c, weight`
///   - `out_frame[0..12]`: `center(3), axis(3), focus1(3), focus2(3)`
/// - `-1`: invalid input, unknown mode, null/misaligned/overlapping buffers,
///   non-finite coordinates, or non-positive coefficients in `FromCoefficient`.
/// - `-5`: end point lies on the hyperbola transverse axis.
/// - `-6`: degenerate geometry (coincident foci/points, non-hyperbolic pick).
///
/// # Safety
/// - `p_a`, `p_b`, and `p_end` must each reference 3 initialized `f64` values.
/// - `out_control_points` must reference 9 writable `f64` slots, `out_scalars`
///   4 writable `f64` slots, and `out_frame` 12 writable `f64` slots.
/// - All output buffers must be disjoint from all input buffers and from each
///   other.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_hyperbola_solve_v1(
    mode: u32,
    p_a: *const f64,
    p_b: *const f64,
    p_end: *const f64,
    coeff_a: f64,
    coeff_b: f64,
    out_control_points: *mut f64,
    out_scalars: *mut f64,
    out_frame: *mut f64,
) -> i32 {
    if out_control_points.is_null()
        || !raw_span_is_valid(out_control_points.cast_const(), 9)
        || out_scalars.is_null()
        || !raw_span_is_valid(out_scalars.cast_const(), 4)
        || out_frame.is_null()
        || !raw_span_is_valid(out_frame.cast_const(), 12)
    {
        return ERR_INVALID;
    }
    if p_a.is_null() || p_b.is_null() || p_end.is_null() {
        return ERR_INVALID;
    }

    let inputs: [(*const f64, usize); 3] = [(p_a, 3), (p_b, 3), (p_end, 3)];
    let outputs: [(*const f64, usize); 3] = [
        (out_control_points.cast_const(), 9),
        (out_scalars.cast_const(), 4),
        (out_frame.cast_const(), 12),
    ];

    for &(in_ptr, in_len) in &inputs {
        for &(out_ptr, out_len) in &outputs {
            if ranges_overlap(in_ptr, in_len, out_ptr, out_len) {
                return ERR_INVALID;
            }
        }
    }
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            if ranges_overlap(outputs[i].0, outputs[i].1, outputs[j].0, outputs[j].1) {
                return ERR_INVALID;
            }
        }
    }

    let Some(pa_s) = (unsafe { checked_slice(p_a, 3) }) else {
        return ERR_INVALID;
    };
    let Some(pb_s) = (unsafe { checked_slice(p_b, 3) }) else {
        return ERR_INVALID;
    };
    let Some(pe_s) = (unsafe { checked_slice(p_end, 3) }) else {
        return ERR_INVALID;
    };

    let sol = match solve_hyperbola_mode(
        mode,
        [pa_s[0], pa_s[1], pa_s[2]],
        [pb_s[0], pb_s[1], pb_s[2]],
        [pe_s[0], pe_s[1], pe_s[2]],
        coeff_a,
        coeff_b,
    ) {
        Ok(s) => s,
        Err(err) => return err.code(),
    };

    let flat_pts: [f64; 9] = [
        sol.p0[0], sol.p0[1], sol.p0[2], sol.p1[0], sol.p1[1], sol.p1[2], sol.p2[0], sol.p2[1],
        sol.p2[2],
    ];
    let scalars: [f64; 4] = [sol.a, sol.b, sol.c, sol.weight];
    let frame: [f64; 12] = [
        sol.center[0],
        sol.center[1],
        sol.center[2],
        sol.axis[0],
        sol.axis[1],
        sol.axis[2],
        sol.focus1[0],
        sol.focus1[1],
        sol.focus1[2],
        sol.focus2[0],
        sol.focus2[1],
        sol.focus2[2],
    ];
    unsafe {
        ptr::copy_nonoverlapping(flat_pts.as_ptr(), out_control_points, 9);
        ptr::copy_nonoverlapping(scalars.as_ptr(), out_scalars, 4);
        ptr::copy_nonoverlapping(frame.as_ptr(), out_frame, 12);
    }
    OK
}
/// Exact rational-quadratic control net and derived analytic metadata for
/// `Conic`, `Parabola`, `Parabola3Pt`, and `Hyperbola`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConicNetSolution {
    /// Homogeneous control points `[x0*w0, y0*w0, z0*w0, w0, x1*w1, y1*w1, z1*w1, w1, x2*w2, y2*w2, z2*w2, w2]`.
    pub homogeneous: [f64; CONIC_NET_HOMOGENEOUS_LEN],
    /// Clamped quadratic Bezier knot vector `[0.0, 0.0, 1.0, 1.0]`.
    pub knots: [f64; CONIC_NET_KNOTS_LEN],
    /// Derived values `[vertex.x, vertex.y, vertex.z, focus.x, focus.y, focus.z, rho, a, b]`.
    pub meta: [f64; CONIC_NET_META_LEN],
    /// `true` for rational conics/hyperbolas; `false` for polynomial parabolas.
    pub is_rational: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConicNetError {
    InvalidInput,
    InvalidThroughPoint,
    HyperbolaEndOnAxis,
    CoincidentEnds,
}

impl ConicNetError {
    pub const fn code(self) -> i32 {
        match self {
            Self::InvalidInput => ERR_INVALID,
            Self::InvalidThroughPoint => ERR_INVALID_THROUGH_POINT,
            Self::HyperbolaEndOnAxis => ERR_HYPERBOLA_END_ON_AXIS,
            Self::CoincidentEnds => ERR_COINCIDENT_ENDS,
        }
    }
}

#[inline]
fn homogeneous_quadratic(p0: [f64; 3], p1: [f64; 3], p2: [f64; 3], w1: f64) -> [f64; 12] {
    [
        p0[0],
        p0[1],
        p0[2],
        1.0,
        p1[0] * w1,
        p1[1] * w1,
        p1[2] * w1,
        w1,
        p2[0],
        p2[1],
        p2[2],
        1.0,
    ]
}

#[inline]
fn all_finite(slice: &[f64]) -> bool {
    slice.iter().all(|v| v.is_finite())
}

/// Solve the rational conic `rho` and control net whose segment passes through `point`.
pub fn conic_rho_from_point(
    start: [f64; 3],
    end: [f64; 3],
    apex: [f64; 3],
    point: [f64; 3],
) -> Result<ConicNetSolution, ConicNetError> {
    if !is_finite_vec(start) || !is_finite_vec(end) || !is_finite_vec(apex) || !is_finite_vec(point)
    {
        return Err(ConicNetError::InvalidInput);
    }
    let v0 = sub(apex, start);
    let v1 = sub(end, start);
    let v2 = sub(point, start);
    let d00 = dot(v0, v0);
    let d01 = dot(v0, v1);
    let d11 = dot(v1, v1);
    let d20 = dot(v2, v0);
    let d21 = dot(v2, v1);
    let denominator = d00 * d11 - d01 * d01;
    let scale = (d00 * d11).max(1.0);
    if !denominator.is_finite() || denominator.abs() <= EPS_BARY_DET * scale {
        return Err(ConicNetError::InvalidThroughPoint);
    }
    let lb = (d11 * d20 - d01 * d21) / denominator;
    let lc = (d00 * d21 - d01 * d20) / denominator;
    let la = 1.0 - lb - lc;
    if !la.is_finite() || !lb.is_finite() || !lc.is_finite() {
        return Err(ConicNetError::InvalidThroughPoint);
    }
    let reconstructed = [
        la * start[0] + lb * apex[0] + lc * end[0],
        la * start[1] + lb * apex[1] + lc * end[1],
        la * start[2] + lb * apex[2] + lc * end[2],
    ];
    let plane_scale = 1.0_f64.max(dist(start, apex)).max(dist(start, end));
    if !is_finite_vec(reconstructed) || dist(reconstructed, point) > EPS_PLANE_TOL * plane_scale {
        return Err(ConicNetError::InvalidThroughPoint);
    }
    if la <= 0.0 || lb <= 0.0 || lc <= 0.0 {
        return Err(ConicNetError::InvalidThroughPoint);
    }
    let weight = lb / (2.0 * (la * lc).sqrt());
    let rho = weight / (1.0 + weight);
    if !(weight.is_finite() && weight > 0.0 && rho.is_finite() && rho > 0.0 && rho < 1.0) {
        return Err(ConicNetError::InvalidThroughPoint);
    }
    let homogeneous = homogeneous_quadratic(start, apex, end, weight);
    if !all_finite(&homogeneous) {
        return Err(ConicNetError::InvalidInput);
    }
    Ok(ConicNetSolution {
        homogeneous,
        knots: [0.0, 0.0, 1.0, 1.0],
        meta: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, rho, 0.0, 0.0],
        is_rational: true,
    })
}

/// Build one exact rational quadratic conic control net from `start`, `end`, `apex`, and `rho`.
pub fn conic_from_rho(
    start: [f64; 3],
    end: [f64; 3],
    apex: [f64; 3],
    rho: f64,
) -> Result<ConicNetSolution, ConicNetError> {
    if !(is_finite_vec(start)
        && is_finite_vec(end)
        && is_finite_vec(apex)
        && rho.is_finite()
        && rho > 0.0
        && rho < 1.0)
    {
        return Err(ConicNetError::InvalidInput);
    }
    if dist(start, end) <= EPS_LEN {
        return Err(ConicNetError::CoincidentEnds);
    }
    let weight = rho / (1.0 - rho);
    if !weight.is_finite() || weight <= 0.0 {
        return Err(ConicNetError::InvalidInput);
    }
    let homogeneous = homogeneous_quadratic(start, apex, end, weight);
    if !all_finite(&homogeneous) {
        return Err(ConicNetError::InvalidInput);
    }
    Ok(ConicNetSolution {
        homogeneous,
        knots: [0.0, 0.0, 1.0, 1.0],
        meta: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, rho, 0.0, 0.0],
        is_rational: true,
    })
}

/// The control net of an already solved conic with weights `(1, weight, 1)`, reflected
/// through `centre` when there is one.
pub fn conic_from_weight(
    start: [f64; 3],
    end: [f64; 3],
    apex: [f64; 3],
    weight: f64,
    centre: Option<[f64; 3]>,
) -> Result<ConicNetSolution, ConicNetError> {
    if !(weight.is_finite() && weight > 0.0) {
        return Err(ConicNetError::InvalidInput);
    }
    let place = |p: [f64; 3]| centre.map_or(p, |c| [0, 1, 2].map(|i| 2.0 * c[i] - p[i]));
    let homogeneous = homogeneous_quadratic(place(start), place(apex), place(end), weight);
    if !all_finite(&homogeneous) {
        return Err(ConicNetError::InvalidInput);
    }
    let rho = weight / (1.0 + weight);
    Ok(ConicNetSolution {
        homogeneous,
        knots: [0.0, 0.0, 1.0, 1.0],
        meta: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, rho, 0.0, 0.0],
        is_rational: true,
    })
}

/// Exact finite polynomial quadratic parabola control net from vertex, focus, and one end.
pub fn parabola_from_vertex_net(
    vertex: [f64; 3],
    focus: [f64; 3],
    end: [f64; 3],
    half: bool,
) -> Result<ConicNetSolution, ConicNetError> {
    if !is_finite_vec(vertex) || !is_finite_vec(focus) || !is_finite_vec(end) {
        return Err(ConicNetError::InvalidInput);
    }
    let axis = normalize(sub(focus, vertex)).ok_or(ConicNetError::InvalidInput)?;
    let a = dist(vertex, focus);
    let delta = sub(end, vertex);
    let mut axial = dot(delta, axis);
    let side_vector = sub(delta, scale(axis, axial));
    let side = normalize(side_vector).ok_or(ConicNetError::InvalidInput)?;
    let transverse = dot(delta, side);
    if !axial.is_finite() || !transverse.is_finite() || axial <= 0.0 || transverse.abs() <= EPS_LEN
    {
        return Err(ConicNetError::InvalidInput);
    }
    let expected = transverse * transverse / (4.0 * a);
    let mut end_pt = end;
    if (axial - expected).abs() > 1e-7 * 1.0_f64.max(axial).max(expected) {
        axial = expected;
        end_pt = [
            vertex[0] + axial * axis[0] + transverse * side[0],
            vertex[1] + axial * axis[1] + transverse * side[1],
            vertex[2] + axial * axis[2] + transverse * side[2],
        ];
    }
    let u = transverse / (2.0 * a);
    let (p0, p1, p2) = if half {
        let control = [
            vertex[0] + a * u * side[0],
            vertex[1] + a * u * side[1],
            vertex[2] + a * u * side[2],
        ];
        (vertex, control, end_pt)
    } else {
        let other = [
            vertex[0] + axial * axis[0] - transverse * side[0],
            vertex[1] + axial * axis[1] - transverse * side[1],
            vertex[2] + axial * axis[2] - transverse * side[2],
        ];
        let middle = [
            vertex[0] - axial * axis[0],
            vertex[1] - axial * axis[1],
            vertex[2] - axial * axis[2],
        ];
        (other, middle, end_pt)
    };
    let homogeneous = homogeneous_quadratic(p0, p1, p2, 1.0);
    let meta = [
        vertex[0], vertex[1], vertex[2], focus[0], focus[1], focus[2], 0.5, 0.0, 0.0,
    ];
    if !all_finite(&homogeneous) || !all_finite(&meta) {
        return Err(ConicNetError::InvalidInput);
    }
    Ok(ConicNetSolution {
        homogeneous,
        knots: [0.0, 0.0, 1.0, 1.0],
        meta,
        is_rational: false,
    })
}

/// Exact finite polynomial quadratic parabola control net from focus, opening direction, and end.
pub fn parabola_from_focus_net(
    focus: [f64; 3],
    direction: [f64; 3],
    end: [f64; 3],
    half: bool,
) -> Result<ConicNetSolution, ConicNetError> {
    if !is_finite_vec(focus) || !is_finite_vec(direction) || !is_finite_vec(end) {
        return Err(ConicNetError::InvalidInput);
    }
    let axis = normalize(sub(direction, focus)).ok_or(ConicNetError::InvalidInput)?;
    let delta = sub(end, focus);
    let x = dot(delta, axis);
    let transverse_vector = sub(delta, scale(axis, x));
    let y = norm(transverse_vector);
    if !y.is_finite() || y <= EPS_LEN {
        return Err(ConicNetError::InvalidInput);
    }
    let a = (-x + (x * x + y * y).sqrt()) / 2.0;
    if !a.is_finite() || a <= EPS_LEN {
        return Err(ConicNetError::InvalidInput);
    }
    let vertex = [
        focus[0] - a * axis[0],
        focus[1] - a * axis[1],
        focus[2] - a * axis[2],
    ];
    let axial = y * y / (4.0 * a);
    let projected_end = [
        vertex[0] + axial * axis[0] + transverse_vector[0],
        vertex[1] + axial * axis[1] + transverse_vector[1],
        vertex[2] + axial * axis[2] + transverse_vector[2],
    ];
    parabola_from_vertex_net(vertex, focus, projected_end, half)
}

/// Exact symmetric polynomial quadratic parabola control net through two endpoints and a vertex.
pub fn parabola_from_three_net(
    start: [f64; 3],
    end: [f64; 3],
    vertex: [f64; 3],
) -> Result<ConicNetSolution, ConicNetError> {
    if !is_finite_vec(start) || !is_finite_vec(end) || !is_finite_vec(vertex) {
        return Err(ConicNetError::InvalidInput);
    }
    let midpoint = [
        (start[0] + end[0]) * 0.5,
        (start[1] + end[1]) * 0.5,
        (start[2] + end[2]) * 0.5,
    ];
    let axis_vector = sub(midpoint, vertex);
    let axis = normalize(axis_vector).ok_or(ConicNetError::InvalidInput)?;
    let axial = dot(axis_vector, axis);
    let half_chord = sub(end, midpoint);
    let transverse = norm(half_chord);
    if !transverse.is_finite() || !axial.is_finite() || transverse <= EPS_LEN || axial <= EPS_LEN {
        return Err(ConicNetError::InvalidInput);
    }
    if dot(half_chord, axis).abs() > EPS_PLANE_TOL * 1.0_f64.max(transverse) {
        return Err(ConicNetError::InvalidInput);
    }
    let a = transverse * transverse / (4.0 * axial);
    let focus = [
        vertex[0] + a * axis[0],
        vertex[1] + a * axis[1],
        vertex[2] + a * axis[2],
    ];
    let mut sol = parabola_from_vertex_net(vertex, focus, end, false)?;
    let p0 = [sol.homogeneous[0], sol.homogeneous[1], sol.homogeneous[2]];
    if dist(p0, start) > EPS_PLANE_TOL {
        for i in 0..4 {
            sol.homogeneous.swap(i, 8 + i);
        }
    }
    Ok(sol)
}

/// Exact polynomial quadratic parabola control net through `start`, `through`, and `end`
/// whose axis is parallel to `end -> direction`.
pub fn parabola_through_direction_net(
    start: [f64; 3],
    through: [f64; 3],
    end: [f64; 3],
    direction: [f64; 3],
) -> Result<ConicNetSolution, ConicNetError> {
    if !is_finite_vec(start)
        || !is_finite_vec(through)
        || !is_finite_vec(end)
        || !is_finite_vec(direction)
    {
        return Err(ConicNetError::InvalidInput);
    }
    let p0 = start;
    let p1 = through;
    let p2 = end;
    let d = sub(p2, p0);
    let w = sub(p1, p0);
    let normal = cross(d, w);
    let nn = dot(normal, normal);
    if !nn.is_finite() || nn <= 1e-24 * 1.0_f64.max(dot(d, d) * dot(w, w)) {
        return Err(ConicNetError::InvalidInput);
    }
    let u_raw = sub(direction, p2);
    let proj = dot(u_raw, normal) / nn;
    let u_proj = sub(u_raw, scale(normal, proj));
    let u = normalize(u_proj).ok_or(ConicNetError::InvalidInput)?;
    let e1 = normalize(d).ok_or(ConicNetError::InvalidInput)?;
    let e2 = normalize(cross(normal, d)).ok_or(ConicNetError::InvalidInput)?;
    let a11 = dot(d, e1);
    let a12 = -dot(u, e1);
    let a21 = dot(d, e2);
    let a22 = -dot(u, e2);
    let r1 = dot(w, e1);
    let r2 = dot(w, e2);
    let det = a11 * a22 - a12 * a21;
    if !det.is_finite() || det.abs() <= EPS_LEN * dot(d, d).sqrt() {
        return Err(ConicNetError::InvalidInput);
    }
    let t = (r1 * a22 - a12 * r2) / det;
    let k = (a11 * r2 - a21 * r1) / det;
    if !(t.is_finite() && k.is_finite() && t > 0.0 && t < 1.0 && k.abs() > EPS_LEN) {
        return Err(ConicNetError::InvalidInput);
    }
    let s = k / (t * (1.0 - t));
    let m = [
        (p0[0] + p2[0]) / 2.0,
        (p0[1] + p2[1]) / 2.0,
        (p0[2] + p2[2]) / 2.0,
    ];
    let c = [
        m[0] - 0.5 * s * u[0],
        m[1] - 0.5 * s * u[1],
        m[2] - 0.5 * s * u[2],
    ];
    let a_vec = [
        p0[0] - 2.0 * c[0] + p2[0],
        p0[1] - 2.0 * c[1] + p2[1],
        p0[2] - 2.0 * c[2] + p2[2],
    ];
    let aa = dot(a_vec, a_vec);
    if !aa.is_finite() || aa <= 0.0 {
        return Err(ConicNetError::InvalidInput);
    }
    let tv = -dot(sub(c, p0), a_vec) / aa;
    let om = 1.0 - tv;
    let vertex = [
        om * om * p0[0] + 2.0 * tv * om * c[0] + tv * tv * p2[0],
        om * om * p0[1] + 2.0 * tv * om * c[1] + tv * tv * p2[1],
        om * om * p0[2] + 2.0 * tv * om * c[2] + tv * tv * p2[2],
    ];
    let half_velocity = [
        c[0] - p0[0] + tv * a_vec[0],
        c[1] - p0[1] + tv * a_vec[1],
        c[2] - p0[2] + tv * a_vec[2],
    ];
    let speed2 = 4.0 * dot(half_velocity, half_velocity);
    let focal = speed2 / (4.0 * aa.sqrt());
    let ua = normalize(a_vec).ok_or(ConicNetError::InvalidInput)?;
    let focus = [
        vertex[0] + focal * ua[0],
        vertex[1] + focal * ua[1],
        vertex[2] + focal * ua[2],
    ];
    let homogeneous = homogeneous_quadratic(p0, c, p2, 1.0);
    let meta = [
        vertex[0], vertex[1], vertex[2], focus[0], focus[1], focus[2], 0.5, 0.0, 0.0,
    ];
    if !all_finite(&homogeneous) || !all_finite(&meta) {
        return Err(ConicNetError::InvalidInput);
    }
    Ok(ConicNetSolution {
        homogeneous,
        knots: [0.0, 0.0, 1.0, 1.0],
        meta,
        is_rational: false,
    })
}

/// Exact rational-quadratic hyperbola branch control net, symmetric about the transverse axis.
pub fn hyperbola_from_center_net(
    center: [f64; 3],
    focus: [f64; 3],
    end: [f64; 3],
) -> Result<ConicNetSolution, ConicNetError> {
    if !is_finite_vec(center) || !is_finite_vec(focus) || !is_finite_vec(end) {
        return Err(ConicNetError::InvalidInput);
    }
    let axis = normalize(sub(focus, center)).ok_or(ConicNetError::InvalidInput)?;
    let c = dist(center, focus);
    let delta = sub(end, center);
    let x = dot(delta, axis);
    let side_vector = sub(delta, scale(axis, x));
    let y = norm(side_vector);
    if !y.is_finite() || y <= EPS_LEN {
        return Err(ConicNetError::HyperbolaEndOnAxis);
    }
    if x <= 0.0 {
        return Err(ConicNetError::InvalidInput);
    }
    let total = x * x + y * y + c * c;
    let discriminant = total * total - 4.0 * x * x * c * c;
    if !discriminant.is_finite() || discriminant <= 0.0 {
        return Err(ConicNetError::InvalidInput);
    }
    let a2 = (total - discriminant.sqrt()) / 2.0;
    let b2 = c * c - a2;
    if !a2.is_finite() || !b2.is_finite() || a2 <= 0.0 || b2 <= 0.0 {
        return Err(ConicNetError::InvalidInput);
    }
    let a = a2.sqrt();
    let b = b2.sqrt();
    if x <= a * (1.0 + EPS_LEN) {
        return Err(ConicNetError::InvalidInput);
    }
    let mirrored = [
        end[0] - 2.0 * side_vector[0],
        end[1] - 2.0 * side_vector[1],
        end[2] - 2.0 * side_vector[2],
    ];
    let apex_scale = a2 / x;
    let apex = [
        center[0] + apex_scale * axis[0],
        center[1] + apex_scale * axis[1],
        center[2] + apex_scale * axis[2],
    ];
    let weight = x / a;
    if !weight.is_finite() || weight <= 1.0 {
        return Err(ConicNetError::InvalidInput);
    }
    let vertex = [
        center[0] + a * axis[0],
        center[1] + a * axis[1],
        center[2] + a * axis[2],
    ];
    let rho = weight / (1.0 + weight);
    let homogeneous = homogeneous_quadratic(mirrored, apex, end, weight);
    let meta = [
        vertex[0], vertex[1], vertex[2], focus[0], focus[1], focus[2], rho, a, b,
    ];
    if !all_finite(&homogeneous) || !all_finite(&meta) {
        return Err(ConicNetError::InvalidInput);
    }
    Ok(ConicNetSolution {
        homogeneous,
        knots: [0.0, 0.0, 1.0, 1.0],
        meta,
        is_rational: true,
    })
}

/// Compute an exact rational-quadratic control net and derived analytic metadata
/// for `Conic`, `Parabola`, `Parabola3Pt`, or `Hyperbola` across the C ABI.
///
/// Returns:
/// - `0` (`OK`): success; writes 12 `f64` homogeneous control points (`x*w, y*w, z*w, w`
///   for 3 points) to `out_homogeneous`, 4 `f64` knots (`0, 0, 1, 1`) to `out_knots`,
///   9 `f64` metadata values (`vertex[3], focus[3], rho, a, b`) to `out_meta`, and
///   `0` or `1` to `out_is_rational`.
/// - `-1` (`ERR_INVALID`): null/misaligned/overlapping buffers, invalid kind or flags,
///   non-finite inputs, or degenerate geometry.
/// - `-4` (`ERR_INVALID_THROUGH_POINT`): through-point not in conic plane or outside triangle.
/// - `-5` (`ERR_HYPERBOLA_END_ON_AXIS`): hyperbola end lies on the center-focus axis.
/// - `-7` (`ERR_SHORT`): one or more output buffer capacities are smaller than required
///   (`12`, `4`, `9`); no output buffer is modified.
///
/// # Safety
/// - `p0`, `p1`, and `p2` must each reference 3 initialized `f64` values.
/// - For `CONIC_KIND_RHO_FROM_POINT` (`1`) and `CONIC_KIND_PARABOLA_THROUGH_DIR` (`5`),
///   `p3` must reference 3 initialized `f64` values; otherwise `p3` may be null. For
///   `CONIC_KIND_WEIGHTED` (`7`) a non-null `p3` is the centre to reflect through.
/// - `out_homogeneous`, `out_knots`, `out_meta`, and `out_is_rational` must be valid,
///   aligned, non-null, mutually disjoint, and disjoint from all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_conic_net_v1(
    kind: u32,
    flags: u32,
    p0: *const f64,
    p1: *const f64,
    p2: *const f64,
    p3: *const f64,
    scalar_in: f64,
    out_homogeneous: *mut f64,
    out_homogeneous_cap: usize,
    out_knots: *mut f64,
    out_knots_cap: usize,
    out_meta: *mut f64,
    out_meta_cap: usize,
    out_is_rational: *mut u32,
) -> i32 {
    if out_homogeneous.is_null()
        || !raw_span_is_valid(out_homogeneous.cast_const(), out_homogeneous_cap)
        || out_knots.is_null()
        || !raw_span_is_valid(out_knots.cast_const(), out_knots_cap)
        || out_meta.is_null()
        || !raw_span_is_valid(out_meta.cast_const(), out_meta_cap)
        || out_is_rational.is_null()
        || !raw_span_is_valid(out_is_rational.cast_const(), 1)
    {
        return ERR_INVALID;
    }

    if p0.is_null()
        || !raw_span_is_valid(p0, 3)
        || p1.is_null()
        || !raw_span_is_valid(p1, 3)
        || p2.is_null()
        || !raw_span_is_valid(p2, 3)
    {
        return ERR_INVALID;
    }

    let needs_p3 = kind == CONIC_KIND_RHO_FROM_POINT || kind == CONIC_KIND_PARABOLA_THROUGH_DIR;
    let p3_len = if needs_p3 {
        if p3.is_null() || !raw_span_is_valid(p3, 3) {
            return ERR_INVALID;
        }
        3
    } else if !p3.is_null() {
        if !raw_span_is_valid(p3, 3) {
            return ERR_INVALID;
        }
        3
    } else {
        0
    };

    let inputs: [(*const f64, usize); 4] = [(p0, 3), (p1, 3), (p2, 3), (p3, p3_len)];
    let f64_outputs: [(*const f64, usize); 3] = [
        (out_homogeneous.cast_const(), out_homogeneous_cap),
        (out_knots.cast_const(), out_knots_cap),
        (out_meta.cast_const(), out_meta_cap),
    ];

    // Check all pairwise input-vs-output and output-vs-output overlaps before any read or write.
    for &(in_ptr, in_len) in &inputs {
        for &(out_ptr, out_len) in &f64_outputs {
            if ranges_overlap(in_ptr, in_len, out_ptr, out_len) {
                return ERR_INVALID;
            }
        }
        if ranges_overlap(in_ptr, in_len, out_is_rational.cast_const(), 1) {
            return ERR_INVALID;
        }
    }
    for i in 0..f64_outputs.len() {
        if ranges_overlap(
            f64_outputs[i].0,
            f64_outputs[i].1,
            out_is_rational.cast_const(),
            1,
        ) {
            return ERR_INVALID;
        }
        for j in (i + 1)..f64_outputs.len() {
            if ranges_overlap(
                f64_outputs[i].0,
                f64_outputs[i].1,
                f64_outputs[j].0,
                f64_outputs[j].1,
            ) {
                return ERR_INVALID;
            }
        }
    }

    if out_homogeneous_cap < CONIC_NET_HOMOGENEOUS_LEN
        || out_knots_cap < CONIC_NET_KNOTS_LEN
        || out_meta_cap < CONIC_NET_META_LEN
    {
        return ERR_SHORT;
    }

    let allows_half = kind == CONIC_KIND_PARABOLA_VERTEX || kind == CONIC_KIND_PARABOLA_FOCUS;
    if (allows_half && (flags & !CONIC_FLAG_HALF) != 0) || (!allows_half && flags != 0) {
        return ERR_INVALID;
    }
    let half = (flags & CONIC_FLAG_HALF) != 0;

    let Some(s0) = (unsafe { checked_slice(p0, 3) }) else {
        return ERR_INVALID;
    };
    let Some(s1) = (unsafe { checked_slice(p1, 3) }) else {
        return ERR_INVALID;
    };
    let Some(s2) = (unsafe { checked_slice(p2, 3) }) else {
        return ERR_INVALID;
    };
    let v0 = [s0[0], s0[1], s0[2]];
    let v1 = [s1[0], s1[1], s1[2]];
    let v2 = [s2[0], s2[1], s2[2]];

    let sol = match kind {
        CONIC_KIND_CONIC => conic_from_rho(v0, v1, v2, scalar_in),
        CONIC_KIND_RHO_FROM_POINT => {
            let Some(s3) = (unsafe { checked_slice(p3, 3) }) else {
                return ERR_INVALID;
            };
            conic_rho_from_point(v0, v1, v2, [s3[0], s3[1], s3[2]])
        }
        CONIC_KIND_PARABOLA_VERTEX => parabola_from_vertex_net(v0, v1, v2, half),
        CONIC_KIND_PARABOLA_FOCUS => parabola_from_focus_net(v0, v1, v2, half),
        CONIC_KIND_PARABOLA_THREE => parabola_from_three_net(v0, v1, v2),
        CONIC_KIND_PARABOLA_THROUGH_DIR => {
            let Some(s3) = (unsafe { checked_slice(p3, 3) }) else {
                return ERR_INVALID;
            };
            parabola_through_direction_net(v0, v1, v2, [s3[0], s3[1], s3[2]])
        }
        CONIC_KIND_HYPERBOLA_CENTER => hyperbola_from_center_net(v0, v1, v2),
        CONIC_KIND_WEIGHTED => {
            let centre = if p3.is_null() {
                None
            } else {
                let Some(s3) = (unsafe { checked_slice(p3, 3) }) else {
                    return ERR_INVALID;
                };
                Some([s3[0], s3[1], s3[2]])
            };
            conic_from_weight(v0, v1, v2, scalar_in, centre)
        }
        _ => Err(ConicNetError::InvalidInput),
    };

    let sol = match sol {
        Ok(s) => s,
        Err(err) => return err.code(),
    };

    unsafe {
        ptr::copy_nonoverlapping(
            sol.homogeneous.as_ptr(),
            out_homogeneous,
            CONIC_NET_HOMOGENEOUS_LEN,
        );
        ptr::copy_nonoverlapping(sol.knots.as_ptr(), out_knots, CONIC_NET_KNOTS_LEN);
        ptr::copy_nonoverlapping(sol.meta.as_ptr(), out_meta, CONIC_NET_META_LEN);
        ptr::write(out_is_rational, u32::from(sol.is_rational));
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn tangent_start_with_rho_is_exact_and_parallel() {
        let sol = solve_conic_mode(
            CONSTRAINT_TANGENT,
            END_START,
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [2.0, 2.0, 0.0],
            [2.0, 1.0, 0.0],
            SHAPE_RHO,
            0.5,
            None,
        )
        .expect("tangent start conic should solve");

        assert!(dist(sol.p0, [0.0, 0.0, 0.0]) < 1e-12);
        assert!(dist(sol.p1, [2.0, 0.0, 0.0]) < 1e-12);
        assert!(dist(sol.p2, [2.0, 2.0, 0.0]) < 1e-12);
        assert!((sol.weights[0] - 1.0).abs() < 1e-15);
        assert!((sol.weights[1] - 1.0).abs() < 1e-15);
        assert!((sol.weights[2] - 1.0).abs() < 1e-15);
        assert!((sol.rho - 0.5).abs() < 1e-15);

        let start_tan = normalize(sub(sol.p1, sol.p0)).unwrap();
        let angle_sin = norm(cross(start_tan, [1.0, 0.0, 0.0]));
        assert!(angle_sin < 1e-12);
    }

    #[test]
    fn perpendicular_start_with_through_point_is_exact() {
        // Curve tangent along +X in World Top (N = +Z) => perpendicular direction along +/-Y.
        // Start at (0, 0, 0), end at (2, 2, 0), apex guide at (1, 2, 0) => apex at (0, 2, 0).
        // Through point (0.5, 1.5, 0) lies strictly inside triangle (0,0)-(0,2)-(2,2).
        let tp = [0.5, 1.5, 0.0];
        let sol = solve_conic_mode(
            CONSTRAINT_PERPENDICULAR,
            END_START,
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [2.0, 2.0, 0.0],
            [1.0, 2.0, 0.0],
            SHAPE_THROUGH_POINT,
            0.0,
            Some(tp),
        )
        .expect("perpendicular start conic with through point should solve");

        assert!(dist(sol.p1, [0.0, 2.0, 0.0]) < 1e-12);
        let start_tan = normalize(sub(sol.p1, sol.p0)).unwrap();
        assert!(dot(start_tan, [1.0, 0.0, 0.0]).abs() < 1e-12);

        // Verify exact rational curve passes through `tp` at t = 0.5 (symmetric here).
        let mid = eval_conic(&sol, 0.5);
        assert!(dist(mid, tp) < 1e-12);
    }

    #[test]
    fn tangent_and_perpendicular_end_constraints_preserve_endpoint_order() {
        let sol_tan = solve_conic_mode(
            CONSTRAINT_TANGENT,
            END_END,
            [2.0, 2.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            SHAPE_RHO,
            0.25,
            None,
        )
        .expect("tangent end conic should solve");
        assert!(dist(sol_tan.p0, [0.0, 0.0, 0.0]) < 1e-12);
        assert!(dist(sol_tan.p1, [2.0, 0.0, 0.0]) < 1e-12);
        assert!(dist(sol_tan.p2, [2.0, 2.0, 0.0]) < 1e-12);
        assert!((sol_tan.weights[1] - (1.0 / 3.0)).abs() < 1e-12);
        let end_tan = normalize(sub(sol_tan.p2, sol_tan.p1)).unwrap();
        assert!(norm(cross(end_tan, [0.0, 1.0, 0.0])) < 1e-12);

        let sol_perp = solve_conic_mode(
            CONSTRAINT_PERPENDICULAR,
            END_END,
            [2.0, 2.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            SHAPE_RHO,
            0.75,
            None,
        )
        .expect("perpendicular end conic should solve");
        assert!(dist(sol_perp.p1, [2.0, 0.0, 0.0]) < 1e-12);
        assert!((sol_perp.weights[1] - 3.0).abs() < 1e-12);
        let end_tan_perp = normalize(sub(sol_perp.p2, sol_perp.p1)).unwrap();
        assert!(dot(end_tan_perp, [1.0, 0.0, 0.0]).abs() < 1e-12);
    }

    #[test]
    fn perpendicular_falls_back_when_curve_tangent_parallel_to_cplane_normal() {
        // Curve tangent along +Z, plane_normal also +Z => fallback projects chord (2, 0, 2)
        // orthogonal to +Z, giving perpendicular start direction +X.
        let sol = solve_conic_mode(
            CONSTRAINT_PERPENDICULAR,
            END_START,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            [2.0, 0.0, 2.0],
            [2.0, 0.0, 1.0],
            SHAPE_RHO,
            0.5,
            None,
        )
        .expect("fallback perpendicular plane should solve");
        assert!(dist(sol.p1, [2.0, 0.0, 0.0]) < 1e-12);
        let start_tan = normalize(sub(sol.p1, sol.p0)).unwrap();
        assert!(dot(start_tan, [0.0, 0.0, 1.0]).abs() < 1e-12);
    }

    #[test]
    fn refuses_degenerate_and_invalid_inputs() {
        // Zero tangent
        assert_eq!(
            solve_conic_mode(
                CONSTRAINT_TANGENT,
                END_START,
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [2.0, 2.0, 0.0],
                [2.0, 0.0, 0.0],
                SHAPE_RHO,
                0.5,
                None,
            ),
            Err(ConicModeError::DegenerateTangent)
        );
        // Parallel rays (apex_guide - other_end parallel to +X)
        assert_eq!(
            solve_conic_mode(
                CONSTRAINT_TANGENT,
                END_START,
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [2.0, 2.0, 0.0],
                [5.0, 2.0, 0.0],
                SHAPE_RHO,
                0.5,
                None,
            ),
            Err(ConicModeError::NoFiniteApex)
        );
        // Skew 3D rays
        assert_eq!(
            solve_conic_mode(
                CONSTRAINT_TANGENT,
                END_START,
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [2.0, 2.0, 1.0],
                [2.0, 0.0, 1.0],
                SHAPE_RHO,
                0.5,
                None,
            ),
            Err(ConicModeError::NoFiniteApex)
        );
        // Invalid rho (<= 0 or >= 1 or NaN)
        for bad_rho in [0.0, -0.1, 1.0, 1.5, f64::NAN, f64::INFINITY] {
            assert_eq!(
                solve_conic_mode(
                    CONSTRAINT_TANGENT,
                    END_START,
                    [0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0],
                    [2.0, 2.0, 0.0],
                    [2.0, 0.0, 0.0],
                    SHAPE_RHO,
                    bad_rho,
                    None,
                ),
                Err(ConicModeError::InvalidInput)
            );
        }
        // Through point outside control triangle
        assert_eq!(
            solve_conic_mode(
                CONSTRAINT_TANGENT,
                END_START,
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [2.0, 2.0, 0.0],
                [2.0, 0.0, 0.0],
                SHAPE_THROUGH_POINT,
                0.0,
                Some([3.0, 1.0, 0.0]),
            ),
            Err(ConicModeError::InvalidThroughPoint)
        );
    }

    #[test]
    fn ffi_writes_maybe_uninit_outputs_and_rejects_overlap_and_null() {
        let cp = [0.0_f64, 0.0, 0.0];
        let ct = [1.0_f64, 0.0, 0.0];
        let pn = [0.0_f64, 0.0, 1.0];
        let oe = [2.0_f64, 2.0, 0.0];
        let ag = [2.0_f64, 1.0, 0.0];

        let mut out_pts = MaybeUninit::<[f64; 9]>::uninit();
        let mut out_w = MaybeUninit::<[f64; 3]>::uninit();
        let mut out_rho = MaybeUninit::<f64>::uninit();

        let status = unsafe {
            narwhal_pure_core_conic_mode_solve_v1(
                CONSTRAINT_TANGENT,
                END_START,
                cp.as_ptr(),
                ct.as_ptr(),
                pn.as_ptr(),
                oe.as_ptr(),
                ag.as_ptr(),
                SHAPE_RHO,
                0.6,
                ptr::null(),
                out_pts.as_mut_ptr().cast::<f64>(),
                out_w.as_mut_ptr().cast::<f64>(),
                out_rho.as_mut_ptr(),
            )
        };
        assert_eq!(status, OK);
        let pts = unsafe { out_pts.assume_init() };
        let weights = unsafe { out_w.assume_init() };
        let rho = unsafe { out_rho.assume_init() };
        assert!((pts[3] - 2.0).abs() < 1e-12 && pts[4].abs() < 1e-12);
        assert!((weights[1] - 1.5).abs() < 1e-12);
        assert!((rho - 0.6).abs() < 1e-15);

        // Overlapping output buffers must be rejected without touching memory.
        let mut shared = [42.0_f64; 12];
        let overlap_status = unsafe {
            narwhal_pure_core_conic_mode_solve_v1(
                CONSTRAINT_TANGENT,
                END_START,
                cp.as_ptr(),
                ct.as_ptr(),
                pn.as_ptr(),
                oe.as_ptr(),
                ag.as_ptr(),
                SHAPE_RHO,
                0.5,
                ptr::null(),
                shared.as_mut_ptr(),
                shared.as_mut_ptr().add(6),
                shared.as_mut_ptr().add(11),
            )
        };
        assert_eq!(overlap_status, ERR_INVALID);
        assert_eq!(shared, [42.0_f64; 12]);

        // Input-output overlap must be rejected.
        let mut io_buf = [0.0_f64, 0.0, 0.0, 9.0, 9.0, 9.0, 9.0, 9.0, 9.0];
        let mut w_ok = [7.0_f64; 3];
        let mut rho_ok = 7.0_f64;
        let io_status = unsafe {
            narwhal_pure_core_conic_mode_solve_v1(
                CONSTRAINT_TANGENT,
                END_START,
                io_buf.as_ptr(),
                ct.as_ptr(),
                pn.as_ptr(),
                oe.as_ptr(),
                ag.as_ptr(),
                SHAPE_RHO,
                0.5,
                ptr::null(),
                io_buf.as_mut_ptr(),
                w_ok.as_mut_ptr(),
                &mut rho_ok,
            )
        };
        assert_eq!(io_status, ERR_INVALID);
        assert_eq!(w_ok, [7.0_f64; 3]);
        assert_eq!(rho_ok, 7.0_f64);

        // Null output pointer must be rejected.
        let null_status = unsafe {
            narwhal_pure_core_conic_mode_solve_v1(
                CONSTRAINT_TANGENT,
                END_START,
                cp.as_ptr(),
                ct.as_ptr(),
                pn.as_ptr(),
                oe.as_ptr(),
                ag.as_ptr(),
                SHAPE_RHO,
                0.5,
                ptr::null(),
                ptr::null_mut(),
                w_ok.as_mut_ptr(),
                &mut rho_ok,
            )
        };
        assert_eq!(null_status, ERR_INVALID);
    }

    #[test]
    fn sample_rational_quadratic_matches_exact_quarter_circle_and_ffi_contracts() {
        // Exact quarter circle of radius 1: P0=(1,0,0), P1=(1,1,0), P2=(0,1,0), w1=sqrt(2)/2.
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let pts =
            sample_rational_quadratic([1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], w, 64)
                .expect("quarter circle sample should succeed");
        assert_eq!(pts.len(), 65);
        assert!(dist(pts[0], [1.0, 0.0, 0.0]) < 1e-15);
        assert!(dist(pts[64], [0.0, 1.0, 0.0]) < 1e-15);
        for p in &pts {
            let r = norm(*p);
            assert!((r - 1.0).abs() < 1e-12, "point not on unit circle: r={r}");
        }
        assert!(dist(pts[32], [w, w, 0.0]) < 1e-12);

        // FFI MaybeUninit write
        let ctrl: [f64; 9] = [1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0];
        let mut out = MaybeUninit::<[f64; 195]>::uninit();
        let status = unsafe {
            narwhal_pure_core_conic_sample_v1(
                ctrl.as_ptr(),
                w,
                64,
                out.as_mut_ptr().cast::<f64>(),
                195,
            )
        };
        assert_eq!(status, OK);
        let sampled = unsafe { out.assume_init() };
        assert!((sampled[32 * 3] - w).abs() < 1e-12);
        assert!((sampled[32 * 3 + 1] - w).abs() < 1e-12);

        // Reject insufficient capacity, overlap, null, non-positive weight, zero segments
        let mut small = [9.0_f64; 12];
        assert_eq!(
            unsafe {
                narwhal_pure_core_conic_sample_v1(ctrl.as_ptr(), w, 64, small.as_mut_ptr(), 12)
            },
            ERR_INVALID
        );
        assert_eq!(small, [9.0_f64; 12]);

        let mut overlap = [1.0_f64; 15];
        assert_eq!(
            unsafe {
                narwhal_pure_core_conic_sample_v1(overlap.as_ptr(), w, 4, overlap.as_mut_ptr(), 15)
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_conic_sample_v1(ctrl.as_ptr(), 0.0, 4, overlap.as_mut_ptr(), 15)
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_conic_sample_v1(ctrl.as_ptr(), w, 0, overlap.as_mut_ptr(), 15)
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe { narwhal_pure_core_conic_sample_v1(ctrl.as_ptr(), w, 4, ptr::null_mut(), 15) },
            ERR_INVALID
        );
    }

    #[test]
    fn hyperbola_all_four_modes_agree_and_satisfy_focal_difference() {
        // Exact branch on x^2/16 - y^2/9 = 1: a = 4, b = 3, c = 5.
        // At x = 8, y = 3 * sqrt(3).
        let y = 3.0 * 3.0_f64.sqrt();
        let end = [8.0, y, 0.0];

        let sol_center = solve_hyperbola_mode(
            HYPERBOLA_MODE_CENTER,
            [0.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            end,
            0.0,
            0.0,
        )
        .expect("Center mode should solve");
        let sol_foci = solve_hyperbola_mode(
            HYPERBOLA_MODE_FROM_FOCI,
            [-5.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            end,
            0.0,
            0.0,
        )
        .expect("FromFoci should solve");
        let sol_vertex = solve_hyperbola_mode(
            HYPERBOLA_MODE_FROM_VERTEX,
            [4.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            end,
            0.0,
            0.0,
        )
        .expect("FromVertex should solve");
        let sol_coeff = solve_hyperbola_mode(
            HYPERBOLA_MODE_FROM_COEFFICIENT,
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            end,
            4.0,
            3.0,
        )
        .expect("FromCoefficient should solve");

        for sol in [sol_center, sol_foci, sol_vertex, sol_coeff] {
            assert!((sol.a - 4.0).abs() < 1e-12, "a={}", sol.a);
            assert!((sol.b - 3.0).abs() < 1e-12, "b={}", sol.b);
            assert!((sol.c - 5.0).abs() < 1e-12, "c={}", sol.c);
            assert!((sol.weight - 2.0).abs() < 1e-12, "w={}", sol.weight);
            assert!(dist(sol.center, [0.0, 0.0, 0.0]) < 1e-12);
            assert!(dist(sol.axis, [1.0, 0.0, 0.0]) < 1e-12);
            assert!(dist(sol.focus1, [5.0, 0.0, 0.0]) < 1e-12);
            assert!(dist(sol.focus2, [-5.0, 0.0, 0.0]) < 1e-12);
            assert!(dist(sol.p0, [8.0, -y, 0.0]) < 1e-12);
            assert!(dist(sol.p1, [2.0, 0.0, 0.0]) < 1e-12);
            assert!(dist(sol.p2, [8.0, y, 0.0]) < 1e-12);

            let samples = sample_rational_quadratic(sol.p0, sol.p1, sol.p2, sol.weight, 64)
                .expect("sampling hyperbola branch should succeed");
            // Midpoint t=0.5 hits vertex (4,0,0)
            assert!(dist(samples[32], [4.0, 0.0, 0.0]) < 1e-12);
            for pt in samples {
                let d1 = dist(pt, sol.focus1);
                let d2 = dist(pt, sol.focus2);
                assert!(
                    ((d2 - d1).abs() - 2.0 * sol.a).abs() < 1e-9,
                    "focal distance invariant failed: |{d2}-{d1}| vs 2*{}",
                    sol.a
                );
                let eqn = (pt[0] * pt[0]) / 16.0 - (pt[1] * pt[1]) / 9.0 - 1.0;
                assert!(
                    eqn.abs() < 1e-11,
                    "analytic hyperbola equation residual={eqn}"
                );
            }
        }
    }

    #[test]
    fn hyperbola_from_foci_reversed_and_3d_tilted_plane() {
        // Reversed foci order and 3D tilted plane:
        // center = (1, 2, 3), u = (0, 3/5, 4/5), v = (1, 0, 0)
        // a = 4, b = 3, c = 5, x = 8, y = 3*sqrt(3).
        let center = [1.0, 2.0, 3.0];
        let u = [0.0, 0.6, 0.8];
        let v = [1.0, 0.0, 0.0];
        let y = 3.0 * 3.0_f64.sqrt();
        let f1 = add(center, scale(u, 5.0));
        let f2 = sub(center, scale(u, 5.0));
        let vertex = add(center, scale(u, 4.0));
        let end = add(center, add(scale(u, 8.0), scale(v, y)));

        // Reversed foci (f1 first, f2 second) with end on f1 branch
        let s_foci = solve_hyperbola_mode(HYPERBOLA_MODE_FROM_FOCI, f1, f2, end, 0.0, 0.0)
            .expect("3D FromFoci reversed should solve");
        let s_vert = solve_hyperbola_mode(HYPERBOLA_MODE_FROM_VERTEX, vertex, f1, end, 0.0, 0.0)
            .expect("3D FromVertex should solve");
        let s_coeff = solve_hyperbola_mode(
            HYPERBOLA_MODE_FROM_COEFFICIENT,
            center,
            add(center, u),
            end,
            4.0,
            3.0,
        )
        .expect("3D FromCoefficient should solve");

        for s in [s_foci, s_vert, s_coeff] {
            assert!((s.a - 4.0).abs() < 1e-12);
            assert!((s.b - 3.0).abs() < 1e-12);
            assert!(dist(s.center, center) < 1e-12);
            assert!(dist(s.axis, u) < 1e-12);
            assert!(dist(s.p2, end) < 1e-12);
            let mid = eval_rational_quadratic(s.p0, s.p1, s.p2, s.weight, 0.5);
            assert!(dist(mid, vertex) < 1e-12);
        }
    }

    #[test]
    fn hyperbola_refuses_degenerate_inputs_and_enforces_ffi_contracts() {
        // Coincident foci
        assert_eq!(
            solve_hyperbola_mode(
                HYPERBOLA_MODE_FROM_FOCI,
                [5.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [8.0, 3.0, 0.0],
                0.0,
                0.0
            ),
            Err(HyperbolaModeError::Degenerate)
        );
        // End on axis in all modes
        for mode in [
            HYPERBOLA_MODE_CENTER,
            HYPERBOLA_MODE_FROM_FOCI,
            HYPERBOLA_MODE_FROM_VERTEX,
            HYPERBOLA_MODE_FROM_COEFFICIENT,
        ] {
            assert_eq!(
                solve_hyperbola_mode(
                    mode,
                    [0.0, 0.0, 0.0],
                    [5.0, 0.0, 0.0],
                    [8.0, 0.0, 0.0],
                    4.0,
                    3.0
                ),
                Err(HyperbolaModeError::EndOnAxis)
            );
        }
        // End on perpendicular bisector in FromFoci
        assert_eq!(
            solve_hyperbola_mode(
                HYPERBOLA_MODE_FROM_FOCI,
                [-5.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [0.0, 4.0, 0.0],
                0.0,
                0.0
            ),
            Err(HyperbolaModeError::Degenerate)
        );
        // FromVertex with end inside parabola (y^2 <= 4*p*xi) -> not a hyperbola
        assert_eq!(
            solve_hyperbola_mode(
                HYPERBOLA_MODE_FROM_VERTEX,
                [4.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [8.0, 4.0, 0.0], // y^2 = 16 == 4*1*4 (parabola)
                0.0,
                0.0
            ),
            Err(HyperbolaModeError::Degenerate)
        );
        // FromCoefficient with non-positive A or B
        assert_eq!(
            solve_hyperbola_mode(
                HYPERBOLA_MODE_FROM_COEFFICIENT,
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [8.0, 3.0, 0.0],
                0.0,
                3.0
            ),
            Err(HyperbolaModeError::InvalidInput)
        );
        assert_eq!(
            solve_hyperbola_mode(
                HYPERBOLA_MODE_FROM_COEFFICIENT,
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [8.0, 3.0, 0.0],
                4.0,
                -1.0
            ),
            Err(HyperbolaModeError::InvalidInput)
        );
        // Unknown mode
        assert_eq!(
            solve_hyperbola_mode(99, [0.0; 3], [1.0, 0.0, 0.0], [2.0, 2.0, 0.0], 1.0, 1.0),
            Err(HyperbolaModeError::InvalidInput)
        );

        // FFI MaybeUninit success + overlap/null refusal
        let pa = [-5.0, 0.0, 0.0];
        let pb = [5.0, 0.0, 0.0];
        let pe = [8.0, 3.0 * 3.0_f64.sqrt(), 0.0];
        let mut out_pts = MaybeUninit::<[f64; 9]>::uninit();
        let mut out_sc = MaybeUninit::<[f64; 4]>::uninit();
        let mut out_fr = MaybeUninit::<[f64; 12]>::uninit();
        let rc = unsafe {
            narwhal_pure_core_hyperbola_solve_v1(
                HYPERBOLA_MODE_FROM_FOCI,
                pa.as_ptr(),
                pb.as_ptr(),
                pe.as_ptr(),
                0.0,
                0.0,
                out_pts.as_mut_ptr().cast::<f64>(),
                out_sc.as_mut_ptr().cast::<f64>(),
                out_fr.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc, OK);
        let sc = unsafe { out_sc.assume_init() };
        assert!((sc[0] - 4.0).abs() < 1e-12);
        assert!((sc[1] - 3.0).abs() < 1e-12);
        assert!((sc[2] - 5.0).abs() < 1e-12);
        assert!((sc[3] - 2.0).abs() < 1e-12);

        // Overlapping outputs rejected without writing
        let mut shared = [7.0_f64; 24];
        let rc_ov = unsafe {
            narwhal_pure_core_hyperbola_solve_v1(
                HYPERBOLA_MODE_FROM_FOCI,
                pa.as_ptr(),
                pb.as_ptr(),
                pe.as_ptr(),
                0.0,
                0.0,
                shared.as_mut_ptr(),
                shared.as_mut_ptr().add(4),
                shared.as_mut_ptr().add(10),
            )
        };
        assert_eq!(rc_ov, ERR_INVALID);
        assert_eq!(shared, [7.0_f64; 24]);

        // Null pointer rejected
        let mut pts = [0.0_f64; 9];
        let mut sc_buf = [0.0_f64; 4];
        let mut fr_buf = [0.0_f64; 12];
        assert_eq!(
            unsafe {
                narwhal_pure_core_hyperbola_solve_v1(
                    HYPERBOLA_MODE_FROM_FOCI,
                    ptr::null(),
                    pb.as_ptr(),
                    pe.as_ptr(),
                    0.0,
                    0.0,
                    pts.as_mut_ptr(),
                    sc_buf.as_mut_ptr(),
                    fr_buf.as_mut_ptr(),
                )
            },
            ERR_INVALID
        );
    }
}
