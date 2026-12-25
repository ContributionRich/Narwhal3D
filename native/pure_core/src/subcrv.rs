//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure `SubCrv` (part of a curve) domain/interval normalization, closed-curve
//! exact arc-length measurement, point-to-curve projection, seam/wrap planning,
//! and preview sampling C ABI exports.
//!
//! Python owns only SDK object picking/trimming (`WholeCurvePick`, `r3.Curve.Trim`,
//! `r3.PolyCurve` seam joining) and command prompts; Rust owns interval
//! normalization, coincidence/out-of-domain validation, exact curve-record
//! closest-point projection (reusing `nearest_record`), exact closed-curve
//! arc-length integration (reusing `arclength` + `planar_area::gauss_legendre`),
//! closed-curve shortest-arc / seam-wrap planning, and preview point sampling.
//!
//! `OURS:` On closed curves without an explicit side hint (`MODE_SHORTEST`),
//! `SubCrv` selects the geometrically shorter arc between `t0` and `t1` using
//! exact arc lengths (preferring the direct `[lo, hi]` interval on an exact or
//! relative-epsilon half-length tie, and wrapping across the seam
//! `[hi, t_max] + [t_min, lo]` when shorter). When arc lengths are omitted in
//! the raw parameter-only export (`has_arc_lengths == 0`), it falls back to
//! parameter-span comparison.
#[cfg(test)]
use crate::detmath::DetMath;

use crate::arclength::{integrate_speed_spans, GL_ORDER};
use crate::nearest_record::{search_shape_targets, shape_from_record, Eval, Shape};
use crate::planar_area::gauss_legendre;
use crate::raw_span_is_valid;
use std::mem::size_of;
use std::ptr;
use std::sync::OnceLock;

pub const SUBCRV_ABI_VERSION: u32 = 1;

pub const SUBCRV_MODE_SHORTEST: u32 = 0;
pub const SUBCRV_MODE_DIRECT: u32 = 1;
pub const SUBCRV_MODE_WRAP: u32 = 2;
pub const SUBCRV_MODE_SIDE_PARAM: u32 = 3;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_NOT_RECOGNISED: i32 = 2;
pub const ERR_ABI: i32 = -1;
pub const ERR_DOMAIN: i32 = -2;
pub const ERR_OUT_OF_DOMAIN: i32 = -3;
pub const ERR_COINCIDENT: i32 = -4;
pub const ERR_MODE: i32 = -5;

const REL_PARAM_EPS: f64 = 1e-12;
const MAX_PREVIEW_SAMPLES: usize = 4096;

fn gl_rule() -> &'static (Vec<f64>, Vec<f64>) {
    static RULE: OnceLock<(Vec<f64>, Vec<f64>)> = OnceLock::new();
    RULE.get_or_init(|| gauss_legendre(GL_ORDER))
}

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

/// One NURBS curve's `(knots, homogeneous cvs)` on openNURBS conventions.
pub type CurveData = (Vec<f64>, Vec<f64>);

/// The exact part of a curve that runs from `from` to `to` (`ExtractSubCrv`, #1206), with
/// the curve's own degree and weights. An open curve gives the part between them in either
/// order. A closed curve is followed in its own direction, across the seam when `to` comes
/// before `from`; the seam then becomes a knot of full multiplicity, so nothing is refitted.
/// Knots and control points as [`crate::nurbs_trim::trimmed`]; `Domain` also covers curve
/// data that cannot be cut.
pub fn extract(
    order: usize,
    rational: bool,
    knots: &[f64],
    cvs: &[f64],
    closed: bool,
    from: f64,
    to: f64,
) -> Result<CurveData, SubCrvError> {
    let count = cvs.len() / 4;
    if order < 2
        || count < order
        || !cvs.len().is_multiple_of(4)
        || knots.len() != order + count - 2
    {
        return Err(SubCrvError::Domain);
    }
    let mode = if closed && to < from {
        SUBCRV_MODE_WRAP
    } else {
        SUBCRV_MODE_DIRECT
    };
    let domain = (knots[order - 2], knots[count - 1]);
    let plan = plan_subcrv(domain.0, domain.1, from, to, 0.0, closed, mode, 0.0, None)?;
    let cut = |(a, b): (f64, f64)| {
        crate::nurbs_trim::trimmed(order, rational, knots, cvs, a, b).ok_or(SubCrvError::Domain)
    };
    let (mut k, mut c) = cut(plan.intervals[0])?;
    if plan.count == 2 {
        let (head_knots, head) = cut(plan.intervals[1])?;
        // Scaling every homogeneous coordinate keeps the shape and makes the weights meet.
        let scale = c[c.len() - 1] / head[3];
        if !scale.is_finite() || scale <= 0.0 {
            return Err(SubCrvError::Domain);
        }
        let shift = domain.1 - domain.0;
        k.extend(head_knots[order - 1..].iter().map(|t| t + shift));
        c.extend(head[4..].iter().map(|v| v * scale));
    }
    Ok((k, c))
}

/// What is left of a curve after the part from `from` to `to` is removed (`DeleteSubCrv`),
/// each piece exact with the curve's own degree and weights. An open curve loses the part
/// between the two parameters, in either order, and keeps up to two pieces: the one before
/// it and the one after it. A closed curve loses the part that runs in its own direction
/// from `from` to `to` and keeps the one piece from `to` round to `from`. `Coincident` when
/// the two are the same, and `Domain` when nothing would be left or the data cannot be cut.
pub fn delete(
    order: usize,
    rational: bool,
    knots: &[f64],
    cvs: &[f64],
    closed: bool,
    from: f64,
    to: f64,
) -> Result<Vec<CurveData>, SubCrvError> {
    let count = cvs.len() / 4;
    if order < 2 || count < order || knots.len() != order + count - 2 {
        return Err(SubCrvError::Domain);
    }
    if !from.is_finite() || !to.is_finite() {
        return Err(SubCrvError::OutOfDomain);
    }
    if from == to {
        return Err(SubCrvError::Coincident);
    }
    if closed {
        return Ok(vec![extract(
            order, rational, knots, cvs, closed, to, from,
        )?]);
    }
    let (t0, t1) = (knots[order - 2], knots[count - 1]);
    let (lo, hi) = (from.min(to), from.max(to));
    if lo < t0 || hi > t1 {
        return Err(SubCrvError::OutOfDomain);
    }
    let mut kept = Vec::new();
    if lo > t0 {
        kept.push(extract(order, rational, knots, cvs, false, t0, lo)?);
    }
    if hi < t1 {
        kept.push(extract(order, rational, knots, cvs, false, hi, t1)?);
    }
    if kept.is_empty() {
        return Err(SubCrvError::Domain);
    }
    Ok(kept)
}

/// The parameter `length` along the curve from `from`, in the curve's own direction (across
/// the seam of a closed curve), found by bisection on the exact-to-tolerance arc length of
/// the part from `from`. OURS: the search stops when the parameter interval is below 1e-14
/// of the domain. `OutOfDomain` when the length is not positive or runs past the curve's end
/// (a closed curve: its whole length).
pub fn parameter_at_length(
    order: usize,
    rational: bool,
    knots: &[f64],
    cvs: &[f64],
    closed: bool,
    from: f64,
    length: f64,
) -> Result<f64, SubCrvError> {
    let count = cvs.len() / 4;
    if order < 2 || count < order || knots.len() != order + count - 2 {
        return Err(SubCrvError::Domain);
    }
    let (t0, t1) = (knots[order - 2], knots[count - 1]);
    if !(t0..=t1).contains(&from) || !length.is_finite() || length <= 0.0 {
        return Err(SubCrvError::OutOfDomain);
    }
    let period = t1 - t0;
    let wrap = |s: f64| {
        if from + s > t1 {
            from + s - period
        } else {
            from + s
        }
    };
    let part = |s: f64| -> Result<f64, SubCrvError> {
        let (k, c) = extract(order, rational, knots, cvs, closed, from, wrap(s))?;
        crate::arclength::nurbs_curve_length(order, &k, &c, rational)
            .map_err(|_| SubCrvError::Domain)
    };
    // The longest part there is: to the end, or (closed) all the way round but a sliver.
    let mut hi = if closed {
        period * (1.0 - 4.0 * REL_PARAM_EPS)
    } else {
        t1 - from
    };
    if hi <= 0.0 || part(hi)? < length {
        return Err(SubCrvError::OutOfDomain);
    }
    let mut lo = 0.0;
    while hi - lo > period * 1e-14 {
        let mid = 0.5 * (lo + hi);
        if mid <= lo || mid >= hi {
            break;
        }
        if part(mid)? < length {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(wrap(hi))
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

/// Exact arc length of an evaluated openNURBS curve shape on `[a, b]`, reusing
/// `arclength::integrate_speed_spans` and `planar_area::gauss_legendre`.
pub(crate) fn shape_arc_length(
    eval: &Eval<'_>,
    interior_knots: &[f64],
    a: f64,
    b: f64,
) -> Option<f64> {
    let (nodes, weights) = gl_rule();
    integrate_speed_spans(a, b, interior_knots, nodes, weights, |t| {
        let v = eval.derivatives(t)[1];
        let s = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        s.is_finite().then_some(s)
    })
}

/// Direct and seam-wrapped exact arc lengths `(direct_len, wrap_len)` on a closed
/// curve shape between `t0` and `t1`, or `None` when out of domain or degenerate.
pub(crate) fn closed_shape_arc_lengths(
    eval: &Eval<'_>,
    interior_knots: &[f64],
    t_min: f64,
    t_max: f64,
    t0: f64,
    t1: f64,
) -> Option<(f64, f64)> {
    if !t0.is_finite() || !t1.is_finite() || t0 < t_min || t0 > t_max || t1 < t_min || t1 > t_max {
        return None;
    }
    let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
    let direct_len = shape_arc_length(eval, interior_knots, lo, hi)?;
    let wrap_len = shape_arc_length(eval, interior_knots, hi, t_max)?
        + shape_arc_length(eval, interior_knots, t_min, lo)?;
    if !direct_len.is_finite() || !wrap_len.is_finite() || (direct_len == 0.0 && wrap_len == 0.0) {
        return None;
    }
    Some((direct_len, wrap_len))
}

/// Plan `SubCrv` trim intervals directly on a decoded curve shape, computing exact
/// closed-curve arc lengths in Rust when `closed && mode == SUBCRV_MODE_SHORTEST`.
pub(crate) fn plan_subcrv_on_shape(
    shape: &Shape,
    t0: f64,
    t1: f64,
    eps: f64,
    closed: bool,
    mode: u32,
    side_t: f64,
) -> Result<SubCrvPlan, SubCrvError> {
    let (eval, t_min, t_max) = shape.eval().ok_or(SubCrvError::Domain)?;
    let arc_lengths = if closed && mode == SUBCRV_MODE_SHORTEST {
        let knots = shape.interior_knots(t_min, t_max);
        closed_shape_arc_lengths(&eval, &knots, t_min, t_max, t0, t1)
    } else {
        None
    };
    plan_subcrv(t_min, t_max, t0, t1, eps, closed, mode, side_t, arc_lengths)
}

/// Project `start_point` and `end_point` onto a decoded curve shape (reusing
/// `nearest_record::search_shape_targets`) and plan the `SubCrv` trim intervals.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_subcrv_from_points_on_shape(
    shape: &Shape,
    span_count: usize,
    start_point: [f64; 3],
    end_point: [f64; 3],
    eps: f64,
    closed: bool,
    mode: u32,
    side_t: f64,
) -> Result<SubCrvPlan, SubCrvError> {
    let sc = if span_count == 0 {
        shape.span_count().max(1)
    } else {
        span_count
    };
    let hits = search_shape_targets(shape, sc, closed, &[start_point, end_point])
        .map_err(|_| SubCrvError::Domain)?;
    plan_subcrv_on_shape(shape, hits[0].t, hits[1].t, eps, closed, mode, side_t)
}

/// Plan `SubCrv` intervals on a decoded curve shape and evaluate display-only
/// preview polyline points along the selected span(s).
#[allow(clippy::too_many_arguments)]
pub(crate) fn sample_subcrv_preview_on_shape(
    shape: &Shape,
    t0: f64,
    t1: f64,
    samples: usize,
    eps: f64,
    closed: bool,
    mode: u32,
    side_t: f64,
) -> Result<Vec<[f64; 3]>, SubCrvError> {
    if samples == 0 || samples > MAX_PREVIEW_SAMPLES {
        return Err(SubCrvError::Domain);
    }
    let plan = plan_subcrv_on_shape(shape, t0, t1, eps, closed, mode, side_t)?;
    let (eval, _, _) = shape.eval().ok_or(SubCrvError::Domain)?;
    let total_span: f64 = plan.intervals[..plan.count]
        .iter()
        .map(|&(a, b)| b - a)
        .sum();
    if !total_span.is_finite() || total_span <= 0.0 {
        return Ok(Vec::new());
    }
    let mut points = Vec::new();
    for (idx, &(a, b)) in plan.intervals[..plan.count].iter().enumerate() {
        let n = ((samples as f64) * (b - a) / total_span).round().max(4.0) as usize;
        let start_i = usize::from(idx != 0);
        for i in start_i..=n {
            let t = a + (b - a) * (i as f64 / n as f64);
            let p = eval.derivatives(t)[0];
            if !p.iter().all(|c| c.is_finite()) {
                return Err(SubCrvError::Domain);
            }
            points.push(p);
        }
    }
    Ok(points)
}

unsafe fn write_plan_outputs(
    plan: SubCrvPlan,
    out_intervals: *mut f64,
    out_cap: usize,
    out_needed: *mut usize,
    out_wrapped: *mut u8,
) -> i32 {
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

/// Plan normalized `SubCrv` trim intervals from an encoded openNURBS curve record,
/// computing exact closed-curve arc lengths in Rust when `closed == 1` and
/// `mode == SUBCRV_MODE_SHORTEST`.
///
/// Returns `0` (OK), `1` (ERR_SHORT), `2` (ERR_NOT_RECOGNISED), `-1` (ERR_ABI),
/// or `-2..-5` (domain/out-of-domain/coincident/mode refusal).
///
/// # Safety
/// `record` must be readable for `record_len` bytes; `out_needed` and `out_wrapped`
/// must each point to one writable aligned slot; when `out_cap > 0`, `out_intervals`
/// must point to `out_cap` writable `f64` slots. All buffers must be disjoint.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_subcrv_plan_record_v1(
    record: *const u8,
    record_len: usize,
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
    if !raw_span_is_valid(record, record_len)
        || !raw_span_is_valid(out_needed.cast_const(), 1)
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
        || ranges_overlap(record, record_len, out_intervals.cast_const(), out_cap)
        || ranges_overlap(record, record_len, out_needed.cast_const(), 1)
        || ranges_overlap(record, record_len, out_wrapped.cast_const(), 1)
    {
        return ERR_ABI;
    }
    let Some(data) = crate::checked_slice(record, record_len) else {
        return ERR_ABI;
    };
    let Some(shape) = shape_from_record(data, 0) else {
        return ERR_NOT_RECOGNISED;
    };
    let plan = match plan_subcrv_on_shape(&shape, t0, t1, eps, closed == 1, mode, side_t) {
        Ok(p) => p,
        Err(err) => return err.code(),
    };
    unsafe { write_plan_outputs(plan, out_intervals, out_cap, out_needed, out_wrapped) }
}

/// Project `start_xyz[..3]` and `end_xyz[..3]` onto an encoded openNURBS curve
/// record and plan the normalized `SubCrv` trim intervals in Rust.
///
/// # Safety
/// `record` must be readable for `record_len` bytes; `start_xyz` and `end_xyz` must
/// each be readable for 3 `f64` values; `out_needed` and `out_wrapped` must each
/// point to one writable aligned slot; when `out_cap > 0`, `out_intervals` must
/// point to `out_cap` writable `f64` slots. Output buffers must be disjoint from
/// inputs and from each other.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_subcrv_plan_record_points_v1(
    record: *const u8,
    record_len: usize,
    span_count: usize,
    start_xyz: *const f64,
    end_xyz: *const f64,
    eps: f64,
    closed: u8,
    mode: u32,
    side_t: f64,
    out_intervals: *mut f64,
    out_cap: usize,
    out_needed: *mut usize,
    out_wrapped: *mut u8,
) -> i32 {
    if closed > 1
        || start_xyz.is_null()
        || end_xyz.is_null()
        || out_needed.is_null()
        || out_wrapped.is_null()
    {
        return ERR_ABI;
    }
    if !raw_span_is_valid(record, record_len)
        || !raw_span_is_valid(start_xyz, 3)
        || !raw_span_is_valid(end_xyz, 3)
        || !raw_span_is_valid(out_needed.cast_const(), 1)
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
        || ranges_overlap(record, record_len, out_intervals.cast_const(), out_cap)
        || ranges_overlap(record, record_len, out_needed.cast_const(), 1)
        || ranges_overlap(record, record_len, out_wrapped.cast_const(), 1)
        || ranges_overlap(start_xyz, 3, out_intervals.cast_const(), out_cap)
        || ranges_overlap(start_xyz, 3, out_needed.cast_const(), 1)
        || ranges_overlap(start_xyz, 3, out_wrapped.cast_const(), 1)
        || ranges_overlap(end_xyz, 3, out_intervals.cast_const(), out_cap)
        || ranges_overlap(end_xyz, 3, out_needed.cast_const(), 1)
        || ranges_overlap(end_xyz, 3, out_wrapped.cast_const(), 1)
    {
        return ERR_ABI;
    }
    let (Some(data), Some(s_pt), Some(e_pt)) = (
        crate::checked_slice(record, record_len),
        crate::checked_slice(start_xyz, 3),
        crate::checked_slice(end_xyz, 3),
    ) else {
        return ERR_ABI;
    };
    let Some(shape) = shape_from_record(data, 0) else {
        return ERR_NOT_RECOGNISED;
    };
    let plan = match plan_subcrv_from_points_on_shape(
        &shape,
        span_count,
        [s_pt[0], s_pt[1], s_pt[2]],
        [e_pt[0], e_pt[1], e_pt[2]],
        eps,
        closed == 1,
        mode,
        side_t,
    ) {
        Ok(p) => p,
        Err(err) => return err.code(),
    };
    unsafe { write_plan_outputs(plan, out_intervals, out_cap, out_needed, out_wrapped) }
}

/// Plan `SubCrv` intervals on an encoded openNURBS curve record and write flat
/// `[x0, y0, z0, ...]` display-preview points into `out_points[..out_cap]`.
///
/// Writes required `f64` count (`3 * point_count`) to `*out_needed`.
/// Returns `0` (OK), `1` (ERR_SHORT), `2` (ERR_NOT_RECOGNISED), `-1` (ERR_ABI),
/// or `-2..-5` (domain/out-of-domain/coincident/mode refusal).
///
/// # Safety
/// `record` must be readable for `record_len` bytes; `out_needed` must point to
/// one writable aligned `usize`; when `out_cap > 0`, `out_points` must point to
/// `out_cap` writable `f64` slots. All buffers must be disjoint.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_subcrv_sample_record_v1(
    record: *const u8,
    record_len: usize,
    t0: f64,
    t1: f64,
    samples: usize,
    eps: f64,
    closed: u8,
    mode: u32,
    side_t: f64,
    out_points: *mut f64,
    out_cap: usize,
    out_needed: *mut usize,
) -> i32 {
    if closed > 1 || out_needed.is_null() {
        return ERR_ABI;
    }
    if !raw_span_is_valid(record, record_len)
        || !raw_span_is_valid(out_needed.cast_const(), 1)
        || !raw_span_is_valid(out_points.cast_const(), out_cap)
    {
        return ERR_ABI;
    }
    if ranges_overlap(out_needed.cast_const(), 1, out_points.cast_const(), out_cap)
        || ranges_overlap(record, record_len, out_points.cast_const(), out_cap)
        || ranges_overlap(record, record_len, out_needed.cast_const(), 1)
    {
        return ERR_ABI;
    }
    let Some(data) = crate::checked_slice(record, record_len) else {
        return ERR_ABI;
    };
    let Some(shape) = shape_from_record(data, 0) else {
        return ERR_NOT_RECOGNISED;
    };
    let points = match sample_subcrv_preview_on_shape(
        &shape,
        t0,
        t1,
        samples,
        eps,
        closed == 1,
        mode,
        side_t,
    ) {
        Ok(pts) => pts,
        Err(err) => return err.code(),
    };
    let needed = points.len() * 3;
    unsafe { out_needed.write(needed) };
    if out_cap < needed {
        return ERR_SHORT;
    }
    let flat: Vec<f64> = points.iter().flat_map(|p| p.iter().copied()).collect();
    if needed > 0 {
        unsafe { ptr::copy_nonoverlapping(flat.as_ptr(), out_points, needed) };
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    const W: f64 = std::f64::consts::FRAC_1_SQRT_2;

    /// Homogeneous control points from `(x, y, z, weight)`.
    fn homogeneous(points: &[[f64; 4]]) -> Vec<f64> {
        points
            .iter()
            .flat_map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
            .collect()
    }

    /// A circle about (1, 2, 3) of radius 5, seam on its +x side, one quarter per unit.
    fn circle() -> (Vec<f64>, Vec<f64>) {
        let square = [
            [1., 0.],
            [1., 1.],
            [0., 1.],
            [-1., 1.],
            [-1., 0.],
            [-1., -1.],
            [0., -1.],
            [1., -1.],
            [1., 0.],
        ];
        let points: Vec<[f64; 4]> = square
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let w = if i % 2 == 1 { W } else { 1.0 };
                [1.0 + 5.0 * p[0], 2.0 + 5.0 * p[1], 3.0, w]
            })
            .collect();
        let knots = vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
        (knots, homogeneous(&points))
    }

    fn at(order: usize, (knots, cvs): &CurveData, t: f64) -> [f64; 3] {
        crate::nearest::Nurbs::new(order, knots, cvs, true)
            .expect("valid curve")
            .point(t)
    }

    fn gap(a: [f64; 3], b: [f64; 3]) -> f64 {
        (0..3)
            .map(|k| (a[k] - b[k]) * (a[k] - b[k]))
            .sum::<f64>()
            .sqrt()
    }

    #[test]
    fn extract_takes_the_middle_third_of_a_line_in_either_order() {
        let cvs = homogeneous(&[[0., 0., 0., 1.], [9., 3., -6., 1.]]);
        for (from, to) in [(1.0, 2.0), (2.0, 1.0)] {
            let (knots, got) = extract(2, false, &[0., 3.], &cvs, false, from, to).unwrap();
            assert_eq!(knots, [1., 2.]);
            let want = homogeneous(&[[3., 1., -2., 1.], [6., 2., -4., 1.]]);
            for (g, w) in got.iter().zip(&want) {
                assert!((g - w).abs() < 1e-14, "{got:?}");
            }
            assert_eq!(got.len(), 8);
        }
    }

    /// The order of the picks chooses the arc of a circle; expected points are from cos/sin.
    #[test]
    fn extract_follows_a_circle_from_the_first_point_to_the_second() {
        let (knots, cvs) = circle();
        let turn = std::f64::consts::FRAC_PI_4;
        // (from, to, first angle, last angle, control points), angles in eighths of a turn.
        // By symmetry the middle of a quarter's domain is the middle of its arc.
        for (from, to, first, last, count) in [
            (0.5, 1.5, 1., 3., 5),
            (1.5, 0.5, 3., 9., 9),
            (3.5, 0.5, 7., 9., 5),
            (3.0, 1.0, 6., 10., 5),
            (3.0, 0.0, 6., 8., 3),
            (4.0, 1.0, 0., 2., 3),
        ] {
            let part = extract(3, true, &knots, &cvs, true, from, to).unwrap();
            assert_eq!(part.1.len() / 4, count, "{from} to {to}");
            assert_eq!(part.0.len(), count + 1);
            let (a, b) = (part.0[1], part.0[part.0.len() - 2]);
            let on = |e: f64| {
                [
                    1.0 + 5.0 * (e * turn).dcos(),
                    2.0 + 5.0 * (e * turn).dsin(),
                    3.0,
                ]
            };
            assert!(gap(at(3, &part, a), on(first)) < 1e-12, "{from} to {to}");
            assert!(gap(at(3, &part, b), on(last)) < 1e-12, "{from} to {to}");
            let mut before = first * turn;
            for i in 1..=200 {
                let p = at(3, &part, a + (b - a) * f64::from(i) / 200.0);
                assert!((gap(p, [1., 2., 3.]) - 5.0).abs() < 1e-12, "exact radius");
                let mut angle = (p[1] - 2.0).datan2(p[0] - 1.0);
                while angle < before {
                    angle += 2.0 * std::f64::consts::PI;
                }
                assert!(
                    angle - before < 0.1,
                    "{from} to {to}: runs one way, no jump"
                );
                before = angle;
            }
        }
    }

    /// Across the seam of a closed cubic whose first and last weights differ: same degree,
    /// and the same points at the same parameters on both sides of the seam.
    #[test]
    fn extract_across_a_seam_with_unequal_weights_keeps_every_point() {
        let knots = vec![2., 2., 2., 3., 4.5, 6., 6., 6.];
        let cvs = homogeneous(&[
            [0., 0., 0., 1.],
            [4., 0., 1., 2.],
            [6., 5., 0., 0.5],
            [1., 7., 2., 1.5],
            [-3., 3., 0., 1.],
            [0., 0., 0., 3.],
        ]);
        let whole = (knots.clone(), cvs.clone());
        let part = extract(4, true, &knots, &cvs, true, 5.0, 3.5).unwrap();
        assert_eq!(part.0.len(), part.1.len() / 4 + 2, "still a cubic");
        assert_eq!((part.0[2], part.0[part.0.len() - 3]), (5.0, 7.5));
        for i in 0..=200 {
            let t = 5.0 + 2.5 * f64::from(i) / 200.0;
            let source = if t > 6.0 { t - 4.0 } else { t };
            assert!(
                gap(at(4, &part, t), at(4, &whole, source)) < 1e-9,
                "moved at {t}"
            );
        }
    }

    #[test]
    fn delete_keeps_both_ends_of_a_line_in_either_pick_order() {
        let line = (
            vec![0.0, 9.0],
            homogeneous(&[[0.0, 0.0, 0.0, 1.0], [9.0, 0.0, 0.0, 1.0]]),
        );
        for (a, b) in [(3.0, 6.0), (6.0, 3.0)] {
            let kept = delete(2, false, &line.0, &line.1, false, a, b).unwrap();
            assert_eq!(kept.len(), 2);
            assert_eq!(kept[0].0, [0.0, 3.0]);
            assert_eq!(
                kept[0].1,
                homogeneous(&[[0.0, 0.0, 0.0, 1.0], [3.0, 0.0, 0.0, 1.0]])
            );
            assert_eq!(kept[1].0, [6.0, 9.0]);
            let want = homogeneous(&[[6.0, 0.0, 0.0, 1.0], [9.0, 0.0, 0.0, 1.0]]);
            assert!(kept[1]
                .1
                .iter()
                .zip(&want)
                .all(|(g, w)| (g - w).abs() < 1e-12));
        }
        // From the start: only the far piece is left.
        let kept = delete(2, false, &line.0, &line.1, false, 0.0, 6.0).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].0, [6.0, 9.0]);
        assert_eq!(
            delete(2, false, &line.0, &line.1, false, 0.0, 9.0),
            Err(SubCrvError::Domain),
            "nothing would be left"
        );
        assert_eq!(
            delete(2, false, &line.0, &line.1, false, 4.0, 4.0),
            Err(SubCrvError::Coincident)
        );
        assert_eq!(
            delete(2, false, &line.0, &line.1, false, -1.0, 4.0),
            Err(SubCrvError::OutOfDomain)
        );
    }

    #[test]
    fn delete_on_a_circle_keeps_the_part_from_the_end_round_to_the_start() {
        let c = circle();
        let (t0, t1) = (c.0[1], c.0[c.0.len() - 2]);
        let quarter = (t1 - t0) / 4.0;
        let (a, b) = (t0 + quarter, t0 + 2.0 * quarter);
        let kept = delete(3, true, &c.0, &c.1, true, a, b).unwrap();
        assert_eq!(kept.len(), 1);
        let piece = &kept[0];
        let n = piece.0.len();
        // The kept piece starts where the deletion ended and ends where it started.
        assert!(gap(at(3, piece, piece.0[1]), at(3, &c, b)) < 1e-12);
        assert!(gap(at(3, piece, piece.0[n - 2]), at(3, &c, a)) < 1e-12);
        // It is three quarters of the circle, the deleted quarter is not on it.
        let length =
            |d: &CurveData| crate::arclength::nurbs_curve_length(3, &d.0, &d.1, true).unwrap();
        let whole = length(&c);
        assert!((length(piece) - 0.75 * whole).abs() < 1e-9 * whole);
    }

    #[test]
    fn parameter_at_length_measures_along_the_curve_and_refuses_too_far() {
        // A line whose parameter is not its length: 0..1 over 9 units.
        let line = (
            vec![0.0, 1.0],
            homogeneous(&[[0.0, 0.0, 0.0, 1.0], [9.0, 0.0, 0.0, 1.0]]),
        );
        let t = parameter_at_length(2, false, &line.0, &line.1, false, 0.25, 4.5).unwrap();
        assert!((t - 0.75).abs() < 1e-12, "{t}");
        assert_eq!(
            parameter_at_length(2, false, &line.0, &line.1, false, 0.25, 7.0),
            Err(SubCrvError::OutOfDomain)
        );
        assert_eq!(
            parameter_at_length(2, false, &line.0, &line.1, false, 0.25, 0.0),
            Err(SubCrvError::OutOfDomain)
        );
        // A closed circle wraps past its seam.
        let c = circle();
        let (t0, t1) = (c.0[1], c.0[c.0.len() - 2]);
        let whole = crate::arclength::nurbs_curve_length(3, &c.0, &c.1, true).unwrap();
        let start = t0 + 0.9 * (t1 - t0);
        let t = parameter_at_length(3, true, &c.0, &c.1, true, start, 0.5 * whole).unwrap();
        assert!(t < start, "across the seam");
        let (k, p) = extract(3, true, &c.0, &c.1, true, start, t).unwrap();
        let got = crate::arclength::nurbs_curve_length(3, &k, &p, true).unwrap();
        assert!((got - 0.5 * whole).abs() < 1e-9 * whole, "{got}");
    }

    #[test]
    fn extract_refuses_the_same_point_and_parameters_off_the_curve() {
        let (knots, cvs) = circle();
        let get = |closed, from, to| extract(3, true, &knots, &cvs, closed, from, to);
        assert_eq!(get(true, 1.5, 1.5), Err(SubCrvError::Coincident));
        assert_eq!(get(false, 1.5, 1.5), Err(SubCrvError::Coincident));
        // The two ends of a closed curve are one point.
        assert_eq!(get(true, 0.0, 4.0), Err(SubCrvError::Coincident));
        assert_eq!(get(true, 4.0, 0.0), Err(SubCrvError::Coincident));
        assert_eq!(get(true, -0.5, 1.0), Err(SubCrvError::OutOfDomain));
        assert_eq!(get(true, 1.0, 4.5), Err(SubCrvError::OutOfDomain));
        assert_eq!(get(true, f64::NAN, 1.0), Err(SubCrvError::Domain));
        assert_eq!(
            extract(3, true, &knots[1..], &cvs, true, 1.0, 2.0),
            Err(SubCrvError::Domain)
        );
    }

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

    /// Standard exact rational degree-2 9-CV openNURBS full circle of radius `r`
    /// in the XY plane, domain `[0, 2π]`, seam at `(r, 0, 0)` (`t = 0` and `t = 2π`).
    fn rational_circle_shape(r: f64) -> Shape {
        let half_pi = std::f64::consts::FRAC_PI_2;
        let pi = std::f64::consts::PI;
        let w = std::f64::consts::FRAC_1_SQRT_2;
        // openNURBS stores homogeneous weighted CVs `[w*x, w*y, w*z, w]` for rational NURBS.
        let pts = [
            (r, 0.0, 1.0),
            (r, r, w),
            (0.0, r, 1.0),
            (-r, r, w),
            (-r, 0.0, 1.0),
            (-r, -r, w),
            (0.0, -r, 1.0),
            (r, -r, w),
            (r, 0.0, 1.0),
        ];
        let mut cvs = Vec::with_capacity(pts.len() * 4);
        for (x, y, wt) in pts {
            cvs.extend_from_slice(&[x * wt, y * wt, 0.0, wt]);
        }
        Shape::Nurbs {
            order: 3,
            rational: true,
            knots: vec![
                0.0,
                0.0,
                half_pi,
                half_pi,
                pi,
                pi,
                3.0 * half_pi,
                3.0 * half_pi,
                2.0 * pi,
                2.0 * pi,
            ],
            cvs,
        }
    }

    #[test]
    fn closed_circle_r10_350_to_20_picks_short_30_deg_and_reverse_picks_330_deg() {
        let r = 10.0;
        let pi = std::f64::consts::PI;
        let circle = rational_circle_shape(r);
        let (eval, t_min, t_max) = circle.eval().unwrap();
        let knots = circle.interior_knots(t_min, t_max);

        let a350 = 350.0_f64.to_radians();
        let a20 = 20.0_f64.to_radians();
        let p350 = [r * a350.dcos(), r * a350.dsin(), 0.0];
        let p20 = [r * a20.dcos(), r * a20.dsin(), 0.0];

        // 350° -> 20° under MODE_SHORTEST picks the short 30° piece across the seam.
        let short_plan = plan_subcrv_from_points_on_shape(
            &circle,
            0,
            p350,
            p20,
            0.0,
            true,
            SUBCRV_MODE_SHORTEST,
            0.0,
        )
        .unwrap();
        assert!(short_plan.wrapped, "350°->20° must wrap across the seam");
        assert_eq!(short_plan.count, 2);
        let short_len: f64 = short_plan.intervals[..short_plan.count]
            .iter()
            .map(|&(a, b)| shape_arc_length(&eval, &knots, a, b).unwrap())
            .sum();
        let expected_30 = r * pi / 6.0;
        assert!(
            (short_len - expected_30).abs() < 1e-12,
            "short 30° arc length {short_len} vs expected {expected_30}"
        );

        // Complementary / reverse side (MODE_DIRECT and MODE_SIDE_PARAM at 180°) gives the 330° piece.
        let expected_330 = r * 11.0 * pi / 6.0;
        for (mode, side_t) in [(SUBCRV_MODE_DIRECT, 0.0), (SUBCRV_MODE_SIDE_PARAM, pi)] {
            let long_plan =
                plan_subcrv_from_points_on_shape(&circle, 0, p20, p350, 0.0, true, mode, side_t)
                    .unwrap();
            assert!(!long_plan.wrapped);
            assert_eq!(long_plan.count, 1);
            let long_len = shape_arc_length(
                &eval,
                &knots,
                long_plan.intervals[0].0,
                long_plan.intervals[0].1,
            )
            .unwrap();
            assert!(
                (long_len - expected_330).abs() < 1e-12,
                "reverse 330° arc length {long_len} vs expected {expected_330}"
            );
        }

        // Preview samples for 350°->20° stay on the r=10 circle and cross the seam at (10, 0, 0).
        let preview = sample_subcrv_preview_on_shape(
            &circle,
            short_plan.intervals[0].0,
            short_plan.intervals[1].1,
            24,
            0.0,
            true,
            SUBCRV_MODE_SHORTEST,
            0.0,
        )
        .unwrap();
        assert!(preview.len() >= 8);
        for p in &preview {
            let rad = (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!((rad - r).abs() < 1e-12, "preview point off circle: {p:?}");
            assert!(p[0] > 0.0, "350°->20° preview must stay in x > 0: {p:?}");
        }
    }

    #[test]
    fn open_nurbs_subcurve_order_independent_of_pick_order() {
        // Open non-uniform cubic 3D NURBS curve with 6 CVs, domain [0, 4].
        let curve = Shape::Nurbs {
            order: 4,
            rational: false,
            knots: vec![0.0, 0.0, 0.0, 1.0, 2.5, 4.0, 4.0, 4.0],
            cvs: vec![
                0.0, 0.0, 0.0, 1.0, //
                2.0, 3.0, 0.5, 1.0, //
                5.0, -1.0, 1.0, 1.0, //
                8.0, 4.0, -0.5, 1.0, //
                11.0, 1.0, 2.0, 1.0, //
                14.0, 0.0, 0.0, 1.0,
            ],
        };
        let (eval, _, _) = curve.eval().unwrap();
        let p_a = eval.derivatives(0.8)[0];
        let p_b = eval.derivatives(3.1)[0];

        let plan_ab = plan_subcrv_from_points_on_shape(
            &curve,
            0,
            p_a,
            p_b,
            0.0,
            false,
            SUBCRV_MODE_SHORTEST,
            0.0,
        )
        .unwrap();
        let plan_ba = plan_subcrv_from_points_on_shape(
            &curve,
            0,
            p_b,
            p_a,
            0.0,
            false,
            SUBCRV_MODE_SHORTEST,
            0.0,
        )
        .unwrap();

        assert!(!plan_ab.wrapped);
        assert_eq!(plan_ab.count, 1);
        assert_eq!(plan_ab, plan_ba);
        let (lo, hi) = plan_ab.intervals[0];
        assert!(lo < hi);
        assert!((lo - 0.8).abs() < 1e-9, "lo={lo}");
        assert!((hi - 3.1).abs() < 1e-9, "hi={hi}");
    }

    #[test]
    fn closed_polycurve_non_uniform_param_selects_geometrically_shorter_arc() {
        // Semicircle of radius 5 (arc length 5*pi ~= 15.708) mapped to [0, 1]
        // joined with straight line of length 10.0 mapped to [1, 10].
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let semi_pts = [
            (0.0, 0.0, 1.0),
            (0.0, 5.0, w),
            (5.0, 5.0, 1.0),
            (10.0, 5.0, w),
            (10.0, 0.0, 1.0),
        ];
        let mut semi_cvs = Vec::with_capacity(semi_pts.len() * 4);
        for (x, y, wt) in semi_pts {
            semi_cvs.extend_from_slice(&[x * wt, y * wt, 0.0, wt]);
        }
        let poly = Shape::Poly {
            t: vec![0.0, 1.0, 10.0],
            segments: vec![
                Shape::Nurbs {
                    order: 3,
                    rational: true,
                    knots: vec![0.0, 0.0, 0.5, 0.5, 1.0, 1.0],
                    cvs: semi_cvs,
                },
                Shape::Line {
                    line: [10.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                    t0: 1.0,
                    t1: 10.0,
                },
            ],
        };
        let plan =
            plan_subcrv_on_shape(&poly, 0.0, 1.0, 0.0, true, SUBCRV_MODE_SHORTEST, 0.0).unwrap();
        assert!(plan.wrapped);
        assert_eq!(plan.count, 1);
        assert_eq!(plan.intervals[0], (1.0, 10.0));
    }

    #[test]
    fn ffi_record_exports_handle_short_ok_not_recognised_and_abi_errors() {
        let hex = crate::nearest_record::TEST_ARC_RECORD_HEX;
        let record: Vec<u8> = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        let pi = std::f64::consts::PI;

        unsafe {
            let mut out = [MaybeUninit::<f64>::uninit(); 4];
            let mut needed = MaybeUninit::<usize>::uninit();
            let mut wrapped = MaybeUninit::<u8>::uninit();

            // plan_record_v1 OK
            let rc = narwhal_pure_core_subcrv_plan_record_v1(
                record.as_ptr(),
                record.len(),
                2.0,
                0.5,
                0.0,
                0,
                SUBCRV_MODE_SHORTEST,
                0.0,
                out.as_mut_ptr().cast::<f64>(),
                4,
                needed.as_mut_ptr(),
                wrapped.as_mut_ptr(),
            );
            assert_eq!(rc, OK);
            assert_eq!(needed.assume_init(), 2);
            assert_eq!(wrapped.assume_init(), 0);
            assert_eq!([out[0].assume_init(), out[1].assume_init()], [0.5, 2.0]);

            // plan_record_points_v1 OK (order-independent)
            let p0 = [0.0_f64, 0.0, 0.0];
            let p1 = [1.0_f64, 1.0, 0.0];
            let rc = narwhal_pure_core_subcrv_plan_record_points_v1(
                record.as_ptr(),
                record.len(),
                1,
                p1.as_ptr(),
                p0.as_ptr(),
                0.0,
                0,
                SUBCRV_MODE_SHORTEST,
                0.0,
                out.as_mut_ptr().cast::<f64>(),
                4,
                needed.as_mut_ptr(),
                wrapped.as_mut_ptr(),
            );
            assert_eq!(rc, OK);
            assert_eq!(needed.assume_init(), 2);
            assert!((out[0].assume_init() - 0.0).abs() < 1e-9);
            assert!((out[1].assume_init() - 0.5 * pi).abs() < 1e-9);

            // sample_record_v1 ERR_SHORT then OK
            let mut pts = [0.0_f64; 3 * 16];
            let mut p_needed = 0usize;
            let rc = narwhal_pure_core_subcrv_sample_record_v1(
                record.as_ptr(),
                record.len(),
                0.0,
                pi,
                8,
                0.0,
                0,
                SUBCRV_MODE_SHORTEST,
                0.0,
                pts.as_mut_ptr(),
                3,
                &mut p_needed,
            );
            assert_eq!(rc, ERR_SHORT);
            assert_eq!(p_needed, 9 * 3);
            let rc = narwhal_pure_core_subcrv_sample_record_v1(
                record.as_ptr(),
                record.len(),
                0.0,
                pi,
                8,
                0.0,
                0,
                SUBCRV_MODE_SHORTEST,
                0.0,
                pts.as_mut_ptr(),
                pts.len(),
                &mut p_needed,
            );
            assert_eq!(rc, OK);
            assert_eq!(p_needed, 27);

            // Garbage record -> ERR_NOT_RECOGNISED without writing outputs
            let bad = [1u8, 2, 3, 4];
            let mut sentinel_needed = 77usize;
            let mut sentinel_wrapped = 55u8;
            let mut sentinel_out = [99.0_f64; 4];
            assert_eq!(
                narwhal_pure_core_subcrv_plan_record_v1(
                    bad.as_ptr(),
                    bad.len(),
                    0.0,
                    1.0,
                    0.0,
                    0,
                    SUBCRV_MODE_SHORTEST,
                    0.0,
                    sentinel_out.as_mut_ptr(),
                    4,
                    &mut sentinel_needed,
                    &mut sentinel_wrapped,
                ),
                ERR_NOT_RECOGNISED
            );
            assert_eq!(sentinel_needed, 77);
            assert_eq!(sentinel_wrapped, 55);
            assert_eq!(sentinel_out, [99.0; 4]);
        }
    }
}
