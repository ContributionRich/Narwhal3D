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

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

pub const OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
pub const ERR_DEGENERATE_TANGENT: i32 = -2;
pub const ERR_NO_APEX: i32 = -3;
pub const ERR_INVALID_THROUGH_POINT: i32 = -4;

pub const CONSTRAINT_TANGENT: u32 = 0;
pub const CONSTRAINT_PERPENDICULAR: u32 = 1;

pub const END_START: u32 = 0;
pub const END_END: u32 = 1;

pub const SHAPE_RHO: u32 = 0;
pub const SHAPE_THROUGH_POINT: u32 = 1;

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
    Some(scale(a, 1.0 / len))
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
}
