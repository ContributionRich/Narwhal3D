//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure `SubCrv` (part of a curve) domain/interval normalization, closed-curve
//! seam/wrap planning, and exact NURBS trim C ABI exports.
//!
//! Python owns SDK object picking (`WholeCurvePick`, `r3.Curve.Trim`,
//! `r3.PolyCurve` seam joining) and command prompts; Rust owns all interval
//! normalization, coincidence/out-of-domain validation, closed-curve wrap
//! selection, and NURBS trim math.
//!
//! `OURS:` On closed curves without an explicit side hint (`MODE_SHORTEST`),
//! `SubCrv` selects the shorter parameter-space arc between `t0` and `t1`
//! (preferring the direct `[min, max]` interval on an exact half-span tie, and
//! wrapping across the seam `[max, t_max] + [t_min, min]` when shorter).

use crate::nearest::Nurbs;
use crate::nurbs_trim::Curve as NurbsCurve;
use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

pub const SUBCRV_ABI_VERSION: u32 = 1;

pub const SUBCRV_MODE_SHORTEST: u32 = 0;
pub const SUBCRV_MODE_DIRECT: u32 = 1;
pub const SUBCRV_MODE_WRAP: u32 = 2;
pub const SUBCRV_MODE_SIDE_PARAM: u32 = 3;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_ABI: i32 = -1;
pub const ERR_DOMAIN: i32 = -2;
pub const ERR_OUT_OF_DOMAIN: i32 = -3;
pub const ERR_COINCIDENT: i32 = -4;
pub const ERR_MODE: i32 = -5;

const MAX_CVS: usize = 1 << 20;
const CV_STRIDE: usize = 4;
const REL_PARAM_EPS: f64 = 1e-12;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SubCrvPlan {
    pub wrapped: bool,
    pub count: usize,
    pub intervals: [(f64, f64); 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubCrvError {
    Domain,
    OutOfDomain,
    Coincident,
    Mode,
}

impl SubCrvError {
    pub fn code(self) -> i32 {
        match self {
            Self::Domain => ERR_DOMAIN,
            Self::OutOfDomain => ERR_OUT_OF_DOMAIN,
            Self::Coincident => ERR_COINCIDENT,
            Self::Mode => ERR_MODE,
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

/// Normalize `[t0, t1]` inside `[t_min, t_max]` and plan exact trim interval(s).
///
/// For open curves, returns a single ordered interval `[(lo, hi)]`.
/// For closed curves, handles shortest-arc (`MODE_SHORTEST`), forced direct
/// (`MODE_DIRECT`), forced seam-wrap (`MODE_WRAP`), or side-parameter-guided
/// (`MODE_SIDE_PARAM`) selection, refusing coincident seam picks (`t_min` and
/// `t_max`) and out-of-domain/non-finite parameters explicitly.
#[allow(clippy::too_many_arguments)]
pub fn plan_subcrv(
    t_min: f64,
    t_max: f64,
    t0: f64,
    t1: f64,
    eps: f64,
    closed: bool,
    mode: u32,
    side_t: f64,
) -> Result<SubCrvPlan, SubCrvError> {
    if !t_min.is_finite()
        || !t_max.is_finite()
        || !t0.is_finite()
        || !t1.is_finite()
        || !eps.is_finite()
        || t_max <= t_min
        || eps < 0.0
    {
        return Err(SubCrvError::Domain);
    }
    if mode > SUBCRV_MODE_SIDE_PARAM {
        return Err(SubCrvError::Mode);
    }
    if mode == SUBCRV_MODE_SIDE_PARAM && !side_t.is_finite() {
        return Err(SubCrvError::Domain);
    }

    let span = t_max - t_min;
    if !span.is_finite() || span <= 0.0 {
        return Err(SubCrvError::Domain);
    }
    if t0 < t_min || t0 > t_max || t1 < t_min || t1 > t_max {
        return Err(SubCrvError::OutOfDomain);
    }
    if mode == SUBCRV_MODE_SIDE_PARAM && (side_t < t_min || side_t > t_max) {
        return Err(SubCrvError::OutOfDomain);
    }

    let eff_eps = eps.max(REL_PARAM_EPS * span);
    let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
    let direct_len = hi - lo;

    if !closed {
        if direct_len <= eff_eps {
            return Err(SubCrvError::Coincident);
        }
        match mode {
            SUBCRV_MODE_SHORTEST | SUBCRV_MODE_DIRECT => {}
            SUBCRV_MODE_WRAP => return Err(SubCrvError::Mode),
            SUBCRV_MODE_SIDE_PARAM => {
                if !(lo + eff_eps < side_t && side_t + eff_eps < hi) {
                    return Err(SubCrvError::Mode);
                }
            }
            _ => return Err(SubCrvError::Mode),
        }
        return Ok(SubCrvPlan {
            wrapped: false,
            count: 1,
            intervals: [(lo, hi), (0.0, 0.0)],
        });
    }

    let wrap_len = span - direct_len;
    if direct_len <= eff_eps || wrap_len <= eff_eps {
        return Err(SubCrvError::Coincident);
    }

    let take_wrap = match mode {
        // OURS: On an exact half-span tie (`direct_len == wrap_len`), prefer the
        // direct non-wrapping interval `[lo, hi]` so the result stays a single
        // untrimmed-seam segment when possible.
        SUBCRV_MODE_SHORTEST => wrap_len < direct_len,
        SUBCRV_MODE_DIRECT => false,
        SUBCRV_MODE_WRAP => true,
        SUBCRV_MODE_SIDE_PARAM => {
            let near_lo = (side_t - lo).abs() <= eff_eps
                || (lo - t_min <= eff_eps && (t_max - side_t).abs() <= eff_eps);
            let near_hi = (side_t - hi).abs() <= eff_eps
                || (t_max - hi <= eff_eps && (side_t - t_min).abs() <= eff_eps);
            if near_lo || near_hi {
                return Err(SubCrvError::Mode);
            }
            !(lo < side_t && side_t < hi)
        }
        _ => return Err(SubCrvError::Mode),
    };

    if !take_wrap {
        return Ok(SubCrvPlan {
            wrapped: false,
            count: 1,
            intervals: [(lo, hi), (0.0, 0.0)],
        });
    }

    let has_tail = (t_max - hi) > eff_eps;
    let has_head = (lo - t_min) > eff_eps;
    match (has_tail, has_head) {
        (true, true) => Ok(SubCrvPlan {
            wrapped: true,
            count: 2,
            intervals: [(hi, t_max), (t_min, lo)],
        }),
        (true, false) => Ok(SubCrvPlan {
            wrapped: true,
            count: 1,
            intervals: [(hi, t_max), (0.0, 0.0)],
        }),
        (false, true) => Ok(SubCrvPlan {
            wrapped: true,
            count: 1,
            intervals: [(t_min, lo), (0.0, 0.0)],
        }),
        (false, false) => Err(SubCrvError::Coincident),
    }
}

/// Stable ABI version for the `SubCrv` exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_subcrv_abi_version() -> u32 {
    SUBCRV_ABI_VERSION
}

/// Plan normalized `SubCrv` trim intervals into caller-owned output buffers.
///
/// Writes the required `f64` count (`2` or `4`) to `*out_needed`.
/// Returns:
/// - `0`: success (`out_intervals[..*out_needed]` and `*out_wrapped` written)
/// - `1`: short `out_intervals` capacity (`*out_needed` written; `out_intervals`
///   and `*out_wrapped` untouched)
/// - `-1`: malformed ABI pointers, alignment, or overlap (nothing written)
/// - `-2..-5`: domain / out-of-domain / coincident / mode refusal (nothing written)
///
/// # Safety
/// `out_needed` and `out_wrapped` must each point to one writable aligned slot;
/// when `out_cap > 0`, `out_intervals` must point to `out_cap` writable `f64`
/// slots. All output buffers must be mutually disjoint.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_subcrv_plan(
    t_min: f64,
    t_max: f64,
    t0: f64,
    t1: f64,
    eps: f64,
    closed: u8,
    mode: u32,
    side_t: f64,
    out_intervals: *mut f64,
    out_cap: usize,
    out_needed: *mut usize,
    out_wrapped: *mut u8,
) -> i32 {
    if closed > 1 || out_needed.is_null() || out_wrapped.is_null() {
        return ERR_ABI;
    }
    if !raw_span_is_valid(out_needed.cast_const(), 1)
        || !raw_span_is_valid(out_wrapped.cast_const(), 1)
        || !raw_span_is_valid(out_intervals.cast_const(), out_cap)
    {
        return ERR_ABI;
    }
    if ranges_overlap(out_needed.cast_const(), 1, out_wrapped.cast_const(), 1)
        || ranges_overlap(
            out_needed.cast_const(),
            1,
            out_intervals.cast_const(),
            out_cap,
        )
        || ranges_overlap(
            out_wrapped.cast_const(),
            1,
            out_intervals.cast_const(),
            out_cap,
        )
    {
        return ERR_ABI;
    }

    let plan = match plan_subcrv(t_min, t_max, t0, t1, eps, closed == 1, mode, side_t) {
        Ok(plan) => plan,
        Err(err) => return err.code(),
    };

    let needed = plan.count * 2;
    unsafe { out_needed.write(needed) };
    if out_cap < needed {
        return ERR_SHORT;
    }

    let mut flat = [0.0_f64; 4];
    for (idx, &(a, b)) in plan.intervals[..plan.count].iter().enumerate() {
        flat[2 * idx] = a;
        flat[2 * idx + 1] = b;
    }
    unsafe {
        ptr::copy_nonoverlapping(flat.as_ptr(), out_intervals, needed);
        out_wrapped.write(u8::from(plan.wrapped));
    }
    OK
}

/// Exact openNURBS-compatible NURBS trim across a C ABI boundary.
///
/// Trims the input NURBS curve `(order, knots, cvs, rational)` onto `[t0, t1]`,
/// writing required knot and CV-double counts to `*out_knots_needed` and
/// `*out_cvs_needed`.
/// Returns `0` on success, `1` when either output capacity is short (only the
/// `*_needed` counts are written), `-1` on invalid/overlapping ABI spans, and
/// `-2` when the curve or trim interval is invalid.
///
/// # Safety
/// Input pointers (`knots`, `cvs`) must reference initialized readable spans;
/// `out_knots_needed` and `out_cvs_needed` must each reference one writable
/// aligned `usize`; `out_knots` and `out_cvs` must reference `out_knots_cap`
/// and `out_cvs_cap` writable `f64` slots. All output buffers must be disjoint
/// from all inputs and from each other.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_subcrv_trim_nurbs(
    order: usize,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_count: usize,
    rational: u8,
    t0: f64,
    t1: f64,
    out_knots: *mut f64,
    out_knots_cap: usize,
    out_knots_needed: *mut usize,
    out_cvs: *mut f64,
    out_cvs_cap: usize,
    out_cvs_needed: *mut usize,
) -> i32 {
    if rational > 1
        || cv_count > MAX_CVS
        || out_knots_needed.is_null()
        || out_cvs_needed.is_null()
        || !t0.is_finite()
        || !t1.is_finite()
    {
        return ERR_ABI;
    }
    let Some(cv_doubles) = cv_count.checked_mul(CV_STRIDE) else {
        return ERR_ABI;
    };
    if !raw_span_is_valid(out_knots_needed.cast_const(), 1)
        || !raw_span_is_valid(out_cvs_needed.cast_const(), 1)
        || !raw_span_is_valid(out_knots.cast_const(), out_knots_cap)
        || !raw_span_is_valid(out_cvs.cast_const(), out_cvs_cap)
    {
        return ERR_ABI;
    }
    let Some(in_knots) = (unsafe { checked_slice(knots, knot_count) }) else {
        return ERR_ABI;
    };
    let Some(in_cvs) = (unsafe { checked_slice(cvs, cv_doubles) }) else {
        return ERR_ABI;
    };

    // Check all input-vs-output and output-vs-output overlaps before any read/write.
    let outputs_overlap = ranges_overlap(
        out_knots_needed.cast_const(),
        1,
        out_cvs_needed.cast_const(),
        1,
    ) || ranges_overlap(
        out_knots_needed.cast_const(),
        1,
        out_knots.cast_const(),
        out_knots_cap,
    ) || ranges_overlap(
        out_knots_needed.cast_const(),
        1,
        out_cvs.cast_const(),
        out_cvs_cap,
    ) || ranges_overlap(
        out_cvs_needed.cast_const(),
        1,
        out_knots.cast_const(),
        out_knots_cap,
    ) || ranges_overlap(
        out_cvs_needed.cast_const(),
        1,
        out_cvs.cast_const(),
        out_cvs_cap,
    ) || ranges_overlap(
        out_knots.cast_const(),
        out_knots_cap,
        out_cvs.cast_const(),
        out_cvs_cap,
    );
    let inputs_overlap_outputs =
        ranges_overlap(knots, knot_count, out_knots.cast_const(), out_knots_cap)
            || ranges_overlap(knots, knot_count, out_cvs.cast_const(), out_cvs_cap)
            || ranges_overlap(knots, knot_count, out_knots_needed.cast_const(), 1)
            || ranges_overlap(knots, knot_count, out_cvs_needed.cast_const(), 1)
            || ranges_overlap(cvs, cv_doubles, out_knots.cast_const(), out_knots_cap)
            || ranges_overlap(cvs, cv_doubles, out_cvs.cast_const(), out_cvs_cap)
            || ranges_overlap(cvs, cv_doubles, out_knots_needed.cast_const(), 1)
            || ranges_overlap(cvs, cv_doubles, out_cvs_needed.cast_const(), 1);
    if outputs_overlap || inputs_overlap_outputs {
        return ERR_ABI;
    }

    if Nurbs::new(order, in_knots, in_cvs, rational == 1).is_none() {
        return ERR_DOMAIN;
    }
    let mut curve = NurbsCurve {
        order,
        rational: rational == 1,
        knots: in_knots.to_vec(),
        cvs: in_cvs.to_vec(),
    };
    let (dom_t0, dom_t1) = curve.domain();
    if t0 < dom_t0 || t1 > dom_t1 || t0 >= t1 || !curve.trim(t0, t1) {
        return ERR_DOMAIN;
    }

    let need_knots = curve.knots.len();
    let need_cvs = curve.cvs.len();
    unsafe {
        out_knots_needed.write(need_knots);
        out_cvs_needed.write(need_cvs);
    }
    if out_knots_cap < need_knots || out_cvs_cap < need_cvs {
        return ERR_SHORT;
    }

    unsafe {
        ptr::copy_nonoverlapping(curve.knots.as_ptr(), out_knots, need_knots);
        ptr::copy_nonoverlapping(curve.cvs.as_ptr(), out_cvs, need_cvs);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn open_curve_normalizes_and_refuses_coincident_and_out_of_domain() {
        assert_eq!(
            plan_subcrv(2.0, 10.0, 7.5, 3.0, 0.0, false, SUBCRV_MODE_SHORTEST, 0.0),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(3.0, 7.5), (0.0, 0.0)],
            })
        );
        assert_eq!(
            plan_subcrv(2.0, 10.0, 5.0, 5.0, 0.0, false, SUBCRV_MODE_SHORTEST, 0.0),
            Err(SubCrvError::Coincident)
        );
        assert_eq!(
            plan_subcrv(
                2.0,
                10.0,
                5.0,
                5.0 + 1e-13,
                0.0,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0
            ),
            Err(SubCrvError::Coincident)
        );
        assert_eq!(
            plan_subcrv(2.0, 10.0, 1.99, 5.0, 0.0, false, SUBCRV_MODE_SHORTEST, 0.0),
            Err(SubCrvError::OutOfDomain)
        );
        assert_eq!(
            plan_subcrv(2.0, 10.0, 3.0, 10.01, 0.0, false, SUBCRV_MODE_SHORTEST, 0.0),
            Err(SubCrvError::OutOfDomain)
        );
        assert_eq!(
            plan_subcrv(
                2.0,
                10.0,
                f64::NAN,
                5.0,
                0.0,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0
            ),
            Err(SubCrvError::Domain)
        );
        assert_eq!(
            plan_subcrv(10.0, 2.0, 3.0, 5.0, 0.0, false, SUBCRV_MODE_SHORTEST, 0.0),
            Err(SubCrvError::Domain)
        );
        assert_eq!(
            plan_subcrv(2.0, 10.0, 3.0, 5.0, 0.0, false, SUBCRV_MODE_WRAP, 0.0),
            Err(SubCrvError::Mode)
        );
    }

    #[test]
    fn closed_curve_chooses_shortest_arc_and_wraps_seam() {
        // Domain [0, 8]: direct [1, 3] (len 2) < wrap (len 6)
        assert_eq!(
            plan_subcrv(0.0, 8.0, 3.0, 1.0, 0.0, true, SUBCRV_MODE_SHORTEST, 0.0),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(1.0, 3.0), (0.0, 0.0)],
            })
        );
        // Domain [0, 8]: picks 1 and 7 -> direct len 6, wrap len 2 -> wraps [7, 8] + [0, 1]
        assert_eq!(
            plan_subcrv(0.0, 8.0, 1.0, 7.0, 0.0, true, SUBCRV_MODE_SHORTEST, 0.0),
            Ok(SubCrvPlan {
                wrapped: true,
                count: 2,
                intervals: [(7.0, 8.0), (0.0, 1.0)],
            })
        );
        // Seam-touching wrap: t0=0, t1=7 -> wrap len 1 -> single interval [7, 8]
        assert_eq!(
            plan_subcrv(0.0, 8.0, 0.0, 7.0, 0.0, true, SUBCRV_MODE_SHORTEST, 0.0),
            Ok(SubCrvPlan {
                wrapped: true,
                count: 1,
                intervals: [(7.0, 8.0), (0.0, 0.0)],
            })
        );
        // Seam coincidence: t0=0 and t1=8 represent the exact same seam point -> refuse
        assert_eq!(
            plan_subcrv(0.0, 8.0, 0.0, 8.0, 0.0, true, SUBCRV_MODE_SHORTEST, 0.0),
            Err(SubCrvError::Coincident)
        );
        // Exact tie (len 4 vs 4) -> direct [2, 6]
        assert_eq!(
            plan_subcrv(0.0, 8.0, 2.0, 6.0, 0.0, true, SUBCRV_MODE_SHORTEST, 0.0),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(2.0, 6.0), (0.0, 0.0)],
            })
        );
        // Explicit side parameter chooses direct or wrapped arc
        assert_eq!(
            plan_subcrv(0.0, 8.0, 1.0, 7.0, 0.0, true, SUBCRV_MODE_SIDE_PARAM, 4.0),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(1.0, 7.0), (0.0, 0.0)],
            })
        );
        assert_eq!(
            plan_subcrv(0.0, 8.0, 1.0, 3.0, 0.0, true, SUBCRV_MODE_SIDE_PARAM, 7.5),
            Ok(SubCrvPlan {
                wrapped: true,
                count: 2,
                intervals: [(3.0, 8.0), (0.0, 1.0)],
            })
        );
    }

    #[test]
    fn ffi_plan_handles_maybe_uninit_err_short_ok_and_overlaps() {
        assert_eq!(narwhal_pure_core_subcrv_abi_version(), 1);
        unsafe {
            // ERR_SHORT with uninitialized output buffers
            let mut needed = MaybeUninit::<usize>::uninit();
            let mut wrapped = MaybeUninit::<u8>::uninit();
            let mut out = [MaybeUninit::<f64>::uninit(); 4];
            let rc = narwhal_pure_core_subcrv_plan(
                0.0,
                8.0,
                1.0,
                7.0,
                0.0,
                1,
                SUBCRV_MODE_SHORTEST,
                0.0,
                out.as_mut_ptr().cast::<f64>(),
                2,
                needed.as_mut_ptr(),
                wrapped.as_mut_ptr(),
            );
            assert_eq!(rc, ERR_SHORT);
            assert_eq!(needed.assume_init(), 4);

            // Full OK into MaybeUninit buffers
            let rc = narwhal_pure_core_subcrv_plan(
                0.0,
                8.0,
                1.0,
                7.0,
                0.0,
                1,
                SUBCRV_MODE_SHORTEST,
                0.0,
                out.as_mut_ptr().cast::<f64>(),
                4,
                needed.as_mut_ptr(),
                wrapped.as_mut_ptr(),
            );
            assert_eq!(rc, OK);
            assert_eq!(needed.assume_init(), 4);
            assert_eq!(wrapped.assume_init(), 1);
            let vals = [
                out[0].assume_init(),
                out[1].assume_init(),
                out[2].assume_init(),
                out[3].assume_init(),
            ];
            assert_eq!(vals, [7.0, 8.0, 0.0, 1.0]);

            // Overlapping outputs must be refused without writes
            let mut overlap = [0usize; 2];
            assert_eq!(
                narwhal_pure_core_subcrv_plan(
                    0.0,
                    8.0,
                    1.0,
                    3.0,
                    0.0,
                    0,
                    SUBCRV_MODE_SHORTEST,
                    0.0,
                    out.as_mut_ptr().cast::<f64>(),
                    4,
                    overlap.as_mut_ptr(),
                    overlap.as_mut_ptr().cast::<u8>(),
                ),
                ERR_ABI
            );
            assert_eq!(overlap, [0, 0]);
        }
    }

    #[test]
    fn ffi_trim_nurbs_handles_maybe_uninit_err_short_and_rational_exactness() {
        // Exact rational quarter-circle arc on [0, 1]
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let knots = [0.0, 0.0, 1.0, 1.0];
        let cvs = [1.0, 0.0, 0.0, 1.0, w, w, 0.0, w, 0.0, 1.0, 0.0, 1.0];
        unsafe {
            let mut k_need = MaybeUninit::<usize>::uninit();
            let mut c_need = MaybeUninit::<usize>::uninit();
            let rc = narwhal_pure_core_subcrv_trim_nurbs(
                3,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                3,
                1,
                0.25,
                0.75,
                ptr::null_mut(),
                0,
                k_need.as_mut_ptr(),
                ptr::null_mut(),
                0,
                c_need.as_mut_ptr(),
            );
            assert_eq!(rc, ERR_SHORT);
            let kn = k_need.assume_init();
            let cn = c_need.assume_init();
            let mut out_k = vec![MaybeUninit::<f64>::uninit(); kn];
            let mut out_c = vec![MaybeUninit::<f64>::uninit(); cn];
            let rc = narwhal_pure_core_subcrv_trim_nurbs(
                3,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                3,
                1,
                0.25,
                0.75,
                out_k.as_mut_ptr().cast::<f64>(),
                kn,
                k_need.as_mut_ptr(),
                out_c.as_mut_ptr().cast::<f64>(),
                cn,
                c_need.as_mut_ptr(),
            );
            assert_eq!(rc, OK);
            let got_k: Vec<f64> = out_k.iter().map(|v| v.assume_init()).collect();
            let got_c: Vec<f64> = out_c.iter().map(|v| v.assume_init()).collect();
            let src_eval = Nurbs::new(3, &knots, &cvs, true).unwrap();
            let trim_eval = Nurbs::new(3, &got_k, &got_c, true).unwrap();
            for i in 0..=10 {
                let t = 0.25 + 0.5 * (i as f64 / 10.0);
                let a = src_eval.point(t);
                let b = trim_eval.point(t);
                assert!((0..3).all(|j| (a[j] - b[j]).abs() < 1e-12));
            }
        }
    }
}
