//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only catenary preview computation. Never document or manufacturing geometry.
//!
//! Reuses `coil::solve_symmetric_catenary_parameter` for the symmetric sag solver
//! and preserves explicit guide outcomes for degenerate gravity, unequal-height
//! endpoints, off-midspan cursors, and non-positive sag.
use crate::detmath::DetMath;

use std::mem::size_of;
use std::ptr;

use crate::coil::solve_symmetric_catenary_parameter;

pub const CATENARY_PREVIEW_SAMPLES: usize = 65;
pub const MAX_CATENARY_PREVIEW_INPUT_POINTS: usize = 3;
pub const MAX_CATENARY_PREVIEW_ROWS: usize = 1;
pub const MAX_CATENARY_PREVIEW_VALUES: usize = CATENARY_PREVIEW_SAMPLES * 3;

const ERR_POINTER: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_CAPACITY: i32 = -3;

const UNIT_TOLERANCE: f64 = 1.0e-12;
const PLANAR_TOLERANCE: f64 = 1.0e-8;

/// Packet metadata published by [`narwhal_pure_core_preview_catenary_v1`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreviewCatenaryMeta {
    /// Total number of `f64` coordinate values (`3 * total_points`).
    pub values: usize,
    /// Number of polyline rows (`0` for no-preview stage, `1` otherwise).
    pub rows: usize,
}

type Point = [f64; 3];

fn is_finite_point(p: Point) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(v: Point) -> f64 {
    dot(v, v).sqrt()
}

fn unit3(v: Point) -> Result<Option<Point>, i32> {
    let len = length(v);
    if !len.is_finite() {
        return Err(ERR_INPUT);
    }
    if len <= UNIT_TOLERANCE {
        return Ok(None);
    }
    let out = [v[0] / len, v[1] / len, v[2] / len];
    if !is_finite_point(out) {
        return Err(ERR_INPUT);
    }
    Ok(Some(out))
}

/// Compute display-only preview polylines for `Catenary`.
///
/// Stages:
/// - `0` picked points: empty packet (`[]`, not an error).
/// - `1` or `2` picked points: rubber-band polyline `[points..., cursor]`.
/// - `3` picked points `(start, end, axis_point)` and `cursor`:
///   - Degenerate gravity axis (`||axis_point - middle|| <= 1e-12`): `[[start, end, axis_point]]`.
///   - Zero horizontal span or unequal endpoint heights (`|vertical| > 1e-8`): `[[start, end, cursor]]`.
///   - Off-midspan cursor (`|dot(through - middle, horizontal)| > 1e-8`) or `sag <= 0`: `[[start, end, cursor]]`.
///   - Otherwise: 65-point sampled catenary curve using the shared symmetric sag solver.
pub fn preview_catenary_rows(points: &[Point], cursor: Point) -> Result<Vec<Vec<Point>>, i32> {
    if points.len() > MAX_CATENARY_PREVIEW_INPUT_POINTS {
        return Err(ERR_INPUT);
    }
    if !is_finite_point(cursor) || points.iter().any(|&p| !is_finite_point(p)) {
        return Err(ERR_INPUT);
    }
    match points {
        [] => Ok(Vec::new()),
        [p0] => Ok(vec![vec![*p0, cursor]]),
        [p0, p1] => Ok(vec![vec![*p0, *p1, cursor]]),
        [start, end, axis_point] => {
            let start = *start;
            let end = *end;
            let axis_point = *axis_point;
            let through = cursor;
            let middle = [
                (start[0] + end[0]) * 0.5,
                (start[1] + end[1]) * 0.5,
                (start[2] + end[2]) * 0.5,
            ];
            if !is_finite_point(middle) {
                return Err(ERR_INPUT);
            }
            let Some(gravity) = unit3(sub(axis_point, middle))? else {
                return Ok(vec![vec![start, end, axis_point]]);
            };
            let chord = sub(end, start);
            if !is_finite_point(chord) {
                return Err(ERR_INPUT);
            }
            let vertical = dot(chord, gravity);
            if !vertical.is_finite() {
                return Err(ERR_INPUT);
            }
            let horizontal_vector = sub(
                chord,
                [
                    vertical * gravity[0],
                    vertical * gravity[1],
                    vertical * gravity[2],
                ],
            );
            let span_length = length(horizontal_vector);
            if !span_length.is_finite() {
                return Err(ERR_INPUT);
            }
            let Some(horizontal) = unit3(horizontal_vector)? else {
                return Ok(vec![vec![start, end, through]]);
            };
            if vertical.abs() > PLANAR_TOLERANCE {
                return Ok(vec![vec![start, end, through]]);
            }
            let through_delta = sub(through, middle);
            if !is_finite_point(through_delta) {
                return Err(ERR_INPUT);
            }
            let sag = dot(through_delta, gravity);
            let through_x = dot(through_delta, horizontal);
            if !sag.is_finite() || !through_x.is_finite() {
                return Err(ERR_INPUT);
            }
            if through_x.abs() > PLANAR_TOLERANCE || sag <= 0.0 {
                return Ok(vec![vec![start, end, through]]);
            }
            let half = span_length * 0.5;
            let Some(a) = solve_symmetric_catenary_parameter(half, sag) else {
                return Err(ERR_INPUT);
            };
            let cosh_half = (half / a).dcosh();
            if !cosh_half.is_finite() {
                return Err(ERR_INPUT);
            }
            let mut curve = Vec::with_capacity(CATENARY_PREVIEW_SAMPLES);
            for index in 0..CATENARY_PREVIEW_SAMPLES {
                let x =
                    -half + span_length * (index as f64) / ((CATENARY_PREVIEW_SAMPLES - 1) as f64);
                let displacement = a * (cosh_half - (x / a).dcosh());
                let sample = [
                    middle[0] + x * horizontal[0] + displacement * gravity[0],
                    middle[1] + x * horizontal[1] + displacement * gravity[1],
                    middle[2] + x * horizontal[2] + displacement * gravity[2],
                ];
                if !is_finite_point(sample) {
                    return Err(ERR_INPUT);
                }
                curve.push(sample);
            }
            Ok(vec![curve])
        }
        _ => Err(ERR_INPUT),
    }
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some((0, 0));
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Two-pass size-query / write C ABI for display-only catenary preview packets.
///
/// - Status `0`: packet written (or empty packet with `rows == 0, values == 0`).
/// - Status `-1`: null, misaligned, overflowing, or overlapping pointer/span. No outputs written.
/// - Status `-2`: invalid point count, nonfinite coordinate, or arithmetic failure. No outputs written.
/// - Status `-3`: `positions_capacity` or `row_offsets_capacity` is smaller than required;
///   publishes required `PreviewCatenaryMeta` into `metadata` without writing `positions` or `row_offsets`.
///
/// When `rows > 0`, `row_offsets` receives `rows + 1` monotonically non-decreasing point offsets
/// starting at `0` and ending at `values / 3`. When `rows == 0`, required capacities are `0`.
///
/// # Safety
///
/// All non-empty input spans (`points` when `point_count > 0`, and `cursor`) must reference live,
/// aligned, readable, initialized caller-owned `f64` allocations for their declared lengths.
/// All non-empty output spans (`positions` when `positions_capacity > 0`, `row_offsets` when
/// `row_offsets_capacity > 0`, and `metadata` for 1 `PreviewCatenaryMeta`) must reference live,
/// aligned, writable, pairwise-disjoint caller-owned allocations (including disjoint from all
/// input spans); uninitialized (`MaybeUninit`) output storage is supported.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_catenary_v1(
    points: *const f64,
    point_count: usize,
    cursor: *const f64,
    positions: *mut f64,
    positions_capacity: usize,
    row_offsets: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut PreviewCatenaryMeta,
) -> i32 {
    let Some(meta_range) = byte_range(metadata.cast_const(), 1) else {
        return ERR_POINTER;
    };
    let Some(cursor_range) = byte_range(cursor, 3) else {
        return ERR_POINTER;
    };
    let Some(points_values) = point_count.checked_mul(3) else {
        return ERR_POINTER;
    };
    let Some(points_range) = byte_range(points, points_values) else {
        return ERR_POINTER;
    };
    let Some(positions_range) = byte_range(positions.cast_const(), positions_capacity) else {
        return ERR_POINTER;
    };
    let Some(offsets_range) = byte_range(row_offsets.cast_const(), row_offsets_capacity) else {
        return ERR_POINTER;
    };

    let input_ranges = [cursor_range, points_range];
    let output_ranges = [meta_range, positions_range, offsets_range];
    for (i, &out_i) in output_ranges.iter().enumerate() {
        for &out_j in output_ranges.iter().skip(i + 1) {
            if overlaps(out_i, out_j) {
                return ERR_POINTER;
            }
        }
        for &in_k in &input_ranges {
            if overlaps(out_i, in_k) {
                return ERR_POINTER;
            }
        }
    }

    if point_count > MAX_CATENARY_PREVIEW_INPUT_POINTS {
        return ERR_INPUT;
    }

    let Some(cursor_slice) = (unsafe { crate::checked_slice(cursor, 3) }) else {
        return ERR_POINTER;
    };
    let &[cx, cy, cz] = cursor_slice else {
        return ERR_POINTER;
    };
    let cursor_pt = [cx, cy, cz];

    let Some(pts_slice) = (unsafe { crate::checked_slice(points, points_values) }) else {
        return ERR_POINTER;
    };
    let mut picked = Vec::with_capacity(point_count);
    for chunk in pts_slice.chunks_exact(3) {
        let &[px, py, pz] = chunk else {
            return ERR_INPUT;
        };
        picked.push([px, py, pz]);
    }

    let rows = match preview_catenary_rows(&picked, cursor_pt) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let mut total_points: usize = 0;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return ERR_INPUT;
        };
        total_points = next;
    }
    let Some(total_values) = total_points.checked_mul(3) else {
        return ERR_INPUT;
    };
    let row_count = rows.len();
    if row_count > MAX_CATENARY_PREVIEW_ROWS || total_values > MAX_CATENARY_PREVIEW_VALUES {
        return ERR_INPUT;
    }
    let required_offsets = if row_count == 0 {
        0
    } else {
        match row_count.checked_add(1) {
            Some(v) => v,
            None => return ERR_INPUT,
        }
    };

    let meta = PreviewCatenaryMeta {
        values: total_values,
        rows: row_count,
    };

    if positions_capacity < total_values || row_offsets_capacity < required_offsets {
        // SAFETY: `metadata` was validated via `raw_span_is_valid` / `byte_range` and is
        // disjoint from all inputs and other outputs. `ptr::write` initializes potentially
        // uninitialized caller storage without forming `&mut PreviewCatenaryMeta`.
        unsafe {
            ptr::write(metadata, meta);
        }
        return ERR_CAPACITY;
    }

    let mut flat_positions = Vec::with_capacity(total_values);
    for row in &rows {
        for pt in row {
            flat_positions.extend_from_slice(pt);
        }
    }
    if flat_positions.len() != total_values {
        return ERR_INPUT;
    }

    let mut offsets_vec = Vec::with_capacity(required_offsets);
    if required_offsets > 0 {
        let mut running_points: usize = 0;
        offsets_vec.push(0);
        for row in &rows {
            let Some(next) = running_points.checked_add(row.len()) else {
                return ERR_INPUT;
            };
            running_points = next;
            offsets_vec.push(running_points);
        }
        if offsets_vec.len() != required_offsets {
            return ERR_INPUT;
        }
    }

    // SAFETY: All output spans (`positions`, `row_offsets`, `metadata`) were validated via
    // `raw_span_is_valid` / `byte_range`, have sufficient capacity, and are pairwise disjoint
    // from each other and from all inputs. Publishing via `ptr::copy_nonoverlapping` and
    // `ptr::write` supports uninitialized (`MaybeUninit`) caller-owned output storage without
    // forming `&mut [T]` or `&mut PreviewCatenaryMeta`.
    unsafe {
        if total_values > 0 {
            ptr::copy_nonoverlapping(flat_positions.as_ptr(), positions, total_values);
        }
        if required_offsets > 0 {
            ptr::copy_nonoverlapping(offsets_vec.as_ptr(), row_offsets, required_offsets);
        }
        ptr::write(metadata, meta);
    }
    0
}
