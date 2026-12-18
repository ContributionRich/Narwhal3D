//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only staged frustum wireframe preview for `TruncatedCone`.
//! Authority: DISPLAY ONLY. Returned polylines are viewport guides, never
//! authoritative curves, faces, solids, or recipes.
//!
//! Reuses `preview_primitives::sample` circle op (op 1) for ring sampling.
use crate::detmath::DetMath;

use crate::preview_primitives;

pub const MAX_SEGMENTS: usize = 100_000;
pub const MAX_ROWS: usize = 6;
pub const INPUT_LEN: usize = 17;
pub const MAX_POSITIONS_CAPACITY: usize = (2 * (MAX_SEGMENTS + 1) + 8) * 3;
pub const MAX_OFFSETS_CAPACITY: usize = 64;

const ZERO_HEIGHT_EPS: f64 = 1e-12;

type Point = [f64; 3];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TruncatedConePreviewMetaV1 {
    pub values: usize,
    pub rows: usize,
    pub offsets_len: usize,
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

// Neumaier compensated sum matching CPython 3.12+ sum(generator).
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
    xaxis: Point,
    yaxis: Point,
    radius: f64,
    segments: usize,
) -> Result<Vec<Point>, i32> {
    let input = [
        center[0], center[1], center[2], xaxis[0], xaxis[1], xaxis[2], yaxis[0], yaxis[1],
        yaxis[2], radius,
    ];
    let rows = preview_primitives::sample(1, &input, segments, 0)?;
    Ok(rows.into_iter().next().unwrap_or_default())
}

fn cardinals(ring: &[Point], segments: usize) -> Result<[Point; 4], i32> {
    let p0 = *ring.first().ok_or(-2)?;
    let p1 = *ring.get(segments / 4).ok_or(-2)?;
    let p2 = *ring.get(segments / 2).ok_or(-2)?;
    let p3 = *ring.get((3 * segments) / 4).ok_or(-2)?;
    Ok([p0, p1, p2, p3])
}

/// Compute the display-only wireframe rows for `TruncatedCone`.
///
/// `stage`:
/// - `1`: center picked; base radius derived from cursor distance to center.
/// - `2`: center and base radius picked; signed height derived from cursor
///   projection onto plane `zaxis`, drawing base circle + 4 apex spokes.
/// - `3`: center, base radius, and signed height picked; top radius derived
///   from cursor distance to `top_center`. Zero top radius uses 4 apex spokes.
///
/// `data` layout (`INPUT_LEN == 17` doubles):
/// `[center(3), cursor(3), xaxis(3), yaxis(3), zaxis(3), base_radius, height]`.
pub fn compute(stage: u32, data: &[f64], segments: usize) -> Result<Vec<Vec<Point>>, i32> {
    let Ok(d): Result<&[f64; INPUT_LEN], _> = data.try_into() else {
        return Err(-2);
    };
    if !(1..=3).contains(&stage) || !(1..=MAX_SEGMENTS).contains(&segments) {
        return Err(-2);
    }
    if !d.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }

    let center = [d[0], d[1], d[2]];
    let cursor = [d[3], d[4], d[5]];
    let xaxis = [d[6], d[7], d[8]];
    let yaxis = [d[9], d[10], d[11]];
    let zaxis = [d[12], d[13], d[14]];
    let base_radius_arg = d[15];
    let height_arg = d[16];

    let r1 = if stage >= 2 {
        base_radius_arg
    } else {
        length(sub(cursor, center))
    };
    if !r1.is_finite() {
        return Err(-2);
    }

    let base = sample_circle(center, xaxis, yaxis, r1, segments)?;
    if stage == 1 || base.is_empty() {
        return Ok(if base.is_empty() {
            Vec::new()
        } else {
            vec![base]
        });
    }

    let height = if stage >= 3 {
        height_arg
    } else {
        py_sum([
            (cursor[0] - center[0]) * zaxis[0],
            (cursor[1] - center[1]) * zaxis[1],
            (cursor[2] - center[2]) * zaxis[2],
        ])
    };
    if !height.is_finite() {
        return Err(-2);
    }
    if height.abs() <= ZERO_HEIGHT_EPS {
        return Ok(vec![base]);
    }

    let top_center = [
        center[0] + zaxis[0] * height,
        center[1] + zaxis[1] * height,
        center[2] + zaxis[2] * height,
    ];
    if !top_center.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }

    let base_cardinals = cardinals(&base, segments)?;
    let rows = if stage == 2 {
        vec![
            base,
            vec![base_cardinals[0], top_center],
            vec![base_cardinals[1], top_center],
            vec![base_cardinals[2], top_center],
            vec![base_cardinals[3], top_center],
        ]
    } else {
        let r2 = length(sub(cursor, top_center));
        if !r2.is_finite() {
            return Err(-2);
        }
        let top = sample_circle(top_center, xaxis, yaxis, r2, segments)?;
        if top.is_empty() {
            vec![
                base,
                vec![base_cardinals[0], top_center],
                vec![base_cardinals[1], top_center],
                vec![base_cardinals[2], top_center],
                vec![base_cardinals[3], top_center],
            ]
        } else {
            let top_cardinals = cardinals(&top, segments)?;
            vec![
                base,
                top,
                vec![base_cardinals[0], top_cardinals[0]],
                vec![base_cardinals[1], top_cardinals[1]],
                vec![base_cardinals[2], top_cardinals[2]],
                vec![base_cardinals[3], top_cardinals[3]],
            ]
        }
    };

    if rows.len() > MAX_ROWS || rows.iter().flatten().flatten().any(|v| !v.is_finite()) {
        return Err(-2);
    }
    Ok(rows)
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn byte_ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Bounded size-query/write C ABI export for staged `TruncatedCone` display wireframes.
///
/// Output layout:
/// - `positions`: flat xyz triples (`meta.values == total_points * 3`).
/// - `row_offsets`: point-index prefix sums (`meta.offsets_len == 0` when `meta.rows == 0`,
///   otherwise `meta.rows + 1`, with `row_offsets[0] == 0` and `row_offsets[rows] * 3 == values`).
///
/// Status codes:
/// - `0`: success; outputs and `metadata` written.
/// - `-1`: null/misaligned/wrapping/overlapping pointer or layout error; zero writes.
/// - `-2`: invalid stage/length/segments/nonfinite/resource excess; zero writes.
/// - `-3`: undersized `positions` or `row_offsets` buffer; outputs untouched, required
///   sizes published in `*metadata`.
///
/// # Safety
/// All non-empty spans must reference live, aligned, non-overlapping caller allocations
/// for the duration of the call (`data` readable and initialized; `positions`,
/// `row_offsets`, and `metadata` writable, including uninitialized `MaybeUninit` storage).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_truncatedcone_v1(
    stage: u32,
    data: *const f64,
    data_len: usize,
    segments: usize,
    positions: *mut f64,
    positions_capacity: usize,
    row_offsets: *mut usize,
    offsets_capacity: usize,
    metadata: *mut TruncatedConePreviewMetaV1,
) -> i32 {
    if positions_capacity > MAX_POSITIONS_CAPACITY || offsets_capacity > MAX_OFFSETS_CAPACITY {
        return -2;
    }
    if !crate::raw_span_is_valid(metadata.cast_const(), 1)
        || !crate::raw_span_is_valid(data, data_len)
        || !crate::raw_span_is_valid(positions.cast_const(), positions_capacity)
        || !crate::raw_span_is_valid(row_offsets.cast_const(), offsets_capacity)
    {
        return -1;
    }

    let (Some(mr), Some(dr), Some(pr), Some(or)) = (
        byte_range(metadata.cast_const(), 1),
        byte_range(data, data_len),
        byte_range(positions.cast_const(), positions_capacity),
        byte_range(row_offsets.cast_const(), offsets_capacity),
    ) else {
        return -1;
    };
    if byte_ranges_overlap(mr, dr)
        || byte_ranges_overlap(pr, mr)
        || byte_ranges_overlap(pr, dr)
        || byte_ranges_overlap(or, mr)
        || byte_ranges_overlap(or, dr)
        || byte_ranges_overlap(or, pr)
    {
        return -1;
    }

    if data_len != INPUT_LEN {
        return -2;
    }

    let Some(d) = (unsafe { crate::checked_slice(data, data_len) }) else {
        return -1;
    };
    let rows = match compute(stage, d, segments) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let mut total_points = 0usize;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return -2;
        };
        total_points = next;
    }
    let Some(values) = total_points.checked_mul(3) else {
        return -2;
    };
    let offsets_len = if rows.is_empty() { 0 } else { rows.len() + 1 };
    let meta = TruncatedConePreviewMetaV1 {
        values,
        rows: rows.len(),
        offsets_len,
    };

    if positions_capacity < meta.values || offsets_capacity < meta.offsets_len {
        // SAFETY: `metadata` was validated for 1 writable aligned element and does not
        // overlap any other buffer; `ptr::write` supports uninitialized caller storage.
        unsafe {
            metadata.write(meta);
        }
        return -3;
    }

    if meta.values != 0 {
        let mut idx = 0usize;
        for row in &rows {
            for pt in row {
                for &val in pt {
                    // SAFETY: `positions` was validated for `positions_capacity >= meta.values`
                    // writable aligned elements and disjoint from all other buffers; `ptr::write`
                    // initializes each slot without forming `&mut [f64]` over uninitialized memory.
                    unsafe {
                        positions.add(idx).write(val);
                    }
                    idx += 1;
                }
            }
        }
    }
    if meta.offsets_len != 0 {
        // SAFETY: `row_offsets` was validated for `offsets_capacity >= meta.offsets_len`
        // (`rows.len() + 1`) writable aligned elements and disjoint from all other buffers.
        unsafe {
            row_offsets.write(0);
            let mut cursor_pts = 0usize;
            for (i, row) in rows.iter().enumerate() {
                cursor_pts += row.len();
                row_offsets.add(i + 1).write(cursor_pts);
            }
        }
    }
    // SAFETY: `metadata` was validated for 1 writable aligned element and disjoint from
    // all other buffers; published only after all output slots are initialized.
    unsafe {
        metadata.write(meta);
    }
    0
}
