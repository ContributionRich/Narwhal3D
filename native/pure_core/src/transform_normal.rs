//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure surface-normal axis and constrained displacement math for transform
//! commands (`Move Normal`, `Rotate3D SurfaceNormal`).
//!
//! Computes normalized surface-normal directions, unit rotation-axis endpoints,
//! and signed/projected displacements along a surface normal. Python owns only
//! `rhino3dm`/OCCT surface lookup (`closest_point_on_surface`, `NormalAt`),
//! document transform application (`bridge.transform_geometry`), and Undo.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

const OK: i32 = 0;
const ERR_INVALID: i32 = -1;

/// Minimum normal vector length accepted as a valid direction.
const MIN_NORMAL_LEN: f64 = 1e-12;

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

fn all_finite(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn normalize_normal(raw: [f64; 3], flip: bool) -> Option<[f64; 3]> {
    if !all_finite(raw) {
        return None;
    }
    let sign = if flip { -1.0 } else { 1.0 };
    let nx = raw[0] * sign;
    let ny = raw[1] * sign;
    let nz = raw[2] * sign;
    let len_sq = nx * nx + ny * ny + nz * nz;
    if !len_sq.is_finite() {
        return None;
    }
    let len = len_sq.sqrt();
    if !len.is_finite() || len <= MIN_NORMAL_LEN {
        return None;
    }
    let unit = [nx / len, ny / len, nz / len];
    if !all_finite(unit) {
        return None;
    }
    Some(unit)
}

/// Normalize a surface normal at `origin` and return `(unit_normal, axis_end)`
/// where `axis_end = origin + unit_normal`.
///
/// When `flip` is true (e.g. a reversed Brep face), the normal direction is
/// negated before normalization. Returns `None` if any coordinate is non-finite
/// or the normal is degenerate (`len <= 1e-12`).
pub fn surface_normal_axis(
    origin: [f64; 3],
    raw_normal: [f64; 3],
    flip: bool,
) -> Option<([f64; 3], [f64; 3])> {
    if !all_finite(origin) {
        return None;
    }
    let unit = normalize_normal(raw_normal, flip)?;
    let axis_end = [
        origin[0] + unit[0],
        origin[1] + unit[1],
        origin[2] + unit[2],
    ];
    if !all_finite(axis_end) {
        return None;
    }
    Some((unit, axis_end))
}

/// Compute a signed translation vector `distance * normalize(normal)` along a
/// surface normal.
pub fn normal_displacement_distance(normal: [f64; 3], distance: f64) -> Option<[f64; 3]> {
    if !distance.is_finite() {
        return None;
    }
    let unit = normalize_normal(normal, false)?;
    let delta = [unit[0] * distance, unit[1] * distance, unit[2] * distance];
    if !all_finite(delta) {
        return None;
    }
    Some(delta)
}

/// Compute the translation vector obtained by projecting `target - origin` onto
/// `normalize(normal)`.
pub fn normal_displacement_to_point(
    origin: [f64; 3],
    target: [f64; 3],
    normal: [f64; 3],
) -> Option<[f64; 3]> {
    if !all_finite(origin) || !all_finite(target) {
        return None;
    }
    let unit = normalize_normal(normal, false)?;
    let diff = [
        target[0] - origin[0],
        target[1] - origin[1],
        target[2] - origin[2],
    ];
    if !all_finite(diff) {
        return None;
    }
    let proj = diff[0] * unit[0] + diff[1] * unit[1] + diff[2] * unit[2];
    if !proj.is_finite() {
        return None;
    }
    let delta = [unit[0] * proj, unit[1] * proj, unit[2] * proj];
    if !all_finite(delta) {
        return None;
    }
    Some(delta)
}

/// Compute `(unit_normal, axis_end)` from a surface origin and raw normal across
/// the C ABI.
///
/// Returns `0` on success or `-1` on invalid pointers, overlapping buffers,
/// non-finite inputs, or degenerate normals. Output buffers are untouched on
/// error.
///
/// # Safety
/// `origin` and `raw_normal` must reference 3 initialized `f64` values each.
/// `out_unit_normal` and `out_axis_end` must reference 3 writable `f64` slots
/// each. All four buffers must be disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_surface_normal_axis_v1(
    origin: *const f64,
    raw_normal: *const f64,
    flip: u8,
    out_unit_normal: *mut f64,
    out_axis_end: *mut f64,
) -> i32 {
    if flip > 1 {
        return ERR_INVALID;
    }
    if origin.is_null()
        || raw_normal.is_null()
        || out_unit_normal.is_null()
        || out_axis_end.is_null()
    {
        return ERR_INVALID;
    }
    let Some(origin_slice) = (unsafe { checked_slice(origin, 3) }) else {
        return ERR_INVALID;
    };
    let Some(normal_slice) = (unsafe { checked_slice(raw_normal, 3) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_unit_normal.cast_const(), 3)
        || !raw_span_is_valid(out_axis_end.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    if ranges_overlap(origin, 3, out_unit_normal.cast_const(), 3)
        || ranges_overlap(origin, 3, out_axis_end.cast_const(), 3)
        || ranges_overlap(raw_normal, 3, out_unit_normal.cast_const(), 3)
        || ranges_overlap(raw_normal, 3, out_axis_end.cast_const(), 3)
        || ranges_overlap(
            out_unit_normal.cast_const(),
            3,
            out_axis_end.cast_const(),
            3,
        )
    {
        return ERR_INVALID;
    }
    let Some((unit, axis_end)) = surface_normal_axis(
        [origin_slice[0], origin_slice[1], origin_slice[2]],
        [normal_slice[0], normal_slice[1], normal_slice[2]],
        flip != 0,
    ) else {
        return ERR_INVALID;
    };
    unsafe {
        ptr::copy_nonoverlapping(unit.as_ptr(), out_unit_normal, 3);
        ptr::copy_nonoverlapping(axis_end.as_ptr(), out_axis_end, 3);
    }
    OK
}

/// Compute `distance * normalize(normal)` across the C ABI.
///
/// Returns `0` on success or `-1` on invalid pointers, overlapping buffers,
/// non-finite inputs, or degenerate normals. `out_delta` is untouched on error.
///
/// # Safety
/// `normal` must reference 3 initialized `f64` values and `out_delta` must
/// reference 3 writable `f64` slots. Buffers must be disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_normal_displacement_distance_v1(
    normal: *const f64,
    distance: f64,
    out_delta: *mut f64,
) -> i32 {
    if normal.is_null() || out_delta.is_null() {
        return ERR_INVALID;
    }
    let Some(normal_slice) = (unsafe { checked_slice(normal, 3) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_delta.cast_const(), 3) {
        return ERR_INVALID;
    }
    if ranges_overlap(normal, 3, out_delta.cast_const(), 3) {
        return ERR_INVALID;
    }
    let Some(delta) = normal_displacement_distance(
        [normal_slice[0], normal_slice[1], normal_slice[2]],
        distance,
    ) else {
        return ERR_INVALID;
    };
    unsafe {
        ptr::copy_nonoverlapping(delta.as_ptr(), out_delta, 3);
    }
    OK
}

/// Compute the projection of `target - origin` onto `normalize(normal)` across
/// the C ABI.
///
/// Returns `0` on success or `-1` on invalid pointers, overlapping buffers,
/// non-finite inputs, or degenerate normals. `out_delta` is untouched on error.
///
/// # Safety
/// `origin`, `target`, and `normal` must reference 3 initialized `f64` values
/// each, and `out_delta` must reference 3 writable `f64` slots. `out_delta`
/// must not overlap any input buffer.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_normal_displacement_point_v1(
    origin: *const f64,
    target: *const f64,
    normal: *const f64,
    out_delta: *mut f64,
) -> i32 {
    if origin.is_null() || target.is_null() || normal.is_null() || out_delta.is_null() {
        return ERR_INVALID;
    }
    let Some(origin_slice) = (unsafe { checked_slice(origin, 3) }) else {
        return ERR_INVALID;
    };
    let Some(target_slice) = (unsafe { checked_slice(target, 3) }) else {
        return ERR_INVALID;
    };
    let Some(normal_slice) = (unsafe { checked_slice(normal, 3) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_delta.cast_const(), 3) {
        return ERR_INVALID;
    }
    if ranges_overlap(origin, 3, out_delta.cast_const(), 3)
        || ranges_overlap(target, 3, out_delta.cast_const(), 3)
        || ranges_overlap(normal, 3, out_delta.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    let Some(delta) = normal_displacement_to_point(
        [origin_slice[0], origin_slice[1], origin_slice[2]],
        [target_slice[0], target_slice[1], target_slice[2]],
        [normal_slice[0], normal_slice[1], normal_slice[2]],
    ) else {
        return ERR_INVALID;
    };
    unsafe {
        ptr::copy_nonoverlapping(delta.as_ptr(), out_delta, 3);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq3(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
    }

    #[test]
    fn surface_normal_axis_normalizes_and_flips() {
        let (unit, end) = surface_normal_axis([1.0, 2.0, 3.0], [0.0, 3.0, 4.0], false).unwrap();
        assert!(approx_eq3(unit, [0.0, 0.6, 0.8], 1e-12));
        assert!(approx_eq3(end, [1.0, 2.6, 3.8], 1e-12));

        let (unit_f, end_f) = surface_normal_axis([1.0, 2.0, 3.0], [0.0, 3.0, 4.0], true).unwrap();
        assert!(approx_eq3(unit_f, [0.0, -0.6, -0.8], 1e-12));
        assert!(approx_eq3(end_f, [1.0, 1.4, 2.2], 1e-12));

        // Fully 3D oblique normal (2, -3, 6) has exact norm 7 -> unit (2/7, -3/7, 6/7).
        let (u3, e3) = surface_normal_axis([1.5, -2.0, 4.0], [2.0, -3.0, 6.0], true).unwrap();
        assert!(approx_eq3(u3, [-2.0 / 7.0, 3.0 / 7.0, -6.0 / 7.0], 1e-12));
        assert!(approx_eq3(
            e3,
            [1.5 - 2.0 / 7.0, -2.0 + 3.0 / 7.0, 4.0 - 6.0 / 7.0],
            1e-12
        ));
    }

    #[test]
    fn surface_normal_axis_refuses_zero_and_non_finite() {
        assert!(surface_normal_axis([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], false).is_none());
        assert!(surface_normal_axis([0.0, 0.0, 0.0], [1e-15, 0.0, 0.0], false).is_none());
        assert!(surface_normal_axis([f64::NAN, 0.0, 0.0], [0.0, 0.0, 1.0], false).is_none());
        assert!(surface_normal_axis([0.0, 0.0, 0.0], [0.0, f64::INFINITY, 0.0], false).is_none());
    }

    #[test]
    fn normal_displacement_distance_scales_along_unit_normal() {
        let d = normal_displacement_distance([0.0, 3.0, 4.0], -5.0).unwrap();
        assert!(approx_eq3(d, [0.0, -3.0, -4.0], 1e-12));
        assert!(normal_displacement_distance([0.0, 0.0, 0.0], 2.0).is_none());
        assert!(normal_displacement_distance([0.0, 0.0, 1.0], f64::NAN).is_none());
        // Ported from spike/test_transform_normal_options.py: infinite distance.
        assert!(normal_displacement_distance([0.0, 0.0, 1.0], f64::INFINITY).is_none());
    }

    #[test]
    fn normal_displacement_to_point_projects_onto_normal() {
        // Normal along (0, 3, 4) -> unit (0, 0.6, 0.8).
        // target - origin = (10, 6, 8); dot with unit = 3.6 + 6.4 = 10.0.
        let d = normal_displacement_to_point([1.0, 2.0, 3.0], [11.0, 8.0, 11.0], [0.0, 3.0, 4.0])
            .unwrap();
        assert!(approx_eq3(d, [0.0, 6.0, 8.0], 1e-12));

        // Negative projection
        let d_neg =
            normal_displacement_to_point([0.0, 0.0, 0.0], [5.0, -2.0, 0.0], [0.0, 1.0, 0.0])
                .unwrap();
        assert!(approx_eq3(d_neg, [0.0, -2.0, 0.0], 1e-12));

        // Fully 3D oblique normal (2, -3, 6) (norm 7) with orthogonal component (3, 2, 0):
        // diff = 2*(2, -3, 6) + (3, 2, 0) = (7, -4, 12); projection = (4, -6, 12).
        let d_oblique =
            normal_displacement_to_point([1.5, -2.0, 4.0], [8.5, -6.0, 16.0], [2.0, -3.0, 6.0])
                .unwrap();
        assert!(approx_eq3(d_oblique, [4.0, -6.0, 12.0], 1e-12));

        // Non-finite target refused
        assert!(normal_displacement_to_point(
            [0.0, 0.0, 0.0],
            [f64::INFINITY, 0.0, 0.0],
            [0.0, 0.0, 1.0]
        )
        .is_none());
        // Ported from spike/test_transform_normal_options.py: NaN target component.
        assert!(normal_displacement_to_point(
            [0.0, 0.0, 0.0],
            [1.0, 2.0, f64::NAN],
            [0.0, 0.0, 1.0]
        )
        .is_none());
    }

    #[test]
    fn ffi_surface_normal_axis_roundtrip_and_safety() {
        let origin = [2.0, 3.0, 4.0];
        let raw = [0.0, 0.0, 5.0];
        let mut unit = [99.0; 3];
        let mut end = [99.0; 3];

        let rc = unsafe {
            narwhal_pure_core_surface_normal_axis_v1(
                origin.as_ptr(),
                raw.as_ptr(),
                0,
                unit.as_mut_ptr(),
                end.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        assert!(approx_eq3(unit, [0.0, 0.0, 1.0], 1e-12));
        assert!(approx_eq3(end, [2.0, 3.0, 5.0], 1e-12));

        // Invalid flip flag (> 1) must fail without touching outputs
        let mut sentinel_u = [42.0; 3];
        let mut sentinel_e = [43.0; 3];
        let rc_bad_flip = unsafe {
            narwhal_pure_core_surface_normal_axis_v1(
                origin.as_ptr(),
                raw.as_ptr(),
                2,
                sentinel_u.as_mut_ptr(),
                sentinel_e.as_mut_ptr(),
            )
        };
        assert_eq!(rc_bad_flip, ERR_INVALID);
        assert_eq!(sentinel_u, [42.0; 3]);
        assert_eq!(sentinel_e, [43.0; 3]);

        // Overlapping outputs must fail without touching outputs
        let mut shared = [7.0; 3];
        let rc_overlap = unsafe {
            narwhal_pure_core_surface_normal_axis_v1(
                origin.as_ptr(),
                raw.as_ptr(),
                0,
                shared.as_mut_ptr(),
                shared.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(shared, [7.0; 3]);

        // Null pointer refused
        let rc_null = unsafe {
            narwhal_pure_core_surface_normal_axis_v1(
                ptr::null(),
                raw.as_ptr(),
                0,
                sentinel_u.as_mut_ptr(),
                sentinel_e.as_mut_ptr(),
            )
        };
        assert_eq!(rc_null, ERR_INVALID);
    }

    #[test]
    fn ffi_displacements_roundtrip_and_safety() {
        let origin = [1.0, 2.0, 3.0];
        let target = [4.0, 6.0, 3.0];
        let normal = [0.0, 2.0, 0.0];
        let mut out = [99.0; 3];

        let rc_dist = unsafe {
            narwhal_pure_core_normal_displacement_distance_v1(
                normal.as_ptr(),
                -3.5,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc_dist, OK);
        assert!(approx_eq3(out, [0.0, -3.5, 0.0], 1e-12));

        let rc_pt = unsafe {
            narwhal_pure_core_normal_displacement_point_v1(
                origin.as_ptr(),
                target.as_ptr(),
                normal.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc_pt, OK);
        assert!(approx_eq3(out, [0.0, 4.0, 0.0], 1e-12));

        // Aliasing input and output must fail without modifying buffer
        let mut alias = [0.0, 2.0, 0.0];
        let rc_alias = unsafe {
            narwhal_pure_core_normal_displacement_distance_v1(
                alias.as_ptr(),
                5.0,
                alias.as_mut_ptr(),
            )
        };
        assert_eq!(rc_alias, ERR_INVALID);
        assert_eq!(alias, [0.0, 2.0, 0.0]);
    }

    #[test]
    fn ffi_maybe_uninit_outputs_ok_and_error_paths() {
        use std::mem::MaybeUninit;

        let origin = [1.5, -2.0, 4.0];
        let raw = [2.0, -3.0, 6.0];
        let target = [8.5, -6.0, 16.0];
        let zero = [0.0, 0.0, 0.0];

        // 1. surface_normal_axis_v1: error path with uninit outputs, then OK path.
        let mut uninit_u = MaybeUninit::<[f64; 3]>::uninit();
        let mut uninit_e = MaybeUninit::<[f64; 3]>::uninit();
        let rc_axis_err = unsafe {
            narwhal_pure_core_surface_normal_axis_v1(
                origin.as_ptr(),
                zero.as_ptr(),
                0,
                uninit_u.as_mut_ptr().cast::<f64>(),
                uninit_e.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_axis_err, ERR_INVALID);

        let rc_axis_ok = unsafe {
            narwhal_pure_core_surface_normal_axis_v1(
                origin.as_ptr(),
                raw.as_ptr(),
                1,
                uninit_u.as_mut_ptr().cast::<f64>(),
                uninit_e.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_axis_ok, OK);
        let unit = unsafe { uninit_u.assume_init() };
        let end = unsafe { uninit_e.assume_init() };
        assert!(approx_eq3(unit, [-2.0 / 7.0, 3.0 / 7.0, -6.0 / 7.0], 1e-12));
        assert!(approx_eq3(
            end,
            [1.5 - 2.0 / 7.0, -2.0 + 3.0 / 7.0, 4.0 - 6.0 / 7.0],
            1e-12
        ));

        // 2. normal_displacement_distance_v1: error path with uninit output, then OK path.
        let mut uninit_d = MaybeUninit::<[f64; 3]>::uninit();
        let rc_dist_err = unsafe {
            narwhal_pure_core_normal_displacement_distance_v1(
                raw.as_ptr(),
                f64::NAN,
                uninit_d.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_dist_err, ERR_INVALID);

        let rc_dist_ok = unsafe {
            narwhal_pure_core_normal_displacement_distance_v1(
                raw.as_ptr(),
                7.0,
                uninit_d.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_dist_ok, OK);
        let delta_d = unsafe { uninit_d.assume_init() };
        assert!(approx_eq3(delta_d, [2.0, -3.0, 6.0], 1e-12));

        // 3. normal_displacement_point_v1: error path with uninit output, then OK path.
        let mut uninit_p = MaybeUninit::<[f64; 3]>::uninit();
        let rc_pt_err = unsafe {
            narwhal_pure_core_normal_displacement_point_v1(
                origin.as_ptr(),
                target.as_ptr(),
                zero.as_ptr(),
                uninit_p.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_pt_err, ERR_INVALID);

        let rc_pt_ok = unsafe {
            narwhal_pure_core_normal_displacement_point_v1(
                origin.as_ptr(),
                target.as_ptr(),
                raw.as_ptr(),
                uninit_p.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_pt_ok, OK);
        let delta_p = unsafe { uninit_p.assume_init() };
        assert!(approx_eq3(delta_p, [4.0, -6.0, 12.0], 1e-12));
    }
}
