//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Deterministic drag-delta to zoom-factor mapping and camera distance math
//! for interactive `Zoom Dynamic` (#471).
//!
//! OURS (#471): The reference CAD command documentation specifies that holding
//! the left mouse button and dragging up zooms in and dragging down zooms out
//! about the view target, without specifying a pixel rate. We use an
//! exponential mapping:
//!
//!   factor(delta_y_px) = 2^(delta_y_px / ZOOM_DYNAMIC_PIXELS_PER_DOUBLING)
//!
//! with `ZOOM_DYNAMIC_PIXELS_PER_DOUBLING = 200.0`:
//! - `delta_y = 0` -> `factor = 1.0`
//! - `delta_y = +100` -> `factor = sqrt(2) > 1.0` (zoom in)
//! - `delta_y = -100` -> `factor = 1 / sqrt(2)` (exact reciprocal, zoom out)
//! - Strictly monotonically increasing for all in-range finite deltas.
//! - Camera distance to the target shrinks by `factor` (`start_distance / factor`),
//!   while the view target remains unchanged.
use crate::detmath::DetMath;

use std::mem::{align_of, size_of};
use std::ptr;

/// OURS (#471): Vertical drag distance in screen pixels that doubles zoom
/// magnification (halves camera distance to the target).
pub const ZOOM_DYNAMIC_PIXELS_PER_DOUBLING: f64 = 200.0;

/// OURS (#471): Maximum finite drag delta magnitude before clamping so `exp2`
/// cannot overflow to infinity or underflow to zero.
pub const ZOOM_DYNAMIC_MAX_ABS_DELTA_Y: f64 = 20_000.0;

/// OURS (#471): Safe positive lower bound for viewport camera distance.
pub const ZOOM_DYNAMIC_MIN_DISTANCE: f64 = 1e-6;

/// OURS (#471): Safe finite upper bound for viewport camera distance.
pub const ZOOM_DYNAMIC_MAX_DISTANCE: f64 = 1e12;

/// Status code: operation succeeded.
pub const ZOOM_DYNAMIC_OK: i32 = 0;

/// Status code: invalid argument (null/unaligned/overlapping pointer, non-finite
/// value, or non-positive distance).
pub const ZOOM_DYNAMIC_ERR_INVALID: i32 = -1;

/// C ABI result for a single interactive `Zoom Dynamic` drag step.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomDynamicResult {
    pub factor: f64,
    pub new_distance: f64,
    pub target: [f64; 3],
}

/// Map a vertical screen-pixel drag delta (`+` up = zoom in, `-` down = zoom out)
/// to a positive zoom factor.
///
/// Returns `None` for non-finite inputs.
pub fn dynamic_zoom_factor(delta_y_px: f64) -> Option<f64> {
    if !delta_y_px.is_finite() {
        return None;
    }
    let clamped = delta_y_px.clamp(-ZOOM_DYNAMIC_MAX_ABS_DELTA_Y, ZOOM_DYNAMIC_MAX_ABS_DELTA_Y);
    let factor = (clamped / ZOOM_DYNAMIC_PIXELS_PER_DOUBLING).dexp2();
    if factor.is_finite() && factor > 0.0 {
        Some(factor)
    } else {
        None
    }
}

/// Compute the updated camera distance and zoom factor from a starting camera
/// distance and a cumulative vertical pixel drag delta.
///
/// The camera distance shrinks by `factor` (`start_distance / factor`) when
/// dragging up (`delta_y_px > 0`) and grows when dragging down (`delta_y_px < 0`).
pub fn dynamic_zoom_distance(start_distance: f64, delta_y_px: f64) -> Option<(f64, f64)> {
    if !start_distance.is_finite() || start_distance <= 0.0 {
        return None;
    }
    let factor = dynamic_zoom_factor(delta_y_px)?;
    let raw_distance = start_distance / factor;
    if !raw_distance.is_finite() {
        return None;
    }
    let new_distance = raw_distance.clamp(ZOOM_DYNAMIC_MIN_DISTANCE, ZOOM_DYNAMIC_MAX_DISTANCE);
    if new_distance.is_finite() && new_distance > 0.0 {
        Some((new_distance, factor))
    } else {
        None
    }
}

/// Compute a full `Zoom Dynamic` camera step about `target`.
///
/// Validates that `start_distance` is finite and positive, `target` coordinates
/// are finite, and `delta_y_px` is finite. The returned `target` is unchanged.
pub fn dynamic_zoom_step(
    start_distance: f64,
    target: [f64; 3],
    delta_y_px: f64,
) -> Option<ZoomDynamicResult> {
    if !target.iter().all(|v| v.is_finite()) {
        return None;
    }
    let (new_distance, factor) = dynamic_zoom_distance(start_distance, delta_y_px)?;
    Some(ZoomDynamicResult {
        factor,
        new_distance,
        target,
    })
}

fn ptr_is_valid_aligned<T>(p: *const T) -> bool {
    !p.is_null() && (p as usize).is_multiple_of(align_of::<T>())
}

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b.checked_add(b_len) else {
        return true;
    };
    a < b_end && b < a_end
}

/// C ABI: compute the dynamic zoom factor for a vertical drag delta in pixels.
///
/// Returns `0` on success, `-1` on invalid input. Never writes `out_factor` on
/// error.
///
/// # Safety
/// `out_factor` must be non-null, aligned to `align_of::<f64>()`, and writable
/// for one `f64` for the duration of the call.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_zoom_dynamic_factor_v1(
    delta_y_px: f64,
    out_factor: *mut f64,
) -> i32 {
    if !ptr_is_valid_aligned(out_factor) {
        return ZOOM_DYNAMIC_ERR_INVALID;
    }
    let Some(factor) = dynamic_zoom_factor(delta_y_px) else {
        return ZOOM_DYNAMIC_ERR_INVALID;
    };
    // SAFETY: Caller contract plus null/alignment check above guarantees `out_factor`
    // is valid for a single aligned `f64` write.
    unsafe {
        ptr::write(out_factor, factor);
    }
    ZOOM_DYNAMIC_OK
}

/// C ABI: compute a dynamic zoom camera step about `target_in[0..3]`.
///
/// Returns `0` on success, `-1` on invalid input. Never writes `out_result` on
/// error.
///
/// # Safety
/// - `target_in` must be non-null, aligned to `align_of::<f64>()`, and readable
///   for 3 contiguous `f64` values.
/// - `out_result` must be non-null, aligned to `align_of::<ZoomDynamicResult>()`,
///   and writable for one `ZoomDynamicResult`.
/// - The `target_in` and `out_result` byte ranges must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_zoom_dynamic_step_v1(
    start_distance: f64,
    target_in: *const f64,
    delta_y_px: f64,
    out_result: *mut ZoomDynamicResult,
) -> i32 {
    if !ptr_is_valid_aligned(target_in) || !ptr_is_valid_aligned(out_result) {
        return ZOOM_DYNAMIC_ERR_INVALID;
    }
    if ranges_overlap(
        target_in as usize,
        3 * size_of::<f64>(),
        out_result as usize,
        size_of::<ZoomDynamicResult>(),
    ) {
        return ZOOM_DYNAMIC_ERR_INVALID;
    }
    // SAFETY: Caller contract plus null/alignment/non-overlap checks above
    // guarantee `target_in` is readable for 3 `f64` values.
    let target = unsafe {
        [
            ptr::read(target_in),
            ptr::read(target_in.add(1)),
            ptr::read(target_in.add(2)),
        ]
    };
    let Some(res) = dynamic_zoom_step(start_distance, target, delta_y_px) else {
        return ZOOM_DYNAMIC_ERR_INVALID;
    };
    // SAFETY: Caller contract plus null/alignment/non-overlap checks above
    // guarantee `out_result` is writable for one `ZoomDynamicResult`.
    unsafe {
        ptr::write(out_result, res);
    }
    ZOOM_DYNAMIC_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_plus_100_gives_factor_gt_1_and_minus_100_is_reciprocal() {
        let f_pos = dynamic_zoom_factor(100.0).expect("valid +100 px drag");
        let f_neg = dynamic_zoom_factor(-100.0).expect("valid -100 px drag");
        assert!(f_pos > 1.0, "expected factor > 1 for +100 px, got {f_pos}");
        assert!(
            (f_pos - std::f64::consts::SQRT_2).abs() < 1e-12,
            "expected sqrt(2), got {f_pos}"
        );
        assert!(
            (f_neg - 1.0 / f_pos).abs() < 1e-12,
            "expected reciprocal {}, got {f_neg}",
            1.0 / f_pos
        );
        assert!(
            (f_pos * f_neg - 1.0).abs() < 1e-12,
            "product should be 1.0, got {}",
            f_pos * f_neg
        );
    }

    #[test]
    fn zero_delta_is_identity() {
        assert_eq!(dynamic_zoom_factor(0.0), Some(1.0));
        let step = dynamic_zoom_step(146.058, [1.5, -2.25, 3.75], 0.0).expect("valid zero step");
        assert_eq!(step.factor, 1.0);
        assert!((step.new_distance - 146.058).abs() < 1e-12);
        assert_eq!(step.target, [1.5, -2.25, 3.75]);
    }

    #[test]
    fn factor_is_strictly_monotone_increasing() {
        let samples = [
            -1000.0, -400.0, -200.0, -100.0, -10.0, -0.5, 0.0, 0.5, 10.0, 100.0, 200.0, 400.0,
            1000.0,
        ];
        let mut prev = 0.0;
        for &dy in &samples {
            let f = dynamic_zoom_factor(dy).expect("finite delta");
            assert!(
                f > prev,
                "expected strict monotonicity at dy={dy}: {f} <= {prev}"
            );
            prev = f;
        }
    }

    #[test]
    fn perspective_distance_shrinks_by_factor_and_target_is_unchanged() {
        let start_dist = 146.058;
        let target = [12.5, -4.0, 8.25];
        let step = dynamic_zoom_step(start_dist, target, 100.0).expect("valid +100 px step");
        assert!(step.factor > 1.0);
        assert!(step.new_distance < start_dist);
        assert!(
            (step.new_distance - start_dist / step.factor).abs() < 1e-12,
            "distance mismatch: {} vs {}",
            step.new_distance,
            start_dist / step.factor
        );
        assert_eq!(step.target, target);
    }

    #[test]
    fn rejects_invalid_inputs() {
        assert_eq!(dynamic_zoom_factor(f64::NAN), None);
        assert_eq!(dynamic_zoom_factor(f64::INFINITY), None);
        assert_eq!(dynamic_zoom_factor(f64::NEG_INFINITY), None);

        assert_eq!(dynamic_zoom_distance(0.0, 100.0), None);
        assert_eq!(dynamic_zoom_distance(-10.0, 100.0), None);
        assert_eq!(dynamic_zoom_distance(f64::NAN, 100.0), None);
        assert_eq!(dynamic_zoom_distance(f64::INFINITY, 100.0), None);

        assert_eq!(dynamic_zoom_step(100.0, [f64::NAN, 0.0, 0.0], 50.0), None);
        assert_eq!(
            dynamic_zoom_step(100.0, [0.0, f64::INFINITY, 0.0], 50.0),
            None
        );
        assert_eq!(
            dynamic_zoom_step(100.0, [0.0, 0.0, f64::NEG_INFINITY], 50.0),
            None
        );
    }

    #[test]
    fn ffi_factor_and_step_validate_pointers_and_preserve_output_on_error() {
        let sentinel_factor = -999.0_f64;
        let mut out_factor = sentinel_factor;
        // Null output
        assert_eq!(
            unsafe { narwhal_pure_core_zoom_dynamic_factor_v1(100.0, ptr::null_mut()) },
            ZOOM_DYNAMIC_ERR_INVALID
        );
        // NaN input does not overwrite output
        assert_eq!(
            unsafe { narwhal_pure_core_zoom_dynamic_factor_v1(f64::NAN, &mut out_factor) },
            ZOOM_DYNAMIC_ERR_INVALID
        );
        assert_eq!(out_factor, sentinel_factor);
        // Valid call
        assert_eq!(
            unsafe { narwhal_pure_core_zoom_dynamic_factor_v1(100.0, &mut out_factor) },
            ZOOM_DYNAMIC_OK
        );
        assert!((out_factor - std::f64::consts::SQRT_2).abs() < 1e-12);

        // Step FFI checks
        let target = [3.0, 4.0, 5.0];
        let sentinel = ZoomDynamicResult {
            factor: -1.0,
            new_distance: -2.0,
            target: [-3.0, -4.0, -5.0],
        };
        let mut out_res = sentinel;

        // Null pointers
        assert_eq!(
            unsafe {
                narwhal_pure_core_zoom_dynamic_step_v1(100.0, ptr::null(), 100.0, &mut out_res)
            },
            ZOOM_DYNAMIC_ERR_INVALID
        );
        assert_eq!(out_res, sentinel);
        assert_eq!(
            unsafe {
                narwhal_pure_core_zoom_dynamic_step_v1(
                    100.0,
                    target.as_ptr(),
                    100.0,
                    ptr::null_mut(),
                )
            },
            ZOOM_DYNAMIC_ERR_INVALID
        );

        // Unaligned pointer
        let mut unaligned_buf = [0u8; size_of::<ZoomDynamicResult>() + 8];
        let unaligned_ptr = unsafe { unaligned_buf.as_mut_ptr().add(1) as *mut ZoomDynamicResult };
        assert_eq!(
            unsafe {
                narwhal_pure_core_zoom_dynamic_step_v1(100.0, target.as_ptr(), 100.0, unaligned_ptr)
            },
            ZOOM_DYNAMIC_ERR_INVALID
        );

        // Overlapping input/output
        let overlap_in = out_res.target.as_ptr();
        assert_eq!(
            unsafe {
                narwhal_pure_core_zoom_dynamic_step_v1(100.0, overlap_in, 100.0, &mut out_res)
            },
            ZOOM_DYNAMIC_ERR_INVALID
        );
        assert_eq!(out_res, sentinel);

        // Valid step call
        assert_eq!(
            unsafe {
                narwhal_pure_core_zoom_dynamic_step_v1(
                    146.058,
                    target.as_ptr(),
                    100.0,
                    &mut out_res,
                )
            },
            ZOOM_DYNAMIC_OK
        );
        assert!((out_res.factor - std::f64::consts::SQRT_2).abs() < 1e-12);
        assert!((out_res.new_distance - 146.058 / out_res.factor).abs() < 1e-12);
        assert_eq!(out_res.target, target);
    }
}
