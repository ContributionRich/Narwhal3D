//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only ExtrudeSrf edge-and-corner preview computation.
//!
//! Produces viewport polyline rows (lower/upper surface edges and straight
//! corner connectors) from explicit host-sampled exact-edge polylines, exact
//! corner vertices, resolved direction, origin, cursor, and BothSides flag.
//! Output is strictly display-only and never represents authoritative document
//! or manufacturing geometry.

use std::mem::{align_of, size_of};
use std::ptr;

/// Maximum number of input edge polylines accepted in one preview packet.
pub const MAX_INPUT_EDGES: usize = 100_000;
/// Maximum total number of 3D points across all input edges.
pub const MAX_INPUT_EDGE_POINTS: usize = 1_000_000;
/// Maximum number of input corner vertices accepted in one preview packet.
pub const MAX_INPUT_CORNERS: usize = 100_000;
/// Maximum number of output polyline rows (`2 * edges + corners`).
pub const MAX_OUTPUT_ROWS: usize = 2 * MAX_INPUT_EDGES + MAX_INPUT_CORNERS;
/// Maximum number of output `f64` coordinates (`(2 * edge_points + 2 * corners) * 3`).
pub const MAX_OUTPUT_VALUES: usize = (2 * MAX_INPUT_EDGE_POINTS + 2 * MAX_INPUT_CORNERS) * 3;
/// Bit flag enabling symmetric `-dist..+dist` BothSides extrusion preview.
pub const FLAG_BOTH_SIDES: u32 = 1 << 0;

const ZERO_DISTANCE_TOL: f64 = 1e-12;
const PARAMS_LEN: usize = 9;

/// 3D world-space coordinate in document length units.
pub type Point = [f64; 3];

/// Metadata published by `narwhal_pure_core_preview_extrudesrf_v1` on success
/// (`0`) or capacity query (`-3`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtrudeSrfPacketMetadata {
    /// Total number of `f64` coordinate values (`3 * total_output_points`).
    pub values: usize,
    /// Number of output polyline rows.
    pub rows: usize,
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn shift_point(p: Point, direction: Point, t: f64) -> Point {
    [
        p[0] + direction[0] * t,
        p[1] + direction[1] * t,
        p[2] + direction[2] * t,
    ]
}

fn is_finite_point(p: Point) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn slice_to_point(chunk: &[f64]) -> Result<Point, i32> {
    let [x, y, z]: [f64; 3] = chunk.try_into().map_err(|_| -2)?;
    Ok([x, y, z])
}

/// Compute ExtrudeSrf preview polyline rows from flat edge/corner buffers.
///
/// Layout of `params`:
/// `[dir_x, dir_y, dir_z, orig_x, orig_y, orig_z, cur_x, cur_y, cur_z]`.
///
/// Layout of `edge_offsets`:
/// - Empty (`&[]`): zero edges (`edge_coords` must also be empty).
/// - Non-empty: prefix-sum point offsets of length `edge_count + 1`, starting
///   at `0`, strictly increasing by at least `2` per edge, ending at
///   `edge_coords.len() / 3`.
///
/// Returns `Err(-2)` on unknown flags, malformed shapes, nonfinite inputs or
/// outputs, or exceeded resource bounds.
pub fn compute_extrudesrf_packet(
    edge_coords: &[f64],
    edge_offsets: &[usize],
    corner_coords: &[f64],
    params: &[f64],
    flags: u32,
) -> Result<Vec<Vec<Point>>, i32> {
    if (flags & !FLAG_BOTH_SIDES) != 0 {
        return Err(-2);
    }
    if params.len() != PARAMS_LEN || !params.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }
    let mut param_chunks = params.chunks_exact(3);
    let direction = slice_to_point(param_chunks.next().ok_or(-2)?)?;
    let origin = slice_to_point(param_chunks.next().ok_or(-2)?)?;
    let cursor = slice_to_point(param_chunks.next().ok_or(-2)?)?;

    let (edge_count, total_edge_points) = if edge_offsets.is_empty() {
        if !edge_coords.is_empty() {
            return Err(-2);
        }
        (0usize, 0usize)
    } else {
        let count = edge_offsets.len() - 1;
        if count > MAX_INPUT_EDGES {
            return Err(-2);
        }
        if edge_offsets.first().copied() != Some(0) {
            return Err(-2);
        }
        for pair in edge_offsets.windows(2) {
            let start = pair.first().copied().ok_or(-2)?;
            let end = pair.get(1).copied().ok_or(-2)?;
            let seg_len = end.checked_sub(start).ok_or(-2)?;
            if seg_len < 2 {
                return Err(-2);
            }
        }
        let total_pts = edge_offsets.last().copied().ok_or(-2)?;
        if total_pts > MAX_INPUT_EDGE_POINTS {
            return Err(-2);
        }
        let expected_coords = total_pts.checked_mul(3).ok_or(-2)?;
        if edge_coords.len() != expected_coords {
            return Err(-2);
        }
        (count, total_pts)
    };

    if !corner_coords.len().is_multiple_of(3) {
        return Err(-2);
    }
    let corner_count = corner_coords.len() / 3;
    if corner_count > MAX_INPUT_CORNERS {
        return Err(-2);
    }

    if !edge_coords.iter().all(|v| v.is_finite()) || !corner_coords.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }

    let dist = dot(sub(cursor, origin), direction);
    if !dist.is_finite() {
        return Err(-2);
    }

    let mut edges: Vec<Vec<Point>> = Vec::with_capacity(edge_count);
    for pair in edge_offsets.windows(2) {
        let start_pt = pair.first().copied().ok_or(-2)?;
        let end_pt = pair.get(1).copied().ok_or(-2)?;
        let start_idx = start_pt.checked_mul(3).ok_or(-2)?;
        let end_idx = end_pt.checked_mul(3).ok_or(-2)?;
        let slice = edge_coords.get(start_idx..end_idx).ok_or(-2)?;
        let mut poly = Vec::with_capacity(end_pt - start_pt);
        for chunk in slice.chunks_exact(3) {
            poly.push(slice_to_point(chunk)?);
        }
        edges.push(poly);
    }

    if dist.abs() < ZERO_DISTANCE_TOL {
        return Ok(edges);
    }

    let both_sides = (flags & FLAG_BOTH_SIDES) != 0;
    let lo = if both_sides { -dist } else { 0.0 };

    let out_rows = edge_count
        .checked_mul(2)
        .and_then(|n| n.checked_add(corner_count))
        .ok_or(-2)?;
    let out_points = total_edge_points
        .checked_mul(2)
        .and_then(|n| corner_count.checked_mul(2).and_then(|c| n.checked_add(c)))
        .ok_or(-2)?;
    let out_values = out_points.checked_mul(3).ok_or(-2)?;
    if out_rows > MAX_OUTPUT_ROWS || out_values > MAX_OUTPUT_VALUES {
        return Err(-2);
    }

    let mut rows: Vec<Vec<Point>> = Vec::with_capacity(out_rows);
    if both_sides {
        for edge in &edges {
            rows.push(
                edge.iter()
                    .map(|&p| shift_point(p, direction, lo))
                    .collect(),
            );
        }
    } else {
        for edge in &edges {
            rows.push(edge.clone());
        }
    }

    for edge in &edges {
        rows.push(
            edge.iter()
                .map(|&p| shift_point(p, direction, dist))
                .collect(),
        );
    }

    for chunk in corner_coords.chunks_exact(3) {
        let corner = slice_to_point(chunk)?;
        rows.push(vec![
            shift_point(corner, direction, lo),
            shift_point(corner, direction, dist),
        ]);
    }

    if rows.iter().flatten().any(|&p| !is_finite_point(p)) {
        return Err(-2);
    }

    Ok(rows)
}

/// High-level Rust helper computing ExtrudeSrf preview rows from structured slices.
pub fn compute_extrudesrf_preview(
    edges: &[Vec<Point>],
    corners: &[Point],
    direction: Point,
    origin: Point,
    cursor: Point,
    both_sides: bool,
) -> Result<Vec<Vec<Point>>, i32> {
    if edges.len() > MAX_INPUT_EDGES || corners.len() > MAX_INPUT_CORNERS {
        return Err(-2);
    }
    let mut edge_offsets = Vec::with_capacity(edges.len() + 1);
    let mut edge_coords = Vec::new();
    if !edges.is_empty() {
        edge_offsets.push(0usize);
        let mut total_pts = 0usize;
        for edge in edges {
            if edge.len() < 2 {
                return Err(-2);
            }
            total_pts = total_pts.checked_add(edge.len()).ok_or(-2)?;
            if total_pts > MAX_INPUT_EDGE_POINTS {
                return Err(-2);
            }
            edge_offsets.push(total_pts);
            for p in edge {
                edge_coords.extend_from_slice(p);
            }
        }
    }
    let mut corner_coords = Vec::with_capacity(corners.len().checked_mul(3).ok_or(-2)?);
    for c in corners {
        corner_coords.extend_from_slice(c);
    }
    let params = [
        direction[0],
        direction[1],
        direction[2],
        origin[0],
        origin[1],
        origin[2],
        cursor[0],
        cursor[1],
        cursor[2],
    ];
    let flags = if both_sides { FLAG_BOTH_SIDES } else { 0 };
    compute_extrudesrf_packet(&edge_coords, &edge_offsets, &corner_coords, &params, flags)
}

fn byte_range<T>(ptr: *const T, len: usize) -> Result<Option<(usize, usize)>, i32> {
    if len == 0 {
        return Ok(None);
    }
    if !crate::raw_span_is_valid(ptr, len) {
        return Err(-1);
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>()).ok_or(-1)?;
    let end = start.checked_add(bytes).ok_or(-1)?;
    Ok(Some((start, end)))
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Caller-buffer C ABI for ExtrudeSrf edge-and-corner preview computation.
///
/// Two-pass size-query/write contract:
/// - Returns `-1` on null/misaligned/overflowing/overlapping pointers (zero writes).
/// - Returns `-2` on unknown flags, malformed inputs, nonfinite input/output, or
///   resource-limit violations (zero writes).
/// - Returns `-3` when `out_coords_cap < meta.values` or
///   `out_row_offsets_cap < needed_offsets` (`0` if `rows == 0`, else `rows + 1`);
///   publishes `*metadata = meta` without touching output buffers.
/// - Returns `0` on success, writing flat `f64` coordinates into `out_coords`,
///   point-index prefix sums into `out_row_offsets`, and `*metadata = meta`.
///
/// # Safety
/// Every non-empty input span must reference initialized readable memory, every
/// non-empty output span must reference writable memory, and `metadata` must
/// reference writable memory for one `ExtrudeSrfPacketMetadata`. No writable
/// buffer may overlap any input buffer or another writable buffer.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_preview_extrudesrf_v1(
    edge_coords: *const f64,
    edge_coords_len: usize,
    edge_offsets: *const usize,
    edge_offsets_len: usize,
    corner_coords: *const f64,
    corner_coords_len: usize,
    params: *const f64,
    params_len: usize,
    flags: u32,
    out_coords: *mut f64,
    out_coords_cap: usize,
    out_row_offsets: *mut usize,
    out_row_offsets_cap: usize,
    metadata: *mut ExtrudeSrfPacketMetadata,
) -> i32 {
    let Some(meta_range) = (match byte_range(metadata.cast_const(), 1) {
        Ok(r) => r,
        Err(e) => return e,
    }) else {
        return -1;
    };
    if params.is_null() || !(params as usize).is_multiple_of(align_of::<f64>()) {
        return -1;
    }
    if (edge_coords_len != 0
        && (edge_coords.is_null() || !(edge_coords as usize).is_multiple_of(align_of::<f64>())))
        || (edge_offsets_len != 0
            && (edge_offsets.is_null()
                || !(edge_offsets as usize).is_multiple_of(align_of::<usize>())))
        || (corner_coords_len != 0
            && (corner_coords.is_null()
                || !(corner_coords as usize).is_multiple_of(align_of::<f64>())))
        || (out_coords_cap != 0
            && (out_coords.is_null() || !(out_coords as usize).is_multiple_of(align_of::<f64>())))
        || (out_row_offsets_cap != 0
            && (out_row_offsets.is_null()
                || !(out_row_offsets as usize).is_multiple_of(align_of::<usize>())))
    {
        return -1;
    }

    if out_coords_cap > MAX_OUTPUT_VALUES || out_row_offsets_cap > MAX_OUTPUT_ROWS + 1 {
        return -2;
    }
    if params_len != PARAMS_LEN
        || edge_coords_len > MAX_INPUT_EDGE_POINTS * 3
        || edge_offsets_len > MAX_INPUT_EDGES + 1
        || corner_coords_len > MAX_INPUT_CORNERS * 3
    {
        return -2;
    }

    let Some(params_range) = (match byte_range(params, params_len) {
        Ok(r) => r,
        Err(e) => return e,
    }) else {
        return -1;
    };
    let edge_coords_range = match byte_range(edge_coords, edge_coords_len) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let edge_offsets_range = match byte_range(edge_offsets, edge_offsets_len) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let corner_coords_range = match byte_range(corner_coords, corner_coords_len) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let out_coords_range = match byte_range(out_coords.cast_const(), out_coords_cap) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let out_offsets_range = match byte_range(out_row_offsets.cast_const(), out_row_offsets_cap) {
        Ok(r) => r,
        Err(e) => return e,
    };

    let read_ranges = [
        Some(params_range),
        edge_coords_range,
        edge_offsets_range,
        corner_coords_range,
    ];
    let write_ranges = [Some(meta_range), out_coords_range, out_offsets_range];

    for (wi, w_opt) in write_ranges.iter().enumerate() {
        let Some(w) = *w_opt else {
            continue;
        };
        for r_opt in &read_ranges {
            if let Some(r) = *r_opt {
                if overlaps(w, r) {
                    return -1;
                }
            }
        }
        for other_opt in write_ranges.iter().skip(wi + 1) {
            if let Some(other) = *other_opt {
                if overlaps(w, other) {
                    return -1;
                }
            }
        }
    }

    let Some(params_slice) = (unsafe { crate::checked_slice(params, params_len) }) else {
        return -1;
    };
    let Some(edge_coords_slice) = (unsafe { crate::checked_slice(edge_coords, edge_coords_len) })
    else {
        return -1;
    };
    let Some(edge_offsets_slice) =
        (unsafe { crate::checked_slice(edge_offsets, edge_offsets_len) })
    else {
        return -1;
    };
    let Some(corner_coords_slice) =
        (unsafe { crate::checked_slice(corner_coords, corner_coords_len) })
    else {
        return -1;
    };

    let rows = match compute_extrudesrf_packet(
        edge_coords_slice,
        edge_offsets_slice,
        corner_coords_slice,
        params_slice,
        flags,
    ) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let mut total_points = 0usize;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return -2;
        };
        total_points = next;
    }
    let Some(total_values) = total_points.checked_mul(3) else {
        return -2;
    };
    let meta = ExtrudeSrfPacketMetadata {
        values: total_values,
        rows: rows.len(),
    };
    let needed_offsets = if meta.rows == 0 {
        0usize
    } else {
        let Some(n) = meta.rows.checked_add(1) else {
            return -2;
        };
        n
    };

    if out_coords_cap < meta.values || out_row_offsets_cap < needed_offsets {
        unsafe {
            ptr::write(metadata, meta);
        }
        return -3;
    }

    if meta.values != 0 {
        let mut idx = 0usize;
        for row in &rows {
            for p in row {
                // SAFETY: `out_coords` was validated with `raw_span_is_valid` for
                // `out_coords_cap >= meta.values`, is disjoint from all other buffers,
                // and `idx + 3 <= meta.values`. Raw writes avoid forming `&mut [f64]`
                // over uninitialized (`MaybeUninit`) caller storage.
                unsafe {
                    ptr::copy_nonoverlapping(p.as_ptr(), out_coords.add(idx), 3);
                }
                idx += 3;
            }
        }
    }
    if needed_offsets != 0 {
        // SAFETY: `out_row_offsets` was validated with `raw_span_is_valid` for
        // `out_row_offsets_cap >= needed_offsets`, is disjoint from all other buffers,
        // and `ptr::write` avoids forming `&mut [usize]` over uninitialized storage.
        unsafe {
            ptr::write(out_row_offsets, 0);
        }
        let mut acc = 0usize;
        for (i, row) in rows.iter().enumerate() {
            acc += row.len();
            unsafe {
                ptr::write(out_row_offsets.add(i + 1), acc);
            }
        }
    }

    unsafe {
        ptr::write(metadata, meta);
    }
    0
}
