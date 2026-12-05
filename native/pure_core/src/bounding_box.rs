//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure bounding-box frame projection, union, and world-point arithmetic for
//! the `BoundingBox` command.
//!
//! All coordinates and frame axes cross the C ABI as explicit finite `f64`
//! values; no host callbacks occur inside numeric loops.

use crate::{checked_slice, checked_slice_mut, raw_span_is_valid};
use std::mem::size_of;

const OK: i32 = 0;
const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_EMPTY: i32 = -4;
const MAX_BOUNDS: usize = 10_000_000;

fn ranges_overlap<T>(a: *const T, a_len: usize, b: *const T, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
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
fn to_world(
    origin: [f64; 3],
    xaxis: [f64; 3],
    yaxis: [f64; 3],
    zaxis: [f64; 3],
    u: f64,
    v: f64,
    w: f64,
) -> [f64; 3] {
    [
        origin[0] + xaxis[0] * u + yaxis[0] * v + zaxis[0] * w,
        origin[1] + xaxis[1] * u + yaxis[1] * v + zaxis[1] * w,
        origin[2] + xaxis[2] * u + yaxis[2] * v + zaxis[2] * w,
    ]
}

#[inline]
fn all_finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub origin: [f64; 3],
    pub xaxis: [f64; 3],
    pub yaxis: [f64; 3],
    pub zaxis: [f64; 3],
}

fn decode_frame(frame: &[f64], has_zaxis: u32) -> Option<Frame> {
    if has_zaxis > 1 || !all_finite(frame) {
        return None;
    }
    let expected = if has_zaxis == 1 { 12 } else { 9 };
    if frame.len() != expected {
        return None;
    }
    let origin = [frame[0], frame[1], frame[2]];
    let xaxis = [frame[3], frame[4], frame[5]];
    let yaxis = [frame[6], frame[7], frame[8]];
    let zaxis = if has_zaxis == 1 {
        [frame[9], frame[10], frame[11]]
    } else {
        cross(xaxis, yaxis)
    };
    if !all_finite(&zaxis) {
        return None;
    }
    Some(Frame {
        origin,
        xaxis,
        yaxis,
        zaxis,
    })
}

/// Return the 8 corners of an axis-aligned box in `x -> y -> z` order as 24 `f64` values.
pub fn corners(min: [f64; 3], max: [f64; 3]) -> Option<[f64; 24]> {
    if !all_finite(&min) || !all_finite(&max) {
        return None;
    }
    let xs = [min[0], max[0]];
    let ys = [min[1], max[1]];
    let zs = [min[2], max[2]];
    let mut out = [0.0; 24];
    let mut idx = 0;
    for x in xs {
        for y in ys {
            for z in zs {
                out[idx] = x;
                out[idx + 1] = y;
                out[idx + 2] = z;
                idx += 3;
            }
        }
    }
    Some(out)
}

/// Project an axis-aligned world box into `frame` and return `[min_u, min_v, min_w, max_u, max_v, max_w]`.
pub fn frame_bounds(min: [f64; 3], max: [f64; 3], frame: Frame) -> Option<[f64; 6]> {
    if !all_finite(&frame.origin)
        || !all_finite(&frame.xaxis)
        || !all_finite(&frame.yaxis)
        || !all_finite(&frame.zaxis)
    {
        return None;
    }
    let all_corners = corners(min, max)?;
    let mut lo = [0.0; 3];
    let mut hi = [0.0; 3];
    let (corner_triples, _) = all_corners.as_chunks::<3>();
    for (i, corner) in corner_triples.iter().enumerate() {
        let d = [
            corner[0] - frame.origin[0],
            corner[1] - frame.origin[1],
            corner[2] - frame.origin[2],
        ];
        let p = [
            dot(d, frame.xaxis),
            dot(d, frame.yaxis),
            dot(d, frame.zaxis),
        ];
        if !all_finite(&p) {
            return None;
        }
        if i == 0 {
            lo = p;
            hi = p;
        } else {
            for k in 0..3 {
                if p[k] < lo[k] {
                    lo[k] = p[k];
                }
                if p[k] > hi[k] {
                    hi[k] = p[k];
                }
            }
        }
    }
    Some([lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]])
}

/// Union a slice of packed `[min_x, min_y, min_z, max_x, max_y, max_z]` bounds.
pub fn union_bounds(bounds: &[f64]) -> Result<[f64; 6], i32> {
    if bounds.is_empty() {
        return Err(ERR_EMPTY);
    }
    if !bounds.len().is_multiple_of(6) || !all_finite(bounds) {
        return Err(ERR_INPUT);
    }
    let (items, _) = bounds.as_chunks::<6>();
    let mut out = items[0];
    for item in items.iter().skip(1) {
        for k in 0..3 {
            if item[k] < out[k] {
                out[k] = item[k];
            }
            if item[3 + k] > out[3 + k] {
                out[3 + k] = item[3 + k];
            }
        }
    }
    Ok(out)
}

/// Return `[p1.x, p1.y, p1.z, p2.x, p2.y, p2.z, height]` in world coordinates for an exact box producer.
pub fn box_points(min: [f64; 3], max: [f64; 3], frame: Frame) -> Option<[f64; 7]> {
    if !all_finite(&min)
        || !all_finite(&max)
        || !all_finite(&frame.origin)
        || !all_finite(&frame.xaxis)
        || !all_finite(&frame.yaxis)
        || !all_finite(&frame.zaxis)
    {
        return None;
    }
    let p1 = to_world(
        frame.origin,
        frame.xaxis,
        frame.yaxis,
        frame.zaxis,
        min[0],
        min[1],
        min[2],
    );
    let p2 = to_world(
        frame.origin,
        frame.xaxis,
        frame.yaxis,
        frame.zaxis,
        max[0],
        max[1],
        min[2],
    );
    let height = max[2] - min[2];
    let out = [p1[0], p1[1], p1[2], p2[0], p2[1], p2[2], height];
    all_finite(&out).then_some(out)
}

/// Compute the 8 corners of an axis-aligned box into `output` (`capacity >= 24`).
///
/// Returns 0 on success, -1 on null/misaligned/overlapping pointers, -2 on non-finite input,
/// and -3 on insufficient output capacity. No output is written on any error.
///
/// # Safety
/// `minimum` and `maximum` must reference 3 readable `f64` values; `output` must reference
/// `capacity` writable `f64` values and must not overlap any input span.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bounding_box_corners_v1(
    minimum: *const f64,
    maximum: *const f64,
    output: *mut f64,
    capacity: usize,
) -> i32 {
    if capacity < 24 {
        return ERR_SIZE;
    }
    let Some(min_s) = (unsafe { checked_slice(minimum, 3) }) else {
        return ERR_NULL;
    };
    let Some(max_s) = (unsafe { checked_slice(maximum, 3) }) else {
        return ERR_NULL;
    };
    if !raw_span_is_valid(output.cast_const(), 24)
        || ranges_overlap(minimum, 3, output.cast_const(), 24)
        || ranges_overlap(maximum, 3, output.cast_const(), 24)
    {
        return ERR_NULL;
    }
    let Some(result) = corners(
        [min_s[0], min_s[1], min_s[2]],
        [max_s[0], max_s[1], max_s[2]],
    ) else {
        return ERR_INPUT;
    };
    let Some(out) = (unsafe { checked_slice_mut(output, 24) }) else {
        return ERR_NULL;
    };
    out.copy_from_slice(&result);
    OK
}

/// Project an axis-aligned world box into `frame` (`9` or `12` `f64`s depending on `has_zaxis`).
///
/// Writes `[min_u, min_v, min_w, max_u, max_v, max_w]` into `output` (`capacity >= 6`).
/// Returns 0 on success, -1 on pointer/overlap error, -2 on invalid/non-finite input, -3 on
/// insufficient capacity. No output is written on any error.
///
/// # Safety
/// `minimum` and `maximum` must reference 3 readable `f64` values; `frame` must reference `12`
/// (`has_zaxis == 1`) or `9` (`has_zaxis == 0`) readable `f64` values; `output` must reference
/// `capacity` writable `f64` values without overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bounding_box_frame_bounds_v1(
    minimum: *const f64,
    maximum: *const f64,
    frame: *const f64,
    has_zaxis: u32,
    output: *mut f64,
    capacity: usize,
) -> i32 {
    if has_zaxis > 1 {
        return ERR_INPUT;
    }
    if capacity < 6 {
        return ERR_SIZE;
    }
    let frame_len = if has_zaxis == 1 { 12 } else { 9 };
    let Some(min_s) = (unsafe { checked_slice(minimum, 3) }) else {
        return ERR_NULL;
    };
    let Some(max_s) = (unsafe { checked_slice(maximum, 3) }) else {
        return ERR_NULL;
    };
    let Some(frame_s) = (unsafe { checked_slice(frame, frame_len) }) else {
        return ERR_NULL;
    };
    if !raw_span_is_valid(output.cast_const(), 6)
        || ranges_overlap(minimum, 3, output.cast_const(), 6)
        || ranges_overlap(maximum, 3, output.cast_const(), 6)
        || ranges_overlap(frame, frame_len, output.cast_const(), 6)
    {
        return ERR_NULL;
    }
    let Some(decoded) = decode_frame(frame_s, has_zaxis) else {
        return ERR_INPUT;
    };
    let Some(result) = frame_bounds(
        [min_s[0], min_s[1], min_s[2]],
        [max_s[0], max_s[1], max_s[2]],
        decoded,
    ) else {
        return ERR_INPUT;
    };
    let Some(out) = (unsafe { checked_slice_mut(output, 6) }) else {
        return ERR_NULL;
    };
    out.copy_from_slice(&result);
    OK
}

/// Union `count` packed `[min_u, min_v, min_w, max_u, max_v, max_w]` bounds into `output`.
///
/// Returns 0 on success, -1 on pointer/overlap error, -2 on non-finite/excessive input, -3 on
/// insufficient capacity, -4 on `count == 0`. No output is written on any error.
///
/// # Safety
/// `bounds` must reference `6 * count` readable `f64` values (or may be null when `count == 0`);
/// `output` must reference `capacity` writable `f64` values without overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bounding_box_union_v1(
    bounds: *const f64,
    count: usize,
    output: *mut f64,
    capacity: usize,
) -> i32 {
    if capacity < 6 {
        return ERR_SIZE;
    }
    if !raw_span_is_valid(output.cast_const(), 6) {
        return ERR_NULL;
    }
    if count == 0 {
        return ERR_EMPTY;
    }
    if count > MAX_BOUNDS {
        return ERR_INPUT;
    }
    let Some(total) = count.checked_mul(6) else {
        return ERR_INPUT;
    };
    let Some(bounds_s) = (unsafe { checked_slice(bounds, total) }) else {
        return ERR_NULL;
    };
    if ranges_overlap(bounds, total, output.cast_const(), 6) {
        return ERR_NULL;
    }
    let result = match union_bounds(bounds_s) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let Some(out) = (unsafe { checked_slice_mut(output, 6) }) else {
        return ERR_NULL;
    };
    out.copy_from_slice(&result);
    OK
}

/// Convert frame-space bounds `[min_u, min_v, min_w, max_u, max_v, max_w]` and `frame` into
/// `[p1.x, p1.y, p1.z, p2.x, p2.y, p2.z, height]` (`capacity >= 7`).
///
/// Returns 0 on success, -1 on pointer/overlap error, -2 on invalid/non-finite input, -3 on
/// insufficient capacity. No output is written on any error.
///
/// # Safety
/// `bounds` must reference 6 readable `f64` values; `frame` must reference `12` (`has_zaxis == 1`)
/// or `9` (`has_zaxis == 0`) readable `f64` values; `output` must reference `capacity` writable
/// `f64` values without overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bounding_box_points_v1(
    bounds: *const f64,
    frame: *const f64,
    has_zaxis: u32,
    output: *mut f64,
    capacity: usize,
) -> i32 {
    if has_zaxis > 1 {
        return ERR_INPUT;
    }
    if capacity < 7 {
        return ERR_SIZE;
    }
    let frame_len = if has_zaxis == 1 { 12 } else { 9 };
    let Some(bounds_s) = (unsafe { checked_slice(bounds, 6) }) else {
        return ERR_NULL;
    };
    let Some(frame_s) = (unsafe { checked_slice(frame, frame_len) }) else {
        return ERR_NULL;
    };
    if !raw_span_is_valid(output.cast_const(), 7)
        || ranges_overlap(bounds, 6, output.cast_const(), 7)
        || ranges_overlap(frame, frame_len, output.cast_const(), 7)
    {
        return ERR_NULL;
    }
    let Some(decoded) = decode_frame(frame_s, has_zaxis) else {
        return ERR_INPUT;
    };
    let Some(result) = box_points(
        [bounds_s[0], bounds_s[1], bounds_s[2]],
        [bounds_s[3], bounds_s[4], bounds_s[5]],
        decoded,
    ) else {
        return ERR_INPUT;
    };
    let Some(out) = (unsafe { checked_slice_mut(output, 7) }) else {
        return ERR_NULL;
    };
    out.copy_from_slice(&result);
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(a: &[f64], b: &[f64], tol: f64) {
        assert_eq!(a.len(), b.len());
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            assert!(
                (x - y).abs() <= tol,
                "index {i}: {x} vs {y} (diff {})",
                (x - y).abs()
            );
        }
    }

    #[test]
    fn corners_match_xyz_lexicographic_order() {
        let got = corners([1.0, 2.0, 3.0], [4.0, 5.0, 6.0]).unwrap();
        let expected = [
            1.0, 2.0, 3.0, //
            1.0, 2.0, 6.0, //
            1.0, 5.0, 3.0, //
            1.0, 5.0, 6.0, //
            4.0, 2.0, 3.0, //
            4.0, 2.0, 6.0, //
            4.0, 5.0, 3.0, //
            4.0, 5.0, 6.0, //
        ];
        assert_eq!(got, expected);
    }

    #[test]
    fn frame_bounds_rotated_and_translated_frame() {
        // 45-degree rotation in XY with origin at (10, -5, 2)
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let origin = [10.0, -5.0, 2.0];
        let xaxis = [s, s, 0.0];
        let yaxis = [-s, s, 0.0];
        let zaxis = cross(xaxis, yaxis);
        // Box [10, 12] x [-5, -3] x [2, 7]
        // Relative corners in XY: (0,0), (2,0), (0,2), (2,2)
        // u = s*(dx + dy) => min 0, max 4*s = 2*sqrt(2)
        // v = s*(-dx + dy) => min -2*s = -sqrt(2), max 2*s = sqrt(2)
        // w = z - 2 => [0, 5]
        let frame = Frame {
            origin,
            xaxis,
            yaxis,
            zaxis,
        };
        let got = frame_bounds([10.0, -5.0, 2.0], [12.0, -3.0, 7.0], frame).unwrap();
        assert_close(&got, &[0.0, -2.0 * s, 0.0, 4.0 * s, 2.0 * s, 5.0], 1e-12);
    }

    #[test]
    fn frame_bounds_3d_tilted_frame_and_box_points_roundtrip() {
        // Right-handed frame rotated around X by 30 deg and Z by 60 deg, translated
        let a = std::f64::consts::FRAC_PI_3;
        let b = std::f64::consts::FRAC_PI_6;
        let xaxis = [a.cos(), a.sin(), 0.0];
        let raw_y = [-a.sin() * b.cos(), a.cos() * b.cos(), b.sin()];
        let zaxis = cross(xaxis, raw_y);
        let origin = [-3.5, 4.25, 1.5];
        let frame = Frame {
            origin,
            xaxis,
            yaxis: raw_y,
            zaxis,
        };

        let bounds = frame_bounds([-1.0, -2.0, 0.5], [3.0, 5.0, 4.5], frame).unwrap();
        let pts = box_points(
            [bounds[0], bounds[1], bounds[2]],
            [bounds[3], bounds[4], bounds[5]],
            frame,
        )
        .unwrap();

        // Base points share minimum w; height is max_w - min_w
        assert_close(&[pts[6]], &[bounds[5] - bounds[2]], 1e-12);
        let p1_local = [
            dot(
                [pts[0] - origin[0], pts[1] - origin[1], pts[2] - origin[2]],
                xaxis,
            ),
            dot(
                [pts[0] - origin[0], pts[1] - origin[1], pts[2] - origin[2]],
                raw_y,
            ),
            dot(
                [pts[0] - origin[0], pts[1] - origin[1], pts[2] - origin[2]],
                zaxis,
            ),
        ];
        let p2_local = [
            dot(
                [pts[3] - origin[0], pts[4] - origin[1], pts[5] - origin[2]],
                xaxis,
            ),
            dot(
                [pts[3] - origin[0], pts[4] - origin[1], pts[5] - origin[2]],
                raw_y,
            ),
            dot(
                [pts[3] - origin[0], pts[4] - origin[1], pts[5] - origin[2]],
                zaxis,
            ),
        ];
        assert_close(&p1_local, &[bounds[0], bounds[1], bounds[2]], 1e-12);
        assert_close(&p2_local, &[bounds[3], bounds[4], bounds[2]], 1e-12);
    }

    #[test]
    fn union_handles_single_multiple_negative_extrema_and_empty() {
        assert_eq!(union_bounds(&[]), Err(ERR_EMPTY));
        let single = union_bounds(&[-5.0, -2.0, 0.0, 1.0, 3.0, 4.0]).unwrap();
        assert_eq!(single, [-5.0, -2.0, 0.0, 1.0, 3.0, 4.0]);

        let multi = union_bounds(&[
            -1.0, 2.0, -3.0, 4.0, 5.0, 6.0, //
            -10.0, 1.0, 0.0, 2.0, 8.0, 7.0, //
            0.0, -4.0, -9.0, 9.0, 3.0, 1.0, //
        ])
        .unwrap();
        assert_eq!(multi, [-10.0, -4.0, -9.0, 9.0, 8.0, 7.0]);
    }

    #[test]
    fn ffi_preserves_output_on_all_errors_and_handles_missing_zaxis() {
        let sentinel = f64::from_bits(0x7ff8_0000_0000_0017);
        let min = [0.0, 1.0, 2.0];
        let max = [3.0, 4.0, 5.0];
        let frame9 = [1.0, 2.0, 3.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0];
        let mut out6 = [sentinel; 6];
        let mut out7 = [sentinel; 7];
        let mut out24 = [sentinel; 24];

        unsafe {
            // Short capacity leaves buffers untouched
            assert_eq!(
                narwhal_pure_core_bounding_box_corners_v1(
                    min.as_ptr(),
                    max.as_ptr(),
                    out24.as_mut_ptr(),
                    23
                ),
                ERR_SIZE
            );
            assert!(out24.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // Null / overlap refusal
            assert_eq!(
                narwhal_pure_core_bounding_box_corners_v1(
                    std::ptr::null(),
                    max.as_ptr(),
                    out24.as_mut_ptr(),
                    24
                ),
                ERR_NULL
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_frame_bounds_v1(
                    min.as_ptr(),
                    max.as_ptr(),
                    frame9.as_ptr(),
                    2,
                    out6.as_mut_ptr(),
                    6
                ),
                ERR_INPUT
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_union_v1(std::ptr::null(), 0, out6.as_mut_ptr(), 6),
                ERR_EMPTY
            );
            assert!(out6.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // Non-finite input leaves output untouched
            let bad = [f64::NAN, 0.0, 0.0];
            assert_eq!(
                narwhal_pure_core_bounding_box_frame_bounds_v1(
                    bad.as_ptr(),
                    max.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    out6.as_mut_ptr(),
                    6
                ),
                ERR_INPUT
            );
            assert!(out6.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // Overlap refusal
            let mut overlap_buf = [1.0; 24];
            assert_eq!(
                narwhal_pure_core_bounding_box_union_v1(
                    overlap_buf.as_ptr(),
                    1,
                    overlap_buf.as_mut_ptr(),
                    6
                ),
                ERR_NULL
            );

            // Overflowing projection is caught cleanly
            let huge = [1.5e308, 1.5e308, 0.0];
            let rot = [
                0.0,
                0.0,
                0.0,
                std::f64::consts::FRAC_1_SQRT_2,
                std::f64::consts::FRAC_1_SQRT_2,
                0.0,
                -std::f64::consts::FRAC_1_SQRT_2,
                std::f64::consts::FRAC_1_SQRT_2,
                0.0,
            ];
            assert_eq!(
                narwhal_pure_core_bounding_box_frame_bounds_v1(
                    min.as_ptr(),
                    huge.as_ptr(),
                    rot.as_ptr(),
                    0,
                    out6.as_mut_ptr(),
                    6
                ),
                ERR_INPUT
            );
            assert!(out6.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // Valid 9-double frame (derived zaxis) + box_points round-trip
            assert_eq!(
                narwhal_pure_core_bounding_box_frame_bounds_v1(
                    min.as_ptr(),
                    max.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    out6.as_mut_ptr(),
                    6
                ),
                OK
            );
            assert_close(&out6, &[-1.0, -2.0, -1.0, 2.0, 1.0, 2.0], 1e-12);

            assert_eq!(
                narwhal_pure_core_bounding_box_points_v1(
                    out6.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    out7.as_mut_ptr(),
                    7
                ),
                OK
            );
            assert_close(&out7, &[3.0, 1.0, 2.0, 0.0, 4.0, 2.0, 3.0], 1e-12);
        }
    }
}
