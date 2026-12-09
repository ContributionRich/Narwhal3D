//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure `SubCrv` (part of a curve) domain/interval normalization and closed-curve
//! seam/wrap planning C ABI exports.
//!
//! Python owns SDK object picking/trimming (`WholeCurvePick`, `r3.Curve.Trim`,
//! `r3.PolyCurve` seam joining), exact arc-length integration (`arclength.length_of`),
//! and command prompts; Rust owns all interval normalization, coincidence/out-of-domain
//! validation, and closed-curve shortest-arc / seam-wrap planning.
//!
//! `OURS:` On closed curves without an explicit side hint (`MODE_SHORTEST`),
//! `SubCrv` selects the geometrically shorter arc between `t0` and `t1` using
//! caller-supplied exact arc lengths (preferring the direct `[lo, hi]` interval
//! on an exact or relative-epsilon half-length tie, and wrapping across the seam
//! `[hi, t_max] + [t_min, lo]` when shorter). When arc lengths are omitted
//! (`has_arc_lengths == 0`), it falls back to parameter-span comparison.

use crate::raw_span_is_valid;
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
///
/// When `arc_lengths` is `Some((direct_arc_len, wrap_arc_len))`, `MODE_SHORTEST`
/// compares geometric arc lengths (preferring direct on an exact or
/// relative-epsilon tie) rather than parameter spans.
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
    arc_lengths: Option<(f64, f64)>,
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
    if let Some((d_len, w_len)) = arc_lengths {
        if !d_len.is_finite() || !w_len.is_finite() || d_len < 0.0 || w_len < 0.0 {
            return Err(SubCrvError::Domain);
        }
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
        // OURS: On an exact or relative-epsilon half-length tie, prefer the
        // direct non-wrapping interval `[lo, hi]` so the result stays a single
        // untrimmed-seam segment when possible.
        SUBCRV_MODE_SHORTEST => {
            let (d_metric, w_metric) = match arc_lengths {
                Some((d_len, w_len)) => {
                    let total = d_len + w_len;
                    if !total.is_finite() || total <= 0.0 {
                        return Err(SubCrvError::Domain);
                    }
                    (d_len, w_len)
                }
                None => (direct_len, wrap_len),
            };
            let tie_tol = REL_PARAM_EPS * (d_metric + w_metric);
            w_metric + tie_tol < d_metric
        }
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
/// When `has_arc_lengths == 1`, `direct_arc_len` and `wrap_arc_len` supply the
/// geometric arc lengths of the direct `[lo, hi]` and wrapped `[hi, t_max] + [t_min, lo]`
/// arcs for `MODE_SHORTEST` selection.
/// Returns:
/// - `0`: success (`out_intervals[..*out_needed]` and `*out_wrapped` written)
/// - `1`: short `out_intervals` capacity (`*out_needed` written; `out_intervals`
///   and `*out_wrapped` untouched)
/// - `-1`: malformed ABI pointers, flags, alignment, or overlap (nothing written)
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
    has_arc_lengths: u8,
    direct_arc_len: f64,
    wrap_arc_len: f64,
    out_intervals: *mut f64,
    out_cap: usize,
    out_needed: *mut usize,
    out_wrapped: *mut u8,
) -> i32 {
    if closed > 1 || has_arc_lengths > 1 || out_needed.is_null() || out_wrapped.is_null() {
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

    let arc_lengths = (has_arc_lengths == 1).then_some((direct_arc_len, wrap_arc_len));
    let plan = match plan_subcrv(
        t_min,
        t_max,
        t0,
        t1,
        eps,
        closed == 1,
        mode,
        side_t,
        arc_lengths,
    ) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn open_curve_normalizes_reordered_endpoint_and_negative_domain_picks() {
        // Reversed picks normalize to ascending [lo, hi]
        assert_eq!(
            plan_subcrv(
                2.0,
                10.0,
                7.5,
                3.0,
                0.0,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(3.0, 7.5), (0.0, 0.0)],
            })
        );
        // Full-domain picks on a negative domain
        assert_eq!(
            plan_subcrv(
                -10.0,
                -2.0,
                -2.0,
                -10.0,
                0.0,
                false,
                SUBCRV_MODE_DIRECT,
                0.0,
                None
            ),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(-10.0, -2.0), (0.0, 0.0)],
            })
        );
        // Side-parameter inside open interval succeeds; outside or at endpoint refused
        assert_eq!(
            plan_subcrv(
                0.0,
                10.0,
                2.0,
                8.0,
                0.0,
                false,
                SUBCRV_MODE_SIDE_PARAM,
                5.0,
                None
            ),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(2.0, 8.0), (0.0, 0.0)],
            })
        );
        assert_eq!(
            plan_subcrv(
                0.0,
                10.0,
                2.0,
                8.0,
                0.0,
                false,
                SUBCRV_MODE_SIDE_PARAM,
                1.0,
                None
            ),
            Err(SubCrvError::Mode)
        );
        assert_eq!(
            plan_subcrv(
                0.0,
                10.0,
                2.0,
                8.0,
                0.0,
                false,
                SUBCRV_MODE_SIDE_PARAM,
                2.0,
                None
            ),
            Err(SubCrvError::Mode)
        );
    }

    #[test]
    fn open_curve_refuses_coincident_out_of_domain_invalid_domain_and_bad_modes() {
        assert_eq!(
            plan_subcrv(
                2.0,
                10.0,
                5.0,
                5.0,
                0.0,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::Coincident)
        );
        // Within relative parameter epsilon
        assert_eq!(
            plan_subcrv(
                2.0,
                10.0,
                5.0,
                5.0 + 1e-13,
                0.0,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::Coincident)
        );
        // Custom explicit epsilon threshold
        assert_eq!(
            plan_subcrv(
                0.0,
                10.0,
                5.0,
                5.05,
                0.1,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::Coincident)
        );
        assert!(plan_subcrv(
            0.0,
            10.0,
            5.0,
            5.2,
            0.1,
            false,
            SUBCRV_MODE_SHORTEST,
            0.0,
            None
        )
        .is_ok());
        // Out of domain
        assert_eq!(
            plan_subcrv(
                2.0,
                10.0,
                1.99,
                5.0,
                0.0,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::OutOfDomain)
        );
        assert_eq!(
            plan_subcrv(
                2.0,
                10.0,
                3.0,
                10.01,
                0.0,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::OutOfDomain)
        );
        assert_eq!(
            plan_subcrv(
                2.0,
                10.0,
                3.0,
                7.0,
                0.0,
                false,
                SUBCRV_MODE_SIDE_PARAM,
                11.0,
                None
            ),
            Err(SubCrvError::OutOfDomain)
        );
        // Invalid domains / non-finite / negative eps
        assert_eq!(
            plan_subcrv(
                10.0,
                2.0,
                3.0,
                5.0,
                0.0,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::Domain)
        );
        assert_eq!(
            plan_subcrv(
                2.0,
                2.0,
                2.0,
                2.0,
                0.0,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::Domain)
        );
        assert_eq!(
            plan_subcrv(
                2.0,
                10.0,
                3.0,
                5.0,
                -1e-6,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::Domain)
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
                0.0,
                None
            ),
            Err(SubCrvError::Domain)
        );
        assert_eq!(
            plan_subcrv(
                2.0,
                f64::INFINITY,
                3.0,
                5.0,
                0.0,
                false,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::Domain)
        );
        assert_eq!(
            plan_subcrv(
                2.0,
                10.0,
                3.0,
                5.0,
                0.0,
                false,
                SUBCRV_MODE_SIDE_PARAM,
                f64::NAN,
                None
            ),
            Err(SubCrvError::Domain)
        );
        // Invalid modes on open curve
        assert_eq!(
            plan_subcrv(2.0, 10.0, 3.0, 5.0, 0.0, false, SUBCRV_MODE_WRAP, 0.0, None),
            Err(SubCrvError::Mode)
        );
        assert_eq!(
            plan_subcrv(2.0, 10.0, 3.0, 5.0, 0.0, false, 99, 0.0, None),
            Err(SubCrvError::Mode)
        );
    }

    #[test]
    fn closed_curve_parameter_fallback_chooses_shortest_arc_and_wraps_seam() {
        // Domain [0, 8]: direct [1, 3] (len 2) < wrap (len 6)
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                3.0,
                1.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(1.0, 3.0), (0.0, 0.0)],
            })
        );
        // Domain [0, 8]: picks 1 and 7 -> direct len 6, wrap len 2 -> wraps [7, 8] + [0, 1]
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                1.0,
                7.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Ok(SubCrvPlan {
                wrapped: true,
                count: 2,
                intervals: [(7.0, 8.0), (0.0, 1.0)],
            })
        );
        // Seam-touching wrap at t_min: t0=0, t1=7 -> wrap len 1 -> single interval [7, 8]
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                0.0,
                7.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Ok(SubCrvPlan {
                wrapped: true,
                count: 1,
                intervals: [(7.0, 8.0), (0.0, 0.0)],
            })
        );
        // Seam-touching wrap at t_max: t0=1, t1=8 -> wrap len 1 -> single interval [0, 1]
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                1.0,
                8.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Ok(SubCrvPlan {
                wrapped: true,
                count: 1,
                intervals: [(0.0, 1.0), (0.0, 0.0)],
            })
        );
        // Seam coincidence: t0=0 and t1=8 represent the exact same seam point -> refuse
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                0.0,
                8.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::Coincident)
        );
        // Near-seam coincidence within eps
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                0.02,
                7.98,
                0.05,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Err(SubCrvError::Coincident)
        );
        // Exact tie (len 4 vs 4) -> direct [2, 6]
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                2.0,
                6.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                None
            ),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(2.0, 6.0), (0.0, 0.0)],
            })
        );
    }

    #[test]
    fn closed_curve_uses_true_arc_length_for_non_uniform_parameterization() {
        // Direct parameter span is shorter (2 vs 8), but geometric arc length is longer (90 vs 10):
        // must choose the geometrically shorter wrapped arc.
        assert_eq!(
            plan_subcrv(
                0.0,
                10.0,
                1.0,
                3.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                Some((90.0, 10.0)),
            ),
            Ok(SubCrvPlan {
                wrapped: true,
                count: 2,
                intervals: [(3.0, 10.0), (0.0, 1.0)],
            })
        );
        // Wrap parameter span is shorter (2 vs 8), but geometric arc length is longer (90 vs 10):
        // must choose the geometrically shorter direct arc.
        assert_eq!(
            plan_subcrv(
                0.0,
                10.0,
                1.0,
                9.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                Some((10.0, 90.0)),
            ),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(1.0, 9.0), (0.0, 0.0)],
            })
        );
        // Seam-touching pick where geometric arc length chooses single-piece wrap
        assert_eq!(
            plan_subcrv(
                0.0,
                10.0,
                0.0,
                1.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                Some((15.708, 10.0)),
            ),
            Ok(SubCrvPlan {
                wrapped: true,
                count: 1,
                intervals: [(1.0, 10.0), (0.0, 0.0)],
            })
        );
        // Floating-point near-tie on half-circle prefers direct non-wrapping interval
        let pi = std::f64::consts::PI;
        assert_eq!(
            plan_subcrv(
                0.0,
                2.0 * pi,
                0.0,
                pi,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                Some((pi + 1e-15, pi)),
            ),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(0.0, pi), (0.0, 0.0)],
            })
        );
        // Invalid arc lengths refused explicitly
        assert_eq!(
            plan_subcrv(
                0.0,
                10.0,
                1.0,
                3.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                Some((-1.0, 5.0)),
            ),
            Err(SubCrvError::Domain)
        );
        assert_eq!(
            plan_subcrv(
                0.0,
                10.0,
                1.0,
                3.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                Some((f64::NAN, 5.0)),
            ),
            Err(SubCrvError::Domain)
        );
        assert_eq!(
            plan_subcrv(
                0.0,
                10.0,
                1.0,
                3.0,
                0.0,
                true,
                SUBCRV_MODE_SHORTEST,
                0.0,
                Some((0.0, 0.0)),
            ),
            Err(SubCrvError::Domain)
        );
    }

    #[test]
    fn closed_curve_explicit_modes_direct_wrap_and_side_param() {
        // MODE_DIRECT forces direct even when wrap is shorter
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                1.0,
                7.0,
                0.0,
                true,
                SUBCRV_MODE_DIRECT,
                0.0,
                Some((90.0, 10.0)),
            ),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(1.0, 7.0), (0.0, 0.0)],
            })
        );
        // MODE_WRAP forces wrap even when direct is shorter
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                1.0,
                3.0,
                0.0,
                true,
                SUBCRV_MODE_WRAP,
                0.0,
                Some((10.0, 90.0)),
            ),
            Ok(SubCrvPlan {
                wrapped: true,
                count: 2,
                intervals: [(3.0, 8.0), (0.0, 1.0)],
            })
        );
        // MODE_SIDE_PARAM chooses direct or wrapped side explicitly
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                1.0,
                7.0,
                0.0,
                true,
                SUBCRV_MODE_SIDE_PARAM,
                4.0,
                None
            ),
            Ok(SubCrvPlan {
                wrapped: false,
                count: 1,
                intervals: [(1.0, 7.0), (0.0, 0.0)],
            })
        );
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                1.0,
                3.0,
                0.0,
                true,
                SUBCRV_MODE_SIDE_PARAM,
                7.5,
                None
            ),
            Ok(SubCrvPlan {
                wrapped: true,
                count: 2,
                intervals: [(3.0, 8.0), (0.0, 1.0)],
            })
        );
        // MODE_SIDE_PARAM refuses picks on either endpoint or seam-equivalent endpoint
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                1.0,
                3.0,
                0.0,
                true,
                SUBCRV_MODE_SIDE_PARAM,
                1.0,
                None
            ),
            Err(SubCrvError::Mode)
        );
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                0.0,
                3.0,
                0.0,
                true,
                SUBCRV_MODE_SIDE_PARAM,
                8.0,
                None
            ),
            Err(SubCrvError::Mode)
        );
        assert_eq!(
            plan_subcrv(
                0.0,
                8.0,
                2.0,
                8.0,
                0.0,
                true,
                SUBCRV_MODE_SIDE_PARAM,
                0.0,
                None
            ),
            Err(SubCrvError::Mode)
        );
    }

    #[test]
    fn ffi_plan_handles_maybe_uninit_err_short_ok_and_arc_lengths() {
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
                0,
                0.0,
                0.0,
                out.as_mut_ptr().cast::<f64>(),
                2,
                needed.as_mut_ptr(),
                wrapped.as_mut_ptr(),
            );
            assert_eq!(rc, ERR_SHORT);
            assert_eq!(needed.assume_init(), 4);

            // Full OK into MaybeUninit buffers (parameter fallback)
            let rc = narwhal_pure_core_subcrv_plan(
                0.0,
                8.0,
                1.0,
                7.0,
                0.0,
                1,
                SUBCRV_MODE_SHORTEST,
                0.0,
                0,
                0.0,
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

            // Full OK with geometric arc lengths overriding parameter span
            let rc = narwhal_pure_core_subcrv_plan(
                0.0,
                10.0,
                1.0,
                3.0,
                0.0,
                1,
                SUBCRV_MODE_SHORTEST,
                0.0,
                1,
                90.0,
                10.0,
                out.as_mut_ptr().cast::<f64>(),
                4,
                needed.as_mut_ptr(),
                wrapped.as_mut_ptr(),
            );
            assert_eq!(rc, OK);
            assert_eq!(needed.assume_init(), 4);
            assert_eq!(wrapped.assume_init(), 1);
            assert_eq!(
                [
                    out[0].assume_init(),
                    out[1].assume_init(),
                    out[2].assume_init(),
                    out[3].assume_init(),
                ],
                [3.0, 10.0, 0.0, 1.0]
            );
        }
    }

    #[test]
    fn ffi_plan_refuses_null_invalid_flags_and_overlapping_buffers() {
        unsafe {
            let mut out = [99.0_f64; 4];
            let mut needed = 77usize;
            let mut wrapped = 55u8;

            // Invalid closed flag
            assert_eq!(
                narwhal_pure_core_subcrv_plan(
                    0.0,
                    8.0,
                    1.0,
                    3.0,
                    0.0,
                    2,
                    SUBCRV_MODE_SHORTEST,
                    0.0,
                    0,
                    0.0,
                    0.0,
                    out.as_mut_ptr(),
                    4,
                    &mut needed,
                    &mut wrapped,
                ),
                ERR_ABI
            );
            // Invalid has_arc_lengths flag
            assert_eq!(
                narwhal_pure_core_subcrv_plan(
                    0.0,
                    8.0,
                    1.0,
                    3.0,
                    0.0,
                    1,
                    SUBCRV_MODE_SHORTEST,
                    0.0,
                    2,
                    1.0,
                    1.0,
                    out.as_mut_ptr(),
                    4,
                    &mut needed,
                    &mut wrapped,
                ),
                ERR_ABI
            );
            // Null output pointers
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
                    0,
                    0.0,
                    0.0,
                    ptr::null_mut(),
                    4,
                    &mut needed,
                    &mut wrapped,
                ),
                ERR_ABI
            );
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
                    0,
                    0.0,
                    0.0,
                    out.as_mut_ptr(),
                    4,
                    ptr::null_mut(),
                    &mut wrapped,
                ),
                ERR_ABI
            );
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
                    0,
                    0.0,
                    0.0,
                    out.as_mut_ptr(),
                    4,
                    overlap.as_mut_ptr(),
                    overlap.as_mut_ptr().cast::<u8>(),
                ),
                ERR_ABI
            );
            assert_eq!(overlap, [0, 0]);
            // Verify prior outputs untouched after all refusals
            assert_eq!(out, [99.0; 4]);
            assert_eq!(needed, 77);
            assert_eq!(wrapped, 55);
        }
    }
}
