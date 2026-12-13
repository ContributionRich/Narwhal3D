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
fn scale3(a: Vec3, s: f64) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn cross3(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm3(a: Vec3) -> f64 {
    dot3(a, a).sqrt()
}

#[inline]
fn normalize3(a: Vec3) -> Option<Vec3> {
    if !all_finite(&a) {
        return None;
    }
    let n = norm3(a);
    if !n.is_finite() || n <= 1e-12 {
        return None;
    }
    let out = [a[0] / n, a[1] / n, a[2] / n];
    if !all_finite(&out) {
        return None;
    }
    Some(out)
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

/// Orthonormal right-handed basis `[x_axis, y_axis, z_axis]` perpendicular to `tangent`,
/// stabilized toward `up_hint` with deterministic world-axis fallbacks.
///
/// OURS (#71): `z_axis = unit(tangent)`. When `up_hint` is non-degenerate and non-collinear
/// with `z_axis`, `x_axis = unit(up_hint x z_axis)` and `y_axis = unit(z_axis x x_axis)` so
/// `y_axis` projects positively onto `up_hint` and `x_axis x y_axis = z_axis`. When
/// `up_hint` is zero or collinear with `z_axis`, fall back deterministically across world Z,
/// world Y, and world X.
pub fn perpendicular_curve_basis(tangent: Vec3, up_hint: Vec3) -> Option<[Vec3; 3]> {
    if !all_finite(&tangent) || !all_finite(&up_hint) {
        return None;
    }
    let z_axis = normalize3(tangent)?;
    let candidates = [up_hint, [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]];
    for cand in candidates {
        let Some(unit_cand) = normalize3(cand) else {
            continue;
        };
        let Some(x_axis) = normalize3(cross3(unit_cand, z_axis)) else {
            continue;
        };
        let y_axis = normalize3(cross3(z_axis, x_axis))?;
        return Some([x_axis, y_axis, z_axis]);
    }
    None
}

/// Compute a Picture frame `[origin, u, v]` perpendicular to a curve at `point`
/// with tangent `tangent` and up stabilization `up_hint`.
///
/// OURS (#71):
/// - `is_corner_pick == false`: `size_or_corner[0]` is a positive explicit width;
///   `height = width / aspect`.
/// - `is_corner_pick == true`: `size_or_corner` is a 3D corner pick projected onto the
///   perpendicular plane around `point`, sized via `fit_size(aspect, 2 * du, 2 * dv)`.
/// - The rectangle is centered at `point`: `origin = point - 0.5 * u - 0.5 * v`,
///   `u = width * x_axis`, `v = height * y_axis`.
pub fn around_curve_frame(
    point: Vec3,
    tangent: Vec3,
    up_hint: Vec3,
    aspect: f64,
    size_or_corner: Vec3,
    is_corner_pick: bool,
) -> Option<[Vec3; 3]> {
    if !all_finite(&point) || !aspect.is_finite() || aspect <= 0.0 {
        return None;
    }
    let [x_axis, y_axis, _z_axis] = perpendicular_curve_basis(tangent, up_hint)?;
    let (width, height) = if is_corner_pick {
        if !all_finite(&size_or_corner) {
            return None;
        }
        let d = sub3(size_or_corner, point);
        let du = dot3(d, x_axis);
        let dv = dot3(d, y_axis);
        let [w, h, _, _] = fit_size(aspect, 2.0 * du, 2.0 * dv)?;
        (w, h)
    } else {
        let w = size_or_corner[0];
        if !w.is_finite() || w <= 1e-12 {
            return None;
        }
        let h = w / aspect;
        (w, h)
    };
    if !width.is_finite() || !height.is_finite() || width <= 1e-12 || height <= 1e-12 {
        return None;
    }
    let u = scale3(x_axis, width);
    let v = scale3(y_axis, height);
    let origin = [
        point[0] - 0.5 * u[0] - 0.5 * v[0],
        point[1] - 0.5 * u[1] - 0.5 * v[1],
        point[2] - 0.5 * u[2] - 0.5 * v[2],
    ];
    corners(origin, u, v)?;
    Some([origin, u, v])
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

/// Compute a Picture frame `[origin[3], u[3], v[3]]` perpendicular to a curve tangent.
///
/// `point`, `tangent`, `up_hint`, and `size_or_corner` each hold 3 `f64` values;
/// `is_corner_pick` is `0` (explicit positive width in `size_or_corner[0]`) or `1` (3D corner
/// pick); `out` receives 9 `f64` values (`origin[3], u[3], v[3]`).
/// Returns `0` on success, `-1` on pointer/length/alignment/overlap failure, `-2` on
/// non-finite input, invalid flag, degenerate tangent, invalid aspect, or zero/negative size.
/// No bytes are written to `out` on error.
///
/// # Safety
/// `point`, `tangent`, `up_hint`, and `size_or_corner` must each reference 3 readable `f64`
/// values and `out` must reference 9 writable `f64` values in disjoint caller-owned buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_picture_around_curve_frame_v1(
    point: *const f64,
    point_len: usize,
    tangent: *const f64,
    tangent_len: usize,
    up_hint: *const f64,
    up_hint_len: usize,
    aspect: f64,
    size_or_corner: *const f64,
    size_or_corner_len: usize,
    is_corner_pick: u8,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if point_len != 3
        || tangent_len != 3
        || up_hint_len != 3
        || size_or_corner_len != 3
        || out_len != 9
        || !crate::raw_span_is_valid(point, point_len)
        || !crate::raw_span_is_valid(tangent, tangent_len)
        || !crate::raw_span_is_valid(up_hint, up_hint_len)
        || !crate::raw_span_is_valid(size_or_corner, size_or_corner_len)
        || !crate::raw_span_is_valid(out.cast_const(), out_len)
        || spans_overlap(point, point_len, out.cast_const(), out_len)
        || spans_overlap(tangent, tangent_len, out.cast_const(), out_len)
        || spans_overlap(up_hint, up_hint_len, out.cast_const(), out_len)
        || spans_overlap(
            size_or_corner,
            size_or_corner_len,
            out.cast_const(),
            out_len,
        )
    {
        return ERR_NULL_OR_LAYOUT;
    }
    let corner_pick = match is_corner_pick {
        0 => false,
        1 => true,
        _ => return ERR_INPUT,
    };
    let Some(p) = (unsafe { crate::checked_slice(point, point_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    let Some(t) = (unsafe { crate::checked_slice(tangent, tangent_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    let Some(u) = (unsafe { crate::checked_slice(up_hint, up_hint_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    let Some(s) = (unsafe { crate::checked_slice(size_or_corner, size_or_corner_len) }) else {
        return ERR_NULL_OR_LAYOUT;
    };
    let Some(result) = around_curve_frame(
        read_vec3(p),
        read_vec3(t),
        read_vec3(u),
        aspect,
        read_vec3(s),
        corner_pick,
    ) else {
        return ERR_INPUT;
    };
    let flat = [
        result[0][0],
        result[0][1],
        result[0][2],
        result[1][0],
        result[1][1],
        result[1][2],
        result[2][0],
        result[2][1],
        result[2][2],
    ];
    // Write directly without forming `&mut [f64]` over potentially uninitialized output memory.
    unsafe {
        std::ptr::copy_nonoverlapping(flat.as_ptr(), out, 9);
    }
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

    #[test]
    fn around_curve_frame_basis_aspect_and_corner_projection() {
        // Tangent along +X, up_hint +Z -> x=(0,1,0), y=(0,0,1), width=6, height=3
        let [o, u, v] = around_curve_frame(
            [5.0, 1.0, 2.0],
            [4.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            2.0,
            [6.0, 0.0, 0.0],
            false,
        )
        .unwrap();
        assert_eq!(u, [0.0, 6.0, 0.0]);
        assert_eq!(v, [0.0, 0.0, 3.0]);
        assert_eq!(o, [5.0, -2.0, 0.5]);

        // Vertical tangent along +Z collinear with up_hint +Z -> deterministic XY fallback
        let [vo, vu, vv] = around_curve_frame(
            [1.0, 2.0, 3.0],
            [0.0, 0.0, 5.0],
            [0.0, 0.0, 1.0],
            2.0,
            [4.0, 0.0, 0.0],
            false,
        )
        .unwrap();
        assert_eq!(vu, [4.0, 0.0, 0.0]);
        assert_eq!(vv, [0.0, 2.0, 0.0]);
        assert_eq!(vo, [-1.0, 1.0, 3.0]);

        // Corner pick in 3D with off-plane component along tangent (+X):
        // x_axis=(0,1,0), y_axis=(0,0,1), point=(5,0,0), corner=(99, 5, 1) -> du=5, dv=1
        // fit_size(2.0, 10.0, 2.0) -> width=10, height=5
        let [co, cu, cv] = around_curve_frame(
            [5.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            2.0,
            [99.0, 5.0, 1.0],
            true,
        )
        .unwrap();
        assert_eq!(cu, [0.0, 10.0, 0.0]);
        assert_eq!(cv, [0.0, 0.0, 5.0]);
        assert_eq!(co, [5.0, -5.0, -2.5]);
        let cs = corners(co, cu, cv).unwrap();
        for c in cs {
            // Every corner lies in the plane perpendicular to tangent at point=(5,0,0)
            approx(dot3(sub3(c, [5.0, 0.0, 0.0]), [1.0, 0.0, 0.0]), 0.0, 1e-14);
        }

        // Oblique 3D tangent: verify orthogonality, right-handedness, aspect, and center
        let pt = [2.0, -3.0, 4.0];
        let tan = [1.0, 2.0, -2.0]; // norm = 3
        let [oo, ou, ov] =
            around_curve_frame(pt, tan, [0.0, 0.0, 1.0], 1.5, [9.0, 0.0, 0.0], false).unwrap();
        approx(norm3(ou), 9.0, 1e-13);
        approx(norm3(ov), 6.0, 1e-13);
        approx(dot3(ou, tan), 0.0, 1e-13);
        approx(dot3(ov, tan), 0.0, 1e-13);
        approx(dot3(ou, ov), 0.0, 1e-13);
        let center = [
            oo[0] + 0.5 * ou[0] + 0.5 * ov[0],
            oo[1] + 0.5 * ou[1] + 0.5 * ov[1],
            oo[2] + 0.5 * ou[2] + 0.5 * ov[2],
        ];
        approx(center[0], pt[0], 1e-13);
        approx(center[1], pt[1], 1e-13);
        approx(center[2], pt[2], 1e-13);
    }

    #[test]
    fn around_curve_frame_refuses_degenerate_and_invalid_inputs() {
        let pt = [0.0, 0.0, 0.0];
        let tan = [1.0, 0.0, 0.0];
        let up = [0.0, 0.0, 1.0];
        // Degenerate / zero tangent
        assert!(around_curve_frame(pt, [0.0, 0.0, 0.0], up, 2.0, [4.0, 0.0, 0.0], false).is_none());
        assert!(
            around_curve_frame(pt, [1e-15, 0.0, 0.0], up, 2.0, [4.0, 0.0, 0.0], false).is_none()
        );
        // Zero, negative, or non-finite width
        assert!(around_curve_frame(pt, tan, up, 2.0, [0.0, 0.0, 0.0], false).is_none());
        assert!(around_curve_frame(pt, tan, up, 2.0, [-4.0, 0.0, 0.0], false).is_none());
        assert!(around_curve_frame(pt, tan, up, 2.0, [f64::NAN, 0.0, 0.0], false).is_none());
        // Corner pick on tangent line (du == 0, dv == 0)
        assert!(around_curve_frame(pt, tan, up, 2.0, [5.0, 0.0, 0.0], true).is_none());
        // Invalid aspect
        assert!(around_curve_frame(pt, tan, up, 0.0, [4.0, 0.0, 0.0], false).is_none());
        assert!(around_curve_frame(pt, tan, up, -2.0, [4.0, 0.0, 0.0], false).is_none());
        // Non-finite point/tangent/up_hint
        assert!(around_curve_frame(
            [f64::INFINITY, 0.0, 0.0],
            tan,
            up,
            2.0,
            [4.0, 0.0, 0.0],
            false
        )
        .is_none());
        assert!(
            around_curve_frame(pt, [f64::NAN, 0.0, 0.0], up, 2.0, [4.0, 0.0, 0.0], false).is_none()
        );
        assert!(
            around_curve_frame(pt, tan, [0.0, f64::NAN, 1.0], 2.0, [4.0, 0.0, 0.0], false)
                .is_none()
        );
    }

    #[test]
    fn around_curve_frame_ffi_maybe_uninit_contracts() {
        use std::mem::MaybeUninit;

        let pt = [5.0, 1.0, 2.0];
        let tan = [1.0, 0.0, 0.0];
        let up = [0.0, 0.0, 1.0];
        let size = [6.0, 0.0, 0.0];
        let raw = [0u8; 256];
        let misaligned = unsafe { raw.as_ptr().add(1) }.cast::<f64>();

        let mut uninit_out = [MaybeUninit::<f64>::uninit(); 9];
        let out_ptr = uninit_out.as_mut_ptr().cast::<f64>();

        unsafe {
            // ERR_SHORT / wrong lengths / null / misaligned / overlap -> -1 without touching uninit_out
            assert_eq!(
                narwhal_pure_core_picture_around_curve_frame_v1(
                    pt.as_ptr(),
                    3,
                    tan.as_ptr(),
                    3,
                    up.as_ptr(),
                    3,
                    2.0,
                    size.as_ptr(),
                    3,
                    0,
                    out_ptr,
                    8,
                ),
                ERR_NULL_OR_LAYOUT
            );
            assert_eq!(
                narwhal_pure_core_picture_around_curve_frame_v1(
                    std::ptr::null(),
                    3,
                    tan.as_ptr(),
                    3,
                    up.as_ptr(),
                    3,
                    2.0,
                    size.as_ptr(),
                    3,
                    0,
                    out_ptr,
                    9,
                ),
                ERR_NULL_OR_LAYOUT
            );
            assert_eq!(
                narwhal_pure_core_picture_around_curve_frame_v1(
                    pt.as_ptr(),
                    3,
                    misaligned,
                    3,
                    up.as_ptr(),
                    3,
                    2.0,
                    size.as_ptr(),
                    3,
                    0,
                    out_ptr,
                    9,
                ),
                ERR_NULL_OR_LAYOUT
            );
            let mut alias = [0.0f64; 9];
            assert_eq!(
                narwhal_pure_core_picture_around_curve_frame_v1(
                    alias.as_ptr(),
                    3,
                    tan.as_ptr(),
                    3,
                    up.as_ptr(),
                    3,
                    2.0,
                    size.as_ptr(),
                    3,
                    0,
                    alias.as_mut_ptr(),
                    9,
                ),
                ERR_NULL_OR_LAYOUT
            );

            // ERR_INPUT cases -> -2
            assert_eq!(
                narwhal_pure_core_picture_around_curve_frame_v1(
                    pt.as_ptr(),
                    3,
                    tan.as_ptr(),
                    3,
                    up.as_ptr(),
                    3,
                    2.0,
                    size.as_ptr(),
                    3,
                    2,
                    out_ptr,
                    9,
                ),
                ERR_INPUT
            );
            let zero_tan = [0.0, 0.0, 0.0];
            assert_eq!(
                narwhal_pure_core_picture_around_curve_frame_v1(
                    pt.as_ptr(),
                    3,
                    zero_tan.as_ptr(),
                    3,
                    up.as_ptr(),
                    3,
                    2.0,
                    size.as_ptr(),
                    3,
                    0,
                    out_ptr,
                    9,
                ),
                ERR_INPUT
            );

            // OK -> 0, initializes all 9 elements of uninit_out
            assert_eq!(
                narwhal_pure_core_picture_around_curve_frame_v1(
                    pt.as_ptr(),
                    3,
                    tan.as_ptr(),
                    3,
                    up.as_ptr(),
                    3,
                    2.0,
                    size.as_ptr(),
                    3,
                    0,
                    out_ptr,
                    9,
                ),
                0
            );
            let init: [f64; 9] = uninit_out.map(|x| x.assume_init());
            assert_eq!(init, [5.0, -2.0, 0.5, 0.0, 6.0, 0.0, 0.0, 0.0, 3.0]);
        }
    }

    const TEST_13_SCHEMA: &str = "picture_frame_retired_numeric_v1";
    const TEST_13_EXPECTED_CORNER_CASES: usize = 2;
    const TEST_13_EXPECTED_UV_CASES: usize = 6;
    const TEST_13_EXPECTED_TRANSFORM_CASES: usize = 1;
    const TEST_13_EXPECTED_FIT_CASES: usize = 3;
    const TEST_13_EXPECTED_NONFINITE_CASES: usize = 3;
    const TEST_13_EXPECTED_BAD_ASPECT_CASES: usize = 3;
    const TEST_13_EXPECTED_DIGEST: u64 = 0x7f0f_99cc_9d07_fcfe;

    #[derive(Clone, Copy)]
    struct Test13CornerCase {
        origin: Vec3,
        u: Vec3,
        v: Vec3,
        expected: [Vec3; 4],
    }

    #[derive(Clone, Copy)]
    struct Test13UvCase {
        origin: Vec3,
        u: Vec3,
        v: Vec3,
        point: Vec3,
        expected: [f64; 2],
        tol: f64,
    }

    #[derive(Clone, Copy)]
    struct Test13TransformCase {
        origin: Vec3,
        u: Vec3,
        v: Vec3,
        rows: [f64; 16],
        expected: [Vec3; 3],
    }

    #[derive(Clone, Copy)]
    struct Test13FitCase {
        aspect: f64,
        du: f64,
        dv: f64,
        expected: [f64; 4],
    }

    const TEST_13_CORNER_FIXTURES: [Test13CornerCase; TEST_13_EXPECTED_CORNER_CASES] = [
        Test13CornerCase {
            origin: [1.0, 2.0, 3.0],
            u: [10.0, 0.0, 0.0],
            v: [4.0, 5.0, 0.0],
            expected: [
                [1.0, 2.0, 3.0],
                [11.0, 2.0, 3.0],
                [15.0, 7.0, 3.0],
                [5.0, 7.0, 3.0],
            ],
        },
        Test13CornerCase {
            origin: [8.0, 4.0, 0.0],
            u: [-8.0, 0.0, 0.0],
            v: [0.0, -4.0, 0.0],
            expected: [
                [8.0, 4.0, 0.0],
                [0.0, 4.0, 0.0],
                [0.0, 0.0, 0.0],
                [8.0, 0.0, 0.0],
            ],
        },
    ];

    const TEST_13_UV_FIXTURES: [Test13UvCase; TEST_13_EXPECTED_UV_CASES] = [
        Test13UvCase {
            origin: [1.0, 2.0, 3.0],
            u: [10.0, 0.0, 0.0],
            v: [4.0, 5.0, 0.0],
            point: [6.5, 5.75, 3.0],
            expected: [0.25, 0.75],
            tol: 1e-14,
        },
        Test13UvCase {
            origin: [8.0, 4.0, 0.0],
            u: [-8.0, 0.0, 0.0],
            v: [0.0, -4.0, 0.0],
            point: [6.0, 3.0, 0.0],
            expected: [0.25, 0.25],
            tol: 0.0,
        },
        Test13UvCase {
            origin: [8.0, 4.0, 0.0],
            u: [-8.0, 0.0, 0.0],
            v: [0.0, -4.0, 0.0],
            point: [10.0, 5.0, 0.0],
            expected: [-0.25, -0.25],
            tol: 0.0,
        },
        Test13UvCase {
            origin: [1.0, 2.0, 3.0],
            u: [0.0, 0.0, 0.0],
            v: [0.0, 5.0, 0.0],
            point: [4.0, 5.0, 6.0],
            expected: [0.0, 0.0],
            tol: 0.0,
        },
        Test13UvCase {
            origin: [1.0, 2.0, 3.0],
            u: [2.0, 4.0, -2.0],
            v: [6.0, 12.0, -6.0],
            point: [4.0, 5.0, 6.0],
            expected: [0.0, 0.0],
            tol: 0.0,
        },
        Test13UvCase {
            origin: [1.0, 2.0, 3.0],
            u: [3.0, -1.0, 2.0],
            v: [-6.0, 2.0, -4.0],
            point: [4.0, 5.0, 6.0],
            expected: [0.0, 0.0],
            tol: 0.0,
        },
    ];

    const TEST_13_TRANSFORM_FIXTURES: [Test13TransformCase; TEST_13_EXPECTED_TRANSFORM_CASES] =
        [Test13TransformCase {
            origin: [1.0, 2.0, 3.0],
            u: [10.0, 0.0, 0.0],
            v: [0.0, 5.0, 0.0],
            rows: [
                0.0, -1.0, 0.0, 5.0, 1.0, 0.0, 0.0, -2.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0,
            ],
            expected: [[3.0, -1.0, 4.0], [0.0, 10.0, 0.0], [-5.0, 0.0, 0.0]],
        }];

    const TEST_13_FIT_FIXTURES: [Test13FitCase; TEST_13_EXPECTED_FIT_CASES] = [
        Test13FitCase {
            aspect: 2.0,
            du: 4.0,
            dv: 7.0,
            expected: [14.0, 7.0, 1.0, 1.0],
        },
        Test13FitCase {
            aspect: 2.0,
            du: -6.0,
            dv: -2.0,
            expected: [6.0, 3.0, -1.0, -1.0],
        },
        Test13FitCase {
            aspect: 2.0,
            du: -0.0,
            dv: 0.0,
            expected: [0.0, 0.0, 1.0, 1.0],
        },
    ];

    const TEST_13_NONFINITE_FIXTURES: [f64; TEST_13_EXPECTED_NONFINITE_CASES] =
        [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];

    const TEST_13_BAD_ASPECT_FIXTURES: [f64; TEST_13_EXPECTED_BAD_ASPECT_CASES] = [0.0, -0.0, -2.0];

    fn test_13_fnv_bytes(mut h: u64, bytes: &[u8]) -> u64 {
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV_PRIME);
        }
        h
    }

    fn test_13_fnv_f64(h: u64, x: f64) -> u64 {
        let bits = if x.is_nan() {
            0x7ff8_0000_0000_0000_u64
        } else {
            x.to_bits()
        };
        test_13_fnv_bytes(h, &bits.to_le_bytes())
    }

    fn test_13_fnv_vec3(mut h: u64, v: Vec3) -> u64 {
        for c in v {
            h = test_13_fnv_f64(h, c);
        }
        h
    }

    fn test_13_fixture_digest(
        schema: &str,
        corner_cases: &[Test13CornerCase],
        uv_cases: &[Test13UvCase],
        transform_cases: &[Test13TransformCase],
        fit_cases: &[Test13FitCase],
        nonfinite_cases: &[f64],
        bad_aspect_cases: &[f64],
    ) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        h = test_13_fnv_bytes(h, schema.as_bytes());
        h = test_13_fnv_bytes(h, &(corner_cases.len() as u64).to_le_bytes());
        for c in corner_cases {
            h = test_13_fnv_vec3(h, c.origin);
            h = test_13_fnv_vec3(h, c.u);
            h = test_13_fnv_vec3(h, c.v);
            for pt in c.expected {
                h = test_13_fnv_vec3(h, pt);
            }
        }
        h = test_13_fnv_bytes(h, &(uv_cases.len() as u64).to_le_bytes());
        for c in uv_cases {
            h = test_13_fnv_vec3(h, c.origin);
            h = test_13_fnv_vec3(h, c.u);
            h = test_13_fnv_vec3(h, c.v);
            h = test_13_fnv_vec3(h, c.point);
            for x in c.expected {
                h = test_13_fnv_f64(h, x);
            }
            h = test_13_fnv_f64(h, c.tol);
        }
        h = test_13_fnv_bytes(h, &(transform_cases.len() as u64).to_le_bytes());
        for c in transform_cases {
            h = test_13_fnv_vec3(h, c.origin);
            h = test_13_fnv_vec3(h, c.u);
            h = test_13_fnv_vec3(h, c.v);
            for pt in c.expected {
                h = test_13_fnv_vec3(h, pt);
            }
            for m in c.rows {
                h = test_13_fnv_f64(h, m);
            }
        }
        h = test_13_fnv_bytes(h, &(fit_cases.len() as u64).to_le_bytes());
        for c in fit_cases {
            h = test_13_fnv_f64(h, c.aspect);
            h = test_13_fnv_f64(h, c.du);
            h = test_13_fnv_f64(h, c.dv);
            for x in c.expected {
                h = test_13_fnv_f64(h, x);
            }
        }
        h = test_13_fnv_bytes(h, &(nonfinite_cases.len() as u64).to_le_bytes());
        for &x in nonfinite_cases {
            h = test_13_fnv_f64(h, x);
        }
        h = test_13_fnv_bytes(h, &(bad_aspect_cases.len() as u64).to_le_bytes());
        for &x in bad_aspect_cases {
            h = test_13_fnv_f64(h, x);
        }
        h
    }

    fn test_13_validate_calibration(
        schema: &str,
        corner_cases: &[Test13CornerCase],
        uv_cases: &[Test13UvCase],
        transform_cases: &[Test13TransformCase],
        fit_cases: &[Test13FitCase],
        nonfinite_cases: &[f64],
        bad_aspect_cases: &[f64],
    ) -> Result<(), String> {
        if schema != TEST_13_SCHEMA {
            return Err(format!("schema mismatch: {schema}"));
        }
        if corner_cases.len() != TEST_13_EXPECTED_CORNER_CASES
            || uv_cases.len() != TEST_13_EXPECTED_UV_CASES
            || transform_cases.len() != TEST_13_EXPECTED_TRANSFORM_CASES
            || fit_cases.len() != TEST_13_EXPECTED_FIT_CASES
            || nonfinite_cases.len() != TEST_13_EXPECTED_NONFINITE_CASES
            || bad_aspect_cases.len() != TEST_13_EXPECTED_BAD_ASPECT_CASES
        {
            return Err("fixture case count mismatch".to_string());
        }
        let digest = test_13_fixture_digest(
            schema,
            corner_cases,
            uv_cases,
            transform_cases,
            fit_cases,
            nonfinite_cases,
            bad_aspect_cases,
        );
        if digest != TEST_13_EXPECTED_DIGEST {
            return Err(format!(
                "fixture digest mismatch: expected {TEST_13_EXPECTED_DIGEST:#018x}, got {digest:#018x}"
            ));
        }
        Ok(())
    }

    #[test]
    fn test_13_fixture_calibration_rejects_truncated_and_edited_copies() {
        test_13_validate_calibration(
            TEST_13_SCHEMA,
            &TEST_13_CORNER_FIXTURES,
            &TEST_13_UV_FIXTURES,
            &TEST_13_TRANSFORM_FIXTURES,
            &TEST_13_FIT_FIXTURES,
            &TEST_13_NONFINITE_FIXTURES,
            &TEST_13_BAD_ASPECT_FIXTURES,
        )
        .expect("pinned fixture table must pass calibration");

        // Truncated copy (missing last UV row) must fail calibration.
        assert!(test_13_validate_calibration(
            TEST_13_SCHEMA,
            &TEST_13_CORNER_FIXTURES,
            &TEST_13_UV_FIXTURES[..TEST_13_EXPECTED_UV_CASES - 1],
            &TEST_13_TRANSFORM_FIXTURES,
            &TEST_13_FIT_FIXTURES,
            &TEST_13_NONFINITE_FIXTURES,
            &TEST_13_BAD_ASPECT_FIXTURES,
        )
        .is_err());

        // Edited copy (perturbed sheared UV literal) must fail calibration.
        let mut edited_uvs = TEST_13_UV_FIXTURES;
        edited_uvs[0].expected[0] = 0.26;
        assert!(test_13_validate_calibration(
            TEST_13_SCHEMA,
            &TEST_13_CORNER_FIXTURES,
            &edited_uvs,
            &TEST_13_TRANSFORM_FIXTURES,
            &TEST_13_FIT_FIXTURES,
            &TEST_13_NONFINITE_FIXTURES,
            &TEST_13_BAD_ASPECT_FIXTURES,
        )
        .is_err());

        // Edited copy (sign-bit change -0.0 -> +0.0) must fail calibration.
        let mut edited_fits = TEST_13_FIT_FIXTURES;
        edited_fits[2].du = 0.0;
        assert!(test_13_validate_calibration(
            TEST_13_SCHEMA,
            &TEST_13_CORNER_FIXTURES,
            &TEST_13_UV_FIXTURES,
            &TEST_13_TRANSFORM_FIXTURES,
            &edited_fits,
            &TEST_13_NONFINITE_FIXTURES,
            &TEST_13_BAD_ASPECT_FIXTURES,
        )
        .is_err());

        // Schema mismatch must fail calibration.
        assert!(test_13_validate_calibration(
            "picture_frame_retired_numeric_v0",
            &TEST_13_CORNER_FIXTURES,
            &TEST_13_UV_FIXTURES,
            &TEST_13_TRANSFORM_FIXTURES,
            &TEST_13_FIT_FIXTURES,
            &TEST_13_NONFINITE_FIXTURES,
            &TEST_13_BAD_ASPECT_FIXTURES,
        )
        .is_err());
    }

    #[test]
    fn test_13_retired_corners_and_uv_literals() {
        test_13_validate_calibration(
            TEST_13_SCHEMA,
            &TEST_13_CORNER_FIXTURES,
            &TEST_13_UV_FIXTURES,
            &TEST_13_TRANSFORM_FIXTURES,
            &TEST_13_FIT_FIXTURES,
            &TEST_13_NONFINITE_FIXTURES,
            &TEST_13_BAD_ASPECT_FIXTURES,
        )
        .unwrap();

        for case in TEST_13_CORNER_FIXTURES {
            assert_eq!(corners(case.origin, case.u, case.v), Some(case.expected));
        }

        for case in TEST_13_UV_FIXTURES {
            let got = uv_of(case.origin, case.u, case.v, case.point).unwrap();
            if case.tol == 0.0 {
                assert_eq!(got, case.expected);
            } else {
                approx(got[0], case.expected[0], case.tol);
                approx(got[1], case.expected[1], case.tol);
            }
        }
    }

    #[test]
    fn test_13_retired_transform_fit_size_and_refusals() {
        test_13_validate_calibration(
            TEST_13_SCHEMA,
            &TEST_13_CORNER_FIXTURES,
            &TEST_13_UV_FIXTURES,
            &TEST_13_TRANSFORM_FIXTURES,
            &TEST_13_FIT_FIXTURES,
            &TEST_13_NONFINITE_FIXTURES,
            &TEST_13_BAD_ASPECT_FIXTURES,
        )
        .unwrap();

        for case in TEST_13_TRANSFORM_FIXTURES {
            assert_eq!(
                transform_frame(case.origin, case.u, case.v, &case.rows),
                Some(case.expected)
            );
        }

        for case in TEST_13_FIT_FIXTURES {
            assert_eq!(fit_size(case.aspect, case.du, case.dv), Some(case.expected));
        }

        let base_o = [0.0, 0.0, 0.0];
        let base_u = [1.0, 0.0, 0.0];
        let base_v = [0.0, 1.0, 0.0];
        for bad in TEST_13_NONFINITE_FIXTURES {
            assert!(corners([bad, 0.0, 0.0], base_u, base_v).is_none());
            assert!(uv_of(base_o, base_u, base_v, [bad, 0.0, 0.0]).is_none());
            assert!(transform_frame(
                base_o,
                base_u,
                base_v,
                &[1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, bad,]
            )
            .is_none());
            assert!(fit_size(bad, 1.0, 1.0).is_none());
            assert!(fit_size(2.0, bad, 1.0).is_none());
        }
        for bad_aspect in TEST_13_BAD_ASPECT_FIXTURES {
            assert!(fit_size(bad_aspect, 1.0, 1.0).is_none());
        }
    }

    #[test]
    fn around_curve_unit_basis_for_rectangle_and_plane() {
        // Vertical line (0,0,0)->(0,0,10) at z=4 with CPlane normal +Z:
        // unit basis (aspect=1, width=1) yields exact XY plane with normal +Z.
        let [origin, u, v] = around_curve_frame(
            [0.0, 0.0, 4.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            1.0,
            [1.0, 0.0, 0.0],
            false,
        )
        .unwrap();
        assert_eq!(u, [1.0, 0.0, 0.0]);
        assert_eq!(v, [0.0, 1.0, 0.0]);
        assert_eq!(cross3(u, v), [0.0, 0.0, 1.0]);
        for c in corners(origin, u, v).unwrap() {
            approx(c[2], 4.0, 1e-14);
        }

        // Arc tangent at 45 degrees in XY plane and oblique 3D NURBS tangent:
        // unit basis u, v are orthonormal and u x v equals unit(tangent).
        let inv_s2 = std::f64::consts::FRAC_1_SQRT_2;
        for (pt, tan, up) in [
            (
                [10.0 * inv_s2, 10.0 * inv_s2, 0.0],
                [-inv_s2, inv_s2, 0.0],
                [0.0, 0.0, 1.0],
            ),
            ([2.0, -1.0, 3.0], [3.0, -4.0, 12.0], [0.0, 0.0, 1.0]),
        ] {
            let [_o, xu, yv] =
                around_curve_frame(pt, tan, up, 1.0, [1.0, 0.0, 0.0], false).unwrap();
            let t_unit = normalize3(tan).unwrap();
            let n = cross3(xu, yv);
            approx(norm3(xu), 1.0, 1e-13);
            approx(norm3(yv), 1.0, 1e-13);
            approx(dot3(xu, yv), 0.0, 1e-13);
            approx(dot3(xu, t_unit), 0.0, 1e-13);
            approx(dot3(yv, t_unit), 0.0, 1e-13);
            approx(dot3(n, t_unit), 1.0, 1e-13);
        }
    }
}
