//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure UV domain validation, parameter normalization, and split planning for
//! `Split` `Isocurve` on single surfaces.
//!
//! Python owns OCCT face parameter projection and exact B-Rep splitting; Rust
//! validates the UV domain, enforces strict interior split parameters,
//! handles periodic wrapping, and produces sorted, deduplicated U/V split lists.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

pub const DIR_U: u8 = 1;
pub const DIR_V: u8 = 2;
pub const DIR_BOTH: u8 = 3;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_INVALID_DIRECTION: i32 = 2;
pub const ERR_INVALID_DOMAIN: i32 = 3;
pub const ERR_NON_INTERIOR: i32 = 4;
pub const ERR_OUT_OF_DOMAIN: i32 = 5;
pub const ERR_INVALID: i32 = -1;

/// OURS: Conservative cap on split point picks per invocation.
pub const MAX_SPLIT_POINTS: usize = 65_536;
const MAX_DIRECTION_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitPlanError {
    InvalidDirection,
    InvalidDomain,
    NonInterior,
    OutOfDomain,
}

impl SplitPlanError {
    #[must_use]
    pub const fn code(self) -> i32 {
        match self {
            Self::InvalidDirection => ERR_INVALID_DIRECTION,
            Self::InvalidDomain => ERR_INVALID_DOMAIN,
            Self::NonInterior => ERR_NON_INTERIOR,
            Self::OutOfDomain => ERR_OUT_OF_DOMAIN,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IsocurveSplitPlan {
    pub direction: u8,
    /// Constant-U cut parameters (curves where V varies, i.e., `Direction=V` / OCCT `UIso(u)`).
    pub u_params: Vec<f64>,
    /// Constant-V cut parameters (curves where U varies, i.e., `Direction=U` / OCCT `VIso(v)`).
    pub v_params: Vec<f64>,
}

/// Parse a `Split` `Isocurve` direction token (`U`, `V`, or `Both`).
pub fn parse_direction(raw: &str) -> Result<u8, SplitPlanError> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("u") {
        Ok(DIR_U)
    } else if trimmed.eq_ignore_ascii_case("v") {
        Ok(DIR_V)
    } else if trimmed.eq_ignore_ascii_case("both") {
        Ok(DIR_BOTH)
    } else {
        Err(SplitPlanError::InvalidDirection)
    }
}

fn validate_axis_domain(domain: [f64; 2], period: f64) -> Result<f64, SplitPlanError> {
    let [lo, hi] = domain;
    if !lo.is_finite() || !hi.is_finite() || hi <= lo || !period.is_finite() || period < 0.0 {
        return Err(SplitPlanError::InvalidDomain);
    }
    let span = hi - lo;
    if period > 0.0 && span > period + 1e-9 * period.max(1.0) {
        return Err(SplitPlanError::InvalidDomain);
    }
    Ok(span)
}

fn axis_eps(span: f64, param_tol: f64) -> f64 {
    if param_tol > 0.0 {
        param_tol
    } else {
        (span * 1e-9).max(1e-12)
    }
}

fn wrap_periodic(value: f64, lo: f64, hi: f64, period: f64, eps: f64) -> f64 {
    if period <= 0.0 || (value >= lo - eps && value <= hi + eps) {
        return value;
    }
    let cycles = ((value - lo) / period).floor();
    let mut wrapped = value - cycles * period;
    if wrapped < lo - eps {
        wrapped += period;
    } else if wrapped > hi + eps && (wrapped - period) >= lo - eps {
        wrapped -= period;
    }
    wrapped
}

fn dedup_sorted(values: &mut Vec<f64>, eps: f64) {
    values.sort_by(f64::total_cmp);
    let mut out: Vec<f64> = Vec::with_capacity(values.len());
    for &v in values.iter() {
        if out.last().is_none_or(|&prev| (v - prev).abs() > eps) {
            out.push(v);
        }
    }
    *values = out;
}

/// Validate a surface UV domain and plan sorted, deduplicated strict-interior
/// isocurve split parameters for `U`, `V`, or `Both`.
///
/// Reference CAD convention (`Surface.IsoCurve`):
/// - A **U isocurve** (`Direction=U`) is a curve along which `u` varies and `v` is constant
///   (OCCT `VIso(v)`), so it requires `v` strictly inside `(v0 + v_eps, v1 - v_eps)` and emits
///   constant-V parameters in `v_params`.
/// - A **V isocurve** (`Direction=V`) is a curve along which `v` varies and `u` is constant
///   (OCCT `UIso(u)`), so it requires `u` strictly inside `(u0 + u_eps, u1 - u_eps)` and emits
///   constant-U parameters in `u_params`.
/// - `Direction=Both` cuts along both constant-`u` and constant-`v` isocurves.
///
/// OURS:
/// - Default direction is `U` at the command layer; here `direction_text` must be
///   explicitly `U`, `V`, or `Both` (case-insensitive).
/// - The non-constant axis only needs to lie within `[lo - eps, hi + eps]` so a point picked
///   on a U-boundary edge still splits along a U isocurve (constant `v`) when `Direction=U`.
pub fn plan_isocurve_splits(
    u_domain: [f64; 2],
    v_domain: [f64; 2],
    u_period: f64,
    v_period: f64,
    direction_text: &str,
    uv_points: &[[f64; 2]],
    param_tol: f64,
) -> Result<IsocurveSplitPlan, SplitPlanError> {
    let direction = parse_direction(direction_text)?;
    if !param_tol.is_finite() || param_tol < 0.0 {
        return Err(SplitPlanError::InvalidDomain);
    }
    let u_span = validate_axis_domain(u_domain, u_period)?;
    let v_span = validate_axis_domain(v_domain, v_period)?;
    if uv_points.is_empty() {
        return Err(SplitPlanError::NonInterior);
    }
    if uv_points.len() > MAX_SPLIT_POINTS {
        return Err(SplitPlanError::InvalidDomain);
    }

    let [u0, u1] = u_domain;
    let [v0, v1] = v_domain;
    let u_eps = axis_eps(u_span, param_tol);
    let v_eps = axis_eps(v_span, param_tol);

    // Direction=U -> U isocurve (u varies, constant v -> v_params).
    // Direction=V -> V isocurve (v varies, constant u -> u_params).
    let need_const_v = direction == DIR_U || direction == DIR_BOTH;
    let need_const_u = direction == DIR_V || direction == DIR_BOTH;

    let mut u_params = Vec::new();
    let mut v_params = Vec::new();

    for &[raw_u, raw_v] in uv_points {
        if !raw_u.is_finite() || !raw_v.is_finite() {
            return Err(SplitPlanError::OutOfDomain);
        }
        let u = wrap_periodic(raw_u, u0, u1, u_period, u_eps);
        let v = wrap_periodic(raw_v, v0, v1, v_period, v_eps);

        if u < u0 - u_eps || u > u1 + u_eps || v < v0 - v_eps || v > v1 + v_eps {
            return Err(SplitPlanError::OutOfDomain);
        }
        if need_const_u && !(u > u0 + u_eps && u < u1 - u_eps) {
            return Err(SplitPlanError::NonInterior);
        }
        if need_const_v && !(v > v0 + v_eps && v < v1 - v_eps) {
            return Err(SplitPlanError::NonInterior);
        }
        if need_const_u {
            u_params.push(u);
        }
        if need_const_v {
            v_params.push(v);
        }
    }

    dedup_sorted(&mut u_params, u_eps);
    dedup_sorted(&mut v_params, v_eps);

    Ok(IsocurveSplitPlan {
        direction,
        u_params,
        v_params,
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

/// Plan sorted, deduplicated strict-interior UV isocurve split parameters across
/// the C ABI into caller-owned buffers.
///
/// Returns:
/// - `0`: success; `*out_direction` receives `DIR_U` (1), `DIR_V` (2), or `DIR_BOTH` (3),
///   `*out_u_len` and `*out_v_len` receive the exact parameter counts, and
///   `out_u_params[..*out_u_len]` / `out_v_params[..*out_v_len]` receive sorted ascending parameters.
/// - `1`: `out_u_capacity` or `out_v_capacity` is smaller than needed; `*out_u_len` and
///   `*out_v_len` receive the required counts, and `out_direction` / `out_u_params` /
///   `out_v_params` are not written.
/// - `2`: invalid direction string.
/// - `3`: invalid or degenerate UV domain / tolerance / admission count.
/// - `4`: empty UV list or boundary-only parameter (not strictly interior).
/// - `5`: UV parameter lies outside the surface domain.
/// - `-1`: malformed ABI pointer, non-UTF-8 direction, exceeded cap, or overlapping buffers;
///   no outputs are written.
///
/// # Safety
/// Non-empty input buffers must be readable and initialized for their counts, output buffers
/// must be writable and aligned for their capacities, and all output spans must be disjoint from
/// all input spans and from one another.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_plan_isocurve_split_v1(
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
    u_period: f64,
    v_period: f64,
    param_tol: f64,
    direction: *const u8,
    direction_len: usize,
    uv_points: *const f64,
    uv_count: usize,
    out_direction: *mut u8,
    out_u_params: *mut f64,
    out_u_capacity: usize,
    out_u_len: *mut usize,
    out_v_params: *mut f64,
    out_v_capacity: usize,
    out_v_len: *mut usize,
) -> i32 {
    if direction_len > MAX_DIRECTION_BYTES
        || uv_count > MAX_SPLIT_POINTS
        || out_u_capacity > MAX_SPLIT_POINTS
        || out_v_capacity > MAX_SPLIT_POINTS
    {
        return ERR_INVALID;
    }
    let Some(uv_scalars) = uv_count.checked_mul(2) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(direction, direction_len)
        || !raw_span_is_valid(uv_points, uv_scalars)
        || out_direction.is_null()
        || !raw_span_is_valid(out_direction.cast_const(), 1)
        || !raw_span_is_valid(out_u_params.cast_const(), out_u_capacity)
        || out_u_len.is_null()
        || !raw_span_is_valid(out_u_len.cast_const(), 1)
        || !raw_span_is_valid(out_v_params.cast_const(), out_v_capacity)
        || out_v_len.is_null()
        || !raw_span_is_valid(out_v_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }

    let Some(dir_span) = byte_span(direction, direction_len) else {
        return ERR_INVALID;
    };
    let Some(uv_span) = byte_span(uv_points, uv_scalars) else {
        return ERR_INVALID;
    };
    let Some(out_dir_span) = byte_span(out_direction.cast_const(), 1) else {
        return ERR_INVALID;
    };
    let Some(out_u_span) = byte_span(out_u_params.cast_const(), out_u_capacity) else {
        return ERR_INVALID;
    };
    let Some(out_ulen_span) = byte_span(out_u_len.cast_const(), 1) else {
        return ERR_INVALID;
    };
    let Some(out_v_span) = byte_span(out_v_params.cast_const(), out_v_capacity) else {
        return ERR_INVALID;
    };
    let Some(out_vlen_span) = byte_span(out_v_len.cast_const(), 1) else {
        return ERR_INVALID;
    };

    if has_buffer_overlap(
        &[dir_span, uv_span],
        &[
            out_dir_span,
            out_u_span,
            out_ulen_span,
            out_v_span,
            out_vlen_span,
        ],
    ) {
        return ERR_INVALID;
    }

    let Some(dir_bytes) = (unsafe { checked_slice(direction, direction_len) }) else {
        return ERR_INVALID;
    };
    let Ok(dir_str) = std::str::from_utf8(dir_bytes) else {
        return ERR_INVALID;
    };
    let Some(uv_flat) = (unsafe { checked_slice(uv_points, uv_scalars) }) else {
        return ERR_INVALID;
    };
    let pairs: Vec<[f64; 2]> = uv_flat.chunks_exact(2).map(|c| [c[0], c[1]]).collect();

    let plan = match plan_isocurve_splits(
        [u0, u1],
        [v0, v1],
        u_period,
        v_period,
        dir_str,
        &pairs,
        param_tol,
    ) {
        Ok(plan) => plan,
        Err(err) => return err.code(),
    };

    let need_u = plan.u_params.len();
    let need_v = plan.v_params.len();
    unsafe {
        out_u_len.write(need_u);
        out_v_len.write(need_v);
    }
    if out_u_capacity < need_u || out_v_capacity < need_v {
        return ERR_SHORT;
    }
    unsafe {
        out_direction.write(plan.direction);
        if need_u > 0 {
            std::ptr::copy_nonoverlapping(plan.u_params.as_ptr(), out_u_params, need_u);
        }
        if need_v > 0 {
            std::ptr::copy_nonoverlapping(plan.v_params.as_ptr(), out_v_params, need_v);
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;
    use std::mem::MaybeUninit;

    #[test]
    fn parses_valid_and_invalid_directions() {
        assert_eq!(parse_direction("U"), Ok(DIR_U));
        assert_eq!(parse_direction(" u "), Ok(DIR_U));
        assert_eq!(parse_direction("v"), Ok(DIR_V));
        assert_eq!(parse_direction("Both"), Ok(DIR_BOTH));
        assert_eq!(parse_direction("BOTH"), Ok(DIR_BOTH));
        assert_eq!(parse_direction(""), Err(SplitPlanError::InvalidDirection));
        assert_eq!(parse_direction("UV"), Err(SplitPlanError::InvalidDirection));
    }

    #[test]
    fn plans_sorted_deduplicated_interior_splits() {
        let pts = [[7.0, 2.0], [3.0, 4.0], [3.0 + 1e-12, 8.0], [5.0, 5.0]];
        // Direction=U: U isocurve (u varies, v is constant -> v_params)
        let plan_u = plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "U", &pts, 1e-9)
            .expect("U split plan");
        assert_eq!(plan_u.direction, DIR_U);
        assert!(plan_u.u_params.is_empty());
        assert_eq!(plan_u.v_params, vec![2.0, 4.0, 5.0, 8.0]);

        // Direction=V: V isocurve (v varies, u is constant -> u_params)
        let plan_v = plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "V", &pts, 1e-9)
            .expect("V split plan");
        assert_eq!(plan_v.direction, DIR_V);
        assert_eq!(plan_v.u_params, vec![3.0, 5.0, 7.0]);
        assert!(plan_v.v_params.is_empty());

        let plan_both =
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "Both", &pts, 1e-9)
                .expect("Both split plan");
        assert_eq!(plan_both.direction, DIR_BOTH);
        assert_eq!(plan_both.u_params, vec![3.0, 5.0, 7.0]);
        assert_eq!(plan_both.v_params, vec![2.0, 4.0, 5.0, 8.0]);
    }

    #[test]
    fn u_isocurve_is_constant_v_and_v_isocurve_is_constant_u() {
        // Asymmetric pick (u=3, v=1) on [0, 10] x [0, 6]:
        // Direction=U cuts along y=1 (constant v=1, u varies) -> v_params=[1.0], u_params=[].
        // Direction=V cuts along x=3 (constant u=3, v varies) -> u_params=[3.0], v_params=[].
        let pick = [[3.0, 1.0]];
        let plan_u = plan_isocurve_splits([0.0, 10.0], [0.0, 6.0], 0.0, 0.0, "U", &pick, 1e-9)
            .expect("Direction=U");
        assert!(plan_u.u_params.is_empty());
        assert_eq!(plan_u.v_params, vec![1.0]);

        let plan_v = plan_isocurve_splits([0.0, 10.0], [0.0, 6.0], 0.0, 0.0, "V", &pick, 1e-9)
            .expect("Direction=V");
        assert_eq!(plan_v.u_params, vec![3.0]);
        assert!(plan_v.v_params.is_empty());

        // Same asymmetric pick with default tolerance (param_tol = 0.0).
        let plan_u_default =
            plan_isocurve_splits([0.0, 10.0], [0.0, 6.0], 0.0, 0.0, "U", &pick, 0.0)
                .expect("Direction=U default tol");
        assert_eq!(plan_u_default.direction, DIR_U);
        assert!(plan_u_default.u_params.is_empty());
        assert_eq!(plan_u_default.v_params, vec![1.0]);

        let plan_v_default =
            plan_isocurve_splits([0.0, 10.0], [0.0, 6.0], 0.0, 0.0, "V", &pick, 0.0)
                .expect("Direction=V default tol");
        assert_eq!(plan_v_default.direction, DIR_V);
        assert_eq!(plan_v_default.u_params, vec![3.0]);
        assert!(plan_v_default.v_params.is_empty());
    }

    #[test]
    fn plans_u_v_both_and_periodic_with_literal_expectations() {
        // Direction=U (constant v): u=0/u=10 on U-boundary allowed; near-duplicate v deduped.
        let plan_u = plan_isocurve_splits(
            [0.0, 10.0],
            [0.0, 10.0],
            0.0,
            0.0,
            "U",
            &[[0.0, 7.0], [10.0, 3.0], [8.0, 3.0 + 5e-10]],
            1e-9,
        )
        .expect("Direction=U literal case");
        assert_eq!(plan_u.direction, DIR_U);
        assert!(plan_u.u_params.is_empty());
        assert_eq!(plan_u.v_params, vec![3.0, 7.0]);

        // Direction="v" (lowercase, constant u): v=-4/v=6 on V-boundary allowed; duplicate u deduped.
        let plan_v = plan_isocurve_splits(
            [0.0, 10.0],
            [-4.0, 6.0],
            0.0,
            0.0,
            "v",
            &[[3.0, -4.0], [7.5, 6.0], [3.0, 1.0]],
            1e-9,
        )
        .expect("Direction=v literal case");
        assert_eq!(plan_v.direction, DIR_V);
        assert_eq!(plan_v.u_params, vec![3.0, 7.5]);
        assert!(plan_v.v_params.is_empty());

        // Direction="Both" on signed U-domain with duplicate pick and default param_tol = 0.0.
        let plan_both = plan_isocurve_splits(
            [-2.0, 8.0],
            [1.0, 5.0],
            0.0,
            0.0,
            "Both",
            &[[3.0, 2.5], [0.5, 4.0], [3.0, 2.5]],
            0.0,
        )
        .expect("Direction=Both literal case");
        assert_eq!(plan_both.direction, DIR_BOTH);
        assert_eq!(plan_both.u_params, vec![0.5, 3.0]);
        assert_eq!(plan_both.v_params, vec![2.5, 4.0]);

        // Periodic U domain [0, TAU] with Direction=V wraps -0.75 -> TAU - 0.75 and
        // TAU + 1.25 -> 1.25, sorted ascending.
        let plan_periodic = plan_isocurve_splits(
            [0.0, TAU],
            [0.0, 12.0],
            TAU,
            0.0,
            "V",
            &[[-0.75, 6.0], [TAU + 1.25, 4.0]],
            0.0,
        )
        .expect("Periodic U Direction=V literal case");
        assert_eq!(plan_periodic.direction, DIR_V);
        assert_eq!(plan_periodic.u_params.len(), 2);
        assert!((plan_periodic.u_params[0] - 1.25).abs() < 1e-12);
        assert!((plan_periodic.u_params[1] - (TAU - 0.75)).abs() < 1e-12);
        assert!(plan_periodic.v_params.is_empty());
    }

    #[test]
    fn refuses_invalid_direction_domain_boundary_and_out_of_domain_cases() {
        assert_eq!(
            plan_isocurve_splits(
                [0.0, 10.0],
                [0.0, 10.0],
                0.0,
                0.0,
                "Diag",
                &[[5.0, 5.0]],
                0.0
            ),
            Err(SplitPlanError::InvalidDirection)
        );
        assert_eq!(
            plan_isocurve_splits([10.0, 0.0], [0.0, 10.0], 0.0, 0.0, "U", &[[5.0, 5.0]], 0.0),
            Err(SplitPlanError::InvalidDomain)
        );
        assert_eq!(
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "U", &[], 0.0),
            Err(SplitPlanError::NonInterior)
        );
        // Direction=U requires v strictly interior -> v=0.0 is refused.
        assert_eq!(
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "U", &[[5.0, 0.0]], 0.0),
            Err(SplitPlanError::NonInterior)
        );
        // Direction=V requires u strictly interior -> u=10.0 is refused.
        assert_eq!(
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "V", &[[10.0, 5.0]], 0.0),
            Err(SplitPlanError::NonInterior)
        );
        assert_eq!(
            plan_isocurve_splits(
                [0.0, 10.0],
                [0.0, 10.0],
                0.0,
                0.0,
                "Both",
                &[[5.0, 0.0]],
                0.0
            ),
            Err(SplitPlanError::NonInterior)
        );
        assert_eq!(
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "U", &[[-1.0, 5.0]], 0.0),
            Err(SplitPlanError::OutOfDomain)
        );
        assert_eq!(
            plan_isocurve_splits([0.0, TAU], [0.0, 10.0], TAU, 0.0, "V", &[[TAU, 5.0]], 0.0),
            Err(SplitPlanError::NonInterior)
        );
    }

    #[test]
    fn allows_orthogonal_boundary_but_refuses_split_axis_boundary_and_out_of_domain() {
        // u = 0 is on U-boundary, but v = 5 is strictly interior in V -> valid for Direction=U
        // (which cuts along the U isocurve v = 5).
        let u_edge_pick = [[0.0, 5.0]];
        let plan_u =
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "U", &u_edge_pick, 1e-9)
                .expect("V-interior pick on U-edge should succeed for Direction=U");
        assert!(plan_u.u_params.is_empty());
        assert_eq!(plan_u.v_params, vec![5.0]);

        // Same pick with Direction=V or Direction=Both must be refused as NonInterior
        assert_eq!(
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "V", &u_edge_pick, 1e-9),
            Err(SplitPlanError::NonInterior)
        );
        assert_eq!(
            plan_isocurve_splits(
                [0.0, 10.0],
                [0.0, 10.0],
                0.0,
                0.0,
                "Both",
                &u_edge_pick,
                1e-9
            ),
            Err(SplitPlanError::NonInterior)
        );

        // v = 0 is on V-boundary, u = 5 is strictly interior in U -> valid for Direction=V
        let v_edge_pick = [[5.0, 0.0]];
        let plan_v =
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "V", &v_edge_pick, 1e-9)
                .expect("U-interior pick on V-edge should succeed for Direction=V");
        assert_eq!(plan_v.u_params, vec![5.0]);
        assert!(plan_v.v_params.is_empty());
        assert_eq!(
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "U", &v_edge_pick, 1e-9),
            Err(SplitPlanError::NonInterior)
        );

        // Near-boundary within tol is refused as NonInterior
        assert_eq!(
            plan_isocurve_splits(
                [0.0, 10.0],
                [0.0, 10.0],
                0.0,
                0.0,
                "U",
                &[[5.0, 1e-10]],
                1e-9
            ),
            Err(SplitPlanError::NonInterior)
        );

        // Out-of-domain and non-finite picks are refused as OutOfDomain
        assert_eq!(
            plan_isocurve_splits(
                [0.0, 10.0],
                [0.0, 10.0],
                0.0,
                0.0,
                "U",
                &[[-0.5, 5.0]],
                1e-9
            ),
            Err(SplitPlanError::OutOfDomain)
        );
        assert_eq!(
            plan_isocurve_splits(
                [0.0, 10.0],
                [0.0, 10.0],
                0.0,
                0.0,
                "U",
                &[[f64::NAN, 5.0]],
                1e-9
            ),
            Err(SplitPlanError::OutOfDomain)
        );
        assert_eq!(
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "U", &[], 1e-9),
            Err(SplitPlanError::NonInterior)
        );
    }

    #[test]
    fn wraps_periodic_uv_and_rejects_seam_boundary() {
        // Periodic U domain [0, TAU]: Direction=V cuts at constant u (along V isocurve).
        let plan = plan_isocurve_splits([0.0, TAU], [0.0, 5.0], TAU, 0.0, "V", &[[-0.5, 2.5]], 0.0)
            .expect("periodic wrap should land inside (0, TAU)");
        assert_eq!(plan.u_params.len(), 1);
        assert!((plan.u_params[0] - (TAU - 0.5)).abs() < 1e-12);
        assert!(plan.v_params.is_empty());

        // Exact seam (0 or TAU) wraps to boundary and is refused as NonInterior for Direction=V
        assert_eq!(
            plan_isocurve_splits([0.0, TAU], [0.0, 5.0], TAU, 0.0, "V", &[[TAU, 2.5]], 1e-9),
            Err(SplitPlanError::NonInterior)
        );
    }

    #[test]
    fn rejects_invalid_domains_and_tolerances() {
        let pts = [[5.0, 5.0]];
        assert_eq!(
            plan_isocurve_splits([10.0, 0.0], [0.0, 10.0], 0.0, 0.0, "U", &pts, 0.0),
            Err(SplitPlanError::InvalidDomain)
        );
        assert_eq!(
            plan_isocurve_splits([0.0, f64::INFINITY], [0.0, 10.0], 0.0, 0.0, "U", &pts, 0.0),
            Err(SplitPlanError::InvalidDomain)
        );
        assert_eq!(
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 0.0, 0.0, "U", &pts, -1e-6),
            Err(SplitPlanError::InvalidDomain)
        );
        assert_eq!(
            plan_isocurve_splits([0.0, 10.0], [0.0, 10.0], 4.0, 0.0, "U", &pts, 0.0),
            Err(SplitPlanError::InvalidDomain)
        );
    }

    #[test]
    fn ffi_handles_maybe_uninit_short_and_ok_paths() {
        let dir = b"Both";
        let uv = [6.0f64, 2.0, 3.0, 8.0, 6.0, 2.0];
        let mut out_dir = MaybeUninit::<u8>::uninit();
        let mut out_u_len = MaybeUninit::<usize>::uninit();
        let mut out_v_len = MaybeUninit::<usize>::uninit();
        let mut out_u = [MaybeUninit::<f64>::uninit(); 4];
        let mut out_v = [MaybeUninit::<f64>::uninit(); 4];

        let rc_short = unsafe {
            narwhal_pure_core_plan_isocurve_split_v1(
                0.0,
                10.0,
                0.0,
                10.0,
                0.0,
                0.0,
                1e-9,
                dir.as_ptr(),
                dir.len(),
                uv.as_ptr(),
                3,
                out_dir.as_mut_ptr(),
                out_u.as_mut_ptr().cast::<f64>(),
                1,
                out_u_len.as_mut_ptr(),
                out_v.as_mut_ptr().cast::<f64>(),
                1,
                out_v_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { out_u_len.assume_init() }, 2);
        assert_eq!(unsafe { out_v_len.assume_init() }, 2);

        let rc_ok = unsafe {
            narwhal_pure_core_plan_isocurve_split_v1(
                0.0,
                10.0,
                0.0,
                10.0,
                0.0,
                0.0,
                1e-9,
                dir.as_ptr(),
                dir.len(),
                uv.as_ptr(),
                3,
                out_dir.as_mut_ptr(),
                out_u.as_mut_ptr().cast::<f64>(),
                out_u.len(),
                out_u_len.as_mut_ptr(),
                out_v.as_mut_ptr().cast::<f64>(),
                out_v.len(),
                out_v_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(unsafe { out_dir.assume_init() }, DIR_BOTH);
        assert_eq!(unsafe { out_u_len.assume_init() }, 2);
        assert_eq!(unsafe { out_v_len.assume_init() }, 2);
        assert_eq!(unsafe { out_u[0].assume_init() }, 3.0);
        assert_eq!(unsafe { out_u[1].assume_init() }, 6.0);
        assert_eq!(unsafe { out_v[0].assume_init() }, 2.0);
        assert_eq!(unsafe { out_v[1].assume_init() }, 8.0);
    }

    #[test]
    fn ffi_rejects_invalid_pointers_and_overlaps_without_writing() {
        let dir = b"U";
        let uv = [5.0f64, 5.0];
        let mut out_dir = 0xAAu8;
        let mut out_u_len = 999usize;
        let mut out_v_len = 888usize;
        let mut out_u = [f64::from_bits(0xDEAD_BEEF_DEAD_BEEFu64); 2];
        let mut out_v = [f64::from_bits(0xCAFE_BABE_CAFE_BABEu64); 2];

        unsafe {
            // Null out_direction
            assert_eq!(
                narwhal_pure_core_plan_isocurve_split_v1(
                    0.0,
                    10.0,
                    0.0,
                    10.0,
                    0.0,
                    0.0,
                    0.0,
                    dir.as_ptr(),
                    dir.len(),
                    uv.as_ptr(),
                    1,
                    std::ptr::null_mut(),
                    out_u.as_mut_ptr(),
                    2,
                    &mut out_u_len,
                    out_v.as_mut_ptr(),
                    2,
                    &mut out_v_len,
                ),
                ERR_INVALID
            );

            // Overlapping uv_points and out_u_params
            let mut shared = [5.0f64, 5.0];
            assert_eq!(
                narwhal_pure_core_plan_isocurve_split_v1(
                    0.0,
                    10.0,
                    0.0,
                    10.0,
                    0.0,
                    0.0,
                    0.0,
                    dir.as_ptr(),
                    dir.len(),
                    shared.as_ptr(),
                    1,
                    &mut out_dir,
                    shared.as_mut_ptr(),
                    2,
                    &mut out_u_len,
                    out_v.as_mut_ptr(),
                    2,
                    &mut out_v_len,
                ),
                ERR_INVALID
            );

            // Overlapping out_u_len and out_v_len
            assert_eq!(
                narwhal_pure_core_plan_isocurve_split_v1(
                    0.0,
                    10.0,
                    0.0,
                    10.0,
                    0.0,
                    0.0,
                    0.0,
                    dir.as_ptr(),
                    dir.len(),
                    uv.as_ptr(),
                    1,
                    &mut out_dir,
                    out_u.as_mut_ptr(),
                    2,
                    &mut out_u_len,
                    out_v.as_mut_ptr(),
                    2,
                    &raw mut out_u_len,
                ),
                ERR_INVALID
            );

            // Invalid UTF-8 direction
            assert_eq!(
                narwhal_pure_core_plan_isocurve_split_v1(
                    0.0,
                    10.0,
                    0.0,
                    10.0,
                    0.0,
                    0.0,
                    0.0,
                    [0xffu8].as_ptr(),
                    1,
                    uv.as_ptr(),
                    1,
                    &mut out_dir,
                    out_u.as_mut_ptr(),
                    2,
                    &mut out_u_len,
                    out_v.as_mut_ptr(),
                    2,
                    &mut out_v_len,
                ),
                ERR_INVALID
            );

            // Semantic boundary refusal must leave outputs untouched
            // For Direction=U (constant v), v=0.0 is on the V-boundary -> ERR_NON_INTERIOR
            let boundary_uv = [5.0f64, 0.0];
            assert_eq!(
                narwhal_pure_core_plan_isocurve_split_v1(
                    0.0,
                    10.0,
                    0.0,
                    10.0,
                    0.0,
                    0.0,
                    1e-9,
                    dir.as_ptr(),
                    dir.len(),
                    boundary_uv.as_ptr(),
                    1,
                    &mut out_dir,
                    out_u.as_mut_ptr(),
                    2,
                    &mut out_u_len,
                    out_v.as_mut_ptr(),
                    2,
                    &mut out_v_len,
                ),
                ERR_NON_INTERIOR
            );
        }

        assert_eq!(out_dir, 0xAAu8);
        assert_eq!(out_u_len, 999);
        assert_eq!(out_v_len, 888);
        assert_eq!(out_u[0].to_bits(), 0xDEAD_BEEF_DEAD_BEEFu64);
        assert_eq!(out_v[0].to_bits(), 0xCAFE_BABE_CAFE_BABEu64);
    }
}
