//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only `ArrayPolar` angle-stage preview packet producer.
//!
//! Authority: DISPLAY ONLY. Returned polylines are viewport samples/guides,
//! never authoritative curves, faces, or manufacturing recipes.
//!
//! Reuses `preview_primitives::sample` circle op 1; `array_polar_spec` stays
//! the separate copy-placement authority.

use std::mem::{align_of, size_of};

use crate::{checked_slice, checked_slice_mut, preview_primitives};

/// Maximum circle segment count accepted by the ArrayPolar preview producer.
pub const MAX_SEGMENTS: usize = 100_000;
/// Maximum raw argument count accepted by the ArrayPolar preview producer.
pub const MAX_ARGS: usize = 64;
/// Number of `f64` values in the frame input buffer: center(3), cursor(3), xaxis(3), yaxis(3).
pub const FRAME_DATA_LEN: usize = 12;

/// Explicit raw argument kind tag: non-point argument (e.g. selection names or item count).
pub const ARG_KIND_OTHER: u8 = 0;
/// Explicit raw argument kind tag: 3D point argument.
pub const ARG_KIND_POINT: u8 = 1;

/// C ABI status: success.
pub const STATUS_OK: i32 = 0;
/// C ABI status: invalid pointer, misalignment, address overflow, or buffer aliasing.
pub const STATUS_ERR_POINTER: i32 = -1;
/// C ABI status: unknown variant, malformed/non-finite input or output, or resource excess.
pub const STATUS_ERR_INPUT: i32 = -2;
/// C ABI status: caller output buffer capacity too small; `metadata` holds required sizes.
pub const STATUS_ERR_CAPACITY: i32 = -3;

/// Maximum flat `f64` position capacity accepted across the C ABI.
pub const MAX_POSITIONS_CAPACITY: usize = 4 * (MAX_SEGMENTS + 1) * 3;
/// Maximum row-offset capacity accepted across the C ABI.
pub const MAX_ROW_OFFSETS_CAPACITY: usize = 64;

/// 3D world-space point in binary64 document length units.
pub type Point = [f64; 3];

/// Metadata for a bounded two-pass flat-positions + row-offsets preview packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PacketMetadata {
    /// Total number of `f64` coordinate values (`total_points * 3`).
    pub values: usize,
    /// Total number of polyline rows in the packet.
    pub rows: usize,
}

/// Compute display-only `ArrayPolar` angle-stage preview rows from raw inputs.
///
/// At the angle stage (`arg_kinds.len() == 3` and `arg_kinds[1] == ARG_KIND_POINT`),
/// measures the actual 3D Euclidean distance from `center` to `cursor`, builds a
/// live CPlane circle via `preview_primitives::sample` op 1, and appends the exact
/// `[center, cursor]` guide segment.
///
/// Ordinary no-preview stages (wrong argument count, non-point `args[1]`, or
/// zero 3D radius) return `Ok(Vec::new())`. Unknown argument kind tags, excessive
/// counts, invalid segments, and non-finite inputs or results return `Err(STATUS_ERR_INPUT)`.
pub fn compute_arraypolar_preview(
    arg_kinds: &[u8],
    center: Point,
    cursor: Point,
    xaxis: Point,
    yaxis: Point,
    segments: usize,
) -> Result<Vec<Vec<Point>>, i32> {
    if arg_kinds.len() > MAX_ARGS {
        return Err(STATUS_ERR_INPUT);
    }
    if arg_kinds
        .iter()
        .any(|&kind| kind != ARG_KIND_OTHER && kind != ARG_KIND_POINT)
    {
        return Err(STATUS_ERR_INPUT);
    }
    if !(1..=MAX_SEGMENTS).contains(&segments) {
        return Err(STATUS_ERR_INPUT);
    }
    if !center.iter().all(|v| v.is_finite())
        || !cursor.iter().all(|v| v.is_finite())
        || !xaxis.iter().all(|v| v.is_finite())
        || !yaxis.iter().all(|v| v.is_finite())
    {
        return Err(STATUS_ERR_INPUT);
    }

    if arg_kinds.len() != 3 || arg_kinds.get(1) != Some(&ARG_KIND_POINT) {
        return Ok(Vec::new());
    }

    let dx = cursor[0] - center[0];
    let dy = cursor[1] - center[1];
    let dz = cursor[2] - center[2];
    let dist_sq = dx * dx + dy * dy + dz * dz;
    let radius = dist_sq.powf(0.5);
    if !radius.is_finite() {
        return Err(STATUS_ERR_INPUT);
    }
    if radius <= 0.0 {
        return Ok(Vec::new());
    }

    let circle_input = [
        center[0], center[1], center[2], xaxis[0], xaxis[1], xaxis[2], yaxis[0], yaxis[1],
        yaxis[2], radius,
    ];
    let mut sampled = preview_primitives::sample(1, &circle_input, segments, 0)?;
    let circle = sampled.pop().unwrap_or_default();
    if circle.is_empty() {
        return Ok(Vec::new());
    }

    let rows = vec![circle, vec![center, cursor]];
    if rows.iter().flatten().flatten().any(|v| !v.is_finite()) {
        return Err(STATUS_ERR_INPUT);
    }
    Ok(rows)
}

fn span_range<T>(ptr: *const T, len: usize) -> Option<Option<(usize, usize)>> {
    if len == 0 {
        return Some(None);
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
    Some(Some((start, end)))
}

fn spans_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.0 < y.1 && y.0 < x.1,
        _ => false,
    }
}

/// Bounded two-pass size-query/write C ABI for `ArrayPolar` angle-stage preview.
///
/// `frame_data` must contain 12 `f64` values: `[center(3), cursor(3), xaxis(3), yaxis(3)]`.
///
/// - Pass 1 (size query): pass `positions_capacity = 0` and `row_offsets_capacity = 0`.
///   Ordinary no-preview stages return `0` with `metadata = { values: 0, rows: 0 }`.
///   Non-empty previews return `-3` (`STATUS_ERR_CAPACITY`) with required `metadata`.
/// - Pass 2 (write): pass caller-owned `positions` (capacity `>= metadata.values`) and
///   `row_offsets` (capacity `>= metadata.rows + 1` when `metadata.rows > 0`).
///   `row_offsets` stores monotonic cumulative point offsets starting at `0` and ending
///   at `metadata.values / 3`.
///
/// Transactional contract:
/// - On `-1` or `-2`: no writes to `positions`, `row_offsets`, or `metadata`.
/// - On `-3`: `metadata` is populated; no writes to `positions` or `row_offsets`.
///
/// # Safety
///
/// `metadata` must point to a writable `PacketMetadata`. Every non-empty input or output
/// span must reference a live, properly aligned, non-aliasing allocation of the stated length.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_preview_arraypolar_v1(
    arg_kinds: *const u8,
    arg_count: usize,
    frame_data: *const f64,
    frame_len: usize,
    segments: usize,
    positions: *mut f64,
    positions_capacity: usize,
    row_offsets: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut PacketMetadata,
) -> i32 {
    let Some(meta_span) = span_range(metadata.cast_const(), 1) else {
        return STATUS_ERR_POINTER;
    };
    let Some(kinds_span) = span_range(arg_kinds, arg_count) else {
        return STATUS_ERR_POINTER;
    };
    let Some(frame_span) = span_range(frame_data, frame_len) else {
        return STATUS_ERR_POINTER;
    };
    let Some(pos_span) = span_range(positions.cast_const(), positions_capacity) else {
        return STATUS_ERR_POINTER;
    };
    let Some(off_span) = span_range(row_offsets.cast_const(), row_offsets_capacity) else {
        return STATUS_ERR_POINTER;
    };

    if arg_count > MAX_ARGS
        || frame_len != FRAME_DATA_LEN
        || positions_capacity > MAX_POSITIONS_CAPACITY
        || row_offsets_capacity > MAX_ROW_OFFSETS_CAPACITY
    {
        return STATUS_ERR_INPUT;
    }

    if spans_overlap(meta_span, kinds_span)
        || spans_overlap(meta_span, frame_span)
        || spans_overlap(meta_span, pos_span)
        || spans_overlap(meta_span, off_span)
        || spans_overlap(pos_span, kinds_span)
        || spans_overlap(pos_span, frame_span)
        || spans_overlap(pos_span, off_span)
        || spans_overlap(off_span, kinds_span)
        || spans_overlap(off_span, frame_span)
    {
        return STATUS_ERR_POINTER;
    }

    let Some(kinds) = (unsafe { checked_slice(arg_kinds, arg_count) }) else {
        return STATUS_ERR_POINTER;
    };
    let Some(frame) = (unsafe { checked_slice(frame_data, frame_len) }) else {
        return STATUS_ERR_POINTER;
    };

    let (
        Some(&c0),
        Some(&c1),
        Some(&c2),
        Some(&k0),
        Some(&k1),
        Some(&k2),
        Some(&x0),
        Some(&x1),
        Some(&x2),
        Some(&y0),
        Some(&y1),
        Some(&y2),
    ) = (
        frame.first(),
        frame.get(1),
        frame.get(2),
        frame.get(3),
        frame.get(4),
        frame.get(5),
        frame.get(6),
        frame.get(7),
        frame.get(8),
        frame.get(9),
        frame.get(10),
        frame.get(11),
    )
    else {
        return STATUS_ERR_INPUT;
    };

    let rows = match compute_arraypolar_preview(
        kinds,
        [c0, c1, c2],
        [k0, k1, k2],
        [x0, x1, x2],
        [y0, y1, y2],
        segments,
    ) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let mut total_points: usize = 0;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return STATUS_ERR_INPUT;
        };
        total_points = next;
    }
    let Some(values) = total_points.checked_mul(3) else {
        return STATUS_ERR_INPUT;
    };
    let meta = PacketMetadata {
        values,
        rows: rows.len(),
    };
    let required_offsets = if meta.rows == 0 {
        0
    } else {
        let Some(n) = meta.rows.checked_add(1) else {
            return STATUS_ERR_INPUT;
        };
        n
    };

    if positions_capacity < meta.values || row_offsets_capacity < required_offsets {
        unsafe {
            *metadata = meta;
        }
        return STATUS_ERR_CAPACITY;
    }

    if meta.rows > 0 {
        let Some(pos_out) = (unsafe { checked_slice_mut(positions, meta.values) }) else {
            return STATUS_ERR_POINTER;
        };
        let Some(off_out) = (unsafe { checked_slice_mut(row_offsets, required_offsets) }) else {
            return STATUS_ERR_POINTER;
        };
        if let Some(first) = off_out.first_mut() {
            *first = 0;
        }
        let mut point_offset: usize = 0;
        let mut value_offset: usize = 0;
        for (row_idx, row) in rows.iter().enumerate() {
            for pt in row {
                for &coord in pt {
                    if let Some(dst) = pos_out.get_mut(value_offset) {
                        *dst = coord;
                    }
                    value_offset += 1;
                }
            }
            point_offset += row.len();
            if let Some(slot) = off_out.get_mut(row_idx + 1) {
                *slot = point_offset;
            }
        }
    }

    unsafe {
        *metadata = meta;
    }
    STATUS_OK
}
