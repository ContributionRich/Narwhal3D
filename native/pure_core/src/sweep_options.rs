//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Sweep1 / Sweep2 option validation, profile taper blending, and station scaling.
//!
//! Covers the remaining sweep options from Issue #55:
//!   * `ClosedSweep` (requires closed rail(s); cannot combine with `Point`)
//!   * `Point` (start and/or end apex taper; refuses all-point sweeps with 0 curve sections)
//!   * `MaintainHeight` (`Sweep2`-only width-only cross-section scaling)
//!   * `ShapeBlending` (`Local` cubic Hermite S-curve vs `Global` linear taper)
//!   * `RefitRail` / `RefitRails` (positive finite refit tolerance, or `0.0` when disabled)
//!
//! `OURS:` self-selected defaults and semantics where the upstream specification is
//! marked `status: needs-info`:
//!   * `ShapeBlending` defaults to `Local` (matching `Pipe`'s measured default) and uses
//!     the smoothstep S-curve `3u^2 - 2u^3` for `Local` versus linear `u` for `Global`.
//!   * `RefitRail` / `RefitRails` uses `0.0` to mean disabled and any finite value in
//!     `(0.0, 1e6]` as the target refit deviation tolerance.
//!   * `Point` may specify a start apex, an end apex, or both; with both active the taper
//!     peaks at the midpoint station (`u = 0.5`) and tapers symmetrically to both apexes.
//!   * `ClosedSweep` requires every rail to be closed and refuses simultaneous `Point`.

use std::mem::size_of;
use std::ptr;

use crate::{checked_slice, raw_span_is_valid};

/// Stable ABI version for the sweep-options exports.
pub const SWEEP_OPTIONS_ABI_VERSION: u32 = 1;

/// Maximum input byte length for UTF-8 mode names.
const MAX_MODE_BYTES: usize = 64;
/// Maximum station count accepted by the station-scale planner.
pub const MAX_SWEEP_STATIONS: usize = 4096;
/// Upper bound on finite refit tolerances.
pub const MAX_REFIT_TOLERANCE: f64 = 1.0e6;
/// Minimum non-degenerate rail span length for `Sweep2`.
pub const MIN_SPAN_LENGTH: f64 = 1.0e-9;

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
/// `ClosedSweep` requested on one or more open rails.
pub const ERR_CLOSED_REQUIRES_CLOSED_RAIL: i32 = 4;
/// `ClosedSweep` combined with start/end `Point` apex.
pub const ERR_CLOSED_WITH_POINT: i32 = 5;
/// `MaintainHeight` requested for `Sweep1` (`rail_count == 1`).
pub const ERR_MAINTAIN_HEIGHT_SWEEP1: i32 = 6;
/// Unrecognized `ShapeBlending` mode (must be `Local` or `Global`).
pub const ERR_INVALID_SHAPE_BLENDING: i32 = 7;
/// `RefitRail` / `RefitRails` tolerance is negative, non-finite, or exceeds bound.
pub const ERR_INVALID_REFIT_TOLERANCE: i32 = 8;
/// Invalid station count or degenerate/non-finite rail span for `Sweep2`.
pub const ERR_INVALID_STATIONS_OR_SPAN: i32 = 9;

/// Shape-blending law between sections or toward a `Point` apex.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeBlending {
    /// Cubic Hermite S-curve (`3u^2 - 2u^3`) with zero slope at ends (default).
    Local = 0,
    /// Exact linear taper (`u`).
    Global = 1,
}

impl ShapeBlending {
    /// Parse a `ShapeBlending` mode string (case-insensitive ASCII).
    pub fn parse(text: &str) -> Result<Self, SweepOptionError> {
        let trimmed = text.trim();
        if trimmed.eq_ignore_ascii_case("local") {
            Ok(Self::Local)
        } else if trimmed.eq_ignore_ascii_case("global") {
            Ok(Self::Global)
        } else {
            Err(SweepOptionError::InvalidShapeBlending)
        }
    }

    /// Decode from a C ABI `u32` code.
    pub fn from_code(code: u32) -> Result<Self, SweepOptionError> {
        match code {
            0 => Ok(Self::Local),
            1 => Ok(Self::Global),
            _ => Err(SweepOptionError::InvalidShapeBlending),
        }
    }

    /// Evaluate the blending curve for normalized parameter `u` in `[0.0, 1.0]`.
    #[inline]
    pub fn eval(self, u: f64) -> f64 {
        let clamped = u.clamp(0.0, 1.0);
        match self {
            Self::Local => clamped * clamped * (3.0 - 2.0 * clamped),
            Self::Global => clamped,
        }
    }
}

/// Domain validation errors returned by the sweep-option planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SweepOptionError {
    InvalidRailCount,
    AllPointSections,
    ClosedRequiresClosedRail,
    ClosedWithPoint,
    MaintainHeightSweep1,
    InvalidShapeBlending,
    InvalidRefitTolerance,
    InvalidStationsOrSpan,
}

impl SweepOptionError {
    /// Map domain error to its stable C ABI error code.
    pub const fn code(self) -> i32 {
        match self {
            Self::InvalidRailCount => ERR_INVALID_RAIL_COUNT,
            Self::AllPointSections => ERR_ALL_POINT_SECTIONS,
            Self::ClosedRequiresClosedRail => ERR_CLOSED_REQUIRES_CLOSED_RAIL,
            Self::ClosedWithPoint => ERR_CLOSED_WITH_POINT,
            Self::MaintainHeightSweep1 => ERR_MAINTAIN_HEIGHT_SWEEP1,
            Self::InvalidShapeBlending => ERR_INVALID_SHAPE_BLENDING,
            Self::InvalidRefitTolerance => ERR_INVALID_REFIT_TOLERANCE,
            Self::InvalidStationsOrSpan => ERR_INVALID_STATIONS_OR_SPAN,
        }
    }
}

/// Raw options supplied by a `Sweep1` or `Sweep2` caller.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SweepOptionRequest {
    pub rail_count: u32,
    pub rail_a_closed: bool,
    pub rail_b_closed: bool,
    pub section_count: usize,
    pub closed_sweep: bool,
    pub has_start_point: bool,
    pub has_end_point: bool,
    pub maintain_height: bool,
    pub shape_blending: ShapeBlending,
    pub refit_tolerance: f64,
}

/// Validated, normalized sweep option plan.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SweepOptionPlan {
    pub rail_count: u32,
    pub closed_sweep: u8,
    pub has_start_point: u8,
    pub has_end_point: u8,
    pub maintain_height: u8,
    pub shape_blending: u32,
    pub refit_enabled: u8,
    pub _pad: [u8; 3],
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
    if req.maintain_height && req.rail_count == 1 {
        return Err(SweepOptionError::MaintainHeightSweep1);
    }
    if req.closed_sweep && (req.has_start_point || req.has_end_point) {
        return Err(SweepOptionError::ClosedWithPoint);
    }
    if req.closed_sweep {
        let rails_closed = if req.rail_count == 1 {
            req.rail_a_closed
        } else {
            req.rail_a_closed && req.rail_b_closed
        };
        if !rails_closed {
            return Err(SweepOptionError::ClosedRequiresClosedRail);
        }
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
        closed_sweep: u8::from(req.closed_sweep),
        has_start_point: u8::from(req.has_start_point),
        has_end_point: u8::from(req.has_end_point),
        maintain_height: u8::from(req.maintain_height),
        shape_blending: req.shape_blending as u32,
        refit_enabled: u8::from(refit_enabled),
        _pad: [0; 3],
        refit_tolerance: if refit_enabled {
            req.refit_tolerance
        } else {
            0.0
        },
    })
}

/// Compute per-station `(sx, sy, sz)` local-frame scale factors for `Sweep1` or `Sweep2`.
///
/// * For `Sweep1` (`rail_count == 1`), `station_spans` is ignored and base scale is `1.0`.
/// * For `Sweep2` (`rail_count == 2`), `base_span` must be `>= MIN_SPAN_LENGTH` and
///   `station_spans` must contain `station_count` finite spans `>= MIN_SPAN_LENGTH`.
///   - `maintain_height == false`: uniform similarity scale `(w, w, w)` where `w = span / base_span`.
///   - `maintain_height == true`: width-only scale `(w, 1.0, 1.0)` preserving section height.
/// * When `has_start_point` and/or `has_end_point` is set, every axis scale is multiplied by
///   the `ShapeBlending` taper factor (`0.0` at the apex station, `1.0` at full section).
#[allow(clippy::too_many_arguments)]
pub fn compute_station_scales(
    station_count: usize,
    rail_count: u32,
    base_span: f64,
    station_spans: &[f64],
    maintain_height: bool,
    has_start_point: bool,
    has_end_point: bool,
    shape_blending: ShapeBlending,
) -> Result<Vec<[f64; 3]>, SweepOptionError> {
    if rail_count != 1 && rail_count != 2 {
        return Err(SweepOptionError::InvalidRailCount);
    }
    if maintain_height && rail_count == 1 {
        return Err(SweepOptionError::MaintainHeightSweep1);
    }
    if !(2..=MAX_SWEEP_STATIONS).contains(&station_count) {
        return Err(SweepOptionError::InvalidStationsOrSpan);
    }
    if rail_count == 2 {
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
    }

    let denom = (station_count - 1) as f64;
    let mut scales = Vec::with_capacity(station_count);
    for i in 0..station_count {
        let t = (i as f64) / denom;
        let taper = match (has_start_point, has_end_point) {
            (false, false) => 1.0,
            (true, false) => shape_blending.eval(t),
            (false, true) => shape_blending.eval(1.0 - t),
            (true, true) => {
                let u = if t <= 0.5 { 2.0 * t } else { 2.0 * (1.0 - t) };
                shape_blending.eval(u)
            }
        };

        let (wx, wy, wz) = if rail_count == 2 {
            let span = station_spans
                .get(i)
                .copied()
                .ok_or(SweepOptionError::InvalidStationsOrSpan)?;
            let width_scale = span / base_span;
            if maintain_height {
                (width_scale, 1.0, 1.0)
            } else {
                (width_scale, width_scale, width_scale)
            }
        } else {
            (1.0, 1.0, 1.0)
        };

        scales.push([wx * taper, wy * taper, wz * taper]);
    }
    Ok(scales)
}

/// Compute an initial control-point budget for `RefitRail` / `RefitRails` given a rail's
/// arc length and target tolerance (`OURS:` clamped to `[8, 128]`).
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
    let est = (ratio.powf(0.25) * 4.0).ceil();
    let clamped = est.clamp(8.0, 128.0) as u32;
    Ok(clamped)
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

/// Parse a UTF-8 `ShapeBlending` mode string (`"Local"` -> 0, `"Global"` -> 1).
///
/// Returns `ERR_OK` (0) on success, `ERR_INVALID_SHAPE_BLENDING` (7) on unknown mode,
/// or `ERR_INVALID_ABI` (-1) on invalid pointer/length/overlap/UTF-8.
/// On non-zero return codes `out_code` is never written.
///
/// # Safety
/// `mode` must reference `mode_len` readable bytes (or be null when `mode_len == 0`),
/// `out_code` must reference one writable aligned `u32`, and their byte spans must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_parse_blending_v1(
    mode: *const u8,
    mode_len: usize,
    out_code: *mut u32,
) -> i32 {
    if mode_len > MAX_MODE_BYTES || !raw_span_is_valid(out_code.cast_const(), 1) {
        return ERR_INVALID_ABI;
    }
    if !raw_span_is_valid(mode, mode_len) {
        return ERR_INVALID_ABI;
    }
    if ranges_overlap(
        byte_range(mode, mode_len),
        byte_range(out_code.cast_const(), 1),
    ) {
        return ERR_INVALID_ABI;
    }
    let Some(bytes) = (unsafe { checked_slice(mode, mode_len) }) else {
        return ERR_INVALID_ABI;
    };
    let Ok(mode_str) = std::str::from_utf8(bytes) else {
        return ERR_INVALID_ABI;
    };
    match ShapeBlending::parse(mode_str) {
        Ok(blending) => {
            unsafe { ptr::write(out_code, blending as u32) };
            ERR_OK
        }
        Err(err) => err.code(),
    }
}

/// Validate `Sweep1` / `Sweep2` options and write the normalized `SweepOptionPlan` to `out_plan`.
///
/// Returns `ERR_OK` (0) on acceptance, a positive domain error code (`2..=8`) on refusal,
/// or `ERR_INVALID_ABI` (-1) on malformed ABI arguments.
/// On non-zero return codes `out_plan` is never written.
///
/// # Safety
/// `out_plan` must reference one writable aligned `SweepOptionPlan`.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_validate_v1(
    rail_count: u32,
    rail_a_closed: u8,
    rail_b_closed: u8,
    section_count: usize,
    closed_sweep: u8,
    has_start_point: u8,
    has_end_point: u8,
    maintain_height: u8,
    shape_blending_code: u32,
    refit_tolerance: f64,
    out_plan: *mut SweepOptionPlan,
) -> i32 {
    if !raw_span_is_valid(out_plan.cast_const(), 1) {
        return ERR_INVALID_ABI;
    }
    if rail_a_closed > 1
        || rail_b_closed > 1
        || closed_sweep > 1
        || has_start_point > 1
        || has_end_point > 1
        || maintain_height > 1
    {
        return ERR_INVALID_ABI;
    }
    let blending = match ShapeBlending::from_code(shape_blending_code) {
        Ok(b) => b,
        Err(err) => return err.code(),
    };
    let req = SweepOptionRequest {
        rail_count,
        rail_a_closed: rail_a_closed != 0,
        rail_b_closed: rail_b_closed != 0,
        section_count,
        closed_sweep: closed_sweep != 0,
        has_start_point: has_start_point != 0,
        has_end_point: has_end_point != 0,
        maintain_height: maintain_height != 0,
        shape_blending: blending,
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

/// Compute per-station `[sx, sy, sz]` scale triples for `Sweep1` or `Sweep2`.
///
/// Writes `3 * station_count` `f64` values to `out_scales` and writes `3 * station_count`
/// to `out_len`.
///
/// * If `out_cap < 3 * station_count`, writes `3 * station_count` to `out_len`, leaves
///   `out_scales` untouched, and returns `ERR_SHORT_BUFFER` (1).
/// * On `ERR_INVALID_ABI` (-1) or domain errors (`2..=9`), neither `out_scales` nor
///   `out_len` is written.
///
/// # Safety
/// All non-empty pointer spans must be valid, aligned, caller-owned allocations, and
/// input/output spans must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_station_scales_v1(
    station_count: usize,
    rail_count: u32,
    base_span: f64,
    station_spans: *const f64,
    station_spans_len: usize,
    maintain_height: u8,
    has_start_point: u8,
    has_end_point: u8,
    shape_blending_code: u32,
    out_scales: *mut f64,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID_ABI;
    }
    if maintain_height > 1 || has_start_point > 1 || has_end_point > 1 {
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

    let blending = match ShapeBlending::from_code(shape_blending_code) {
        Ok(b) => b,
        Err(err) => return err.code(),
    };
    let Some(spans) = (unsafe { checked_slice(station_spans, station_spans_len) }) else {
        return ERR_INVALID_ABI;
    };

    let scales = match compute_station_scales(
        station_count,
        rail_count,
        base_span,
        spans,
        maintain_height != 0,
        has_start_point != 0,
        has_end_point != 0,
        blending,
    ) {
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

#[cfg(test)]
mod tests {
    use std::mem::MaybeUninit;

    use super::*;

    fn default_req(rail_count: u32) -> SweepOptionRequest {
        SweepOptionRequest {
            rail_count,
            rail_a_closed: false,
            rail_b_closed: false,
            section_count: 1,
            closed_sweep: false,
            has_start_point: false,
            has_end_point: false,
            maintain_height: false,
            shape_blending: ShapeBlending::Local,
            refit_tolerance: 0.0,
        }
    }

    #[test]
    fn default_sweep1_and_sweep2_options_validate_cleanly() {
        let p1 = validate_sweep_options(default_req(1)).unwrap();
        assert_eq!(p1.rail_count, 1);
        assert_eq!(p1.closed_sweep, 0);
        assert_eq!(p1.maintain_height, 0);
        assert_eq!(p1.refit_enabled, 0);
        assert_eq!(p1.shape_blending, ShapeBlending::Local as u32);

        let p2 = validate_sweep_options(default_req(2)).unwrap();
        assert_eq!(p2.rail_count, 2);
        assert_eq!(p2.maintain_height, 0);
    }

    #[test]
    fn closed_sweep_requires_closed_rails_and_refuses_point() {
        let mut req1 = default_req(1);
        req1.closed_sweep = true;
        assert_eq!(
            validate_sweep_options(req1),
            Err(SweepOptionError::ClosedRequiresClosedRail)
        );
        req1.rail_a_closed = true;
        assert!(validate_sweep_options(req1).is_ok());

        req1.has_start_point = true;
        assert_eq!(
            validate_sweep_options(req1),
            Err(SweepOptionError::ClosedWithPoint)
        );

        let mut req2 = default_req(2);
        req2.closed_sweep = true;
        req2.rail_a_closed = true;
        req2.rail_b_closed = false;
        assert_eq!(
            validate_sweep_options(req2),
            Err(SweepOptionError::ClosedRequiresClosedRail)
        );
        req2.rail_b_closed = true;
        assert!(validate_sweep_options(req2).is_ok());
    }

    #[test]
    fn point_and_maintain_height_and_refit_rules() {
        let mut all_pts = default_req(1);
        all_pts.section_count = 0;
        all_pts.has_start_point = true;
        all_pts.has_end_point = true;
        assert_eq!(
            validate_sweep_options(all_pts),
            Err(SweepOptionError::AllPointSections)
        );

        let mut mh1 = default_req(1);
        mh1.maintain_height = true;
        assert_eq!(
            validate_sweep_options(mh1),
            Err(SweepOptionError::MaintainHeightSweep1)
        );

        let mut mh2 = default_req(2);
        mh2.maintain_height = true;
        assert_eq!(validate_sweep_options(mh2).unwrap().maintain_height, 1);

        for bad_tol in [
            -1.0,
            -1e-12,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e9,
        ] {
            let mut r = default_req(1);
            r.refit_tolerance = bad_tol;
            assert_eq!(
                validate_sweep_options(r),
                Err(SweepOptionError::InvalidRefitTolerance)
            );
        }

        let mut good_refit = default_req(2);
        good_refit.refit_tolerance = 0.01;
        let plan = validate_sweep_options(good_refit).unwrap();
        assert_eq!(plan.refit_enabled, 1);
        assert!((plan.refit_tolerance - 0.01).abs() < 1e-15);
    }

    #[test]
    fn station_scales_maintain_height_vs_uniform_and_blending() {
        let spans = [4.0, 6.0, 8.0];
        let uniform =
            compute_station_scales(3, 2, 4.0, &spans, false, false, false, ShapeBlending::Local)
                .unwrap();
        assert_eq!(
            uniform,
            vec![[1.0, 1.0, 1.0], [1.5, 1.5, 1.5], [2.0, 2.0, 2.0]]
        );

        let mh =
            compute_station_scales(3, 2, 4.0, &spans, true, false, false, ShapeBlending::Local)
                .unwrap();
        assert_eq!(mh, vec![[1.0, 1.0, 1.0], [1.5, 1.0, 1.0], [2.0, 1.0, 1.0]]);

        // Point taper: Global is linear, Local is cubic Hermite (3u^2 - 2u^3).
        let global =
            compute_station_scales(5, 1, 1.0, &[], false, true, false, ShapeBlending::Global)
                .unwrap();
        let local =
            compute_station_scales(5, 1, 1.0, &[], false, true, false, ShapeBlending::Local)
                .unwrap();
        assert!((global[0][0] - 0.0).abs() < 1e-15);
        assert!((global[1][0] - 0.25).abs() < 1e-15);
        assert!((global[2][0] - 0.5).abs() < 1e-15);
        assert!((global[4][0] - 1.0).abs() < 1e-15);

        // At u = 0.25, 3*(0.25)^2 - 2*(0.25)^3 = 0.1875 - 0.03125 = 0.15625 != 0.25.
        assert!((local[1][0] - 0.15625).abs() < 1e-15);
        assert!((local[2][0] - 0.5).abs() < 1e-15);
        assert!((local[3][0] - 0.84375).abs() < 1e-15);

        // Both start and end point: symmetric dome peaking at midpoint.
        let both = compute_station_scales(5, 1, 1.0, &[], false, true, true, ShapeBlending::Global)
            .unwrap();
        assert!((both[0][0] - 0.0).abs() < 1e-15);
        assert!((both[1][0] - 0.5).abs() < 1e-15);
        assert!((both[2][0] - 1.0).abs() < 1e-15);
        assert!((both[3][0] - 0.5).abs() < 1e-15);
        assert!((both[4][0] - 0.0).abs() < 1e-15);
    }

    #[test]
    fn ffi_maybe_uninit_validate_and_parse_blending() {
        let mut plan = MaybeUninit::<SweepOptionPlan>::uninit();
        let rc = unsafe {
            narwhal_pure_core_sweep_validate_v1(2, 1, 1, 1, 1, 0, 0, 1, 1, 0.05, plan.as_mut_ptr())
        };
        assert_eq!(rc, ERR_OK);
        let plan = unsafe { plan.assume_init() };
        assert_eq!(plan.rail_count, 2);
        assert_eq!(plan.closed_sweep, 1);
        assert_eq!(plan.maintain_height, 1);
        assert_eq!(plan.shape_blending, 1);
        assert_eq!(plan.refit_enabled, 1);
        assert!((plan.refit_tolerance - 0.05).abs() < 1e-15);

        let mut code = MaybeUninit::<u32>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_sweep_parse_blending_v1(b"Global".as_ptr(), 6, code.as_mut_ptr())
            },
            ERR_OK
        );
        assert_eq!(unsafe { code.assume_init() }, 1);

        // Overlap check between mode buffer and out_code.
        let mut buf = [0u32; 4];
        let overlap_rc = unsafe {
            narwhal_pure_core_sweep_parse_blending_v1(
                buf.as_ptr().cast::<u8>(),
                4,
                buf.as_mut_ptr(),
            )
        };
        assert_eq!(overlap_rc, ERR_INVALID_ABI);
    }

    #[test]
    fn ffi_station_scales_maybe_uninit_short_buffer_ok_and_overlap() {
        let spans = [2.0_f64, 4.0, 6.0];
        let mut out_len = MaybeUninit::<usize>::uninit();
        let mut out_scales = [MaybeUninit::<f64>::uninit(); 9];

        // Short buffer returns ERR_SHORT_BUFFER and writes required length (9).
        let rc_short = unsafe {
            narwhal_pure_core_sweep_station_scales_v1(
                3,
                2,
                2.0,
                spans.as_ptr(),
                spans.len(),
                1,
                0,
                0,
                0,
                out_scales.as_mut_ptr().cast::<f64>(),
                4,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT_BUFFER);
        assert_eq!(unsafe { out_len.assume_init() }, 9);

        // Full capacity succeeds and writes all 9 f64 values.
        let rc_ok = unsafe {
            narwhal_pure_core_sweep_station_scales_v1(
                3,
                2,
                2.0,
                spans.as_ptr(),
                spans.len(),
                1,
                0,
                0,
                0,
                out_scales.as_mut_ptr().cast::<f64>(),
                9,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, ERR_OK);
        assert_eq!(unsafe { out_len.assume_init() }, 9);
        let values: Vec<f64> = out_scales
            .iter()
            .map(|v| unsafe { v.assume_init() })
            .collect();
        assert_eq!(values, vec![1.0, 1.0, 1.0, 2.0, 1.0, 1.0, 3.0, 1.0, 1.0]);

        // Input/output overlap is rejected before any writes.
        let mut alias = [2.0_f64, 4.0, 6.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let mut alias_len: usize = 0xDEAD;
        let rc_alias = unsafe {
            narwhal_pure_core_sweep_station_scales_v1(
                3,
                2,
                2.0,
                alias.as_ptr(),
                3,
                1,
                0,
                0,
                0,
                alias.as_mut_ptr(),
                9,
                &mut alias_len,
            )
        };
        assert_eq!(rc_alias, ERR_INVALID_ABI);
        assert_eq!(alias_len, 0xDEAD);
        assert_eq!(alias[0..3], [2.0, 4.0, 6.0]);
    }
}
