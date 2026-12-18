//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only Rotate3D axis-perpendicular reference preview packet.
//! Never document/manufacturing geometry.
use crate::detmath::DetMath;

use crate::preview_primitives;

/// Maximum circle segment count accepted by the Rotate3D preview packet.
pub const MAX_SEGMENTS: usize = 100_000;
/// Maximum number of picked world points consumed by Rotate3D preview.
pub const MAX_PICKS: usize = 3;
/// Maximum number of polyline rows emitted by Rotate3D preview.
pub const MAX_ROWS: usize = 3;
/// Maximum number of `f64` coordinate values emitted (`3 * (MAX_SEGMENTS + 1 + 4)`).
pub const MAX_VALUES: usize = (MAX_SEGMENTS + 5) * 3;
/// Maximum number of `usize` row-offset entries (`MAX_ROWS + 1`).
pub const MAX_ROW_OFFSETS: usize = MAX_ROWS + 1;

const AXIS_EPSILON: f64 = 1e-12;
const RADIUS_EPSILON: f64 = 1e-9;

type Point = [f64; 3];

/// Output packet dimensions for `narwhal_pure_core_preview_rotate3d_v1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rotate3dMetadata {
    /// Total number of flat `f64` coordinates (`3 * total_points`).
    pub values: usize,
    /// Number of polyline rows.
    pub rows: usize,
}

fn point_is_finite(p: Point) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(v: Point) -> f64 {
    dot(v, v).dpowf(0.5)
}

fn cross3(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit3(v: Point) -> Result<Option<Point>, i32> {
    let len = length(v);
    if !len.is_finite() {
        return Err(-2);
    }
    if len <= AXIS_EPSILON {
        return Ok(None);
    }
    let u = [v[0] / len, v[1] / len, v[2] / len];
    if !point_is_finite(u) {
        return Err(-2);
    }
    Ok(Some(u))
}

/// Compute the display-only Rotate3D reference-guide polylines for 0..=3 world picks.
///
/// - 0 picks: empty packet (no preview yet).
/// - 1 pick `[A]`: rubber axis `[A, cursor]`.
/// - 2 picks `[A, B]`: axis `[A, B]`, plus if axis length > 1e-12 and cursor radial
///   projection distance > 1e-9, an axis-perpendicular ring sampled via
///   `preview_primitives::sample` op 2 and radial guide `[A, A + radial]`.
/// - 3 picks `[A, B, C]`: axis `[A, B]`, reference `[A, C]`, cursor guide `[A, cursor]`.
pub fn compute_rotate3d(
    picks: &[Point],
    cursor: Point,
    segments: usize,
) -> Result<Vec<Vec<Point>>, i32> {
    if picks.len() > MAX_PICKS || !(1..=MAX_SEGMENTS).contains(&segments) {
        return Err(-2);
    }
    if !point_is_finite(cursor) || !picks.iter().copied().all(point_is_finite) {
        return Err(-2);
    }

    let rows = match *picks {
        [] => Vec::new(),
        [a] => vec![vec![a, cursor]],
        [a, b] => {
            let mut out = vec![vec![a, b]];
            let axis = sub(b, a);
            if !point_is_finite(axis) {
                return Err(-2);
            }
            if let Some(a_unit) = unit3(axis)? {
                let v = sub(cursor, a);
                if !point_is_finite(v) {
                    return Err(-2);
                }
                let k = dot(v, a_unit);
                if !k.is_finite() {
                    return Err(-2);
                }
                let radial = [
                    v[0] - k * a_unit[0],
                    v[1] - k * a_unit[1],
                    v[2] - k * a_unit[2],
                ];
                if !point_is_finite(radial) {
                    return Err(-2);
                }
                let radius = length(radial);
                if !radius.is_finite() {
                    return Err(-2);
                }
                if radius > RADIUS_EPSILON {
                    let u = [radial[0] / radius, radial[1] / radius, radial[2] / radius];
                    let w = cross3(a_unit, u);
                    if !point_is_finite(u) || !point_is_finite(w) {
                        return Err(-2);
                    }
                    let ring_data = [a[0], a[1], a[2], u[0], u[1], u[2], w[0], w[1], w[2], radius];
                    let ring_rows = preview_primitives::sample(2, &ring_data, segments, 0)?;
                    let Some(ring) = ring_rows.into_iter().next() else {
                        return Err(-2);
                    };
                    let guide_end = [a[0] + radial[0], a[1] + radial[1], a[2] + radial[2]];
                    if !point_is_finite(guide_end) {
                        return Err(-2);
                    }
                    out.push(ring);
                    out.push(vec![a, guide_end]);
                }
            }
            out
        }
        [a, b, c] => vec![vec![a, b], vec![a, c], vec![a, cursor]],
        _ => return Err(-2),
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
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Two-pass caller-buffer C ABI for the display-only Rotate3D reference preview packet.
///
/// Flat `out_values` holds `metadata.values` (`3 * total_points`) coordinates in world units.
/// `out_row_offsets` holds `metadata.rows + 1` monotonic point-index offsets when
/// `metadata.rows > 0` (0 entries when `metadata.rows == 0`), so row `i` spans points
/// `out_row_offsets[i]..out_row_offsets[i + 1]`.
///
/// Status codes:
/// - `0`: success; outputs and `metadata` written.
/// - `-1`: null, misaligned, overflowing, or aliasing pointer; no outputs or `metadata` modified.
/// - `-2`: invalid, nonfinite, or resource-excessive input/output; no outputs or `metadata` modified.
/// - `-3`: undersized output buffer; `out_values` and `out_row_offsets` untouched, `metadata`
///   populated with required `values` and `rows`.
///
/// # Safety
/// Every non-empty input span must reference live readable initialized memory of the
/// specified element count. Every non-empty output span (`out_values`, `out_row_offsets`)
/// must reference live writable, aligned, disjoint memory of the specified capacity
/// (uninitialized caller-owned `MaybeUninit` storage is permitted). `metadata` must be
/// writable, aligned, and disjoint for one `Rotate3dMetadata` (uninitialized storage permitted).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_rotate3d_v1(
    picks: *const f64,
    pick_count: usize,
    cursor: *const f64,
    segments: usize,
    out_values: *mut f64,
    values_capacity: usize,
    out_row_offsets: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut Rotate3dMetadata,
) -> i32 {
    let Some(meta_range) = byte_range(metadata.cast_const(), 1) else {
        return -1;
    };
    let Some(cursor_range) = byte_range(cursor, 3) else {
        return -1;
    };
    let Some(picks_f64_len) = pick_count.checked_mul(3) else {
        return -1;
    };
    let Some(picks_range) = byte_range(picks, picks_f64_len) else {
        return -1;
    };
    if overlaps(meta_range, cursor_range) || overlaps(meta_range, picks_range) {
        return -1;
    }

    if pick_count > MAX_PICKS
        || values_capacity > MAX_VALUES
        || row_offsets_capacity > MAX_ROW_OFFSETS
        || !(1..=MAX_SEGMENTS).contains(&segments)
    {
        return -2;
    }

    let Some(values_range) = byte_range(out_values.cast_const(), values_capacity) else {
        return -1;
    };
    let Some(offsets_range) = byte_range(out_row_offsets.cast_const(), row_offsets_capacity) else {
        return -1;
    };

    if overlaps(meta_range, values_range)
        || overlaps(meta_range, offsets_range)
        || overlaps(values_range, cursor_range)
        || overlaps(values_range, picks_range)
        || overlaps(values_range, offsets_range)
        || overlaps(offsets_range, cursor_range)
        || overlaps(offsets_range, picks_range)
    {
        return -1;
    }

    let Some(cursor_slice) = (unsafe { crate::checked_slice(cursor, 3) }) else {
        return -1;
    };
    let cursor_pt = match *cursor_slice {
        [x, y, z] => [x, y, z],
        _ => return -1,
    };

    let mut pick_pts = [[0.0_f64; 3]; MAX_PICKS];
    if pick_count > 0 {
        let Some(picks_slice) = (unsafe { crate::checked_slice(picks, picks_f64_len) }) else {
            return -1;
        };
        for (dst, chunk) in pick_pts
            .iter_mut()
            .take(pick_count)
            .zip(picks_slice.chunks_exact(3))
        {
            if let [x, y, z] = *chunk {
                *dst = [x, y, z];
            } else {
                return -1;
            }
        }
    }
    let Some(active_picks) = pick_pts.get(..pick_count) else {
        return -2;
    };

    let rows = match compute_rotate3d(active_picks, cursor_pt, segments) {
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
    let Some(values) = total_points.checked_mul(3) else {
        return -2;
    };
    let row_count = rows.len();
    if row_count > MAX_ROWS || values > MAX_VALUES {
        return -2;
    }
    let required_offsets = if row_count == 0 { 0 } else { row_count + 1 };
    let meta = Rotate3dMetadata {
        values,
        rows: row_count,
    };

    if values_capacity < meta.values || row_offsets_capacity < required_offsets {
        unsafe {
            std::ptr::write(metadata, meta);
        }
        return -3;
    }

    if meta.values > 0 {
        let mut idx = 0usize;
        for pt in rows.iter().flatten() {
            unsafe {
                std::ptr::copy_nonoverlapping(pt.as_ptr(), out_values.add(idx), 3);
            }
            idx += 3;
        }
    }
    if required_offsets > 0 {
        let mut acc: usize = 0;
        unsafe {
            std::ptr::write(out_row_offsets, 0);
        }
        for (idx, row) in rows.iter().enumerate() {
            acc += row.len();
            unsafe {
                std::ptr::write(out_row_offsets.add(idx + 1), acc);
            }
        }
    }
    unsafe {
        std::ptr::write(metadata, meta);
    }
    0
}
