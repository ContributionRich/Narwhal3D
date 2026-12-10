//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure `Divide` polyline placement arithmetic C ABI exports.
//!
//! Python owns SDK curve sampling (`bridge.sample_curve`) and point-object
//! creation; Rust owns all three polyline division modes:
//! - `DIVIDE_MODE_COUNT` (`0`): `n + 1` points evenly spaced by arc length
//!   (both ends included; `n >= 1`).
//! - `DIVIDE_MODE_LENGTH` (`1`): a point every `length` units of arc length
//!   from the curve start, leaving any short tail (`remainder < length`)
//!   unmarked (`OURS:` matches the reference CAD application's `Split=No`
//!   default).
//! - `DIVIDE_MODE_CHORD` (`2`): a point every `chord` units of straight-line
//!   distance from the previously placed point, walking forward along the
//!   sampled polyline and leaving any short tail unmarked.

use crate::raw_span_is_valid;
use std::mem::size_of;
use std::ptr;
use std::slice;

pub const DIVIDE_ABI_VERSION: u32 = 1;

pub const DIVIDE_MODE_COUNT: u32 = 0;
pub const DIVIDE_MODE_LENGTH: u32 = 1;
pub const DIVIDE_MODE_CHORD: u32 = 2;

pub const TOL: f64 = 1e-9;
pub const CHORD_SAFETY_LIMIT: usize = 100_000;
pub const MAX_OUTPUT_POINTS: usize = 1_000_000;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_ABI: i32 = -1;
pub const ERR_EMPTY_POINTS: i32 = -2;
pub const ERR_SINGLE_POINT: i32 = -3;
pub const ERR_INVALID_COUNT: i32 = -4;
pub const ERR_NON_POSITIVE_STEP: i32 = -5;
pub const ERR_ZERO_LENGTH: i32 = -6;
pub const ERR_STEP_TOO_LONG: i32 = -7;
pub const ERR_CHORD_UNPLACEABLE: i32 = -8;
pub const ERR_NON_FINITE_POINT: i32 = -9;
pub const ERR_OUTPUT_LIMIT: i32 = -10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DivideError {
    Abi,
    EmptyPoints,
    SinglePoint,
    InvalidCount,
    NonPositiveStep,
    ZeroLength,
    StepTooLong,
    ChordUnplaceable,
    NonFinitePoint,
    OutputLimit,
}

impl DivideError {
    pub fn code(self) -> i32 {
        match self {
            Self::Abi => ERR_ABI,
            Self::EmptyPoints => ERR_EMPTY_POINTS,
            Self::SinglePoint => ERR_SINGLE_POINT,
            Self::InvalidCount => ERR_INVALID_COUNT,
            Self::NonPositiveStep => ERR_NON_POSITIVE_STEP,
            Self::ZeroLength => ERR_ZERO_LENGTH,
            Self::StepTooLong => ERR_STEP_TOO_LONG,
            Self::ChordUnplaceable => ERR_CHORD_UNPLACEABLE,
            Self::NonFinitePoint => ERR_NON_FINITE_POINT,
            Self::OutputLimit => ERR_OUTPUT_LIMIT,
        }
    }
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

/// Overflow- and underflow-safe Euclidean distance matching Python `math.dist`.
fn point_dist(a: &[f64], b: &[f64]) -> f64 {
    let mut max_abs = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let d = (x - y).abs();
        if !d.is_finite() {
            return f64::INFINITY;
        }
        if d > max_abs {
            max_abs = d;
        }
    }
    if max_abs == 0.0 {
        return 0.0;
    }
    let mut sum_sq = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let scaled = (x - y) / max_abs;
        sum_sq += scaled * scaled;
    }
    max_abs * sum_sq.sqrt()
}

fn validate_polyline(coords: &[f64], dim: usize) -> Result<usize, DivideError> {
    if dim < 2 || !coords.len().is_multiple_of(dim) {
        return Err(DivideError::Abi);
    }
    let n_points = coords.len() / dim;
    if n_points == 0 {
        return Err(DivideError::EmptyPoints);
    }
    if n_points < 2 {
        return Err(DivideError::SinglePoint);
    }
    if coords.iter().any(|v| !v.is_finite()) {
        return Err(DivideError::NonFinitePoint);
    }
    Ok(n_points)
}

fn cumulative_arc(coords: &[f64], n_points: usize, dim: usize) -> Result<Vec<f64>, DivideError> {
    let mut cum = Vec::with_capacity(n_points);
    cum.push(0.0_f64);
    for i in 1..n_points {
        let prev = &coords[(i - 1) * dim..i * dim];
        let curr = &coords[i * dim..(i + 1) * dim];
        let next = cum[i - 1] + point_dist(prev, curr);
        if !next.is_finite() {
            return Err(DivideError::NonFinitePoint);
        }
        cum.push(next);
    }
    let total = *cum.last().unwrap_or(&0.0);
    if !total.is_finite() || total < TOL {
        return Err(DivideError::ZeroLength);
    }
    Ok(cum)
}

fn interpolate_arc(
    coords: &[f64],
    n_points: usize,
    dim: usize,
    cum: &[f64],
    target: f64,
    out: &mut Vec<f64>,
) {
    let total = cum[n_points - 1];
    if target <= TOL {
        out.extend_from_slice(&coords[..dim]);
        return;
    }
    if target >= total - TOL {
        out.extend_from_slice(&coords[(n_points - 1) * dim..n_points * dim]);
        return;
    }
    for i in 1..n_points {
        if cum[i] >= target - TOL {
            let seg_len = cum[i] - cum[i - 1];
            let a = &coords[(i - 1) * dim..i * dim];
            if seg_len < TOL {
                out.extend_from_slice(a);
                return;
            }
            let t = (target - cum[i - 1]) / seg_len;
            let b = &coords[i * dim..(i + 1) * dim];
            for j in 0..dim {
                out.push(a[j] + t * (b[j] - a[j]));
            }
            return;
        }
    }
    out.extend_from_slice(&coords[(n_points - 1) * dim..n_points * dim]);
}

fn find_forward_chord(
    coords: &[f64],
    n_points: usize,
    dim: usize,
    cum: &[f64],
    anchor: &[f64],
    anchor_s: f64,
    chord: f64,
) -> Option<(Vec<f64>, f64)> {
    let mut prev_pt: &[f64] = anchor;
    let mut prev_s = anchor_s;
    let mut prev_d = 0.0_f64;
    for i in 0..n_points {
        let s = cum[i];
        if s < anchor_s - TOL {
            continue;
        }
        let pt = &coords[i * dim..(i + 1) * dim];
        let d = point_dist(pt, anchor);
        if d >= chord - TOL {
            let span = d - prev_d;
            if span < TOL {
                return Some((pt.to_vec(), s));
            }
            let f = (chord - prev_d) / span;
            let mut next_pt = Vec::with_capacity(dim);
            for k in 0..dim {
                next_pt.push(prev_pt[k] + f * (pt[k] - prev_pt[k]));
            }
            let arc = prev_s + f * (s - prev_s);
            return Some((next_pt, arc));
        }
        prev_pt = pt;
        prev_s = s;
        prev_d = d;
    }
    None
}

/// Place `n + 1` points evenly spaced by arc length along a sampled polyline.
pub fn divide_by_count(coords: &[f64], dim: usize, n: usize) -> Result<Vec<f64>, DivideError> {
    let n_points = validate_polyline(coords, dim)?;
    if n < 1 {
        return Err(DivideError::InvalidCount);
    }
    let out_points = n.checked_add(1).ok_or(DivideError::OutputLimit)?;
    if out_points > MAX_OUTPUT_POINTS {
        return Err(DivideError::OutputLimit);
    }
    let out_len = out_points
        .checked_mul(dim)
        .ok_or(DivideError::OutputLimit)?;
    let cum = cumulative_arc(coords, n_points, dim)?;
    let total = cum[n_points - 1];
    let mut out = Vec::with_capacity(out_len);
    for k in 0..=n {
        let target = total * (k as f64) / (n as f64);
        interpolate_arc(coords, n_points, dim, &cum, target, &mut out);
    }
    Ok(out)
}

/// Place a point every `length` units of arc length from the start.
/// Any short tail (`remainder < length`) is left unmarked.
pub fn divide_by_length(coords: &[f64], dim: usize, length: f64) -> Result<Vec<f64>, DivideError> {
    let n_points = validate_polyline(coords, dim)?;
    if !length.is_finite() || length <= 0.0 {
        return Err(DivideError::NonPositiveStep);
    }
    let cum = cumulative_arc(coords, n_points, dim)?;
    let total = cum[n_points - 1];
    if length > total + TOL {
        return Err(DivideError::StepTooLong);
    }
    let mut out = Vec::new();
    let mut k: u64 = 0;
    loop {
        let target = (k as f64) * length;
        if target > total + TOL {
            break;
        }
        if out.len() / dim >= MAX_OUTPUT_POINTS {
            return Err(DivideError::OutputLimit);
        }
        interpolate_arc(coords, n_points, dim, &cum, target, &mut out);
        k += 1;
    }
    Ok(out)
}

/// Place a point every `chord` units of straight-line distance from the
/// previously placed point, walking forward along the sampled polyline.
pub fn divide_by_chord(coords: &[f64], dim: usize, chord: f64) -> Result<Vec<f64>, DivideError> {
    let n_points = validate_polyline(coords, dim)?;
    if !chord.is_finite() || chord <= 0.0 {
        return Err(DivideError::NonPositiveStep);
    }
    let cum = cumulative_arc(coords, n_points, dim)?;
    let total = cum[n_points - 1];
    if chord > total + TOL {
        return Err(DivideError::StepTooLong);
    }
    let mut out = Vec::with_capacity(dim * 2);
    out.extend_from_slice(&coords[..dim]);
    let mut anchor = coords[..dim].to_vec();
    let mut anchor_s = 0.0_f64;
    let mut placed_points = 1usize;
    while let Some((pt, arc)) =
        find_forward_chord(coords, n_points, dim, &cum, &anchor, anchor_s, chord)
    {
        out.extend_from_slice(&pt);
        anchor = pt;
        anchor_s = arc;
        placed_points += 1;
        if placed_points > CHORD_SAFETY_LIMIT {
            break;
        }
    }
    if placed_points < 2 {
        return Err(DivideError::ChordUnplaceable);
    }
    Ok(out)
}

/// Dispatch any of the three `Divide` modes on a flat `n_points * dim` polyline.
pub fn divide_polyline(
    coords: &[f64],
    dim: usize,
    mode: u32,
    count: usize,
    step: f64,
) -> Result<Vec<f64>, DivideError> {
    match mode {
        DIVIDE_MODE_COUNT => divide_by_count(coords, dim, count),
        DIVIDE_MODE_LENGTH => divide_by_length(coords, dim, step),
        DIVIDE_MODE_CHORD => divide_by_chord(coords, dim, step),
        _ => Err(DivideError::Abi),
    }
}

/// Stable ABI version for the `Divide` exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_divide_abi_version() -> u32 {
    DIVIDE_ABI_VERSION
}

/// Divide a sampled polyline by segment count, arc length, or chord length
/// into a caller-owned `f64` buffer.
///
/// Writes the required `f64` element count (`result_points * dim`) to
/// `*out_needed` on `OK` (`0`) and `ERR_SHORT` (`1`).
///
/// Returns:
/// - `0` (`OK`): success (`out_points[..*out_needed]` and `*out_needed` written)
/// - `1` (`ERR_SHORT`): `out_cap < *out_needed` (`*out_needed` written;
///   `out_points` untouched)
/// - `-1` (`ERR_ABI`): malformed ABI pointers, alignment, overflow, overlap,
///   `dim < 2`, or unknown `mode` (nothing read or written)
/// - `-2..-10`: domain/input refusals (nothing written)
///
/// # Safety
/// `out_needed` must point to one writable aligned `usize` slot; when
/// `n_points > 0`, `points` must point to `n_points * dim` readable `f64`
/// values; when `out_cap > 0`, `out_points` must point to `out_cap` writable
/// `f64` slots. All input and output spans must be mutually disjoint.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_divide_polyline_v1(
    points: *const f64,
    n_points: usize,
    dim: usize,
    mode: u32,
    count: usize,
    step: f64,
    out_points: *mut f64,
    out_cap: usize,
    out_needed: *mut usize,
) -> i32 {
    if out_needed.is_null() || !raw_span_is_valid(out_needed.cast_const(), 1) {
        return ERR_ABI;
    }
    if !raw_span_is_valid(out_points.cast_const(), out_cap) {
        return ERR_ABI;
    }
    if dim < 2 || mode > DIVIDE_MODE_CHORD {
        return ERR_ABI;
    }
    let Some(in_len) = n_points.checked_mul(dim) else {
        return ERR_ABI;
    };
    if !raw_span_is_valid(points, in_len) {
        return ERR_ABI;
    }
    if ranges_overlap(points, in_len, out_points.cast_const(), out_cap)
        || ranges_overlap(points, in_len, out_needed.cast_const(), 1)
        || ranges_overlap(out_points.cast_const(), out_cap, out_needed.cast_const(), 1)
    {
        return ERR_ABI;
    }
    if n_points == 0 {
        return ERR_EMPTY_POINTS;
    }
    if n_points < 2 {
        return ERR_SINGLE_POINT;
    }

    let coords = unsafe { slice::from_raw_parts(points, in_len) };
    let placed = match divide_polyline(coords, dim, mode, count, step) {
        Ok(placed) => placed,
        Err(err) => return err.code(),
    };

    let needed = placed.len();
    unsafe { ptr::write(out_needed, needed) };
    if out_cap < needed {
        return ERR_SHORT;
    }
    if needed > 0 {
        unsafe { ptr::copy_nonoverlapping(placed.as_ptr(), out_points, needed) };
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    const SENTINEL_BITS: u64 = 0xDEAD_BEEF_CAFE_BABE;
    const SENTINEL_LEN: usize = 0xBAD0_C0DE;

    #[test]
    fn abi_version_is_one() {
        assert_eq!(narwhal_pure_core_divide_abi_version(), 1);
    }

    #[test]
    fn ffi_maybe_uninit_ok_and_short_preserve_sentinels() {
        let pts = [0.0_f64, 0.0, 0.0, 10.0, 0.0, 0.0];

        // STATUS_SHORT into MaybeUninit buffer pre-filled with sentinel bits.
        let mut short_buf = [MaybeUninit::new(f64::from_bits(SENTINEL_BITS)); 6];
        let mut needed = MaybeUninit::new(SENTINEL_LEN);
        let rc = unsafe {
            narwhal_pure_core_divide_polyline_v1(
                pts.as_ptr(),
                2,
                3,
                DIVIDE_MODE_COUNT,
                4,
                0.0,
                short_buf.as_mut_ptr().cast::<f64>(),
                short_buf.len(),
                needed.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SHORT);
        assert_eq!(unsafe { needed.assume_init() }, 15);
        for slot in &short_buf {
            assert_eq!(unsafe { slot.assume_init() }.to_bits(), SENTINEL_BITS);
        }

        // STATUS_OK into completely uninitialized MaybeUninit buffers.
        let mut ok_buf = [MaybeUninit::<f64>::uninit(); 15];
        let mut ok_needed = MaybeUninit::<usize>::uninit();
        let rc = unsafe {
            narwhal_pure_core_divide_polyline_v1(
                pts.as_ptr(),
                2,
                3,
                DIVIDE_MODE_COUNT,
                4,
                0.0,
                ok_buf.as_mut_ptr().cast::<f64>(),
                ok_buf.len(),
                ok_needed.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { ok_needed.assume_init() }, 15);
        let vals: Vec<f64> = ok_buf.iter().map(|v| unsafe { v.assume_init() }).collect();
        assert_eq!(
            vals,
            vec![0.0, 0.0, 0.0, 2.5, 0.0, 0.0, 5.0, 0.0, 0.0, 7.5, 0.0, 0.0, 10.0, 0.0, 0.0]
        );
    }

    #[test]
    fn ffi_rejects_overlaps_null_misaligned_and_overflow_without_mutating_sentinels() {
        let mut shared = [
            0.0_f64,
            0.0,
            0.0,
            10.0,
            0.0,
            0.0,
            f64::from_bits(SENTINEL_BITS),
        ];
        let mut needed = MaybeUninit::new(SENTINEL_LEN);

        // 1. Input overlaps output (same buffer).
        let rc = unsafe {
            narwhal_pure_core_divide_polyline_v1(
                shared.as_ptr(),
                2,
                3,
                DIVIDE_MODE_COUNT,
                1,
                0.0,
                shared.as_mut_ptr(),
                6,
                needed.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_ABI);
        assert_eq!(unsafe { needed.assume_init() }, SENTINEL_LEN);
        assert_eq!(shared[6].to_bits(), SENTINEL_BITS);

        // 2. Output overlaps out_needed.
        let pts = [0.0_f64, 0.0, 0.0, 10.0, 0.0, 0.0];
        let mut aliased = [MaybeUninit::new(f64::from_bits(SENTINEL_BITS)); 8];
        let rc = unsafe {
            narwhal_pure_core_divide_polyline_v1(
                pts.as_ptr(),
                2,
                3,
                DIVIDE_MODE_COUNT,
                1,
                0.0,
                aliased.as_mut_ptr().cast::<f64>(),
                aliased.len(),
                aliased.as_mut_ptr().cast::<usize>(),
            )
        };
        assert_eq!(rc, ERR_ABI);
        for slot in &aliased {
            assert_eq!(unsafe { slot.assume_init() }.to_bits(), SENTINEL_BITS);
        }

        // 3. Input overlaps out_needed.
        let mut out_buf = [MaybeUninit::new(f64::from_bits(SENTINEL_BITS)); 6];
        let rc = unsafe {
            narwhal_pure_core_divide_polyline_v1(
                shared.as_ptr(),
                2,
                3,
                DIVIDE_MODE_COUNT,
                1,
                0.0,
                out_buf.as_mut_ptr().cast::<f64>(),
                out_buf.len(),
                shared.as_mut_ptr().cast::<usize>(),
            )
        };
        assert_eq!(rc, ERR_ABI);
        for slot in &out_buf {
            assert_eq!(unsafe { slot.assume_init() }.to_bits(), SENTINEL_BITS);
        }

        // 4. Null out_needed, null points with n_points > 0, misaligned out_points, overflow cap.
        let mut needed2 = MaybeUninit::new(SENTINEL_LEN);
        assert_eq!(
            unsafe {
                narwhal_pure_core_divide_polyline_v1(
                    pts.as_ptr(),
                    2,
                    3,
                    DIVIDE_MODE_COUNT,
                    1,
                    0.0,
                    out_buf.as_mut_ptr().cast::<f64>(),
                    6,
                    ptr::null_mut(),
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_divide_polyline_v1(
                    ptr::null(),
                    2,
                    3,
                    DIVIDE_MODE_COUNT,
                    1,
                    0.0,
                    out_buf.as_mut_ptr().cast::<f64>(),
                    6,
                    needed2.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        let misaligned = unsafe { out_buf.as_mut_ptr().cast::<u8>().add(1).cast::<f64>() };
        assert_eq!(
            unsafe {
                narwhal_pure_core_divide_polyline_v1(
                    pts.as_ptr(),
                    2,
                    3,
                    DIVIDE_MODE_COUNT,
                    1,
                    0.0,
                    misaligned,
                    1,
                    needed2.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        let too_large = (isize::MAX as usize / size_of::<f64>()) + 1;
        assert_eq!(
            unsafe {
                narwhal_pure_core_divide_polyline_v1(
                    pts.as_ptr(),
                    2,
                    3,
                    DIVIDE_MODE_COUNT,
                    1,
                    0.0,
                    out_buf.as_mut_ptr().cast::<f64>(),
                    too_large,
                    needed2.as_mut_ptr(),
                )
            },
            ERR_ABI
        );
        assert_eq!(unsafe { needed2.assume_init() }, SENTINEL_LEN);
        for slot in &out_buf {
            assert_eq!(unsafe { slot.assume_init() }.to_bits(), SENTINEL_BITS);
        }
    }

    #[test]
    fn ffi_domain_errors_leave_outputs_untouched() {
        let zero = [1.0_f64, 2.0, 3.0, 1.0, 2.0, 3.0];
        let mut out_buf = [MaybeUninit::new(f64::from_bits(SENTINEL_BITS)); 6];
        let mut needed = MaybeUninit::new(SENTINEL_LEN);
        let rc = unsafe {
            narwhal_pure_core_divide_polyline_v1(
                zero.as_ptr(),
                2,
                3,
                DIVIDE_MODE_COUNT,
                2,
                0.0,
                out_buf.as_mut_ptr().cast::<f64>(),
                out_buf.len(),
                needed.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_ZERO_LENGTH);
        assert_eq!(unsafe { needed.assume_init() }, SENTINEL_LEN);
        for slot in &out_buf {
            assert_eq!(unsafe { slot.assume_init() }.to_bits(), SENTINEL_BITS);
        }
    }
}
