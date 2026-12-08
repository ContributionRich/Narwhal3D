//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure option validation and angle resolution for `Revolve`.
//!
//! `OURS:` Policy choices for `status: needs-info` (#52):
//! - `Output` accepts `"Surface"` (default, exact OCCT surface/solid via
//!   `make_revolve`) and refuses `"SubD"` explicitly by name because SubD
//!   geometry creation is not implemented yet.
//! - `SplitAtTangents` defaults to `false` (matching `ExtrudeCrv` / `ExtrudeSrf`)
//!   and refuses `true` explicitly by name because splitting across tangent
//!   joins is not implemented yet.
//! - `Deformable` defaults to `false` (exact surface of revolution) and refuses
//!   `true` explicitly by name rather than silently building an unparameterized
//!   approximation.
//! - `FullCircle` sets the revolution angle to `360.0` degrees (using `0.0`
//!   when no start angle has been supplied yet, or preserving an already
//!   entered start angle).

use crate::{checked_slice, raw_span_is_valid};
use std::mem::{size_of, MaybeUninit};

const OK: i32 = 0;
const ERR_SHORT: i32 = 1;
const ERR_BAD_ANGLE: i32 = 2;
const ERR_INVALID: i32 = -1;

const OPT_OK: i32 = 0;
const OPT_REFUSE_OUTPUT_SUBD: i32 = 1;
const OPT_REFUSE_SPLIT_AT_TANGENTS: i32 = 2;
const OPT_REFUSE_DEFORMABLE: i32 = 3;
const OPT_INVALID_OUTPUT_MODE: i32 = 4;

const MAX_OUTPUT_MODE_LEN: usize = 4096;
const MAX_OUT_ANGLES_CAP: usize = 1024;
const REQUIRED_ANGLE_COUNT: usize = 3;

/// Supported/refused option policy errors for `Revolve`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevolveOptionError {
    OutputSubDUnsupported,
    SplitAtTangentsUnsupported,
    DeformableUnsupported,
    InvalidOutputMode,
}

/// Angle normalization and range errors for `Revolve`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevolveAngleError {
    InvalidStartAngle,
    InvalidRevolutionAngle,
    AngleOverflow,
}

/// Normalized `(start_deg, end_deg, revolution_deg)` tuple for `make_revolve`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RevolveAngles {
    pub start_deg: f64,
    pub end_deg: f64,
    pub revolution_deg: f64,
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

/// Validate `Revolve` `Output`, `SplitAtTangents`, and `Deformable` options.
pub fn validate_revolve_options(
    output_mode: &str,
    split_at_tangents: bool,
    deformable: bool,
) -> Result<(), RevolveOptionError> {
    match output_mode {
        "Surface" => {}
        "SubD" => return Err(RevolveOptionError::OutputSubDUnsupported),
        _ => return Err(RevolveOptionError::InvalidOutputMode),
    }
    if split_at_tangents {
        return Err(RevolveOptionError::SplitAtTangentsUnsupported);
    }
    if deformable {
        return Err(RevolveOptionError::DeformableUnsupported);
    }
    Ok(())
}

/// Normalize and validate `Revolve` start, end, and revolution sweep angles.
pub fn resolve_revolve_angles(
    full_circle: bool,
    start_deg: Option<f64>,
    revolution_deg: Option<f64>,
) -> Result<RevolveAngles, RevolveAngleError> {
    let start = match start_deg {
        Some(value) => {
            if !value.is_finite() {
                return Err(RevolveAngleError::InvalidStartAngle);
            }
            value
        }
        None => 0.0,
    };
    let revolution = if full_circle {
        360.0
    } else {
        let value = revolution_deg.unwrap_or(360.0);
        if !value.is_finite() || value == 0.0 || value.abs() > 360.0 {
            return Err(RevolveAngleError::InvalidRevolutionAngle);
        }
        value
    };
    let end = start + revolution;
    if !end.is_finite() {
        return Err(RevolveAngleError::AngleOverflow);
    }
    Ok(RevolveAngles {
        start_deg: start,
        end_deg: end,
        revolution_deg: revolution,
    })
}

/// Return the ABI version for the `Revolve` options/angle C exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_revolve_options_abi() -> u32 {
    1
}

/// Validate `Revolve` options across the C ABI.
///
/// Returns:
/// - `0`: accepted (`Output=Surface`, `SplitAtTangents=No`, `Deformable=No`)
/// - `1`: `Output=SubD` is unsupported
/// - `2`: `SplitAtTangents=Yes` is unsupported
/// - `3`: `Deformable=Yes` is unsupported
/// - `4`: unrecognized `Output` mode
/// - `-1`: malformed ABI input (null/misaligned/oversized/non-UTF-8 or flag > 1)
///
/// # Safety
/// For non-zero `output_len`, `output_ptr` must reference `output_len`
/// readable UTF-8 bytes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_revolve_validate_option(
    output_ptr: *const u8,
    output_len: usize,
    split_at_tangents: u8,
    deformable: u8,
) -> i32 {
    if output_len > MAX_OUTPUT_MODE_LEN || split_at_tangents > 1 || deformable > 1 {
        return ERR_INVALID;
    }
    let Some(bytes) = (unsafe { checked_slice(output_ptr, output_len) }) else {
        return ERR_INVALID;
    };
    let Ok(output_mode) = std::str::from_utf8(bytes) else {
        return ERR_INVALID;
    };
    match validate_revolve_options(output_mode, split_at_tangents != 0, deformable != 0) {
        Ok(()) => OPT_OK,
        Err(RevolveOptionError::OutputSubDUnsupported) => OPT_REFUSE_OUTPUT_SUBD,
        Err(RevolveOptionError::SplitAtTangentsUnsupported) => OPT_REFUSE_SPLIT_AT_TANGENTS,
        Err(RevolveOptionError::DeformableUnsupported) => OPT_REFUSE_DEFORMABLE,
        Err(RevolveOptionError::InvalidOutputMode) => OPT_INVALID_OUTPUT_MODE,
    }
}

/// Resolve `[start_deg, end_deg, revolution_deg]` across the C ABI.
///
/// Returns:
/// - `0`: success; `*out_len` is `3` and `out_angles[0..3]` receives
///   `[start_deg, end_deg, revolution_deg]`.
/// - `1`: `out_capacity < 3`; `*out_len` receives `3` and `out_angles` is untouched.
/// - `2`: invalid start/revolution angle; neither `out_angles` nor `out_len` is written.
/// - `-1`: malformed ABI input (null/misaligned/overlapping buffers or flag > 1);
///   neither `out_angles` nor `out_len` is written.
///
/// # Safety
/// `out_len` must reference one writable `usize`, `out_angles` must reference
/// `out_capacity` writable `f64` slots (or be null when `out_capacity == 0`), and
/// `out_angles` and `out_len` must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_revolve_resolve_angles(
    full_circle: u8,
    has_start: u8,
    start_deg: f64,
    has_rev: u8,
    rev_deg: f64,
    out_angles: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if full_circle > 1 || has_start > 1 || has_rev > 1 || out_capacity > MAX_OUT_ANGLES_CAP {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_angles.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    if ranges_overlap(
        out_angles.cast_const(),
        out_capacity,
        out_len.cast_const(),
        1,
    ) {
        return ERR_INVALID;
    }

    let resolved = match resolve_revolve_angles(
        full_circle != 0,
        (has_start != 0).then_some(start_deg),
        (has_rev != 0).then_some(rev_deg),
    ) {
        Ok(angles) => angles,
        Err(_) => return ERR_BAD_ANGLE,
    };

    unsafe {
        out_len.write(REQUIRED_ANGLE_COUNT);
    }
    if out_capacity < REQUIRED_ANGLE_COUNT {
        return ERR_SHORT;
    }

    let values = [
        resolved.start_deg,
        resolved.end_deg,
        resolved.revolution_deg,
    ];
    for (idx, value) in values.iter().enumerate() {
        unsafe {
            out_angles.add(idx).write(*value);
        }
    }
    OK
}

// Allow direct uninitialized-buffer verification via `MaybeUninit`.
#[allow(dead_code)]
fn _maybe_uninit_marker(_: MaybeUninit<f64>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_options_accepts_surface_defaults_and_refuses_unsupported() {
        assert_eq!(validate_revolve_options("Surface", false, false), Ok(()));
        assert_eq!(
            validate_revolve_options("SubD", false, false),
            Err(RevolveOptionError::OutputSubDUnsupported)
        );
        assert_eq!(
            validate_revolve_options("Surface", true, false),
            Err(RevolveOptionError::SplitAtTangentsUnsupported)
        );
        assert_eq!(
            validate_revolve_options("Surface", false, true),
            Err(RevolveOptionError::DeformableUnsupported)
        );
        assert_eq!(
            validate_revolve_options("Mesh", false, false),
            Err(RevolveOptionError::InvalidOutputMode)
        );
    }

    #[test]
    fn resolve_angles_handles_defaults_full_circle_and_bounds() {
        assert_eq!(
            resolve_revolve_angles(false, None, None),
            Ok(RevolveAngles {
                start_deg: 0.0,
                end_deg: 360.0,
                revolution_deg: 360.0,
            })
        );
        assert_eq!(
            resolve_revolve_angles(true, None, None),
            Ok(RevolveAngles {
                start_deg: 0.0,
                end_deg: 360.0,
                revolution_deg: 360.0,
            })
        );
        assert_eq!(
            resolve_revolve_angles(true, Some(45.0), Some(90.0)),
            Ok(RevolveAngles {
                start_deg: 45.0,
                end_deg: 405.0,
                revolution_deg: 360.0,
            })
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(90.0), Some(-120.0)),
            Ok(RevolveAngles {
                start_deg: 90.0,
                end_deg: -30.0,
                revolution_deg: -120.0,
            })
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(0.0), Some(0.0)),
            Err(RevolveAngleError::InvalidRevolutionAngle)
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(0.0), Some(-0.0)),
            Err(RevolveAngleError::InvalidRevolutionAngle)
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(0.0), Some(360.1)),
            Err(RevolveAngleError::InvalidRevolutionAngle)
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(0.0), Some(-360.1)),
            Err(RevolveAngleError::InvalidRevolutionAngle)
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(f64::NAN), Some(90.0)),
            Err(RevolveAngleError::InvalidStartAngle)
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(0.0), Some(f64::INFINITY)),
            Err(RevolveAngleError::InvalidRevolutionAngle)
        );
    }

    #[test]
    fn ffi_validate_option_checks_utf8_flags_and_codes() {
        assert_eq!(narwhal_pure_core_revolve_options_abi(), 1);
        let surface = b"Surface";
        let subd = b"SubD";
        let bad_utf8 = [0xff_u8, 0xfe_u8];

        unsafe {
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(surface.as_ptr(), surface.len(), 0, 0),
                OPT_OK
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(subd.as_ptr(), subd.len(), 0, 0),
                OPT_REFUSE_OUTPUT_SUBD
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(surface.as_ptr(), surface.len(), 1, 0),
                OPT_REFUSE_SPLIT_AT_TANGENTS
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(surface.as_ptr(), surface.len(), 0, 1),
                OPT_REFUSE_DEFORMABLE
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(b"Solid".as_ptr(), 5, 0, 0),
                OPT_INVALID_OUTPUT_MODE
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(std::ptr::null(), 1, 0, 0),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(bad_utf8.as_ptr(), bad_utf8.len(), 0, 0),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(surface.as_ptr(), surface.len(), 2, 0),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(surface.as_ptr(), surface.len(), 0, 2),
                ERR_INVALID
            );
        }
    }

    #[test]
    fn ffi_resolve_angles_handles_maybe_uninit_short_ok_and_errors() {
        let mut out = MaybeUninit::<[f64; 3]>::uninit();
        let mut out_len = MaybeUninit::<usize>::uninit();

        let rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                1,
                1,
                30.0,
                0,
                0.0,
                out.as_mut_ptr().cast::<f64>(),
                3,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { out_len.assume_init() }, 3);
        assert_eq!(unsafe { out.assume_init() }, [30.0, 390.0, 360.0]);

        // ERR_SHORT writes needed length without writing into the short uninitialized buffer.
        let mut short_out = [MaybeUninit::<f64>::uninit(); 2];
        let mut short_len = MaybeUninit::<usize>::uninit();
        let short_rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                0,
                1,
                15.0,
                1,
                90.0,
                short_out.as_mut_ptr().cast::<f64>(),
                2,
                short_len.as_mut_ptr(),
            )
        };
        assert_eq!(short_rc, ERR_SHORT);
        assert_eq!(unsafe { short_len.assume_init() }, 3);

        // Zero-capacity size query with null output pointer.
        let mut query_len = MaybeUninit::<usize>::uninit();
        let query_rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                0,
                0,
                0.0,
                0,
                0.0,
                std::ptr::null_mut(),
                0,
                query_len.as_mut_ptr(),
            )
        };
        assert_eq!(query_rc, ERR_SHORT);
        assert_eq!(unsafe { query_len.assume_init() }, 3);

        // ERR_BAD_ANGLE leaves outputs untouched.
        let mut untouched = [42.0_f64; 3];
        let mut untouched_len = 99_usize;
        let bad_angle_rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                0,
                0,
                0.0,
                1,
                0.0,
                untouched.as_mut_ptr(),
                3,
                &mut untouched_len,
            )
        };
        assert_eq!(bad_angle_rc, ERR_BAD_ANGLE);
        assert_eq!(untouched, [42.0_f64; 3]);
        assert_eq!(untouched_len, 99);

        // Overlapping buffers and bad flags return ERR_INVALID without writing.
        let mut shared = [0_usize; 4];
        let overlap_rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                0,
                0,
                0.0,
                0,
                0.0,
                shared.as_mut_ptr().cast::<f64>(),
                1,
                shared.as_mut_ptr(),
            )
        };
        assert_eq!(overlap_rc, ERR_INVALID);
        assert_eq!(shared, [0_usize; 4]);

        let mut ok_len = 77_usize;
        let bad_flag_rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                2,
                0,
                0.0,
                0,
                0.0,
                untouched.as_mut_ptr(),
                3,
                &mut ok_len,
            )
        };
        assert_eq!(bad_flag_rc, ERR_INVALID);
        assert_eq!(ok_len, 77);
    }
}
