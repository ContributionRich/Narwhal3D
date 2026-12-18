//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only native Revolve axis and angle-circle preview packet.
//!
//! Authority: DISPLAY ONLY. The returned rows are viewport samples/guides,
//! never authoritative curves, surfaces, or recipes.
use crate::detmath::DetMath;

use std::mem::size_of;
use std::ptr;
use std::slice;

use crate::preview_primitives;

/// Maximum allowed circle segment count, matching `preview_primitives`.
pub const MAX_SEGMENTS: usize = 100_000;
/// Maximum number of polylines returned in a Revolve preview packet:
/// `[axis_start, axis_end]`, angle circle, and `[origin, projection]`.
pub const MAX_ROWS: usize = 3;
/// Maximum flat `f64` coordinate count: 2 (axis) + (MAX_SEGMENTS + 1) (ring) + 2 (guide) points.
pub const MAX_POSITIONS_VALUES: usize = (MAX_SEGMENTS + 5) * 3;
/// Upper bound on caller-supplied `row_offsets_capacity` to prevent absurd sizing.
pub const MAX_ROW_OFFSETS_CAPACITY: usize = 1024;

pub const STATUS_OK: i32 = 0;
pub const STATUS_POINTER_ERROR: i32 = -1;
pub const STATUS_INPUT_ERROR: i32 = -2;
pub const STATUS_CAPACITY: i32 = -3;

pub const STAGE_EMPTY: u32 = 0;
pub const STAGE_AXIS_START: u32 = 1;
pub const STAGE_AXIS_END: u32 = 2;

const AXIS_EPS: f64 = 1e-12;
const RADIUS_EPS: f64 = 1e-9;

/// Output packet dimensions for `narwhal_pure_core_preview_revolve_v1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RevolvePreviewMetadata {
    /// Total number of `f64` coordinate values (`total_points * 3`).
    pub values: usize,
    /// Number of polylines (`0`, `1`, or `3`).
    pub rows: usize,
}

type Point = [f64; 3];

fn read_point(data: &[f64], start: usize) -> Result<Point, i32> {
    let Some(end) = start.checked_add(3) else {
        return Err(STATUS_INPUT_ERROR);
    };
    let Some(chunk) = data.get(start..end) else {
        return Err(STATUS_INPUT_ERROR);
    };
    match *chunk {
        [x, y, z] => Ok([x, y, z]),
        _ => Err(STATUS_INPUT_ERROR),
    }
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: Point) -> f64 {
    dot(a, a).dpowf(0.5)
}

fn unit3(v: Point) -> Result<Option<Point>, i32> {
    let len = length(v);
    if !len.is_finite() {
        return Err(STATUS_INPUT_ERROR);
    }
    if len <= AXIS_EPS {
        return Ok(None);
    }
    let u = [v[0] / len, v[1] / len, v[2] / len];
    if !u.iter().all(|c| c.is_finite()) {
        return Err(STATUS_INPUT_ERROR);
    }
    Ok(Some(u))
}

fn cross3(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Compute the Revolve axis and angle-circle preview rows in world coordinates.
///
/// Input layout in `data` by `(stage, has_frame)`:
/// - `(STAGE_EMPTY, 0)`: `0` doubles -> `[]`
/// - `(STAGE_AXIS_START, 0)`: `6` doubles `[axis_start(3), cursor(3)]` -> `[[axis_start, cursor]]`
/// - `(STAGE_AXIS_END, 0)`: `9` doubles `[axis_start(3), axis_end(3), cursor(3)]` -> `[[axis_start, axis_end]]`
/// - `(STAGE_AXIS_END, 1)`: `15` doubles `[axis_start(3), axis_end(3), origin(3), axis(3), cursor(3)]`
///   -> `[[axis_start, axis_end]]` when `axis` is degenerate or cursor projects onto the axis,
///   else `[[axis_start, axis_end], circle_ring, [origin, projection]]`.
pub fn compute_revolve_preview(
    stage: u32,
    has_frame: u32,
    data: &[f64],
    segments: usize,
) -> Result<Vec<Vec<Point>>, i32> {
    if !(1..=MAX_SEGMENTS).contains(&segments) {
        return Err(STATUS_INPUT_ERROR);
    }
    let expected_len = match (stage, has_frame) {
        (STAGE_EMPTY, 0) => 0,
        (STAGE_AXIS_START, 0) => 6,
        (STAGE_AXIS_END, 0) => 9,
        (STAGE_AXIS_END, 1) => 15,
        _ => return Err(STATUS_INPUT_ERROR),
    };
    if data.len() != expected_len || !data.iter().all(|v| v.is_finite()) {
        return Err(STATUS_INPUT_ERROR);
    }

    let rows = match (stage, has_frame) {
        (STAGE_EMPTY, 0) => Vec::new(),
        (STAGE_AXIS_START, 0) => {
            let axis_start = read_point(data, 0)?;
            let cursor = read_point(data, 3)?;
            vec![vec![axis_start, cursor]]
        }
        (STAGE_AXIS_END, 0) => {
            let axis_start = read_point(data, 0)?;
            let axis_end = read_point(data, 3)?;
            vec![vec![axis_start, axis_end]]
        }
        (STAGE_AXIS_END, 1) => {
            let axis_start = read_point(data, 0)?;
            let axis_end = read_point(data, 3)?;
            let origin = read_point(data, 6)?;
            let axis = read_point(data, 9)?;
            let cursor = read_point(data, 12)?;

            let mut out = vec![vec![axis_start, axis_end]];
            let Some(a) = unit3(axis)? else {
                return Ok(out);
            };
            let v = sub(cursor, origin);
            let k = dot(v, a);
            if !k.is_finite() {
                return Err(STATUS_INPUT_ERROR);
            }
            let radial = [v[0] - k * a[0], v[1] - k * a[1], v[2] - k * a[2]];
            let radius = length(radial);
            if !radius.is_finite() {
                return Err(STATUS_INPUT_ERROR);
            }
            if radius <= RADIUS_EPS {
                return Ok(out);
            }
            let u = [radial[0] / radius, radial[1] / radius, radial[2] / radius];
            let w = cross3(a, u);
            let proj = [
                origin[0] + radial[0],
                origin[1] + radial[1],
                origin[2] + radial[2],
            ];
            if !u.iter().all(|c| c.is_finite())
                || !w.iter().all(|c| c.is_finite())
                || !proj.iter().all(|c| c.is_finite())
            {
                return Err(STATUS_INPUT_ERROR);
            }

            let ring_input = [
                origin[0], origin[1], origin[2], u[0], u[1], u[2], w[0], w[1], w[2], radius,
            ];
            let mut ring_rows = preview_primitives::sample(2, &ring_input, segments, 0)?;
            let Some(ring) = ring_rows.pop() else {
                return Err(STATUS_INPUT_ERROR);
            };
            out.push(ring);
            out.push(vec![origin, proj]);
            out
        }
        _ => return Err(STATUS_INPUT_ERROR),
    };

    if rows.iter().flatten().flatten().any(|v| !v.is_finite()) {
        return Err(STATUS_INPUT_ERROR);
    }
    Ok(rows)
}

fn byte_range<T>(ptr: *const T, count: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, count) {
        return None;
    }
    let bytes = count.checked_mul(size_of::<T>())?;
    Some((ptr as usize, (ptr as usize).checked_add(bytes)?))
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Bounded two-pass size-query/write C ABI for Revolve axis and angle-circle preview.
///
/// Status codes:
/// - `0` (`STATUS_OK`): packet written (or empty packet with `rows == 0, values == 0`).
/// - `-1` (`STATUS_POINTER_ERROR`): null, misaligned, wrapping, or overlapping buffers.
/// - `-2` (`STATUS_INPUT_ERROR`): invalid stage/frame/length/segments, nonfinite input/output,
///   or excessive buffer capacity.
/// - `-3` (`STATUS_CAPACITY`): output buffer(s) too small; `*metadata` receives the required
///   `(values, rows)` and neither `positions` nor `row_offsets` is written.
///
/// Transactional guarantee: on `-1` and `-2`, none of `positions`, `row_offsets`, or `metadata`
/// are modified. On `-3`, only `metadata` is updated.
///
/// # Safety
///
/// - `metadata` must be non-null, aligned, and writable for one `RevolvePreviewMetadata`.
/// - When `data_len > 0`, `data` must be non-null, aligned, and readable for `data_len` `f64`s.
/// - When `positions_capacity > 0`, `positions` must be non-null, aligned, and writable for
///   `positions_capacity` `f64`s.
/// - When `row_offsets_capacity > 0`, `row_offsets` must be non-null, aligned, and writable for
///   `row_offsets_capacity` `usize`s.
/// - Non-empty input, output, and metadata buffers must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_revolve_v1(
    stage: u32,
    has_frame: u32,
    data: *const f64,
    data_len: usize,
    segments: usize,
    positions: *mut f64,
    positions_capacity: usize,
    row_offsets: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut RevolvePreviewMetadata,
) -> i32 {
    let Some(meta_range) = byte_range(metadata, 1) else {
        return STATUS_POINTER_ERROR;
    };

    let data_range = if data_len != 0 {
        let Some(dr) = byte_range(data, data_len) else {
            return STATUS_POINTER_ERROR;
        };
        if overlaps(meta_range, dr) {
            return STATUS_POINTER_ERROR;
        }
        Some(dr)
    } else {
        None
    };

    if positions_capacity > MAX_POSITIONS_VALUES || row_offsets_capacity > MAX_ROW_OFFSETS_CAPACITY
    {
        return STATUS_INPUT_ERROR;
    }

    let pos_range = if positions_capacity != 0 {
        let Some(pr) = byte_range(positions, positions_capacity) else {
            return STATUS_POINTER_ERROR;
        };
        if overlaps(pr, meta_range) || data_range.is_some_and(|dr| overlaps(pr, dr)) {
            return STATUS_POINTER_ERROR;
        }
        Some(pr)
    } else {
        None
    };

    if row_offsets_capacity != 0 {
        let Some(rr) = byte_range(row_offsets, row_offsets_capacity) else {
            return STATUS_POINTER_ERROR;
        };
        if overlaps(rr, meta_range)
            || data_range.is_some_and(|dr| overlaps(rr, dr))
            || pos_range.is_some_and(|pr| overlaps(rr, pr))
        {
            return STATUS_POINTER_ERROR;
        }
    }

    if data_len > 15 {
        return STATUS_INPUT_ERROR;
    }

    let input_slice = if data_len == 0 {
        &[]
    } else {
        // SAFETY: `data` was validated non-null, aligned, non-wrapping, and non-overlapping.
        unsafe { slice::from_raw_parts(data, data_len) }
    };

    let rows = match compute_revolve_preview(stage, has_frame, input_slice, segments) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let mut total_points: usize = 0;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return STATUS_INPUT_ERROR;
        };
        total_points = next;
    }
    let Some(total_values) = total_points.checked_mul(3) else {
        return STATUS_INPUT_ERROR;
    };
    let row_count = rows.len();
    let needed_offsets = if row_count == 0 {
        0
    } else {
        match row_count.checked_add(1) {
            Some(v) => v,
            None => return STATUS_INPUT_ERROR,
        }
    };

    let meta = RevolvePreviewMetadata {
        values: total_values,
        rows: row_count,
    };

    if positions_capacity < meta.values || row_offsets_capacity < needed_offsets {
        // SAFETY: `metadata` was validated non-null, aligned, and non-overlapping.
        // Using `ptr::write` supports uninitialized (`MaybeUninit`) caller storage.
        unsafe {
            metadata.write(meta);
        }
        return STATUS_CAPACITY;
    }

    if meta.values != 0 {
        let mut write_idx: usize = 0;
        for row in &rows {
            for pt in row {
                // SAFETY: `positions` was validated for `positions_capacity >= meta.values`,
                // aligned, non-wrapping, and non-overlapping. `copy_nonoverlapping` avoids
                // forming `&mut [f64]` over potentially uninitialized caller storage.
                unsafe {
                    ptr::copy_nonoverlapping(pt.as_ptr(), positions.add(write_idx), 3);
                }
                write_idx += 3;
            }
        }
    }

    if needed_offsets != 0 {
        let mut cursor: usize = 0;
        // SAFETY: `row_offsets` was validated for `row_offsets_capacity >= needed_offsets`,
        // aligned, non-wrapping, and non-overlapping. `ptr::write` avoids forming
        // `&mut [usize]` over potentially uninitialized caller storage.
        unsafe {
            row_offsets.write(0);
            for (idx, row) in rows.iter().enumerate() {
                cursor += row.len();
                row_offsets.add(idx + 1).write(cursor);
            }
        }
    }

    // SAFETY: `metadata` was validated non-null, aligned, and non-overlapping.
    unsafe {
        metadata.write(meta);
    }
    STATUS_OK
}
