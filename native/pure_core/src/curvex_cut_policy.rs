//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Split / Trim cut-parameter policy (`intersect.py` retirement for Issue #308).
//!
//! Python retains `rhino3dm` SDK calls (`Curve.Trim`, `PolyCurve.Append`,
//! `Curve.Domain`, `PointAtStart`/`PointAtEnd`, `curve_curve` intersection hits,
//! and `nearest` closest-point queries); Rust owns all cut-parameter policy:
//!
//! * snapping crossings onto exact cutter-end parameters (`snap_to_cutter_ends`),
//! * overlap departure cut selection (`overlap_cut_params`),
//! * near-coincident parameter deduplication (`dedupe_params`),
//! * ignoring cuts at the curve's own ends and closed-curve seam opening (`plan_splits`),
//! * nearest-piece selection for Trim (`trim_select`).

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_ABI: i32 = -1;
pub const ERR_INPUT: i32 = -2;

pub const DEFAULT_OVERLAP_SAMPLES: usize = 120;
pub const MAX_CUT_PARAMS: usize = 262_144;

const SPAN_DEDUPE_REL: f64 = 1e-7;
const END_SNAP_REL: f64 = 1e-6;
const INTERIOR_END_EPS: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutPolicyError {
    InvalidInput,
}

impl CutPolicyError {
    #[must_use]
    pub const fn code(self) -> i32 {
        match self {
            Self::InvalidInput => ERR_INPUT,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SplitCutPlan {
    pub interior_cuts: Vec<f64>,
    pub rejoin_seam: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimSelection {
    pub drop_index: usize,
    pub kept_indices: Vec<usize>,
}

fn py_min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

fn py_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

fn validate_domain(t0: f64, t1: f64) -> Result<f64, CutPolicyError> {
    if !t0.is_finite() || !t1.is_finite() || t1 <= t0 {
        return Err(CutPolicyError::InvalidInput);
    }
    let span = t1 - t0;
    if !span.is_finite() || span <= 0.0 {
        return Err(CutPolicyError::InvalidInput);
    }
    Ok(span)
}

fn validate_finite_slice(values: &[f64]) -> Result<(), CutPolicyError> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(CutPolicyError::InvalidInput)
    }
}

fn validate_cutter_ends(ends: &[(f64, f64)]) -> Result<(), CutPolicyError> {
    for &(end_t, end_dist) in ends {
        if !end_t.is_finite() || !end_dist.is_finite() || end_dist < 0.0 {
            return Err(CutPolicyError::InvalidInput);
        }
    }
    Ok(())
}

/// Snap crossing parameters onto exact cutter-end parameters lying on `curve`.
///
/// Any cutter end whose distance to `curve` is `<= tol` is eligible. Each crossing
/// parameter `t` within `(t1 - t0) * 1e-6` of its nearest eligible cutter end snaps
/// to that exact end parameter; otherwise `t` is preserved unchanged.
pub fn snap_to_cutter_ends(
    t0: f64,
    t1: f64,
    tol: f64,
    params: &[f64],
    cutter_ends: &[(f64, f64)],
) -> Result<Vec<f64>, CutPolicyError> {
    let span = validate_domain(t0, t1)?;
    if !tol.is_finite() || tol < 0.0 {
        return Err(CutPolicyError::InvalidInput);
    }
    validate_finite_slice(params)?;
    validate_cutter_ends(cutter_ends)?;

    if params.is_empty() {
        return Ok(Vec::new());
    }

    let near = span * END_SNAP_REL;
    let eligible_ends: Vec<f64> = cutter_ends
        .iter()
        .filter_map(|&(end_t, end_dist)| (end_dist <= tol).then_some(end_t))
        .collect();

    let mut out = Vec::with_capacity(params.len());
    for &t in params {
        let mut best: Option<(f64, f64)> = None;
        for &e in &eligible_ends {
            let d = (e - t).abs();
            if best.is_none_or(|(_, best_d)| d < best_d) {
                best = Some((e, d));
            }
        }
        match best {
            Some((q, d)) if d <= near => out.push(q),
            _ => out.push(t),
        }
    }
    Ok(out)
}

fn departure(
    tol: f64,
    window_lo: f64,
    window_hi: f64,
    solver_t: f64,
    cutter_ends: &[(f64, f64)],
) -> f64 {
    for &(end_t, end_dist) in cutter_ends {
        if end_dist <= tol && window_lo <= end_t && end_t <= window_hi {
            return end_t;
        }
    }
    solver_t
}

/// Compute cut parameters on `curve` for a partially overlapping `cutter`.
///
/// Retains every genuine crossing outside `[overlap_lo - h, overlap_hi + h]` where
/// `h = (t1 - t0) / overlap_samples`, discards point hits inside the overlap stretch,
/// and emits exact departure cuts at both ends (preferring a cutter end lying on
/// `curve` within `tol` inside the departure window, else the window's extremal
/// point-solver hit, else the sampled overlap endpoint).
#[allow(clippy::too_many_arguments)]
pub fn overlap_cut_params(
    t0: f64,
    t1: f64,
    tol: f64,
    overlap_lo: f64,
    overlap_hi: f64,
    overlap_samples: usize,
    point_hits: &[f64],
    cutter_ends: &[(f64, f64)],
) -> Result<Vec<f64>, CutPolicyError> {
    let span = validate_domain(t0, t1)?;
    if !tol.is_finite()
        || tol < 0.0
        || !overlap_lo.is_finite()
        || !overlap_hi.is_finite()
        || overlap_lo > overlap_hi
        || overlap_samples == 0
    {
        return Err(CutPolicyError::InvalidInput);
    }
    validate_finite_slice(point_hits)?;
    validate_cutter_ends(cutter_ends)?;

    let h = span / (overlap_samples as f64);
    let mut keep = Vec::with_capacity(point_hits.len() + 2);
    let mut start_best: Option<f64> = None;
    let mut end_best: Option<f64> = None;

    for &t in point_hits {
        if t < overlap_lo - h || t > overlap_hi + h {
            keep.push(t);
        }
        if overlap_lo - h <= t && t <= overlap_lo {
            start_best = Some(match start_best {
                Some(prev) => py_min(prev, t),
                None => t,
            });
        }
        if overlap_hi <= t && t <= overlap_hi + h {
            end_best = Some(match end_best {
                Some(prev) => py_max(prev, t),
                None => t,
            });
        }
    }

    let start_solver = start_best.unwrap_or(overlap_lo);
    let end_solver = end_best.unwrap_or(overlap_hi);
    keep.push(departure(
        tol,
        overlap_lo - h,
        overlap_lo,
        start_solver,
        cutter_ends,
    ));
    keep.push(departure(
        tol,
        overlap_hi,
        overlap_hi + h,
        end_solver,
        cutter_ends,
    ));
    Ok(keep)
}

/// Sort `params` ascending and collapse cuts within `(t1 - t0) * 1e-7`.
pub fn dedupe_params(t0: f64, t1: f64, params: &[f64]) -> Result<Vec<f64>, CutPolicyError> {
    let span = validate_domain(t0, t1)?;
    validate_finite_slice(params)?;

    let span_tol = span * SPAN_DEDUPE_REL;
    let mut sorted = params.to_vec();
    sorted.sort_by(f64::total_cmp);

    let mut out = Vec::with_capacity(sorted.len());
    for t in sorted {
        if out.last().is_none_or(|&prev| t - prev > span_tol) {
            out.push(t);
        }
    }
    Ok(out)
}

/// Plan sorted, optionally deduplicated interior cut parameters and closed-curve
/// seam-rejoin behavior.
///
/// Cuts at the curve's own ends (`<= t0 + 1e-9` or `>= t1 - 1e-9`) are filtered out
/// of `interior_cuts`. For a closed curve (`closed = true`), `rejoin_seam` is `true`
/// when there is at least one interior cut and no cut lies within `(t1 - t0) * 1e-7`
/// of the seam (`t0` or `t1`).
pub fn plan_splits(
    t0: f64,
    t1: f64,
    closed: bool,
    dedupe: bool,
    params: &[f64],
) -> Result<SplitCutPlan, CutPolicyError> {
    let span = validate_domain(t0, t1)?;
    validate_finite_slice(params)?;

    let candidates = if dedupe {
        dedupe_params(t0, t1, params)?
    } else {
        let mut sorted = params.to_vec();
        sorted.sort_by(f64::total_cmp);
        sorted
    };

    if candidates.is_empty() {
        return Ok(SplitCutPlan {
            interior_cuts: Vec::new(),
            rejoin_seam: false,
        });
    }

    let seam_eps = span * SPAN_DEDUPE_REL;
    let at_seam = closed
        && candidates
            .iter()
            .any(|&t| (t - t0).abs() <= seam_eps || (t - t1).abs() <= seam_eps);

    let interior_cuts: Vec<f64> = candidates
        .into_iter()
        .filter(|&t| t > t0 + INTERIOR_END_EPS && t < t1 - INTERIOR_END_EPS)
        .collect();

    let rejoin_seam = closed && !at_seam && !interior_cuts.is_empty();
    Ok(SplitCutPlan {
        interior_cuts,
        rejoin_seam,
    })
}

/// Select the piece nearest the Trim pick (`drop_index`, preserving first on ties)
/// and return the remaining piece indices in order.
pub fn trim_select(distances: &[f64]) -> Result<TrimSelection, CutPolicyError> {
    if distances.is_empty() {
        return Err(CutPolicyError::InvalidInput);
    }
    for &d in distances {
        if !d.is_finite() || d < 0.0 {
            return Err(CutPolicyError::InvalidInput);
        }
    }

    let mut drop_index = 0usize;
    let mut best_dist = distances[0];
    for (i, &d) in distances.iter().enumerate().skip(1) {
        if d < best_dist {
            best_dist = d;
            drop_index = i;
        }
    }

    let kept_indices: Vec<usize> = (0..distances.len()).filter(|&i| i != drop_index).collect();
    Ok(TrimSelection {
        drop_index,
        kept_indices,
    })
}

fn byte_span<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn has_buffer_overlap(inputs: &[(usize, usize)], outputs: &[(usize, usize)]) -> bool {
    for &out_a in outputs {
        for &inp in inputs {
            if spans_overlap(inp, out_a) {
                return true;
            }
        }
    }
    for (i, &out_a) in outputs.iter().enumerate() {
        for &out_b in &outputs[i + 1..] {
            if spans_overlap(out_a, out_b) {
                return true;
            }
        }
    }
    false
}

/// Snap crossing parameters onto exact cutter-end parameters across the C ABI.
///
/// # Safety
/// Non-empty input buffers must be readable and initialized for their counts, output buffers
/// must be writable and aligned for their capacities, and all output spans must be disjoint
/// from all input spans and from one another.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_cut_policy_snap_ends_v1(
    t0: f64,
    t1: f64,
    tol: f64,
    params: *const f64,
    params_len: usize,
    end_ts: *const f64,
    end_dists: *const f64,
    ends_len: usize,
    out_params: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if params_len > MAX_CUT_PARAMS || ends_len > MAX_CUT_PARAMS || out_capacity > MAX_CUT_PARAMS {
        return ERR_ABI;
    }
    if !raw_span_is_valid(params, params_len)
        || !raw_span_is_valid(end_ts, ends_len)
        || !raw_span_is_valid(end_dists, ends_len)
        || !raw_span_is_valid(out_params.cast_const(), out_capacity)
        || out_len.is_null()
        || !raw_span_is_valid(out_len.cast_const(), 1)
    {
        return ERR_ABI;
    }

    let (
        Some(params_span),
        Some(end_ts_span),
        Some(end_dists_span),
        Some(out_params_span),
        Some(out_len_span),
    ) = (
        byte_span(params, params_len),
        byte_span(end_ts, ends_len),
        byte_span(end_dists, ends_len),
        byte_span(out_params.cast_const(), out_capacity),
        byte_span(out_len.cast_const(), 1),
    )
    else {
        return ERR_ABI;
    };

    if has_buffer_overlap(
        &[params_span, end_ts_span, end_dists_span],
        &[out_params_span, out_len_span],
    ) {
        return ERR_ABI;
    }

    let Some(params_slice) = (unsafe { checked_slice(params, params_len) }) else {
        return ERR_ABI;
    };
    let Some(end_ts_slice) = (unsafe { checked_slice(end_ts, ends_len) }) else {
        return ERR_ABI;
    };
    let Some(end_dists_slice) = (unsafe { checked_slice(end_dists, ends_len) }) else {
        return ERR_ABI;
    };

    let ends: Vec<(f64, f64)> = end_ts_slice
        .iter()
        .copied()
        .zip(end_dists_slice.iter().copied())
        .collect();
    let snapped = match snap_to_cutter_ends(t0, t1, tol, params_slice, &ends) {
        Ok(v) => v,
        Err(err) => return err.code(),
    };

    let need = snapped.len();
    unsafe {
        ptr::write(out_len, need);
    }
    if out_capacity < need {
        return ERR_SHORT;
    }
    if need > 0 {
        unsafe {
            ptr::copy_nonoverlapping(snapped.as_ptr(), out_params, need);
        }
    }
    OK
}

/// Compute overlap cut parameters (crossings outside the overlap plus both
/// departure cuts) across the C ABI.
///
/// # Safety
/// Non-empty input buffers must be readable and initialized for their counts, output buffers
/// must be writable and aligned for their capacities, and all output spans must be disjoint
/// from all input spans and from one another.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_cut_policy_overlap_cuts_v1(
    t0: f64,
    t1: f64,
    tol: f64,
    overlap_lo: f64,
    overlap_hi: f64,
    overlap_samples: usize,
    point_hits: *const f64,
    hits_len: usize,
    end_ts: *const f64,
    end_dists: *const f64,
    ends_len: usize,
    out_params: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if hits_len > MAX_CUT_PARAMS || ends_len > MAX_CUT_PARAMS || out_capacity > MAX_CUT_PARAMS {
        return ERR_ABI;
    }
    if !raw_span_is_valid(point_hits, hits_len)
        || !raw_span_is_valid(end_ts, ends_len)
        || !raw_span_is_valid(end_dists, ends_len)
        || !raw_span_is_valid(out_params.cast_const(), out_capacity)
        || out_len.is_null()
        || !raw_span_is_valid(out_len.cast_const(), 1)
    {
        return ERR_ABI;
    }

    let (
        Some(hits_span),
        Some(end_ts_span),
        Some(end_dists_span),
        Some(out_params_span),
        Some(out_len_span),
    ) = (
        byte_span(point_hits, hits_len),
        byte_span(end_ts, ends_len),
        byte_span(end_dists, ends_len),
        byte_span(out_params.cast_const(), out_capacity),
        byte_span(out_len.cast_const(), 1),
    )
    else {
        return ERR_ABI;
    };

    if has_buffer_overlap(
        &[hits_span, end_ts_span, end_dists_span],
        &[out_params_span, out_len_span],
    ) {
        return ERR_ABI;
    }

    let Some(hits_slice) = (unsafe { checked_slice(point_hits, hits_len) }) else {
        return ERR_ABI;
    };
    let Some(end_ts_slice) = (unsafe { checked_slice(end_ts, ends_len) }) else {
        return ERR_ABI;
    };
    let Some(end_dists_slice) = (unsafe { checked_slice(end_dists, ends_len) }) else {
        return ERR_ABI;
    };

    let ends: Vec<(f64, f64)> = end_ts_slice
        .iter()
        .copied()
        .zip(end_dists_slice.iter().copied())
        .collect();
    let cuts = match overlap_cut_params(
        t0,
        t1,
        tol,
        overlap_lo,
        overlap_hi,
        overlap_samples,
        hits_slice,
        &ends,
    ) {
        Ok(v) => v,
        Err(err) => return err.code(),
    };

    let need = cuts.len();
    unsafe {
        ptr::write(out_len, need);
    }
    if out_capacity < need {
        return ERR_SHORT;
    }
    if need > 0 {
        unsafe {
            ptr::copy_nonoverlapping(cuts.as_ptr(), out_params, need);
        }
    }
    OK
}

/// Plan sorted, optionally deduplicated interior cut parameters and closed-curve
/// seam-rejoin behavior across the C ABI.
///
/// # Safety
/// Non-empty input buffers must be readable and initialized for their counts, output buffers
/// must be writable and aligned for their capacities, and all output spans must be disjoint
/// from all input spans and from one another.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_cut_policy_plan_splits_v1(
    t0: f64,
    t1: f64,
    closed: u8,
    dedupe: u8,
    params: *const f64,
    params_len: usize,
    out_params: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
    out_rejoin_seam: *mut u8,
) -> i32 {
    if params_len > MAX_CUT_PARAMS || out_capacity > MAX_CUT_PARAMS {
        return ERR_ABI;
    }
    if !raw_span_is_valid(params, params_len)
        || !raw_span_is_valid(out_params.cast_const(), out_capacity)
        || out_len.is_null()
        || !raw_span_is_valid(out_len.cast_const(), 1)
        || out_rejoin_seam.is_null()
        || !raw_span_is_valid(out_rejoin_seam.cast_const(), 1)
    {
        return ERR_ABI;
    }

    let (Some(params_span), Some(out_params_span), Some(out_len_span), Some(out_rejoin_span)) = (
        byte_span(params, params_len),
        byte_span(out_params.cast_const(), out_capacity),
        byte_span(out_len.cast_const(), 1),
        byte_span(out_rejoin_seam.cast_const(), 1),
    ) else {
        return ERR_ABI;
    };

    if has_buffer_overlap(
        &[params_span],
        &[out_params_span, out_len_span, out_rejoin_span],
    ) {
        return ERR_ABI;
    }

    let is_closed = match closed {
        0 => false,
        1 => true,
        _ => return ERR_INPUT,
    };
    let should_dedupe = match dedupe {
        0 => false,
        1 => true,
        _ => return ERR_INPUT,
    };

    let Some(params_slice) = (unsafe { checked_slice(params, params_len) }) else {
        return ERR_ABI;
    };

    let plan = match plan_splits(t0, t1, is_closed, should_dedupe, params_slice) {
        Ok(p) => p,
        Err(err) => return err.code(),
    };

    let need = plan.interior_cuts.len();
    unsafe {
        ptr::write(out_len, need);
    }
    if out_capacity < need {
        return ERR_SHORT;
    }
    unsafe {
        ptr::write(out_rejoin_seam, u8::from(plan.rejoin_seam));
        if need > 0 {
            ptr::copy_nonoverlapping(plan.interior_cuts.as_ptr(), out_params, need);
        }
    }
    OK
}

/// Select the piece nearest the Trim pick and write the remaining piece indices
/// across the C ABI.
///
/// # Safety
/// Non-empty input buffers must be readable and initialized for their counts, output buffers
/// must be writable and aligned for their capacities, and all output spans must be disjoint
/// from all input spans and from one another.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cut_policy_trim_select_v1(
    distances: *const f64,
    count: usize,
    out_drop_index: *mut usize,
    out_kept_indices: *mut usize,
    out_kept_capacity: usize,
    out_kept_len: *mut usize,
) -> i32 {
    if count > MAX_CUT_PARAMS || out_kept_capacity > MAX_CUT_PARAMS {
        return ERR_ABI;
    }
    if !raw_span_is_valid(distances, count)
        || out_drop_index.is_null()
        || !raw_span_is_valid(out_drop_index.cast_const(), 1)
        || !raw_span_is_valid(out_kept_indices.cast_const(), out_kept_capacity)
        || out_kept_len.is_null()
        || !raw_span_is_valid(out_kept_len.cast_const(), 1)
    {
        return ERR_ABI;
    }

    let (Some(dist_span), Some(out_drop_span), Some(out_kept_span), Some(out_kept_len_span)) = (
        byte_span(distances, count),
        byte_span(out_drop_index.cast_const(), 1),
        byte_span(out_kept_indices.cast_const(), out_kept_capacity),
        byte_span(out_kept_len.cast_const(), 1),
    ) else {
        return ERR_ABI;
    };

    if has_buffer_overlap(
        &[dist_span],
        &[out_drop_span, out_kept_span, out_kept_len_span],
    ) {
        return ERR_ABI;
    }

    let Some(dist_slice) = (unsafe { checked_slice(distances, count) }) else {
        return ERR_ABI;
    };

    let sel = match trim_select(dist_slice) {
        Ok(s) => s,
        Err(err) => return err.code(),
    };

    let need = sel.kept_indices.len();
    unsafe {
        ptr::write(out_kept_len, need);
    }
    if out_kept_capacity < need {
        return ERR_SHORT;
    }
    unsafe {
        ptr::write(out_drop_index, sel.drop_index);
        if need > 0 {
            ptr::copy_nonoverlapping(sel.kept_indices.as_ptr(), out_kept_indices, need);
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{PI, TAU};
    use std::mem::MaybeUninit;

    #[test]
    fn report_146_c_shaped_cutter_touching_corner_snaps_to_exact_6() {
        // Measured report #146 case: a C-shaped cutter touching a rectangle's corner at t = 6.0
        // on domain [0, 8] produced a grazing solver hit at t = 6.000000108 (6.5e-7 along edge).
        // Cutter-end snapping snaps it to exact t = 6.0, leaving hits beyond 1e-6 * span alone.
        let params = [2.5, 6.000000108, 7.25];
        let ends = [(6.0, 0.0), (5.0, 0.0)];
        let snapped = snap_to_cutter_ends(0.0, 8.0, 1e-6, &params, &ends).expect("snap");
        assert_eq!(snapped[0], 2.5);
        assert_eq!(snapped[1], 6.0);
        assert_eq!(snapped[2], 7.25);

        // A hit farther than (t1 - t0) * 1e-6 from the cutter end is not snapped.
        let far = [6.0 + 9e-6];
        assert_eq!(
            snap_to_cutter_ends(0.0, 8.0, 1e-6, &far, &ends).expect("far"),
            vec![6.0 + 9e-6]
        );

        // A cutter end farther than tol from the curve is not eligible for snapping.
        let off_ends = [(6.0, 2e-6)];
        assert_eq!(
            snap_to_cutter_ends(0.0, 8.0, 1e-6, &[6.000000108], &off_ends).expect("off"),
            vec![6.000000108]
        );
    }

    #[test]
    fn partial_collinear_overlap_produces_both_departure_cuts() {
        // Report #128 fixture: circle [0, TAU] overlapped by arc [0.2, 1.0].
        // `_detect_overlap` samples fall inside the overlap, so `lo` is within one sample
        // step `h` after 0.2 and `hi` is within `h` before 1.0.
        // Cutter ends sit on the circle at t = 0.2 and t = 1.0; noisy point hits inside
        // the overlap are dropped, while an external crossing at t = 3.5 is kept.
        let h = TAU / (DEFAULT_OVERLAP_SAMPLES as f64);
        let lo = 0.2 + 0.3 * h;
        let hi = 1.0 - 0.3 * h;
        let point_hits = [0.5 * (lo + hi), 3.5];
        let ends = [(0.2, 1e-15), (1.0, 1e-15)];
        let cuts = overlap_cut_params(
            0.0,
            TAU,
            1e-6,
            lo,
            hi,
            DEFAULT_OVERLAP_SAMPLES,
            &point_hits,
            &ends,
        )
        .expect("overlap cuts");
        assert_eq!(cuts, vec![3.5, 0.2, 1.0]);

        // Without cutter ends inside the departure windows, extremal solver hits inside
        // [lo - h, lo] and [hi, hi + h] are chosen, or lo/hi if none fall in the window.
        let solver_hits = [lo - 0.5 * h, lo - 0.1 * h, 0.5 * (lo + hi), hi + 0.4 * h];
        let fallback_cuts = overlap_cut_params(
            0.0,
            TAU,
            1e-6,
            lo,
            hi,
            DEFAULT_OVERLAP_SAMPLES,
            &solver_hits,
            &[],
        )
        .expect("fallback cuts");
        assert_eq!(fallback_cuts, vec![lo - 0.5 * h, hi + 0.4 * h]);

        let sampled_only =
            overlap_cut_params(0.0, TAU, 1e-6, lo, hi, DEFAULT_OVERLAP_SAMPLES, &[], &[])
                .expect("sampled");
        assert_eq!(sampled_only, vec![lo, hi]);
    }

    #[test]
    fn cuts_closer_than_trim_tolerance_collapse() {
        // Domain [0, 10] -> span_tol = 1e-6.
        // 3.0 and 3.0 + 5e-7 collapse to 3.0; 3.0 + 2e-6 survives.
        let raw = [7.0, 3.0 + 5e-7, 3.0, 3.0 + 2e-6];
        let plan = plan_splits(0.0, 10.0, false, true, &raw).expect("dedupe plan");
        assert!(!plan.rejoin_seam);
        assert_eq!(plan.interior_cuts, vec![3.0, 3.0 + 2e-6, 7.0]);
    }

    #[test]
    fn cuts_at_curves_own_ends_are_ignored() {
        let plan = plan_splits(
            2.0,
            10.0,
            false,
            true,
            &[1.9, 2.0, 2.0 + 5e-10, 5.0, 10.0 - 5e-10, 10.0, 10.5],
        )
        .expect("ends filtered");
        assert_eq!(plan.interior_cuts, vec![5.0]);
        assert!(!plan.rejoin_seam);

        // Non-dedupe mode (split_curve_at) keeps near-coincident interior cuts (e.g. #146
        // 4.0 + 8.85e-8 on [0, 8]) while still ignoring ends within 1e-9.
        let raw_plan = plan_splits(
            0.0,
            8.0,
            false,
            false,
            &[0.0, 5e-10, 4.0 + 8.85e-8, 5.5, 8.0],
        )
        .expect("raw plan");
        assert_eq!(raw_plan.interior_cuts, vec![4.0 + 8.85e-8, 5.5]);
    }

    #[test]
    fn closed_curve_opening_and_seam_cut_rule() {
        // Closed circle [0, TAU] with one interior cut opens across the seam.
        let one_cut = plan_splits(0.0, TAU, true, true, &[PI]).expect("one cut");
        assert_eq!(one_cut.interior_cuts, vec![PI]);
        assert!(one_cut.rejoin_seam);

        // Closed circle cut at t = 0 and t = PI (diameter through the seam):
        // must NOT rejoin the seam pieces, otherwise it closes back into 1 piece.
        let seam_cut = plan_splits(0.0, TAU, true, true, &[0.0, PI]).expect("seam cut");
        assert_eq!(seam_cut.interior_cuts, vec![PI]);
        assert!(!seam_cut.rejoin_seam);

        // Cut at t = TAU - 1e-8 (within span_tol = TAU * 1e-7 of seam, but > 1e-9 from TAU):
        // treated as at-seam so rejoin_seam stays false.
        let near_seam = plan_splits(0.0, TAU, true, true, &[TAU - 1e-8, 2.0]).expect("near seam");
        assert_eq!(near_seam.interior_cuts, vec![2.0, TAU - 1e-8]);
        assert!(!near_seam.rejoin_seam);

        // Only a cut at the seam -> no interior cuts, no rejoin.
        let only_seam = plan_splits(0.0, TAU, true, true, &[0.0]).expect("only seam");
        assert!(only_seam.interior_cuts.is_empty());
        assert!(!only_seam.rejoin_seam);
    }

    #[test]
    fn trim_select_picks_nearest_piece_and_preserves_order() {
        let sel = trim_select(&[2.5, 0.01, 1.2, 0.01]).expect("trim select");
        assert_eq!(sel.drop_index, 1);
        assert_eq!(sel.kept_indices, vec![0, 2, 3]);

        let single = trim_select(&[0.5]).expect("single piece");
        assert_eq!(single.drop_index, 0);
        assert!(single.kept_indices.is_empty());

        assert_eq!(trim_select(&[]), Err(CutPolicyError::InvalidInput));
        assert_eq!(trim_select(&[-0.1, 1.0]), Err(CutPolicyError::InvalidInput));
        assert_eq!(
            trim_select(&[1.0, f64::NAN]),
            Err(CutPolicyError::InvalidInput)
        );
    }

    #[test]
    fn ffi_maybe_uninit_short_ok_and_error_isolation() {
        // 1. snap_ends_v1 with MaybeUninit
        let params = [1.0, 6.000000108, 7.0];
        let end_ts = [6.0];
        let end_dists = [0.0];
        let mut short_buf = [MaybeUninit::<f64>::uninit(); 1];
        let mut out_len = MaybeUninit::<usize>::uninit();
        let rc_short = unsafe {
            narwhal_pure_core_cut_policy_snap_ends_v1(
                0.0,
                8.0,
                1e-6,
                params.as_ptr(),
                params.len(),
                end_ts.as_ptr(),
                end_dists.as_ptr(),
                1,
                short_buf.as_mut_ptr().cast::<f64>(),
                1,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { out_len.assume_init() }, 3);

        let mut ok_buf = [MaybeUninit::<f64>::uninit(); 3];
        let rc_ok = unsafe {
            narwhal_pure_core_cut_policy_snap_ends_v1(
                0.0,
                8.0,
                1e-6,
                params.as_ptr(),
                params.len(),
                end_ts.as_ptr(),
                end_dists.as_ptr(),
                1,
                ok_buf.as_mut_ptr().cast::<f64>(),
                3,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(unsafe { out_len.assume_init() }, 3);
        assert_eq!(unsafe { ok_buf[0].assume_init() }, 1.0);
        assert_eq!(unsafe { ok_buf[1].assume_init() }, 6.0);
        assert_eq!(unsafe { ok_buf[2].assume_init() }, 7.0);

        // 2. overlap_cuts_v1 with MaybeUninit
        let ov_hits = [3.5];
        let ov_end_ts = [0.2, 1.0];
        let ov_end_dists = [0.0, 0.0];
        let mut ov_out = [MaybeUninit::<f64>::uninit(); 3];
        let mut ov_len = MaybeUninit::<usize>::uninit();
        let rc_ov = unsafe {
            narwhal_pure_core_cut_policy_overlap_cuts_v1(
                0.0,
                TAU,
                1e-6,
                0.21,
                0.99,
                120,
                ov_hits.as_ptr(),
                1,
                ov_end_ts.as_ptr(),
                ov_end_dists.as_ptr(),
                2,
                ov_out.as_mut_ptr().cast::<f64>(),
                3,
                ov_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ov, OK);
        assert_eq!(unsafe { ov_len.assume_init() }, 3);
        assert_eq!(unsafe { ov_out[0].assume_init() }, 3.5);
        assert_eq!(unsafe { ov_out[1].assume_init() }, 0.2);
        assert_eq!(unsafe { ov_out[2].assume_init() }, 1.0);

        // 3. plan_splits_v1 with MaybeUninit (short does not write out_rejoin_seam)
        let split_in = [0.0, 2.0, 4.0];
        let mut split_out = [MaybeUninit::<f64>::uninit(); 1];
        let mut split_len = MaybeUninit::<usize>::uninit();
        let mut rejoin_sentinel = 0xAAu8;
        let rc_split_short = unsafe {
            narwhal_pure_core_cut_policy_plan_splits_v1(
                0.0,
                TAU,
                1,
                1,
                split_in.as_ptr(),
                split_in.len(),
                split_out.as_mut_ptr().cast::<f64>(),
                1,
                split_len.as_mut_ptr(),
                &mut rejoin_sentinel,
            )
        };
        assert_eq!(rc_split_short, ERR_SHORT);
        assert_eq!(unsafe { split_len.assume_init() }, 2);
        assert_eq!(rejoin_sentinel, 0xAAu8);

        let mut split_ok = [MaybeUninit::<f64>::uninit(); 2];
        let mut rejoin_out = MaybeUninit::<u8>::uninit();
        let rc_split_ok = unsafe {
            narwhal_pure_core_cut_policy_plan_splits_v1(
                0.0,
                TAU,
                1,
                1,
                split_in.as_ptr(),
                split_in.len(),
                split_ok.as_mut_ptr().cast::<f64>(),
                2,
                split_len.as_mut_ptr(),
                rejoin_out.as_mut_ptr(),
            )
        };
        assert_eq!(rc_split_ok, OK);
        assert_eq!(unsafe { split_len.assume_init() }, 2);
        assert_eq!(unsafe { rejoin_out.assume_init() }, 0);
        assert_eq!(unsafe { split_ok[0].assume_init() }, 2.0);
        assert_eq!(unsafe { split_ok[1].assume_init() }, 4.0);

        // 4. trim_select_v1 with MaybeUninit
        let dists = [3.0, 0.25, 1.5];
        let mut drop_out = MaybeUninit::<usize>::uninit();
        let mut kept_out = [MaybeUninit::<usize>::uninit(); 2];
        let mut kept_len = MaybeUninit::<usize>::uninit();
        let rc_trim = unsafe {
            narwhal_pure_core_cut_policy_trim_select_v1(
                dists.as_ptr(),
                dists.len(),
                drop_out.as_mut_ptr(),
                kept_out.as_mut_ptr().cast::<usize>(),
                2,
                kept_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_trim, OK);
        assert_eq!(unsafe { drop_out.assume_init() }, 1);
        assert_eq!(unsafe { kept_len.assume_init() }, 2);
        assert_eq!(unsafe { kept_out[0].assume_init() }, 0);
        assert_eq!(unsafe { kept_out[1].assume_init() }, 2);
    }

    #[test]
    fn ffi_rejects_null_overlaps_and_invalid_inputs_without_writing() {
        let mut shared = [1.0, 2.0, 3.0];
        let mut out_len = 777usize;
        let mut rejoin = 0x55u8;
        let mut out_buf = [f64::from_bits(0xDEAD_BEEF_DEAD_BEEFu64); 3];

        unsafe {
            // Input/output overlap in plan_splits_v1
            assert_eq!(
                narwhal_pure_core_cut_policy_plan_splits_v1(
                    0.0,
                    10.0,
                    0,
                    1,
                    shared.as_ptr(),
                    3,
                    shared.as_mut_ptr(),
                    3,
                    &mut out_len,
                    &mut rejoin,
                ),
                ERR_ABI
            );
            // Output/output overlap in trim_select_v1
            let mut drop_idx = 999usize;
            let mut kept_buf = [888usize; 2];
            assert_eq!(
                narwhal_pure_core_cut_policy_trim_select_v1(
                    shared.as_ptr(),
                    3,
                    &mut drop_idx,
                    kept_buf.as_mut_ptr(),
                    2,
                    &raw mut drop_idx,
                ),
                ERR_ABI
            );
            assert_eq!(drop_idx, 999);
            assert_eq!(kept_buf, [888, 888]);

            // Null out_len
            assert_eq!(
                narwhal_pure_core_cut_policy_snap_ends_v1(
                    0.0,
                    10.0,
                    1e-6,
                    shared.as_ptr(),
                    3,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    out_buf.as_mut_ptr(),
                    3,
                    std::ptr::null_mut(),
                ),
                ERR_ABI
            );

            // Huge count rejected before dereference
            assert_eq!(
                narwhal_pure_core_cut_policy_plan_splits_v1(
                    0.0,
                    10.0,
                    0,
                    1,
                    std::ptr::null(),
                    MAX_CUT_PARAMS + 1,
                    out_buf.as_mut_ptr(),
                    3,
                    &mut out_len,
                    &mut rejoin,
                ),
                ERR_ABI
            );

            // Semantic invalid domain leaves outputs untouched
            assert_eq!(
                narwhal_pure_core_cut_policy_plan_splits_v1(
                    10.0,
                    10.0,
                    0,
                    1,
                    shared.as_ptr(),
                    3,
                    out_buf.as_mut_ptr(),
                    3,
                    &mut out_len,
                    &mut rejoin,
                ),
                ERR_INPUT
            );
        }
        assert_eq!(out_len, 777);
        assert_eq!(rejoin, 0x55u8);
        assert_eq!(out_buf[0].to_bits(), 0xDEAD_BEEF_DEAD_BEEFu64);
    }
}
