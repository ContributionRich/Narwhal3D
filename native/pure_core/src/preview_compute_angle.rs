//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only four-point measurement guide packet for `Angle`.
//! Never document, measurement, or manufacturing geometry.

use std::mem::{align_of, size_of};

/// Maximum number of picked 3-D points accepted by the `Angle` guide family.
pub const MAX_ANGLE_POINTS: usize = 4;
/// Maximum number of guide polylines emitted by `Angle`.
pub const MAX_ANGLE_ROWS: usize = 2;
/// Maximum number of flat `f64` coordinate values (`2 rows * 2 points * 3`).
pub const MAX_ANGLE_VALUES: usize = 12;
/// Upper bound on caller-supplied output capacities to reject excessive sizes.
pub const MAX_OUTPUT_CAPACITY: usize = 1024;

/// 3-D world coordinate in binary64 document length units.
pub type Point = [f64; 3];

/// Two-pass size/write metadata for the `Angle` measurement guide packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnglePreviewMetadata {
    /// Total number of `f64` coordinate values (`total_points * 3`).
    pub values: usize,
    /// Number of polylines (`0`, `1`, or `2`).
    pub rows: usize,
}

/// Compute the `Angle` measurement guide polylines for 0..=4 picked points and a cursor.
///
/// - 0 points (including object-only mode): empty packet (no preview rows).
/// - 1 point `[A]`: `[[A, cursor]]`.
/// - 2 points `[A, B]`: `[[A, B], [A, cursor]]` (second line anchored at `A`, not `B`).
/// - 3 points `[A, B, C]`: `[[A, B], [C, cursor]]`.
/// - 4 points `[A, B, C, D]`: `[[A, B], [C, D]]` (cursor ignored once both lines are fixed).
///
/// Refuses nonfinite coordinates or more than 4 picked points with `Err(-2)`.
pub fn compute_angle_guide(points: &[Point], cursor: Point) -> Result<Vec<Vec<Point>>, i32> {
    if !cursor.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }
    if points.len() > MAX_ANGLE_POINTS {
        return Err(-2);
    }
    if !points.iter().flatten().all(|v| v.is_finite()) {
        return Err(-2);
    }
    let rows = match points {
        [] => Vec::new(),
        [a] => vec![vec![*a, cursor]],
        [a, b] => vec![vec![*a, *b], vec![*a, cursor]],
        [a, b, c] => vec![vec![*a, *b], vec![*c, cursor]],
        [a, b, c, d] => vec![vec![*a, *b], vec![*c, *d]],
        _ => return Err(-2),
    };
    Ok(rows)
}

fn parse_point(slice: &[f64]) -> Option<Point> {
    match slice {
        [x, y, z] => Some([*x, *y, *z]),
        _ => None,
    }
}

fn range<T>(p: *const T, n: usize) -> Option<(usize, usize)> {
    if p.is_null() || !(p as usize).is_multiple_of(align_of::<T>()) {
        return None;
    }
    let bytes = n.checked_mul(size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    Some((p as usize, (p as usize).checked_add(bytes)?))
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Bounded two-pass size-query/write C ABI for the `Angle` measurement guide family.
///
/// Returns:
/// - `0`: success (`positions`, `row_offsets`, and `metadata` written; if `rows == 0`,
///   `values == 0` and no output buffer elements are required or written).
/// - `-1`: null, misaligned, overflowing, or aliased pointer/layout.
/// - `-2`: invalid point count (> 4), excessive capacity, or nonfinite coordinate.
/// - `-3`: undersized `positions_capacity` or `row_offsets_capacity` (size query;
///   `metadata` is populated with required `values` and `rows`, while `positions` and
///   `row_offsets` are left untouched).
///
/// Transactional guarantee: on `-1` or `-2`, neither `positions`, `row_offsets`, nor
/// `metadata` is modified. On `-3`, only `metadata` is updated.
///
/// # Safety
///
/// All nonempty spans must reference live readable/writable allocations. `cursor` must
/// point to 3 readable `f64`s and `metadata` must point to 1 writable
/// `AnglePreviewMetadata`. Pointer validity is the caller's obligation.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_angle_v1(
    points: *const f64,
    point_count: usize,
    cursor: *const f64,
    positions: *mut f64,
    positions_capacity: usize,
    row_offsets: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut AnglePreviewMetadata,
) -> i32 {
    let Some(mr) = range(metadata, 1) else {
        return -1;
    };
    let Some(cr) = range(cursor, 3) else {
        return -1;
    };
    if overlaps(mr, cr) {
        return -1;
    }

    if positions_capacity > MAX_OUTPUT_CAPACITY || row_offsets_capacity > MAX_OUTPUT_CAPACITY {
        return -2;
    }

    let pr = if point_count == 0 {
        None
    } else {
        if points.is_null() || !(points as usize).is_multiple_of(align_of::<f64>()) {
            return -1;
        }
        if point_count > MAX_ANGLE_POINTS {
            return -2;
        }
        let Some(point_values) = point_count.checked_mul(3) else {
            return -1;
        };
        let Some(r) = range(points, point_values) else {
            return -1;
        };
        if overlaps(r, mr) {
            return -1;
        }
        Some(r)
    };

    let pos_r = if positions_capacity == 0 {
        None
    } else {
        let Some(r) = range(positions, positions_capacity) else {
            return -1;
        };
        if overlaps(r, mr) || overlaps(r, cr) || pr.is_some_and(|p| overlaps(r, p)) {
            return -1;
        }
        Some(r)
    };

    if row_offsets_capacity != 0 {
        let Some(off_r) = range(row_offsets, row_offsets_capacity) else {
            return -1;
        };
        if overlaps(off_r, mr)
            || overlaps(off_r, cr)
            || pr.is_some_and(|p| overlaps(off_r, p))
            || pos_r.is_some_and(|p| overlaps(off_r, p))
        {
            return -1;
        }
    }

    let cursor_slice = unsafe { std::slice::from_raw_parts(cursor, 3) };
    let Some(cursor_pt) = parse_point(cursor_slice) else {
        return -2;
    };

    let mut parsed_points = Vec::with_capacity(point_count);
    if point_count != 0 {
        let Some(point_values) = point_count.checked_mul(3) else {
            return -1;
        };
        let pts_slice = unsafe { std::slice::from_raw_parts(points, point_values) };
        for chunk in pts_slice.chunks_exact(3) {
            let Some(pt) = parse_point(chunk) else {
                return -2;
            };
            parsed_points.push(pt);
        }
    }

    let rows = match compute_angle_guide(&parsed_points, cursor_pt) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let mut total_points: usize = 0;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return -2;
        };
        total_points = next;
    }
    let Some(total_values) = total_points.checked_mul(3) else {
        return -2;
    };
    let meta = AnglePreviewMetadata {
        values: total_values,
        rows: rows.len(),
    };

    if meta.rows == 0 {
        unsafe { *metadata = meta };
        return 0;
    }

    let Some(needed_offsets) = meta.rows.checked_add(1) else {
        return -2;
    };
    if positions_capacity < meta.values || row_offsets_capacity < needed_offsets {
        unsafe { *metadata = meta };
        return -3;
    }

    if meta.values != 0 {
        let out_pos = unsafe { std::slice::from_raw_parts_mut(positions, meta.values) };
        for (dst, value) in out_pos.iter_mut().zip(rows.iter().flatten().flatten()) {
            *dst = *value;
        }
    }
    let out_off = unsafe { std::slice::from_raw_parts_mut(row_offsets, needed_offsets) };
    let mut running: usize = 0;
    let mut off_iter = out_off.iter_mut();
    if let Some(first) = off_iter.next() {
        *first = 0;
    }
    for (dst, row) in off_iter.zip(rows.iter()) {
        running += row.len();
        *dst = running;
    }
    unsafe { *metadata = meta };
    0
}
