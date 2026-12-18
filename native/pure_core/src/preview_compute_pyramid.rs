//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only live wireframe preview builder for the `Pyramid` command.
//!
//! Authority: DISPLAY ONLY. Output polylines are viewport samples/guides and
//! must never be saved, measured, or exported as authoritative document
//! geometry.
use crate::detmath::DetMath;

use std::mem::size_of;
use std::ptr;

use crate::preview_primitives;

pub const PYRAMID_PREVIEW_MIN_SIDES: usize = 3;
pub const PYRAMID_PREVIEW_MAX_SIDES: usize = 10_000;
pub const PYRAMID_DATA_LEN: usize = 19;

pub const PYRAMID_STAGE_BASE: u32 = 1;
pub const PYRAMID_STAGE_APEX: u32 = 2;
pub const PYRAMID_STAGE_BASE_ONLY: u32 = 3;

pub const PYRAMID_FLAG_INSCRIBED: u32 = 1 << 0;
pub const PYRAMID_FLAG_HAS_LOCKED_RADIUS: u32 = 1 << 1;
pub const PYRAMID_FLAG_HAS_CORNER: u32 = 1 << 2;

const PYRAMID_KNOWN_FLAGS: u32 =
    PYRAMID_FLAG_INSCRIBED | PYRAMID_FLAG_HAS_LOCKED_RADIUS | PYRAMID_FLAG_HAS_CORNER;

const HEIGHT_EPS: f64 = 1e-12;
const MAX_OUTPUT_VALUES: usize = 3 * (3 * PYRAMID_PREVIEW_MAX_SIDES + 1);
const MAX_OUTPUT_OFFSETS: usize = PYRAMID_PREVIEW_MAX_SIDES + 2;

pub const STATUS_OK: i32 = 0;
pub const STATUS_POINTER_OR_LAYOUT: i32 = -1;
pub const STATUS_INVALID_INPUT: i32 = -2;
pub const STATUS_CAPACITY: i32 = -3;

type Point = [f64; 3];

/// Metadata returned by `narwhal_pure_core_preview_pyramid_v1`.
///
/// When `rows == 0`, `values == 0` and `offsets_len == 0` (ordinary no-preview
/// stage). When `rows > 0`, `offsets_len == rows + 1`, `row_offsets[0] == 0`,
/// and row `i` spans points `row_offsets[i]..row_offsets[i + 1]`, with
/// `row_offsets[rows] * 3 == values`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PyramidPreviewMetadata {
    pub values: usize,
    pub rows: usize,
    pub offsets_len: usize,
}

fn dot_diff(point: Point, center: Point, axis: Point) -> f64 {
    (point[0] - center[0]) * axis[0]
        + (point[1] - center[1]) * axis[1]
        + (point[2] - center[2]) * axis[2]
}

fn plane_angle(
    point: Point,
    center: Point,
    xaxis: Point,
    yaxis: Point,
) -> Result<(f64, f64, f64), i32> {
    let du = dot_diff(point, center, xaxis);
    let dv = dot_diff(point, center, yaxis);
    if !du.is_finite() || !dv.is_finite() {
        return Err(STATUS_INVALID_INPUT);
    }
    let angle = if du != 0.0 || dv != 0.0 {
        dv.datan2(du)
    } else {
        0.0
    };
    if !angle.is_finite() {
        return Err(STATUS_INVALID_INPUT);
    }
    Ok((du, dv, angle))
}

/// Compute display-only wireframe polylines for the `Pyramid` command.
///
/// `data` layout (19 `f64` values, all world document length units):
/// - `0..3`:   center
/// - `3..6`:   plane xaxis
/// - `6..9`:   plane yaxis
/// - `9..12`:  plane zaxis
/// - `12..15`: cursor
/// - `15..18`: settled corner (used when `PYRAMID_FLAG_HAS_CORNER` is set)
/// - `18`:     radius (`locked_radius` in stage 1 when `PYRAMID_FLAG_HAS_LOCKED_RADIUS`
///   is set; `settled_radius` in stage 2/3)
pub fn compute_pyramid_preview(
    stage: u32,
    sides: usize,
    flags: u32,
    data: &[f64],
) -> Result<Vec<Vec<Point>>, i32> {
    let d: &[f64; PYRAMID_DATA_LEN] = data.try_into().map_err(|_| STATUS_INVALID_INPUT)?;
    if !d.iter().all(|v| v.is_finite()) {
        return Err(STATUS_INVALID_INPUT);
    }
    if !(PYRAMID_PREVIEW_MIN_SIDES..=PYRAMID_PREVIEW_MAX_SIDES).contains(&sides) {
        return Err(STATUS_INVALID_INPUT);
    }
    if (flags & !PYRAMID_KNOWN_FLAGS) != 0 {
        return Err(STATUS_INVALID_INPUT);
    }

    let center = [d[0], d[1], d[2]];
    let xaxis = [d[3], d[4], d[5]];
    let yaxis = [d[6], d[7], d[8]];
    let zaxis = [d[9], d[10], d[11]];
    let cursor = [d[12], d[13], d[14]];
    let corner = [d[15], d[16], d[17]];
    let scalar_radius = d[18];

    let inscribed = (flags & PYRAMID_FLAG_INSCRIBED) != 0;
    let has_locked_radius = (flags & PYRAMID_FLAG_HAS_LOCKED_RADIUS) != 0;
    let has_corner = (flags & PYRAMID_FLAG_HAS_CORNER) != 0;

    let (radius, angle) = match stage {
        PYRAMID_STAGE_BASE => {
            let (du, dv, angle) = plane_angle(cursor, center, xaxis, yaxis)?;
            let radius = if has_locked_radius {
                if scalar_radius <= 0.0 {
                    return Err(STATUS_INVALID_INPUT);
                }
                scalar_radius
            } else {
                let r = du.dhypot(dv);
                if !r.is_finite() {
                    return Err(STATUS_INVALID_INPUT);
                }
                r
            };
            (radius, angle)
        }
        PYRAMID_STAGE_APEX | PYRAMID_STAGE_BASE_ONLY => {
            let angle = if has_corner {
                let (_, _, a) = plane_angle(corner, center, xaxis, yaxis)?;
                a
            } else {
                0.0
            };
            (scalar_radius, angle)
        }
        _ => return Err(STATUS_INVALID_INPUT),
    };

    if !radius.is_finite() || !angle.is_finite() {
        return Err(STATUS_INVALID_INPUT);
    }
    if radius <= 0.0 {
        return Ok(Vec::new());
    }

    let poly_data = [
        center[0], center[1], center[2], xaxis[0], xaxis[1], xaxis[2], yaxis[0], yaxis[1],
        yaxis[2], radius, angle, 1.0,
    ];
    let base = match preview_primitives::sample(3, &poly_data, sides, u32::from(inscribed)) {
        Ok(mut rows) => rows.pop().unwrap_or_default(),
        Err(code) => return Err(code),
    };
    if base.is_empty() {
        return Ok(Vec::new());
    }
    if base.len() < sides {
        return Err(STATUS_INVALID_INPUT);
    }

    let rows = match stage {
        PYRAMID_STAGE_BASE | PYRAMID_STAGE_BASE_ONLY => vec![base],
        PYRAMID_STAGE_APEX => {
            let height = dot_diff(cursor, center, zaxis);
            if !height.is_finite() {
                return Err(STATUS_INVALID_INPUT);
            }
            if height.abs() <= HEIGHT_EPS {
                vec![base]
            } else {
                let apex = [
                    center[0] + zaxis[0] * height,
                    center[1] + zaxis[1] * height,
                    center[2] + zaxis[2] * height,
                ];
                if !apex.iter().all(|v| v.is_finite()) {
                    return Err(STATUS_INVALID_INPUT);
                }
                let mut out = Vec::with_capacity(sides.saturating_add(1));
                let spokes: Vec<[Point; 2]> =
                    base.iter().take(sides).map(|&pt| [pt, apex]).collect();
                out.push(base);
                for spoke in spokes {
                    out.push(vec![spoke[0], spoke[1]]);
                }
                out
            }
        }
        _ => return Err(STATUS_INVALID_INPUT),
    };

    if rows.iter().flatten().flatten().any(|v| !v.is_finite()) {
        return Err(STATUS_INVALID_INPUT);
    }
    Ok(rows)
}

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => a0 < b1 && b0 < a1,
        _ => false,
    }
}

/// Caller-buffer two-pass size-query / write C ABI for `Pyramid` live preview.
///
/// No output buffers are modified on failure; `metadata` is written only on
/// `STATUS_OK` (0) or `STATUS_CAPACITY` (-3). Inputs, outputs, and metadata
/// must not overlap.
///
/// # Safety
/// All non-empty spans must reference live readable/writable allocations
/// (uninitialized output buffers such as `MaybeUninit` are supported).
/// `metadata` must be writable for one `PyramidPreviewMetadata`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_pyramid_v1(
    stage: u32,
    sides: usize,
    flags: u32,
    data: *const f64,
    data_len: usize,
    positions: *mut f64,
    positions_cap: usize,
    row_offsets: *mut usize,
    offsets_cap: usize,
    metadata: *mut PyramidPreviewMetadata,
) -> i32 {
    if !crate::raw_span_is_valid(metadata.cast_const(), 1)
        || !crate::raw_span_is_valid(data, data_len)
        || !crate::raw_span_is_valid(positions.cast_const(), positions_cap)
        || !crate::raw_span_is_valid(row_offsets.cast_const(), offsets_cap)
    {
        return STATUS_POINTER_OR_LAYOUT;
    }

    let spans = [
        byte_range(metadata.cast_const(), 1),
        byte_range(data, data_len),
        byte_range(positions.cast_const(), positions_cap),
        byte_range(row_offsets.cast_const(), offsets_cap),
    ];
    for (i, &a) in spans.iter().enumerate() {
        for &b in &spans[i + 1..] {
            if ranges_overlap(a, b) {
                return STATUS_POINTER_OR_LAYOUT;
            }
        }
    }

    if positions_cap > MAX_OUTPUT_VALUES || offsets_cap > MAX_OUTPUT_OFFSETS {
        return STATUS_INVALID_INPUT;
    }
    if data_len != PYRAMID_DATA_LEN {
        return STATUS_INVALID_INPUT;
    }

    // SAFETY: `data` was validated by `raw_span_is_valid` and checked disjoint from
    // all output spans; caller guarantees `data_len` readable initialized `f64`s.
    let Some(d) = (unsafe { crate::checked_slice(data, data_len) }) else {
        return STATUS_POINTER_OR_LAYOUT;
    };
    let rows = match compute_pyramid_preview(stage, sides, flags, d) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let mut total_points: usize = 0;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return STATUS_INVALID_INPUT;
        };
        total_points = next;
    }
    let Some(total_values) = total_points.checked_mul(3) else {
        return STATUS_INVALID_INPUT;
    };
    let offsets_len = if rows.is_empty() {
        0
    } else {
        let Some(n) = rows.len().checked_add(1) else {
            return STATUS_INVALID_INPUT;
        };
        n
    };
    if total_values > MAX_OUTPUT_VALUES || offsets_len > MAX_OUTPUT_OFFSETS {
        return STATUS_INVALID_INPUT;
    }

    let meta = PyramidPreviewMetadata {
        values: total_values,
        rows: rows.len(),
        offsets_len,
    };

    if positions_cap < meta.values || offsets_cap < meta.offsets_len {
        // SAFETY: `metadata` was validated for 1 aligned, writable `PyramidPreviewMetadata`
        // slot disjoint from all other buffers; `ptr::write` avoids reading uninitialized storage.
        unsafe { ptr::write(metadata, meta) };
        return STATUS_CAPACITY;
    }

    if meta.values != 0 {
        let mut out_idx: usize = 0;
        for pt in rows.iter().flatten() {
            for &coord in pt {
                // SAFETY: `positions` was validated for `positions_cap >= meta.values` aligned,
                // writable `f64` slots disjoint from all other buffers, and `out_idx < meta.values`.
                unsafe { ptr::write(positions.add(out_idx), coord) };
                out_idx += 1;
            }
        }
    }
    if meta.offsets_len != 0 {
        // SAFETY: `row_offsets` was validated for `offsets_cap >= meta.offsets_len` aligned,
        // writable `usize` slots disjoint from all other buffers, and `meta.offsets_len == rows.len() + 1`.
        unsafe {
            ptr::write(row_offsets, 0);
            let mut cursor_pt: usize = 0;
            for (i, row) in rows.iter().enumerate() {
                cursor_pt += row.len();
                ptr::write(row_offsets.add(i + 1), cursor_pt);
            }
        }
    }

    // SAFETY: `metadata` was validated for 1 aligned, writable `PyramidPreviewMetadata`
    // slot disjoint from all other buffers; `ptr::write` avoids reading uninitialized storage.
    unsafe { ptr::write(metadata, meta) };
    STATUS_OK
}
