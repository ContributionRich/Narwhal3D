//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure deterministic planning for ExtrudeCrv and ExtrudeSrf options:
//! - two-point Direction normalization;
//! - SetBasePoint signed projection distance;
//! - ToBoundary over-extrusion span calculation;
//! - SplitAtTangents NURBS knot-split selection.
//!
//! No document geometry is owned here; all FFI slices are validated before
//! forming Rust references and no output is written on error (except required
//! length on `ERR_SHORT_BUFFER`).

use std::mem::MaybeUninit;

const EXTRUDE_PLAN_ABI_VERSION: u32 = 1;
const MAX_KNOTS: usize = 65_536;
const DIR_EPS: f64 = 1e-12;
const BOUNDARY_EPS: f64 = 1e-9;

pub const ERR_OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
pub const ERR_SHORT_BUFFER: i32 = -2;
pub const ERR_BOTH_SIDES: i32 = -3;
pub const ERR_DEGENERATE: i32 = -4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoundarySpan {
    pub sign: f64,
    pub signed_over_distance: f64,
    pub boundary_min_t: f64,
    pub boundary_max_t: f64,
}

fn vec3_finite(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize3(v: [f64; 3]) -> Result<[f64; 3], i32> {
    if !vec3_finite(v) {
        return Err(ERR_INVALID);
    }
    let len = dot3(v, v).sqrt();
    if !len.is_finite() || len <= DIR_EPS {
        return Err(ERR_DEGENERATE);
    }
    Ok([v[0] / len, v[1] / len, v[2] / len])
}

/// Normalize the direction vector from `base` to `second`.
pub fn direction_from_points(base: [f64; 3], second: [f64; 3]) -> Result<[f64; 3], i32> {
    if !vec3_finite(base) || !vec3_finite(second) {
        return Err(ERR_INVALID);
    }
    normalize3([
        second[0] - base[0],
        second[1] - base[1],
        second[2] - base[2],
    ])
}

/// Compute the signed projection of `point - base` along unit `direction`.
pub fn signed_distance_from_base(
    base: [f64; 3],
    point: [f64; 3],
    direction: [f64; 3],
) -> Result<f64, i32> {
    if !vec3_finite(base) || !vec3_finite(point) {
        return Err(ERR_INVALID);
    }
    let unit = normalize3(direction)?;
    let delta = [point[0] - base[0], point[1] - base[1], point[2] - base[2]];
    let dist = dot3(delta, unit);
    if !dist.is_finite() {
        return Err(ERR_INVALID);
    }
    Ok(dist)
}

fn valid_bounds(min: [f64; 3], max: [f64; 3]) -> bool {
    vec3_finite(min) && vec3_finite(max) && min[0] <= max[0] && min[1] <= max[1] && min[2] <= max[2]
}

fn project_box_interval(min: [f64; 3], max: [f64; 3], unit_dir: [f64; 3]) -> (f64, f64) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &x in &[min[0], max[0]] {
        for &y in &[min[1], max[1]] {
            for &z in &[min[2], max[2]] {
                let t = x * unit_dir[0] + y * unit_dir[1] + z * unit_dir[2];
                if t < lo {
                    lo = t;
                }
                if t > hi {
                    hi = t;
                }
            }
        }
    }
    (lo, hi)
}

fn box_diag(min: [f64; 3], max: [f64; 3]) -> f64 {
    let dx = max[0] - min[0];
    let dy = max[1] - min[1];
    let dz = max[2] - min[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Plan the signed over-extrusion distance needed to strictly cross `boundary`
/// from `source` along `direction` so exact OCCT boolean splitting trims to the
/// boundary cleanly.
///
/// OURS: `ToBoundary` refuses `BothSides=Yes` explicitly (`ERR_BOTH_SIDES`)
/// because a single boundary limits only one side of the extrusion.
pub fn boundary_over_extrude_span(
    source_min: [f64; 3],
    source_max: [f64; 3],
    boundary_min: [f64; 3],
    boundary_max: [f64; 3],
    direction: [f64; 3],
    both: bool,
) -> Result<BoundarySpan, i32> {
    if both {
        return Err(ERR_BOTH_SIDES);
    }
    if !valid_bounds(source_min, source_max) || !valid_bounds(boundary_min, boundary_max) {
        return Err(ERR_INVALID);
    }
    let unit = normalize3(direction)?;
    let (src_lo, src_hi) = project_box_interval(source_min, source_max, unit);
    let (bnd_lo, bnd_hi) = project_box_interval(boundary_min, boundary_max, unit);

    let pos_reach = bnd_hi - src_lo;
    let neg_reach = src_hi - bnd_lo;

    let (sign, reach) = if bnd_hi > src_lo + BOUNDARY_EPS && bnd_lo >= src_lo - BOUNDARY_EPS {
        (1.0, pos_reach)
    } else if bnd_lo < src_hi - BOUNDARY_EPS && bnd_hi <= src_hi + BOUNDARY_EPS {
        (-1.0, neg_reach)
    } else {
        let src_mid = 0.5 * (src_lo + src_hi);
        let bnd_mid = 0.5 * (bnd_lo + bnd_hi);
        if bnd_mid >= src_mid {
            (1.0, pos_reach)
        } else {
            (-1.0, neg_reach)
        }
    };

    if !reach.is_finite() || reach <= BOUNDARY_EPS {
        return Err(ERR_DEGENERATE);
    }

    let diag = box_diag(source_min, source_max).max(box_diag(boundary_min, boundary_max));
    let margin = 1.0_f64.max(0.25 * reach.max(diag));
    let signed_over_distance = sign * (reach + margin);
    if !signed_over_distance.is_finite() {
        return Err(ERR_INVALID);
    }

    Ok(BoundarySpan {
        sign,
        signed_over_distance,
        boundary_min_t: bnd_lo,
        boundary_max_t: bnd_hi,
    })
}

/// Select interior knot parameters at which to split a NURBS profile curve.
///
/// Always splits at G1 kinks (`angle >= angle_tol`). When `split_at_tangents`
/// is true, ALSO splits at tangent-continuous interior span joints whose knot
/// multiplicity is at least `max(1, degree - 1)` (OURS: C1/C0-G1 joints between
/// smooth spans become joined lateral faces without shattering simple interior
/// cubic knots).
#[allow(clippy::too_many_arguments)]
pub fn select_tangent_split_knots(
    degree: usize,
    t0: f64,
    t1: f64,
    knots: &[f64],
    mults: &[u32],
    left_tangents: &[[f64; 3]],
    right_tangents: &[[f64; 3]],
    angle_tol: f64,
    split_at_tangents: bool,
) -> Result<Vec<f64>, i32> {
    if degree == 0
        || !t0.is_finite()
        || !t1.is_finite()
        || t0 >= t1
        || !angle_tol.is_finite()
        || angle_tol <= 0.0
        || knots.len() > MAX_KNOTS
        || knots.len() != mults.len()
        || knots.len() != left_tangents.len()
        || knots.len() != right_tangents.len()
    {
        return Err(ERR_INVALID);
    }

    let min_tangent_mult = degree.saturating_sub(1).max(1) as u32;
    let mut out: Vec<f64> = Vec::new();
    for i in 0..knots.len() {
        let u = knots[i];
        if !u.is_finite() {
            return Err(ERR_INVALID);
        }
        if !(t0 < u && u < t1) {
            continue;
        }
        let left = normalize3(left_tangents[i])?;
        let right = normalize3(right_tangents[i])?;
        let cos_angle = dot3(left, right).clamp(-1.0, 1.0);
        let angle = cos_angle.acos();
        let is_kink = angle >= angle_tol;
        let is_tangent_joint = split_at_tangents && !is_kink && mults[i] >= min_tangent_mult;
        if (is_kink || is_tangent_joint) && out.last().is_none_or(|prev| (u - *prev).abs() > 1e-12)
        {
            out.push(u);
        }
    }
    out.sort_by(|a, b| a.total_cmp(b));
    out.dedup_by(|a, b| (*a - *b).abs() <= 1e-12);
    Ok(out)
}

fn spans_overlap<A, B>(a: *const A, a_len: usize, b: *const B, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_start = a as usize;
    let b_start = b as usize;
    let Some(a_bytes) = a_len.checked_mul(std::mem::size_of::<A>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(std::mem::size_of::<B>()) else {
        return true;
    };
    let Some(a_end) = a_start.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_bytes) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

unsafe fn checked_uninit_slice_mut<'a, T>(
    ptr: *mut T,
    len: usize,
) -> Option<&'a mut [MaybeUninit<T>]> {
    if len == 0 {
        return Some(&mut []);
    }
    if !crate::raw_span_is_valid(ptr.cast_const(), len) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts_mut(ptr.cast::<MaybeUninit<T>>(), len) })
}

#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_extrude_plan_abi() -> u32 {
    EXTRUDE_PLAN_ABI_VERSION
}

/// Normalize the direction from 3D point `base` to `second`.
///
/// # Safety
/// `base` and `second` must point to 3 initialized `f64` values; `out_dir` must
/// point to 3 writable `f64` values not overlapping inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_direction_v1(
    base: *const f64,
    second: *const f64,
    out_dir: *mut f64,
) -> i32 {
    if spans_overlap(base, 3, out_dir, 3) || spans_overlap(second, 3, out_dir, 3) {
        return ERR_INVALID;
    }
    let Some(a) = (unsafe { crate::checked_slice(base, 3) }) else {
        return ERR_INVALID;
    };
    let Some(b) = (unsafe { crate::checked_slice(second, 3) }) else {
        return ERR_INVALID;
    };
    let Some(out) = (unsafe { checked_uninit_slice_mut(out_dir, 3) }) else {
        return ERR_INVALID;
    };
    match direction_from_points([a[0], a[1], a[2]], [b[0], b[1], b[2]]) {
        Ok(dir) => {
            for i in 0..3 {
                out[i].write(dir[i]);
            }
            ERR_OK
        }
        Err(code) => code,
    }
}

/// Compute signed projection of `point - base` along `direction`.
///
/// # Safety
/// `base`, `point`, and `direction` must point to 3 initialized `f64` values;
/// `out_dist` must point to 1 writable `f64` not overlapping inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_signed_distance_v1(
    base: *const f64,
    point: *const f64,
    direction: *const f64,
    out_dist: *mut f64,
) -> i32 {
    if spans_overlap(base, 3, out_dist, 1)
        || spans_overlap(point, 3, out_dist, 1)
        || spans_overlap(direction, 3, out_dist, 1)
    {
        return ERR_INVALID;
    }
    let Some(b) = (unsafe { crate::checked_slice(base, 3) }) else {
        return ERR_INVALID;
    };
    let Some(p) = (unsafe { crate::checked_slice(point, 3) }) else {
        return ERR_INVALID;
    };
    let Some(d) = (unsafe { crate::checked_slice(direction, 3) }) else {
        return ERR_INVALID;
    };
    let Some(out) = (unsafe { checked_uninit_slice_mut(out_dist, 1) }) else {
        return ERR_INVALID;
    };
    match signed_distance_from_base([b[0], b[1], b[2]], [p[0], p[1], p[2]], [d[0], d[1], d[2]]) {
        Ok(dist) => {
            out[0].write(dist);
            ERR_OK
        }
        Err(code) => code,
    }
}

/// Compute over-extrusion span from `src_bounds` (6 f64: min xyz, max xyz) to
/// `bnd_bounds` (6 f64) along `direction` (3 f64). Writes 4 f64 values into
/// `out_span`: `[sign, signed_over_distance, bnd_min_t, bnd_max_t]`.
///
/// # Safety
/// Input spans must be initialized; `out_span` must point to 4 writable `f64`
/// values not overlapping inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_boundary_span_v1(
    src_bounds: *const f64,
    bnd_bounds: *const f64,
    direction: *const f64,
    both: u32,
    out_span: *mut f64,
) -> i32 {
    if spans_overlap(src_bounds, 6, out_span, 4)
        || spans_overlap(bnd_bounds, 6, out_span, 4)
        || spans_overlap(direction, 3, out_span, 4)
    {
        return ERR_INVALID;
    }
    let Some(src) = (unsafe { crate::checked_slice(src_bounds, 6) }) else {
        return ERR_INVALID;
    };
    let Some(bnd) = (unsafe { crate::checked_slice(bnd_bounds, 6) }) else {
        return ERR_INVALID;
    };
    let Some(dir) = (unsafe { crate::checked_slice(direction, 3) }) else {
        return ERR_INVALID;
    };
    let Some(out) = (unsafe { checked_uninit_slice_mut(out_span, 4) }) else {
        return ERR_INVALID;
    };
    match boundary_over_extrude_span(
        [src[0], src[1], src[2]],
        [src[3], src[4], src[5]],
        [bnd[0], bnd[1], bnd[2]],
        [bnd[3], bnd[4], bnd[5]],
        [dir[0], dir[1], dir[2]],
        both != 0,
    ) {
        Ok(span) => {
            out[0].write(span.sign);
            out[1].write(span.signed_over_distance);
            out[2].write(span.boundary_min_t);
            out[3].write(span.boundary_max_t);
            ERR_OK
        }
        Err(code) => code,
    }
}

/// Select interior knot split parameters for NURBS extrusion profiles.
///
/// Supports two-pass sizing: if `out_cap < required`, writes `required` to
/// `*out_len` and returns `ERR_SHORT_BUFFER` without writing `out_knots`.
///
/// # Safety
/// All non-empty input pointers must reference initialized elements; `out_len`
/// must be valid and writable; `out_knots` must be writable for `out_cap`
/// elements and must not overlap inputs or `out_len`.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_split_knots_v1(
    degree: usize,
    t0: f64,
    t1: f64,
    knots: *const f64,
    mults: *const u32,
    left_tangents: *const f64,
    right_tangents: *const f64,
    knot_count: usize,
    angle_tol: f64,
    split_at_tangents: u32,
    out_knots: *mut f64,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if knot_count > MAX_KNOTS {
        return ERR_INVALID;
    }
    let Some(tan_len) = knot_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    let Some(len_slot) = (unsafe { checked_uninit_slice_mut(out_len, 1) }) else {
        return ERR_INVALID;
    };
    if spans_overlap(knots, knot_count, out_knots, out_cap)
        || spans_overlap(mults, knot_count, out_knots, out_cap)
        || spans_overlap(left_tangents, tan_len, out_knots, out_cap)
        || spans_overlap(right_tangents, tan_len, out_knots, out_cap)
        || spans_overlap(out_len, 1, out_knots, out_cap)
        || spans_overlap(knots, knot_count, out_len, 1)
        || spans_overlap(mults, knot_count, out_len, 1)
        || spans_overlap(left_tangents, tan_len, out_len, 1)
        || spans_overlap(right_tangents, tan_len, out_len, 1)
    {
        return ERR_INVALID;
    }
    let Some(k_slice) = (unsafe { crate::checked_slice(knots, knot_count) }) else {
        return ERR_INVALID;
    };
    let Some(m_slice) = (unsafe { crate::checked_slice(mults, knot_count) }) else {
        return ERR_INVALID;
    };
    let Some(l_raw) = (unsafe { crate::checked_slice(left_tangents, tan_len) }) else {
        return ERR_INVALID;
    };
    let Some(r_raw) = (unsafe { crate::checked_slice(right_tangents, tan_len) }) else {
        return ERR_INVALID;
    };
    let left_vecs: Vec<[f64; 3]> = l_raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let right_vecs: Vec<[f64; 3]> = r_raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();

    let selected = match select_tangent_split_knots(
        degree,
        t0,
        t1,
        k_slice,
        m_slice,
        &left_vecs,
        &right_vecs,
        angle_tol,
        split_at_tangents != 0,
    ) {
        Ok(v) => v,
        Err(code) => return code,
    };

    if out_cap < selected.len() {
        len_slot[0].write(selected.len());
        return ERR_SHORT_BUFFER;
    }
    let Some(out_buf) = (unsafe { checked_uninit_slice_mut(out_knots, selected.len()) }) else {
        return ERR_INVALID;
    };
    for (dst, &val) in out_buf.iter_mut().zip(selected.iter()) {
        dst.write(val);
    }
    len_slot[0].write(selected.len());
    ERR_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_from_two_points_normalizes_and_rejects_degenerate() {
        let dir = direction_from_points([0.0, 0.0, 0.0], [1.0, 0.0, 1.0]).unwrap();
        let inv = std::f64::consts::FRAC_1_SQRT_2;
        assert!((dir[0] - inv).abs() < 1e-12);
        assert!(dir[1].abs() < 1e-12);
        assert!((dir[2] - inv).abs() < 1e-12);

        assert_eq!(
            direction_from_points([1.0, 2.0, 3.0], [1.0, 2.0, 3.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            direction_from_points([f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0]),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn signed_distance_measures_from_custom_base_point() {
        let d =
            signed_distance_from_base([0.0, 0.0, 2.0], [10.0, -5.0, 7.0], [0.0, 0.0, 3.0]).unwrap();
        assert!((d - 5.0).abs() < 1e-12);

        let neg =
            signed_distance_from_base([0.0, 0.0, 2.0], [0.0, 0.0, -1.0], [0.0, 0.0, 1.0]).unwrap();
        assert!((neg + 3.0).abs() < 1e-12);

        let oblique =
            signed_distance_from_base([1.0, 0.0, 1.0], [3.0, 0.0, 3.0], [1.0, 0.0, 1.0]).unwrap();
        assert!((oblique - 2.0 * std::f64::consts::SQRT_2).abs() < 1e-12);

        assert_eq!(
            signed_distance_from_base([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn boundary_span_plans_positive_negative_and_refuses_both_sides() {
        let pos = boundary_over_extrude_span(
            [-3.0, -3.0, 0.0],
            [3.0, 3.0, 0.0],
            [-10.0, -10.0, 5.0],
            [10.0, 10.0, 7.0],
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
        assert_eq!(pos.sign, 1.0);
        assert!(pos.signed_over_distance > 7.0);
        assert!((pos.boundary_min_t - 5.0).abs() < 1e-12);
        assert!((pos.boundary_max_t - 7.0).abs() < 1e-12);

        let neg = boundary_over_extrude_span(
            [-3.0, -3.0, 0.0],
            [3.0, 3.0, 0.0],
            [-10.0, -10.0, -6.0],
            [10.0, 10.0, -4.0],
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
        assert_eq!(neg.sign, -1.0);
        assert!(neg.signed_over_distance < -6.0);

        assert_eq!(
            boundary_over_extrude_span(
                [0.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 0.0, 5.0],
                [1.0, 1.0, 5.0],
                [0.0, 0.0, 1.0],
                true,
            ),
            Err(ERR_BOTH_SIDES)
        );
    }

    #[test]
    fn tangent_split_knots_separates_kinks_and_tangent_joints() {
        let knots = [0.0, 0.25, 0.5, 0.75, 1.0];
        let mults = [4, 1, 2, 3, 4];
        let left = [
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let right = [
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0], // simple smooth knot at 0.25 (mult=1)
            [1.0, 0.0, 0.0], // tangent joint at 0.5 (mult=2 >= degree-1)
            [0.0, 1.0, 0.0], // 90-deg kink at 0.75
            [0.0, 1.0, 0.0],
        ];
        let tol = std::f64::consts::PI / 180.0;

        let kinks_only =
            select_tangent_split_knots(3, 0.0, 1.0, &knots, &mults, &left, &right, tol, false)
                .unwrap();
        assert_eq!(kinks_only, vec![0.75]);

        let with_tangents =
            select_tangent_split_knots(3, 0.0, 1.0, &knots, &mults, &left, &right, tol, true)
                .unwrap();
        assert_eq!(with_tangents, vec![0.5, 0.75]);
    }

    #[test]
    fn c_abi_validates_buffers_and_two_pass_short_buffer() {
        assert_eq!(narwhal_pure_core_extrude_plan_abi(), 1);
        let a = [0.0_f64, 0.0, 0.0];
        let b = [0.0_f64, 3.0, 4.0];
        let mut out = [99.0_f64; 3];
        let rc = unsafe {
            narwhal_pure_core_extrude_direction_v1(a.as_ptr(), b.as_ptr(), out.as_mut_ptr())
        };
        assert_eq!(rc, ERR_OK);
        assert!((out[1] - 0.6).abs() < 1e-12 && (out[2] - 0.8).abs() < 1e-12);

        // Overlap rejected without writing.
        let mut aliased = [1.0_f64, 2.0, 3.0];
        let rc_alias = unsafe {
            narwhal_pure_core_extrude_direction_v1(
                aliased.as_ptr(),
                b.as_ptr(),
                aliased.as_mut_ptr(),
            )
        };
        assert_eq!(rc_alias, ERR_INVALID);
        assert_eq!(aliased, [1.0, 2.0, 3.0]);

        // Two-pass short buffer for split knots.
        let knots = [0.5_f64, 0.75];
        let mults = [2_u32, 3];
        let left = [1.0_f64, 0.0, 0.0, 1.0, 0.0, 0.0];
        let right = [1.0_f64, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut small = [42.0_f64; 1];
        let mut req_len = 0_usize;
        let rc_short = unsafe {
            narwhal_pure_core_extrude_split_knots_v1(
                3,
                0.0,
                1.0,
                knots.as_ptr(),
                mults.as_ptr(),
                left.as_ptr(),
                right.as_ptr(),
                2,
                std::f64::consts::PI / 180.0,
                1,
                small.as_mut_ptr(),
                1,
                &mut req_len,
            )
        };
        assert_eq!(rc_short, ERR_SHORT_BUFFER);
        assert_eq!(req_len, 2);
        assert_eq!(small[0], 42.0);

        let mut full = [0.0_f64; 2];
        let rc_ok = unsafe {
            narwhal_pure_core_extrude_split_knots_v1(
                3,
                0.0,
                1.0,
                knots.as_ptr(),
                mults.as_ptr(),
                left.as_ptr(),
                right.as_ptr(),
                2,
                std::f64::consts::PI / 180.0,
                1,
                full.as_mut_ptr(),
                2,
                &mut req_len,
            )
        };
        assert_eq!(rc_ok, ERR_OK);
        assert_eq!(req_len, 2);
        assert_eq!(full, [0.5, 0.75]);
    }
}
