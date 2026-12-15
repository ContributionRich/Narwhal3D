//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only generalized probe-turn demand helpers (`tessellate.piece_needs`
//! and `tessellate.piece_segments_for`).
//!
//! All numeric evaluation delegates to `crate::display::piece_needs_configured`
//! and `crate::display::piece_segments_for_configured`, keeping `display::turn`
//! and the numeric loop in one place. Output is viewport display demand only; it
//! never creates, modifies, or substitutes for exact document geometry.

use crate::display::{
    piece_needs_configured, piece_segments_for_configured, CURVE_ANGLE_MIN_CHORD,
    CURVE_MAX_ANGLE_DEG, PIECE_MAXIMUM,
};
use std::mem::size_of;
use std::ptr;

/// Pointer, alignment, byte-span overflow, or output aliasing error.
pub const ERR_NULL: i32 = -1;
/// Invalid input: mismatched lengths, non-finite values, or out-of-range bounds.
pub const ERR_INPUT: i32 = -2;
/// Caller output capacity is smaller than required; `*out_len` holds required count.
pub const ERR_SIZE: i32 = -3;

/// Maximum probe point count accepted across the C ABI boundary.
pub const MAX_POINTS: usize = 1 << 20;
/// Maximum segment clamp accepted across the C ABI boundary.
pub const MAX_SEGMENTS: usize = 1 << 20;

/// Default maximum turn angle between adjacent display chords, in degrees.
pub const DEFAULT_MAX_ANGLE_DEG: f64 = CURVE_MAX_ANGLE_DEG;
/// Default minimum short-chord density cap factor (in chord tolerances).
pub const DEFAULT_MIN_CHORD_FACTOR: f64 = CURVE_ANGLE_MIN_CHORD;
/// Default upper bound on display segment count for one piece.
pub const DEFAULT_MAXIMUM: usize = PIECE_MAXIMUM as usize;

/// Error variants for checked display probe-turn demand computation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PieceNeedsError {
    LengthMismatch,
    PointLimitExceeded,
    NonFiniteInput,
    InvalidMaximum,
    NonFiniteResult,
}

fn validate_points_and_tangents(
    points: &[[f64; 3]],
    tangents: &[[f64; 3]],
    tolerance: f64,
    max_angle_deg: f64,
    min_chord_factor: f64,
) -> Result<(), PieceNeedsError> {
    if points.len() != tangents.len() {
        return Err(PieceNeedsError::LengthMismatch);
    }
    if points.len() > MAX_POINTS {
        return Err(PieceNeedsError::PointLimitExceeded);
    }
    if !tolerance.is_finite() || !max_angle_deg.is_finite() || !min_chord_factor.is_finite() {
        return Err(PieceNeedsError::NonFiniteInput);
    }
    if !points
        .iter()
        .chain(tangents.iter())
        .flatten()
        .all(|v| v.is_finite())
    {
        return Err(PieceNeedsError::NonFiniteInput);
    }
    Ok(())
}

/// Checked per-interval probe-turn demand for one smooth display curve piece.
///
/// Matched empty and 1-point arrays return an empty vector. `max_angle_deg <= 0`
/// disables the angle criterion; `min_chord_factor <= 0` disables the short-chord
/// cap; `tolerance <= 0` disables the chord criterion and short-chord cap.
pub fn compute_piece_needs(
    points: &[[f64; 3]],
    tangents: &[[f64; 3]],
    tolerance: f64,
    max_angle_deg: f64,
    min_chord_factor: f64,
) -> Result<Vec<f64>, PieceNeedsError> {
    validate_points_and_tangents(points, tangents, tolerance, max_angle_deg, min_chord_factor)?;
    let needs =
        piece_needs_configured(points, tangents, tolerance, max_angle_deg, min_chord_factor);
    if !needs.iter().all(|v| v.is_finite()) {
        return Err(PieceNeedsError::NonFiniteResult);
    }
    Ok(needs)
}

/// Checked display segment count for one smooth curve piece.
///
/// Matched empty and 1-point arrays return `Ok(1)`. `maximum` must satisfy
/// `1 <= maximum <= MAX_SEGMENTS`.
pub fn compute_piece_segments_for(
    points: &[[f64; 3]],
    tangents: &[[f64; 3]],
    tolerance: f64,
    max_angle_deg: f64,
    min_chord_factor: f64,
    maximum: usize,
) -> Result<usize, PieceNeedsError> {
    validate_points_and_tangents(points, tangents, tolerance, max_angle_deg, min_chord_factor)?;
    if !(1..=MAX_SEGMENTS).contains(&maximum) {
        return Err(PieceNeedsError::InvalidMaximum);
    }
    piece_segments_for_configured(
        points,
        tangents,
        tolerance,
        max_angle_deg,
        min_chord_factor,
        maximum,
    )
    .ok_or(PieceNeedsError::NonFiniteResult)
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some((0, 0));
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn flat_to_p3(values: &[f64]) -> Vec<[f64; 3]> {
    values
        .chunks_exact(3)
        .map(|chunk| [chunk[0], chunk[1], chunk[2]])
        .collect()
}

/// Compute per-interval probe demand into a caller-owned `f64` buffer.
///
/// Transactional size-query/write contract:
/// - Returns `-1` (`ERR_NULL`) on null/misaligned/wrapping pointers or forbidden
///   aliasing between outputs and inputs/outputs; leaves `*out_len` and
///   `out_needs` untouched.
/// - Returns `-2` (`ERR_INPUT`) on mismatched lengths, point count above
///   `MAX_POINTS`, non-finite inputs, or non-finite results; leaves `*out_len`
///   and `out_needs` untouched.
/// - Returns `-3` (`ERR_SIZE`) when `out_capacity < required`, writing the
///   required element count to `*out_len` and leaving `out_needs` untouched.
/// - Returns `0` on success after writing `required` elements to `out_needs`
///   and publishing `required` to `*out_len`.
///
/// # Safety
/// Every non-empty input span (`points`, `tangents`) must reference live
/// readable initialized `f64` allocations for the duration of the call;
/// `out_needs` (when `out_capacity > 0`) must reference a live writable
/// allocation of `out_capacity` `f64` elements (which need not be initialized);
/// and `out_len` must reference one live writable `u64` (which need not be
/// initialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_display_piece_needs_v1(
    points: *const f64,
    point_count: usize,
    tangents: *const f64,
    tangent_count: usize,
    tolerance: f64,
    max_angle_deg: f64,
    min_chord_factor: f64,
    out_needs: *mut f64,
    out_capacity: usize,
    out_len: *mut u64,
) -> i32 {
    let Some(out_len_range) = byte_range(out_len.cast_const(), 1) else {
        return ERR_NULL;
    };
    if point_count > MAX_POINTS || tangent_count > MAX_POINTS {
        return ERR_INPUT;
    }
    let Some(points_flat_len) = point_count.checked_mul(3) else {
        return ERR_NULL;
    };
    let Some(tangents_flat_len) = tangent_count.checked_mul(3) else {
        return ERR_NULL;
    };
    let Some(points_range) = byte_range(points, points_flat_len) else {
        return ERR_NULL;
    };
    let Some(tangents_range) = byte_range(tangents, tangents_flat_len) else {
        return ERR_NULL;
    };
    let Some(out_needs_range) = byte_range(out_needs.cast_const(), out_capacity) else {
        return ERR_NULL;
    };
    if ranges_overlap(out_len_range, points_range)
        || ranges_overlap(out_len_range, tangents_range)
        || ranges_overlap(out_len_range, out_needs_range)
        || ranges_overlap(out_needs_range, points_range)
        || ranges_overlap(out_needs_range, tangents_range)
    {
        return ERR_NULL;
    }
    if point_count != tangent_count {
        return ERR_INPUT;
    }
    if !tolerance.is_finite() || !max_angle_deg.is_finite() || !min_chord_factor.is_finite() {
        return ERR_INPUT;
    }
    let Some(pts_slice) = (unsafe { crate::checked_slice(points, points_flat_len) }) else {
        return ERR_NULL;
    };
    let Some(tans_slice) = (unsafe { crate::checked_slice(tangents, tangents_flat_len) }) else {
        return ERR_NULL;
    };
    if !pts_slice
        .iter()
        .chain(tans_slice.iter())
        .all(|v| v.is_finite())
    {
        return ERR_INPUT;
    }
    let required = point_count.saturating_sub(1);
    if out_capacity < required {
        unsafe {
            ptr::write(out_len, required as u64);
        }
        return ERR_SIZE;
    }
    let pts = flat_to_p3(pts_slice);
    let tans = flat_to_p3(tans_slice);
    let Ok(needs) = compute_piece_needs(&pts, &tans, tolerance, max_angle_deg, min_chord_factor)
    else {
        return ERR_INPUT;
    };
    if !needs.is_empty() {
        if needs.len() > out_capacity
            || !crate::raw_span_is_valid(out_needs.cast_const(), needs.len())
        {
            return ERR_NULL;
        }
        unsafe {
            ptr::copy_nonoverlapping(needs.as_ptr(), out_needs, needs.len());
        }
    }
    unsafe {
        ptr::write(out_len, needs.len() as u64);
    }
    0
}

/// Compute display segment count for one smooth curve piece.
///
/// Transactional contract:
/// - Returns `-1` (`ERR_NULL`) on null/misaligned/wrapping pointers or output
///   aliasing with inputs; leaves `*out_segments` untouched.
/// - Returns `-2` (`ERR_INPUT`) on mismatched lengths, point count above
///   `MAX_POINTS`, invalid `maximum` outside `1..=MAX_SEGMENTS`, non-finite
///   inputs, or non-finite results; leaves `*out_segments` untouched.
/// - Returns `0` on success after publishing the segment count to `*out_segments`.
///
/// # Safety
/// Every non-empty input span (`points`, `tangents`) must reference live
/// readable initialized `f64` allocations, and `out_segments` must reference
/// one live writable `u64` (which need not be initialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_display_piece_segments_v1(
    points: *const f64,
    point_count: usize,
    tangents: *const f64,
    tangent_count: usize,
    tolerance: f64,
    max_angle_deg: f64,
    min_chord_factor: f64,
    maximum: usize,
    out_segments: *mut u64,
) -> i32 {
    let Some(out_seg_range) = byte_range(out_segments.cast_const(), 1) else {
        return ERR_NULL;
    };
    if point_count > MAX_POINTS || tangent_count > MAX_POINTS {
        return ERR_INPUT;
    }
    let Some(points_flat_len) = point_count.checked_mul(3) else {
        return ERR_NULL;
    };
    let Some(tangents_flat_len) = tangent_count.checked_mul(3) else {
        return ERR_NULL;
    };
    let Some(points_range) = byte_range(points, points_flat_len) else {
        return ERR_NULL;
    };
    let Some(tangents_range) = byte_range(tangents, tangents_flat_len) else {
        return ERR_NULL;
    };
    if ranges_overlap(out_seg_range, points_range) || ranges_overlap(out_seg_range, tangents_range)
    {
        return ERR_NULL;
    }
    if point_count != tangent_count || !(1..=MAX_SEGMENTS).contains(&maximum) {
        return ERR_INPUT;
    }
    if !tolerance.is_finite() || !max_angle_deg.is_finite() || !min_chord_factor.is_finite() {
        return ERR_INPUT;
    }
    let Some(pts_slice) = (unsafe { crate::checked_slice(points, points_flat_len) }) else {
        return ERR_NULL;
    };
    let Some(tans_slice) = (unsafe { crate::checked_slice(tangents, tangents_flat_len) }) else {
        return ERR_NULL;
    };
    if !pts_slice
        .iter()
        .chain(tans_slice.iter())
        .all(|v| v.is_finite())
    {
        return ERR_INPUT;
    }
    let pts = flat_to_p3(pts_slice);
    let tans = flat_to_p3(tans_slice);
    let Ok(count) = compute_piece_segments_for(
        &pts,
        &tans,
        tolerance,
        max_angle_deg,
        min_chord_factor,
        maximum,
    ) else {
        return ERR_INPUT;
    };
    unsafe {
        ptr::write(out_segments, count as u64);
    }
    0
}
