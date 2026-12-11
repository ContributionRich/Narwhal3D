//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure rectangular-array (`Array`) unit-cell spacing validation, Enter-default
//! resolution, and CPlane translation-offset math.
//!
//! Reference behavior:
//! "Pick the corners of a rectangle that defines the unit cell (x and y spacing)
//! distance. Pick the height of the unit cell, or press Enter to use the width
//! distance. Or Specify the distances for the x spacing, y spacing, and z spacing."
//!
//! Policy boundaries marked `OURS:`:
//! - Zero spacing (`|s| <= MIN_SPACING_ABS = 1e-12`) is refused by name so
//!   coincident copies are not stacked on top of each other, matching the
//!   `1e-12` threshold already used for picked unit-cell corners.
//! - Negative spacing (`s < 0`) is accepted and arrays along the negative
//!   CPlane axis (`-xaxis`, `-yaxis`, `-zaxis`), matching picked corners toward
//!   `-X` / `-Y`.
//! - Pressing Enter at the `Y` spacing prompt uses `X` spacing (width distance)
//!   when `nx > 1`.
//! - Pressing Enter at the `Z` spacing prompt uses `X` spacing (width distance)
//!   when `nx > 1`, or `Y` spacing (`OURS:`) when `nx == 1` and `ny > 1`.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

const OK: i32 = 0;
const ERR_INVALID: i32 = -1;
const ERR_ZERO_SPACING: i32 = -2;
const ERR_NO_DEFAULT: i32 = -3;
const ERR_BUFFER_TOO_SMALL: i32 = -4;

/// OURS: minimum magnitude for a non-zero spacing, matching the `1e-12`
/// threshold used for picked unit-cell corners in `ArrayLinearCmd`.
pub const MIN_SPACING_ABS: f64 = 1.0e-12;

/// OURS: minimum Euclidean norm below which an active CPlane axis is refused.
pub const AXIS_NORM_TOL: f64 = 1.0e-12;

/// OURS: safety cap on total generated copies per C ABI call to prevent
/// runaway allocations from malformed counts.
pub const MAX_ARRAY_COPIES: usize = 100_000;

/// Spacing prompt axis for [`resolve_default_spacing`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SpacingAxis {
    X = 0,
    Y = 1,
    Z = 2,
}

/// Validation and computation errors for linear rectangular arrays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrayLinearError {
    /// Any count is zero or the total copy count overflows / exceeds [`MAX_ARRAY_COPIES`].
    InvalidCount,
    /// Any input coordinate, spacing, or computed offset is `NaN` or `±Inf`.
    NonFiniteInput,
    /// A required spacing is zero or within [`MIN_SPACING_ABS`] of zero.
    ZeroSpacing,
    /// No Enter default is available for the requested spacing axis.
    NoDefault,
    /// An active CPlane axis vector has norm `<= AXIS_NORM_TOL`.
    DegenerateAxis,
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

fn all_finite(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn axis_is_valid(v: [f64; 3]) -> Result<(), ArrayLinearError> {
    if !all_finite(v) {
        return Err(ArrayLinearError::NonFiniteInput);
    }
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if !len_sq.is_finite() {
        return Err(ArrayLinearError::NonFiniteInput);
    }
    if len_sq.sqrt() <= AXIS_NORM_TOL {
        return Err(ArrayLinearError::DegenerateAxis);
    }
    Ok(())
}

/// Validate a typed or resolved unit-cell spacing distance.
///
/// OURS: refuses `0` (and `|spacing| <= MIN_SPACING_ABS`) so copies do not
/// stack coincidentally; accepts negative spacing to reverse along the axis,
/// matching picked corners toward `-X`/`-Y`.
pub fn validate_spacing(spacing: f64) -> Result<f64, ArrayLinearError> {
    if !spacing.is_finite() {
        return Err(ArrayLinearError::NonFiniteInput);
    }
    if spacing.abs() <= MIN_SPACING_ABS {
        return Err(ArrayLinearError::ZeroSpacing);
    }
    Ok(spacing)
}

/// Resolve the spacing value used when pressing Enter at a spacing prompt.
///
/// - `SpacingAxis::X`: no default (`Err(NoDefault)`).
/// - `SpacingAxis::Y`: requires `ny > 1`; uses `sx` (width distance) when `nx > 1`.
/// - `SpacingAxis::Z`: requires `nz > 1`; uses `sx` (width distance) when `nx > 1`,
///   or `sy` (`OURS:`) when `nx == 1 && ny > 1`.
pub fn resolve_default_spacing(
    nx: u32,
    ny: u32,
    nz: u32,
    axis: SpacingAxis,
    sx: Option<f64>,
    sy: Option<f64>,
) -> Result<f64, ArrayLinearError> {
    if nx == 0 || ny == 0 || nz == 0 {
        return Err(ArrayLinearError::InvalidCount);
    }
    match axis {
        SpacingAxis::X => Err(ArrayLinearError::NoDefault),
        SpacingAxis::Y => {
            if ny <= 1 || nx <= 1 {
                return Err(ArrayLinearError::NoDefault);
            }
            let x = sx.ok_or(ArrayLinearError::NoDefault)?;
            validate_spacing(x)
        }
        SpacingAxis::Z => {
            if nz <= 1 {
                return Err(ArrayLinearError::NoDefault);
            }
            if nx > 1 {
                let x = sx.ok_or(ArrayLinearError::NoDefault)?;
                return validate_spacing(x);
            }
            if ny > 1 {
                let y = sy.ok_or(ArrayLinearError::NoDefault)?;
                return validate_spacing(y);
            }
            Err(ArrayLinearError::NoDefault)
        }
    }
}

/// Compute exact 3D translation offsets for every copy in an `nx × ny × nz`
/// rectangular array along `(xaxis, yaxis, zaxis)` (excluding the original at
/// `(0, 0, 0)`).
pub fn compute_linear_offsets(
    counts: [u32; 3],
    spacings: [f64; 3],
    axes: [[f64; 3]; 3],
) -> Result<Vec<[f64; 3]>, ArrayLinearError> {
    let [nx, ny, nz] = counts;
    let [sx, sy, sz] = spacings;
    let [xaxis, yaxis, zaxis] = axes;
    if nx == 0 || ny == 0 || nz == 0 {
        return Err(ArrayLinearError::InvalidCount);
    }
    let total = (nx as usize)
        .checked_mul(ny as usize)
        .and_then(|v| v.checked_mul(nz as usize))
        .ok_or(ArrayLinearError::InvalidCount)?;
    let copy_count = total - 1;
    if copy_count > MAX_ARRAY_COPIES {
        return Err(ArrayLinearError::InvalidCount);
    }
    if !all_finite(xaxis) || !all_finite(yaxis) || !all_finite(zaxis) {
        return Err(ArrayLinearError::NonFiniteInput);
    }
    let sx_eff = if nx > 1 {
        axis_is_valid(xaxis)?;
        validate_spacing(sx)?
    } else {
        0.0
    };
    let sy_eff = if ny > 1 {
        axis_is_valid(yaxis)?;
        validate_spacing(sy)?
    } else {
        0.0
    };
    let sz_eff = if nz > 1 {
        axis_is_valid(zaxis)?;
        validate_spacing(sz)?
    } else {
        0.0
    };

    let mut offsets = Vec::with_capacity(copy_count);
    for k in 0..nz {
        let fk = k as f64;
        for j in 0..ny {
            let fj = j as f64;
            for i in 0..nx {
                if i == 0 && j == 0 && k == 0 {
                    continue;
                }
                let fi = i as f64;
                let tx = fi * sx_eff * xaxis[0] + fj * sy_eff * yaxis[0] + fk * sz_eff * zaxis[0];
                let ty = fi * sx_eff * xaxis[1] + fj * sy_eff * yaxis[1] + fk * sz_eff * zaxis[1];
                let tz = fi * sx_eff * xaxis[2] + fj * sy_eff * yaxis[2] + fk * sz_eff * zaxis[2];
                let v = [tx, ty, tz];
                if !all_finite(v) {
                    return Err(ArrayLinearError::NonFiniteInput);
                }
                offsets.push(v);
            }
        }
    }
    Ok(offsets)
}

fn error_code(err: ArrayLinearError) -> i32 {
    match err {
        ArrayLinearError::ZeroSpacing => ERR_ZERO_SPACING,
        ArrayLinearError::NoDefault => ERR_NO_DEFAULT,
        ArrayLinearError::InvalidCount
        | ArrayLinearError::NonFiniteInput
        | ArrayLinearError::DegenerateAxis => ERR_INVALID,
    }
}

/// Validate a typed linear-array spacing across the C ABI.
///
/// Returns `0` on success, `-2` on zero spacing, or `-1` on invalid pointer /
/// non-finite value. Leaves `out_spacing` untouched on error.
///
/// # Safety
/// `out_spacing` must be a valid, aligned, writable pointer to one `f64`
/// (may be uninitialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_array_validate_spacing_v1(
    spacing: f64,
    out_spacing: *mut f64,
) -> i32 {
    if out_spacing.is_null() || !raw_span_is_valid(out_spacing, 1) {
        return ERR_INVALID;
    }
    match validate_spacing(spacing) {
        Ok(v) => {
            unsafe {
                ptr::write(out_spacing, v);
            }
            OK
        }
        Err(err) => error_code(err),
    }
}

/// Resolve the Enter-default spacing for an `Array` spacing prompt across the
/// C ABI.
///
/// `axis`: `0` = X, `1` = Y, `2` = Z.
/// `has_sx` / `has_sy`: `0` (absent) or `1` (present).
///
/// Returns `0` on success, `-3` when no default applies, `-2` on zero spacing,
/// or `-1` on invalid arguments/pointer. Leaves `out_spacing` untouched on error.
///
/// # Safety
/// `out_spacing` must be a valid, aligned, writable pointer to one `f64`
/// (may be uninitialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_array_default_spacing_v1(
    nx: u32,
    ny: u32,
    nz: u32,
    axis: u8,
    has_sx: u8,
    sx: f64,
    has_sy: u8,
    sy: f64,
    out_spacing: *mut f64,
) -> i32 {
    if has_sx > 1 || has_sy > 1 || out_spacing.is_null() || !raw_span_is_valid(out_spacing, 1) {
        return ERR_INVALID;
    }
    let spacing_axis = match axis {
        0 => SpacingAxis::X,
        1 => SpacingAxis::Y,
        2 => SpacingAxis::Z,
        _ => return ERR_INVALID,
    };
    let opt_sx = if has_sx == 1 { Some(sx) } else { None };
    let opt_sy = if has_sy == 1 { Some(sy) } else { None };
    match resolve_default_spacing(nx, ny, nz, spacing_axis, opt_sx, opt_sy) {
        Ok(v) => {
            unsafe {
                ptr::write(out_spacing, v);
            }
            OK
        }
        Err(err) => error_code(err),
    }
}

/// Compute linear-array 3D translation offsets across the C ABI (two-pass).
///
/// Pass 1 (size query): pass `out_offsets = NULL` and `out_cap = 0`; `*out_count`
/// receives the number of 3D offset vectors (`nx * ny * nz - 1`) and `0` is
/// returned.
/// Pass 2 (fill): pass `out_offsets` with capacity for at least `out_cap` 3D
/// vectors (`out_cap * 3` doubles). On success, writes `count * 3` doubles to
/// `out_offsets`, writes `count` to `*out_count`, and returns `0`. If
/// `out_cap < count`, writes required `count` to `*out_count`, leaves
/// `out_offsets` untouched, and returns `-4`.
///
/// # Safety
/// `xaxis`, `yaxis`, `zaxis` must each reference 3 initialized `f64` values.
/// `out_count` must be a valid, aligned, writable pointer to one `usize` (may
/// be uninitialized). When `out_offsets` is non-null, it must reference
/// `out_cap * 3` writable `f64` slots (may be uninitialized) disjoint from all
/// input buffers and `out_count`.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_array_linear_offsets_v1(
    nx: u32,
    ny: u32,
    nz: u32,
    sx: f64,
    sy: f64,
    sz: f64,
    xaxis: *const f64,
    yaxis: *const f64,
    zaxis: *const f64,
    out_offsets: *mut f64,
    out_cap: usize,
    out_count: *mut usize,
) -> i32 {
    if xaxis.is_null()
        || yaxis.is_null()
        || zaxis.is_null()
        || out_count.is_null()
        || !raw_span_is_valid(out_count, 1)
    {
        return ERR_INVALID;
    }
    if out_offsets.is_null() && out_cap != 0 {
        return ERR_INVALID;
    }
    if ranges_overlap(out_count, 1, xaxis, 3)
        || ranges_overlap(out_count, 1, yaxis, 3)
        || ranges_overlap(out_count, 1, zaxis, 3)
    {
        return ERR_INVALID;
    }
    if !out_offsets.is_null() {
        let Some(out_floats) = out_cap.checked_mul(3) else {
            return ERR_INVALID;
        };
        if !raw_span_is_valid(out_offsets, out_floats) {
            return ERR_INVALID;
        }
        if ranges_overlap(out_offsets, out_floats, xaxis, 3)
            || ranges_overlap(out_offsets, out_floats, yaxis, 3)
            || ranges_overlap(out_offsets, out_floats, zaxis, 3)
            || ranges_overlap(out_offsets, out_floats, out_count, 1)
        {
            return ERR_INVALID;
        }
    }

    let (Some(xs), Some(ys), Some(zs)) = (
        unsafe { checked_slice(xaxis, 3) },
        unsafe { checked_slice(yaxis, 3) },
        unsafe { checked_slice(zaxis, 3) },
    ) else {
        return ERR_INVALID;
    };

    let offsets = match compute_linear_offsets(
        [nx, ny, nz],
        [sx, sy, sz],
        [
            [xs[0], xs[1], xs[2]],
            [ys[0], ys[1], ys[2]],
            [zs[0], zs[1], zs[2]],
        ],
    ) {
        Ok(v) => v,
        Err(err) => return error_code(err),
    };

    let needed = offsets.len();
    unsafe {
        ptr::write(out_count, needed);
    }
    if out_offsets.is_null() {
        return OK;
    }
    if out_cap < needed {
        return ERR_BUFFER_TOO_SMALL;
    }
    for (idx, v) in offsets.iter().enumerate() {
        let base = idx * 3;
        unsafe {
            ptr::write(out_offsets.add(base), v[0]);
            ptr::write(out_offsets.add(base + 1), v[1]);
            ptr::write(out_offsets.add(base + 2), v[2]);
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    const X_AXIS: [f64; 3] = [1.0, 0.0, 0.0];
    const Y_AXIS: [f64; 3] = [0.0, 1.0, 0.0];
    const Z_AXIS: [f64; 3] = [0.0, 0.0, 1.0];

    #[test]
    fn grid_3x2x1_typed_x5_y7_exact() {
        let offsets =
            compute_linear_offsets([3, 2, 1], [5.0, 7.0, 0.0], [X_AXIS, Y_AXIS, Z_AXIS]).unwrap();
        assert_eq!(offsets.len(), 5);
        let expected = [
            [5.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [0.0, 7.0, 0.0],
            [5.0, 7.0, 0.0],
            [10.0, 7.0, 0.0],
        ];
        for (got, want) in offsets.iter().zip(expected.iter()) {
            for c in 0..3 {
                assert!(
                    (got[c] - want[c]).abs() < 1e-12,
                    "mismatch got={got:?} want={want:?}"
                );
            }
        }
    }

    #[test]
    fn enter_defaults_y_uses_x_and_z_uses_width_or_y_fallback() {
        // Y defaults to X when nx > 1 and ny > 1
        assert_eq!(
            resolve_default_spacing(3, 2, 1, SpacingAxis::Y, Some(5.0), None),
            Ok(5.0)
        );
        // Z defaults to X (width distance) when nx > 1 and nz > 1
        assert_eq!(
            resolve_default_spacing(3, 2, 2, SpacingAxis::Z, Some(5.0), Some(7.0)),
            Ok(5.0)
        );
        // OURS: Z defaults to Y when nx == 1 and ny > 1
        assert_eq!(
            resolve_default_spacing(1, 2, 3, SpacingAxis::Z, None, Some(7.0)),
            Ok(7.0)
        );
        // X has no Enter default; 1x1x3 Z has no Enter default
        assert_eq!(
            resolve_default_spacing(3, 2, 1, SpacingAxis::X, None, None),
            Err(ArrayLinearError::NoDefault)
        );
        assert_eq!(
            resolve_default_spacing(1, 1, 3, SpacingAxis::Z, None, None),
            Err(ArrayLinearError::NoDefault)
        );
    }

    #[test]
    fn zero_spacing_refused_and_negative_spacing_allowed() {
        assert_eq!(validate_spacing(0.0), Err(ArrayLinearError::ZeroSpacing));
        assert_eq!(validate_spacing(-0.0), Err(ArrayLinearError::ZeroSpacing));
        assert_eq!(validate_spacing(1e-13), Err(ArrayLinearError::ZeroSpacing));
        assert_eq!(
            validate_spacing(f64::NAN),
            Err(ArrayLinearError::NonFiniteInput)
        );
        assert_eq!(
            validate_spacing(f64::INFINITY),
            Err(ArrayLinearError::NonFiniteInput)
        );
        assert_eq!(validate_spacing(-5.0), Ok(-5.0));

        let neg = compute_linear_offsets([2, 2, 2], [-3.0, -4.0, -5.0], [X_AXIS, Y_AXIS, Z_AXIS])
            .unwrap();
        assert_eq!(neg.len(), 7);
        assert_eq!(neg[0], [-3.0, 0.0, 0.0]);
        assert_eq!(neg[1], [0.0, -4.0, 0.0]);
        assert_eq!(neg[6], [-3.0, -4.0, -5.0]);
    }

    #[test]
    fn front_cplane_axes_preserved() {
        // FRONT CPlane: xaxis=(1,0,0), yaxis=(0,0,1), zaxis=(0,-1,0)
        let offsets = compute_linear_offsets(
            [3, 2, 2],
            [2.0, 3.0, 4.0],
            [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]],
        )
        .unwrap();
        assert_eq!(offsets.len(), 11);
        assert!(offsets.contains(&[4.0, 0.0, 3.0]));
        assert!(offsets.contains(&[0.0, -4.0, 0.0]));
        assert!(offsets.contains(&[4.0, -4.0, 3.0]));
    }

    #[test]
    fn ffi_maybe_uninit_outputs_and_two_pass_query() {
        let mut out_val = MaybeUninit::<f64>::uninit();
        let rc = unsafe { narwhal_pure_core_array_validate_spacing_v1(5.0, out_val.as_mut_ptr()) };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { out_val.assume_init() }, 5.0);

        let mut out_def = MaybeUninit::<f64>::uninit();
        let rc = unsafe {
            narwhal_pure_core_array_default_spacing_v1(
                3,
                2,
                2,
                2,
                1,
                5.0,
                1,
                7.0,
                out_def.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { out_def.assume_init() }, 5.0);

        // Two-pass offsets with MaybeUninit out_count and out_offsets
        let mut out_count = MaybeUninit::<usize>::uninit();
        let rc_q = unsafe {
            narwhal_pure_core_array_linear_offsets_v1(
                3,
                2,
                1,
                5.0,
                7.0,
                0.0,
                X_AXIS.as_ptr(),
                Y_AXIS.as_ptr(),
                Z_AXIS.as_ptr(),
                ptr::null_mut(),
                0,
                out_count.as_mut_ptr(),
            )
        };
        assert_eq!(rc_q, OK);
        let count = unsafe { out_count.assume_init() };
        assert_eq!(count, 5);

        let mut buf = [MaybeUninit::<f64>::uninit(); 15];
        let mut out_count2 = MaybeUninit::<usize>::uninit();
        let rc_fill = unsafe {
            narwhal_pure_core_array_linear_offsets_v1(
                3,
                2,
                1,
                5.0,
                7.0,
                0.0,
                X_AXIS.as_ptr(),
                Y_AXIS.as_ptr(),
                Z_AXIS.as_ptr(),
                buf.as_mut_ptr().cast::<f64>(),
                5,
                out_count2.as_mut_ptr(),
            )
        };
        assert_eq!(rc_fill, OK);
        assert_eq!(unsafe { out_count2.assume_init() }, 5);
        let vals: Vec<f64> = buf.iter().map(|m| unsafe { m.assume_init() }).collect();
        assert_eq!(
            vals,
            vec![5.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0, 7.0, 0.0, 5.0, 7.0, 0.0, 10.0, 7.0, 0.0]
        );
    }

    #[test]
    fn ffi_null_overlap_and_invalid_args_rejected_without_clobbering() {
        // Null pointers
        assert_eq!(
            unsafe { narwhal_pure_core_array_validate_spacing_v1(5.0, ptr::null_mut()) },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_default_spacing_v1(
                    3,
                    2,
                    1,
                    1,
                    1,
                    5.0,
                    0,
                    0.0,
                    ptr::null_mut(),
                )
            },
            ERR_INVALID
        );

        // Zero spacing does not clobber out_spacing
        let mut sentinel = 123.456_f64;
        assert_eq!(
            unsafe { narwhal_pure_core_array_validate_spacing_v1(0.0, &mut sentinel) },
            ERR_ZERO_SPACING
        );
        assert_eq!(sentinel, 123.456_f64);

        // Invalid axis / flags do not clobber out_spacing
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_default_spacing_v1(
                    3,
                    2,
                    1,
                    9,
                    1,
                    5.0,
                    0,
                    0.0,
                    &mut sentinel,
                )
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_default_spacing_v1(
                    3,
                    2,
                    1,
                    1,
                    2,
                    5.0,
                    0,
                    0.0,
                    &mut sentinel,
                )
            },
            ERR_INVALID
        );
        assert_eq!(sentinel, 123.456_f64);

        // Null inputs / non-zero cap with null out_offsets
        let mut count = 999usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_linear_offsets_v1(
                    3,
                    2,
                    1,
                    5.0,
                    7.0,
                    0.0,
                    ptr::null(),
                    Y_AXIS.as_ptr(),
                    Z_AXIS.as_ptr(),
                    ptr::null_mut(),
                    0,
                    &mut count,
                )
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_linear_offsets_v1(
                    3,
                    2,
                    1,
                    5.0,
                    7.0,
                    0.0,
                    X_AXIS.as_ptr(),
                    Y_AXIS.as_ptr(),
                    Z_AXIS.as_ptr(),
                    ptr::null_mut(),
                    5,
                    &mut count,
                )
            },
            ERR_INVALID
        );
        assert_eq!(count, 999);

        // Buffer too small leaves out_offsets untouched and writes needed count
        let mut small = [77.0_f64; 6];
        let rc_small = unsafe {
            narwhal_pure_core_array_linear_offsets_v1(
                3,
                2,
                1,
                5.0,
                7.0,
                0.0,
                X_AXIS.as_ptr(),
                Y_AXIS.as_ptr(),
                Z_AXIS.as_ptr(),
                small.as_mut_ptr(),
                2,
                &mut count,
            )
        };
        assert_eq!(rc_small, ERR_BUFFER_TOO_SMALL);
        assert_eq!(count, 5);
        assert_eq!(small, [77.0_f64; 6]);

        // Overlapping out_offsets with xaxis rejected without clobbering
        let mut shared = [1.0_f64, 0.0, 0.0, 9.0, 9.0, 9.0];
        let rc_ov = unsafe {
            narwhal_pure_core_array_linear_offsets_v1(
                2,
                1,
                1,
                5.0,
                0.0,
                0.0,
                shared.as_ptr(),
                Y_AXIS.as_ptr(),
                Z_AXIS.as_ptr(),
                shared.as_mut_ptr(),
                2,
                &mut count,
            )
        };
        assert_eq!(rc_ov, ERR_INVALID);
        assert_eq!(shared, [1.0_f64, 0.0, 0.0, 9.0, 9.0, 9.0]);

        // Overlapping out_offsets with out_count rejected
        let mut aligned_buf = [0usize; 8];
        let rc_ov_cnt = unsafe {
            narwhal_pure_core_array_linear_offsets_v1(
                2,
                1,
                1,
                5.0,
                0.0,
                0.0,
                X_AXIS.as_ptr(),
                Y_AXIS.as_ptr(),
                Z_AXIS.as_ptr(),
                aligned_buf.as_mut_ptr().cast::<f64>(),
                1,
                aligned_buf.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ov_cnt, ERR_INVALID);
    }
}
