//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only planar-loop orthonormal basis construction and bulk 3-D to
//! local 2-D projection for `narwhal3d/tessellate.py::plane_basis` and
//! `narwhal3d/tessellate.py::project_to_plane`.
//!
//! Authority: DISPLAY ONLY. Returned bases and projected 2-D rows are viewport
//! preparation samples for planar ear clipping, never authoritative curves,
//! faces, measurements, or manufacturing recipes.
//!
//! OURS: A zero or sub-`1e-15` normal retains the compatibility basis
//! `u = (1, 0, 0)`, `v = (0, 1, 0)`. Non-finite inputs, non-finite outputs,
//! oversized point counts, and invalid/overlapping ABI spans are refused
//! explicitly without partial writes.

use std::mem::size_of;
use std::ptr;

/// Null, misaligned, overflowing, or overlapping ABI pointer/span.
pub const ERR_NULL: i32 = -1;
/// Non-finite input, non-finite intermediate/result, or point count above `MAX_POINTS`.
pub const ERR_INPUT: i32 = -2;
/// Caller-provided output buffer capacity is smaller than required.
pub const ERR_SIZE: i32 = -3;
/// Upper bound on points in one planar display loop (matches `earclip::MAX_POINTS`).
pub const MAX_POINTS: usize = 1 << 20;

const ZERO_NORMAL_TOL: f64 = 1e-15;
const REF_X_SWITCH_ABS: f64 = 0.9;

/// Refusal reasons for display plane-basis and bulk local projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaneLoopError {
    /// At least one input coordinate is NaN or infinite.
    NonFiniteInput,
    /// An intermediate norm or projected coordinate overflowed to non-finite.
    NonFiniteResult,
    /// The point count exceeded `MAX_POINTS`.
    TooManyPoints,
}

fn all_finite_3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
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

/// Construct two orthonormal in-plane axes `(u, v)` for a plane with `normal`.
///
/// Mirrors the existing `ref × n` then `n × u` convention with reference axis
/// `(1, 0, 0)` when `|nx| < 0.9` and `(0, 1, 0)` otherwise.
///
/// OURS: normals with norm `< 1e-15` return `([1.0, 0.0, 0.0], [0.0, 1.0, 0.0])`.
pub fn plane_basis(normal: [f64; 3]) -> Result<([f64; 3], [f64; 3]), PlaneLoopError> {
    if !all_finite_3(normal) {
        return Err(PlaneLoopError::NonFiniteInput);
    }
    let [nx, ny, nz] = normal;
    let ln_sq = nx * nx + ny * ny + nz * nz;
    if !ln_sq.is_finite() {
        return Err(PlaneLoopError::NonFiniteResult);
    }
    let ln = ln_sq.sqrt();
    if !ln.is_finite() {
        return Err(PlaneLoopError::NonFiniteResult);
    }
    if ln < ZERO_NORMAL_TOL {
        // OURS: preserve compatibility zero-normal basis.
        return Ok(([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]));
    }
    let (nx, ny, nz) = (nx / ln, ny / ln, nz / ln);
    let ref_axis = if nx.abs() < REF_X_SWITCH_ABS {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    // u = ref_axis x n
    let ux = ref_axis[1] * nz - ref_axis[2] * ny;
    let uy = ref_axis[2] * nx - ref_axis[0] * nz;
    let uz = ref_axis[0] * ny - ref_axis[1] * nx;
    let lu_sq = ux * ux + uy * uy + uz * uz;
    if !lu_sq.is_finite() {
        return Err(PlaneLoopError::NonFiniteResult);
    }
    let lu = lu_sq.sqrt();
    if !lu.is_finite() || lu == 0.0 {
        return Err(PlaneLoopError::NonFiniteResult);
    }
    let (ux, uy, uz) = (ux / lu, uy / lu, uz / lu);
    // v = n x u
    let vx = ny * uz - nz * uy;
    let vy = nz * ux - nx * uz;
    let vz = nx * uy - ny * ux;
    let u = [ux, uy, uz];
    let v = [vx, vy, vz];
    if !all_finite_3(u) || !all_finite_3(v) {
        return Err(PlaneLoopError::NonFiniteResult);
    }
    Ok((u, v))
}

#[inline]
fn project_one(
    point: [f64; 3],
    origin: [f64; 3],
    u_axis: [f64; 3],
    v_axis: [f64; 3],
) -> Result<[f64; 2], PlaneLoopError> {
    if !all_finite_3(point) {
        return Err(PlaneLoopError::NonFiniteInput);
    }
    let dx = point[0] - origin[0];
    let dy = point[1] - origin[1];
    let dz = point[2] - origin[2];
    let pu = dx * u_axis[0] + dy * u_axis[1] + dz * u_axis[2];
    let pv = dx * v_axis[0] + dy * v_axis[1] + dz * v_axis[2];
    if !pu.is_finite() || !pv.is_finite() {
        return Err(PlaneLoopError::NonFiniteResult);
    }
    Ok([pu, pv])
}

/// Bulk-project 3-D points to in-plane `(u, v)` coordinates relative to `origin`.
pub fn project_to_plane(
    points3d: &[[f64; 3]],
    origin: [f64; 3],
    u_axis: [f64; 3],
    v_axis: [f64; 3],
) -> Result<Vec<[f64; 2]>, PlaneLoopError> {
    if points3d.len() > MAX_POINTS {
        return Err(PlaneLoopError::TooManyPoints);
    }
    if !all_finite_3(origin) || !all_finite_3(u_axis) || !all_finite_3(v_axis) {
        return Err(PlaneLoopError::NonFiniteInput);
    }
    let mut out = Vec::with_capacity(points3d.len());
    for &point in points3d {
        out.push(project_one(point, origin, u_axis, v_axis)?);
    }
    Ok(out)
}

/// Compute display plane basis `[ux, uy, uz, vx, vy, vz]` from `normal[3]`.
///
/// Writes `0` to `out_values` on failure (whenever `out_values` is valid and
/// non-overlapping) and `6` only after publishing all 6 basis values to
/// `out_basis`. On failure, `out_basis` is never modified.
///
/// # Safety
/// `normal` must reference 3 readable `f64` values, `out_basis` must reference
/// 6 exclusively writable `f64` slots (uninitialized storage such as `MaybeUninit`
/// is supported), and `out_values` must reference 1 exclusively writable `u64`
/// slot (uninitialized storage is supported). All three spans must be aligned
/// and mutually non-overlapping.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_display_plane_basis_v1(
    normal: *const f64,
    out_basis: *mut f64,
    out_values: *mut u64,
) -> i32 {
    if !crate::raw_span_is_valid(out_values.cast_const(), 1) {
        return ERR_NULL;
    }
    if !crate::raw_span_is_valid(normal, 3)
        || !crate::raw_span_is_valid(out_basis.cast_const(), 6)
        || ranges_overlap(out_values, 1, normal, 3)
        || ranges_overlap(out_values, 1, out_basis, 6)
        || ranges_overlap(out_basis, 6, normal, 3)
    {
        return ERR_NULL;
    }
    // SAFETY: `out_values` is aligned, non-null, and disjoint from `normal` and
    // `out_basis`; `ptr::write` supports uninitialized caller output storage.
    unsafe {
        ptr::write(out_values, 0);
    }
    let Some(n_slice) = (unsafe { crate::checked_slice(normal, 3) }) else {
        return ERR_NULL;
    };
    let Ok((u, v)) = plane_basis([n_slice[0], n_slice[1], n_slice[2]]) else {
        return ERR_INPUT;
    };
    let basis = [u[0], u[1], u[2], v[0], v[1], v[2]];
    // SAFETY: `out_basis` and `out_values` were validated for alignment,
    // non-null, required span length, and pairwise non-overlap. Publishing via
    // `copy_nonoverlapping` and `ptr::write` avoids forming `&mut [T]` over
    // potentially uninitialized caller storage.
    unsafe {
        ptr::copy_nonoverlapping(basis.as_ptr(), out_basis, 6);
        ptr::write(out_values, 6);
    }
    0
}

/// Bulk-project packed 3-D `points3d` (`point_count * 3` `f64` values) onto
/// the plane `(origin[3], u_axis[3], v_axis[3])` into caller-owned `output`
/// (`output_capacity >= point_count * 2` `f64` values).
///
/// Transactional: validates all inputs, capacities, pointers, and projected
/// finiteness before writing any coordinate to `output`. Sets `*out_points = 0`
/// on failure (whenever `out_points` is valid and non-overlapping) and sets
/// `*out_points = point_count as u64` only after all coordinates are published.
///
/// # Safety
/// Non-empty spans must be live, aligned, and non-overlapping. `origin`,
/// `u_axis`, and `v_axis` each span 3 readable `f64` values. `points3d` spans
/// `point_count * 3` readable `f64` values. `output` spans `output_capacity`
/// exclusively writable `f64` slots (uninitialized storage such as `MaybeUninit`
/// is supported), and `out_points` spans 1 exclusively writable `u64` slot
/// (uninitialized storage is supported).
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_display_project_to_plane_v1(
    points3d: *const f64,
    point_count: usize,
    origin: *const f64,
    u_axis: *const f64,
    v_axis: *const f64,
    output: *mut f64,
    output_capacity: usize,
    out_points: *mut u64,
) -> i32 {
    if !crate::raw_span_is_valid(out_points.cast_const(), 1) {
        return ERR_NULL;
    }
    if !crate::raw_span_is_valid(origin, 3)
        || !crate::raw_span_is_valid(u_axis, 3)
        || !crate::raw_span_is_valid(v_axis, 3)
        || ranges_overlap(out_points, 1, origin, 3)
        || ranges_overlap(out_points, 1, u_axis, 3)
        || ranges_overlap(out_points, 1, v_axis, 3)
    {
        return ERR_NULL;
    }
    if point_count > MAX_POINTS {
        // SAFETY: `out_points` is aligned, non-null, and disjoint from read
        // inputs; `ptr::write` supports uninitialized caller output storage.
        unsafe {
            ptr::write(out_points, 0);
        }
        return ERR_INPUT;
    }
    let in_len = point_count * 3;
    let needed = point_count * 2;
    if !crate::raw_span_is_valid(points3d, in_len)
        || ranges_overlap(out_points, 1, points3d, in_len)
    {
        return ERR_NULL;
    }
    if output_capacity < needed {
        // SAFETY: `out_points` is aligned, non-null, and disjoint from inputs;
        // `output` is not accessed when capacity is insufficient.
        unsafe {
            ptr::write(out_points, 0);
        }
        return ERR_SIZE;
    }
    if !crate::raw_span_is_valid(output.cast_const(), needed)
        || ranges_overlap(out_points, 1, output, needed)
    {
        return ERR_NULL;
    }
    // SAFETY: `out_points` is aligned, non-null, and disjoint from every input
    // and output span.
    unsafe {
        ptr::write(out_points, 0);
    }
    if ranges_overlap(output, needed, points3d, in_len)
        || ranges_overlap(output, needed, origin, 3)
        || ranges_overlap(output, needed, u_axis, 3)
        || ranges_overlap(output, needed, v_axis, 3)
    {
        return ERR_NULL;
    }
    let Some(o_slice) = (unsafe { crate::checked_slice(origin, 3) }) else {
        return ERR_NULL;
    };
    let Some(u_slice) = (unsafe { crate::checked_slice(u_axis, 3) }) else {
        return ERR_NULL;
    };
    let Some(v_slice) = (unsafe { crate::checked_slice(v_axis, 3) }) else {
        return ERR_NULL;
    };
    let Some(pts_slice) = (unsafe { crate::checked_slice(points3d, in_len) }) else {
        return ERR_NULL;
    };

    let o_arr = [o_slice[0], o_slice[1], o_slice[2]];
    let u_arr = [u_slice[0], u_slice[1], u_slice[2]];
    let v_arr = [v_slice[0], v_slice[1], v_slice[2]];
    if !all_finite_3(o_arr) || !all_finite_3(u_arr) || !all_finite_3(v_arr) {
        return ERR_INPUT;
    }

    // Pass 1: validate every point and projected coordinate before writing any output.
    for chunk in pts_slice.chunks_exact(3) {
        if project_one([chunk[0], chunk[1], chunk[2]], o_arr, u_arr, v_arr).is_err() {
            return ERR_INPUT;
        }
    }

    // Pass 2: publish all validated coordinates transactionally via raw `ptr::write`
    // without forming `&mut [f64]` over potentially uninitialized caller storage.
    for (idx, chunk) in pts_slice.chunks_exact(3).enumerate() {
        if let Ok([pu, pv]) = project_one([chunk[0], chunk[1], chunk[2]], o_arr, u_arr, v_arr) {
            let dst_offset = idx * 2;
            // SAFETY: `output` spans `needed = point_count * 2` aligned, writable
            // `f64` slots disjoint from all inputs and `out_points`, and
            // `dst_offset + 1 < needed`.
            unsafe {
                ptr::write(output.add(dst_offset), pu);
                ptr::write(output.add(dst_offset + 1), pv);
            }
        }
    }
    // SAFETY: `out_points` was validated as aligned, non-null, and disjoint.
    unsafe {
        ptr::write(out_points, point_count as u64);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_control_basis_and_projection() {
        let (u, v) = match plane_basis([0.0, 0.0, 2.0]) {
            Ok(pair) => pair,
            Err(err) => panic!("unexpected error: {err:?}"),
        };
        assert_eq!(u, [0.0, -1.0, 0.0]);
        assert_eq!(v, [1.0, 0.0, 0.0]);

        let projected = match project_to_plane(
            &[[11.0, 22.0, 30.0], [9.0, 20.0, 34.0]],
            [10.0, 20.0, 30.0],
            u,
            v,
        ) {
            Ok(pts) => pts,
            Err(err) => panic!("unexpected error: {err:?}"),
        };
        assert_eq!(projected, vec![[-2.0, 1.0], [0.0, -1.0]]);
    }

    #[test]
    fn zero_normal_retains_ours_compatibility_basis() {
        assert_eq!(
            plane_basis([0.0, 0.0, 0.0]),
            Ok(([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]))
        );
        assert_eq!(
            plane_basis([1e-16, 0.0, 0.0]),
            Ok(([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]))
        );
    }

    #[test]
    fn c_abi_accepts_maybe_uninit_outputs_and_preserves_sentinels() {
        use std::mem::MaybeUninit;

        let normal = [0.0_f64, 0.0, 2.0];
        let mut basis = [MaybeUninit::<f64>::uninit(); 6];
        let mut count = MaybeUninit::<u64>::uninit();
        let rc = unsafe {
            narwhal_pure_core_display_plane_basis_v1(
                normal.as_ptr(),
                basis.as_mut_ptr().cast::<f64>(),
                count.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(unsafe { count.assume_init() }, 6);
        assert_eq!(
            basis.map(|v| unsafe { v.assume_init() }),
            [0.0, -1.0, 0.0, 1.0, 0.0, 0.0]
        );

        let pts = [11.0_f64, 22.0, 30.0, 9.0, 20.0, 34.0];
        let origin = [10.0_f64, 20.0, 30.0];
        let u = [0.0_f64, -1.0, 0.0];
        let v = [1.0_f64, 0.0, 0.0];
        let mut out = [MaybeUninit::<f64>::uninit(); 4];
        let mut out_pts = MaybeUninit::<u64>::uninit();
        let rc = unsafe {
            narwhal_pure_core_display_project_to_plane_v1(
                pts.as_ptr(),
                2,
                origin.as_ptr(),
                u.as_ptr(),
                v.as_ptr(),
                out.as_mut_ptr().cast::<f64>(),
                out.len(),
                out_pts.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(unsafe { out_pts.assume_init() }, 2);
        assert_eq!(
            out.map(|x| unsafe { x.assume_init() }),
            [-2.0, 1.0, 0.0, -1.0]
        );

        let mut sentinel = [-999.0_f64; 4];
        let mut short_pts = MaybeUninit::<u64>::uninit();
        let rc = unsafe {
            narwhal_pure_core_display_project_to_plane_v1(
                pts.as_ptr(),
                2,
                origin.as_ptr(),
                u.as_ptr(),
                v.as_ptr(),
                sentinel.as_mut_ptr(),
                3,
                short_pts.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert_eq!(unsafe { short_pts.assume_init() }, 0);
        assert_eq!(sentinel, [-999.0_f64; 4]);
    }
}
