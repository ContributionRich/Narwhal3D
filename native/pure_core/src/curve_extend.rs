//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure deterministic planning and extension-segment geometry for `Extend`
//! (`Join=Merge`, `Join=Yes`, `Join=No` at either `Start` or `End`).
//!
//! No document geometry is owned here; all FFI slices are validated before
//! forming Rust references and no output is written on error.

use std::mem::MaybeUninit;

const CURVE_EXTEND_ABI_VERSION: u32 = 1;
const DIR_EPS: f64 = 1e-12;
const MAX_ARC_SPAN: f64 = 2.0 * std::f64::consts::PI;

pub const ERR_OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
pub const ERR_DEGENERATE: i32 = -4;
pub const ERR_FULL_TURN: i32 = -5;

pub const END_START: u8 = 0;
pub const END_END: u8 = 1;

pub const JOIN_MERGE: u8 = 0;
pub const JOIN_YES: u8 = 1;
pub const JOIN_NO: u8 = 2;

pub const BUILD_MERGED: u8 = 0;
pub const BUILD_POLYCURVE: u8 = 1;
pub const BUILD_EXTENSION_ONLY: u8 = 2;

/// Output-assembly plan returned by [`plan_extend_output`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtendOutputPlan {
    pub build_mode: u8,
    pub replace_original: bool,
    pub prepend_extension: bool,
}

fn vec3_finite(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize3(v: [f64; 3]) -> Result<[f64; 3], i32> {
    if !vec3_finite(v) {
        return Err(ERR_INVALID);
    }
    let len = dot3(v, v).sqrt();
    if !len.is_finite() || len <= DIR_EPS {
        return Err(ERR_DEGENERATE);
    }
    Ok([v[0] / len, v[1] / len, v[2] / len])
}

fn end_is_valid(end: u8) -> bool {
    end == END_START || end == END_END
}

fn join_mode_is_valid(join_mode: u8) -> bool {
    join_mode == JOIN_MERGE || join_mode == JOIN_YES || join_mode == JOIN_NO
}

/// Decide how `Extend` builds and commits its result for `(end, join_mode)`.
///
/// - `JOIN_MERGE`: merge when geometry matches (else join as `PolyCurve`), replace original.
/// - `JOIN_YES`: build extension segment only and join with untouched original into a `PolyCurve`,
///   replace original.
/// - `JOIN_NO`: build extension segment only and add as a separate curve, keeping original untouched.
/// - `prepend_extension` is `true` when extending `END_START` so the extension precedes the
///   original curve continuously.
pub fn plan_extend_output(end: u8, join_mode: u8) -> Result<ExtendOutputPlan, i32> {
    if !end_is_valid(end) || !join_mode_is_valid(join_mode) {
        return Err(ERR_INVALID);
    }
    let prepend_extension = end == END_START;
    let plan = match join_mode {
        JOIN_MERGE => ExtendOutputPlan {
            build_mode: BUILD_MERGED,
            replace_original: true,
            prepend_extension,
        },
        JOIN_YES => ExtendOutputPlan {
            build_mode: BUILD_POLYCURVE,
            replace_original: true,
            prepend_extension,
        },
        JOIN_NO => ExtendOutputPlan {
            build_mode: BUILD_EXTENSION_ONLY,
            replace_original: false,
            prepend_extension,
        },
        _ => return Err(ERR_INVALID),
    };
    Ok(plan)
}

/// Compute the oriented line extension segment `(seg_start, seg_end)`.
///
/// - For `END_END`, the segment starts at `end_point` and runs outward to `far`.
/// - For `END_START`, the segment starts at `far` and ends at `end_point` so it
///   joins continuously before the original curve.
pub fn line_extension_segment(
    end_point: [f64; 3],
    outward_tangent: [f64; 3],
    length: f64,
    end: u8,
) -> Result<([f64; 3], [f64; 3]), i32> {
    if !end_is_valid(end) || !vec3_finite(end_point) || !length.is_finite() || length <= 0.0 {
        return Err(ERR_INVALID);
    }
    let unit = normalize3(outward_tangent)?;
    let far = [
        end_point[0] + unit[0] * length,
        end_point[1] + unit[1] * length,
        end_point[2] + unit[2] * length,
    ];
    if !vec3_finite(far) {
        return Err(ERR_INVALID);
    }
    if end == END_END {
        Ok((end_point, far))
    } else {
        Ok((far, end_point))
    }
}

/// Compute the angle domain `(lo, hi)` for an arc extension.
///
/// - `JOIN_MERGE`: widens the original arc domain `[a0, a1]` on the requested end.
/// - `JOIN_YES` / `JOIN_NO`: returns the continuation arc domain only (`[a1, a1 + delta]`
///   for `END_END`, `[a0 - delta, a0]` for `END_START`), leaving the original arc untouched.
/// - Refuses extensions whose total span reaches or exceeds `2 * PI` with [`ERR_FULL_TURN`].
pub fn arc_extension_angles(
    radius: f64,
    a0: f64,
    a1: f64,
    length: f64,
    end: u8,
    join_mode: u8,
) -> Result<(f64, f64), i32> {
    if !end_is_valid(end)
        || !join_mode_is_valid(join_mode)
        || !radius.is_finite()
        || !a0.is_finite()
        || !a1.is_finite()
        || a1 <= a0
        || !length.is_finite()
        || length <= 0.0
    {
        return Err(ERR_INVALID);
    }
    if radius <= 0.0 {
        return Err(ERR_DEGENERATE);
    }
    let delta = length / radius;
    let span = (a1 - a0).abs();
    if !delta.is_finite() || !span.is_finite() {
        return Err(ERR_INVALID);
    }
    if span + delta >= MAX_ARC_SPAN {
        return Err(ERR_FULL_TURN);
    }
    let (lo, hi) = match (join_mode, end) {
        (JOIN_MERGE, END_END) => (a0, a1 + delta),
        (JOIN_MERGE, END_START) => (a0 - delta, a1),
        (JOIN_YES | JOIN_NO, END_END) => (a1, a1 + delta),
        (JOIN_YES | JOIN_NO, END_START) => (a0 - delta, a0),
        _ => return Err(ERR_INVALID),
    };
    if !lo.is_finite() || !hi.is_finite() {
        return Err(ERR_INVALID);
    }
    Ok((lo, hi))
}

fn spans_overlap<A, B>(a: *const A, a_len: usize, b: *const B, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_start = a as usize;
    let b_start = b as usize;
    let Some(a_bytes) = a_len.checked_mul(std::mem::size_of::<A>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(std::mem::size_of::<B>()) else {
        return true;
    };
    let Some(a_end) = a_start.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_bytes) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

unsafe fn checked_uninit_slice_mut<'a, T>(
    ptr: *mut T,
    len: usize,
) -> Option<&'a mut [MaybeUninit<T>]> {
    if len == 0 {
        return Some(&mut []);
    }
    if !crate::raw_span_is_valid(ptr.cast_const(), len) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts_mut(ptr.cast::<MaybeUninit<T>>(), len) })
}

#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_curve_extend_abi() -> u32 {
    CURVE_EXTEND_ABI_VERSION
}

/// Plan `Extend` output assembly for `(end, join_mode)`.
///
/// # Safety
/// `out_build_mode`, `out_replace_original`, and `out_prepend_extension` must each
/// point to 1 distinct writable `u8`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_plan_v1(
    end: u8,
    join_mode: u8,
    out_build_mode: *mut u8,
    out_replace_original: *mut u8,
    out_prepend_extension: *mut u8,
) -> i32 {
    if spans_overlap(out_build_mode, 1, out_replace_original, 1)
        || spans_overlap(out_build_mode, 1, out_prepend_extension, 1)
        || spans_overlap(out_replace_original, 1, out_prepend_extension, 1)
    {
        return ERR_INVALID;
    }
    let Some(build_out) = (unsafe { checked_uninit_slice_mut(out_build_mode, 1) }) else {
        return ERR_INVALID;
    };
    let Some(replace_out) = (unsafe { checked_uninit_slice_mut(out_replace_original, 1) }) else {
        return ERR_INVALID;
    };
    let Some(prepend_out) = (unsafe { checked_uninit_slice_mut(out_prepend_extension, 1) }) else {
        return ERR_INVALID;
    };
    match plan_extend_output(end, join_mode) {
        Ok(plan) => {
            build_out[0].write(plan.build_mode);
            replace_out[0].write(u8::from(plan.replace_original));
            prepend_out[0].write(u8::from(plan.prepend_extension));
            ERR_OK
        }
        Err(code) => code,
    }
}

/// Compute oriented line extension segment `(out_start, out_end)`.
///
/// # Safety
/// `end_point` and `outward_tangent` must point to 3 initialized `f64` values;
/// `out_start` and `out_end` must point to 3 writable `f64` values each, disjoint
/// from each other and from the inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_line_segment_v1(
    end_point: *const f64,
    outward_tangent: *const f64,
    length: f64,
    end: u8,
    out_start: *mut f64,
    out_end: *mut f64,
) -> i32 {
    if spans_overlap(end_point, 3, out_start, 3)
        || spans_overlap(end_point, 3, out_end, 3)
        || spans_overlap(outward_tangent, 3, out_start, 3)
        || spans_overlap(outward_tangent, 3, out_end, 3)
        || spans_overlap(out_start, 3, out_end, 3)
    {
        return ERR_INVALID;
    }
    let Some(p) = (unsafe { crate::checked_slice(end_point, 3) }) else {
        return ERR_INVALID;
    };
    let Some(t) = (unsafe { crate::checked_slice(outward_tangent, 3) }) else {
        return ERR_INVALID;
    };
    let Some(s_out) = (unsafe { checked_uninit_slice_mut(out_start, 3) }) else {
        return ERR_INVALID;
    };
    let Some(e_out) = (unsafe { checked_uninit_slice_mut(out_end, 3) }) else {
        return ERR_INVALID;
    };
    match line_extension_segment([p[0], p[1], p[2]], [t[0], t[1], t[2]], length, end) {
        Ok((s, e)) => {
            for i in 0..3 {
                s_out[i].write(s[i]);
                e_out[i].write(e[i]);
            }
            ERR_OK
        }
        Err(code) => code,
    }
}

/// Compute arc extension angle domain `(out_lo, out_hi)`.
///
/// # Safety
/// `out_lo` and `out_hi` must point to 1 distinct writable `f64` each.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_arc_angles_v1(
    radius: f64,
    a0: f64,
    a1: f64,
    length: f64,
    end: u8,
    join_mode: u8,
    out_lo: *mut f64,
    out_hi: *mut f64,
) -> i32 {
    if spans_overlap(out_lo, 1, out_hi, 1) {
        return ERR_INVALID;
    }
    let Some(lo_out) = (unsafe { checked_uninit_slice_mut(out_lo, 1) }) else {
        return ERR_INVALID;
    };
    let Some(hi_out) = (unsafe { checked_uninit_slice_mut(out_hi, 1) }) else {
        return ERR_INVALID;
    };
    match arc_extension_angles(radius, a0, a1, length, end, join_mode) {
        Ok((lo, hi)) => {
            lo_out[0].write(lo);
            hi_out[0].write(hi);
            ERR_OK
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[test]
    fn plan_covers_all_join_modes_and_ends() {
        assert_eq!(
            plan_extend_output(END_END, JOIN_MERGE),
            Ok(ExtendOutputPlan {
                build_mode: BUILD_MERGED,
                replace_original: true,
                prepend_extension: false,
            })
        );
        assert_eq!(
            plan_extend_output(END_START, JOIN_MERGE),
            Ok(ExtendOutputPlan {
                build_mode: BUILD_MERGED,
                replace_original: true,
                prepend_extension: true,
            })
        );
        assert_eq!(
            plan_extend_output(END_END, JOIN_YES),
            Ok(ExtendOutputPlan {
                build_mode: BUILD_POLYCURVE,
                replace_original: true,
                prepend_extension: false,
            })
        );
        assert_eq!(
            plan_extend_output(END_START, JOIN_YES),
            Ok(ExtendOutputPlan {
                build_mode: BUILD_POLYCURVE,
                replace_original: true,
                prepend_extension: true,
            })
        );
        assert_eq!(
            plan_extend_output(END_END, JOIN_NO),
            Ok(ExtendOutputPlan {
                build_mode: BUILD_EXTENSION_ONLY,
                replace_original: false,
                prepend_extension: false,
            })
        );
        assert_eq!(
            plan_extend_output(END_START, JOIN_NO),
            Ok(ExtendOutputPlan {
                build_mode: BUILD_EXTENSION_ONLY,
                replace_original: false,
                prepend_extension: true,
            })
        );
        assert_eq!(plan_extend_output(2, JOIN_YES), Err(ERR_INVALID));
        assert_eq!(plan_extend_output(END_END, 3), Err(ERR_INVALID));
    }

    #[test]
    fn line_extension_orients_end_and_start_segments() {
        let (s, e) = line_extension_segment([10.0, 0.0, 0.0], [2.0, 0.0, 0.0], 5.0, END_END)
            .expect("end extension");
        assert_eq!(s, [10.0, 0.0, 0.0]);
        assert!((e[0] - 15.0).abs() < 1e-12 && e[1].abs() < 1e-12 && e[2].abs() < 1e-12);

        let (s2, e2) = line_extension_segment([0.0, 0.0, 0.0], [-1.0, 0.0, 0.0], 5.0, END_START)
            .expect("start extension");
        assert!((s2[0] + 5.0).abs() < 1e-12 && s2[1].abs() < 1e-12 && s2[2].abs() < 1e-12);
        assert_eq!(e2, [0.0, 0.0, 0.0]);

        assert_eq!(
            line_extension_segment([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], 5.0, END_END),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            line_extension_segment([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 0.0, END_END),
            Err(ERR_INVALID)
        );
        assert_eq!(
            line_extension_segment([f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], 5.0, END_END),
            Err(ERR_INVALID)
        );
        assert_eq!(
            line_extension_segment([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 5.0, 9),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn arc_extension_angles_cover_merge_yes_no_and_full_turn() {
        let half_pi = std::f64::consts::FRAC_PI_2;
        let (lo_m, hi_m) =
            arc_extension_angles(2.0, 0.0, half_pi, 1.0, END_END, JOIN_MERGE).unwrap();
        assert!((lo_m - 0.0).abs() < 1e-12 && (hi_m - (half_pi + 0.5)).abs() < 1e-12);

        let (lo_y, hi_y) = arc_extension_angles(2.0, 0.0, half_pi, 1.0, END_END, JOIN_YES).unwrap();
        assert!((lo_y - half_pi).abs() < 1e-12 && (hi_y - (half_pi + 0.5)).abs() < 1e-12);

        let (lo_n, hi_n) =
            arc_extension_angles(2.0, 0.0, half_pi, 1.0, END_START, JOIN_NO).unwrap();
        assert!((lo_n + 0.5).abs() < 1e-12 && hi_n.abs() < 1e-12);

        assert_eq!(
            arc_extension_angles(1.0, 0.0, std::f64::consts::PI, 4.0, END_END, JOIN_YES),
            Err(ERR_FULL_TURN)
        );
        assert_eq!(
            arc_extension_angles(0.0, 0.0, 1.0, 1.0, END_END, JOIN_YES),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            arc_extension_angles(1.0, 0.0, 1.0, -1.0, END_END, JOIN_YES),
            Err(ERR_INVALID)
        );
        assert_eq!(
            arc_extension_angles(1.0, 1.0, 1.0, 0.5, END_END, JOIN_YES),
            Err(ERR_INVALID)
        );
        assert_eq!(
            arc_extension_angles(1.0, 2.0, 1.0, 0.5, END_END, JOIN_YES),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn c_abi_maybe_uninit_null_overlap_and_invalid_args() {
        assert_eq!(narwhal_pure_core_curve_extend_abi(), 1);

        // MaybeUninit outputs for plan_v1
        let mut b = MaybeUninit::<u8>::uninit();
        let mut r = MaybeUninit::<u8>::uninit();
        let mut p = MaybeUninit::<u8>::uninit();
        let rc = unsafe {
            narwhal_pure_core_extend_plan_v1(
                END_START,
                JOIN_YES,
                b.as_mut_ptr(),
                r.as_mut_ptr(),
                p.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_OK);
        assert_eq!(unsafe { b.assume_init() }, BUILD_POLYCURVE);
        assert_eq!(unsafe { r.assume_init() }, 1);
        assert_eq!(unsafe { p.assume_init() }, 1);

        // Null and overlap rejections for plan_v1
        let mut sentinel_b = 77u8;
        let mut sentinel_r = 88u8;
        let mut sentinel_p = 99u8;
        assert_eq!(
            unsafe {
                narwhal_pure_core_extend_plan_v1(
                    END_END,
                    JOIN_YES,
                    ptr::null_mut(),
                    &mut sentinel_r,
                    &mut sentinel_p,
                )
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_extend_plan_v1(
                    END_END,
                    JOIN_YES,
                    &mut sentinel_b,
                    &mut sentinel_b,
                    &mut sentinel_p,
                )
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_extend_plan_v1(
                    9,
                    JOIN_YES,
                    &mut sentinel_b,
                    &mut sentinel_r,
                    &mut sentinel_p,
                )
            },
            ERR_INVALID
        );
        assert_eq!((sentinel_b, sentinel_r, sentinel_p), (77, 88, 99));

        // MaybeUninit, null, and overlap for line_segment_v1
        let pt = [10.0_f64, 0.0, 0.0];
        let tan = [1.0_f64, 0.0, 0.0];
        let mut out_s = [MaybeUninit::<f64>::uninit(); 3];
        let mut out_e = [MaybeUninit::<f64>::uninit(); 3];
        let rc_line = unsafe {
            narwhal_pure_core_extend_line_segment_v1(
                pt.as_ptr(),
                tan.as_ptr(),
                5.0,
                END_END,
                out_s.as_mut_ptr().cast::<f64>(),
                out_e.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_line, ERR_OK);
        assert_eq!(unsafe { out_s[0].assume_init() }, 10.0);
        assert_eq!(unsafe { out_e[0].assume_init() }, 15.0);

        let mut alias = [1.0_f64, 2.0, 3.0];
        let mut other = [4.0_f64, 5.0, 6.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_extend_line_segment_v1(
                    alias.as_ptr(),
                    tan.as_ptr(),
                    5.0,
                    END_END,
                    alias.as_mut_ptr(),
                    other.as_mut_ptr(),
                )
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_extend_line_segment_v1(
                    pt.as_ptr(),
                    tan.as_ptr(),
                    5.0,
                    END_END,
                    alias.as_mut_ptr(),
                    alias.as_mut_ptr(),
                )
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_extend_line_segment_v1(
                    ptr::null(),
                    tan.as_ptr(),
                    5.0,
                    END_END,
                    alias.as_mut_ptr(),
                    other.as_mut_ptr(),
                )
            },
            ERR_INVALID
        );
        assert_eq!(alias, [1.0, 2.0, 3.0]);
        assert_eq!(other, [4.0, 5.0, 6.0]);

        // MaybeUninit, null, and overlap for arc_angles_v1
        let mut out_lo = MaybeUninit::<f64>::uninit();
        let mut out_hi = MaybeUninit::<f64>::uninit();
        let rc_arc = unsafe {
            narwhal_pure_core_extend_arc_angles_v1(
                2.0,
                0.0,
                1.0,
                1.0,
                END_END,
                JOIN_NO,
                out_lo.as_mut_ptr(),
                out_hi.as_mut_ptr(),
            )
        };
        assert_eq!(rc_arc, ERR_OK);
        assert!((unsafe { out_lo.assume_init() } - 1.0).abs() < 1e-12);
        assert!((unsafe { out_hi.assume_init() } - 1.5).abs() < 1e-12);

        let mut same = 42.0_f64;
        assert_eq!(
            unsafe {
                narwhal_pure_core_extend_arc_angles_v1(
                    2.0, 0.0, 1.0, 1.0, END_END, JOIN_YES, &mut same, &mut same,
                )
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_extend_arc_angles_v1(
                    2.0,
                    0.0,
                    1.0,
                    1.0,
                    END_END,
                    JOIN_YES,
                    ptr::null_mut(),
                    &mut same,
                )
            },
            ERR_INVALID
        );
        assert_eq!(same, 42.0);
    }
}
