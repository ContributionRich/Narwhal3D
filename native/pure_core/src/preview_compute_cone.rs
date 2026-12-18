//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only native preview packet for `Cone` (base circle, radius guide,
//! apex lift along plane normal, and four cardinal slant spokes).
//!
//! Authority: DISPLAY ONLY. Never document or manufacturing geometry.
//! Height uses the source-compatible Euclidean cursor distance from the base
//! center (`OURS:` preserves `narwhal3d/preview.py::preview_cone` behavior).
use crate::detmath::DetMath;

use std::mem::size_of;
use std::ptr;

use crate::preview_primitives;

pub const MAX_SEGMENTS: usize = 100_000;
pub const CONE_INPUT_LEN: usize = 16;
pub const MAX_CONE_ROWS: usize = 5;
pub const MAX_CONE_POSITIONS: usize = (MAX_SEGMENTS + 9) * 3;
pub const MAX_CONE_ROW_OFFSETS: usize = MAX_CONE_ROWS + 1;

pub const STAGE_EMPTY: u32 = 0;
pub const STAGE_BASE_RADIUS: u32 = 1;
pub const STAGE_APEX_HEIGHT: u32 = 2;

pub const FLAG_EXPLICIT_RADIUS: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConePacketMeta {
    pub positions_len: usize,
    pub row_offsets_len: usize,
    pub rows: usize,
}

type Point = [f64; 3];

fn read_point(data: &[f64], start: usize) -> Option<Point> {
    Some([
        *data.get(start)?,
        *data.get(start.checked_add(1)?)?,
        *data.get(start.checked_add(2)?)?,
    ])
}

fn euclidean_distance(a: Point, b: Point) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).dpowf(0.5)
}

/// Computes display-only `Cone` preview polylines.
///
/// `data` layout (16 finite `f64` values):
/// - `0..3`: base center
/// - `3..6`: plane xaxis
/// - `6..9`: plane yaxis
/// - `9..12`: plane zaxis (normal)
/// - `12..15`: cursor position
/// - `15`: explicit radius (used only when `stage == STAGE_APEX_HEIGHT` and
///   `flags & FLAG_EXPLICIT_RADIUS != 0`)
pub fn compute_cone(
    data: &[f64],
    segments: usize,
    stage: u32,
    flags: u32,
) -> Result<Vec<Vec<Point>>, i32> {
    if data.len() != CONE_INPUT_LEN || !data.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }
    if !(1..=MAX_SEGMENTS).contains(&segments) {
        return Err(-2);
    }
    if stage > STAGE_APEX_HEIGHT {
        return Err(-2);
    }
    if (flags & !FLAG_EXPLICIT_RADIUS) != 0 {
        return Err(-2);
    }
    if stage != STAGE_APEX_HEIGHT && flags != 0 {
        return Err(-2);
    }
    if stage == STAGE_EMPTY {
        return Ok(Vec::new());
    }

    let center = read_point(data, 0).ok_or(-2)?;
    let xaxis = read_point(data, 3).ok_or(-2)?;
    let yaxis = read_point(data, 6).ok_or(-2)?;
    let zaxis = read_point(data, 9).ok_or(-2)?;
    let cursor = read_point(data, 12).ok_or(-2)?;
    let explicit_radius = *data.get(15).ok_or(-2)?;

    let radius = if stage == STAGE_APEX_HEIGHT && (flags & FLAG_EXPLICIT_RADIUS) != 0 {
        explicit_radius
    } else {
        euclidean_distance(cursor, center)
    };
    if !radius.is_finite() {
        return Err(-2);
    }

    let circle_input = [
        center[0], center[1], center[2], xaxis[0], xaxis[1], xaxis[2], yaxis[0], yaxis[1],
        yaxis[2], radius,
    ];
    let base = preview_primitives::sample(1, &circle_input, segments, 0)?
        .into_iter()
        .next()
        .unwrap_or_default();
    if base.is_empty() {
        return Ok(Vec::new());
    }

    let rows = if stage == STAGE_BASE_RADIUS {
        vec![base, vec![center, cursor]]
    } else {
        // OURS: preserve Euclidean cursor-height rule from preview_cone.
        let height = euclidean_distance(cursor, center);
        if !height.is_finite() {
            return Err(-2);
        }
        if height <= 0.0 {
            vec![base]
        } else {
            let apex = [
                center[0] + zaxis[0] * height,
                center[1] + zaxis[1] * height,
                center[2] + zaxis[2] * height,
            ];
            let q1 = segments / 4;
            let q2 = segments / 2;
            let q3 = segments.checked_mul(3).ok_or(-2)? / 4;
            let p0 = *base.first().ok_or(-2)?;
            let p1 = *base.get(q1).ok_or(-2)?;
            let p2 = *base.get(q2).ok_or(-2)?;
            let p3 = *base.get(q3).ok_or(-2)?;
            vec![
                base,
                vec![p0, apex],
                vec![p1, apex],
                vec![p2, apex],
                vec![p3, apex],
            ]
        }
    };

    if rows.iter().flatten().flatten().any(|v| !v.is_finite()) {
        return Err(-2);
    }
    Ok(rows)
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some((0, 0));
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Two-pass size-query / write C ABI for `Cone` display preview packets.
///
/// Status codes:
/// - `0`: success; `positions`, `row_offsets`, and `metadata` are written.
/// - `-1`: pointer, alignment, overflow, or aliasing error (no output writes).
/// - `-2`: invalid, nonfinite, unsupported, or excessive input/output (no output writes).
/// - `-3`: insufficient `positions_cap` or `row_offsets_cap`; required sizes are
///   written to `metadata`, and neither `positions` nor `row_offsets` is written.
///
/// # Safety
/// All non-empty input spans must reference live readable initialized memory,
/// all non-empty output spans and `metadata` must reference writable, non-overlapping
/// caller-owned memory (uninitialized `MaybeUninit` output buffers are supported).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_cone_v1(
    data: *const f64,
    data_len: usize,
    segments: usize,
    stage: u32,
    flags: u32,
    positions: *mut f64,
    positions_cap: usize,
    row_offsets: *mut usize,
    row_offsets_cap: usize,
    metadata: *mut ConePacketMeta,
) -> i32 {
    let Some(meta_range) = byte_range(metadata.cast_const(), 1) else {
        return -1;
    };
    let Some(data_range) = byte_range(data, data_len) else {
        return -1;
    };
    if ranges_overlap(meta_range, data_range) {
        return -1;
    }
    if positions_cap > MAX_CONE_POSITIONS || row_offsets_cap > MAX_CONE_ROW_OFFSETS {
        return -2;
    }

    let Some(pos_range) = byte_range(positions.cast_const(), positions_cap) else {
        return -1;
    };
    let Some(off_range) = byte_range(row_offsets.cast_const(), row_offsets_cap) else {
        return -1;
    };
    if ranges_overlap(pos_range, meta_range)
        || ranges_overlap(pos_range, data_range)
        || ranges_overlap(off_range, meta_range)
        || ranges_overlap(off_range, data_range)
        || ranges_overlap(off_range, pos_range)
    {
        return -1;
    }

    if data_len != CONE_INPUT_LEN {
        return -2;
    }

    let Some(input) = (unsafe { crate::checked_slice(data, data_len) }) else {
        return -1;
    };
    let rows = match compute_cone(input, segments, stage, flags) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let mut total_points: usize = 0;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return -2;
        };
        total_points = next;
    }
    let Some(positions_len) = total_points.checked_mul(3) else {
        return -2;
    };
    let row_offsets_len = if rows.is_empty() {
        0
    } else {
        let Some(len) = rows.len().checked_add(1) else {
            return -2;
        };
        len
    };
    if rows.len() > MAX_CONE_ROWS
        || positions_len > MAX_CONE_POSITIONS
        || row_offsets_len > MAX_CONE_ROW_OFFSETS
    {
        return -2;
    }

    let meta = ConePacketMeta {
        positions_len,
        row_offsets_len,
        rows: rows.len(),
    };
    if positions_cap < meta.positions_len || row_offsets_cap < meta.row_offsets_len {
        // SAFETY: `metadata` was validated via `raw_span_is_valid(metadata, 1)` and is
        // disjoint from all other buffers; `ptr::write` supports uninitialized storage.
        unsafe {
            ptr::write(metadata, meta);
        }
        return -3;
    }

    if meta.positions_len != 0 {
        let mut idx: usize = 0;
        for row in &rows {
            for pt in row {
                // SAFETY: `positions` was validated via `raw_span_is_valid`, is disjoint
                // from all inputs and other outputs, and `positions_cap >= meta.positions_len`.
                // `copy_nonoverlapping` avoids forming `&mut [f64]` over uninitialized storage.
                unsafe {
                    ptr::copy_nonoverlapping(pt.as_ptr(), positions.add(idx), 3);
                }
                idx += 3;
            }
        }
    }
    if meta.row_offsets_len != 0 {
        // SAFETY: `row_offsets` was validated via `raw_span_is_valid`, is disjoint
        // from all inputs and other outputs, and `row_offsets_cap >= meta.row_offsets_len`.
        // `ptr::write` avoids forming `&mut [usize]` over uninitialized storage.
        unsafe {
            ptr::write(row_offsets, 0);
            let mut cursor_pts: usize = 0;
            for (i, row) in rows.iter().enumerate() {
                cursor_pts += row.len();
                ptr::write(row_offsets.add(i + 1), cursor_pts);
            }
        }
    }

    // SAFETY: `metadata` is valid and disjoint; `ptr::write` supports uninitialized storage.
    unsafe {
        ptr::write(metadata, meta);
    }
    0
}
