//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only concentric-wall and signed-height Tube preview builder.
//! Never document or manufacturing geometry; reuses `preview_primitives::sample` op 1.

use crate::preview_primitives;

pub const MAX_TUBE_SEGMENTS: usize = 100_000;
pub const MAX_TUBE_ROWS: usize = 12;
pub const MAX_TUBE_OFFSETS: usize = MAX_TUBE_ROWS + 1;
pub const MAX_TUBE_VALUES: usize = 3 * (4 * (MAX_TUBE_SEGMENTS + 1) + 16);
pub const TUBE_INPUT_LEN: usize = 17;
const HEIGHT_EPS: f64 = 1e-12;

type Point = [f64; 3];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TubePreviewMetadata {
    /// Total number of `f64` coordinates across all rows (`3 * total_points`).
    pub values: usize,
    /// Number of polyline rows produced (`0..=12`).
    pub rows: usize,
    /// Number of `usize` entries written to `row_offsets` (`0` when empty, else `rows + 1`).
    pub offsets: usize,
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: Point) -> f64 {
    dot(a, a).powf(0.5)
}

fn along(point: Point, direction: Point, dist: f64) -> Point {
    [
        point[0] + direction[0] * dist,
        point[1] + direction[1] * dist,
        point[2] + direction[2] * dist,
    ]
}

// CPython 3.12+ sum(generator) starts at integer zero, then compensates floats.
fn py_sum(values: Point) -> f64 {
    let (mut total, mut correction) = (0.0_f64, 0.0_f64);
    for value in values {
        let sum = total + value;
        correction += if total.abs() >= value.abs() {
            (total - sum) + value
        } else {
            (value - sum) + total
        };
        total = sum;
    }
    if correction != 0.0 && correction.is_finite() {
        total + correction
    } else {
        total
    }
}

fn sample_circle(
    center: Point,
    u: Point,
    v: Point,
    radius: f64,
    segments: usize,
) -> Result<Vec<Point>, i32> {
    let input = [
        center[0], center[1], center[2], u[0], u[1], u[2], v[0], v[1], v[2], radius,
    ];
    let mut sampled = preview_primitives::sample(1, &input, segments, 0)?;
    Ok(sampled.pop().unwrap_or_default())
}

fn cardinals(ring: &[Point], segments: usize) -> Option<[Point; 4]> {
    let q1 = segments / 4;
    let q2 = segments / 2;
    let q3 = segments.checked_mul(3)? / 4;
    Some([
        *ring.first()?,
        *ring.get(q1)?,
        *ring.get(q2)?,
        *ring.get(q3)?,
    ])
}

/// Build display-only wireframe rows for `Tube` at `stage` (`1`, `2`, or `3`).
///
/// `data` layout (17 `f64`s, all world coordinates in document length units):
/// `[center(3), xaxis(3), yaxis(3), zaxis(3), cursor(3), r1, r2]`.
///
/// Row ordering at stage 3 with `r1 > 0`, `r2 > 0`, and `|height| > 1e-12`:
/// `[outer_base, inner_base, outer_top, inner_top, 4 outer connectors, 4 inner connectors]`.
pub fn tube_preview(data: &[f64], segments: usize, stage: u32) -> Result<Vec<Vec<Point>>, i32> {
    let &[cx, cy, cz, ux, uy, uz, vx, vy, vz, zx, zy, zz, px, py, pz, r1_in, r2_in] = data else {
        return Err(-2);
    };
    if !data.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }
    if !(1..=MAX_TUBE_SEGMENTS).contains(&segments) || !(1..=3).contains(&stage) {
        return Err(-2);
    }

    let center = [cx, cy, cz];
    let u = [ux, uy, uz];
    let v = [vx, vy, vz];
    let z = [zx, zy, zz];
    let cursor = [px, py, pz];

    let r1 = if stage >= 2 {
        r1_in
    } else {
        length(sub(cursor, center))
    };
    if !r1.is_finite() {
        return Err(-2);
    }

    let outer = sample_circle(center, u, v, r1, segments)?;
    if outer.is_empty() {
        return Ok(Vec::new());
    }
    if stage == 1 {
        return Ok(vec![outer]);
    }

    let r2 = if stage >= 3 {
        r2_in
    } else {
        length(sub(cursor, center))
    };
    if !r2.is_finite() {
        return Err(-2);
    }

    let inner = sample_circle(center, u, v, r2, segments)?;
    let mut rings = Vec::with_capacity(2);
    rings.push(outer);
    if !inner.is_empty() {
        rings.push(inner);
    }
    if stage == 2 {
        return Ok(rings);
    }

    let height = py_sum([
        (cursor[0] - center[0]) * z[0],
        (cursor[1] - center[1]) * z[1],
        (cursor[2] - center[2]) * z[2],
    ]);
    if !height.is_finite() {
        return Err(-2);
    }
    if height.abs() <= HEIGHT_EPS {
        return Ok(rings);
    }

    let top = along(center, z, height);
    if !top.iter().all(|c| c.is_finite()) {
        return Err(-2);
    }

    let top_outer = sample_circle(top, u, v, r1, segments)?;
    let top_inner = sample_circle(top, u, v, r2, segments)?;
    let mut tops = Vec::with_capacity(2);
    if !top_outer.is_empty() {
        tops.push(top_outer);
    }
    if !top_inner.is_empty() {
        tops.push(top_inner);
    }

    let mut edges = Vec::with_capacity(8);
    for (ring, lid) in rings.iter().zip(tops.iter()) {
        let (Some(ring_c), Some(lid_c)) = (cardinals(ring, segments), cardinals(lid, segments))
        else {
            return Err(-2);
        };
        for (a, b) in ring_c.into_iter().zip(lid_c) {
            edges.push(vec![a, b]);
        }
    }

    let mut out = Vec::with_capacity(rings.len() + tops.len() + edges.len());
    out.extend(rings);
    out.extend(tops);
    out.extend(edges);

    if out.iter().flatten().flatten().any(|val| !val.is_finite()) {
        return Err(-2);
    }
    Ok(out)
}

fn range<T>(p: *const T, n: usize) -> Option<(usize, usize)> {
    if p.is_null() || !(p as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return None;
    }
    let bytes = n.checked_mul(std::mem::size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    Some((p as usize, (p as usize).checked_add(bytes)?))
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Caller-buffer C ABI for the Tube display preview packet.
///
/// Writes flat `[x, y, z, ...]` coordinates into `positions` and point-index row offsets
/// into `row_offsets` (length `rows + 1` when `rows > 0`, else `0`).
///
/// Transactional guarantees:
/// - `-1` pointer/alignment/overflow/aliasing error: zero writes to any output or metadata.
/// - `-2` invalid/nonfinite/resource-excessive input or output: zero writes to any output or metadata.
/// - `-3` undersized `positions_capacity` or `row_offsets_capacity`: zero writes to `positions`
///   or `row_offsets`; required sizes are published to `*metadata`.
/// - `0` success: writes `positions[..metadata.values]`, `row_offsets[..metadata.offsets]`, and `*metadata`.
///
/// # Safety
/// All non-empty caller spans must reference live readable/writable allocations. `metadata`
/// must be writable for one `TubePreviewMetadata`. Spans must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_tube_v1(
    data: *const f64,
    data_len: usize,
    segments: usize,
    stage: u32,
    positions: *mut f64,
    positions_capacity: usize,
    row_offsets: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut TubePreviewMetadata,
) -> i32 {
    let Some(mr) = range(metadata, 1) else {
        return -1;
    };
    let Some(dr) = range(data, data_len) else {
        return -1;
    };
    if overlaps(mr, dr) {
        return -1;
    }
    if positions_capacity > MAX_TUBE_VALUES || row_offsets_capacity > MAX_TUBE_OFFSETS {
        return -2;
    }
    let pos_range = if positions_capacity != 0 {
        let Some(pr) = range(positions, positions_capacity) else {
            return -1;
        };
        if overlaps(pr, mr) || overlaps(pr, dr) {
            return -1;
        }
        Some(pr)
    } else {
        None
    };
    if row_offsets_capacity != 0 {
        let Some(or) = range(row_offsets, row_offsets_capacity) else {
            return -1;
        };
        if overlaps(or, mr) || overlaps(or, dr) || pos_range.is_some_and(|pr| overlaps(or, pr)) {
            return -1;
        }
    }
    if data_len != TUBE_INPUT_LEN {
        return -2;
    }

    let input = unsafe { std::slice::from_raw_parts(data, data_len) };
    let rows = match tube_preview(input, segments, stage) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let row_count = rows.len();
    if row_count > MAX_TUBE_ROWS {
        return -2;
    }
    let mut total_points: usize = 0;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return -2;
        };
        total_points = next;
    }
    let Some(values) = total_points.checked_mul(3) else {
        return -2;
    };
    let offsets = if row_count == 0 { 0 } else { row_count + 1 };
    let meta = TubePreviewMetadata {
        values,
        rows: row_count,
        offsets,
    };

    if positions_capacity < meta.values || row_offsets_capacity < meta.offsets {
        unsafe {
            *metadata = meta;
        }
        return -3;
    }

    if meta.values != 0 {
        let pos_out = unsafe { std::slice::from_raw_parts_mut(positions, meta.values) };
        for (dst, coord) in pos_out.iter_mut().zip(rows.iter().flatten().flatten()) {
            *dst = *coord;
        }
    }
    if meta.offsets != 0 {
        let off_out = unsafe { std::slice::from_raw_parts_mut(row_offsets, meta.offsets) };
        let mut cursor_pts: usize = 0;
        if let Some(first) = off_out.first_mut() {
            *first = 0;
        }
        for (dst, row) in off_out.iter_mut().skip(1).zip(rows.iter()) {
            cursor_pts += row.len();
            *dst = cursor_pts;
        }
    }
    unsafe {
        *metadata = meta;
    }
    0
}
