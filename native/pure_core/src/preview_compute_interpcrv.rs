//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only `InterpCrv` command-shape preview packet from picked through-points
//! and current cursor position.
//!
//! Authority: DISPLAY ONLY. Returned polylines are viewport guides/samples, never
//! authoritative document curves, faces, or recipes. Composes `crate::interpolate::solve`
//! and `crate::nearest::Nurbs` rather than building a temporary SDK curve or duplicating
//! spline math.

use std::mem::size_of;
use std::ptr;

use crate::detmath::DetMath;
use crate::interpolate;
use crate::nearest::Nurbs;

pub const ERR_OK: i32 = 0;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_SIZE: i32 = -3;
pub const ERR_SINGULAR: i32 = -4;

/// Default `InterpCrv` preview degree (`3`, cubic).
pub const DEFAULT_INTERPCRV_DEGREE: i32 = 3;
/// Default `InterpCrv` knot parameterization style (`1` = Chord).
pub const DEFAULT_INTERPCRV_STYLE: u8 = 1;
/// Default uniform parameter intervals per through-point span (`24`).
pub const INTERPCRV_SAMPLES_PER_SPAN: u32 = 24;
/// Distance threshold below which adjacent through-points are treated as duplicates.
pub const ADJACENT_DUP_TOL: f64 = 1e-9;

/// At most 2,047 placed picks so `picks + cursor` fits within `interpolate`'s 2,048 limit.
pub const MAX_PICKS: usize = 2_047;
/// Maximum uniform parameter intervals per span.
pub const MAX_PER_SPAN: u32 = 1_024;
/// Maximum total output sample points in one preview packet.
pub const MAX_SAMPLES: usize = 1_000_000;
/// Maximum `f64` coordinate values in `positions_out`.
pub const MAX_OUTPUT_VALUES: usize = MAX_SAMPLES * 3;
/// Maximum `usize` offset entries in `row_offsets_out`.
pub const MAX_OUTPUT_OFFSETS: usize = 1_024;

/// A 3-D world coordinate in binary64 document length units.
pub type Point = [f64; 3];

/// Caller-owned metadata describing an `InterpCrv` preview packet (`_M3` compatible).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InterpCrvPreviewMetadata {
    /// Total `f64` coordinate values in `positions` (`total_points * 3`).
    pub position_values: usize,
    /// Number of polyline rows (`0` when no preview is drawn, `1` otherwise).
    pub row_count: usize,
    /// Number of `usize` entries in `row_offsets` (`0` when empty, `row_count + 1` otherwise).
    pub row_offsets_len: usize,
}

/// Owned `InterpCrv` display-only preview packet in world coordinates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InterpCrvPreviewPacket {
    /// Flat world xyz coordinates `[x0, y0, z0, x1, y1, z1, ...]`.
    pub positions: Vec<f64>,
    /// CSR point-index offsets per polyline row (`row_count + 1` entries when non-empty).
    pub row_offsets: Vec<usize>,
}

impl InterpCrvPreviewPacket {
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
    pub fn rows(&self) -> Vec<Vec<Point>> {
        let mut out = Vec::with_capacity(self.row_count());
        for window in self.row_offsets.windows(2) {
            let Some(&start) = window.first() else {
                continue;
            };
            let Some(&end) = window.get(1) else {
                continue;
            };
            let Some(val_start) = start.checked_mul(3) else {
                continue;
            };
            let Some(val_end) = end.checked_mul(3) else {
                continue;
            };
            let Some(slice) = self.positions.get(val_start..val_end) else {
                continue;
            };
            let mut pts = Vec::with_capacity(end.saturating_sub(start));
            for chunk in slice.chunks_exact(3) {
                if let [x, y, z] = *chunk {
                    pts.push([x, y, z]);
                }
            }
            out.push(pts);
        }
        out
    }
}

fn point_distance(a: Point, b: Point) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    dx.dhypot(dy).dhypot(dz)
}

fn parse_point(slice: &[f64]) -> Option<Point> {
    match slice {
        [x, y, z] => Some([*x, *y, *z]),
        _ => None,
    }
}

/// Build the display-only `InterpCrv` command-shape preview packet from world through-picks
/// and cursor position.
///
/// Stage contract (world document length units, never planar-projected):
/// - `0` picks: ordinary no-preview stage -> empty packet (`row_count = 0`).
/// - `1` pick `[P0]`: straight rubber-band guide `[P0, cursor]`.
/// - `2+` picks: validates that `picks` contains no adjacent duplicates (`<= 1e-9`), drops
///   a duplicate final `cursor` (`<= 1e-9` from `picks.last()`), solves the exact open
///   interpolation curve via `crate::interpolate::solve`, and uniformly samples
///   `samples_per_span * (through.len() - 1)` intervals across the curve domain via
///   `crate::nearest::Nurbs`.
///
/// Failures (malformed inputs, adjacent duplicates inside `picks`, nonfinite values, even/invalid
/// degree, unknown knot style, or singular solve) return named native error codes (`ERR_INPUT`
/// or `ERR_SINGULAR`) rather than substituting a straight polyline.
pub fn interpcrv_preview_packet(
    picks: &[Point],
    cursor: Point,
    degree: i32,
    style: u8,
    samples_per_span: u32,
) -> Result<InterpCrvPreviewPacket, i32> {
    if !cursor.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }
    if picks.len() > MAX_PICKS {
        return Err(ERR_INPUT);
    }
    if !picks.iter().flatten().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }
    if degree < 1 || degree % 2 == 0 {
        return Err(ERR_INPUT);
    }
    if style > 2 {
        return Err(ERR_INPUT);
    }
    if samples_per_span == 0 || samples_per_span > MAX_PER_SPAN {
        return Err(ERR_INPUT);
    }

    let Some(first_pick) = picks.first() else {
        return Ok(InterpCrvPreviewPacket::empty());
    };

    if picks.len() == 1 {
        let mut positions = Vec::with_capacity(6);
        positions.extend_from_slice(first_pick);
        positions.extend_from_slice(&cursor);
        return Ok(InterpCrvPreviewPacket {
            positions,
            row_offsets: vec![0, 2],
        });
    }

    for pair in picks.windows(2) {
        let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) else {
            return Err(ERR_INPUT);
        };
        let dist = point_distance(a, b);
        if !dist.is_finite() || dist <= ADJACENT_DUP_TOL {
            return Err(ERR_INPUT);
        }
    }

    let Some(&last_pick) = picks.last() else {
        return Err(ERR_INPUT);
    };
    let cursor_dist = point_distance(last_pick, cursor);
    if !cursor_dist.is_finite() {
        return Err(ERR_INPUT);
    }

    let mut through = Vec::with_capacity(picks.len() + 1);
    through.extend_from_slice(picks);
    if cursor_dist > ADJACENT_DUP_TOL {
        through.push(cursor);
    }

    let span_count = through.len().checked_sub(1).ok_or(ERR_INPUT)?;
    let segments = span_count
        .checked_mul(samples_per_span as usize)
        .ok_or(ERR_INPUT)?;
    let sample_count = segments.checked_add(1).ok_or(ERR_INPUT)?;
    if segments == 0 || sample_count > MAX_SAMPLES {
        return Err(ERR_INPUT);
    }

    let (ctrl, full_knots, actual_degree) = interpolate::solve(&through, degree as usize, style)?;

    let order = actual_degree.checked_add(1).ok_or(ERR_INPUT)?;
    if full_knots.len() < 2 {
        return Err(ERR_INPUT);
    }
    let open_knots = full_knots.get(1..full_knots.len() - 1).ok_or(ERR_INPUT)?;
    if !open_knots.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }

    let cv_values = ctrl.len().checked_mul(4).ok_or(ERR_INPUT)?;
    let mut cvs = Vec::with_capacity(cv_values);
    for pt in &ctrl {
        if !pt.iter().all(|v| v.is_finite()) {
            return Err(ERR_INPUT);
        }
        cvs.extend_from_slice(pt);
        cvs.push(1.0);
    }

    let curve = Nurbs::new(order, open_knots, &cvs, false).ok_or(ERR_INPUT)?;
    let (t0, t1) = curve.domain();
    if !t0.is_finite() || !t1.is_finite() {
        return Err(ERR_INPUT);
    }
    let span = t1 - t0;
    if !span.is_finite() {
        return Err(ERR_INPUT);
    }

    let pos_values = sample_count.checked_mul(3).ok_or(ERR_INPUT)?;
    let mut positions = Vec::with_capacity(pos_values);
    for i in 0..=segments {
        let u = t0 + span * (i as f64) / (segments as f64);
        let pt = curve.point(u);
        if !pt.iter().all(|v| v.is_finite()) {
            return Err(ERR_INPUT);
        }
        positions.extend_from_slice(&pt);
    }

    Ok(InterpCrvPreviewPacket {
        positions,
        row_offsets: vec![0, sample_count],
    })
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

/// Build and write a display-only `InterpCrv` preview packet into caller-owned buffers.
///
/// Two-pass size-query/write contract:
/// - On `ERR_NULL` (`-1`), `ERR_INPUT` (`-2`), or `ERR_SINGULAR` (`-4`), no writes occur to
///   `positions_out`, `row_offsets_out`, or `metadata`.
/// - On `ERR_SIZE` (`-3`), `metadata` is populated with the exact required capacities and
///   neither `positions_out` nor `row_offsets_out` is modified.
/// - On `ERR_OK` (`0`), `positions_out`, `row_offsets_out`, and `metadata` are populated.
///   Empty `picks` (`pick_count == 0`) with valid inputs succeeds immediately with zero rows
///   and zero values.
///
/// Caller-owned output storage (`metadata`, `positions_out`, `row_offsets_out`) may be
/// uninitialized (`MaybeUninit`); this entry point validates all spans and pairwise overlaps
/// before reading or writing, and publishes exclusively via raw pointer writes.
///
/// # Safety
/// - `metadata` must point to writable `InterpCrvPreviewMetadata` (may be uninitialized).
/// - `cursor` must point to 3 readable initialized `f64` values.
/// - When `pick_count > 0`, `picks` must point to `pick_count * 3` readable initialized `f64` values.
/// - When `positions_capacity > 0`, `positions_out` must point to `positions_capacity` writable `f64` slots (may be uninitialized).
/// - When `row_offsets_capacity > 0`, `row_offsets_out` must point to `row_offsets_capacity` writable `usize` slots (may be uninitialized).
/// - Mutable output spans (`metadata`, `positions_out`, `row_offsets_out`) must not alias each other or inputs.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_interpcrv_v1(
    picks: *const f64,
    pick_count: usize,
    cursor: *const f64,
    degree: i32,
    style: u8,
    samples_per_span: u32,
    positions_out: *mut f64,
    positions_capacity: usize,
    row_offsets_out: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut InterpCrvPreviewMetadata,
) -> i32 {
    let Some(meta_range) = byte_range(metadata.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(cursor_range) = byte_range(cursor, 3) else {
        return ERR_NULL;
    };
    let picks_range = if pick_count == 0 {
        (0, 0)
    } else {
        if !crate::raw_span_is_valid(picks, 1) {
            return ERR_NULL;
        }
        if pick_count > MAX_PICKS {
            return ERR_INPUT;
        }
        let Some(picks_len) = pick_count.checked_mul(3) else {
            return ERR_INPUT;
        };
        let Some(r) = byte_range(picks, picks_len) else {
            return ERR_NULL;
        };
        r
    };
    if positions_capacity != 0 && !crate::raw_span_is_valid(positions_out.cast_const(), 1) {
        return ERR_NULL;
    }
    if row_offsets_capacity != 0 && !crate::raw_span_is_valid(row_offsets_out.cast_const(), 1) {
        return ERR_NULL;
    }
    if positions_capacity > MAX_OUTPUT_VALUES || row_offsets_capacity > MAX_OUTPUT_OFFSETS {
        return ERR_INPUT;
    }
    let Some(pos_range) = byte_range(positions_out.cast_const(), positions_capacity) else {
        return ERR_NULL;
    };
    let Some(off_range) = byte_range(row_offsets_out.cast_const(), row_offsets_capacity) else {
        return ERR_NULL;
    };

    let out_ranges = [meta_range, pos_range, off_range];
    let in_ranges = [cursor_range, picks_range];
    for (i, &out_i) in out_ranges.iter().enumerate() {
        for &out_j in out_ranges.get(i + 1..).unwrap_or(&[]) {
            if ranges_overlap(out_i, out_j) {
                return ERR_NULL;
            }
        }
        for &in_k in &in_ranges {
            if ranges_overlap(out_i, in_k) {
                return ERR_NULL;
            }
        }
    }

    // SAFETY: `cursor` was validated for 3 readable aligned `f64` elements and is disjoint
    // from all mutable output spans.
    let Some(cursor_slice) = (unsafe { crate::checked_slice(cursor, 3) }) else {
        return ERR_NULL;
    };
    let Some(cursor_pt) = parse_point(cursor_slice) else {
        return ERR_NULL;
    };

    let mut pick_pts = Vec::with_capacity(pick_count);
    if pick_count != 0 {
        let Some(picks_len) = pick_count.checked_mul(3) else {
            return ERR_INPUT;
        };
        // SAFETY: `picks` was validated for `picks_len` readable aligned `f64` elements
        // and is disjoint from all mutable output spans.
        let Some(picks_slice) = (unsafe { crate::checked_slice(picks, picks_len) }) else {
            return ERR_NULL;
        };
        for chunk in picks_slice.chunks_exact(3) {
            let Some(pt) = parse_point(chunk) else {
                return ERR_INPUT;
            };
            pick_pts.push(pt);
        }
    }

    let packet =
        match interpcrv_preview_packet(&pick_pts, cursor_pt, degree, style, samples_per_span) {
            Ok(p) => p,
            Err(code) => return code,
        };

    let meta = InterpCrvPreviewMetadata {
        position_values: packet.positions.len(),
        row_count: packet.row_count(),
        row_offsets_len: packet.row_offsets.len(),
    };

    if positions_capacity < meta.position_values || row_offsets_capacity < meta.row_offsets_len {
        // SAFETY: `metadata` was validated for non-nullness, alignment, and disjointness
        // from all inputs and other outputs. `ptr::write` avoids forming `&mut` over
        // potentially uninitialized caller storage.
        unsafe {
            ptr::write(metadata, meta);
        }
        return ERR_SIZE;
    }

    // SAFETY: `positions_out`, `row_offsets_out`, and `metadata` were validated via
    // `raw_span_is_valid` for their full capacities (>= needed lengths), verified pairwise
    // disjoint from inputs and each other, and are written exclusively via raw
    // `copy_nonoverlapping` / `ptr::write` without forming `&mut [T]` or `&mut T` over
    // potentially uninitialized caller storage.
    unsafe {
        if meta.position_values > 0 {
            ptr::copy_nonoverlapping(
                packet.positions.as_ptr(),
                positions_out,
                meta.position_values,
            );
        }
        if meta.row_offsets_len > 0 {
            ptr::copy_nonoverlapping(
                packet.row_offsets.as_ptr(),
                row_offsets_out,
                meta.row_offsets_len,
            );
        }
        ptr::write(metadata, meta);
    }
    ERR_OK
}
