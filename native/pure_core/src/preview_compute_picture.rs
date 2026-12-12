//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only Picture defining-corner preview packet.
//!
//! Computes the 5-point closed world-space defining rectangle from typed picked
//! corners, live cursor, and an explicit construction-plane frame. Never produces
//! authoritative document curves, faces, recipes, or aspect-fitted image geometry.

use std::mem::{align_of, size_of};

use crate::preview_primitives;

const ERR_POINTER_OR_LAYOUT: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_CAPACITY: i32 = -3;

/// Maximum picked corner points accepted in a single preview packet request.
pub const MAX_INPUT_POINTS: usize = 1024;
/// Maximum output buffer capacity accepted to bound caller-supplied spans.
pub const MAX_OUTPUT_CAPACITY: usize = 1_048_576;
/// Minimum squared axis length for a non-degenerate frame axis.
const MIN_AXIS_NORM_SQ: f64 = 1e-24;

/// A 3D point or vector in binary64 world document units.
pub type Point3 = [f64; 3];

/// Explicit construction-plane frame `(origin, xaxis, yaxis, zaxis)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub origin: Point3,
    pub xaxis: Point3,
    pub yaxis: Point3,
    pub zaxis: Point3,
}

/// Owned display-only preview packet with flat XYZ coordinates and CSR row offsets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PicturePacket {
    /// Flat `[x0, y0, z0, x1, y1, z1, ...]` coordinates in world document units.
    pub positions: Vec<f64>,
    /// Monotonic point-index row offsets (`len == rows + 1` when `rows > 0`, empty when `rows == 0`).
    pub row_offsets: Vec<usize>,
    /// Number of polyline rows.
    pub rows: usize,
}

/// C ABI metadata for the flat-positions + CSR row-offsets preview packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PacketMetadata {
    /// Total number of `f64` coordinate values (`3 * total_points`).
    pub values: usize,
    /// Number of polyline rows. When `rows == 0`, `values == 0` and no offsets are needed.
    /// When `rows > 0`, `row_offsets` requires `rows + 1` entries.
    pub rows: usize,
}

#[inline]
fn sub3(a: Point3, b: Point3) -> Point3 {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    [ax - bx, ay - by, az - bz]
}

#[inline]
fn dot3(a: Point3, b: Point3) -> f64 {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    ax * bx + ay * by + az * bz
}

#[inline]
fn to_world(frame: Frame, local: Point3) -> Point3 {
    let [ox, oy, oz] = frame.origin;
    let [xx, xy, xz] = frame.xaxis;
    let [yx, yy, yz] = frame.yaxis;
    let [zx, zy, zz] = frame.zaxis;
    let [u, v, w] = local;
    [
        ox + xx * u + yx * v + zx * w,
        oy + xy * u + yy * v + zy * w,
        oz + xz * u + yz * v + zz * w,
    ]
}

#[inline]
fn all_finite3(p: Point3) -> bool {
    let [x, y, z] = p;
    x.is_finite() && y.is_finite() && z.is_finite()
}

fn validate_frame(frame: Frame) -> Result<(), i32> {
    if !all_finite3(frame.origin)
        || !all_finite3(frame.xaxis)
        || !all_finite3(frame.yaxis)
        || !all_finite3(frame.zaxis)
    {
        return Err(ERR_INPUT);
    }
    let xx = dot3(frame.xaxis, frame.xaxis);
    let yy = dot3(frame.yaxis, frame.yaxis);
    let zz = dot3(frame.zaxis, frame.zaxis);
    if !xx.is_finite()
        || !yy.is_finite()
        || !zz.is_finite()
        || xx <= MIN_AXIS_NORM_SQ
        || yy <= MIN_AXIS_NORM_SQ
        || zz <= MIN_AXIS_NORM_SQ
    {
        return Err(ERR_INPUT);
    }
    Ok(())
}

/// Compute the Picture defining-corner preview packet in world document units.
///
/// - When `points` is empty (e.g. filename step before first corner pick), returns an empty
///   packet (`rows == 0`, `positions.is_empty()`, `row_offsets.is_empty()`).
/// - When `points.len() == 1`, the defining rectangle spans from `points[0]` to `cursor`.
/// - When `points.len() >= 2`, the fixed second corner `points[1]` overrides `cursor`.
/// - Reuses `preview_primitives::sample(6, ...)` with the elevation (`w`) of the first corner,
///   matching the `native_preview.rectangle` elevation contract.
pub fn compute_picture_packet(
    frame: Frame,
    points: &[Point3],
    cursor: Point3,
) -> Result<PicturePacket, i32> {
    validate_frame(frame)?;
    if !all_finite3(cursor) {
        return Err(ERR_INPUT);
    }
    if points.len() > MAX_INPUT_POINTS {
        return Err(ERR_INPUT);
    }
    for &p in points {
        if !all_finite3(p) {
            return Err(ERR_INPUT);
        }
    }

    let Some(&first) = points.first() else {
        return Ok(PicturePacket::default());
    };
    let opposite = points.get(1).copied().unwrap_or(cursor);

    let d_first = sub3(first, frame.origin);
    let u1 = dot3(d_first, frame.xaxis);
    let v1 = dot3(d_first, frame.yaxis);
    let w1 = dot3(d_first, frame.zaxis);

    let d_opp = sub3(opposite, frame.origin);
    let u2 = dot3(d_opp, frame.xaxis);
    let v2 = dot3(d_opp, frame.yaxis);

    // Reuse preview_primitives op6; op6 draws at the second point's z-slot, so pass w1 there
    // to lock the defining rectangle to the first corner's elevation.
    let local_rows = preview_primitives::sample(6, &[u1, v1, w1, u2, v2, w1], 0, 0)?;
    let Some(local_corners) = local_rows.first() else {
        return Err(ERR_INPUT);
    };
    if local_corners.len() != 5 {
        return Err(ERR_INPUT);
    }

    let mut positions = Vec::with_capacity(15);
    for &local in local_corners {
        let world = to_world(frame, local);
        if !all_finite3(world) {
            return Err(ERR_INPUT);
        }
        positions.extend_from_slice(&world);
    }

    Ok(PicturePacket {
        positions,
        row_offsets: vec![0, local_corners.len()],
        rows: 1,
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

#[inline]
fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

#[inline]
fn overlaps_opt(a: (usize, usize), b: Option<(usize, usize)>) -> bool {
    match b {
        Some(br) => overlaps(a, br),
        None => false,
    }
}

fn parse_frame(slice: &[f64]) -> Option<Frame> {
    let arr: &[f64; 12] = slice.try_into().ok()?;
    Some(Frame {
        origin: [arr[0], arr[1], arr[2]],
        xaxis: [arr[3], arr[4], arr[5]],
        yaxis: [arr[6], arr[7], arr[8]],
        zaxis: [arr[9], arr[10], arr[11]],
    })
}

fn parse_point3(slice: &[f64]) -> Option<Point3> {
    let arr: &[f64; 3] = slice.try_into().ok()?;
    Some(*arr)
}

/// Bounded two-pass size-query / write C ABI for the Picture defining-corner preview packet.
///
/// Transactional guarantees:
/// - Returns `-1` on null, misaligned, overflowing, or overlapping pointers/spans without writing
///   to `positions`, `row_offsets`, or `metadata`.
/// - Returns `-2` on malformed lengths, non-finite inputs/outputs, degenerate frame axes, or
///   resource-excessive bounds without writing to `positions`, `row_offsets`, or `metadata`.
/// - Returns `-3` when `positions_capacity < meta.values` or
///   `row_offsets_capacity < required_offsets`: writes exact required sizes to `*metadata` and
///   writes nothing to `positions` or `row_offsets`.
/// - Returns `0` on success, writing `positions`, `row_offsets`, and `*metadata`.
///
/// # Safety
/// All non-empty caller-owned spans must reference valid, live readable/writable memory for
/// the duration of the call, and writable buffers must not alias each other or any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_preview_picture_v1(
    frame: *const f64,
    frame_len: usize,
    points: *const f64,
    point_count: usize,
    cursor: *const f64,
    cursor_len: usize,
    positions: *mut f64,
    positions_capacity: usize,
    row_offsets: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut PacketMetadata,
) -> i32 {
    let Some(mr) = checked_range(metadata, 1) else {
        return ERR_POINTER_OR_LAYOUT;
    };
    let Some(fr) = checked_range(frame, frame_len) else {
        return ERR_POINTER_OR_LAYOUT;
    };
    let Some(cr) = checked_range(cursor, cursor_len) else {
        return ERR_POINTER_OR_LAYOUT;
    };
    if overlaps(mr, fr) || overlaps(mr, cr) {
        return ERR_POINTER_OR_LAYOUT;
    }

    if point_count > 0 && points.is_null() {
        return ERR_POINTER_OR_LAYOUT;
    }
    if point_count > MAX_INPUT_POINTS {
        return ERR_INPUT;
    }
    let Some(points_len) = point_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let pr = if points_len > 0 {
        let Some(r) = checked_range(points, points_len) else {
            return ERR_POINTER_OR_LAYOUT;
        };
        if overlaps(mr, r) {
            return ERR_POINTER_OR_LAYOUT;
        }
        Some(r)
    } else {
        None
    };

    if positions_capacity > 0 && positions.is_null() {
        return ERR_POINTER_OR_LAYOUT;
    }
    if positions_capacity > MAX_OUTPUT_CAPACITY {
        return ERR_INPUT;
    }
    let pos_r = if positions_capacity > 0 {
        let Some(r) = checked_range(positions.cast_const(), positions_capacity) else {
            return ERR_POINTER_OR_LAYOUT;
        };
        if overlaps(r, mr) || overlaps(r, fr) || overlaps(r, cr) || overlaps_opt(r, pr) {
            return ERR_POINTER_OR_LAYOUT;
        }
        Some(r)
    } else {
        None
    };

    if row_offsets_capacity > 0 && row_offsets.is_null() {
        return ERR_POINTER_OR_LAYOUT;
    }
    if row_offsets_capacity > MAX_OUTPUT_CAPACITY {
        return ERR_INPUT;
    }
    let off_r = if row_offsets_capacity > 0 {
        let Some(r) = checked_range(row_offsets.cast_const(), row_offsets_capacity) else {
            return ERR_POINTER_OR_LAYOUT;
        };
        if overlaps(r, mr)
            || overlaps(r, fr)
            || overlaps(r, cr)
            || overlaps_opt(r, pr)
            || overlaps_opt(r, pos_r)
        {
            return ERR_POINTER_OR_LAYOUT;
        }
        Some(r)
    } else {
        None
    };
    let _ = off_r;

    if frame_len != 12 || cursor_len != 3 {
        return ERR_INPUT;
    }

    let frame_slice = unsafe { std::slice::from_raw_parts(frame, frame_len) };
    let cursor_slice = unsafe { std::slice::from_raw_parts(cursor, cursor_len) };
    let points_slice = if points_len > 0 {
        unsafe { std::slice::from_raw_parts(points, points_len) }
    } else {
        &[]
    };

    let Some(parsed_frame) = parse_frame(frame_slice) else {
        return ERR_INPUT;
    };
    let Some(parsed_cursor) = parse_point3(cursor_slice) else {
        return ERR_INPUT;
    };

    let mut parsed_points = Vec::with_capacity(point_count);
    for chunk in points_slice.chunks_exact(3) {
        let Some(pt) = parse_point3(chunk) else {
            return ERR_INPUT;
        };
        parsed_points.push(pt);
    }

    let packet = match compute_picture_packet(parsed_frame, &parsed_points, parsed_cursor) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let meta = PacketMetadata {
        values: packet.positions.len(),
        rows: packet.rows,
    };
    let required_offsets = if meta.rows == 0 {
        0
    } else {
        let Some(n) = meta.rows.checked_add(1) else {
            return ERR_INPUT;
        };
        n
    };

    if positions_capacity < meta.values || row_offsets_capacity < required_offsets {
        unsafe {
            *metadata = meta;
        }
        return ERR_CAPACITY;
    }

    if meta.values > 0 {
        let pos_out = unsafe { std::slice::from_raw_parts_mut(positions, meta.values) };
        pos_out.copy_from_slice(&packet.positions);
    }
    if required_offsets > 0 {
        let off_out = unsafe { std::slice::from_raw_parts_mut(row_offsets, required_offsets) };
        off_out.copy_from_slice(&packet.row_offsets);
    }
    unsafe {
        *metadata = meta;
    }
    0
}
