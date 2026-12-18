//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Sweep1 / Sweep2 option validation, Sweep2 station scaling, and RefitRail/RefitRails
//! search planning.
//!
//! Covers the supported sweep options from Issue #55:
//!   * `MaintainHeight` (`Sweep2`-only width-only cross-section scaling)
//!   * `RefitRail` / `RefitRails` (positive finite refit tolerance, or `0.0` when disabled;
//!     initial point budget and convergence/doubling step policy)
//!
//! Unimplemented options (`ClosedSweep` and `Point`) are refused explicitly by name in
//! `validate_sweep_options` rather than silently ignored or approximated.
//!
//! `OURS:` self-selected defaults and semantics where the upstream specification is
//! marked `status: needs-info`:
//!   * At the command layer, `RefitRail` / `RefitRails` is an on/off toggle (`Yes`/`No`)
//!     that reads the document's absolute tolerance (`model.absolute_tolerance()`).
//!   * At this Rust planner ABI, `0.0` means disabled and any finite value in `(0.0, 1e6]`
//!     is the target refit deviation tolerance, searching cubic NURBS control-point budgets
//!     from `[8, 128]` via doubling until deviation `<= tolerance`.
use crate::detmath::DetMath;

use std::mem::size_of;
use std::ptr;

use crate::{checked_slice, raw_span_is_valid};

/// Stable ABI version for the sweep-options exports.
pub const SWEEP_OPTIONS_ABI_VERSION: u32 = 1;

/// Maximum station count accepted by the station-scale planner.
pub const MAX_SWEEP_STATIONS: usize = 4096;
/// Upper bound on finite refit tolerances.
pub const MAX_REFIT_TOLERANCE: f64 = 1.0e6;
/// Minimum non-degenerate rail span length for `Sweep2`.
pub const MIN_SPAN_LENGTH: f64 = 1.0e-9;
/// Minimum control-point budget for `RefitRail` / `RefitRails`.
pub const MIN_REFIT_POINTS: u32 = 8;
/// Maximum control-point budget for `RefitRail` / `RefitRails`.
pub const MAX_REFIT_POINTS: u32 = 128;

// --- C ABI status codes -----------------------------------------------------

/// Operation succeeded.
pub const ERR_OK: i32 = 0;
/// Caller-owned output buffer is too small; `out_len` was updated with required length.
pub const ERR_SHORT_BUFFER: i32 = 1;
/// Malformed ABI arguments (null/unaligned pointer, overlap, out-of-range flag/length).
pub const ERR_INVALID_ABI: i32 = -1;
/// `rail_count` is not 1 (`Sweep1`) or 2 (`Sweep2`).
pub const ERR_INVALID_RAIL_COUNT: i32 = 2;
/// Zero curve cross-sections supplied (all-point sweep is unsupported).
pub const ERR_ALL_POINT_SECTIONS: i32 = 3;
/// `ClosedSweep` is not implemented yet.
pub const ERR_CLOSED_NOT_IMPLEMENTED: i32 = 4;
/// `Point` apex sections are not implemented yet.
pub const ERR_POINT_NOT_IMPLEMENTED: i32 = 5;
/// `MaintainHeight` requested for `Sweep1` (`rail_count == 1`).
pub const ERR_MAINTAIN_HEIGHT_SWEEP1: i32 = 6;
/// `RefitRail` / `RefitRails` tolerance is negative, non-finite, or exceeds bound.
pub const ERR_INVALID_REFIT_TOLERANCE: i32 = 7;
/// Invalid station count, rail length, or degenerate/non-finite rail span.
pub const ERR_INVALID_STATIONS_OR_SPAN: i32 = 8;
/// `RefitRail` / `RefitRails` could not meet tolerance within `MAX_REFIT_POINTS`.
pub const ERR_REFIT_NOT_CONVERGED: i32 = 9;

/// Domain validation errors returned by the sweep-option planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SweepOptionError {
    InvalidRailCount,
    AllPointSections,
    ClosedNotImplemented,
    PointNotImplemented,
    MaintainHeightSweep1,
    InvalidRefitTolerance,
    InvalidStationsOrSpan,
    RefitNotConverged,
}

impl SweepOptionError {
    /// Map domain error to its stable C ABI error code.
    pub const fn code(self) -> i32 {
        match self {
            Self::InvalidRailCount => ERR_INVALID_RAIL_COUNT,
            Self::AllPointSections => ERR_ALL_POINT_SECTIONS,
            Self::ClosedNotImplemented => ERR_CLOSED_NOT_IMPLEMENTED,
            Self::PointNotImplemented => ERR_POINT_NOT_IMPLEMENTED,
            Self::MaintainHeightSweep1 => ERR_MAINTAIN_HEIGHT_SWEEP1,
            Self::InvalidRefitTolerance => ERR_INVALID_REFIT_TOLERANCE,
            Self::InvalidStationsOrSpan => ERR_INVALID_STATIONS_OR_SPAN,
            Self::RefitNotConverged => ERR_REFIT_NOT_CONVERGED,
        }
    }
}

/// Raw options supplied by a `Sweep1` or `Sweep2` caller.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SweepOptionRequest {
    pub rail_count: u32,
    pub section_count: usize,
    pub closed_sweep: bool,
    pub has_start_point: bool,
    pub has_end_point: bool,
    pub maintain_height: bool,
    pub refit_tolerance: f64,
}

/// Validated, normalized sweep option plan.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SweepOptionPlan {
    pub rail_count: u32,
    pub maintain_height: u8,
    pub refit_enabled: u8,
    pub _pad: [u8; 2],
    pub refit_tolerance: f64,
}

/// Validate a `Sweep1` or `Sweep2` option combination.
pub fn validate_sweep_options(
    req: SweepOptionRequest,
) -> Result<SweepOptionPlan, SweepOptionError> {
    if req.rail_count != 1 && req.rail_count != 2 {
        return Err(SweepOptionError::InvalidRailCount);
    }
    if req.section_count == 0 {
        return Err(SweepOptionError::AllPointSections);
    }
    if req.closed_sweep {
        return Err(SweepOptionError::ClosedNotImplemented);
    }
    if req.has_start_point || req.has_end_point {
        return Err(SweepOptionError::PointNotImplemented);
    }
    if req.maintain_height && req.rail_count == 1 {
        return Err(SweepOptionError::MaintainHeightSweep1);
    }
    if !req.refit_tolerance.is_finite()
        || req.refit_tolerance < 0.0
        || req.refit_tolerance > MAX_REFIT_TOLERANCE
    {
        return Err(SweepOptionError::InvalidRefitTolerance);
    }

    let refit_enabled = req.refit_tolerance > 0.0;
    Ok(SweepOptionPlan {
        rail_count: req.rail_count,
        maintain_height: u8::from(req.maintain_height),
        refit_enabled: u8::from(refit_enabled),
        _pad: [0; 2],
        refit_tolerance: if refit_enabled {
            req.refit_tolerance
        } else {
            0.0
        },
    })
}

/// Compute per-station `(sx, sy, sz)` local-frame scale factors for `Sweep2`.
///
/// `base_span` must be `>= MIN_SPAN_LENGTH` and `station_spans` must contain
/// `station_count` finite spans `>= MIN_SPAN_LENGTH`.
///   * `maintain_height == false`: uniform similarity scale `(w, w, w)` where `w = span / base_span`.
///   * `maintain_height == true`: width-only scale `(w, 1.0, 1.0)` preserving section height.
pub fn compute_station_scales(
    station_count: usize,
    base_span: f64,
    station_spans: &[f64],
    maintain_height: bool,
) -> Result<Vec<[f64; 3]>, SweepOptionError> {
    if !(2..=MAX_SWEEP_STATIONS).contains(&station_count) {
        return Err(SweepOptionError::InvalidStationsOrSpan);
    }
    if !base_span.is_finite() || base_span < MIN_SPAN_LENGTH {
        return Err(SweepOptionError::InvalidStationsOrSpan);
    }
    if station_spans.len() != station_count
        || station_spans
            .iter()
            .any(|&s| !s.is_finite() || s < MIN_SPAN_LENGTH)
    {
        return Err(SweepOptionError::InvalidStationsOrSpan);
    }

    let mut scales = Vec::with_capacity(station_count);
    for &span in station_spans {
        let width_scale = span / base_span;
        if maintain_height {
            scales.push([width_scale, 1.0, 1.0]);
        } else {
            scales.push([width_scale, width_scale, width_scale]);
        }
    }
    Ok(scales)
}

/// Compute an initial control-point budget for `RefitRail` / `RefitRails` given a rail's
/// arc length and target tolerance (`OURS:` clamped to `[MIN_REFIT_POINTS, MAX_REFIT_POINTS]`).
pub fn refit_initial_point_count(
    rail_length: f64,
    tolerance: f64,
) -> Result<u32, SweepOptionError> {
    if !tolerance.is_finite() || tolerance <= 0.0 || tolerance > MAX_REFIT_TOLERANCE {
        return Err(SweepOptionError::InvalidRefitTolerance);
    }
    if !rail_length.is_finite() || rail_length <= 0.0 {
        return Err(SweepOptionError::InvalidStationsOrSpan);
    }
    let ratio = (rail_length / tolerance).max(1.0);
    // Cubic spline error scales as O(h^4), so point count grows ~ (L / tol)^(1/4).
    let est = (ratio.dpowf(0.25) * 4.0).ceil();
    let clamped = est.clamp(f64::from(MIN_REFIT_POINTS), f64::from(MAX_REFIT_POINTS)) as u32;
    Ok(clamped)
}

/// Decide the next step in the `RefitRail` / `RefitRails` search after rebuilding with
/// `current_points` and measuring `deviation` against `tolerance`.
///
/// * Returns `Ok(0)` when `deviation` is finite, non-negative, and `<= tolerance` (accepted).
/// * Returns `Ok(next_points)` (`current_points < next_points <= MAX_REFIT_POINTS`) when
///   another rebuild attempt should be made.
/// * Returns `Err(RefitNotConverged)` when `current_points >= MAX_REFIT_POINTS` and the
///   deviation still exceeds `tolerance` (or is non-finite).
pub fn refit_step(
    current_points: u32,
    deviation: f64,
    tolerance: f64,
) -> Result<u32, SweepOptionError> {
    if !tolerance.is_finite() || tolerance <= 0.0 || tolerance > MAX_REFIT_TOLERANCE {
        return Err(SweepOptionError::InvalidRefitTolerance);
    }
    if current_points == 0 || current_points > MAX_REFIT_POINTS {
        return Err(SweepOptionError::InvalidStationsOrSpan);
    }
    if deviation.is_finite() && deviation >= 0.0 && deviation <= tolerance {
        return Ok(0);
    }
    if current_points >= MAX_REFIT_POINTS {
        return Err(SweepOptionError::RefitNotConverged);
    }
    Ok(current_points.saturating_mul(2).min(MAX_REFIT_POINTS))
}

// --- FFI overlap helpers ----------------------------------------------------

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => a0 < b1 && b0 < a1,
        _ => false,
    }
}

// --- C ABI exports ----------------------------------------------------------

/// Return the stable ABI version for sweep-option exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_sweep_options_abi() -> u32 {
    SWEEP_OPTIONS_ABI_VERSION
}

/// Validate `Sweep1` / `Sweep2` options and write the normalized `SweepOptionPlan` to `out_plan`.
///
/// Returns `ERR_OK` (0) on acceptance, a positive domain error code (`2..=7`) on refusal,
/// or `ERR_INVALID_ABI` (-1) on malformed ABI arguments.
/// On non-zero return codes `out_plan` is never written.
///
/// # Safety
/// `out_plan` must reference one writable aligned `SweepOptionPlan`.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_validate_v1(
    rail_count: u32,
    section_count: usize,
    closed_sweep: u8,
    has_start_point: u8,
    has_end_point: u8,
    maintain_height: u8,
    refit_tolerance: f64,
    out_plan: *mut SweepOptionPlan,
) -> i32 {
    if !raw_span_is_valid(out_plan.cast_const(), 1) {
        return ERR_INVALID_ABI;
    }
    if closed_sweep > 1 || has_start_point > 1 || has_end_point > 1 || maintain_height > 1 {
        return ERR_INVALID_ABI;
    }
    let req = SweepOptionRequest {
        rail_count,
        section_count,
        closed_sweep: closed_sweep != 0,
        has_start_point: has_start_point != 0,
        has_end_point: has_end_point != 0,
        maintain_height: maintain_height != 0,
        refit_tolerance,
    };
    match validate_sweep_options(req) {
        Ok(plan) => {
            unsafe { ptr::write(out_plan, plan) };
            ERR_OK
        }
        Err(err) => err.code(),
    }
}

/// Compute per-station `[sx, sy, sz]` scale triples for `Sweep2`.
///
/// Writes `3 * station_count` `f64` values to `out_scales` and writes `3 * station_count`
/// to `out_len`.
///
/// * If `out_cap < 3 * station_count`, writes `3 * station_count` to `out_len`, leaves
///   `out_scales` untouched, and returns `ERR_SHORT_BUFFER` (1).
/// * On `ERR_INVALID_ABI` (-1) or domain errors, neither `out_scales` nor `out_len` is written.
///
/// # Safety
/// All non-empty pointer spans must be valid, aligned, caller-owned allocations, and
/// input/output spans must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_station_scales_v1(
    station_count: usize,
    base_span: f64,
    station_spans: *const f64,
    station_spans_len: usize,
    maintain_height: u8,
    out_scales: *mut f64,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID_ABI;
    }
    if maintain_height > 1 {
        return ERR_INVALID_ABI;
    }
    if station_spans_len > MAX_SWEEP_STATIONS || out_cap > MAX_SWEEP_STATIONS * 3 {
        return ERR_INVALID_ABI;
    }
    if !raw_span_is_valid(station_spans, station_spans_len) {
        return ERR_INVALID_ABI;
    }
    if out_cap > 0 && !raw_span_is_valid(out_scales.cast_const(), out_cap) {
        return ERR_INVALID_ABI;
    }

    let in_range = byte_range(station_spans, station_spans_len);
    let out_range = byte_range(out_scales.cast_const(), out_cap);
    let len_range = byte_range(out_len.cast_const(), 1);
    if ranges_overlap(in_range, out_range)
        || ranges_overlap(in_range, len_range)
        || ranges_overlap(out_range, len_range)
    {
        return ERR_INVALID_ABI;
    }

    let Some(spans) = (unsafe { checked_slice(station_spans, station_spans_len) }) else {
        return ERR_INVALID_ABI;
    };

    let scales = match compute_station_scales(station_count, base_span, spans, maintain_height != 0)
    {
        Ok(s) => s,
        Err(err) => return err.code(),
    };

    let needed = scales.len() * 3;
    if out_cap < needed {
        unsafe { ptr::write(out_len, needed) };
        return ERR_SHORT_BUFFER;
    }
    if !raw_span_is_valid(out_scales.cast_const(), needed) {
        return ERR_INVALID_ABI;
    }

    let flat: Vec<f64> = scales.into_iter().flatten().collect();
    unsafe {
        ptr::copy_nonoverlapping(flat.as_ptr(), out_scales, needed);
        ptr::write(out_len, needed);
    }
    ERR_OK
}

/// Compute initial control-point budget for `RefitRail` / `RefitRails`.
///
/// Writes the point count to `out_points` and returns `ERR_OK` (0), or a positive domain
/// error code / `ERR_INVALID_ABI` (-1) without writing `out_points`.
///
/// # Safety
/// `out_points` must reference one writable aligned `u32`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_refit_budget_v1(
    rail_length: f64,
    tolerance: f64,
    out_points: *mut u32,
) -> i32 {
    if !raw_span_is_valid(out_points.cast_const(), 1) {
        return ERR_INVALID_ABI;
    }
    match refit_initial_point_count(rail_length, tolerance) {
        Ok(n) => {
            unsafe { ptr::write(out_points, n) };
            ERR_OK
        }
        Err(err) => err.code(),
    }
}

/// Evaluate one step of the `RefitRail` / `RefitRails` convergence search.
///
/// Writes `0` to `out_next_points` when `deviation <= tolerance` (accepted), or writes
/// the next control-point count (`<= MAX_REFIT_POINTS`) to retry, returning `ERR_OK` (0).
/// Returns `ERR_REFIT_NOT_CONVERGED` (9) (or another domain/ABI error) without writing
/// `out_next_points` when convergence fails or inputs are invalid.
///
/// # Safety
/// `out_next_points` must reference one writable aligned `u32`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_refit_step_v1(
    current_points: u32,
    deviation: f64,
    tolerance: f64,
    out_next_points: *mut u32,
) -> i32 {
    if !raw_span_is_valid(out_next_points.cast_const(), 1) {
        return ERR_INVALID_ABI;
    }
    match refit_step(current_points, deviation, tolerance) {
        Ok(next) => {
            unsafe { ptr::write(out_next_points, next) };
            ERR_OK
        }
        Err(err) => err.code(),
    }
}

#[cfg(test)]
mod tests {
    use std::mem::MaybeUninit;

    use super::*;

    fn default_req(rail_count: u32) -> SweepOptionRequest {
        SweepOptionRequest {
            rail_count,
            section_count: 1,
            closed_sweep: false,
            has_start_point: false,
            has_end_point: false,
            maintain_height: false,
            refit_tolerance: 0.0,
        }
    }

    #[test]
    fn default_sweep1_and_sweep2_options_validate_cleanly() {
        let p1 = validate_sweep_options(default_req(1)).unwrap();
        assert_eq!(p1.rail_count, 1);
        assert_eq!(p1.maintain_height, 0);
        assert_eq!(p1.refit_enabled, 0);
        assert_eq!(p1.refit_tolerance, 0.0);

        let p2 = validate_sweep_options(default_req(2)).unwrap();
        assert_eq!(p2.rail_count, 2);
        assert_eq!(p2.maintain_height, 0);
        assert_eq!(p2.refit_enabled, 0);
    }

    #[test]
    fn closed_sweep_and_point_are_refused_as_not_implemented() {
        let mut req_closed = default_req(1);
        req_closed.closed_sweep = true;
        assert_eq!(
            validate_sweep_options(req_closed),
            Err(SweepOptionError::ClosedNotImplemented)
        );

        let mut req_start = default_req(1);
        req_start.has_start_point = true;
        assert_eq!(
            validate_sweep_options(req_start),
            Err(SweepOptionError::PointNotImplemented)
        );

        let mut req_end = default_req(2);
        req_end.has_end_point = true;
        assert_eq!(
            validate_sweep_options(req_end),
            Err(SweepOptionError::PointNotImplemented)
        );
    }

    #[test]
    fn maintain_height_is_sweep2_only() {
        let mut req1 = default_req(1);
        req1.maintain_height = true;
        assert_eq!(
            validate_sweep_options(req1),
            Err(SweepOptionError::MaintainHeightSweep1)
        );

        let mut req2 = default_req(2);
        req2.maintain_height = true;
        let plan = validate_sweep_options(req2).unwrap();
        assert_eq!(plan.maintain_height, 1);
    }

    #[test]
    fn all_point_sweep_and_bad_refit_tolerance_are_refused() {
        let mut req = default_req(1);
        req.section_count = 0;
        assert_eq!(
            validate_sweep_options(req),
            Err(SweepOptionError::AllPointSections)
        );

        for bad in [-0.1, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 2.0e6] {
            let mut r = default_req(1);
            r.refit_tolerance = bad;
            assert_eq!(
                validate_sweep_options(r),
                Err(SweepOptionError::InvalidRefitTolerance)
            );
        }

        let mut r_ok = default_req(2);
        r_ok.refit_tolerance = 0.05;
        let plan = validate_sweep_options(r_ok).unwrap();
        assert_eq!(plan.refit_enabled, 1);
        assert_eq!(plan.refit_tolerance, 0.05);
    }

    #[test]
    fn station_scales_sweep2_uniform_vs_maintain_height() {
        let spans = [4.0, 8.0, 12.0];
        let uniform = compute_station_scales(3, 4.0, &spans, false).unwrap();
        assert_eq!(
            uniform,
            vec![[1.0, 1.0, 1.0], [2.0, 2.0, 2.0], [3.0, 3.0, 3.0]]
        );

        let keep_h = compute_station_scales(3, 4.0, &spans, true).unwrap();
        assert_eq!(
            keep_h,
            vec![[1.0, 1.0, 1.0], [2.0, 1.0, 1.0], [3.0, 1.0, 1.0]]
        );
        for (base, spans) in [(0.0, [1.0, 2.0]), (1.0, [1.0, 0.0]), (f64::NAN, [1.0, 2.0])] {
            assert!(compute_station_scales(2, base, &spans, false).is_err());
        }
    }

    #[test]
    fn refit_budget_and_step_search_progression() {
        let loose = refit_initial_point_count(10.0, 1.0).unwrap();
        let tight = refit_initial_point_count(10.0, 1e-4).unwrap();
        assert!((MIN_REFIT_POINTS..=MAX_REFIT_POINTS).contains(&loose));
        assert!((loose..=MAX_REFIT_POINTS).contains(&tight));

        // Accepted immediately when deviation <= tolerance.
        assert_eq!(refit_step(16, 0.005, 0.01), Ok(0));
        assert_eq!(refit_step(16, 0.01, 0.01), Ok(0));

        // Doubles until MAX_REFIT_POINTS.
        assert_eq!(refit_step(16, 0.05, 0.01), Ok(32));
        assert_eq!(refit_step(96, 0.05, 0.01), Ok(128));
        assert_eq!(refit_step(16, f64::INFINITY, 0.01), Ok(32));

        // Refuses at cap when still above tolerance.
        assert_eq!(
            refit_step(128, 0.05, 0.01),
            Err(SweepOptionError::RefitNotConverged)
        );
        assert_eq!(
            refit_step(128, f64::NAN, 0.01),
            Err(SweepOptionError::RefitNotConverged)
        );
        assert_eq!(
            refit_step(0, 0.05, 0.01),
            Err(SweepOptionError::InvalidStationsOrSpan)
        );
    }

    #[test]
    fn c_abi_guards_and_error_no_write_contracts() {
        assert_eq!(
            narwhal_pure_core_sweep_options_abi(),
            SWEEP_OPTIONS_ABI_VERSION
        );

        // Null output pointer -> ERR_INVALID_ABI.
        assert_eq!(
            unsafe { narwhal_pure_core_sweep_validate_v1(1, 1, 0, 0, 0, 0, 0.0, ptr::null_mut()) },
            ERR_INVALID_ABI
        );

        // Domain error leaves sentinel untouched.
        let mut plan = SweepOptionPlan {
            rail_count: 0xDEAD_BEEF,
            maintain_height: 0,
            refit_enabled: 0,
            _pad: [0; 2],
            refit_tolerance: -1.0,
        };
        let rc = unsafe { narwhal_pure_core_sweep_validate_v1(1, 1, 1, 0, 0, 0, 0.0, &mut plan) };
        assert_eq!(rc, ERR_CLOSED_NOT_IMPLEMENTED);
        assert_eq!(plan.rail_count, 0xDEAD_BEEF);

        // Short buffer returns ERR_SHORT_BUFFER and writes required length without writing scales.
        let spans = [2.0_f64, 4.0, 6.0];
        let mut out_scales = [-999.0_f64; 3];
        let mut out_len = MaybeUninit::<usize>::new(0x5555);
        let rc_short = unsafe {
            narwhal_pure_core_sweep_station_scales_v1(
                3,
                2.0,
                spans.as_ptr(),
                spans.len(),
                1,
                out_scales.as_mut_ptr(),
                3,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT_BUFFER);
        assert_eq!(unsafe { out_len.assume_init() }, 9);
        assert_eq!(out_scales, [-999.0; 3]);

        // Exact buffer succeeds.
        let mut full_scales = [0.0_f64; 9];
        let rc_ok = unsafe {
            narwhal_pure_core_sweep_station_scales_v1(
                3,
                2.0,
                spans.as_ptr(),
                spans.len(),
                1,
                full_scales.as_mut_ptr(),
                full_scales.len(),
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, ERR_OK);
        assert_eq!(unsafe { out_len.assume_init() }, 9);
        assert_eq!(full_scales, [1.0, 1.0, 1.0, 2.0, 1.0, 1.0, 3.0, 1.0, 1.0]);

        // Refit step C ABI: error does not write sentinel.
        let mut next_pts: u32 = 0xA5A5_5A5A;
        let rc_fail =
            unsafe { narwhal_pure_core_sweep_refit_step_v1(128, 0.5, 0.01, &mut next_pts) };
        assert_eq!(rc_fail, ERR_REFIT_NOT_CONVERGED);
        assert_eq!(next_pts, 0xA5A5_5A5A);

        let rc_retry =
            unsafe { narwhal_pure_core_sweep_refit_step_v1(16, 0.5, 0.01, &mut next_pts) };
        assert_eq!(rc_retry, ERR_OK);
        assert_eq!(next_pts, 32);

        let rc_done =
            unsafe { narwhal_pure_core_sweep_refit_step_v1(32, 0.005, 0.01, &mut next_pts) };
        assert_eq!(rc_done, ERR_OK);
        assert_eq!(next_pts, 0);
    }
}
