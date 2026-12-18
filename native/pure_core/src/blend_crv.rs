//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Native `BlendCrv` planning and endpoint-derivative solver for `BlendStart=PickPoint`,
//! `Trim`, and `Point` mode (Issue #44).
//!
//! All computational math for `BlendCrv` options lives here in `pure_core`:
//! - `PickPoint` kept-side & trim-interval planning (two-curve and same-curve).
//! - Curve-to-curve and curve-to-point derivative orientation, chord-length speed
//!   scaling, and exact Bezier control-point solving (delegating the forward/backward
//!   difference algebra to `crate::blend::compute`).
//!
//! Self-selected design choices (`OURS:`):
//! - `BlendStart=PickPoint` kept side: for a strictly interior pick `t_pick` on `[t0, t1]`,
//!   choose the side whose outward tangent at `t_pick` points toward the other pick
//!   (positive dot product with `other_pick - this_pick`), falling back to the longer
//!   parameter side (breaking exact midpoint ties in favour of `[t0, t_pick]`) only when
//!   ambiguous (near-orthogonal / symmetric or degenerate direction). Picks within
//!   `1e-9 * (t1 - t0)` of an endpoint keep the full domain with `needs_trim = 0`.
//! - Same-curve `BlendStart=PickPoint`: for two distinct picks on one curve, keep the
//!   interval `[min(t1, t2), max(t1, t2)]` and orient the blend to leave `t1` away from
//!   the kept interval and enter `t2` into it (continuous with `BlendStart=CurveEnd`).
//! - `Point` mode: blends from a curve end or interior `PickPoint` (matching `k0`
//!   derivatives, `0..=4`) to a 3D target point (`k1 = 0`, position only), producing a
//!   degree `k0 + 1` clamped Bezier curve with `lam0 = chord / |D1|` (when `k0 > 0`) and
//!   `lam1 = 1.0`.
//!
//! Error contract:
//! - `BLEND_CRV_OK` (0): outputs written cleanly.
//! - `BLEND_CRV_ERR_INPUT` (-1): invalid domain/order/sign/pointer/overlap/non-finite input.
//! - `BLEND_CRV_ERR_OUT` (-2): invalid or undersized caller-owned output buffer.
//! - `BLEND_CRV_ERR_DEGENERATE` (-3): zero chord, zero tangent speed when `k > 0`, or
//!   coincident picks on the same curve.
//!
//! On every error, caller-owned output buffers are left untouched.
#[cfg(test)]
use crate::detmath::DetMath;

use std::mem::size_of;
use std::ptr;

use crate::blend::{BLEND_MAX_K, BLEND_MAX_OUT_DOUBLES};

/// Success.
pub const BLEND_CRV_OK: i32 = 0;
/// Malformed input count, domain, sign, pointer, overlap, or non-finite value.
pub const BLEND_CRV_ERR_INPUT: i32 = -1;
/// Output buffer is null, misaligned, or too small.
pub const BLEND_CRV_ERR_OUT: i32 = -2;
/// Geometrically degenerate blend (coincident ends, zero tangent, or coincident picks).
pub const BLEND_CRV_ERR_DEGENERATE: i32 = -3;

const ENDPOINT_REL_TOL: f64 = 1e-9;
const CHORD_MIN: f64 = 1e-12;
const SPEED_MIN: f64 = 1e-14;
const ORTHO_COS_TOL: f64 = 1e-6;

/// Return `true` if two non-empty byte ranges overlap (or if range arithmetic overflows).
fn byte_ranges_overlap(a_addr: usize, a_bytes: usize, b_addr: usize, b_bytes: usize) -> bool {
    if a_bytes == 0 || b_bytes == 0 {
        return false;
    }
    let Some(a_end) = a_addr.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_addr.checked_add(b_bytes) else {
        return true;
    };
    a_addr < b_end && b_addr < a_end
}

fn span_bytes<T>(len: usize) -> Option<usize> {
    len.checked_mul(size_of::<T>())
}

fn any_output_pair_overlaps(outputs: &[(usize, usize)]) -> bool {
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            if byte_ranges_overlap(outputs[i].0, outputs[i].1, outputs[j].0, outputs[j].1) {
                return true;
            }
        }
    }
    false
}

/// Pure `PickPoint` kept-side & trim-interval planner for a single curve.
///
/// Chooses the kept side whose outward tangent at `t_pick` points toward `other_pt`
/// (positive dot product with `other_pt - pick_pt`), falling back to the longer
/// parameter side (breaking exact midpoint ties in favour of `[t0, t_pick]`) only
/// when ambiguous (near-orthogonal or degenerate tangent/direction).
///
/// Returns `(trim_t0, trim_t1, outward_sign, needs_trim)`.
pub fn plan_pick_pure(
    t0: f64,
    t1: f64,
    t_pick: f64,
    pick_pt: [f64; 3],
    tangent: [f64; 3],
    other_pt: [f64; 3],
) -> Result<(f64, f64, f64, bool), i32> {
    if !t0.is_finite()
        || !t1.is_finite()
        || !t_pick.is_finite()
        || t1 <= t0
        || pick_pt.iter().any(|v| !v.is_finite())
        || tangent.iter().any(|v| !v.is_finite())
        || other_pt.iter().any(|v| !v.is_finite())
    {
        return Err(BLEND_CRV_ERR_INPUT);
    }
    let span = t1 - t0;
    if !span.is_finite() || span <= 0.0 {
        return Err(BLEND_CRV_ERR_INPUT);
    }
    let eps = span * ENDPOINT_REL_TOL;
    if t_pick < t0 - eps || t_pick > t1 + eps {
        return Err(BLEND_CRV_ERR_INPUT);
    }
    let tp = t_pick.clamp(t0, t1);
    if tp - t0 <= eps {
        // At start endpoint: keep full curve, blend leaves in -t direction.
        return Ok((t0, t1, -1.0, false));
    }
    if t1 - tp <= eps {
        // At end endpoint: keep full curve, blend leaves in +t direction.
        return Ok((t0, t1, 1.0, false));
    }

    let to_other = [
        other_pt[0] - pick_pt[0],
        other_pt[1] - pick_pt[1],
        other_pt[2] - pick_pt[2],
    ];
    let tan_len = norm3(tangent);
    let dir_len = norm3(to_other);
    if tan_len.is_finite() && dir_len.is_finite() && tan_len > SPEED_MIN && dir_len > CHORD_MIN {
        let dot = tangent[0] * to_other[0] + tangent[1] * to_other[1] + tangent[2] * to_other[2];
        let cos_angle = dot / (tan_len * dir_len);
        if cos_angle.is_finite() && cos_angle.abs() > ORTHO_COS_TOL {
            // Positive dot -> +tangent faces other_pt -> keep [t0, tp], leave in +t.
            // Negative dot -> -tangent faces other_pt -> keep [tp, t1], leave in -t.
            return if cos_angle > 0.0 {
                Ok((t0, tp, 1.0, true))
            } else {
                Ok((tp, t1, -1.0, true))
            };
        }
    }

    // Ambiguous (near-orthogonal / symmetric / degenerate direction): fall back to
    // the longer parameter side, breaking exact midpoint ties toward [t0, tp].
    if (tp - t0) >= (t1 - tp) {
        Ok((t0, tp, 1.0, true))
    } else {
        Ok((tp, t1, -1.0, true))
    }
}

/// Pure `PickPoint` planner when both picks lie on the SAME curve.
///
/// Returns `(trim_t0, trim_t1, sign1_outward, sign2_into, needs_trim)`.
pub fn plan_same_curve_pick_pure(
    t0: f64,
    t1: f64,
    t_pick1: f64,
    t_pick2: f64,
) -> Result<(f64, f64, f64, f64, bool), i32> {
    if !t0.is_finite()
        || !t1.is_finite()
        || !t_pick1.is_finite()
        || !t_pick2.is_finite()
        || t1 <= t0
    {
        return Err(BLEND_CRV_ERR_INPUT);
    }
    let span = t1 - t0;
    if !span.is_finite() || span <= 0.0 {
        return Err(BLEND_CRV_ERR_INPUT);
    }
    let eps = span * ENDPOINT_REL_TOL;
    if t_pick1 < t0 - eps || t_pick1 > t1 + eps || t_pick2 < t0 - eps || t_pick2 > t1 + eps {
        return Err(BLEND_CRV_ERR_INPUT);
    }
    let tp1 = t_pick1.clamp(t0, t1);
    let tp2 = t_pick2.clamp(t0, t1);
    if (tp2 - tp1).abs() <= eps {
        return Err(BLEND_CRV_ERR_DEGENERATE);
    }
    // OURS: keep the segment between the two picks [lo, hi]; blend leaves tp1 away
    // from [lo, hi] and enters tp2 into [lo, hi], matching CurveEnd's closed loop.
    let (lo, hi, sign1, sign2) = if tp1 < tp2 {
        (tp1, tp2, -1.0, -1.0)
    } else {
        (tp2, tp1, 1.0, 1.0)
    };
    let needs_trim = (lo - t0) > eps || (t1 - hi) > eps;
    Ok((lo, hi, sign1, sign2, needs_trim))
}

fn norm3(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn orient_derivatives(raw: &[f64], k: usize, sign: f64) -> [f64; 15] {
    let mut out = [0.0f64; 15];
    for j in 0..=k {
        let factor = if sign < 0.0 && (j % 2 == 1) {
            -1.0
        } else {
            1.0
        };
        let base = j * 3;
        out[base] = raw[base] * factor;
        out[base + 1] = raw[base + 1] * factor;
        out[base + 2] = raw[base + 2] * factor;
    }
    out
}

/// Pure solver for curve-to-curve and curve-to-point blends.
///
/// Returns `(pts_30, needed_doubles, lam0, lam1)`.
pub fn solve_blend_pure(
    raw0: &[f64],
    raw1: &[f64],
    k0: usize,
    k1: usize,
    sign0: f64,
    sign1: f64,
) -> Result<([f64; BLEND_MAX_OUT_DOUBLES], usize, f64, f64), i32> {
    if k0 > BLEND_MAX_K || k1 > BLEND_MAX_K {
        return Err(BLEND_CRV_ERR_INPUT);
    }
    let need0 = 3 * (k0 + 1);
    let need1 = 3 * (k1 + 1);
    if raw0.len() != need0 || raw1.len() != need1 {
        return Err(BLEND_CRV_ERR_INPUT);
    }
    if !(sign0 == 1.0 || sign0 == -1.0) || !(sign1 == 1.0 || sign1 == -1.0) {
        return Err(BLEND_CRV_ERR_INPUT);
    }
    if raw0.iter().any(|v| !v.is_finite()) || raw1.iter().any(|v| !v.is_finite()) {
        return Err(BLEND_CRV_ERR_INPUT);
    }

    let a_buf = orient_derivatives(raw0, k0, sign0);
    let b_buf = orient_derivatives(raw1, k1, sign1);
    let a = &a_buf[..need0];
    let b = &b_buf[..need1];

    let chord = norm3([b[0] - a[0], b[1] - a[1], b[2] - a[2]]);
    if !chord.is_finite() || chord <= CHORD_MIN {
        return Err(BLEND_CRV_ERR_DEGENERATE);
    }

    let lam0 = if k0 == 0 {
        1.0
    } else {
        let speed0 = norm3([a[3], a[4], a[5]]);
        if !speed0.is_finite() || speed0 <= SPEED_MIN {
            return Err(BLEND_CRV_ERR_DEGENERATE);
        }
        chord / speed0
    };

    let lam1 = if k1 == 0 {
        1.0
    } else {
        let speed1 = norm3([b[3], b[4], b[5]]);
        if !speed1.is_finite() || speed1 <= SPEED_MIN {
            return Err(BLEND_CRV_ERR_DEGENERATE);
        }
        chord / speed1
    };

    if !lam0.is_finite() || !lam1.is_finite() {
        return Err(BLEND_CRV_ERR_INPUT);
    }

    let Some(pts) = crate::blend::compute(a, b, k0, k1, lam0, lam1) else {
        return Err(BLEND_CRV_ERR_INPUT);
    };
    let needed = 3 * (k0 + k1 + 2);
    if pts[..needed].iter().any(|v| !v.is_finite()) {
        return Err(BLEND_CRV_ERR_INPUT);
    }
    Ok((pts, needed, lam0, lam1))
}

/// C ABI: plan kept trim interval and outward sign for a `BlendStart=PickPoint` curve pick.
///
/// # Safety
///
/// `pick_pt`, `tangent`, and `other_pt` must each be readable for 3 `f64` values,
/// each `out_*` pointer must be valid and writable for one scalar of its type,
/// and no output may overlap any input or another output.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_blend_crv_plan_pick(
    t0: f64,
    t1: f64,
    t_pick: f64,
    pick_pt: *const f64,
    tangent: *const f64,
    other_pt: *const f64,
    out_trim_t0: *mut f64,
    out_trim_t1: *mut f64,
    out_outward_sign: *mut f64,
    out_needs_trim: *mut u32,
) -> i32 {
    if !crate::raw_span_is_valid(out_trim_t0.cast_const(), 1)
        || !crate::raw_span_is_valid(out_trim_t1.cast_const(), 1)
        || !crate::raw_span_is_valid(out_outward_sign.cast_const(), 1)
        || !crate::raw_span_is_valid(out_needs_trim.cast_const(), 1)
    {
        return BLEND_CRV_ERR_OUT;
    }
    if !crate::raw_span_is_valid(pick_pt, 3)
        || !crate::raw_span_is_valid(tangent, 3)
        || !crate::raw_span_is_valid(other_pt, 3)
    {
        return BLEND_CRV_ERR_INPUT;
    }
    let outputs = [
        (out_trim_t0 as usize, size_of::<f64>()),
        (out_trim_t1 as usize, size_of::<f64>()),
        (out_outward_sign as usize, size_of::<f64>()),
        (out_needs_trim as usize, size_of::<u32>()),
    ];
    if any_output_pair_overlaps(&outputs) {
        return BLEND_CRV_ERR_INPUT;
    }
    let Some(vec_bytes) = span_bytes::<f64>(3) else {
        return BLEND_CRV_ERR_INPUT;
    };
    for &(o_addr, o_bytes) in &outputs {
        if byte_ranges_overlap(pick_pt as usize, vec_bytes, o_addr, o_bytes)
            || byte_ranges_overlap(tangent as usize, vec_bytes, o_addr, o_bytes)
            || byte_ranges_overlap(other_pt as usize, vec_bytes, o_addr, o_bytes)
        {
            return BLEND_CRV_ERR_INPUT;
        }
    }

    let Some(p_slice) = (unsafe { crate::checked_slice(pick_pt, 3) }) else {
        return BLEND_CRV_ERR_INPUT;
    };
    let Some(t_slice) = (unsafe { crate::checked_slice(tangent, 3) }) else {
        return BLEND_CRV_ERR_INPUT;
    };
    let Some(q_slice) = (unsafe { crate::checked_slice(other_pt, 3) }) else {
        return BLEND_CRV_ERR_INPUT;
    };
    let p = [p_slice[0], p_slice[1], p_slice[2]];
    let d1 = [t_slice[0], t_slice[1], t_slice[2]];
    let q = [q_slice[0], q_slice[1], q_slice[2]];

    let (trim_t0, trim_t1, outward_sign, needs_trim) =
        match plan_pick_pure(t0, t1, t_pick, p, d1, q) {
            Ok(v) => v,
            Err(code) => return code,
        };

    unsafe {
        ptr::write(out_trim_t0, trim_t0);
        ptr::write(out_trim_t1, trim_t1);
        ptr::write(out_outward_sign, outward_sign);
        ptr::write(out_needs_trim, u32::from(needs_trim));
    }
    BLEND_CRV_OK
}

/// C ABI: plan kept trim interval and signs when both `PickPoint` picks lie on one curve.
///
/// # Safety
///
/// Each `out_*` pointer must be valid and writable for one scalar of its type,
/// and all five output pointers must be pairwise non-overlapping.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_blend_crv_plan_same_curve_pick(
    t0: f64,
    t1: f64,
    t_pick1: f64,
    t_pick2: f64,
    out_trim_t0: *mut f64,
    out_trim_t1: *mut f64,
    out_sign1: *mut f64,
    out_sign2: *mut f64,
    out_needs_trim: *mut u32,
) -> i32 {
    if !crate::raw_span_is_valid(out_trim_t0.cast_const(), 1)
        || !crate::raw_span_is_valid(out_trim_t1.cast_const(), 1)
        || !crate::raw_span_is_valid(out_sign1.cast_const(), 1)
        || !crate::raw_span_is_valid(out_sign2.cast_const(), 1)
        || !crate::raw_span_is_valid(out_needs_trim.cast_const(), 1)
    {
        return BLEND_CRV_ERR_OUT;
    }
    let outputs = [
        (out_trim_t0 as usize, size_of::<f64>()),
        (out_trim_t1 as usize, size_of::<f64>()),
        (out_sign1 as usize, size_of::<f64>()),
        (out_sign2 as usize, size_of::<f64>()),
        (out_needs_trim as usize, size_of::<u32>()),
    ];
    if any_output_pair_overlaps(&outputs) {
        return BLEND_CRV_ERR_INPUT;
    }

    let (trim_t0, trim_t1, sign1, sign2, needs_trim) =
        match plan_same_curve_pick_pure(t0, t1, t_pick1, t_pick2) {
            Ok(v) => v,
            Err(code) => return code,
        };

    unsafe {
        ptr::write(out_trim_t0, trim_t0);
        ptr::write(out_trim_t1, trim_t1);
        ptr::write(out_sign1, sign1);
        ptr::write(out_sign2, sign2);
        ptr::write(out_needs_trim, u32::from(needs_trim));
    }
    BLEND_CRV_OK
}

/// C ABI: solve curve-to-curve or curve-to-point blend Bezier control points and speed factors.
///
/// # Safety
///
/// `raw0` must be readable for `raw0_len` doubles, `raw1` for `raw1_len` doubles,
/// `out_pts` writable for `out_pts_len` doubles (at least `3 * (k0 + k1 + 2)`), and
/// `out_lam0` / `out_lam1` writable for one `f64` each. No output may overlap any input
/// or another output.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_blend_crv_solve(
    raw0: *const f64,
    raw0_len: usize,
    raw1: *const f64,
    raw1_len: usize,
    k0: u32,
    k1: u32,
    sign0: f64,
    sign1: f64,
    out_pts: *mut f64,
    out_pts_len: usize,
    out_lam0: *mut f64,
    out_lam1: *mut f64,
) -> i32 {
    if k0 as usize > BLEND_MAX_K || k1 as usize > BLEND_MAX_K {
        return BLEND_CRV_ERR_INPUT;
    }
    let need0 = 3 * (k0 as usize + 1);
    let need1 = 3 * (k1 as usize + 1);
    let needed_out = 3 * (k0 as usize + k1 as usize + 2);
    if raw0_len != need0 || raw1_len != need1 {
        return BLEND_CRV_ERR_INPUT;
    }
    if !(sign0 == 1.0 || sign0 == -1.0) || !(sign1 == 1.0 || sign1 == -1.0) {
        return BLEND_CRV_ERR_INPUT;
    }
    if out_pts_len < needed_out
        || !crate::raw_span_is_valid(out_pts.cast_const(), out_pts_len)
        || !crate::raw_span_is_valid(out_lam0.cast_const(), 1)
        || !crate::raw_span_is_valid(out_lam1.cast_const(), 1)
    {
        return BLEND_CRV_ERR_OUT;
    }
    if !crate::raw_span_is_valid(raw0, raw0_len) || !crate::raw_span_is_valid(raw1, raw1_len) {
        return BLEND_CRV_ERR_INPUT;
    }

    let Some(raw0_bytes) = span_bytes::<f64>(raw0_len) else {
        return BLEND_CRV_ERR_INPUT;
    };
    let Some(raw1_bytes) = span_bytes::<f64>(raw1_len) else {
        return BLEND_CRV_ERR_INPUT;
    };
    let Some(out_pts_bytes) = span_bytes::<f64>(out_pts_len) else {
        return BLEND_CRV_ERR_OUT;
    };
    let outputs = [
        (out_pts as usize, out_pts_bytes),
        (out_lam0 as usize, size_of::<f64>()),
        (out_lam1 as usize, size_of::<f64>()),
    ];
    if any_output_pair_overlaps(&outputs) {
        return BLEND_CRV_ERR_INPUT;
    }
    for &(o_addr, o_bytes) in &outputs {
        if byte_ranges_overlap(raw0 as usize, raw0_bytes, o_addr, o_bytes)
            || byte_ranges_overlap(raw1 as usize, raw1_bytes, o_addr, o_bytes)
        {
            return BLEND_CRV_ERR_INPUT;
        }
    }

    let Some(r0) = (unsafe { crate::checked_slice(raw0, raw0_len) }) else {
        return BLEND_CRV_ERR_INPUT;
    };
    let Some(r1) = (unsafe { crate::checked_slice(raw1, raw1_len) }) else {
        return BLEND_CRV_ERR_INPUT;
    };

    let (pts, needed, lam0, lam1) =
        match solve_blend_pure(r0, r1, k0 as usize, k1 as usize, sign0, sign1) {
            Ok(v) => v,
            Err(code) => return code,
        };

    unsafe {
        ptr::copy_nonoverlapping(pts.as_ptr(), out_pts, needed);
        ptr::write(out_lam0, lam0);
        ptr::write(out_lam1, lam1);
    }
    BLEND_CRV_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn eval_bezier(pts: &[[f64; 3]], t: f64) -> [f64; 3] {
        let mut work = pts.to_vec();
        let n = work.len() - 1;
        for r in 1..=n {
            for i in 0..=(n - r) {
                let p = work[i];
                let q = work[i + 1];
                work[i] = [
                    (1.0 - t) * p[0] + t * q[0],
                    (1.0 - t) * p[1] + t * q[1],
                    (1.0 - t) * p[2] + t * q[2],
                ];
            }
        }
        work[0]
    }

    fn bezier_deriv(pts: &[[f64; 3]], order: usize) -> Vec<[f64; 3]> {
        let mut cur = pts.to_vec();
        for _ in 0..order {
            let deg = (cur.len() - 1) as f64;
            let mut next = Vec::with_capacity(cur.len() - 1);
            for i in 0..(cur.len() - 1) {
                next.push([
                    deg * (cur[i + 1][0] - cur[i][0]),
                    deg * (cur[i + 1][1] - cur[i][1]),
                    deg * (cur[i + 1][2] - cur[i][2]),
                ]);
            }
            cur = next;
        }
        cur
    }

    fn cross(u: [f64; 3], v: [f64; 3]) -> [f64; 3] {
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    }

    fn curvature(d1: [f64; 3], d2: [f64; 3]) -> [f64; 3] {
        let s = norm3(d1);
        let c = cross(cross(d1, d2), d1);
        let denom = s.dpowi(4);
        [c[0] / denom, c[1] / denom, c[2] / denom]
    }

    #[test]
    fn plan_pick_faces_other_curve_and_falls_back_when_orthogonal() {
        // Regression (Issue #44): line (0,0)-(10,0) picked at x=7 with second pick at x=-5.
        // Outward tangent toward x=-5 is -x, so keep [7, 10] with outward_sign=-1.0
        // (even though [0, 7] is the longer side).
        assert_eq!(
            plan_pick_pure(
                0.0,
                10.0,
                7.0,
                [7.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [-5.0, 0.0, 0.0],
            ),
            Ok((7.0, 10.0, -1.0, true))
        );
        // Same line picked at x=3 with second pick at x=15 -> +x faces other -> keep [0, 3], +1.
        assert_eq!(
            plan_pick_pure(
                0.0,
                10.0,
                3.0,
                [3.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [15.0, 0.0, 0.0],
            ),
            Ok((0.0, 3.0, 1.0, true))
        );
        // Orthogonal / symmetric pick falls back to the longer side:
        // Near upper end -> keep [0, 0.8], leave in +t.
        assert_eq!(
            plan_pick_pure(
                0.0,
                1.0,
                0.8,
                [0.8, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.8, 5.0, 0.0],
            ),
            Ok((0.0, 0.8, 1.0, true))
        );
        // Near lower end -> keep [0.2, 1.0], leave in -t.
        assert_eq!(
            plan_pick_pure(
                0.0,
                1.0,
                0.2,
                [0.2, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.2, 5.0, 0.0],
            ),
            Ok((0.2, 1.0, -1.0, true))
        );
        // Exact midpoint orthogonal tie-break -> keep [0, 0.5], leave in +t.
        assert_eq!(
            plan_pick_pure(
                0.0,
                1.0,
                0.5,
                [0.5, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.5, 5.0, 0.0],
            ),
            Ok((0.0, 0.5, 1.0, true))
        );
        // Endpoints -> no trim.
        assert_eq!(
            plan_pick_pure(
                2.0,
                5.0,
                2.0,
                [2.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
            ),
            Ok((2.0, 5.0, -1.0, false))
        );
        assert_eq!(
            plan_pick_pure(
                2.0,
                5.0,
                5.0,
                [5.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [-10.0, 0.0, 0.0],
            ),
            Ok((2.0, 5.0, 1.0, false))
        );
        // Out of range / invalid domain / non-finite refused.
        assert_eq!(
            plan_pick_pure(1.0, 1.0, 1.0, [0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]),
            Err(BLEND_CRV_ERR_INPUT)
        );
        assert_eq!(
            plan_pick_pure(0.0, 1.0, 1.1, [0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]),
            Err(BLEND_CRV_ERR_INPUT)
        );
        assert_eq!(
            plan_pick_pure(
                0.0,
                1.0,
                f64::NAN,
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
            ),
            Err(BLEND_CRV_ERR_INPUT)
        );
        assert_eq!(
            plan_pick_pure(
                0.0,
                1.0,
                0.5,
                [f64::NAN, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
            ),
            Err(BLEND_CRV_ERR_INPUT)
        );
    }

    #[test]
    fn plan_same_curve_pick_keeps_middle_and_matches_curve_end_signs() {
        // Interior picks t1 < t2 -> keep [0.2, 0.8], leave t1 in -t, enter t2 in -t.
        assert_eq!(
            plan_same_curve_pick_pure(0.0, 1.0, 0.2, 0.8),
            Ok((0.2, 0.8, -1.0, -1.0, true))
        );
        // Reversed order t1 > t2 -> keep [0.2, 0.8], leave t1 in +t, enter t2 in +t.
        assert_eq!(
            plan_same_curve_pick_pure(0.0, 1.0, 0.8, 0.2),
            Ok((0.2, 0.8, 1.0, 1.0, true))
        );
        // Full-domain endpoints -> no trim needed.
        assert_eq!(
            plan_same_curve_pick_pure(0.0, 1.0, 0.0, 1.0),
            Ok((0.0, 1.0, -1.0, -1.0, false))
        );
        // Coincident picks refused as degenerate.
        assert_eq!(
            plan_same_curve_pick_pure(0.0, 1.0, 0.4, 0.4),
            Err(BLEND_CRV_ERR_DEGENERATE)
        );
    }

    #[test]
    fn g2_curve_to_curve_and_curve_to_point_match_exact_curvature() {
        // Circle of radius 2 at angle t = 0: P=(2,0,0), D1=(0,2,0), D2=(-2,0,0)
        // kappa = (-0.5, 0, 0).
        let raw0 = [2.0, 0.0, 0.0, 0.0, 2.0, 0.0, -2.0, 0.0, 0.0];
        let target = [6.0, 4.0, 1.0];

        // Curve-to-point G2 (k0=2, k1=0 -> degree 3, 4 control points).
        let (pts_flat, needed, lam0, lam1) =
            solve_blend_pure(&raw0, &target, 2, 0, 1.0, 1.0).unwrap();
        assert_eq!(needed, 12);
        assert!((lam1 - 1.0).abs() < 1e-15);
        assert!(lam0 > 0.0);
        let pts: Vec<[f64; 3]> = (0..4)
            .map(|i| [pts_flat[i * 3], pts_flat[i * 3 + 1], pts_flat[i * 3 + 2]])
            .collect();
        let p0 = eval_bezier(&pts, 0.0);
        let p1 = eval_bezier(&pts, 1.0);
        assert!(norm3([p0[0] - 2.0, p0[1], p0[2]]) < 1e-12);
        assert!(norm3([p1[0] - 6.0, p1[1] - 4.0, p1[2] - 1.0]) < 1e-12);
        let d1_0 = eval_bezier(&bezier_deriv(&pts, 1), 0.0);
        let d2_0 = eval_bezier(&bezier_deriv(&pts, 2), 0.0);
        let k_blend = curvature(d1_0, d2_0);
        let k_expected = curvature([0.0, 2.0, 0.0], [-2.0, 0.0, 0.0]);
        assert!(
            norm3([
                k_blend[0] - k_expected[0],
                k_blend[1] - k_expected[1],
                k_blend[2] - k_expected[2],
            ]) < 1e-12
        );

        // Curve-to-curve G2 with negative orientation on curve 2 (sign1 = -1.0).
        let raw1 = [8.0, 0.0, 0.0, 0.0, -3.0, 0.0, -3.0, 0.0, 0.0];
        let (pts2_flat, needed2, _, _) = solve_blend_pure(&raw0, &raw1, 2, 2, 1.0, -1.0).unwrap();
        assert_eq!(needed2, 18); // degree 5 -> 6 points
        let pts2: Vec<[f64; 3]> = (0..6)
            .map(|i| [pts2_flat[i * 3], pts2_flat[i * 3 + 1], pts2_flat[i * 3 + 2]])
            .collect();
        let d1_end = eval_bezier(&bezier_deriv(&pts2, 1), 1.0);
        let d2_end = eval_bezier(&bezier_deriv(&pts2, 2), 1.0);
        let k_end = curvature(d1_end, d2_end);
        // sign1=-1 flips D1 to (0,+3,0) while D2 stays (-3,0,0) -> curvature is unchanged.
        let k_exp1 = curvature([0.0, 3.0, 0.0], [-3.0, 0.0, 0.0]);
        assert!(
            norm3([
                k_end[0] - k_exp1[0],
                k_end[1] - k_exp1[1],
                k_end[2] - k_exp1[2],
            ]) < 1e-12
        );
    }

    /// MEASURED (reference BlendCrv continuity matrix): per-end continuity k
    /// (Position=0 .. G4=4) gives (k0+1)+(k1+1) control points and degree = points-1,
    /// one Bezier span. Every one of the 25 pairs is checked: the point count, both end
    /// points, every matched derivative (scaled by lam^j), and that derivative k0+1 is NOT
    /// forced to match (generic input) -- so an over- or under-degree solve fails.
    #[test]
    fn all_25_continuity_pairs_follow_the_measured_point_count_rule() {
        // Generic, non-degenerate derivative stacks up to order 4 at each end.
        let a_full: [f64; 15] = [
            10.0, 0.0, 0.0, 3.0, 0.5, 0.2, -1.0, 2.0, 0.3, 0.7, -0.4, 1.1, 0.9, 0.6, -0.8,
        ];
        let b_full: [f64; 15] = [
            15.0, 5.0, 0.0, 0.4, 2.5, -0.3, 1.5, -0.6, 0.2, -0.5, 0.8, 0.4, 0.3, -1.2, 0.7,
        ];
        for k0 in 0..=4usize {
            for k1 in 0..=4usize {
                let raw0 = &a_full[..3 * (k0 + 1)];
                let raw1 = &b_full[..3 * (k1 + 1)];
                let (flat, needed, lam0, lam1) =
                    solve_blend_pure(raw0, raw1, k0, k1, 1.0, 1.0).unwrap();
                let n_pts = (k0 + 1) + (k1 + 1);
                assert_eq!(needed, 3 * n_pts, "pair ({k0},{k1})");
                let pts: Vec<[f64; 3]> = (0..n_pts)
                    .map(|i| [flat[i * 3], flat[i * 3 + 1], flat[i * 3 + 2]])
                    .collect();
                let degree = pts.len() - 1;
                assert_eq!(degree, k0 + k1 + 1, "pair ({k0},{k1})");
                for (end, k, full, lam, t) in
                    [(0, k0, &a_full, lam0, 0.0), (1, k1, &b_full, lam1, 1.0)]
                {
                    for j in 0..=k {
                        let d = if j == 0 {
                            eval_bezier(&pts, t)
                        } else {
                            eval_bezier(&bezier_deriv(&pts, j), t)
                        };
                        let s = lam.dpowi(j as i32);
                        for c in 0..3 {
                            let want = full[j * 3 + c] * s;
                            assert!(
                                (d[c] - want).abs() <= 1e-8 * (1.0 + want.abs()),
                                "pair ({k0},{k1}) end {end} derivative {j}"
                            );
                        }
                    }
                }
                // Derivative k0+1 at the start is free: with generic input it differs.
                if k0 < 4 {
                    let j = k0 + 1;
                    let d = eval_bezier(&bezier_deriv(&pts, j), 0.0);
                    let s = lam0.dpowi(j as i32);
                    let off: f64 = (0..3).map(|c| (d[c] - a_full[j * 3 + c] * s).abs()).sum();
                    assert!(off > 1e-6, "pair ({k0},{k1}) over-constrained start");
                }
            }
        }
    }

    /// MEASURED fixture: line A ends at (10,0,0) heading +X, line B starts at (15,5,0)
    /// heading +Y. Curvature/Curvature -> degree 5, 6 points; the first 3 points sit on
    /// A's line and the last 3 on B's line; Position/Position is the 2-point chord.
    #[test]
    fn measured_line_fixture_degrees_and_collinear_control_points() {
        let a = [10.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let b = [15.0, 5.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0, 0.0];
        let (flat, needed, _, _) = solve_blend_pure(&a, &b, 2, 2, 1.0, 1.0).unwrap();
        assert_eq!(needed, 18);
        for i in 0..3 {
            assert!(flat[i * 3 + 1].abs() < 1e-12 && flat[i * 3 + 2].abs() < 1e-12);
        }
        for i in 3..6 {
            assert!((flat[i * 3] - 15.0).abs() < 1e-12 && flat[i * 3 + 2].abs() < 1e-12);
        }
        let (flat, needed, _, _) = solve_blend_pure(&a[..3], &b[..3], 0, 0, 1.0, 1.0).unwrap();
        assert_eq!(needed, 6);
        assert_eq!(&flat[..6], &[10.0, 0.0, 0.0, 15.0, 5.0, 0.0]);
    }

    #[test]
    fn ffi_maybe_uninit_outputs_and_error_contracts() {
        // 1. plan_pick with MaybeUninit outputs (facing other_pt at x=-5 from x=7).
        let pick_pt = [7.0, 0.0, 0.0];
        let tangent = [1.0, 0.0, 0.0];
        let other_pt = [-5.0, 0.0, 0.0];
        let mut t0 = MaybeUninit::<f64>::uninit();
        let mut t1 = MaybeUninit::<f64>::uninit();
        let mut sign = MaybeUninit::<f64>::uninit();
        let mut needs = MaybeUninit::<u32>::uninit();
        let rc = unsafe {
            narwhal_pure_core_blend_crv_plan_pick(
                0.0,
                10.0,
                7.0,
                pick_pt.as_ptr(),
                tangent.as_ptr(),
                other_pt.as_ptr(),
                t0.as_mut_ptr(),
                t1.as_mut_ptr(),
                sign.as_mut_ptr(),
                needs.as_mut_ptr(),
            )
        };
        assert_eq!(rc, BLEND_CRV_OK);
        unsafe {
            assert_eq!(t0.assume_init(), 7.0);
            assert_eq!(t1.assume_init(), 10.0);
            assert_eq!(sign.assume_init(), -1.0);
            assert_eq!(needs.assume_init(), 1);
        }

        // Overlap between two output pointers is rejected before any write.
        let mut shared = 42.0f64;
        let mut sign_ok = 7.0f64;
        let mut needs_ok = 9u32;
        let rc_ov = unsafe {
            narwhal_pure_core_blend_crv_plan_pick(
                0.0,
                10.0,
                7.0,
                pick_pt.as_ptr(),
                tangent.as_ptr(),
                other_pt.as_ptr(),
                &mut shared,
                &mut shared,
                &mut sign_ok,
                &mut needs_ok,
            )
        };
        assert_eq!(rc_ov, BLEND_CRV_ERR_INPUT);
        assert_eq!(shared, 42.0);
        assert_eq!(sign_ok, 7.0);
        assert_eq!(needs_ok, 9);

        // Input/output overlap is rejected before any write.
        let mut in_out_vec = [7.0, 0.0, 0.0];
        let rc_in_ov = unsafe {
            narwhal_pure_core_blend_crv_plan_pick(
                0.0,
                10.0,
                7.0,
                in_out_vec.as_ptr(),
                tangent.as_ptr(),
                other_pt.as_ptr(),
                in_out_vec.as_mut_ptr(),
                &mut shared,
                &mut sign_ok,
                &mut needs_ok,
            )
        };
        assert_eq!(rc_in_ov, BLEND_CRV_ERR_INPUT);
        assert_eq!(in_out_vec[0], 7.0);

        // Null output pointer is rejected with BLEND_CRV_ERR_OUT.
        let rc_null = unsafe {
            narwhal_pure_core_blend_crv_plan_pick(
                0.0,
                10.0,
                7.0,
                pick_pt.as_ptr(),
                tangent.as_ptr(),
                other_pt.as_ptr(),
                ptr::null_mut(),
                t1.as_mut_ptr(),
                sign.as_mut_ptr(),
                needs.as_mut_ptr(),
            )
        };
        assert_eq!(rc_null, BLEND_CRV_ERR_OUT);

        // 2. plan_same_curve_pick with MaybeUninit outputs.
        let mut s_t0 = MaybeUninit::<f64>::uninit();
        let mut s_t1 = MaybeUninit::<f64>::uninit();
        let mut s_s1 = MaybeUninit::<f64>::uninit();
        let mut s_s2 = MaybeUninit::<f64>::uninit();
        let mut s_need = MaybeUninit::<u32>::uninit();
        let rc_same = unsafe {
            narwhal_pure_core_blend_crv_plan_same_curve_pick(
                0.0,
                10.0,
                2.0,
                8.0,
                s_t0.as_mut_ptr(),
                s_t1.as_mut_ptr(),
                s_s1.as_mut_ptr(),
                s_s2.as_mut_ptr(),
                s_need.as_mut_ptr(),
            )
        };
        assert_eq!(rc_same, BLEND_CRV_OK);
        unsafe {
            assert_eq!(s_t0.assume_init(), 2.0);
            assert_eq!(s_t1.assume_init(), 8.0);
            assert_eq!(s_s1.assume_init(), -1.0);
            assert_eq!(s_s2.assume_init(), -1.0);
            assert_eq!(s_need.assume_init(), 1);
        }

        // 3. solve with MaybeUninit buffer, short buffer refusal, and input/output overlap refusal.
        let raw0 = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let raw1 = [5.0, 2.0, 0.0];
        let mut short_out = [MaybeUninit::<f64>::uninit(); 6]; // needs 9 for k0=1, k1=0
        let mut lam0 = MaybeUninit::<f64>::uninit();
        let mut lam1 = MaybeUninit::<f64>::uninit();
        let rc_short = unsafe {
            narwhal_pure_core_blend_crv_solve(
                raw0.as_ptr(),
                raw0.len(),
                raw1.as_ptr(),
                raw1.len(),
                1,
                0,
                1.0,
                1.0,
                short_out.as_mut_ptr().cast::<f64>(),
                short_out.len(),
                lam0.as_mut_ptr(),
                lam1.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, BLEND_CRV_ERR_OUT);

        let mut ok_out = [MaybeUninit::<f64>::uninit(); 9];
        let rc_ok = unsafe {
            narwhal_pure_core_blend_crv_solve(
                raw0.as_ptr(),
                raw0.len(),
                raw1.as_ptr(),
                raw1.len(),
                1,
                0,
                1.0,
                1.0,
                ok_out.as_mut_ptr().cast::<f64>(),
                ok_out.len(),
                lam0.as_mut_ptr(),
                lam1.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, BLEND_CRV_OK);
        unsafe {
            assert_eq!(ok_out[0].assume_init(), 0.0);
            assert_eq!(ok_out[6].assume_init(), 5.0);
            assert_eq!(ok_out[7].assume_init(), 2.0);
            assert!(lam0.assume_init() > 0.0);
            assert_eq!(lam1.assume_init(), 1.0);
        }

        // Input/output overlap refused before touching buffer.
        let mut alias_buf = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 9.0, 9.0, 9.0];
        let mut l0 = -5.0;
        let mut l1 = -6.0;
        let rc_alias = unsafe {
            narwhal_pure_core_blend_crv_solve(
                alias_buf.as_ptr(),
                6,
                raw1.as_ptr(),
                raw1.len(),
                1,
                0,
                1.0,
                1.0,
                alias_buf.as_mut_ptr(),
                alias_buf.len(),
                &mut l0,
                &mut l1,
            )
        };
        assert_eq!(rc_alias, BLEND_CRV_ERR_INPUT);
        assert_eq!(alias_buf[6], 9.0);
        assert_eq!(l0, -5.0);
        assert_eq!(l1, -6.0);
    }
}
