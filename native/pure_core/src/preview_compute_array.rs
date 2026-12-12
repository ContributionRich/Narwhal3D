//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only repeated-wire preview packet builder for `Array`.
//!
//! Authority: DISPLAY ONLY. The returned rows are viewport samples/guides,
//! never authoritative curves, faces, or recipes.

use std::mem::size_of;
use std::ptr;

/// Maximum number of copies drawn by `Array` preview.
pub const ARRAY_PREVIEW_COPIES: usize = 400;

/// Non-accept / no-cell preview stage (produces zero rows).
pub const STAGE_NONE: u32 = 0;

/// Accept stage ("Press Enter to accept"): draw repeated wires at supplied offsets.
pub const STAGE_ACCEPT: u32 = 1;

/// Resource limits preventing unbounded allocations or integer overflow.
pub const MAX_SOURCE_WIRES: usize = 100_000;
pub const MAX_SOURCE_POINTS: usize = 1_000_000;
pub const MAX_INPUT_OFFSETS: usize = 1_000_000;
pub const MAX_OUTPUT_ROWS: usize = 200_000;
pub const MAX_OUTPUT_VALUES: usize = 12_000_000;

/// C ABI status codes.
pub const STATUS_OK: i32 = 0;
pub const STATUS_PTR_LAYOUT: i32 = -1;
pub const STATUS_INVALID_INPUT: i32 = -2;
pub const STATUS_CAPACITY: i32 = -3;

/// Output metadata for `narwhal_pure_core_preview_array_v1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArrayPreviewMetadata {
    /// Total number of `f64` coordinate scalars (`total_points * 3`).
    pub values: usize,
    /// Total number of polyline rows (`min(offsets, 400) * wires`).
    pub rows: usize,
}

/// Owned flat-buffer packet of repeated preview wires.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArrayPreviewPacket {
    /// Flat `[x0, y0, z0, x1, y1, z1, ...]` coordinates.
    pub values: Vec<f64>,
    /// Point-index prefix sums for each output row (empty when `rows == 0`,
    /// otherwise length `rows + 1` with `row_offsets[0] == 0` and
    /// `row_offsets[rows] * 3 == values.len()`).
    pub row_offsets: Vec<usize>,
}

impl ArrayPreviewPacket {
    /// Number of polyline rows in this packet.
    pub fn row_count(&self) -> usize {
        self.row_offsets.len().saturating_sub(1)
    }

    /// Decode the flat packet into nested point rows (primarily for Rust tests).
    pub fn to_rows(&self) -> Option<Vec<Vec<[f64; 3]>>> {
        if self.row_offsets.is_empty() {
            return if self.values.is_empty() {
                Some(Vec::new())
            } else {
                None
            };
        }
        let mut out = Vec::with_capacity(self.row_count());
        for window in self.row_offsets.windows(2) {
            let [start, end]: [usize; 2] = window.try_into().ok()?;
            if end < start {
                return None;
            }
            let start_val = start.checked_mul(3)?;
            let end_val = end.checked_mul(3)?;
            let slice = self.values.get(start_val..end_val)?;
            let mut row = Vec::with_capacity(end - start);
            for chunk in slice.chunks_exact(3) {
                let pt: [f64; 3] = chunk.try_into().ok()?;
                row.push(pt);
            }
            out.push(row);
        }
        Some(out)
    }
}

/// Build a display-only repeated-wire preview packet in offset-major, wire-minor order.
///
/// - `stage == STAGE_NONE`: validates inputs and returns an empty packet.
/// - `stage == STAGE_ACCEPT`: translates each source wire by each offset (capped at
///   `ARRAY_PREVIEW_COPIES = 400`).
/// - Any other `stage`: explicitly refused with `STATUS_INVALID_INPUT`.
pub fn build_array_preview_packet(
    stage: u32,
    wire_values: &[f64],
    wire_offsets: &[usize],
    offsets: &[f64],
) -> Result<ArrayPreviewPacket, i32> {
    if stage != STAGE_NONE && stage != STAGE_ACCEPT {
        return Err(STATUS_INVALID_INPUT);
    }
    if !wire_values.len().is_multiple_of(3) || !offsets.len().is_multiple_of(3) {
        return Err(STATUS_INVALID_INPUT);
    }

    let (wire_count, total_source_points) = if wire_offsets.is_empty() {
        if !wire_values.is_empty() {
            return Err(STATUS_INVALID_INPUT);
        }
        (0usize, 0usize)
    } else {
        if wire_offsets.first().copied() != Some(0) {
            return Err(STATUS_INVALID_INPUT);
        }
        let wire_count = wire_offsets.len() - 1;
        if wire_count > MAX_SOURCE_WIRES {
            return Err(STATUS_INVALID_INPUT);
        }
        for window in wire_offsets.windows(2) {
            let [start, end]: [usize; 2] = window.try_into().map_err(|_| STATUS_INVALID_INPUT)?;
            if end <= start {
                return Err(STATUS_INVALID_INPUT);
            }
        }
        let total_pts = wire_offsets.last().copied().ok_or(STATUS_INVALID_INPUT)?;
        if total_pts > MAX_SOURCE_POINTS {
            return Err(STATUS_INVALID_INPUT);
        }
        let expected_vals = total_pts.checked_mul(3).ok_or(STATUS_INVALID_INPUT)?;
        if expected_vals != wire_values.len() {
            return Err(STATUS_INVALID_INPUT);
        }
        (wire_count, total_pts)
    };

    if !wire_values.iter().all(|v| v.is_finite()) {
        return Err(STATUS_INVALID_INPUT);
    }

    let offset_count = offsets.len() / 3;
    if offset_count > MAX_INPUT_OFFSETS || !offsets.iter().all(|v| v.is_finite()) {
        return Err(STATUS_INVALID_INPUT);
    }

    if stage == STAGE_NONE {
        return Ok(ArrayPreviewPacket::default());
    }

    let applied_offsets = offset_count.min(ARRAY_PREVIEW_COPIES);
    if wire_count == 0 || applied_offsets == 0 {
        return Ok(ArrayPreviewPacket::default());
    }

    let total_rows = applied_offsets
        .checked_mul(wire_count)
        .ok_or(STATUS_INVALID_INPUT)?;
    if total_rows > MAX_OUTPUT_ROWS {
        return Err(STATUS_INVALID_INPUT);
    }
    let total_points = applied_offsets
        .checked_mul(total_source_points)
        .ok_or(STATUS_INVALID_INPUT)?;
    let total_values = total_points.checked_mul(3).ok_or(STATUS_INVALID_INPUT)?;
    if total_values > MAX_OUTPUT_VALUES {
        return Err(STATUS_INVALID_INPUT);
    }
    let row_offsets_len = total_rows.checked_add(1).ok_or(STATUS_INVALID_INPUT)?;

    let mut values = Vec::with_capacity(total_values);
    let mut row_offsets = Vec::with_capacity(row_offsets_len);
    row_offsets.push(0);
    let mut written_points: usize = 0;

    for offset_chunk in offsets.chunks_exact(3).take(applied_offsets) {
        let [dx, dy, dz]: [f64; 3] = offset_chunk.try_into().map_err(|_| STATUS_INVALID_INPUT)?;
        for window in wire_offsets.windows(2) {
            let [start, end]: [usize; 2] = window.try_into().map_err(|_| STATUS_INVALID_INPUT)?;
            let start_val = start.checked_mul(3).ok_or(STATUS_INVALID_INPUT)?;
            let end_val = end.checked_mul(3).ok_or(STATUS_INVALID_INPUT)?;
            let wire_slice = wire_values
                .get(start_val..end_val)
                .ok_or(STATUS_INVALID_INPUT)?;
            for pt_chunk in wire_slice.chunks_exact(3) {
                let [px, py, pz]: [f64; 3] =
                    pt_chunk.try_into().map_err(|_| STATUS_INVALID_INPUT)?;
                let qx = px + dx;
                let qy = py + dy;
                let qz = pz + dz;
                if !qx.is_finite() || !qy.is_finite() || !qz.is_finite() {
                    return Err(STATUS_INVALID_INPUT);
                }
                values.push(qx);
                values.push(qy);
                values.push(qz);
            }
            written_points = written_points
                .checked_add(end - start)
                .ok_or(STATUS_INVALID_INPUT)?;
            row_offsets.push(written_points);
        }
    }

    Ok(ArrayPreviewPacket {
        values,
        row_offsets,
    })
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 || !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn opt_byte_range<T>(ptr: *const T, len: usize) -> Result<Option<(usize, usize)>, i32> {
    if len == 0 {
        return Ok(None);
    }
    byte_range(ptr, len).map(Some).ok_or(STATUS_PTR_LAYOUT)
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn opt_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some(ra), Some(rb)) => ranges_overlap(ra, rb),
        _ => false,
    }
}

/// Caller-buffer two-pass C ABI for `Array` repeated-wire preview packets.
///
/// - Pass 1 (size query): pass `out_values = null, out_values_cap = 0, out_row_offsets = null,
///   out_row_offsets_cap = 0`. Returns `0` immediately if the result is empty (`rows == 0`,
///   `values == 0`), or `-3` with `metadata` populated (`values`, `rows`) if output is non-empty.
/// - Pass 2 (fill): allocate `out_values` with at least `metadata.values` elements and
///   `out_row_offsets` with at least `metadata.rows + 1` elements (when `metadata.rows > 0`).
///
/// Transactional guarantees:
/// - On `-1` (pointer/alignment/overlap/span error) or `-2` (invalid/nonfinite/resource error):
///   zero writes to `metadata`, `out_values`, or `out_row_offsets`.
/// - On `-3` (capacity too small): zero writes to `out_values` or `out_row_offsets`; only
///   `metadata` is written with the required sizes.
///
/// # Safety
///
/// All non-empty input/output spans must reference live readable/writable allocations for the
/// duration of the call, and `metadata` must point to a writable `ArrayPreviewMetadata`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_array_v1(
    stage: u32,
    wire_values: *const f64,
    wire_values_len: usize,
    wire_offsets: *const usize,
    wire_offsets_len: usize,
    offsets: *const f64,
    offsets_len: usize,
    out_values: *mut f64,
    out_values_cap: usize,
    out_row_offsets: *mut usize,
    out_row_offsets_cap: usize,
    metadata: *mut ArrayPreviewMetadata,
) -> i32 {
    let Some(meta_range) = byte_range(metadata.cast_const(), 1) else {
        return STATUS_PTR_LAYOUT;
    };
    let Ok(wv_range) = opt_byte_range(wire_values, wire_values_len) else {
        return STATUS_PTR_LAYOUT;
    };
    let Ok(wo_range) = opt_byte_range(wire_offsets, wire_offsets_len) else {
        return STATUS_PTR_LAYOUT;
    };
    let Ok(off_range) = opt_byte_range(offsets, offsets_len) else {
        return STATUS_PTR_LAYOUT;
    };
    let Ok(ov_range) = opt_byte_range(out_values.cast_const(), out_values_cap) else {
        return STATUS_PTR_LAYOUT;
    };
    let Ok(or_range) = opt_byte_range(out_row_offsets.cast_const(), out_row_offsets_cap) else {
        return STATUS_PTR_LAYOUT;
    };

    let meta_opt = Some(meta_range);
    if opt_overlap(meta_opt, wv_range)
        || opt_overlap(meta_opt, wo_range)
        || opt_overlap(meta_opt, off_range)
        || opt_overlap(meta_opt, ov_range)
        || opt_overlap(meta_opt, or_range)
        || opt_overlap(ov_range, wv_range)
        || opt_overlap(ov_range, wo_range)
        || opt_overlap(ov_range, off_range)
        || opt_overlap(ov_range, or_range)
        || opt_overlap(or_range, wv_range)
        || opt_overlap(or_range, wo_range)
        || opt_overlap(or_range, off_range)
    {
        return STATUS_PTR_LAYOUT;
    }

    let Some(wv) = (unsafe { crate::checked_slice(wire_values, wire_values_len) }) else {
        return STATUS_PTR_LAYOUT;
    };
    let Some(wo) = (unsafe { crate::checked_slice(wire_offsets, wire_offsets_len) }) else {
        return STATUS_PTR_LAYOUT;
    };
    let Some(off) = (unsafe { crate::checked_slice(offsets, offsets_len) }) else {
        return STATUS_PTR_LAYOUT;
    };

    let packet = match build_array_preview_packet(stage, wv, wo, off) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let rows = packet.row_count();
    let meta = ArrayPreviewMetadata {
        values: packet.values.len(),
        rows,
    };
    let required_row_offsets = if rows == 0 {
        0
    } else {
        match rows.checked_add(1) {
            Some(v) => v,
            None => return STATUS_INVALID_INPUT,
        }
    };

    if out_values_cap < meta.values || out_row_offsets_cap < required_row_offsets {
        // SAFETY: `metadata` was validated via `byte_range` (non-null, aligned,
        // non-wrapping, non-overlapping, writable for one `ArrayPreviewMetadata`).
        // Using `ptr::write` avoids forming `&mut ArrayPreviewMetadata` over
        // uninitialized caller memory.
        unsafe { ptr::write(metadata, meta) };
        return STATUS_CAPACITY;
    }

    // SAFETY: `metadata`, `out_values` (for `meta.values <= out_values_cap`), and
    // `out_row_offsets` (for `required_row_offsets <= out_row_offsets_cap`) were
    // validated via `raw_span_is_valid` and `byte_range` for non-null, alignment,
    // non-wrapping byte span, sufficient capacity, and pairwise disjointness from
    // every other input/output buffer. Using `ptr::copy_nonoverlapping` and
    // `ptr::write` avoids forming `&mut [T]` or `&mut T` over uninitialized
    // (`MaybeUninit`) caller-owned output storage.
    unsafe {
        if meta.values > 0 {
            ptr::copy_nonoverlapping(packet.values.as_ptr(), out_values, meta.values);
        }
        if required_row_offsets > 0 {
            ptr::copy_nonoverlapping(
                packet.row_offsets.as_ptr(),
                out_row_offsets,
                required_row_offsets,
            );
        }
        ptr::write(metadata, meta);
    }
    STATUS_OK
}
