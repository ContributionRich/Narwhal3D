//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only dynamic Fillet (curves) preview packet and two-point radius calculation.
//!
//! Authority: DISPLAY ONLY. Returned polylines are viewport guides/samples, never
//! authoritative document curves, faces, or manufacturing recipes. Reuses
//! `crate::curve_fillet` for exact corner geometry and verifies exact arc centre/radius
//! before emitting samples.

use crate::detmath::DetMath;
use std::f64::consts::PI;
use std::mem::size_of;
use std::ptr;

use crate::curve_fillet::{
    self, cross3, dist3, dot3, finite3, sub3, unit3, Primitive3, EXTEND_ARCS_ARC,
};

pub const ERR_OK: i32 = 0;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_SIZE: i32 = -3;

/// Default polyline subdivision count for dynamic fillet arc preview.
pub const DEFAULT_ARC_SEGMENTS: u32 = 64;
const MAX_ARC_SEGMENTS: u32 = 100_000;
const MAX_TRIM_ROWS: usize = 64;
const MAX_VALUES: usize = 12_000_000;

/// Caller-owned metadata describing a dynamic Fillet preview packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FilletPreviewMetadata {
    /// Total `f64` coordinate values in `positions` (`total_points * 3`).
    pub position_values: usize,
    /// Number of polyline rows (`0` when no preview is drawn).
    pub row_count: usize,
    /// Number of `usize` entries in `row_offsets` (`0` when empty, `row_count + 1` otherwise).
    pub row_offsets_len: usize,
}

/// Owned dynamic Fillet preview packet in world coordinates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilletPreviewPacket {
    /// Flat world xyz coordinates `[x0, y0, z0, x1, y1, z1, ...]`.
    pub positions: Vec<f64>,
    /// CSR point-index offsets per polyline row (`row_count + 1` entries when non-empty).
    pub row_offsets: Vec<usize>,
}

impl FilletPreviewPacket {
    /// Empty packet representing `Dynamic=No` or an ordinary no-preview state.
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
            let pts: Vec<[f64; 3]> = slice
                .chunks_exact(3)
                .filter_map(|c| Some([*c.first()?, *c.get(1)?, *c.get(2)?]))
                .collect();
            out.push(pts);
        }
        out
    }
}

/// Verified exact circular arc frame recovered from `(t1, mid, t2)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcFrame {
    pub center: [f64; 3],
    pub radius: f64,
    pub u: [f64; 3],
    pub v: [f64; 3],
    pub normal: [f64; 3],
    pub sweep: f64,
}

/// Compute the positive Euclidean distance between two picked 3-D radius points.
pub fn two_point_radius(p1: [f64; 3], p2: [f64; 3]) -> Result<f64, i32> {
    if !finite3(p1) || !finite3(p2) {
        return Err(ERR_INPUT);
    }
    let d = dist3(p1, p2);
    if !d.is_finite() || d <= 0.0 {
        return Err(ERR_INPUT);
    }
    Ok(d)
}

/// Resolve the active dynamic preview radius, enforcing `Dynamic=Yes/No` gating.
///
/// Returns `Ok(None)` when `dynamic_enabled` is false, when waiting on a cursor
/// that coincides with `base_point`, or when `typed_radius` is non-positive.
pub fn resolve_dynamic_radius(
    dynamic_enabled: bool,
    base_point: Option<[f64; 3]>,
    cursor: Option<[f64; 3]>,
    typed_radius: f64,
) -> Result<Option<f64>, i32> {
    if !typed_radius.is_finite() {
        return Err(ERR_INPUT);
    }
    if let Some(p1) = base_point {
        if !finite3(p1) {
            return Err(ERR_INPUT);
        }
    }
    if let Some(cur) = cursor {
        if !finite3(cur) {
            return Err(ERR_INPUT);
        }
    }
    if !dynamic_enabled {
        return Ok(None);
    }
    if let Some(p1) = base_point {
        let Some(p2) = cursor else {
            return Ok(None);
        };
        let d = dist3(p1, p2);
        if !d.is_finite() || d <= 0.0 {
            return Ok(None);
        }
        return Ok(Some(d));
    }
    if typed_radius <= 0.0 {
        return Ok(None);
    }
    Ok(Some(typed_radius))
}

/// Recover and verify the exact circle centre, radius, and sweep from 3 arc points.
pub fn arc_center_and_radius(t1: [f64; 3], mid: [f64; 3], t2: [f64; 3]) -> Result<ArcFrame, i32> {
    if !finite3(t1) || !finite3(mid) || !finite3(t2) {
        return Err(ERR_INPUT);
    }
    let ab = sub3(mid, t1);
    let ac = sub3(t2, t1);
    let n_raw = cross3(ab, ac);
    let n_len = dist3([0.0, 0.0, 0.0], n_raw);
    if !n_len.is_finite() || n_len <= 1e-12 {
        return Err(ERR_INPUT);
    }
    let mut normal = unit3(n_raw);
    let ac_len = dist3([0.0, 0.0, 0.0], ac);
    if !ac_len.is_finite() || ac_len <= 1e-12 {
        return Err(ERR_INPUT);
    }
    let ex = unit3(ac);
    let ey = cross3(normal, ex);
    let bx = dot3(ab, ex);
    let by = dot3(ab, ey);
    if !by.is_finite() || by.abs() <= 1e-12 {
        return Err(ERR_INPUT);
    }
    let ox = 0.5 * ac_len;
    let oy = (bx * bx + by * by - 2.0 * bx * ox) / (2.0 * by);
    let center = [
        t1[0] + ex[0] * ox + ey[0] * oy,
        t1[1] + ex[1] * ox + ey[1] * oy,
        t1[2] + ex[2] * ox + ey[2] * oy,
    ];
    if !finite3(center) {
        return Err(ERR_INPUT);
    }
    let radius = dist3(t1, center);
    if !radius.is_finite() || radius <= 1e-12 {
        return Err(ERR_INPUT);
    }
    let tol = 1e-9 * radius.max(1.0);
    if (dist3(mid, center) - radius).abs() > tol || (dist3(t2, center) - radius).abs() > tol {
        return Err(ERR_INPUT);
    }

    let u = unit3(sub3(t1, center));
    let mut v = unit3(cross3(normal, u));
    let tau = 2.0 * PI;
    let d_mid = sub3(mid, center);
    let d_end = sub3(t2, center);
    let mut a_mid = dot3(d_mid, v).datan2(dot3(d_mid, u)).rem_euclid(tau);
    let mut a_end = dot3(d_end, v).datan2(dot3(d_end, u)).rem_euclid(tau);
    if a_mid > a_end + 1e-9 {
        normal = [-normal[0], -normal[1], -normal[2]];
        v = [-v[0], -v[1], -v[2]];
        a_mid = dot3(d_mid, v).datan2(dot3(d_mid, u)).rem_euclid(tau);
        a_end = dot3(d_end, v).datan2(dot3(d_end, u)).rem_euclid(tau);
    }
    if a_end <= 1e-12 || a_mid <= 0.0 || a_mid >= a_end + 1e-9 {
        return Err(ERR_INPUT);
    }
    Ok(ArcFrame {
        center,
        radius,
        u,
        v,
        normal,
        sweep: a_end,
    })
}

/// Sample the exact circular arc `(t1, mid, t2)` into `segments + 1` points.
pub fn sample_fillet_arc(
    t1: [f64; 3],
    mid: [f64; 3],
    t2: [f64; 3],
    segments: u32,
) -> Result<(ArcFrame, Vec<[f64; 3]>), i32> {
    if segments == 0 || segments > MAX_ARC_SEGMENTS {
        return Err(ERR_INPUT);
    }
    let frame = arc_center_and_radius(t1, mid, t2)?;
    let n = segments as usize;
    let mut pts = Vec::with_capacity(n + 1);
    for i in 0..=n {
        if i == 0 {
            pts.push(t1);
            continue;
        }
        if i == n {
            pts.push(t2);
            continue;
        }
        let theta = frame.sweep * (i as f64 / n as f64);
        let (c, s) = (theta.dcos(), theta.dsin());
        let p = [
            frame.center[0] + frame.radius * (c * frame.u[0] + s * frame.v[0]),
            frame.center[1] + frame.radius * (c * frame.u[1] + s * frame.v[1]),
            frame.center[2] + frame.radius * (c * frame.u[2] + s * frame.v[2]),
        ];
        if !finite3(p) {
            return Err(ERR_INPUT);
        }
        pts.push(p);
    }
    Ok((frame, pts))
}

fn pack_rows(rows: &[Vec<[f64; 3]>]) -> Result<FilletPreviewPacket, i32> {
    if rows.is_empty() {
        return Ok(FilletPreviewPacket::empty());
    }
    let total_points = rows
        .iter()
        .try_fold(0usize, |acc, r| acc.checked_add(r.len()))
        .ok_or(ERR_INPUT)?;
    let total_values = total_points.checked_mul(3).ok_or(ERR_INPUT)?;
    if total_values > MAX_VALUES {
        return Err(ERR_INPUT);
    }
    let mut positions = Vec::with_capacity(total_values);
    let mut row_offsets = Vec::with_capacity(rows.len() + 1);
    row_offsets.push(0);
    let mut cursor = 0usize;
    for row in rows {
        if row.len() < 2 {
            return Err(ERR_INPUT);
        }
        for pt in row {
            if !finite3(*pt) {
                return Err(ERR_INPUT);
            }
            positions.extend_from_slice(pt);
        }
        cursor = cursor.checked_add(row.len()).ok_or(ERR_INPUT)?;
        row_offsets.push(cursor);
    }
    Ok(FilletPreviewPacket {
        positions,
        row_offsets,
    })
}

/// Build a display-only dynamic fillet preview packet from a verified 3-point arc and optional trimmed rows.
pub fn fillet_arc_preview_packet(
    dynamic_enabled: bool,
    t1: [f64; 3],
    mid: [f64; 3],
    t2: [f64; 3],
    extra_rows: &[&[[f64; 3]]],
    segments: u32,
) -> Result<FilletPreviewPacket, i32> {
    if extra_rows.len() > MAX_TRIM_ROWS {
        return Err(ERR_INPUT);
    }
    if segments == 0 || segments > MAX_ARC_SEGMENTS {
        return Err(ERR_INPUT);
    }
    if !finite3(t1) || !finite3(mid) || !finite3(t2) {
        return Err(ERR_INPUT);
    }
    for row in extra_rows {
        if row.iter().any(|p| !finite3(*p)) {
            return Err(ERR_INPUT);
        }
    }
    if !dynamic_enabled {
        return Ok(FilletPreviewPacket::empty());
    }
    let (_frame, arc_pts) = sample_fillet_arc(t1, mid, t2, segments)?;
    let mut rows = Vec::with_capacity(1 + extra_rows.len());
    rows.push(arc_pts);
    for row in extra_rows {
        if row.len() >= 2 {
            rows.push((*row).to_vec());
        }
    }
    pack_rows(&rows)
}

/// Build a display-only dynamic fillet preview packet for two lines using `curve_fillet::fillet_lines`.
#[allow(clippy::too_many_arguments)]
pub fn fillet_lines_preview_packet(
    a0: [f64; 3],
    a1: [f64; 3],
    b0: [f64; 3],
    b1: [f64; 3],
    dynamic_enabled: bool,
    base_point: Option<[f64; 3]>,
    cursor: Option<[f64; 3]>,
    typed_radius: f64,
    trim: bool,
    segments: u32,
) -> Result<FilletPreviewPacket, i32> {
    if !finite3(a0) || !finite3(a1) || !finite3(b0) || !finite3(b1) {
        return Err(ERR_INPUT);
    }
    if segments == 0 || segments > MAX_ARC_SEGMENTS {
        return Err(ERR_INPUT);
    }
    let Some(radius) = resolve_dynamic_radius(dynamic_enabled, base_point, cursor, typed_radius)?
    else {
        return Ok(FilletPreviewPacket::empty());
    };
    let sol = curve_fillet::fillet_lines(a0, a1, b0, b1, radius).map_err(|(code, ..)| code)?;
    if trim {
        let trim_a = [sol.far_a, sol.t1];
        let trim_b = [sol.far_b, sol.t2];
        fillet_arc_preview_packet(true, sol.t1, sol.mid, sol.t2, &[&trim_a, &trim_b], segments)
    } else {
        fillet_arc_preview_packet(true, sol.t1, sol.mid, sol.t2, &[], segments)
    }
}

/// Build a display-only dynamic fillet preview packet for two primitives using `curve_fillet::fillet_primitives_ext`.
#[allow(clippy::too_many_arguments)]
pub fn fillet_primitives_preview_packet(
    pa: Primitive3,
    pb: Primitive3,
    dynamic_enabled: bool,
    base_point: Option<[f64; 3]>,
    cursor: Option<[f64; 3]>,
    typed_radius: f64,
    tol: f64,
    segments: u32,
) -> Result<FilletPreviewPacket, i32> {
    if segments == 0 || segments > MAX_ARC_SEGMENTS || !tol.is_finite() || tol < 0.0 {
        return Err(ERR_INPUT);
    }
    let Some(radius) = resolve_dynamic_radius(dynamic_enabled, base_point, cursor, typed_radius)?
    else {
        return Ok(FilletPreviewPacket::empty());
    };
    let sol = curve_fillet::fillet_primitives_ext(pa, pb, radius, tol, EXTEND_ARCS_ARC)?;
    fillet_arc_preview_packet(true, sol.ta3, sol.mid, sol.tb3, &[], segments)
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

fn write_packet_outputs(
    packet: &FilletPreviewPacket,
    positions_out: *mut f64,
    positions_capacity: usize,
    row_offsets_out: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut FilletPreviewMetadata,
) -> i32 {
    let meta = FilletPreviewMetadata {
        position_values: packet.positions.len(),
        row_count: packet.row_count(),
        row_offsets_len: packet.row_offsets.len(),
    };
    if positions_capacity < meta.position_values || row_offsets_capacity < meta.row_offsets_len {
        // SAFETY: caller validated `metadata` is non-null, aligned, writable, and disjoint.
        unsafe {
            ptr::write(metadata, meta);
        }
        return ERR_SIZE;
    }
    // SAFETY: caller validated output spans for full capacities and disjointness.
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

/// Resolve the dynamic fillet radius from `Dynamic=Yes/No`, optional base point + cursor, and typed radius.
///
/// # Safety
/// - `has_radius_out` and `radius_out` must point to writable, non-aliasing slots.
/// - When `has_base_point != 0`, `base_point` must point to 3 readable `f64` values.
/// - When `has_cursor != 0`, `cursor` must point to 3 readable `f64` values.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_fillet_dynamic_radius_v1(
    dynamic_enabled: u8,
    has_base_point: u8,
    base_point: *const f64,
    has_cursor: u8,
    cursor: *const f64,
    typed_radius: f64,
    has_radius_out: *mut u8,
    radius_out: *mut f64,
) -> i32 {
    let Some(has_out_range) = byte_range(has_radius_out.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(rad_out_range) = byte_range(radius_out.cast_const(), 1) else {
        return ERR_NULL;
    };
    let base_range = if has_base_point != 0 {
        let Some(r) = byte_range(base_point, 3) else {
            return ERR_NULL;
        };
        r
    } else {
        (0, 0)
    };
    let cur_range = if has_cursor != 0 {
        let Some(r) = byte_range(cursor, 3) else {
            return ERR_NULL;
        };
        r
    } else {
        (0, 0)
    };
    if ranges_overlap(has_out_range, rad_out_range)
        || ranges_overlap(has_out_range, base_range)
        || ranges_overlap(has_out_range, cur_range)
        || ranges_overlap(rad_out_range, base_range)
        || ranges_overlap(rad_out_range, cur_range)
    {
        return ERR_NULL;
    }

    let base = if has_base_point != 0 {
        let Some(s) = (unsafe { crate::checked_slice(base_point, 3) }) else {
            return ERR_NULL;
        };
        Some([
            *s.first().unwrap_or(&0.0),
            *s.get(1).unwrap_or(&0.0),
            *s.get(2).unwrap_or(&0.0),
        ])
    } else {
        None
    };
    let cur = if has_cursor != 0 {
        let Some(s) = (unsafe { crate::checked_slice(cursor, 3) }) else {
            return ERR_NULL;
        };
        Some([
            *s.first().unwrap_or(&0.0),
            *s.get(1).unwrap_or(&0.0),
            *s.get(2).unwrap_or(&0.0),
        ])
    } else {
        None
    };

    match resolve_dynamic_radius(dynamic_enabled != 0, base, cur, typed_radius) {
        Ok(Some(r)) => {
            unsafe {
                ptr::write(has_radius_out, 1);
                ptr::write(radius_out, r);
            }
            ERR_OK
        }
        Ok(None) => {
            unsafe {
                ptr::write(has_radius_out, 0);
                ptr::write(radius_out, 0.0);
            }
            ERR_OK
        }
        Err(code) => code,
    }
}

/// Sample a verified 3-point fillet arc and optional trimmed curve rows into caller-owned buffers.
///
/// Follows the two-pass `ERR_SIZE` (`-3`) size-query/fill protocol.
///
/// # Safety
/// - `arc_points` must point to 9 readable `f64` values `[t1, mid, t2]`.
/// - When `trim_coord_len > 0`, `trim_coords` must point to `trim_coord_len` readable `f64` values.
/// - When `trim_offsets_len > 0`, `trim_offsets` must point to `trim_offsets_len` readable `usize` values.
/// - Output buffers (`positions_out`, `row_offsets_out`, `metadata`) must be writable and pairwise disjoint from inputs and each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_fillet_arc_v1(
    dynamic_enabled: u8,
    arc_points: *const f64,
    trim_coords: *const f64,
    trim_coord_len: usize,
    trim_offsets: *const usize,
    trim_offsets_len: usize,
    segments: u32,
    positions_out: *mut f64,
    positions_capacity: usize,
    row_offsets_out: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut FilletPreviewMetadata,
) -> i32 {
    let Some(meta_range) = byte_range(metadata.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(arc_range) = byte_range(arc_points, 9) else {
        return ERR_NULL;
    };
    let Some(trim_coord_range) = byte_range(trim_coords, trim_coord_len) else {
        return ERR_NULL;
    };
    let Some(trim_off_range) = byte_range(trim_offsets, trim_offsets_len) else {
        return ERR_NULL;
    };
    let Some(pos_range) = byte_range(positions_out.cast_const(), positions_capacity) else {
        return ERR_NULL;
    };
    let Some(off_range) = byte_range(row_offsets_out.cast_const(), row_offsets_capacity) else {
        return ERR_NULL;
    };

    let out_ranges = [meta_range, pos_range, off_range];
    let in_ranges = [arc_range, trim_coord_range, trim_off_range];
    for (i, &out_i) in out_ranges.iter().enumerate() {
        for &out_j in &out_ranges[i + 1..] {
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

    if segments == 0 || segments > MAX_ARC_SEGMENTS || !trim_coord_len.is_multiple_of(3) {
        return ERR_INPUT;
    }

    let Some(arc_slice) = (unsafe { crate::checked_slice(arc_points, 9) }) else {
        return ERR_NULL;
    };
    let Some(t1) = arc_slice.get(0..3) else {
        return ERR_INPUT;
    };
    let Some(mid) = arc_slice.get(3..6) else {
        return ERR_INPUT;
    };
    let Some(t2) = arc_slice.get(6..9) else {
        return ERR_INPUT;
    };
    let (Some(&t1x), Some(&t1y), Some(&t1z)) = (t1.first(), t1.get(1), t1.get(2)) else {
        return ERR_INPUT;
    };
    let (Some(&mx), Some(&my), Some(&mz)) = (mid.first(), mid.get(1), mid.get(2)) else {
        return ERR_INPUT;
    };
    let (Some(&t2x), Some(&t2y), Some(&t2z)) = (t2.first(), t2.get(1), t2.get(2)) else {
        return ERR_INPUT;
    };

    let mut trim_rows_owned: Vec<Vec<[f64; 3]>> = Vec::new();
    if trim_offsets_len > 0 {
        if trim_offsets_len == 1 || trim_offsets_len - 1 > MAX_TRIM_ROWS {
            return ERR_INPUT;
        }
        let Some(coord_slice) = (unsafe { crate::checked_slice(trim_coords, trim_coord_len) })
        else {
            return ERR_NULL;
        };
        let Some(off_slice) = (unsafe { crate::checked_slice(trim_offsets, trim_offsets_len) })
        else {
            return ERR_NULL;
        };
        let point_total = trim_coord_len / 3;
        if off_slice.first().copied() != Some(0) || off_slice.last().copied() != Some(point_total) {
            return ERR_INPUT;
        }
        for win in off_slice.windows(2) {
            let (Some(&a), Some(&b)) = (win.first(), win.get(1)) else {
                return ERR_INPUT;
            };
            if a > b || b > point_total {
                return ERR_INPUT;
            }
            let Some(cs) = a.checked_mul(3) else {
                return ERR_INPUT;
            };
            let Some(ce) = b.checked_mul(3) else {
                return ERR_INPUT;
            };
            let Some(sub) = coord_slice.get(cs..ce) else {
                return ERR_INPUT;
            };
            let mut row = Vec::with_capacity(b - a);
            for c in sub.chunks_exact(3) {
                let (Some(&x), Some(&y), Some(&z)) = (c.first(), c.get(1), c.get(2)) else {
                    return ERR_INPUT;
                };
                row.push([x, y, z]);
            }
            trim_rows_owned.push(row);
        }
    } else if trim_coord_len > 0 {
        return ERR_INPUT;
    }

    let extra_refs: Vec<&[[f64; 3]]> = trim_rows_owned.iter().map(Vec::as_slice).collect();
    let packet = match fillet_arc_preview_packet(
        dynamic_enabled != 0,
        [t1x, t1y, t1z],
        [mx, my, mz],
        [t2x, t2y, t2z],
        &extra_refs,
        segments,
    ) {
        Ok(p) => p,
        Err(code) => return code,
    };

    write_packet_outputs(
        &packet,
        positions_out,
        positions_capacity,
        row_offsets_out,
        row_offsets_capacity,
        metadata,
    )
}

/// Compute and sample a dynamic line/line fillet preview directly in Rust via the two-pass C ABI.
///
/// # Safety
/// - `line_a` and `line_b` must each point to 6 readable `f64` values `[p0.xyz, p1.xyz]`.
/// - When `has_base_point != 0`, `base_point` must point to 3 readable `f64` values.
/// - When `has_cursor != 0`, `cursor` must point to 3 readable `f64` values.
/// - Output buffers (`positions_out`, `row_offsets_out`, `metadata`) must be writable and pairwise disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_fillet_lines_v1(
    line_a: *const f64,
    line_b: *const f64,
    dynamic_enabled: u8,
    has_base_point: u8,
    base_point: *const f64,
    has_cursor: u8,
    cursor: *const f64,
    typed_radius: f64,
    trim: u8,
    segments: u32,
    positions_out: *mut f64,
    positions_capacity: usize,
    row_offsets_out: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut FilletPreviewMetadata,
) -> i32 {
    let Some(meta_range) = byte_range(metadata.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(a_range) = byte_range(line_a, 6) else {
        return ERR_NULL;
    };
    let Some(b_range) = byte_range(line_b, 6) else {
        return ERR_NULL;
    };
    let base_range = if has_base_point != 0 {
        let Some(r) = byte_range(base_point, 3) else {
            return ERR_NULL;
        };
        r
    } else {
        (0, 0)
    };
    let cur_range = if has_cursor != 0 {
        let Some(r) = byte_range(cursor, 3) else {
            return ERR_NULL;
        };
        r
    } else {
        (0, 0)
    };
    let Some(pos_range) = byte_range(positions_out.cast_const(), positions_capacity) else {
        return ERR_NULL;
    };
    let Some(off_range) = byte_range(row_offsets_out.cast_const(), row_offsets_capacity) else {
        return ERR_NULL;
    };

    let out_ranges = [meta_range, pos_range, off_range];
    let in_ranges = [a_range, b_range, base_range, cur_range];
    for (i, &out_i) in out_ranges.iter().enumerate() {
        for &out_j in &out_ranges[i + 1..] {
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

    let Some(a_slice) = (unsafe { crate::checked_slice(line_a, 6) }) else {
        return ERR_NULL;
    };
    let Some(b_slice) = (unsafe { crate::checked_slice(line_b, 6) }) else {
        return ERR_NULL;
    };
    let (Some(&ax0), Some(&ay0), Some(&az0)) = (a_slice.first(), a_slice.get(1), a_slice.get(2))
    else {
        return ERR_INPUT;
    };
    let (Some(&ax1), Some(&ay1), Some(&az1)) = (a_slice.get(3), a_slice.get(4), a_slice.get(5))
    else {
        return ERR_INPUT;
    };
    let (Some(&bx0), Some(&by0), Some(&bz0)) = (b_slice.first(), b_slice.get(1), b_slice.get(2))
    else {
        return ERR_INPUT;
    };
    let (Some(&bx1), Some(&by1), Some(&bz1)) = (b_slice.get(3), b_slice.get(4), b_slice.get(5))
    else {
        return ERR_INPUT;
    };

    let base = if has_base_point != 0 {
        let Some(s) = (unsafe { crate::checked_slice(base_point, 3) }) else {
            return ERR_NULL;
        };
        let (Some(&x), Some(&y), Some(&z)) = (s.first(), s.get(1), s.get(2)) else {
            return ERR_INPUT;
        };
        Some([x, y, z])
    } else {
        None
    };
    let cur = if has_cursor != 0 {
        let Some(s) = (unsafe { crate::checked_slice(cursor, 3) }) else {
            return ERR_NULL;
        };
        let (Some(&x), Some(&y), Some(&z)) = (s.first(), s.get(1), s.get(2)) else {
            return ERR_INPUT;
        };
        Some([x, y, z])
    } else {
        None
    };

    let packet = match fillet_lines_preview_packet(
        [ax0, ay0, az0],
        [ax1, ay1, az1],
        [bx0, by0, bz0],
        [bx1, by1, bz1],
        dynamic_enabled != 0,
        base,
        cur,
        typed_radius,
        trim != 0,
        segments,
    ) {
        Ok(p) => p,
        Err(code) => return code,
    };

    write_packet_outputs(
        &packet,
        positions_out,
        positions_capacity,
        row_offsets_out,
        row_offsets_capacity,
        metadata,
    )
}
