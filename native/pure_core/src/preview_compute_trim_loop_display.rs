//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only oriented edge-sample stitching for trimmed planar face loops.
//!
//! Authority: DISPLAY ONLY. Returned coordinates are viewport boundary samples
//! for planar display triangulation and hit-test loops, never authoritative
//! document curves, faces, or recipes.
//!
//! Mirrors `narwhal3d/bridge.py::_loop_points_3d` after host edge sampling:
//! walks trims in input order, reverses edge samples when `reversed` is true,
//! deduplicates consecutive join points strictly closer than `tol`, and strips
//! trailing closure duplicates strictly closer than `tol` to the first point.

use std::mem::size_of;
use std::ptr;

/// Maximum number of trims admitted in a single display loop packet.
pub const MAX_TRIMS: usize = 1 << 20;
/// Maximum total number of 3D input points admitted in a single display loop packet.
pub const MAX_TOTAL_POINTS: usize = 1 << 20;

/// Invalid pointer, misalignment, address overflow, or overlapping output buffer.
pub const ERR_NULL: i32 = -1;
/// Non-finite coordinate/tolerance, negative tolerance, unknown flag, count mismatch, or bound exceeded.
pub const ERR_INPUT: i32 = -2;
/// Output point capacity is smaller than the stitched point count; required count written to `out_point_count`.
pub const ERR_SIZE: i32 = -3;

/// One trim edge's sampled 3D points and orientation flag.
#[derive(Clone, Copy, Debug)]
pub struct TrimEdgeSamples<'a> {
    pub points: &'a [[f64; 3]],
    pub reversed: bool,
}

/// Euclidean 3D distance matching Python's `math.sqrt((a[0]-b[0])**2 + (a[1]-b[1])**2 + (a[2]-b[2])**2)`.
///
/// Uses the exact unscaled sum-of-squares formula whenever finite, and falls back
/// to max-component scaling if finite coordinate differences overflow when squared.
/// Returns `None` if a difference or scaled distance is non-finite.
fn dist3(a: [f64; 3], b: [f64; 3]) -> Option<f64> {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    let dx = ax - bx;
    let dy = ay - by;
    let dz = az - bz;
    let sq = dx * dx + dy * dy + dz * dz;
    if sq.is_finite() {
        return Some(sq.sqrt());
    }
    let scale = dx.abs().max(dy.abs()).max(dz.abs());
    if !scale.is_finite() {
        return None;
    }
    if scale == 0.0 {
        return Some(0.0);
    }
    let sx = dx / scale;
    let sy = dy / scale;
    let sz = dz / scale;
    let d = scale * (sx * sx + sy * sy + sz * sz).sqrt();
    if d.is_finite() {
        Some(d)
    } else {
        None
    }
}

fn push_point(pts: &mut Vec<[f64; 3]>, xyz: [f64; 3], tol: f64) -> Result<(), i32> {
    let [x, y, z] = xyz;
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return Err(ERR_INPUT);
    }
    if let Some(&last) = pts.last() {
        let d = dist3(last, xyz).ok_or(ERR_INPUT)?;
        if d < tol {
            return Ok(());
        }
    }
    pts.push(xyz);
    Ok(())
}

fn strip_trailing_closure(pts: &mut Vec<[f64; 3]>, tol: f64) -> Result<(), i32> {
    while pts.len() > 1 {
        let first = *pts.first().ok_or(ERR_INPUT)?;
        let last = *pts.last().ok_or(ERR_INPUT)?;
        let d = dist3(first, last).ok_or(ERR_INPUT)?;
        if d < tol {
            pts.pop();
        } else {
            break;
        }
    }
    Ok(())
}

/// Stitch oriented 3D edge samples into a single display loop.
///
/// Preserves trim order, reverses samples when `trim.reversed` is true, drops
/// consecutive duplicates strictly closer than `tol`, and strips trailing
/// closure points strictly closer than `tol` to the loop start.
pub fn stitch_trim_loop(trims: &[TrimEdgeSamples<'_>], tol: f64) -> Result<Vec<[f64; 3]>, i32> {
    if !tol.is_finite() || tol < 0.0 || trims.len() > MAX_TRIMS {
        return Err(ERR_INPUT);
    }
    let mut total_points: usize = 0;
    for trim in trims {
        total_points = total_points
            .checked_add(trim.points.len())
            .ok_or(ERR_INPUT)?;
        if total_points > MAX_TOTAL_POINTS {
            return Err(ERR_INPUT);
        }
    }
    let mut pts = Vec::with_capacity(total_points);
    for trim in trims {
        if trim.reversed {
            for &xyz in trim.points.iter().rev() {
                push_point(&mut pts, xyz, tol)?;
            }
        } else {
            for &xyz in trim.points.iter() {
                push_point(&mut pts, xyz, tol)?;
            }
        }
    }
    strip_trailing_closure(&mut pts, tol)?;
    Ok(pts)
}

/// Stitch flattened `[x, y, z, ...]` edge samples described by `trim_counts` and
/// `trim_reversed` (`0` = forward, `1` = reversed).
pub fn stitch_trim_loop_flat(
    points: &[f64],
    trim_counts: &[usize],
    trim_reversed: &[u8],
    tol: f64,
) -> Result<Vec<[f64; 3]>, i32> {
    if !tol.is_finite() || tol < 0.0 {
        return Err(ERR_INPUT);
    }
    if trim_counts.len() != trim_reversed.len() || trim_counts.len() > MAX_TRIMS {
        return Err(ERR_INPUT);
    }
    if !points.len().is_multiple_of(3) {
        return Err(ERR_INPUT);
    }
    let total_points = points.len() / 3;
    if total_points > MAX_TOTAL_POINTS {
        return Err(ERR_INPUT);
    }

    let mut count_sum: usize = 0;
    for (&count, &flag) in trim_counts.iter().zip(trim_reversed.iter()) {
        if flag > 1 {
            return Err(ERR_INPUT);
        }
        count_sum = count_sum.checked_add(count).ok_or(ERR_INPUT)?;
    }
    if count_sum != total_points {
        return Err(ERR_INPUT);
    }

    let mut pts = Vec::with_capacity(total_points);
    let mut point_offset: usize = 0;
    for (&count, &flag) in trim_counts.iter().zip(trim_reversed.iter()) {
        let start = point_offset.checked_mul(3).ok_or(ERR_INPUT)?;
        let next_offset = point_offset.checked_add(count).ok_or(ERR_INPUT)?;
        let end = next_offset.checked_mul(3).ok_or(ERR_INPUT)?;
        let trim_floats = points.get(start..end).ok_or(ERR_INPUT)?;
        let chunks = trim_floats.chunks_exact(3);
        if !chunks.remainder().is_empty() {
            return Err(ERR_INPUT);
        }
        if flag == 1 {
            for chunk in chunks.rev() {
                let xyz: [f64; 3] = chunk.try_into().map_err(|_| ERR_INPUT)?;
                push_point(&mut pts, xyz, tol)?;
            }
        } else {
            for chunk in chunks {
                let xyz: [f64; 3] = chunk.try_into().map_err(|_| ERR_INPUT)?;
                push_point(&mut pts, xyz, tol)?;
            }
        }
        point_offset = next_offset;
    }
    strip_trailing_closure(&mut pts, tol)?;
    Ok(pts)
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Bounded two-pass C ABI entrypoint for oriented trim-loop display stitching.
///
/// - Pass 1 (size query): pass `out_points = null`, `out_point_capacity = 0`.
///   - If the stitched loop is empty, writes `0` to `*out_point_count` and returns `0`.
///   - If non-empty, writes the required 3D point count to `*out_point_count` and returns `-3` (`ERR_SIZE`).
/// - Pass 2 (write): pass `out_points` with capacity for at least `out_point_capacity` 3D points (`3 * out_point_capacity` doubles).
///   - Writes flattened `[x, y, z, ...]` coordinates to `out_points`, writes the point count to `*out_point_count`, and returns `0`.
///
/// Transactional guarantees:
/// - On `-1` (`ERR_NULL`) or `-2` (`ERR_INPUT`): writes nothing to `out_points` or `out_point_count`.
/// - On `-3` (`ERR_SIZE`): writes nothing to `out_points`; writes required point count to `out_point_count`.
/// - All mutable output buffers must not overlap any input buffer or each other.
///
/// # Safety
///
/// For every non-empty span, the caller must provide a valid, aligned, live allocation
/// readable (for inputs) or exclusively writable (for outputs; uninitialized storage such as
/// `MaybeUninit` is supported) for the duration of the call.
/// `out_point_count` must always point to one writable `usize` (may be uninitialized on entry).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_trim_loop_stitch_v1(
    points: *const f64,
    total_points: usize,
    trim_counts: *const usize,
    trim_reversed: *const u8,
    trim_count: usize,
    tol: f64,
    out_points: *mut f64,
    out_point_capacity: usize,
    out_point_count: *mut usize,
) -> i32 {
    let Some(count_span) = byte_range(out_point_count.cast_const(), 1) else {
        return ERR_NULL;
    };

    if trim_count > MAX_TRIMS
        || total_points > MAX_TOTAL_POINTS
        || out_point_capacity > MAX_TOTAL_POINTS
    {
        return ERR_INPUT;
    }

    let points_span = if total_points > 0 {
        let Some(float_len) = total_points.checked_mul(3) else {
            return ERR_INPUT;
        };
        let Some(span) = byte_range(points, float_len) else {
            return ERR_NULL;
        };
        Some(span)
    } else {
        None
    };

    let counts_span = if trim_count > 0 {
        let Some(span) = byte_range(trim_counts, trim_count) else {
            return ERR_NULL;
        };
        Some(span)
    } else {
        None
    };

    let reversed_span = if trim_count > 0 {
        let Some(span) = byte_range(trim_reversed, trim_count) else {
            return ERR_NULL;
        };
        Some(span)
    } else {
        None
    };

    let out_span = if out_point_capacity > 0 {
        let Some(out_float_len) = out_point_capacity.checked_mul(3) else {
            return ERR_INPUT;
        };
        let Some(span) = byte_range(out_points.cast_const(), out_float_len) else {
            return ERR_NULL;
        };
        Some(span)
    } else {
        None
    };

    let input_spans = [points_span, counts_span, reversed_span];
    for span in input_spans.into_iter().flatten() {
        if spans_overlap(count_span, span) {
            return ERR_NULL;
        }
        if let Some(os) = out_span {
            if spans_overlap(os, span) {
                return ERR_NULL;
            }
        }
    }
    if let Some(os) = out_span {
        if spans_overlap(os, count_span) {
            return ERR_NULL;
        }
    }

    let Some(points_float_len) = total_points.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(points_slice) = (unsafe { crate::checked_slice(points, points_float_len) }) else {
        return ERR_NULL;
    };
    let Some(counts_slice) = (unsafe { crate::checked_slice(trim_counts, trim_count) }) else {
        return ERR_NULL;
    };
    let Some(reversed_slice) = (unsafe { crate::checked_slice(trim_reversed, trim_count) }) else {
        return ERR_NULL;
    };

    let stitched = match stitch_trim_loop_flat(points_slice, counts_slice, reversed_slice, tol) {
        Ok(pts) => pts,
        Err(code) => return code,
    };

    let needed = stitched.len();
    if needed > out_point_capacity {
        // SAFETY: `out_point_count` passed `raw_span_is_valid(_, 1)` and is disjoint from all
        // input spans and `out_points`. `ptr::write` initializes the caller slot without
        // forming `&mut usize` over potentially uninitialized memory.
        unsafe {
            ptr::write(out_point_count, needed);
        }
        return ERR_SIZE;
    }

    if needed > 0 {
        let Some(out_float_len) = needed.checked_mul(3) else {
            return ERR_INPUT;
        };
        // SAFETY: `0 < needed <= out_point_capacity`, so `out_points` passed
        // `raw_span_is_valid(_, out_point_capacity * 3)` and is disjoint from all input spans
        // and `out_point_count`. Using `ptr::copy_nonoverlapping` avoids forming `&mut [f64]`
        // over potentially uninitialized caller storage.
        unsafe {
            ptr::copy_nonoverlapping(stitched.as_ptr().cast::<f64>(), out_points, out_float_len);
        }
    }

    // SAFETY: `out_point_count` passed `raw_span_is_valid(_, 1)` and is disjoint from all
    // input spans and `out_points`.
    unsafe {
        ptr::write(out_point_count, needed);
    }
    0
}
