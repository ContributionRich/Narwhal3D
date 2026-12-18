//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only Torus major/minor-radius wireframe preview packet builder.
//!
//! Authority: DISPLAY ONLY. Returned polylines are viewport guides/samples,
//! never authoritative curves, surfaces, solids, or manufacturing recipes.
use crate::detmath::DetMath;

use std::f64::consts::PI;

use crate::preview_primitives;

pub const MAX_SEGMENTS: usize = 100_000;
pub const MAX_TORUS_ROWS: usize = 9;
pub const TORUS_INPUT_LEN: usize = 17;
pub const MAX_POSITIONS_CAPACITY: usize = MAX_TORUS_ROWS * (MAX_SEGMENTS + 1) * 3;
pub const MAX_ROW_OFFSETS_CAPACITY: usize = 64;

pub const STATUS_OK: i32 = 0;
pub const STATUS_POINTER_ERROR: i32 = -1;
pub const STATUS_INVALID_INPUT: i32 = -2;
pub const STATUS_CAPACITY: i32 = -3;

const FRAME_TOL: f64 = 1e-5;

pub type Point = [f64; 3];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TorusPacketMeta {
    pub values: usize,
    pub rows: usize,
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

fn along(point: Point, direction: Point, dist: f64) -> Point {
    [
        point[0] + direction[0] * dist,
        point[1] + direction[1] * dist,
        point[2] + direction[2] * dist,
    ]
}

/// Compensated sum matching CPython 3.12+ `sum(generator)` float summation.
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

fn frame_is_orthonormal(x: Point, y: Point, z: Point) -> bool {
    let lx = dot(x, x);
    let ly = dot(y, y);
    let lz = dot(z, z);
    (lx - 1.0).abs() <= FRAME_TOL
        && (ly - 1.0).abs() <= FRAME_TOL
        && (lz - 1.0).abs() <= FRAME_TOL
        && dot(x, y).abs() <= FRAME_TOL
        && dot(x, z).abs() <= FRAME_TOL
        && dot(y, z).abs() <= FRAME_TOL
}

fn sample_circle(
    center: Point,
    xaxis: Point,
    yaxis: Point,
    radius: f64,
    segments: usize,
) -> Result<Vec<Point>, i32> {
    let data = [
        center[0], center[1], center[2], xaxis[0], xaxis[1], xaxis[2], yaxis[0], yaxis[1],
        yaxis[2], radius,
    ];
    let rows = preview_primitives::sample(1, &data, segments, 0)?;
    Ok(rows.into_iter().next().unwrap_or_default())
}

fn sample_ring(
    center: Point,
    u: Point,
    v: Point,
    radius: f64,
    segments: usize,
) -> Result<Vec<Point>, i32> {
    let data = [
        center[0], center[1], center[2], u[0], u[1], u[2], v[0], v[1], v[2], radius,
    ];
    let rows = preview_primitives::sample(2, &data, segments, 0)?;
    Ok(rows.into_iter().next().unwrap_or_default())
}

/// Compute all display-only Torus preview polylines from the packed 17-double input:
/// `[center(3), cursor(3), xaxis(3), yaxis(3), zaxis(3), major(1), minor(1)]`.
///
/// Stages:
/// - `0`: no center picked yet -> empty packet (0 rows)
/// - `1`: center picked -> live major-radius circle following cursor
/// - `2`: center and major radius picked -> full torus wire with minor inferred from major ring
/// - `3`: center, major radius, and minor radius picked -> full torus wire with explicit minor
pub fn compute_torus_rows(
    data: &[f64],
    segments: usize,
    stage: u32,
) -> Result<Vec<Vec<Point>>, i32> {
    let Ok(d): Result<&[f64; TORUS_INPUT_LEN], _> = data.try_into() else {
        return Err(STATUS_INVALID_INPUT);
    };
    if !d.iter().all(|v| v.is_finite()) {
        return Err(STATUS_INVALID_INPUT);
    }
    if !(1..=MAX_SEGMENTS).contains(&segments) || stage > 3 {
        return Err(STATUS_INVALID_INPUT);
    }

    let center: Point = [d[0], d[1], d[2]];
    let cursor: Point = [d[3], d[4], d[5]];
    let xaxis: Point = [d[6], d[7], d[8]];
    let yaxis: Point = [d[9], d[10], d[11]];
    let zaxis: Point = [d[12], d[13], d[14]];
    let major_arg = d[15];
    let minor_arg = d[16];

    if !frame_is_orthonormal(xaxis, yaxis, zaxis) {
        return Err(STATUS_INVALID_INPUT);
    }

    if stage == 0 {
        return Ok(Vec::new());
    }

    let v = sub(cursor, center);
    let major = if stage >= 2 { major_arg } else { length(v) };
    if !major.is_finite() {
        return Err(STATUS_INVALID_INPUT);
    }

    let ring = sample_circle(center, xaxis, yaxis, major, segments)?;
    if stage == 1 || ring.is_empty() {
        return Ok(if ring.is_empty() {
            Vec::new()
        } else {
            vec![ring]
        });
    }

    let h = py_sum([v[0] * zaxis[0], v[1] * zaxis[1], v[2] * zaxis[2]]);
    let vv = py_sum([v[0] * v[0], v[1] * v[1], v[2] * v[2]]);
    let rho = (vv - h * h).max(0.0).sqrt();
    let minor = if stage >= 3 {
        minor_arg
    } else {
        (rho - major).dhypot(h)
    };
    if !minor.is_finite() {
        return Err(STATUS_INVALID_INPUT);
    }
    if minor <= 0.0 {
        return Ok(vec![ring]);
    }

    let mut out = Vec::with_capacity(MAX_TORUS_ROWS);
    out.push(ring);

    let outer = sample_circle(center, xaxis, yaxis, major + minor, segments)?;
    if !outer.is_empty() {
        out.push(outer);
    }

    if major - minor > 0.0 {
        let inner = sample_circle(center, xaxis, yaxis, major - minor, segments)?;
        if !inner.is_empty() {
            out.push(inner);
        }
    }

    for s in [1.0_f64, -1.0_f64] {
        let shifted = along(center, zaxis, s * minor);
        let ring_z = sample_circle(shifted, xaxis, yaxis, major, segments)?;
        if !ring_z.is_empty() {
            out.push(ring_z);
        }
    }

    for a in 0..4 {
        let ang = (a as f64) * PI / 2.0;
        let (ca, sa) = (ang.dcos(), ang.dsin());
        let radial: Point = [
            ca * xaxis[0] + sa * yaxis[0],
            ca * xaxis[1] + sa * yaxis[1],
            ca * xaxis[2] + sa * yaxis[2],
        ];
        let meridian_center = along(center, radial, major);
        let meridian = sample_ring(meridian_center, radial, zaxis, minor, segments)?;
        if !meridian.is_empty() {
            out.push(meridian);
        }
    }

    if out
        .iter()
        .flatten()
        .flatten()
        .any(|coord| !coord.is_finite())
    {
        return Err(STATUS_INVALID_INPUT);
    }
    Ok(out)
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

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Bounded size-query/write C ABI export for Torus preview packets.
///
/// Output layout:
/// - `positions`: flat `f64` array of `x, y, z` world coordinates (`metadata.values` doubles).
/// - `row_offsets`: CSR point offsets of length `metadata.rows + 1` when `metadata.rows > 0`
///   (`row_offsets[0] == 0`, `row_offsets[rows] * 3 == metadata.values`), or length `0` when
///   `metadata.rows == 0`.
///
/// Transactional guarantees:
/// - Caller-owned output storage may be uninitialized (`MaybeUninit`); this function never
///   forms `&mut [T]` over uninitialized caller memory and publishes solely via raw pointer
///   writes after all span and overlap checks succeed.
/// - On `-1` (pointer/alignment/aliasing) or `-2` (invalid/nonfinite/excessive input):
///   zero writes to `positions`, `row_offsets`, or `metadata`.
/// - On `-3` (undersized `positions` or `row_offsets`):
///   zero writes to `positions` or `row_offsets`; `metadata` is populated with required sizes.
/// - On `0` (success): `positions`, `row_offsets`, and `metadata` are populated consistently.
///
/// # Safety
/// - `metadata` must be a valid, aligned, writable pointer to one `TorusPacketMeta`.
/// - `data` must be a valid, aligned, readable pointer to `data_len` `f64` values.
/// - When `positions_capacity > 0`, `positions` must be valid, aligned, writable for
///   `positions_capacity` `f64` values.
/// - When `row_offsets_capacity > 0`, `row_offsets` must be valid, aligned, writable for
///   `row_offsets_capacity` `usize` values.
/// - All active memory spans must be pairwise non-overlapping.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_torus_v1(
    data: *const f64,
    data_len: usize,
    segments: usize,
    stage: u32,
    positions: *mut f64,
    positions_capacity: usize,
    row_offsets: *mut usize,
    row_offsets_capacity: usize,
    metadata: *mut TorusPacketMeta,
) -> i32 {
    let Some(mr) = byte_range(metadata.cast_const(), 1) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(dr) = byte_range(data, data_len) else {
        return STATUS_POINTER_ERROR;
    };
    if ranges_overlap(mr, dr) {
        return STATUS_POINTER_ERROR;
    }

    if positions_capacity > MAX_POSITIONS_CAPACITY
        || row_offsets_capacity > MAX_ROW_OFFSETS_CAPACITY
    {
        return STATUS_INVALID_INPUT;
    }

    let Some(pr) = byte_range(positions.cast_const(), positions_capacity) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(or) = byte_range(row_offsets.cast_const(), row_offsets_capacity) else {
        return STATUS_POINTER_ERROR;
    };
    if ranges_overlap(pr, mr)
        || ranges_overlap(pr, dr)
        || ranges_overlap(or, mr)
        || ranges_overlap(or, dr)
        || ranges_overlap(or, pr)
    {
        return STATUS_POINTER_ERROR;
    }

    if data_len != TORUS_INPUT_LEN {
        return STATUS_INVALID_INPUT;
    }

    let Some(input) = (unsafe { crate::checked_slice(data, data_len) }) else {
        return STATUS_POINTER_ERROR;
    };
    let rows = match compute_torus_rows(input, segments, stage) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let mut total_points: usize = 0;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return STATUS_INVALID_INPUT;
        };
        total_points = next;
    }
    let Some(total_values) = total_points.checked_mul(3) else {
        return STATUS_INVALID_INPUT;
    };

    let required_offsets = if rows.is_empty() { 0 } else { rows.len() + 1 };
    let meta = TorusPacketMeta {
        values: total_values,
        rows: rows.len(),
    };

    if positions_capacity < meta.values || row_offsets_capacity < required_offsets {
        unsafe {
            std::ptr::write(metadata, meta);
        }
        return STATUS_CAPACITY;
    }

    if meta.values != 0 {
        let mut dst_idx = 0usize;
        for pt in rows.iter().flatten() {
            unsafe {
                std::ptr::copy_nonoverlapping(pt.as_ptr(), positions.add(dst_idx), 3);
            }
            dst_idx += 3;
        }
    }

    if required_offsets != 0 {
        let mut running: usize = 0;
        unsafe {
            std::ptr::write(row_offsets, 0);
        }
        for (idx, row) in rows.iter().enumerate() {
            running += row.len();
            unsafe {
                std::ptr::write(row_offsets.add(idx + 1), running);
            }
        }
    }

    unsafe {
        std::ptr::write(metadata, meta);
    }
    STATUS_OK
}
