//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only Curve command-shape preview packet from picked control points and cursor.
//!
//! Authority: DISPLAY ONLY. Returned polylines are viewport guides/samples, never
//! authoritative document curves, faces, or manufacturing recipes. Reuses
//! `crate::bspline::control_point_curve_polyline` rather than implementing a second spline solver.

use std::mem::{align_of, size_of};

use crate::bspline;

pub const ERR_OK: i32 = 0;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_SIZE: i32 = -3;

/// Default Curve preview degree when the command option is not overridden.
pub const DEFAULT_CURVE_DEGREE: i32 = 3;
/// Default straight segments per B-spline span for Curve dynamic preview.
pub const CURVE_PREVIEW_PER_SPAN: u32 = 12;

/// At most 99,999 picked control points so `picks + cursor` stays within `bspline` 100,000 limit.
const MAX_PICKS: usize = 99_999;
const MAX_PER_SPAN: u32 = 1_024;
const MAX_SAMPLES: usize = 1_000_000;
const MAX_WORK_UNITS: usize = 32_000_000;

/// Caller-owned metadata describing a Curve preview command-shape packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CurvePreviewMetadata {
    /// Total `f64` coordinate values in `positions` (`total_points * 3`).
    pub position_values: usize,
    /// Number of polyline rows (`0` when no preview is drawn, `1` for an active Curve preview).
    pub row_count: usize,
    /// Number of `usize` entries in `row_offsets` (`0` when empty, `row_count + 1` otherwise).
    pub row_offsets_len: usize,
}

/// Owned Curve command-shape preview packet in world coordinates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CurvePreviewPacket {
    /// Flat world xyz coordinates `[x0, y0, z0, x1, y1, z1, ...]`.
    pub positions: Vec<f64>,
    /// CSR point-index offsets per polyline row (`row_count + 1` entries when non-empty).
    pub row_offsets: Vec<usize>,
}

impl CurvePreviewPacket {
    /// Empty packet representing an ordinary no-preview stage (zero picks).
    pub fn empty() -> Self {
        Self {
            positions: Vec::new(),
            row_offsets: Vec::new(),
        }
    }

    /// Number of polyline rows in this packet.
    pub fn row_count(&self) -> usize {
        self.row_offsets.len().saturating_sub(1)
    }

    /// True when no preview rows are present.
    pub fn is_empty(&self) -> bool {
        self.row_count() == 0
    }

    /// Extract rows as nested `Vec<Vec<[f64; 3]>>` for callers and tests.
    pub fn rows(&self) -> Vec<Vec<[f64; 3]>> {
        let mut out = Vec::with_capacity(self.row_count());
        for window in self.row_offsets.windows(2) {
            let Some(&start) = window.first() else {
                continue;
            };
            let Some(&end) = window.get(1) else {
                continue;
            };
            let Some(byte_start) = start.checked_mul(3) else {
                continue;
            };
            let Some(byte_end) = end.checked_mul(3) else {
                continue;
            };
            let Some(slice) = self.positions.get(byte_start..byte_end) else {
                continue;
            };
            let pts: Vec<[f64; 3]> = slice.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            out.push(pts);
        }
        out
    }
}

fn clamped_degree(max_degree: i32, point_count: usize) -> u32 {
    if max_degree <= 0 || point_count < 2 {
        return 0;
    }
    let max_valid = point_count - 1;
    let requested = max_degree as usize;
    requested.min(max_valid) as u32
}

/// Build the display-only Curve command-shape preview packet from world control picks and cursor.
///
/// World control points are never re-projected into a construction plane; the active CPlane
/// does not alter already-picked world CVs.
///
/// Empty `picks` is an ordinary no-preview stage and returns `Ok(CurvePreviewPacket::empty())`
/// once `cursor` and `per_span` are validated.
pub fn curve_preview_packet(
    picks: &[[f64; 3]],
    cursor: [f64; 3],
    max_degree: i32,
    per_span: u32,
) -> Result<CurvePreviewPacket, i32> {
    if !cursor.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }
    if picks.len() > MAX_PICKS || per_span > MAX_PER_SPAN {
        return Err(ERR_INPUT);
    }
    if !picks.iter().flatten().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }
    if picks.is_empty() {
        return Ok(CurvePreviewPacket::empty());
    }

    let n = picks.len() + 1;
    let degree = clamped_degree(max_degree, n);
    let effective_per_span = if degree > 1 { per_span } else { 0 };
    let count = bspline::sample_count(n, degree, effective_per_span);
    let deg = degree as usize;
    let work = count
        .checked_mul(deg)
        .and_then(|v| v.checked_mul(deg.saturating_add(n)));
    if count == 0 || count > MAX_SAMPLES || (deg > 1 && work.is_none_or(|v| v > MAX_WORK_UNITS)) {
        return Err(ERR_INPUT);
    }

    let mut control = Vec::with_capacity(n);
    control.extend_from_slice(picks);
    control.push(cursor);

    let samples = bspline::control_point_curve_polyline(&control, degree, effective_per_span);
    if samples.is_empty() || samples.iter().flatten().any(|v| !v.is_finite()) {
        return Err(ERR_INPUT);
    }

    let Some(position_values) = samples.len().checked_mul(3) else {
        return Err(ERR_INPUT);
    };
    let mut positions = Vec::with_capacity(position_values);
    for pt in &samples {
        positions.extend_from_slice(pt);
    }
    Ok(CurvePreviewPacket {
        positions,
        row_offsets: vec![0, samples.len()],
    })
}

fn checked_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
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

/// Build and write a display-only Curve command-shape preview packet into caller-owned buffers.
///
/// Two-pass size-query/write contract:
/// - On `ERR_NULL` (`-1`) or `ERR_INPUT` (`-2`), no writes occur to `positions_out`,
///   `row_offsets_out`, or `metadata`.
/// - On `ERR_SIZE` (`-3`), `metadata` is populated with the exact required capacities and
///   neither `positions_out` nor `row_offsets_out` is modified.
/// - On `ERR_OK` (`0`), `positions_out`, `row_offsets_out`, and `metadata` are populated.
///   Empty `picks` (`pick_count == 0`) with valid `cursor` and `per_span` succeeds immediately
///   with zero rows and zero values.
///
/// # Safety
/// - `metadata` must point to writable `CurvePreviewMetadata`.
/// - `cursor` must point to 3 readable `f64` values.
/// - When `pick_count > 0`, `picks` must point to `pick_count * 3` readable `f64` values.
/// - When `positions_capacity > 0`, `positions_out` must point to `positions_capacity` writable `f64` values.
/// - When `row_offsets_capacity > 0`, `row_offsets_out` must point to `row_offsets_capacity` writable `usize` values.
/// - Mutable output spans (`metadata`, `positions_out`, `row_offsets_out`) must not alias each other or inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_curve_packet_v1(
    picks: *const f64,
    pick_count: usize,
    cursor: *const f64,
    max_degree: i32,
    per_span: u32,
    positions_out: *mut f64,
    positions_capacity: usize,
    row_offsets_out: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut CurvePreviewMetadata,
) -> i32 {
    let Some(meta_range) = checked_range(metadata, 1) else {
        return ERR_NULL;
    };
    let Some(cursor_range) = checked_range(cursor, 3) else {
        return ERR_NULL;
    };
    if ranges_overlap(meta_range, cursor_range) {
        return ERR_NULL;
    }

    let picks_range = if pick_count > 0 {
        let Some(pick_vals) = pick_count.checked_mul(3) else {
            return ERR_INPUT;
        };
        let Some(r) = checked_range(picks, pick_vals) else {
            return ERR_NULL;
        };
        if ranges_overlap(meta_range, r) {
            return ERR_NULL;
        }
        Some(r)
    } else {
        None
    };

    let pos_range = if positions_capacity > 0 {
        let Some(r) = checked_range(positions_out, positions_capacity) else {
            return ERR_NULL;
        };
        if ranges_overlap(r, meta_range)
            || ranges_overlap(r, cursor_range)
            || picks_range.is_some_and(|p| ranges_overlap(r, p))
        {
            return ERR_NULL;
        }
        Some(r)
    } else {
        None
    };

    if row_offsets_capacity > 0 {
        let Some(r) = checked_range(row_offsets_out, row_offsets_capacity) else {
            return ERR_NULL;
        };
        if ranges_overlap(r, meta_range)
            || ranges_overlap(r, cursor_range)
            || picks_range.is_some_and(|p| ranges_overlap(r, p))
            || pos_range.is_some_and(|p| ranges_overlap(r, p))
        {
            return ERR_NULL;
        }
    }

    if pick_count > MAX_PICKS || per_span > MAX_PER_SPAN {
        return ERR_INPUT;
    }

    let Some(cursor_slice) = (unsafe { crate::checked_slice(cursor, 3) }) else {
        return ERR_NULL;
    };
    let cursor_pt = [cursor_slice[0], cursor_slice[1], cursor_slice[2]];

    let Some(picks_len) = pick_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(picks_slice) = (unsafe { crate::checked_slice(picks, picks_len) }) else {
        return ERR_NULL;
    };
    let pick_pts: Vec<[f64; 3]> = picks_slice
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();

    let packet = match curve_preview_packet(&pick_pts, cursor_pt, max_degree, per_span) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let meta = CurvePreviewMetadata {
        position_values: packet.positions.len(),
        row_count: packet.row_count(),
        row_offsets_len: packet.row_offsets.len(),
    };

    if positions_capacity < meta.position_values || row_offsets_capacity < meta.row_offsets_len {
        unsafe {
            *metadata = meta;
        }
        return ERR_SIZE;
    }

    if meta.position_values > 0 {
        let Some(out_pos) =
            (unsafe { crate::checked_slice_mut(positions_out, meta.position_values) })
        else {
            return ERR_NULL;
        };
        out_pos.copy_from_slice(&packet.positions);
    }

    if meta.row_offsets_len > 0 {
        let Some(out_off) =
            (unsafe { crate::checked_slice_mut(row_offsets_out, meta.row_offsets_len) })
        else {
            return ERR_NULL;
        };
        out_off.copy_from_slice(&packet.row_offsets);
    }

    unsafe {
        *metadata = meta;
    }
    ERR_OK
}
