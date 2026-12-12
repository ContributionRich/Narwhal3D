//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-Rust affine 4x4 coordination math: inverse, composition, and
//! similarity admission for exact replay/transform coordination.
//!
//! Row-major 4x4 affine matrices follow the existing `pointdisplay` convention:
//! indices `0..3`, `4..7`, `8..11` store the 3x3 linear block, indices
//! `3, 7, 11` store the translation column, and indices `12..16` must be
//! `[0.0, 0.0, 0.0, 1.0]`.
//!
//! Authority: coordination matrices and classification flags only; existing
//! analytic masters, recipes, and `transform_geometry` remain authoritative.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

/// Operation succeeded and wrote the output buffer.
pub const STATUS_OK: i32 = 0;
/// Valid finite affine matrix is singular (`|det| < SINGULAR_DET_THRESHOLD`).
/// Output buffer is left untouched.
pub const STATUS_SINGULAR: i32 = 1;
/// Invalid, null, misaligned, wrapping, or overlapping FFI pointer.
/// Output buffer is left untouched.
pub const STATUS_INVALID_POINTER: i32 = -1;
/// Non-finite input, non-affine bottom row, or non-finite intermediate/output.
/// Output buffer is left untouched.
pub const STATUS_INVALID_INPUT: i32 = -2;

/// Determinant magnitude below which an affine 3x3 block is treated as singular,
/// matching `narwhal3d/bridge.py::_invert_affine16`.
pub const SINGULAR_DET_THRESHOLD: f64 = 1e-300;

/// Relative Gram-matrix tolerance for similarity admission,
/// matching `narwhal3d/bridge.py::_occt_is_similarity`.
pub const SIMILARITY_REL_TOL: f64 = 1e-12;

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

fn all_finite_16(m: &[f64; 16]) -> bool {
    m.iter().all(|v| v.is_finite())
}

fn is_affine_bottom_row(m: &[f64; 16]) -> bool {
    m[12] == 0.0 && m[13] == 0.0 && m[14] == 0.0 && m[15] == 1.0
}

fn validate_affine16(m: &[f64; 16]) -> Result<(), i32> {
    if !all_finite_16(m) || !is_affine_bottom_row(m) {
        return Err(STATUS_INVALID_INPUT);
    }
    Ok(())
}

/// Invert a finite row-major affine 4x4 matrix.
///
/// Returns:
/// - `Ok(Some(inv))` when the 3x3 linear block is non-singular (`|det| >= 1e-300`)
///   and all intermediate/output values are finite.
/// - `Ok(None)` when `|det| < 1e-300` (explicit no-inverse).
/// - `Err(STATUS_INVALID_INPUT)` when any input is non-finite, the bottom row is
///   not `[0, 0, 0, 1]`, or the computed inverse overflows to a non-finite value.
pub fn invert_affine16(m: &[f64; 16]) -> Result<Option<[f64; 16]>, i32> {
    validate_affine16(m)?;

    let a = [[m[0], m[1], m[2]], [m[4], m[5], m[6]], [m[8], m[9], m[10]]];
    let t = [m[3], m[7], m[11]];

    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
        - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);

    if !det.is_finite() {
        return Err(STATUS_INVALID_INPUT);
    }
    if det.abs() < SINGULAR_DET_THRESHOLD {
        return Ok(None);
    }

    let inv = [
        [
            (a[1][1] * a[2][2] - a[1][2] * a[2][1]) / det,
            (a[2][1] * a[0][2] - a[2][2] * a[0][1]) / det,
            (a[0][1] * a[1][2] - a[0][2] * a[1][1]) / det,
        ],
        [
            (a[1][2] * a[2][0] - a[1][0] * a[2][2]) / det,
            (a[2][2] * a[0][0] - a[2][0] * a[0][2]) / det,
            (a[0][2] * a[1][0] - a[0][0] * a[1][2]) / det,
        ],
        [
            (a[1][0] * a[2][1] - a[1][1] * a[2][0]) / det,
            (a[2][0] * a[0][1] - a[2][1] * a[0][0]) / det,
            (a[0][0] * a[1][1] - a[0][1] * a[1][0]) / det,
        ],
    ];

    let it = [
        -(inv[0][0] * t[0] + inv[0][1] * t[1] + inv[0][2] * t[2]),
        -(inv[1][0] * t[0] + inv[1][1] * t[1] + inv[1][2] * t[2]),
        -(inv[2][0] * t[0] + inv[2][1] * t[1] + inv[2][2] * t[2]),
    ];

    let out = [
        inv[0][0], inv[0][1], inv[0][2], it[0], inv[1][0], inv[1][1], inv[1][2], it[1], inv[2][0],
        inv[2][1], inv[2][2], it[2], 0.0, 0.0, 0.0, 1.0,
    ];

    if !all_finite_16(&out) {
        return Err(STATUS_INVALID_INPUT);
    }
    Ok(Some(out))
}

/// Compose two finite row-major affine 4x4 matrices (`lhs @ rhs`).
///
/// Refuses non-finite inputs, non-affine bottom rows, or non-finite outputs
/// with `Err(STATUS_INVALID_INPUT)`.
pub fn compose_affine16(lhs: &[f64; 16], rhs: &[f64; 16]) -> Result<[f64; 16], i32> {
    validate_affine16(lhs)?;
    validate_affine16(rhs)?;

    let mut out = [0.0_f64; 16];
    for r in 0..3 {
        let row_off = r * 4;
        for c in 0..4 {
            let sum = lhs[row_off] * rhs[c]
                + lhs[row_off + 1] * rhs[4 + c]
                + lhs[row_off + 2] * rhs[8 + c]
                + lhs[row_off + 3] * rhs[12 + c];
            out[row_off + c] = sum;
        }
    }
    out[12] = 0.0;
    out[13] = 0.0;
    out[14] = 0.0;
    out[15] = 1.0;

    if !all_finite_16(&out) {
        return Err(STATUS_INVALID_INPUT);
    }
    Ok(out)
}

/// Classify whether a finite row-major affine 4x4 matrix is a similarity
/// (orthogonal columns of equal non-zero length, including reflections with
/// uniform scale) using the Gram-matrix criterion `|G[i][j] - s^2 delta_ij| <= 1e-12 * s^2`.
///
/// Refuses non-finite inputs, non-affine bottom rows, or non-finite Gram
/// products with `Err(STATUS_INVALID_INPUT)`.
pub fn is_similarity_affine16(m: &[f64; 16]) -> Result<bool, i32> {
    validate_affine16(m)?;

    let cols = [[m[0], m[4], m[8]], [m[1], m[5], m[9]], [m[2], m[6], m[10]]];

    let mut g = [[0.0_f64; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let dot = cols[i][0] * cols[j][0] + cols[i][1] * cols[j][1] + cols[i][2] * cols[j][2];
            if !dot.is_finite() {
                return Err(STATUS_INVALID_INPUT);
            }
            g[i][j] = dot;
        }
    }

    let s2 = (g[0][0] + g[1][1] + g[2][2]) / 3.0;
    if !s2.is_finite() {
        return Err(STATUS_INVALID_INPUT);
    }
    if s2 <= 0.0 {
        return Ok(false);
    }

    let tol = SIMILARITY_REL_TOL * s2;
    if !tol.is_finite() {
        return Err(STATUS_INVALID_INPUT);
    }

    for (i, row) in g.iter().enumerate() {
        for (j, &val) in row.iter().enumerate() {
            let target = if i == j { s2 } else { 0.0 };
            if (val - target).abs() > tol {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Invert a row-major affine 4x4 matrix across the C ABI.
///
/// Status codes:
/// - `0` (`STATUS_OK`): inverse written to `out16` (16 `f64`).
/// - `1` (`STATUS_SINGULAR`): matrix is singular (`|det| < 1e-300`); `out16` untouched.
/// - `-1` (`STATUS_INVALID_POINTER`): null, misaligned, wrapping, or overlapping pointer.
/// - `-2` (`STATUS_INVALID_INPUT`): non-finite entry, non-affine bottom row, or overflow.
///
/// # Safety
/// `mat16` must reference 16 initialized `f64` values; `out16` must reference
/// 16 writable `f64` slots disjoint from `mat16`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_affine_invert_v1(
    mat16: *const f64,
    out16: *mut f64,
) -> i32 {
    if mat16.is_null() || out16.is_null() {
        return STATUS_INVALID_POINTER;
    }
    let Some(mat_slice) = (unsafe { checked_slice(mat16, 16) }) else {
        return STATUS_INVALID_POINTER;
    };
    if !raw_span_is_valid(out16.cast_const(), 16) {
        return STATUS_INVALID_POINTER;
    }
    if ranges_overlap(mat16, 16, out16.cast_const(), 16) {
        return STATUS_INVALID_POINTER;
    }
    let Ok(mat) = <[f64; 16]>::try_from(mat_slice) else {
        return STATUS_INVALID_POINTER;
    };
    match invert_affine16(&mat) {
        Ok(Some(inv)) => {
            unsafe { ptr::copy_nonoverlapping(inv.as_ptr(), out16, 16) };
            STATUS_OK
        }
        Ok(None) => STATUS_SINGULAR,
        Err(code) => code,
    }
}

/// Compose two row-major affine 4x4 matrices (`lhs16 @ rhs16`) across the C ABI.
///
/// `lhs16` and `rhs16` may alias each other (read-only), but neither may
/// overlap `out16`. On error, `out16` is left untouched.
///
/// # Safety
/// `lhs16` and `rhs16` must each reference 16 initialized `f64` values; `out16`
/// must reference 16 writable `f64` slots disjoint from both inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_affine_compose_v1(
    lhs16: *const f64,
    rhs16: *const f64,
    out16: *mut f64,
) -> i32 {
    if lhs16.is_null() || rhs16.is_null() || out16.is_null() {
        return STATUS_INVALID_POINTER;
    }
    let Some(lhs_slice) = (unsafe { checked_slice(lhs16, 16) }) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(rhs_slice) = (unsafe { checked_slice(rhs16, 16) }) else {
        return STATUS_INVALID_POINTER;
    };
    if !raw_span_is_valid(out16.cast_const(), 16) {
        return STATUS_INVALID_POINTER;
    }
    if ranges_overlap(lhs16, 16, out16.cast_const(), 16)
        || ranges_overlap(rhs16, 16, out16.cast_const(), 16)
    {
        return STATUS_INVALID_POINTER;
    }
    let (Ok(lhs), Ok(rhs)) = (
        <[f64; 16]>::try_from(lhs_slice),
        <[f64; 16]>::try_from(rhs_slice),
    ) else {
        return STATUS_INVALID_POINTER;
    };
    match compose_affine16(&lhs, &rhs) {
        Ok(prod) => {
            unsafe { ptr::copy_nonoverlapping(prod.as_ptr(), out16, 16) };
            STATUS_OK
        }
        Err(code) => code,
    }
}

/// Classify whether a row-major affine 4x4 matrix is a similarity across the C ABI.
///
/// Writes `1` or `0` to `out_is_similarity` on `STATUS_OK` (`0`). On error,
/// `out_is_similarity` is left untouched.
///
/// # Safety
/// `mat16` must reference 16 initialized `f64` values; `out_is_similarity` must
/// reference 1 writable `u8` slot disjoint from `mat16`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_affine_is_similarity_v1(
    mat16: *const f64,
    out_is_similarity: *mut u8,
) -> i32 {
    if mat16.is_null() || out_is_similarity.is_null() {
        return STATUS_INVALID_POINTER;
    }
    let Some(mat_slice) = (unsafe { checked_slice(mat16, 16) }) else {
        return STATUS_INVALID_POINTER;
    };
    if !raw_span_is_valid(out_is_similarity.cast_const(), 1) {
        return STATUS_INVALID_POINTER;
    }
    if ranges_overlap(mat16, 16, out_is_similarity.cast_const(), 1) {
        return STATUS_INVALID_POINTER;
    }
    let Ok(mat) = <[f64; 16]>::try_from(mat_slice) else {
        return STATUS_INVALID_POINTER;
    };
    match is_similarity_affine16(&mat) {
        Ok(flag) => {
            unsafe { ptr::write(out_is_similarity, u8::from(flag)) };
            STATUS_OK
        }
        Err(code) => code,
    }
}
