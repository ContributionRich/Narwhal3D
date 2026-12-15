//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure construction-plane (CPlane) vector, orthonormal frame, camera-plane,
//! and ray intersection / skew-line closest-approach math.
//!
//! All `extern "C"` exports fail closed on null, misaligned, overlapping,
//! short-buffer, or non-finite inputs without writing to output buffers.

use std::mem::size_of;
use std::ptr;

use crate::raw_span_is_valid;

pub const CPLANE_MATH_ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ERR_ABI: i32 = -1;
pub const ERR_DEGENERATE: i32 = -2;
pub const ERR_NOT_PERPENDICULAR: i32 = -3;

const NORM_EPS: f64 = 1.0e-9;
const ORTHO_TOL: f64 = 1.0e-6;
const RAY_PLANE_EPS: f64 = 1.0e-9;
const RAY_AXIS_DENOM_EPS: f64 = 1.0e-12;
const FRAME_EQ_TOL: f64 = 1.0e-9;
const FRAME_DOUBLES: usize = 9;

#[inline]
fn finite3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

#[inline]
fn finite9(v: &[f64; FRAME_DOUBLES]) -> bool {
    v.iter().all(|c| c.is_finite())
}

#[inline]
pub fn dot(a: [f64; 3], b: [f64; 3]) -> Option<f64> {
    if !finite3(a) || !finite3(b) {
        return None;
    }
    let out = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    out.is_finite().then_some(out)
}

#[inline]
pub fn cross(a: [f64; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(a) || !finite3(b) {
        return None;
    }
    let out = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    finite3(out).then_some(out)
}

#[inline]
pub fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(v) {
        return None;
    }
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !len.is_finite() || len < NORM_EPS {
        return None;
    }
    let out = [v[0] / len, v[1] / len, v[2] / len];
    finite3(out).then_some(out)
}

#[inline]
fn pack_frame(origin: [f64; 3], xaxis: [f64; 3], yaxis: [f64; 3]) -> [f64; FRAME_DOUBLES] {
    [
        origin[0], origin[1], origin[2], xaxis[0], xaxis[1], xaxis[2], yaxis[0], yaxis[1], yaxis[2],
    ]
}

#[inline]
fn unpack_frame(frame: &[f64; FRAME_DOUBLES]) -> ([f64; 3], [f64; 3], [f64; 3]) {
    (
        [frame[0], frame[1], frame[2]],
        [frame[3], frame[4], frame[5]],
        [frame[6], frame[7], frame[8]],
    )
}

/// Validate and normalize `(origin, xaxis, yaxis)` into a right-handed orthonormal frame.
pub fn frame_init(
    origin: [f64; 3],
    xaxis: [f64; 3],
    yaxis: [f64; 3],
) -> Result<[f64; FRAME_DOUBLES], i32> {
    if !finite3(origin) || !finite3(xaxis) || !finite3(yaxis) {
        return Err(ERR_ABI);
    }
    let Some(x) = normalize(xaxis) else {
        return Err(ERR_DEGENERATE);
    };
    let Some(y) = normalize(yaxis) else {
        return Err(ERR_DEGENERATE);
    };
    let Some(xy) = dot(x, y) else {
        return Err(ERR_ABI);
    };
    if xy.abs() > ORTHO_TOL {
        return Err(ERR_NOT_PERPENDICULAR);
    }
    Ok(pack_frame(origin, x, y))
}

/// Convert CPlane-local point `(u, v, w)` to world coordinates.
pub fn frame_to_world(frame: &[f64; FRAME_DOUBLES], uvw: [f64; 3]) -> Option<[f64; 3]> {
    if !finite9(frame) || !finite3(uvw) {
        return None;
    }
    let (o, x, y) = unpack_frame(frame);
    let z = cross(x, y)?;
    let [u, v, w] = uvw;
    let out = [
        o[0] + x[0] * u + y[0] * v + z[0] * w,
        o[1] + x[1] * u + y[1] * v + z[1] * w,
        o[2] + x[2] * u + y[2] * v + z[2] * w,
    ];
    finite3(out).then_some(out)
}

/// Convert world point to CPlane-local coordinates `(u, v, w)`.
pub fn frame_from_world(frame: &[f64; FRAME_DOUBLES], point: [f64; 3]) -> Option<[f64; 3]> {
    if !finite9(frame) || !finite3(point) {
        return None;
    }
    let (o, x, y) = unpack_frame(frame);
    let z = cross(x, y)?;
    let d = [point[0] - o[0], point[1] - o[1], point[2] - o[2]];
    let out = [dot(d, x)?, dot(d, y)?, dot(d, z)?];
    finite3(out).then_some(out)
}

/// Convert CPlane-local direction `(u, v, w)` to world direction (ignoring origin).
pub fn frame_vector_to_world(frame: &[f64; FRAME_DOUBLES], uvw: [f64; 3]) -> Option<[f64; 3]> {
    if !finite9(frame) || !finite3(uvw) {
        return None;
    }
    let (_o, x, y) = unpack_frame(frame);
    let z = cross(x, y)?;
    let [u, v, w] = uvw;
    let out = [
        x[0] * u + y[0] * v + z[0] * w,
        x[1] * u + y[1] * v + z[1] * w,
        x[2] * u + y[2] * v + z[2] * w,
    ];
    finite3(out).then_some(out)
}

/// Shift the frame origin along `zaxis = xaxis x yaxis` by `distance`.
pub fn frame_elevated(
    frame: &[f64; FRAME_DOUBLES],
    distance: f64,
) -> Result<[f64; FRAME_DOUBLES], i32> {
    if !finite9(frame) || !distance.is_finite() {
        return Err(ERR_ABI);
    }
    let (o, x, y) = unpack_frame(frame);
    let valid = frame_init(o, x, y)?;
    let (vo, vx, vy) = unpack_frame(&valid);
    let Some(z) = cross(vx, vy) else {
        return Err(ERR_DEGENERATE);
    };
    let new_o = [
        vo[0] + z[0] * distance,
        vo[1] + z[1] * distance,
        vo[2] + z[2] * distance,
    ];
    if !finite3(new_o) {
        return Err(ERR_DEGENERATE);
    }
    Ok(pack_frame(new_o, vx, vy))
}

/// Component-wise approximate equality of two frames within `1e-9`.
pub fn frames_equal(a: &[f64; FRAME_DOUBLES], b: &[f64; FRAME_DOUBLES]) -> Option<bool> {
    if !finite9(a) || !finite9(b) {
        return None;
    }
    Some(
        a.iter()
            .zip(b.iter())
            .all(|(lhs, rhs)| (lhs - rhs).abs() < FRAME_EQ_TOL),
    )
}

/// Build the CPlane of a view from its camera frame:
/// `x = normalize(direction x up)`, `y = normalize((-direction) x x)`, `z = x x y = -direction`.
pub fn from_camera(
    direction: [f64; 3],
    up: [f64; 3],
    origin: [f64; 3],
) -> Option<[f64; FRAME_DOUBLES]> {
    if !finite3(direction) || !finite3(up) || !finite3(origin) {
        return None;
    }
    let d = normalize(direction)?;
    let u = normalize(up)?;
    let x = normalize(cross(d, u)?)?;
    let neg_d = [-d[0], -d[1], -d[2]];
    let y = normalize(cross(neg_d, x)?)?;
    frame_init(origin, x, y).ok()
}

/// Closest point on an axis line to a view ray (skew-line closest approach).
pub fn ray_axis_point(
    origin: [f64; 3],
    direction: [f64; 3],
    axis_origin: [f64; 3],
    axis_direction: [f64; 3],
) -> Option<[f64; 3]> {
    if !finite3(origin) || !finite3(direction) || !finite3(axis_origin) || !finite3(axis_direction)
    {
        return None;
    }
    let w = [
        origin[0] - axis_origin[0],
        origin[1] - axis_origin[1],
        origin[2] - axis_origin[2],
    ];
    let aa = dot(axis_direction, axis_direction)?;
    let dd = dot(direction, direction)?;
    let ad = dot(axis_direction, direction)?;
    let wa = dot(w, axis_direction)?;
    let wd = dot(w, direction)?;
    let denom = aa * dd - ad * ad;
    if !denom.is_finite() || aa <= 0.0 || dd <= 0.0 || denom.abs() < RAY_AXIS_DENOM_EPS {
        return None;
    }
    let t = (dd * wa - ad * wd) / denom;
    if !t.is_finite() {
        return None;
    }
    let out = [
        axis_origin[0] + axis_direction[0] * t,
        axis_origin[1] + axis_direction[1] * t,
        axis_origin[2] + axis_direction[2] * t,
    ];
    finite3(out).then_some(out)
}

/// Intersect a ray `origin + t * direction` (`t >= 0`) with a plane `(plane_origin, plane_normal)`.
pub fn ray_plane_intersect(
    origin: [f64; 3],
    direction: [f64; 3],
    plane_origin: [f64; 3],
    plane_normal: [f64; 3],
) -> Option<[f64; 3]> {
    if !finite3(origin) || !finite3(direction) || !finite3(plane_origin) || !finite3(plane_normal) {
        return None;
    }
    let denom = dot(direction, plane_normal)?;
    if denom.abs() < RAY_PLANE_EPS {
        return None;
    }
    let t = (dot(plane_origin, plane_normal)? - dot(origin, plane_normal)?) / denom;
    if !t.is_finite() || t < 0.0 {
        return None;
    }
    let out = [
        origin[0] + direction[0] * t,
        origin[1] + direction[1] * t,
        origin[2] + direction[2] * t,
    ];
    finite3(out).then_some(out)
}

// ---------------------------------------------------------------------------
// C ABI helpers & exports
// ---------------------------------------------------------------------------

#[inline]
fn spans_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a_start = a as usize;
    let b_start = b as usize;
    let Some(a_end) = a_start.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_bytes) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

#[inline]
unsafe fn read_f64_array<const N: usize>(ptr: *const f64) -> Option<[f64; N]> {
    if !raw_span_is_valid(ptr, N) {
        return None;
    }
    let mut buf = [0.0f64; N];
    unsafe { ptr::copy_nonoverlapping(ptr, buf.as_mut_ptr(), N) };
    buf.iter().all(|c| c.is_finite()).then_some(buf)
}

#[inline]
unsafe fn write_f64_array<const N: usize>(out: *mut f64, vals: [f64; N]) {
    unsafe { ptr::copy_nonoverlapping(vals.as_ptr(), out, N) };
}

/// Return the CPlane math C ABI version (`1`).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_cplane_abi() -> u32 {
    CPLANE_MATH_ABI_VERSION
}

/// Compute `dot(a, b)` for 3-element `f64` vectors.
///
/// # Safety
///
/// `a` and `b` must reference 3 readable `f64` values; `out` must reference 1
/// writable `f64` disjoint from `a` and `b`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_dot(
    a: *const f64,
    b: *const f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 1)
        || spans_overlap(a, 3, out.cast_const(), 1)
        || spans_overlap(b, 3, out.cast_const(), 1)
    {
        return ERR_ABI;
    }
    let (Some(va), Some(vb)) = (unsafe { read_f64_array::<3>(a) }, unsafe {
        read_f64_array::<3>(b)
    }) else {
        return ERR_ABI;
    };
    let Some(res) = dot(va, vb) else {
        return ERR_ABI;
    };
    unsafe { ptr::write(out, res) };
    OK
}

/// Compute `cross(a, b)` for 3-element `f64` vectors.
///
/// # Safety
///
/// `a` and `b` must reference 3 readable `f64` values; `out` must reference 3
/// writable `f64` values disjoint from `a` and `b`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_cross(
    a: *const f64,
    b: *const f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 3)
        || spans_overlap(a, 3, out.cast_const(), 3)
        || spans_overlap(b, 3, out.cast_const(), 3)
    {
        return ERR_ABI;
    }
    let (Some(va), Some(vb)) = (unsafe { read_f64_array::<3>(a) }, unsafe {
        read_f64_array::<3>(b)
    }) else {
        return ERR_ABI;
    };
    let Some(res) = cross(va, vb) else {
        return ERR_ABI;
    };
    unsafe { write_f64_array(out, res) };
    OK
}

/// Normalize a 3-element `f64` vector. Returns `ERR_DEGENERATE` if length `< 1e-9`.
///
/// # Safety
///
/// `v` must reference 3 readable `f64` values; `out` must reference 3 writable
/// `f64` values disjoint from `v`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_normalize(v: *const f64, out: *mut f64) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 3) || spans_overlap(v, 3, out.cast_const(), 3) {
        return ERR_ABI;
    }
    let Some(vv) = (unsafe { read_f64_array::<3>(v) }) else {
        return ERR_ABI;
    };
    let Some(res) = normalize(vv) else {
        return ERR_DEGENERATE;
    };
    unsafe { write_f64_array(out, res) };
    OK
}

/// Validate and normalize `(origin, xaxis, yaxis)` into a 9-double frame buffer.
///
/// # Safety
///
/// `origin`, `xaxis`, `yaxis` must reference 3 readable `f64` values; `out_frame`
/// must reference at least `out_len` (>= 9) writable `f64` values disjoint from inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_frame_init(
    origin: *const f64,
    xaxis: *const f64,
    yaxis: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    if out_len < FRAME_DOUBLES
        || !raw_span_is_valid(out_frame.cast_const(), out_len)
        || spans_overlap(origin, 3, out_frame.cast_const(), out_len)
        || spans_overlap(xaxis, 3, out_frame.cast_const(), out_len)
        || spans_overlap(yaxis, 3, out_frame.cast_const(), out_len)
    {
        return ERR_ABI;
    }
    let (Some(o), Some(x), Some(y)) = (
        unsafe { read_f64_array::<3>(origin) },
        unsafe { read_f64_array::<3>(xaxis) },
        unsafe { read_f64_array::<3>(yaxis) },
    ) else {
        return ERR_ABI;
    };
    match frame_init(o, x, y) {
        Ok(frame) => {
            unsafe { write_f64_array(out_frame, frame) };
            OK
        }
        Err(code) => code,
    }
}

/// Convert CPlane-local point `(u, v, w)` to world coordinates.
///
/// # Safety
///
/// `frame` must reference 9 readable `f64` values, `uvw` 3 readable `f64` values,
/// and `out` 3 writable `f64` values disjoint from inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_to_world(
    frame: *const f64,
    uvw: *const f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 3)
        || spans_overlap(frame, FRAME_DOUBLES, out.cast_const(), 3)
        || spans_overlap(uvw, 3, out.cast_const(), 3)
    {
        return ERR_ABI;
    }
    let (Some(f), Some(v)) = (unsafe { read_f64_array::<FRAME_DOUBLES>(frame) }, unsafe {
        read_f64_array::<3>(uvw)
    }) else {
        return ERR_ABI;
    };
    let Some(res) = frame_to_world(&f, v) else {
        return ERR_ABI;
    };
    unsafe { write_f64_array(out, res) };
    OK
}

/// Convert world point `(x, y, z)` to CPlane-local coordinates `(u, v, w)`.
///
/// # Safety
///
/// `frame` must reference 9 readable `f64` values, `point` 3 readable `f64` values,
/// and `out` 3 writable `f64` values disjoint from inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_from_world(
    frame: *const f64,
    point: *const f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 3)
        || spans_overlap(frame, FRAME_DOUBLES, out.cast_const(), 3)
        || spans_overlap(point, 3, out.cast_const(), 3)
    {
        return ERR_ABI;
    }
    let (Some(f), Some(p)) = (unsafe { read_f64_array::<FRAME_DOUBLES>(frame) }, unsafe {
        read_f64_array::<3>(point)
    }) else {
        return ERR_ABI;
    };
    let Some(res) = frame_from_world(&f, p) else {
        return ERR_ABI;
    };
    unsafe { write_f64_array(out, res) };
    OK
}

/// Convert CPlane-local direction `(u, v, w)` to world direction (ignoring origin).
///
/// # Safety
///
/// `frame` must reference 9 readable `f64` values, `uvw` 3 readable `f64` values,
/// and `out` 3 writable `f64` values disjoint from inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_vector_to_world(
    frame: *const f64,
    uvw: *const f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 3)
        || spans_overlap(frame, FRAME_DOUBLES, out.cast_const(), 3)
        || spans_overlap(uvw, 3, out.cast_const(), 3)
    {
        return ERR_ABI;
    }
    let (Some(f), Some(v)) = (unsafe { read_f64_array::<FRAME_DOUBLES>(frame) }, unsafe {
        read_f64_array::<3>(uvw)
    }) else {
        return ERR_ABI;
    };
    let Some(res) = frame_vector_to_world(&f, v) else {
        return ERR_ABI;
    };
    unsafe { write_f64_array(out, res) };
    OK
}

/// Shift frame origin along its normal by `distance`.
///
/// # Safety
///
/// `frame` must reference 9 readable `f64` values; `out_frame` must reference at
/// least `out_len` (>= 9) writable `f64` values disjoint from `frame`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_elevated(
    frame: *const f64,
    distance: f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    if out_len < FRAME_DOUBLES
        || !distance.is_finite()
        || !raw_span_is_valid(out_frame.cast_const(), out_len)
        || spans_overlap(frame, FRAME_DOUBLES, out_frame.cast_const(), out_len)
    {
        return ERR_ABI;
    }
    let Some(f) = (unsafe { read_f64_array::<FRAME_DOUBLES>(frame) }) else {
        return ERR_ABI;
    };
    match frame_elevated(&f, distance) {
        Ok(res) => {
            unsafe { write_f64_array(out_frame, res) };
            OK
        }
        Err(code) => code,
    }
}

/// Compare two 9-double frames within `1e-9` component tolerance.
///
/// # Safety
///
/// `a` and `b` must reference 9 readable `f64` values; `out_equal` must reference
/// 1 writable `u8` disjoint from `a` and `b`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_frames_equal(
    a: *const f64,
    b: *const f64,
    out_equal: *mut u8,
) -> i32 {
    if !raw_span_is_valid(out_equal.cast_const(), 1)
        || spans_overlap(a, FRAME_DOUBLES, out_equal.cast_const(), 1)
        || spans_overlap(b, FRAME_DOUBLES, out_equal.cast_const(), 1)
    {
        return ERR_ABI;
    }
    let (Some(fa), Some(fb)) = (unsafe { read_f64_array::<FRAME_DOUBLES>(a) }, unsafe {
        read_f64_array::<FRAME_DOUBLES>(b)
    }) else {
        return ERR_ABI;
    };
    let Some(eq) = frames_equal(&fa, &fb) else {
        return ERR_ABI;
    };
    unsafe { ptr::write(out_equal, u8::from(eq)) };
    OK
}

/// Build a CPlane frame from camera `(direction, up, origin)`.
///
/// # Safety
///
/// `direction`, `up`, `origin` must reference 3 readable `f64` values; `out_frame`
/// must reference at least `out_len` (>= 9) writable `f64` values disjoint from inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_from_camera(
    direction: *const f64,
    up: *const f64,
    origin: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    if out_len < FRAME_DOUBLES
        || !raw_span_is_valid(out_frame.cast_const(), out_len)
        || spans_overlap(direction, 3, out_frame.cast_const(), out_len)
        || spans_overlap(up, 3, out_frame.cast_const(), out_len)
        || spans_overlap(origin, 3, out_frame.cast_const(), out_len)
    {
        return ERR_ABI;
    }
    let (Some(d), Some(u), Some(o)) = (
        unsafe { read_f64_array::<3>(direction) },
        unsafe { read_f64_array::<3>(up) },
        unsafe { read_f64_array::<3>(origin) },
    ) else {
        return ERR_ABI;
    };
    let Some(res) = from_camera(d, u, o) else {
        return ERR_DEGENERATE;
    };
    unsafe { write_f64_array(out_frame, res) };
    OK
}

/// Closest point on an axis line to a view ray.
///
/// # Safety
///
/// All four input pointers must reference 3 readable `f64` values; `out` must
/// reference 3 writable `f64` values disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_ray_axis_point(
    origin: *const f64,
    direction: *const f64,
    axis_origin: *const f64,
    axis_direction: *const f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 3)
        || spans_overlap(origin, 3, out.cast_const(), 3)
        || spans_overlap(direction, 3, out.cast_const(), 3)
        || spans_overlap(axis_origin, 3, out.cast_const(), 3)
        || spans_overlap(axis_direction, 3, out.cast_const(), 3)
    {
        return ERR_ABI;
    }
    let (Some(o), Some(d), Some(ao), Some(ad)) = (
        unsafe { read_f64_array::<3>(origin) },
        unsafe { read_f64_array::<3>(direction) },
        unsafe { read_f64_array::<3>(axis_origin) },
        unsafe { read_f64_array::<3>(axis_direction) },
    ) else {
        return ERR_ABI;
    };
    let Some(res) = ray_axis_point(o, d, ao, ad) else {
        return ERR_DEGENERATE;
    };
    unsafe { write_f64_array(out, res) };
    OK
}

/// Intersect a ray with a plane.
///
/// # Safety
///
/// All four input pointers must reference 3 readable `f64` values; `out` must
/// reference 3 writable `f64` values disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_ray_plane_intersect(
    origin: *const f64,
    direction: *const f64,
    plane_origin: *const f64,
    plane_normal: *const f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 3)
        || spans_overlap(origin, 3, out.cast_const(), 3)
        || spans_overlap(direction, 3, out.cast_const(), 3)
        || spans_overlap(plane_origin, 3, out.cast_const(), 3)
        || spans_overlap(plane_normal, 3, out.cast_const(), 3)
    {
        return ERR_ABI;
    }
    let (Some(o), Some(d), Some(po), Some(pn)) = (
        unsafe { read_f64_array::<3>(origin) },
        unsafe { read_f64_array::<3>(direction) },
        unsafe { read_f64_array::<3>(plane_origin) },
        unsafe { read_f64_array::<3>(plane_normal) },
    ) else {
        return ERR_ABI;
    };
    let Some(res) = ray_plane_intersect(o, d, po, pn) else {
        return ERR_DEGENERATE;
    };
    unsafe { write_f64_array(out, res) };
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn vec_close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
    }

    fn assert_orthonormal_right_handed(frame: &[f64; 9], expected_neg_dir: [f64; 3]) {
        let (_o, x, y) = unpack_frame(frame);
        let z = cross(x, y).expect("cross");
        let lx = dot(x, x).expect("dot").sqrt();
        let ly = dot(y, y).expect("dot").sqrt();
        let lz = dot(z, z).expect("dot").sqrt();
        assert!((lx - 1.0).abs() <= 1e-15, "|x|={lx}");
        assert!((ly - 1.0).abs() <= 1e-15, "|y|={ly}");
        assert!((lz - 1.0).abs() <= 1e-15, "|z|={lz}");
        assert!(dot(x, y).expect("dot").abs() <= 1e-15);
        assert!(dot(x, z).expect("dot").abs() <= 1e-15);
        assert!(dot(y, z).expect("dot").abs() <= 1e-15);
        let handed = dot(cross(x, y).expect("cross"), z).expect("dot");
        assert!(handed > 0.999_999_999_999_999, "handed={handed}");
        let view_align = dot(cross(x, y).expect("cross"), expected_neg_dir).expect("dot");
        assert!(
            view_align > 0.999_999_999_999_999,
            "view_align={view_align} (z must point toward viewer -direction)"
        );
    }

    #[test]
    fn from_camera_six_standard_views_and_skewed_perspective() {
        let standard_cases = [
            (
                "Top",
                [0.0, 0.0, -1.0],
                [0.0, 1.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ),
            (
                "Bottom",
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0],
                [-1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ),
            (
                "Front",
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
            ),
            (
                "Back",
                [0.0, -1.0, 0.0],
                [0.0, 0.0, 1.0],
                [-1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
            ),
            (
                "Right",
                [-1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ),
            (
                "Left",
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, -1.0, 0.0],
                [0.0, 0.0, 1.0],
            ),
        ];
        for (name, dir, up, want_x, want_y) in standard_cases {
            let f = from_camera(dir, up, [0.0, 0.0, 0.0]).expect(name);
            let neg_d = [-dir[0], -dir[1], -dir[2]];
            assert_orthonormal_right_handed(&f, neg_d);
            let (_o, x, y) = unpack_frame(&f);
            assert!(
                vec_close(x, want_x, 1e-15),
                "{name} x={x:?} want {want_x:?}"
            );
            assert!(
                vec_close(y, want_y, 1e-15),
                "{name} y={y:?} want {want_y:?}"
            );
        }

        // Skewed perspective camera (non-unit, non-orthogonal up, shifted origin)
        let dir = [-1.2, 2.3, -1.7];
        let up = [0.35, -0.15, 1.0];
        let origin = [3.5, -2.25, 7.0];
        let f = from_camera(dir, up, origin).expect("skewed perspective");
        let d_unit = normalize(dir).expect("d_unit");
        let u_unit = normalize(up).expect("u_unit");
        let neg_d = [-d_unit[0], -d_unit[1], -d_unit[2]];
        assert_orthonormal_right_handed(&f, neg_d);
        let (o, x, y) = unpack_frame(&f);
        assert!(vec_close(o, origin, 1e-15));
        // x must point in the direction of (direction x up), y must align positively with up
        assert!(dot(x, cross(d_unit, u_unit).expect("cross")).expect("dot") > 0.0);
        assert!(dot(y, u_unit).expect("dot") > 0.0);

        // Degenerate camera frames return None
        assert!(from_camera([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0; 3]).is_none());
        assert!(from_camera([0.0, 0.0, -1.0], [0.0, 0.0, 0.0], [0.0; 3]).is_none());
        assert!(from_camera([0.0, 0.0, -1.0], [0.0, 0.0, 1.0], [0.0; 3]).is_none());
    }

    #[test]
    fn ray_plane_intersect_hit_parallel_and_behind() {
        // Oblique hit on z = 5 plane
        let hit = ray_plane_intersect(
            [1.0, 2.0, 10.0],
            [0.5, -1.0, -2.5],
            [0.0, 0.0, 5.0],
            [0.0, 0.0, 1.0],
        )
        .expect("oblique hit");
        assert!(vec_close(hit, [2.0, 0.0, 5.0], 1e-12), "hit={hit:?}");

        // Hit at t = 0 (origin lies on plane)
        let hit0 = ray_plane_intersect(
            [3.0, 4.0, 5.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.0, 5.0],
            [0.0, 0.0, 1.0],
        )
        .expect("t=0 hit");
        assert!(vec_close(hit0, [3.0, 4.0, 5.0], 1e-12));

        // Parallel miss (exact and near-parallel within 1e-9, both away from and toward plane)
        assert!(ray_plane_intersect(
            [0.0, 0.0, 5.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0]
        )
        .is_none());
        assert!(ray_plane_intersect(
            [0.0, 0.0, 5.0],
            [1.0, 0.0, 1e-12],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0]
        )
        .is_none());
        assert!(ray_plane_intersect(
            [0.0, 0.0, 5.0],
            [1.0, 0.0, -1e-12],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0]
        )
        .is_none());

        // Behind-origin miss (t < 0)
        assert!(ray_plane_intersect(
            [0.0, 0.0, 10.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0]
        )
        .is_none());
    }

    #[test]
    fn ray_axis_point_skew_lines_independent_closed_form() {
        // Worked example: ray at (0, -20, 7) along +Y, axis at origin along +Z -> (0, 0, 7)
        let p = ray_axis_point(
            [0.0, -20.0, 7.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        )
        .expect("worked example");
        assert!(vec_close(p, [0.0, 0.0, 7.0], 1e-12));

        // General skew lines verified against independent orthogonality of the shortest segment:
        // p(t) on axis and q(s) on ray achieve closest approach iff (q(s) - p(t)) ⟂ a AND ⟂ d.
        let ray_o = [4.0, -7.0, 2.5];
        let ray_d = [-1.5, 3.0, 0.75];
        let ax_o = [-2.0, 1.0, -3.0];
        let ax_d = [0.6, 0.2, 1.8];
        let p = ray_axis_point(ray_o, ray_d, ax_o, ax_d).expect("skew");

        // Independent closed-form projection of `p` onto the ray to find `q(s)`:
        let dp = [p[0] - ray_o[0], p[1] - ray_o[1], p[2] - ray_o[2]];
        let s = dot(dp, ray_d).expect("dot") / dot(ray_d, ray_d).expect("dot");
        let q = [
            ray_o[0] + ray_d[0] * s,
            ray_o[1] + ray_d[1] * s,
            ray_o[2] + ray_d[2] * s,
        ];
        let conn = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
        assert!(
            dot(conn, ax_d).expect("dot").abs() < 1e-12,
            "conn.a={:?}",
            dot(conn, ax_d)
        );
        assert!(
            dot(conn, ray_d).expect("dot").abs() < 1e-12,
            "conn.d={:?}",
            dot(conn, ray_d)
        );

        // Parallel and degenerate cases return None
        assert!(ray_axis_point(
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 2.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0]
        )
        .is_none());
        assert!(ray_axis_point([0.0; 3], [0.0; 3], [0.0; 3], [0.0, 0.0, 1.0]).is_none());
        assert!(ray_axis_point([0.0; 3], [1.0, 0.0, 0.0], [0.0; 3], [0.0; 3]).is_none());
    }

    #[test]
    fn world_plane_world_round_trip_points_and_vectors() {
        let frame = from_camera([-1.0, 2.0, -1.5], [0.2, 0.3, 1.0], [11.5, -4.25, 8.75])
            .expect("tilted frame");
        let world_pts = [
            [0.0, 0.0, 0.0],
            [11.5, -4.25, 8.75],
            [-123.456, 78.9, 42.125],
            [12.5, -24.75, 36.125],
        ];
        for wp in world_pts {
            let local = frame_from_world(&frame, wp).expect("from_world");
            let back = frame_to_world(&frame, local).expect("to_world");
            assert!(
                vec_close(back, wp, 1e-12),
                "point round-trip {wp:?} -> {back:?}"
            );
        }

        // Vector round-trip: direction in local -> world -> project back onto frame axes
        let origin_frame = [
            0.0, 0.0, 0.0, frame[3], frame[4], frame[5], frame[6], frame[7], frame[8],
        ];
        let local_vecs = [
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [3.5, -7.25, 1.125],
        ];
        for lv in local_vecs {
            let wv = frame_vector_to_world(&frame, lv).expect("vector_to_world");
            let back = frame_from_world(&origin_frame, wv).expect("vector back");
            assert!(
                vec_close(back, lv, 1e-12),
                "vector round-trip {lv:?} -> {back:?}"
            );
        }
    }

    #[test]
    fn frame_init_elevated_and_equality() {
        let f = frame_init([1.0, 2.0, 3.0], [2.0, 0.0, 0.0], [0.0, 3.0, 0.0]).expect("init");
        assert!(vec_close([f[3], f[4], f[5]], [1.0, 0.0, 0.0], 1e-15));
        assert!(vec_close([f[6], f[7], f[8]], [0.0, 1.0, 0.0], 1e-15));

        assert_eq!(
            frame_init([0.0; 3], [0.0; 3], [0.0, 1.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            frame_init([0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
            Err(ERR_NOT_PERPENDICULAR)
        );

        let el = frame_elevated(&f, -4.5).expect("elevated");
        assert!(vec_close([el[0], el[1], el[2]], [1.0, 2.0, -1.5], 1e-12));

        let mut near = f;
        near[0] += 1e-11;
        assert_eq!(frames_equal(&f, &near), Some(true));
        near[0] += 1e-6;
        assert_eq!(frames_equal(&f, &near), Some(false));
    }

    #[test]
    fn ffi_maybe_uninit_overlap_null_and_non_finite_safety() {
        assert_eq!(narwhal_pure_core_cplane_abi(), 1);

        let v1 = [1.0, 2.0, 3.0];
        let v2 = [4.0, 5.0, 6.0];
        let o = [0.0, 0.0, 0.0];
        let ex = [1.0, 0.0, 0.0];
        let ey = [0.0, 1.0, 0.0];
        let ez = [0.0, 0.0, 1.0];
        let neg_z = [0.0, 0.0, -1.0];
        let nan3 = [f64::NAN, 0.0, 0.0];
        let inf3 = [f64::INFINITY, 0.0, 0.0];
        let top_frame = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let nan_frame = [f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

        // 1. dot: MaybeUninit, input==input valid, overlap, null, non-finite
        let mut out_s = MaybeUninit::<f64>::uninit();
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_dot(v1.as_ptr(), v2.as_ptr(), out_s.as_mut_ptr()) },
            OK
        );
        assert!((unsafe { out_s.assume_init() } - 32.0).abs() < 1e-15);
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_dot(v1.as_ptr(), v1.as_ptr(), out_s.as_mut_ptr()) },
            OK
        );
        assert!((unsafe { out_s.assume_init() } - 14.0).abs() < 1e-15);
        let mut buf = [99.0; 3];
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_dot(buf.as_ptr(), v2.as_ptr(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_dot(v1.as_ptr(), buf.as_ptr(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_dot(ptr::null(), v2.as_ptr(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_dot(v1.as_ptr(), ptr::null(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_dot(v1.as_ptr(), v2.as_ptr(), ptr::null_mut()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_dot(nan3.as_ptr(), v2.as_ptr(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(buf, [99.0; 3]);

        // 2. cross: MaybeUninit, overlap, null, non-finite
        let mut out3 = MaybeUninit::<[f64; 3]>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_cross(ex.as_ptr(), ey.as_ptr(), out3.as_mut_ptr().cast())
            },
            OK
        );
        assert!(vec_close(unsafe { out3.assume_init() }, ez, 1e-15));
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_cross(buf.as_ptr(), ey.as_ptr(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_cross(ex.as_ptr(), buf.as_ptr(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_cross(ptr::null(), ey.as_ptr(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_cross(ex.as_ptr(), ptr::null(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_cross(ex.as_ptr(), ey.as_ptr(), ptr::null_mut()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_cross(inf3.as_ptr(), ey.as_ptr(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(buf, [99.0; 3]);

        // 3. normalize: MaybeUninit, overlap, null, non-finite, zero
        let mut out_n = MaybeUninit::<[f64; 3]>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_normalize(
                    [3.0, 4.0, 0.0].as_ptr(),
                    out_n.as_mut_ptr().cast(),
                )
            },
            OK
        );
        assert!(vec_close(
            unsafe { out_n.assume_init() },
            [0.6, 0.8, 0.0],
            1e-15
        ));
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_normalize(buf.as_ptr(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_normalize(ptr::null(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_normalize(v1.as_ptr(), ptr::null_mut()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_normalize(nan3.as_ptr(), buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_normalize(o.as_ptr(), buf.as_mut_ptr()) },
            ERR_DEGENERATE
        );
        assert_eq!(buf, [99.0; 3]);

        // 4. frame_init: MaybeUninit, short buffer, overlap, null, non-finite
        let mut out9 = MaybeUninit::<[f64; 9]>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frame_init(
                    o.as_ptr(),
                    ex.as_ptr(),
                    ey.as_ptr(),
                    out9.as_mut_ptr().cast(),
                    9,
                )
            },
            OK
        );
        assert_eq!(unsafe { out9.assume_init() }, top_frame);
        let mut fbuf = [77.0; 9];
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frame_init(
                    o.as_ptr(),
                    ex.as_ptr(),
                    ey.as_ptr(),
                    fbuf.as_mut_ptr(),
                    8,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frame_init(
                    fbuf.as_ptr(),
                    ex.as_ptr(),
                    ey.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frame_init(
                    o.as_ptr(),
                    fbuf.as_ptr(),
                    ey.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frame_init(
                    o.as_ptr(),
                    ex.as_ptr(),
                    fbuf.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frame_init(
                    ptr::null(),
                    ex.as_ptr(),
                    ey.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frame_init(
                    o.as_ptr(),
                    ptr::null(),
                    ey.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frame_init(
                    o.as_ptr(),
                    ex.as_ptr(),
                    ptr::null(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frame_init(
                    o.as_ptr(),
                    ex.as_ptr(),
                    ey.as_ptr(),
                    ptr::null_mut(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frame_init(
                    nan3.as_ptr(),
                    ex.as_ptr(),
                    ey.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(fbuf, [77.0; 9]);

        // 5. to_world, 6. from_world, 7. vector_to_world
        for func in [
            narwhal_pure_core_cplane_to_world,
            narwhal_pure_core_cplane_from_world,
            narwhal_pure_core_cplane_vector_to_world,
        ] {
            let mut out_w = MaybeUninit::<[f64; 3]>::uninit();
            assert_eq!(
                unsafe { func(top_frame.as_ptr(), v1.as_ptr(), out_w.as_mut_ptr().cast()) },
                OK
            );
            assert!(vec_close(unsafe { out_w.assume_init() }, v1, 1e-15));
            assert_eq!(
                unsafe { func(fbuf.as_ptr(), v1.as_ptr(), fbuf.as_mut_ptr()) },
                ERR_ABI
            );
            assert_eq!(
                unsafe { func(top_frame.as_ptr(), buf.as_ptr(), buf.as_mut_ptr()) },
                ERR_ABI
            );
            assert_eq!(
                unsafe { func(ptr::null(), v1.as_ptr(), buf.as_mut_ptr()) },
                ERR_ABI
            );
            assert_eq!(
                unsafe { func(top_frame.as_ptr(), ptr::null(), buf.as_mut_ptr()) },
                ERR_ABI
            );
            assert_eq!(
                unsafe { func(top_frame.as_ptr(), v1.as_ptr(), ptr::null_mut()) },
                ERR_ABI
            );
            assert_eq!(
                unsafe { func(nan_frame.as_ptr(), v1.as_ptr(), buf.as_mut_ptr()) },
                ERR_ABI
            );
            assert_eq!(
                unsafe { func(top_frame.as_ptr(), nan3.as_ptr(), buf.as_mut_ptr()) },
                ERR_ABI
            );
            assert_eq!(buf, [99.0; 3]);
            assert_eq!(fbuf, [77.0; 9]);
        }

        // 8. elevated
        let mut out_el = MaybeUninit::<[f64; 9]>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_elevated(
                    top_frame.as_ptr(),
                    5.0,
                    out_el.as_mut_ptr().cast(),
                    9,
                )
            },
            OK
        );
        assert!(vec_close(
            [
                unsafe { out_el.assume_init() }[0],
                unsafe { out_el.assume_init() }[1],
                unsafe { out_el.assume_init() }[2]
            ],
            [0.0, 0.0, 5.0],
            1e-15
        ));
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_elevated(top_frame.as_ptr(), 5.0, fbuf.as_mut_ptr(), 8)
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_elevated(fbuf.as_ptr(), 5.0, fbuf.as_mut_ptr(), 9) },
            ERR_ABI
        );
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_elevated(ptr::null(), 5.0, fbuf.as_mut_ptr(), 9) },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_elevated(
                    top_frame.as_ptr(),
                    f64::NAN,
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_elevated(nan_frame.as_ptr(), 1.0, fbuf.as_mut_ptr(), 9)
            },
            ERR_ABI
        );
        assert_eq!(fbuf, [77.0; 9]);

        // 9. frames_equal
        let mut out_eq = MaybeUninit::<u8>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frames_equal(
                    top_frame.as_ptr(),
                    top_frame.as_ptr(),
                    out_eq.as_mut_ptr(),
                )
            },
            OK
        );
        assert_eq!(unsafe { out_eq.assume_init() }, 1);
        let mut eq_sentinel = 42u8;
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frames_equal(
                    fbuf.as_ptr(),
                    top_frame.as_ptr(),
                    fbuf.as_mut_ptr().cast(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frames_equal(
                    top_frame.as_ptr(),
                    fbuf.as_ptr(),
                    fbuf.as_mut_ptr().cast(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frames_equal(
                    ptr::null(),
                    top_frame.as_ptr(),
                    &mut eq_sentinel,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frames_equal(
                    top_frame.as_ptr(),
                    ptr::null(),
                    &mut eq_sentinel,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frames_equal(
                    top_frame.as_ptr(),
                    top_frame.as_ptr(),
                    ptr::null_mut(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_frames_equal(
                    nan_frame.as_ptr(),
                    top_frame.as_ptr(),
                    &mut eq_sentinel,
                )
            },
            ERR_ABI
        );
        assert_eq!(eq_sentinel, 42);

        // 10. from_camera
        let mut out_cam = MaybeUninit::<[f64; 9]>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_from_camera(
                    neg_z.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    out_cam.as_mut_ptr().cast(),
                    9,
                )
            },
            OK
        );
        assert_eq!(unsafe { out_cam.assume_init() }, top_frame);
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_from_camera(
                    neg_z.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    fbuf.as_mut_ptr(),
                    8,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_from_camera(
                    fbuf.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_from_camera(
                    neg_z.as_ptr(),
                    fbuf.as_ptr(),
                    o.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_from_camera(
                    neg_z.as_ptr(),
                    ey.as_ptr(),
                    fbuf.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_from_camera(
                    ptr::null(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_from_camera(
                    neg_z.as_ptr(),
                    ptr::null(),
                    o.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_from_camera(
                    neg_z.as_ptr(),
                    ey.as_ptr(),
                    ptr::null(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_from_camera(
                    neg_z.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    ptr::null_mut(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_from_camera(
                    nan3.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    fbuf.as_mut_ptr(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(fbuf, [77.0; 9]);

        // 11. ray_axis_point
        let mut out_ra = MaybeUninit::<[f64; 3]>::uninit();
        let ro = [0.0, -20.0, 7.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    ro.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    out_ra.as_mut_ptr().cast(),
                )
            },
            OK
        );
        assert!(vec_close(
            unsafe { out_ra.assume_init() },
            [0.0, 0.0, 7.0],
            1e-12
        ));
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    buf.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    ro.as_ptr(),
                    buf.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    ro.as_ptr(),
                    ey.as_ptr(),
                    buf.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    ro.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    buf.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    ptr::null(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    ro.as_ptr(),
                    ptr::null(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    ro.as_ptr(),
                    ey.as_ptr(),
                    ptr::null(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    ro.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    ptr::null(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    ro.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    ptr::null_mut(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_axis_point(
                    nan3.as_ptr(),
                    ey.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(buf, [99.0; 3]);

        // 12. ray_plane_intersect
        let mut out_rp = MaybeUninit::<[f64; 3]>::uninit();
        let ro2 = [1.0, 2.0, 10.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    ro2.as_ptr(),
                    neg_z.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    out_rp.as_mut_ptr().cast(),
                )
            },
            OK
        );
        assert!(vec_close(
            unsafe { out_rp.assume_init() },
            [1.0, 2.0, 0.0],
            1e-12
        ));
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    buf.as_ptr(),
                    neg_z.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    ro2.as_ptr(),
                    buf.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    ro2.as_ptr(),
                    neg_z.as_ptr(),
                    buf.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    ro2.as_ptr(),
                    neg_z.as_ptr(),
                    o.as_ptr(),
                    buf.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    ptr::null(),
                    neg_z.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    ro2.as_ptr(),
                    ptr::null(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    ro2.as_ptr(),
                    neg_z.as_ptr(),
                    ptr::null(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    ro2.as_ptr(),
                    neg_z.as_ptr(),
                    o.as_ptr(),
                    ptr::null(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    ro2.as_ptr(),
                    neg_z.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    ptr::null_mut(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_ray_plane_intersect(
                    inf3.as_ptr(),
                    neg_z.as_ptr(),
                    o.as_ptr(),
                    ez.as_ptr(),
                    buf.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(buf, [99.0; 3]);

        // Misaligned pointer rejected
        let raw_bytes = [0u8; 32];
        let misaligned = unsafe { raw_bytes.as_ptr().add(1) }.cast::<f64>();
        assert_eq!(
            unsafe { narwhal_pure_core_cplane_normalize(misaligned, buf.as_mut_ptr()) },
            ERR_ABI
        );
        assert_eq!(buf, [99.0; 3]);
    }
}
