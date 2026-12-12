//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only `SrfPt` staged boundary preview packet.
//!
//! Authority: DISPLAY ONLY. Returned polylines are viewport wireframes for
//! rubber-band feedback during `SrfPt` corner picking, never authoritative
//! document curves, surfaces, or recipes.

use std::mem::{align_of, size_of};

/// Maximum number of picked corner points accepted in a single SrfPt preview call.
pub const MAX_SRFPT_PICKS: usize = 1024;
/// Maximum number of output vertices in a SrfPt preview packet (`[A, B, C, D, A]`).
pub const MAX_SRFPT_OUTPUT_POINTS: usize = 5;
/// Maximum number of `f64` position coordinates in a SrfPt preview packet.
pub const MAX_SRFPT_OUTPUT_VALUES: usize = MAX_SRFPT_OUTPUT_POINTS * 3;
/// Maximum number of row-offset entries in a SrfPt preview packet (`[0, count]`).
pub const MAX_SRFPT_OUTPUT_OFFSETS: usize = 2;
/// Upper bound on caller-supplied `positions_capacity` to prevent abusive spans.
pub const MAX_POSITIONS_CAPACITY: usize = 1024 * 3;
/// Upper bound on caller-supplied `row_offsets_capacity` to prevent abusive spans.
pub const MAX_OFFSETS_CAPACITY: usize = 1024;

/// A 3-D world coordinate in document length units.
pub type Point = [f64; 3];

/// Metadata written by [`narwhal_pure_core_preview_srfpt_v1`] on success (`0`)
/// or capacity query (`-3`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SrfPtPreviewMetaV1 {
    /// Total `f64` coordinates in `positions_out` (`3 * point_count`).
    pub values: usize,
    /// Number of polylines (`0` when no corners are picked, `1` otherwise).
    pub rows: usize,
    /// Number of entries in `row_offsets_out` (`0` when `rows == 0`, else `rows + 1`).
    pub offsets_len: usize,
}

/// Owned SrfPt display packet using flat xyz positions and CSR-style row offsets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SrfPtPreviewPacket {
    /// Flat `[x0, y0, z0, x1, y1, z1, ...]` coordinates in world document units.
    pub positions: Vec<f64>,
    /// Row point offsets: empty when `rows == 0`, or `[0, point_count]` when `rows == 1`.
    pub row_offsets: Vec<usize>,
}

impl SrfPtPreviewPacket {
    /// Number of polyline rows encoded in this packet.
    pub fn row_count(&self) -> usize {
        self.row_offsets.len().saturating_sub(1)
    }

    /// Extract the 3-D points of row `index`, if present and well-formed.
    pub fn row_points(&self, index: usize) -> Option<Vec<Point>> {
        let start = *self.row_offsets.get(index)?;
        let end = *self.row_offsets.get(index.checked_add(1)?)?;
        if end < start {
            return None;
        }
        let start_val = start.checked_mul(3)?;
        let end_val = end.checked_mul(3)?;
        let slice = self.positions.get(start_val..end_val)?;
        let mut points = Vec::with_capacity(end - start);
        for chunk in slice.chunks_exact(3) {
            if let [x, y, z] = *chunk {
                points.push([x, y, z]);
            }
        }
        Some(points)
    }
}

/// Build the display-only `SrfPt` staged boundary preview packet.
///
/// Stage contract (document length units, no planar projection or flattening):
/// - 0 picks: empty packet (`[]`, `rows = 0`).
/// - 1 pick `[A]`: rubber-band segment `[A, cursor]`.
/// - 2 picks `[A, B]`: closed triangle `[A, B, cursor, A]`.
/// - 3 picks `[A, B, C]`: closed quad outline `[A, B, C, cursor, A]`.
/// - 4+ picks: capped to the first three picks `[A, B, C]`, yielding `[A, B, C, cursor, A]`.
///
/// Refuses nonfinite coordinates in any supplied pick or cursor and rejects
/// `picks.len() > MAX_SRFPT_PICKS` with `Err(-2)`.
pub fn build_srfpt_preview(picks: &[Point], cursor: Point) -> Result<SrfPtPreviewPacket, i32> {
    if picks.len() > MAX_SRFPT_PICKS {
        return Err(-2);
    }
    if !cursor.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }
    if !picks.iter().flatten().all(|v| v.is_finite()) {
        return Err(-2);
    }

    let packet = match picks {
        [] => SrfPtPreviewPacket::default(),
        [a] => {
            let mut positions = Vec::with_capacity(6);
            positions.extend_from_slice(a);
            positions.extend_from_slice(&cursor);
            SrfPtPreviewPacket {
                positions,
                row_offsets: vec![0, 2],
            }
        }
        [a, b] => {
            let mut positions = Vec::with_capacity(12);
            for p in [a, b, &cursor, a] {
                positions.extend_from_slice(p);
            }
            SrfPtPreviewPacket {
                positions,
                row_offsets: vec![0, 4],
            }
        }
        [a, b, c, ..] => {
            let mut positions = Vec::with_capacity(15);
            for p in [a, b, c, &cursor, a] {
                positions.extend_from_slice(p);
            }
            SrfPtPreviewPacket {
                positions,
                row_offsets: vec![0, 5],
            }
        }
    };

    if !packet.positions.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }
    Ok(packet)
}

fn checked_range<T>(ptr: *const T, count: usize) -> Option<(usize, usize)> {
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return None;
    }
    let bytes = count.checked_mul(size_of::<T>())?;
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

/// Caller-buffer C ABI for the `SrfPt` staged boundary preview packet.
///
/// Status codes:
/// - `0`: success; outputs and `metadata` written.
/// - `-1`: invalid pointer, alignment, byte-span overflow, or overlapping buffers;
///   no outputs or `metadata` written.
/// - `-2`: nonfinite coordinate or excessive `pick_count`/capacity;
///   no outputs or `metadata` written.
/// - `-3`: undersized `positions_out` or `row_offsets_out`;
///   outputs untouched and `metadata` populated with required sizes.
///
/// Null `picks` is accepted only when `pick_count == 0`.
/// Null `positions_out` / `row_offsets_out` are accepted when their respective
/// capacities are `0` (including size queries and the 0-pick empty stage).
///
/// # Safety
/// All non-empty pointer/length pairs must reference live, properly aligned
/// readable or writable allocations for the duration of the call, and writable
/// outputs (`positions_out`, `row_offsets_out`, `metadata`) must not overlap
/// each other or any input span.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_srfpt_v1(
    picks: *const f64,
    pick_count: usize,
    cursor: *const f64,
    positions_out: *mut f64,
    positions_capacity: usize,
    row_offsets_out: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut SrfPtPreviewMetaV1,
) -> i32 {
    let Some(meta_range) = checked_range(metadata, 1) else {
        return -1;
    };
    let Some(cursor_range) = checked_range(cursor, 3) else {
        return -1;
    };
    if ranges_overlap(meta_range, cursor_range) {
        return -1;
    }

    let picks_range = if pick_count == 0 {
        None
    } else {
        if picks.is_null() || !(picks as usize).is_multiple_of(align_of::<f64>()) {
            return -1;
        }
        if pick_count > MAX_SRFPT_PICKS {
            return -2;
        }
        let Some(pick_values) = pick_count.checked_mul(3) else {
            return -2;
        };
        let Some(r) = checked_range(picks, pick_values) else {
            return -1;
        };
        if ranges_overlap(meta_range, r) {
            return -1;
        }
        Some(r)
    };

    if positions_capacity > MAX_POSITIONS_CAPACITY || row_offsets_capacity > MAX_OFFSETS_CAPACITY {
        return -2;
    }

    let pos_range = if positions_capacity == 0 {
        None
    } else {
        let Some(r) = checked_range(positions_out.cast_const(), positions_capacity) else {
            return -1;
        };
        if ranges_overlap(r, meta_range)
            || ranges_overlap(r, cursor_range)
            || picks_range.is_some_and(|pr| ranges_overlap(r, pr))
        {
            return -1;
        }
        Some(r)
    };

    if row_offsets_capacity != 0 {
        let Some(r) = checked_range(row_offsets_out.cast_const(), row_offsets_capacity) else {
            return -1;
        };
        if ranges_overlap(r, meta_range)
            || ranges_overlap(r, cursor_range)
            || picks_range.is_some_and(|pr| ranges_overlap(r, pr))
            || pos_range.is_some_and(|pr| ranges_overlap(r, pr))
        {
            return -1;
        }
    }

    let cursor_slice = unsafe { std::slice::from_raw_parts(cursor, 3) };
    let cursor_pt = match cursor_slice {
        [x, y, z] => [*x, *y, *z],
        _ => return -1,
    };

    let mut pick_points = Vec::with_capacity(pick_count);
    if pick_count != 0 {
        let Some(pick_values) = pick_count.checked_mul(3) else {
            return -2;
        };
        let picks_slice = unsafe { std::slice::from_raw_parts(picks, pick_values) };
        for chunk in picks_slice.chunks_exact(3) {
            if let [x, y, z] = *chunk {
                pick_points.push([x, y, z]);
            }
        }
    }

    let packet = match build_srfpt_preview(&pick_points, cursor_pt) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let meta = SrfPtPreviewMetaV1 {
        values: packet.positions.len(),
        rows: packet.row_count(),
        offsets_len: packet.row_offsets.len(),
    };

    if positions_capacity < meta.values || row_offsets_capacity < meta.offsets_len {
        unsafe {
            *metadata = meta;
        }
        return -3;
    }

    if meta.values != 0 {
        let out = unsafe { std::slice::from_raw_parts_mut(positions_out, meta.values) };
        for (dst, &src) in out.iter_mut().zip(packet.positions.iter()) {
            *dst = src;
        }
    }
    if meta.offsets_len != 0 {
        let out = unsafe { std::slice::from_raw_parts_mut(row_offsets_out, meta.offsets_len) };
        for (dst, &src) in out.iter_mut().zip(packet.row_offsets.iter()) {
            *dst = src;
        }
    }
    unsafe {
        *metadata = meta;
    }
    0
}
