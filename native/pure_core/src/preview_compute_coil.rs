//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only complete preview computation for Helix and Spiral commands.
//! Computes axis frame, pitch/turns, locked/diameter radii, and both display
//! rows (axis guide + analytic coil polyline) in Rust, reusing the existing
//! `narwhal_pure_core_coil_preview` sampler for all admitted sizes.
//!
//! Authority: DISPLAY ONLY. Returned rows are viewport guides/samples, never
//! authoritative curves, faces, or manufacturing recipes.

use std::f64::consts::TAU;
use std::mem::size_of;
use std::ptr;

pub const ERR_POINTER: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_SIZE: i32 = -3;

pub const AXIS_KIND_LIVE_CURSOR: u32 = 0;
pub const AXIS_KIND_VERTICAL: u32 = 1;
pub const AXIS_KIND_POINT: u32 = 2;

pub const COIL_MODE_TURNS: u32 = 0;
pub const COIL_MODE_PITCH: u32 = 1;

pub const SIZE_MODE_RADIUS: u32 = 0;
pub const SIZE_MODE_DIAMETER: u32 = 1;

pub const FLAG_SPIRAL: u32 = 1 << 0;
pub const FLAG_REVERSE_TWIST: u32 = 1 << 1;
pub const FLAG_FLAT: u32 = 1 << 2;
pub const FLAG_HAS_LOCKED_RADIUS: u32 = 1 << 3;
pub const FLAG_HAS_ARG2_SCALAR: u32 = 1 << 4;
pub const FLAG_HAS_ARG3_SCALAR: u32 = 1 << 5;
const ALL_FLAGS: u32 = FLAG_SPIRAL
    | FLAG_REVERSE_TWIST
    | FLAG_FLAT
    | FLAG_HAS_LOCKED_RADIUS
    | FLAG_HAS_ARG2_SCALAR
    | FLAG_HAS_ARG3_SCALAR;

pub const MIN_SEGMENTS: usize = 16;
pub const MAX_SEGMENTS: usize = 2048;
pub const MAX_PREVIEW_ROWS: usize = 2;
pub const MAX_PREVIEW_VALUES: usize = 3 * (2 + MAX_SEGMENTS + 1);

const EPS_LENGTH: f64 = 1.0e-12;

type Point = [f64; 3];

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CoilPreviewRequest {
    pub start: Point,
    pub axis_end: Point,
    pub cursor: Point,
    pub plane_xaxis: Point,
    pub plane_yaxis: Point,
    pub plane_zaxis: Point,
    pub vertical_length: f64,
    pub locked_radius: f64,
    pub arg2_scalar: f64,
    pub arg3_scalar: f64,
    pub turns_opt: f64,
    pub pitch_opt: f64,
    pub axis_kind: u32,
    pub coil_mode: u32,
    pub size_mode: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoilPreviewMetadata {
    pub values: usize,
    pub rows: usize,
}

fn all_finite(point: Point) -> bool {
    point[0].is_finite() && point[1].is_finite() && point[2].is_finite()
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add_scaled(base: Point, dir: Point, scale: f64) -> Point {
    [
        base[0] + dir[0] * scale,
        base[1] + dir[1] * scale,
        base[2] + dir[2] * scale,
    ]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(v: Point) -> f64 {
    dot(v, v).sqrt()
}

fn unit3(v: Point) -> Result<Option<Point>, i32> {
    let len = length(v);
    if !len.is_finite() {
        return Err(ERR_INPUT);
    }
    if len <= EPS_LENGTH {
        return Ok(None);
    }
    let out = [v[0] / len, v[1] / len, v[2] / len];
    if !all_finite(out) {
        return Err(ERR_INPUT);
    }
    Ok(Some(out))
}

fn project_perp(v: Point, axis: Point) -> Result<Option<Point>, i32> {
    let proj = dot(v, axis);
    if !proj.is_finite() {
        return Err(ERR_INPUT);
    }
    let perp = [
        v[0] - axis[0] * proj,
        v[1] - axis[1] * proj,
        v[2] - axis[2] * proj,
    ];
    if !all_finite(perp) {
        return Err(ERR_INPUT);
    }
    unit3(perp)
}

fn request_is_valid(req: &CoilPreviewRequest) -> bool {
    req.axis_kind <= AXIS_KIND_POINT
        && req.coil_mode <= COIL_MODE_PITCH
        && req.size_mode <= SIZE_MODE_DIAMETER
        && (req.flags & !ALL_FLAGS) == 0
        && all_finite(req.start)
        && all_finite(req.axis_end)
        && all_finite(req.cursor)
        && all_finite(req.plane_xaxis)
        && all_finite(req.plane_yaxis)
        && all_finite(req.plane_zaxis)
        && req.vertical_length.is_finite()
        && req.locked_radius.is_finite()
        && req.arg2_scalar.is_finite()
        && req.arg3_scalar.is_finite()
        && req.turns_opt.is_finite()
        && req.pitch_opt.is_finite()
}

/// Compute display-only polylines for Helix or Spiral command stages.
///
/// Ordinary no-preview stages return `Ok(vec![])` or `Ok(vec![axis_row])`.
/// Malformed/nonfinite inputs or arithmetic overflow return `Err(ERR_INPUT)`.
pub fn compute_coil_preview(req: &CoilPreviewRequest) -> Result<Vec<Vec<Point>>, i32> {
    if !request_is_valid(req) {
        return Err(ERR_INPUT);
    }

    let start = req.start;
    if req.axis_kind == AXIS_KIND_LIVE_CURSOR {
        let end = req.cursor;
        let delta = sub(end, start);
        if !all_finite(delta) {
            return Err(ERR_INPUT);
        }
        let len = length(delta);
        if !len.is_finite() {
            return Err(ERR_INPUT);
        }
        return if len > EPS_LENGTH {
            Ok(vec![vec![start, end]])
        } else {
            Ok(Vec::new())
        };
    }

    let end = if req.axis_kind == AXIS_KIND_VERTICAL {
        let computed = add_scaled(start, req.plane_zaxis, req.vertical_length);
        if !all_finite(computed) {
            return Err(ERR_INPUT);
        }
        computed
    } else {
        req.axis_end
    };

    let axis_vector = sub(end, start);
    if !all_finite(axis_vector) {
        return Err(ERR_INPUT);
    }
    let axis_length = length(axis_vector);
    if !axis_length.is_finite() {
        return Err(ERR_INPUT);
    }
    let Some(axis) = unit3(axis_vector)? else {
        return Ok(Vec::new());
    };

    let x = match project_perp(req.plane_xaxis, axis)? {
        Some(v) => Some(v),
        None => project_perp(req.plane_yaxis, axis)?,
    };
    let Some(x) = x else {
        return Ok(vec![vec![start, end]]);
    };
    let y_raw = cross(axis, x);
    if !all_finite(y_raw) {
        return Err(ERR_INPUT);
    }
    let Some(_y) = unit3(y_raw)? else {
        return Ok(vec![vec![start, end]]);
    };

    let divisor = if req.size_mode == SIZE_MODE_DIAMETER {
        2.0
    } else {
        1.0
    };
    let spiral = (req.flags & FLAG_SPIRAL) != 0;
    let has_locked = (req.flags & FLAG_HAS_LOCKED_RADIUS) != 0;
    let has_arg2 = (req.flags & FLAG_HAS_ARG2_SCALAR) != 0;
    let has_arg3 = (req.flags & FLAG_HAS_ARG3_SCALAR) != 0;

    let (radius0, radius1) = if spiral {
        if !has_arg2 {
            let raw = if has_locked {
                req.locked_radius
            } else {
                let d = sub(req.cursor, start);
                if !all_finite(d) {
                    return Err(ERR_INPUT);
                }
                length(d)
            };
            let r = raw / divisor;
            (r, r)
        } else {
            let r0 = req.arg2_scalar / divisor;
            let raw1 = if has_arg3 {
                req.arg3_scalar
            } else {
                let d = sub(req.cursor, end);
                if !all_finite(d) {
                    return Err(ERR_INPUT);
                }
                length(d)
            };
            (r0, raw1 / divisor)
        }
    } else {
        let raw = if has_locked {
            req.locked_radius
        } else {
            let d = sub(req.cursor, start);
            if !all_finite(d) {
                return Err(ERR_INPUT);
            }
            length(d)
        };
        let r = raw / divisor;
        (r, r)
    };

    if !radius0.is_finite() || !radius1.is_finite() {
        return Err(ERR_INPUT);
    }
    if radius0 <= 0.0 || radius1 <= 0.0 {
        return Ok(vec![vec![start, end]]);
    }

    let flat = (req.flags & FLAG_FLAT) != 0;
    let turns = if req.coil_mode == COIL_MODE_PITCH && !flat {
        if req.pitch_opt > 0.0 {
            axis_length / req.pitch_opt
        } else {
            0.0
        }
    } else {
        req.turns_opt
    };

    if !turns.is_finite() {
        return Err(ERR_INPUT);
    }
    if turns <= 0.0 {
        return Ok(vec![vec![start, end]]);
    }

    let reverse = (req.flags & FLAG_REVERSE_TWIST) != 0;
    let total = (if reverse { -1.0 } else { 1.0 }) * TAU * turns;
    if !total.is_finite() {
        return Err(ERR_INPUT);
    }

    let scaled = turns * 24.0;
    let count = if !scaled.is_finite() || scaled >= MAX_SEGMENTS as f64 {
        MAX_SEGMENTS
    } else {
        (scaled.ceil() as usize).clamp(MIN_SEGMENTS, MAX_SEGMENTS)
    };
    let point_count = count + 1;

    let mut flat_buf = vec![0.0_f64; point_count * 3];
    let mut out_values: u64 = 0;
    // SAFETY: Stack/Vec inputs and outputs are valid, aligned, non-overlapping,
    // and live for the duration of the call.
    let rc = unsafe {
        crate::coil::narwhal_pure_core_coil_preview(
            start.as_ptr(),
            end.as_ptr(),
            x.as_ptr(),
            radius0,
            radius1,
            turns,
            u8::from(reverse),
            u8::from(flat),
            point_count,
            flat_buf.as_mut_ptr(),
            flat_buf.len(),
            &mut out_values,
        )
    };
    if rc != 0 || out_values as usize != flat_buf.len() {
        return Err(ERR_INPUT);
    }
    if flat_buf.iter().any(|v| !v.is_finite()) {
        return Err(ERR_INPUT);
    }

    let mut coil_points = Vec::with_capacity(point_count);
    for chunk in flat_buf.chunks_exact(3) {
        if let [px, py, pz] = *chunk {
            coil_points.push([px, py, pz]);
        }
    }
    if coil_points.len() != point_count {
        return Err(ERR_INPUT);
    }
    Ok(vec![vec![start, end], coil_points])
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    Some((ptr as usize, (ptr as usize).checked_add(bytes)?))
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Bounded two-pass size-query / write C ABI for Helix/Spiral complete preview packets.
///
/// Pass 1: pass `positions = null, positions_capacity = 0, row_offsets = null,
/// row_offsets_capacity = 0`. Returns `0` if the stage produces zero rows
/// (`metadata = { values: 0, rows: 0 }`), or `-3` with required `values` and
/// `rows` populated in `metadata` (`row_offsets` requires `rows + 1` entries).
///
/// Pass 2: pass caller-owned buffers of at least `metadata.values` doubles and
/// `metadata.rows + 1` `usize` entries. On success returns `0` with flat xyz
/// coordinates in `positions`, monotonic point offsets `[0, len0, len0 + len1, ...]`
/// in `row_offsets`, and matching `metadata`.
///
/// Transactional guarantees:
/// - `-1` (pointer/alignment/overlap/span): zero writes to any output or `metadata`.
/// - `-2` (invalid/nonfinite/unknown enum/overflow): zero writes to any output or `metadata`.
/// - `-3` (insufficient capacity): writes only `metadata`; zero writes to `positions` or `row_offsets`.
///
/// # Safety
///
/// `request` must reference a live, readable `CoilPreviewRequest`. `metadata`
/// must reference a live, writable `CoilPreviewMetadata`. Any buffer with
/// non-zero capacity must reference a live, writable allocation of that length
/// and must not overlap any other argument.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_compute_coil_v1(
    request: *const CoilPreviewRequest,
    positions: *mut f64,
    positions_capacity: usize,
    row_offsets: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut CoilPreviewMetadata,
) -> i32 {
    let Some(mr) = byte_range(metadata.cast_const(), 1) else {
        return ERR_POINTER;
    };
    let Some(rr) = byte_range(request, 1) else {
        return ERR_POINTER;
    };
    if overlaps(mr, rr) {
        return ERR_POINTER;
    }
    let pr = if positions_capacity != 0 {
        let Some(r) = byte_range(positions.cast_const(), positions_capacity) else {
            return ERR_POINTER;
        };
        if overlaps(r, mr) || overlaps(r, rr) {
            return ERR_POINTER;
        }
        Some(r)
    } else {
        None
    };
    if row_offsets_capacity != 0 {
        let Some(or) = byte_range(row_offsets.cast_const(), row_offsets_capacity) else {
            return ERR_POINTER;
        };
        if overlaps(or, mr) || overlaps(or, rr) {
            return ERR_POINTER;
        }
        if let Some(p) = pr {
            if overlaps(or, p) {
                return ERR_POINTER;
            }
        }
    }

    // SAFETY: `byte_range(request, 1)` validated non-null, alignment, and non-overlap.
    let req = unsafe { request.read() };
    let rows = match compute_coil_preview(&req) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let row_count = rows.len();
    let total_points: usize = rows.iter().map(Vec::len).sum();
    let Some(total_values) = total_points.checked_mul(3) else {
        return ERR_INPUT;
    };
    let offsets_needed = if row_count == 0 { 0 } else { row_count + 1 };

    let meta = CoilPreviewMetadata {
        values: total_values,
        rows: row_count,
    };
    if positions_capacity < total_values || row_offsets_capacity < offsets_needed {
        // SAFETY: `byte_range(metadata, 1)` validated writable non-overlapping pointer;
        // `ptr::write` initializes potentially uninitialized caller storage.
        unsafe { ptr::write(metadata, meta) };
        return ERR_SIZE;
    }

    if row_count != 0 {
        let mut pos_cursor = 0usize;
        for pt in rows.iter().flatten() {
            // SAFETY: `pos_cursor + 3 <= total_values <= positions_capacity`;
            // `positions` passed `raw_span_is_valid` and pairwise disjointness
            // checks. `copy_nonoverlapping` avoids forming `&mut [f64]` over
            // potentially uninitialized caller storage.
            unsafe {
                ptr::copy_nonoverlapping(pt.as_ptr(), positions.add(pos_cursor), 3);
            }
            pos_cursor += 3;
        }
        // SAFETY: `offsets_needed == row_count + 1 <= row_offsets_capacity`;
        // `row_offsets` passed `raw_span_is_valid` and pairwise disjointness
        // checks. `ptr::write` avoids forming `&mut [usize]` over potentially
        // uninitialized caller storage.
        unsafe {
            ptr::write(row_offsets, 0);
            let mut off_cursor = 0usize;
            for (idx, row) in rows.iter().enumerate() {
                off_cursor += row.len();
                ptr::write(row_offsets.add(idx + 1), off_cursor);
            }
        }
    }

    // SAFETY: `byte_range(metadata, 1)` validated writable non-overlapping pointer;
    // `ptr::write` initializes potentially uninitialized caller storage.
    unsafe { ptr::write(metadata, meta) };
    0
}
