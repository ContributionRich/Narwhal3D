//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure deterministic planning for ExtrudeCrv and ExtrudeSrf options:
//! - two-point Direction normalization;
//! - SetBasePoint signed projection distance.
//!
//! No document geometry is owned here; all FFI slices are validated before
//! forming Rust references and no output is written on error.

use std::mem::MaybeUninit;

const EXTRUDE_PLAN_ABI_VERSION: u32 = 1;
const DIR_EPS: f64 = 1e-12;

pub const ERR_OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
pub const ERR_DEGENERATE: i32 = -4;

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

/// The unit normal of the plane a curve lies in, from points sampled along it (Newell's
/// method over the closed point loop), or `None` when the points are not planar within
/// `max(1e-7, extent * 1e-6)` or are collinear. Open planar curves have a plane too, so
/// ExtrudeCrv extrudes them perpendicular to it (MEASURED commands/extrudecrv.htm: the
/// default direction is the curve-plane normal; only a non-planar curve uses the CPlane).
pub fn curve_plane_normal(points: &[[f64; 3]]) -> Option<[f64; 3]> {
    if points.len() < 3 || points.iter().any(|p| !vec3_finite(*p)) {
        return None;
    }
    let mut n = [0.0; 3];
    for (i, a) in points.iter().enumerate() {
        let b = points[(i + 1) % points.len()];
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let o = points[0];
    let extent = points
        .iter()
        .map(|p| {
            dot3(
                [p[0] - o[0], p[1] - o[1], p[2] - o[2]],
                [p[0] - o[0], p[1] - o[1], p[2] - o[2]],
            )
            .sqrt()
        })
        .fold(0.0_f64, f64::max);
    let len = dot3(n, n).sqrt();
    // Collinear points enclose (almost) no area: no plane.
    if !len.is_finite() || len <= 1e-9 * extent * extent || len <= DIR_EPS {
        return None;
    }
    let unit = [n[0] / len, n[1] / len, n[2] / len];
    let tol = (extent * 1e-6).max(1e-7);
    points
        .iter()
        .all(|p| dot3([p[0] - o[0], p[1] - o[1], p[2] - o[2]], unit).abs() <= tol)
        .then_some(unit)
}

/// The direction a curve extrudes along when none was picked: its plane normal turned to the
/// positive `cplane_z` side (a perpendicular one keeps its sign), else `cplane_z`.
pub fn default_direction(normal: Option<[f64; 3]>, cplane_z: [f64; 3]) -> Result<[f64; 3], i32> {
    if !vec3_finite(cplane_z) || normal.is_some_and(|n| !vec3_finite(n)) {
        return Err(ERR_INVALID);
    }
    Ok(match normal {
        None => cplane_z,
        Some(n) if dot3(n, cplane_z) < -1e-9 => [-n[0], -n[1], -n[2]],
        Some(n) => n,
    })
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

/// `default_direction`; a null `normal` is a curve without a plane.
///
/// # Safety
/// `normal` is null or points to 3 initialized `f64` values, `cplane_z` points to 3, and
/// `out_dir` points to 3 writable `f64` values not overlapping inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_default_direction_v1(
    normal: *const f64,
    cplane_z: *const f64,
    out_dir: *mut f64,
) -> i32 {
    if spans_overlap(cplane_z, 3, out_dir, 3)
        || (!normal.is_null() && spans_overlap(normal, 3, out_dir, 3))
    {
        return ERR_INVALID;
    }
    let n = if normal.is_null() {
        None
    } else {
        match unsafe { crate::checked_slice(normal, 3) } {
            Some(n) => Some([n[0], n[1], n[2]]),
            None => return ERR_INVALID,
        }
    };
    let Some(z) = (unsafe { crate::checked_slice(cplane_z, 3) }) else {
        return ERR_INVALID;
    };
    let Some(out) = (unsafe { checked_uninit_slice_mut(out_dir, 3) }) else {
        return ERR_INVALID;
    };
    match default_direction(n, [z[0], z[1], z[2]]) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_detmath::DetMath;

    #[test]
    fn default_direction_faces_the_cplane_and_keeps_a_perpendicular_normal() {
        let z = [0.0, 0.0, 1.0];
        assert_eq!(
            default_direction(None, [0.0, -1.0, 0.0]),
            Ok([0.0, -1.0, 0.0])
        );
        assert_eq!(
            default_direction(Some([0.0, 0.6, -0.8]), z),
            Ok([0.0, -0.6, 0.8])
        );
        assert_eq!(
            default_direction(Some([0.0, 0.6, 0.8]), z),
            Ok([0.0, 0.6, 0.8])
        );
        assert_eq!(
            default_direction(Some([-1.0, 0.0, 0.0]), z),
            Ok([-1.0, 0.0, 0.0])
        );
        assert_eq!(
            default_direction(Some([f64::NAN, 0.0, 0.0]), z),
            Err(ERR_INVALID)
        );
        assert_eq!(
            default_direction(None, [f64::INFINITY, 0.0, 0.0]),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn curve_plane_normal_is_the_profile_plane_not_world_z() {
        let circle = |f: &dyn Fn(f64, f64) -> [f64; 3]| -> Vec<[f64; 3]> {
            (0..32)
                .map(|i| {
                    let t = i as f64 / 32.0 * std::f64::consts::TAU;
                    f(2.0 * t.dcos(), 2.0 * t.dsin())
                })
                .collect()
        };
        // Front (world XZ) circle: normal along Y.
        let n = curve_plane_normal(&circle(&|a, b| [a, 3.0, b])).unwrap();
        assert!(
            n[0].abs() < 1e-12 && (n[1].abs() - 1.0).abs() < 1e-12 && n[2].abs() < 1e-12,
            "{n:?}"
        );
        // Right (world YZ) open polyline: normal along X.
        let n = curve_plane_normal(&[[1.0, 0.0, 0.0], [1.0, 4.0, 0.0], [1.0, 4.0, 2.0]]).unwrap();
        assert!((n[0].abs() - 1.0).abs() < 1e-12, "{n:?}");
        // Top circle: along Z.
        let n = curve_plane_normal(&circle(&|a, b| [a, b, 0.0])).unwrap();
        assert!((n[2] - 1.0).abs() < 1e-12, "{n:?}");
        // Non-planar (a helix-like loop) and collinear points have no plane.
        assert_eq!(curve_plane_normal(&circle(&|a, b| [a, b, a * b])), None);
        assert_eq!(
            curve_plane_normal(&[[0.0; 3], [1.0, 1.0, 1.0], [2.0, 2.0, 2.0]]),
            None
        );
    }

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
    fn c_abi_validates_buffers_and_aliasing() {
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
    }
}
