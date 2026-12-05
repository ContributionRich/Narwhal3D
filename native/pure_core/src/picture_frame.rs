//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure arithmetic for Picture frames, UV solving, affine frame transforms,
//! and aspect-locked rectangle sizing (`narwhal3d/picture.py`).
//!
//! All arithmetic preserves the exact operation order of the original Python
//! implementation while enforcing finite/positive/non-overlapping C ABI bounds.

use std::mem::size_of;

const ERR_NULL_OR_LAYOUT: i32 = -1;
const ERR_INPUT: i32 = -2;

/// A 3D point or vector `[x, y, z]`.
pub type Vec3 = [f64; 3];

#[inline]
fn all_finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

#[inline]
fn add3(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn sub3(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot3(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn read_vec3(slice: &[f64]) -> Vec3 {
    [slice[0], slice[1], slice[2]]
}

#[inline]
fn write_vec3(dst: &mut [f64], v: Vec3) {
    dst[0] = v[0];
    dst[1] = v[1];
    dst[2] = v[2];
}

fn spans_overlap(a: *const f64, a_len: usize, b: *const f64, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a0 = a as usize;
    let b0 = b as usize;
    let Some(a1) = a_len
        .checked_mul(size_of::<f64>())
        .and_then(|n| a0.checked_add(n))
    else {
        return true;
    };
    let Some(b1) = b_len
        .checked_mul(size_of::<f64>())
        .and_then(|n| b0.checked_add(n))
    else {
        return true;
    };
    a0 < b1 && b0 < a1
}

/// Four corners counterclockwise from `origin`: `[o, o + u, (o + u) + v, o + v]`.
pub fn corners(origin: Vec3, u: Vec3, v: Vec3) -> Option<[Vec3; 4]> {
    if !all_finite(&origin) || !all_finite(&u) || !all_finite(&v) {
        return None;
    }
    let c0 = origin;
    let c1 = add3(origin, u);
    // Keep exact left-associative `(o + u) + v` order from Python `_add(_add(o, u), v)`.
    let c2 = add3(c1, v);
    let c3 = add3(origin, v);
    let out = [c0, c1, c2, c3];
    if !out.iter().flatten().all(|x| x.is_finite()) {
        return None;
    }
    Some(out)
}

/// Texture coordinates `(u, v)` of world point `p` solved against frame `(origin, u, v)`.
///
/// Exact even for sheared or reversed-axis frames. Returns `[0.0, 0.0]` when the frame is
/// singular (`|det| <= 1e-300`). Returns `None` on non-finite inputs or arithmetic overflow.
pub fn uv_of(origin: Vec3, u: Vec3, v: Vec3, p: Vec3) -> Option<[f64; 2]> {
    if !all_finite(&origin) || !all_finite(&u) || !all_finite(&v) || !all_finite(&p) {
        return None;
    }
    let d = sub3(p, origin);
    let uu = dot3(u, u);
    let vv = dot3(v, v);
    let uv = dot3(u, v);
    let det = uu * vv - uv * uv;
    if !det.is_finite() {
        return None;
    }
    if det.abs() <= 1e-300 {
        return Some([0.0, 0.0]);
    }
    let du = dot3(d, u);
    let dv = dot3(d, v);
    let su = (du * vv - dv * uv) / det;
    let sv = (dv * uu - du * uv) / det;
    if !su.is_finite() || !sv.is_finite() {
        return None;
    }
    Some([su, sv])
}

/// Transform `origin` as a point and `u`, `v` as vectors by 4x4 row-major matrix `rows`.
pub fn transform_frame(origin: Vec3, u: Vec3, v: Vec3, rows: &[f64; 16]) -> Option<[Vec3; 3]> {
    if !all_finite(&origin) || !all_finite(&u) || !all_finite(&v) || !all_finite(rows) {
        return None;
    }
    let mut out_o = [0.0; 3];
    let mut out_u = [0.0; 3];
    let mut out_v = [0.0; 3];
    for r in 0..3 {
        let base = r * 4;
        let (m0, m1, m2, m3) = (rows[base], rows[base + 1], rows[base + 2], rows[base + 3]);
        out_o[r] = m0 * origin[0] + m1 * origin[1] + m2 * origin[2] + m3;
        out_u[r] = m0 * u[0] + m1 * u[1] + m2 * u[2];
        out_v[r] = m0 * v[0] + m1 * v[1] + m2 * v[2];
    }
    let out = [out_o, out_u, out_v];
    if !out.iter().flatten().all(|x| x.is_finite()) {
        return None;
    }
    Some(out)
}

/// `[width, height, sign_u, sign_v]` of the aspect-locked rectangle reaching `(du, dv)`.
pub fn fit_size(aspect: f64, du: f64, dv: f64) -> Option<[f64; 4]> {
    if !aspect.is_finite() || !du.is_finite() || !dv.is_finite() || aspect <= 0.0 {
        return None;
    }
    let abs_du = du.abs();
    let scaled_dv = dv.abs() * aspect;
    let width = if scaled_dv > abs_du {
        scaled_dv
    } else {
        abs_du
    };
    let height = width / aspect;
    if !width.is_finite() || !height.is_finite() {
        return None;
    }
    let sign_u = if du < 0.0 { -1.0 } else { 1.0 };
    let sign_v = if dv < 0.0 { -1.0 } else { 1.0 };
    Some([width, height, sign_u, sign_v])
}

/// Compute the four corners `[o, o + u, (o + u) + v, o + v]` of a Picture frame.
///
/// `frame` holds 9 `f64` values (`origin[3], u[3], v[3]`); `out` receives 12 `f64` values.
/// Returns `0` on success, `-1` on pointer/length/alignment/overlap failure, `-2` on
/// non-finite input or overflow. No bytes are written to `out` on error.
///
/// # Safety
/// `frame` must reference 9 readable `f64` values and `out` must reference 12 writable
/// `f64` values in disjoint caller-owned buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_picture_corners_v1(
    frame: *const f64,
    frame_len: usize,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if frame_len != 9
        || out_len != 12
        || !crate::raw_span_is_valid(frame, frame_len)
        || !crate::raw_span_is_valid(out.cast_const(), out_len)
        || spans_overlap(frame, frame_len, out.cast_const(), out_len)
    {
        return ERR_NULL_OR_LAYOUT;
    }
    let Some(f) = (unsafe { crate::checked_slice(frame, frame_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    let Some(result) = corners(
        read_vec3(&f[0..3]),
        read_vec3(&f[3..6]),
        read_vec3(&f[6..9]),
    ) else {
        return ERR_INPUT;
    };
    let Some(out_slice) = (unsafe { crate::checked_slice_mut(out, out_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    for (i, pt) in result.into_iter().enumerate() {
        write_vec3(&mut out_slice[i * 3..i * 3 + 3], pt);
    }
    0
}

/// Solve texture coordinates `(u, v)` of world point `p` against a Picture frame.
///
/// `frame` holds 9 `f64` values (`origin[3], u[3], v[3]`), `point` holds 3 `f64` values,
/// and `out` receives 2 `f64` values.
/// Returns `0` on success, `-1` on pointer/length/alignment/overlap failure, `-2` on
/// non-finite input or overflow. No bytes are written to `out` on error.
///
/// # Safety
/// `frame` must reference 9 readable `f64` values, `point` 3 readable `f64` values, and
/// `out` 2 writable `f64` values in disjoint caller-owned buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_picture_uv_of_v1(
    frame: *const f64,
    frame_len: usize,
    point: *const f64,
    point_len: usize,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if frame_len != 9
        || point_len != 3
        || out_len != 2
        || !crate::raw_span_is_valid(frame, frame_len)
        || !crate::raw_span_is_valid(point, point_len)
        || !crate::raw_span_is_valid(out.cast_const(), out_len)
        || spans_overlap(frame, frame_len, out.cast_const(), out_len)
        || spans_overlap(point, point_len, out.cast_const(), out_len)
    {
        return ERR_NULL_OR_LAYOUT;
    }
    let Some(f) = (unsafe { crate::checked_slice(frame, frame_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    let Some(p) = (unsafe { crate::checked_slice(point, point_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    let Some(uv) = uv_of(
        read_vec3(&f[0..3]),
        read_vec3(&f[3..6]),
        read_vec3(&f[6..9]),
        read_vec3(p),
    ) else {
        return ERR_INPUT;
    };
    let Some(out_slice) = (unsafe { crate::checked_slice_mut(out, out_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    out_slice[0] = uv[0];
    out_slice[1] = uv[1];
    0
}

/// Transform a Picture frame by a 4x4 row-major matrix.
///
/// `frame` holds 9 `f64` values (`origin[3], u[3], v[3]`), `rows` holds 16 `f64` values,
/// and `out` receives 9 `f64` values (`new_origin[3], new_u[3], new_v[3]`).
/// Returns `0` on success, `-1` on pointer/length/alignment/overlap failure, `-2` on
/// non-finite input or overflow. No bytes are written to `out` on error.
///
/// # Safety
/// `frame` must reference 9 readable `f64` values, `rows` 16 readable `f64` values, and
/// `out` 9 writable `f64` values in disjoint caller-owned buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_picture_transform_frame_v1(
    frame: *const f64,
    frame_len: usize,
    rows: *const f64,
    rows_len: usize,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if frame_len != 9
        || rows_len != 16
        || out_len != 9
        || !crate::raw_span_is_valid(frame, frame_len)
        || !crate::raw_span_is_valid(rows, rows_len)
        || !crate::raw_span_is_valid(out.cast_const(), out_len)
        || spans_overlap(frame, frame_len, out.cast_const(), out_len)
        || spans_overlap(rows, rows_len, out.cast_const(), out_len)
    {
        return ERR_NULL_OR_LAYOUT;
    }
    let Some(f) = (unsafe { crate::checked_slice(frame, frame_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    let Some(r) = (unsafe { crate::checked_slice(rows, rows_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    let Ok(matrix) = <[f64; 16]>::try_from(r) else {
        return ERR_NULL_OR_LAYOUT;
    };
    let Some(result) = transform_frame(
        read_vec3(&f[0..3]),
        read_vec3(&f[3..6]),
        read_vec3(&f[6..9]),
        &matrix,
    ) else {
        return ERR_INPUT;
    };
    let Some(out_slice) = (unsafe { crate::checked_slice_mut(out, out_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    for (i, vec) in result.into_iter().enumerate() {
        write_vec3(&mut out_slice[i * 3..i * 3 + 3], vec);
    }
    0
}

/// Compute `(width, height, sign_u, sign_v)` for aspect-locked sizing from `(du, dv)`.
///
/// `out` receives 4 `f64` values.
/// Returns `0` on success, `-1` on pointer/length/alignment failure, `-2` on non-finite
/// input, non-positive `aspect`, or overflow. No bytes are written to `out` on error.
///
/// # Safety
/// `out` must reference 4 writable `f64` values.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_picture_fit_size_v1(
    aspect: f64,
    du: f64,
    dv: f64,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if out_len != 4 || !crate::raw_span_is_valid(out.cast_const(), out_len) {
        return ERR_NULL_OR_LAYOUT;
    }
    let Some(res) = fit_size(aspect, du, dv) else {
        return ERR_INPUT;
    };
    let Some(out_slice) = (unsafe { crate::checked_slice_mut(out, out_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    out_slice.copy_from_slice(&res);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64, tol: f64) {
        assert!((a - b).abs() <= tol, "expected {b}, got {a} (tol {tol})");
    }

    #[test]
    fn corners_axis_aligned_sheared_and_reversed() {
        // Independently computed: o=(2, 1, -3), u=(10, 0, 0), v=(0, 5, 0)
        assert_eq!(
            corners([2.0, 1.0, -3.0], [10.0, 0.0, 0.0], [0.0, 5.0, 0.0]),
            Some([
                [2.0, 1.0, -3.0],
                [12.0, 1.0, -3.0],
                [12.0, 6.0, -3.0],
                [2.0, 6.0, -3.0],
            ])
        );
        // Sheared 3D frame: o=(1, 2, 3), u=(4, 1, 0), v=(2, 5, -1)
        assert_eq!(
            corners([1.0, 2.0, 3.0], [4.0, 1.0, 0.0], [2.0, 5.0, -1.0]),
            Some([
                [1.0, 2.0, 3.0],
                [5.0, 3.0, 3.0],
                [7.0, 8.0, 2.0],
                [3.0, 7.0, 2.0],
            ])
        );
        // Reversed-axis frame: u=(-6, 0, 0), v=(0, -3, 0)
        assert_eq!(
            corners([10.0, 5.0, 0.0], [-6.0, 0.0, 0.0], [0.0, -3.0, 0.0]),
            Some([
                [10.0, 5.0, 0.0],
                [4.0, 5.0, 0.0],
                [4.0, 2.0, 0.0],
                [10.0, 2.0, 0.0],
            ])
        );
    }

    #[test]
    fn uv_of_axis_aligned_sheared_reversed_and_3d() {
        // Axis-aligned frame from spike/test_picture.py
        let o = [0.0, 0.0, 0.0];
        let u = [10.0, 0.0, 0.0];
        let v = [0.0, 5.0, 0.0];
        assert_eq!(uv_of(o, u, v, [0.0, 0.0, 0.0]), Some([0.0, 0.0]));
        assert_eq!(uv_of(o, u, v, [10.0, 5.0, 0.0]), Some([1.0, 1.0]));
        assert_eq!(uv_of(o, u, v, [5.0, 2.5, 0.0]), Some([0.5, 0.5]));
        // Off-plane point projects orthogonally onto span(u, v)
        assert_eq!(uv_of(o, u, v, [5.0, 2.5, 99.0]), Some([0.5, 0.5]));

        // Sheared frame: u=(10, 0, 0), v=(4, 5, 0), o=(1, 2, 3)
        // uu=100, vv=41, uv=40, det=2500.
        // At p = o + 0.25*u + 0.75*v = (1 + 2.5 + 3, 2 + 0 + 3.75, 3) = (6.5, 5.75, 3.0)
        let so = [1.0, 2.0, 3.0];
        let su = [10.0, 0.0, 0.0];
        let sv = [4.0, 5.0, 0.0];
        let uv_sheared = uv_of(so, su, sv, [6.5, 5.75, 3.0]).unwrap();
        approx(uv_sheared[0], 0.25, 1e-14);
        approx(uv_sheared[1], 0.75, 1e-14);
        // Far corner of sheared frame (15, 7, 3) -> (1, 1)
        let far = uv_of(so, su, sv, [15.0, 7.0, 3.0]).unwrap();
        approx(far[0], 1.0, 1e-14);
        approx(far[1], 1.0, 1e-14);

        // Reversed-axis / left-handed frame: u=(-8, 0, 0), v=(0, -4, 0), o=(8, 4, 0)
        // At (0, 0, 0): d = (-8, -4, 0) -> (1, 1); at (6, 3, 0): d = (-2, -1, 0) -> (0.25, 0.25)
        let ro = [8.0, 4.0, 0.0];
        let ru = [-8.0, 0.0, 0.0];
        let rv = [0.0, -4.0, 0.0];
        assert_eq!(uv_of(ro, ru, rv, [0.0, 0.0, 0.0]), Some([1.0, 1.0]));
        assert_eq!(uv_of(ro, ru, rv, [6.0, 3.0, 0.0]), Some([0.25, 0.25]));
        // Exterior point (10, 5, 0) -> (-0.25, -0.25)
        assert_eq!(uv_of(ro, ru, rv, [10.0, 5.0, 0.0]), Some([-0.25, -0.25]));

        // 3D oblique sheared frame: u=(3, 4, 0), v=(1, 0, 2), o=(-1, 2, 5)
        // Check exact recovery at (-1 + 0.4*3 + 0.6*1, 2 + 0.4*4, 5 + 0.6*2) = (0.8, 3.6, 6.2)
        let uv3d = uv_of(
            [-1.0, 2.0, 5.0],
            [3.0, 4.0, 0.0],
            [1.0, 0.0, 2.0],
            [0.8, 3.6, 6.2],
        )
        .unwrap();
        approx(uv3d[0], 0.4, 1e-14);
        approx(uv3d[1], 0.6, 1e-14);
    }

    #[test]
    fn uv_of_singular_frames_return_zero_zero() {
        let o = [1.0, 2.0, 3.0];
        let p = [4.0, 5.0, 6.0];
        // Zero u
        assert_eq!(
            uv_of(o, [0.0, 0.0, 0.0], [0.0, 5.0, 0.0], p),
            Some([0.0, 0.0])
        );
        // Zero v
        assert_eq!(
            uv_of(o, [5.0, 0.0, 0.0], [0.0, 0.0, 0.0], p),
            Some([0.0, 0.0])
        );
        // Parallel collinear u, v
        assert_eq!(
            uv_of(o, [2.0, 4.0, -2.0], [6.0, 12.0, -6.0], p),
            Some([0.0, 0.0])
        );
        // Antiparallel collinear u, v
        assert_eq!(
            uv_of(o, [3.0, -1.0, 2.0], [-6.0, 2.0, -4.0], p),
            Some([0.0, 0.0])
        );
        // Sub-threshold |det| <= 1e-300
        assert_eq!(
            uv_of(o, [1e-160, 0.0, 0.0], [0.0, 1e-160, 0.0], p),
            Some([0.0, 0.0])
        );
    }

    #[test]
    fn transform_frame_rotation_shear_reflection_and_singular_projection() {
        let o = [1.0, 2.0, 3.0];
        let u = [10.0, 0.0, 0.0];
        let v = [0.0, 5.0, 0.0];

        // 90-degree CCW rotation about Z + translation (5, -2, 1)
        // [0, -1, 0, 5;  1, 0, 0, -2;  0, 0, 1, 1;  0, 0, 0, 1]
        let rot_trans = [
            0.0, -1.0, 0.0, 5.0, 1.0, 0.0, 0.0, -2.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0,
        ];
        assert_eq!(
            transform_frame(o, u, v, &rot_trans),
            Some([[3.0, -1.0, 4.0], [0.0, 10.0, 0.0], [-5.0, 0.0, 0.0],])
        );

        // Shear + non-uniform scale + reflection: x' = -2x + 3y + 1, y' = 0.5y - 4, z' = 3z
        let shear_reflect = [
            -2.0, 3.0, 0.0, 1.0, 0.0, 0.5, 0.0, -4.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        assert_eq!(
            transform_frame(o, u, v, &shear_reflect),
            Some([[5.0, -3.0, 9.0], [-20.0, 0.0, 0.0], [15.0, 2.5, 0.0],])
        );

        // Singular projection onto XY plane (z -> 0)
        let proj_xy = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        assert_eq!(
            transform_frame(o, [0.0, 0.0, 5.0], v, &proj_xy),
            Some([[1.0, 2.0, 0.0], [0.0, 0.0, 0.0], [0.0, 5.0, 0.0],])
        );
    }

    #[test]
    fn fit_size_quadrants_zeros_and_aspect_locking() {
        // 2:1 aspect, pick at (4, 7) -> width=14, height=7, (+1, +1)
        assert_eq!(fit_size(2.0, 4.0, 7.0), Some([14.0, 7.0, 1.0, 1.0]));
        // Straight along +x (dv = 0) -> width=8, height=4, (+1, +1)
        assert_eq!(fit_size(2.0, 8.0, 0.0), Some([8.0, 4.0, 1.0, 1.0]));
        // Negative quadrants & -0.0 (du = -0.0 is not < 0)
        assert_eq!(fit_size(2.0, -6.0, -2.0), Some([6.0, 3.0, -1.0, -1.0]));
        assert_eq!(fit_size(2.0, -0.0, -5.0), Some([10.0, 5.0, 1.0, -1.0]));
        assert_eq!(fit_size(2.0, 0.0, 0.0), Some([0.0, 0.0, 1.0, 1.0]));
    }

    #[test]
    fn nonfinite_and_invalid_inputs_refused() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(corners([bad, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).is_none());
            assert!(corners([0.0, 0.0, 0.0], [1.0, bad, 0.0], [0.0, 1.0, 0.0]).is_none());
            assert!(corners([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, bad]).is_none());

            assert!(uv_of(
                [bad, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0]
            )
            .is_none());
            assert!(uv_of(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, bad, 0.0]
            )
            .is_none());

            let mut m = [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ];
            m[15] = bad;
            assert!(transform_frame([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], &m).is_none());
            assert!(transform_frame(
                [bad, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                &[0.0; 16]
            )
            .is_none());

            assert!(fit_size(bad, 1.0, 1.0).is_none());
            assert!(fit_size(2.0, bad, 1.0).is_none());
            assert!(fit_size(2.0, 1.0, bad).is_none());
        }
        // Non-positive aspect
        assert!(fit_size(0.0, 1.0, 1.0).is_none());
        assert!(fit_size(-0.0, 1.0, 1.0).is_none());
        assert!(fit_size(-2.0, 1.0, 1.0).is_none());
        // Overflow to infinity
        assert!(corners([1e308, 0.0, 0.0], [1e308, 0.0, 0.0], [0.0, 1.0, 0.0]).is_none());
        assert!(uv_of(
            [0.0; 3],
            [1e200, 0.0, 0.0],
            [0.0, 1e200, 0.0],
            [1.0, 1.0, 0.0]
        )
        .is_none());
        assert!(fit_size(1e300, 1.0, 1e10).is_none());
    }

    #[test]
    fn ffi_contracts_reject_null_misaligned_length_overlap_and_nonfinite_without_writing() {
        let frame = [1.0, 2.0, 3.0, 10.0, 0.0, 0.0, 4.0, 5.0, 0.0];
        let pt = [6.5, 5.75, 3.0];
        let rows = [
            0.0, -1.0, 0.0, 5.0, 1.0, 0.0, 0.0, -2.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0,
        ];

        // Misaligned pointer check
        let raw = [0u8; 256];
        let misaligned = unsafe { raw.as_ptr().add(1) }.cast::<f64>();
        let mut out12 = [777.0; 12];
        let mut out2 = [777.0; 2];
        let mut out9 = [777.0; 9];
        let mut out4 = [777.0; 4];

        unsafe {
            // Null & length checks
            assert_eq!(
                narwhal_pure_core_picture_corners_v1(std::ptr::null(), 9, out12.as_mut_ptr(), 12),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_corners_v1(frame.as_ptr(), 8, out12.as_mut_ptr(), 12),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_corners_v1(frame.as_ptr(), 9, std::ptr::null_mut(), 12),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_corners_v1(frame.as_ptr(), 9, out12.as_mut_ptr(), 11),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_corners_v1(misaligned, 9, out12.as_mut_ptr(), 12),
                -1
            );
            assert_eq!(out12, [777.0; 12]);

            assert_eq!(
                narwhal_pure_core_picture_uv_of_v1(
                    std::ptr::null(),
                    9,
                    pt.as_ptr(),
                    3,
                    out2.as_mut_ptr(),
                    2
                ),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_uv_of_v1(
                    frame.as_ptr(),
                    9,
                    std::ptr::null(),
                    3,
                    out2.as_mut_ptr(),
                    2
                ),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_uv_of_v1(
                    frame.as_ptr(),
                    9,
                    pt.as_ptr(),
                    2,
                    out2.as_mut_ptr(),
                    2
                ),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_uv_of_v1(
                    frame.as_ptr(),
                    9,
                    pt.as_ptr(),
                    3,
                    out2.as_mut_ptr(),
                    1
                ),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_uv_of_v1(
                    frame.as_ptr(),
                    9,
                    misaligned,
                    3,
                    out2.as_mut_ptr(),
                    2
                ),
                -1
            );
            assert_eq!(out2, [777.0; 2]);

            assert_eq!(
                narwhal_pure_core_picture_transform_frame_v1(
                    frame.as_ptr(),
                    9,
                    rows.as_ptr(),
                    15,
                    out9.as_mut_ptr(),
                    9
                ),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_transform_frame_v1(
                    frame.as_ptr(),
                    9,
                    std::ptr::null(),
                    16,
                    out9.as_mut_ptr(),
                    9
                ),
                -1
            );
            // Overlap between frame and out
            let mut alias_buf = frame;
            assert_eq!(
                narwhal_pure_core_picture_transform_frame_v1(
                    alias_buf.as_ptr(),
                    9,
                    rows.as_ptr(),
                    16,
                    alias_buf.as_mut_ptr(),
                    9
                ),
                -1
            );
            assert_eq!(alias_buf, frame);
            assert_eq!(out9, [777.0; 9]);

            assert_eq!(
                narwhal_pure_core_picture_fit_size_v1(2.0, 4.0, 7.0, std::ptr::null_mut(), 4),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_fit_size_v1(2.0, 4.0, 7.0, out4.as_mut_ptr(), 3),
                -1
            );
            assert_eq!(
                narwhal_pure_core_picture_fit_size_v1(-1.0, 4.0, 7.0, out4.as_mut_ptr(), 4),
                -2
            );
            assert_eq!(out4, [777.0; 4]);

            // Non-finite input does not write
            let mut bad_frame = frame;
            bad_frame[4] = f64::NAN;
            assert_eq!(
                narwhal_pure_core_picture_corners_v1(bad_frame.as_ptr(), 9, out12.as_mut_ptr(), 12),
                -2
            );
            assert_eq!(out12, [777.0; 12]);
            assert_eq!(
                narwhal_pure_core_picture_uv_of_v1(
                    bad_frame.as_ptr(),
                    9,
                    pt.as_ptr(),
                    3,
                    out2.as_mut_ptr(),
                    2
                ),
                -2
            );
            assert_eq!(out2, [777.0; 2]);

            // Valid FFI calls
            assert_eq!(
                narwhal_pure_core_picture_corners_v1(frame.as_ptr(), 9, out12.as_mut_ptr(), 12),
                0
            );
            assert_eq!(
                out12,
                [1.0, 2.0, 3.0, 11.0, 2.0, 3.0, 15.0, 7.0, 3.0, 5.0, 7.0, 3.0]
            );

            assert_eq!(
                narwhal_pure_core_picture_uv_of_v1(
                    frame.as_ptr(),
                    9,
                    pt.as_ptr(),
                    3,
                    out2.as_mut_ptr(),
                    2
                ),
                0
            );
            approx(out2[0], 0.25, 1e-14);
            approx(out2[1], 0.75, 1e-14);

            assert_eq!(
                narwhal_pure_core_picture_transform_frame_v1(
                    frame.as_ptr(),
                    9,
                    rows.as_ptr(),
                    16,
                    out9.as_mut_ptr(),
                    9
                ),
                0
            );
            assert_eq!(out9, [3.0, -1.0, 4.0, 0.0, 10.0, 0.0, -5.0, 4.0, 0.0]);

            assert_eq!(
                narwhal_pure_core_picture_fit_size_v1(2.0, 4.0, 7.0, out4.as_mut_ptr(), 4),
                0
            );
            assert_eq!(out4, [14.0, 7.0, 1.0, 1.0]);
        }
    }
}
