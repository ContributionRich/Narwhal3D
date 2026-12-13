//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only ordered segment stitching for PolyCurve display points
//! (`bridge._curve_display_points`).
//!
//! Consumes already-resolved ordered per-segment 3D display points and
//! concatenates them into a single display polyline, suppressing only the
//! first point of a subsequent segment when its Euclidean distance to the
//! previous emitted point is strictly less than [`JOINT_TOLERANCE`] (`1e-9`).
//!
//! Authority: DISPLAY ONLY. Never document curve join, welding, exact recipe,
//! or topology changes.

use std::mem::{align_of, size_of};
use std::ptr;

/// Exact strict joint-suppression threshold matching `bridge._curve_display_points`.
pub const JOINT_TOLERANCE: f64 = 1e-9;

/// Maximum accepted number of input segments per call.
pub const MAX_SEGMENTS: usize = 1 << 18;

/// Maximum accepted number of input or output 3D points per call.
pub const MAX_POINTS: usize = 1 << 20;

/// C ABI status: null, misaligned, wrapping, or aliasing pointer.
pub const ERR_POINTER: i32 = -1;

/// C ABI status: malformed lengths/offsets, nonfinite coordinate, overflowing
/// distance, or resource bound exceeded.
pub const ERR_INPUT: i32 = -2;

/// C ABI status: output capacity smaller than required point count; `*out_count`
/// is updated with the exact required count and `out_points` is left untouched.
pub const ERR_SIZE: i32 = -3;

fn point_at(points: &[f64], index: usize) -> Option<[f64; 3]> {
    let base = index.checked_mul(3)?;
    let end = base.checked_add(3)?;
    match points.get(base..end)? {
        [x, y, z] => Some([*x, *y, *z]),
        _ => None,
    }
}

fn distance_3d(a: [f64; 3], b: [f64; 3]) -> Option<f64> {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    let dist_sq = dx * dx + dy * dy + dz * dz;
    if !dist_sq.is_finite() {
        return None;
    }
    let dist = dist_sq.sqrt();
    if !dist.is_finite() {
        return None;
    }
    Some(dist)
}

/// Stitch ordered per-segment 3D display points into a single display polyline.
///
/// `points` contains flattened `x, y, z` coordinates (`3 * point_count` values).
/// `segment_offsets` has length `segment_count + 1` with `segment_offsets[0] == 0`,
/// non-decreasing entries, and `segment_offsets[segment_count] == point_count`.
///
/// For each non-empty segment after at least one point has been emitted, if the
/// Euclidean distance from the last emitted point to the segment's first point
/// is strictly `< 1e-9`, that first point is suppressed so the shared joint is
/// emitted once. Disjoint segments retain all points in order without gap repair.
pub fn stitch_ordered_segments(
    points: &[f64],
    segment_offsets: &[usize],
) -> Result<Vec<[f64; 3]>, i32> {
    let Some(&first_offset) = segment_offsets.first() else {
        return Err(ERR_INPUT);
    };
    let Some(&last_offset) = segment_offsets.last() else {
        return Err(ERR_INPUT);
    };
    let segment_count = segment_offsets.len() - 1;
    if segment_count > MAX_SEGMENTS || !points.len().is_multiple_of(3) {
        return Err(ERR_INPUT);
    }
    let point_count = points.len() / 3;
    if point_count > MAX_POINTS || first_offset != 0 || last_offset != point_count {
        return Err(ERR_INPUT);
    }
    for pair in segment_offsets.windows(2) {
        let [start, end] = match pair {
            [a, b] => [*a, *b],
            _ => return Err(ERR_INPUT),
        };
        if start > end {
            return Err(ERR_INPUT);
        }
    }
    if !points.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }

    let mut out = Vec::new();
    out.try_reserve(point_count).map_err(|_| ERR_INPUT)?;

    for pair in segment_offsets.windows(2) {
        let [start, end] = match pair {
            [a, b] => [*a, *b],
            _ => return Err(ERR_INPUT),
        };
        if start == end {
            continue;
        }
        let mut seg_start = start;
        if let Some(&prev) = out.last() {
            let Some(first) = point_at(points, start) else {
                return Err(ERR_INPUT);
            };
            let Some(dist) = distance_3d(prev, first) else {
                return Err(ERR_INPUT);
            };
            if dist < JOINT_TOLERANCE {
                seg_start = start.checked_add(1).ok_or(ERR_INPUT)?;
            }
        }
        for idx in seg_start..end {
            let Some(pt) = point_at(points, idx) else {
                return Err(ERR_INPUT);
            };
            out.push(pt);
        }
    }

    Ok(out)
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Caller-buffer C ABI for ordered PolyCurve display segment stitching.
///
/// Two-pass size-query / write contract:
/// - Pass `out_points = NULL, out_capacity = 0` to query the exact required
///   point count in `*out_count` (returns `0` if empty, [`ERR_SIZE`] if non-empty).
/// - On [`ERR_POINTER`] (`-1`) or [`ERR_INPUT`] (`-2`), neither `out_points`
///   nor `out_count` is modified.
/// - On [`ERR_SIZE`] (`-3`), `*out_count` is set to the exact required point
///   count and `out_points` is left untouched.
/// - On `0`, `*out_count` is set to the emitted point count and
///   `out_points[..(*out_count) * 3]` receives the flattened `x, y, z` points.
///
/// # Safety
/// - `out_count` must be valid and writable for one `usize` (uninitialized
///   storage such as `MaybeUninit<usize>` is supported).
/// - `segment_offsets` must be valid and readable for `segment_count + 1` initialized `usize` values.
/// - When `point_count > 0`, `points` must be valid and readable for `point_count * 3` initialized `f64` values.
/// - When `out_capacity > 0`, `out_points` must be valid and writable for `out_capacity * 3` `f64` values
///   (uninitialized storage such as `MaybeUninit<f64>` is supported).
/// - Mutable output spans (`out_points`, `out_count`) must not overlap each other or any input span.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_polycurve_display_stitch_v1(
    points: *const f64,
    point_count: usize,
    segment_offsets: *const usize,
    segment_count: usize,
    out_points: *mut f64,
    out_capacity: usize,
    out_count: *mut usize,
) -> i32 {
    if !crate::raw_span_is_valid(out_count.cast_const(), 1) {
        return ERR_POINTER;
    }
    let Some(out_count_range) = byte_range(out_count.cast_const(), 1) else {
        return ERR_POINTER;
    };
    if segment_count > MAX_SEGMENTS || point_count > MAX_POINTS || out_capacity > MAX_POINTS {
        return ERR_INPUT;
    }
    let Some(offsets_len) = segment_count.checked_add(1) else {
        return ERR_INPUT;
    };
    let Some(coord_count) = point_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(out_coord_cap) = out_capacity.checked_mul(3) else {
        return ERR_INPUT;
    };

    if !crate::raw_span_is_valid(out_points.cast_const(), out_coord_cap) {
        return ERR_POINTER;
    }
    let Some(offsets_range) = byte_range(segment_offsets, offsets_len) else {
        return ERR_POINTER;
    };
    let Some(points_range) = byte_range(points, coord_count) else {
        return ERR_POINTER;
    };
    let Some(out_points_range) = byte_range(out_points.cast_const(), out_coord_cap) else {
        return ERR_POINTER;
    };

    if ranges_overlap(out_count_range, offsets_range)
        || ranges_overlap(out_count_range, points_range)
        || ranges_overlap(out_points_range, out_count_range)
        || ranges_overlap(out_points_range, offsets_range)
        || ranges_overlap(out_points_range, points_range)
    {
        return ERR_POINTER;
    }

    let Some(offsets_slice) = (unsafe { crate::checked_slice(segment_offsets, offsets_len) })
    else {
        return ERR_POINTER;
    };
    let Some(points_slice) = (unsafe { crate::checked_slice(points, coord_count) }) else {
        return ERR_POINTER;
    };

    let stitched = match stitch_ordered_segments(points_slice, offsets_slice) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let required = stitched.len();
    if required > out_capacity {
        // SAFETY: `out_count` was validated for alignment, non-null, single-`usize` span,
        // and disjointness from all inputs and `out_points`. `ptr::write` supports
        // uninitialized caller storage.
        unsafe {
            ptr::write(out_count, required);
        }
        return ERR_SIZE;
    }

    if required > 0 {
        let Some(required_coords) = required.checked_mul(3) else {
            return ERR_INPUT;
        };
        if !crate::raw_span_is_valid(out_points.cast_const(), required_coords) {
            return ERR_POINTER;
        }
        let flat = stitched.as_flattened();
        // SAFETY: `out_points` was validated for alignment, non-null, non-wrapping
        // span, sufficient capacity (`required <= out_capacity`), and disjointness from
        // all input buffers and `out_count`. Using `ptr::copy_nonoverlapping` avoids
        // forming `&mut [f64]` over potentially uninitialized (`MaybeUninit`) memory.
        unsafe {
            ptr::copy_nonoverlapping(flat.as_ptr(), out_points, required_coords);
        }
    }
    // SAFETY: `out_count` was validated for alignment, non-null, single-`usize` span,
    // and disjointness from all inputs and `out_points`. `ptr::write` supports
    // uninitialized caller storage.
    unsafe {
        ptr::write(out_count, required);
    }
    0
}
