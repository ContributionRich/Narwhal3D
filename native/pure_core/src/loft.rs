//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure loft planning, option/section validation, and closed periodic V-skinning.
//!
//! `Loft` builds exact NURBS surfaces in `narwhal3d/bridge.py`. This module owns:
//! - option and section validation (`Closed`, `Point`, minimum section counts,
//!   open/closed curve homogeneity, finite taper coordinates),
//! - deterministic V-section ordering and V-knot generation for open, closed,
//!   and point-tapered lofts, and
//! - exact periodic cubic B-spline V-skinning (`Normal` / `Tight` / `Uniform`)
//!   for closed lofts (`>= 3` section curves) via Sherman-Morrison cyclic
//!   tridiagonal factorization.

use crate::fit::py_sum;
use crate::interpolate::{basis, closed_parameters};
use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

pub const STYLE_NORMAL: u8 = 0;
pub const STYLE_TIGHT: u8 = 1;
pub const STYLE_UNIFORM: u8 = 2;
pub const STYLE_LOOSE: u8 = 3;
pub const STYLE_STRAIGHT: u8 = 4;

pub const TAG_START_POINT: i32 = -1;
pub const TAG_END_POINT: i32 = -2;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_INVALID: i32 = -1;
pub const ERR_STYLE: i32 = -2;
pub const ERR_CLOSED_WITH_POINT: i32 = -3;
pub const ERR_NO_CURVES: i32 = -4;
pub const ERR_MIN_SECTIONS: i32 = -5;
pub const ERR_CLOSED_MIN_SECTIONS: i32 = -6;
pub const ERR_MIXED_CURVE_CLOSURE: i32 = -7;
pub const ERR_NON_FINITE_POINT: i32 = -8;
pub const ERR_SINGULAR: i32 = -9;

/// OURS: conservative admission caps matching `interpolate.rs`.
pub const MAX_CURVES: usize = 2048;
pub const MAX_VALUES: usize = 6_000_000;

#[derive(Debug, Clone, PartialEq)]
pub struct LoftPlan {
    pub degree_v: u32,
    pub is_periodic_v: bool,
    pub row_tags: Vec<i32>,
    pub knots: Vec<f64>,
}

fn byte_span<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn spans_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => a0 < b1 && b0 < a1,
        _ => false,
    }
}

fn any_buffer_overlap(
    inputs: &[Option<(usize, usize)>],
    outputs: &[Option<(usize, usize)>],
) -> bool {
    for &out in outputs {
        for &inp in inputs {
            if spans_overlap(inp, out) {
                return true;
            }
        }
    }
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            if spans_overlap(outputs[i], outputs[j]) {
                return true;
            }
        }
    }
    false
}

/// OpenNURBS interior clamped-uniform knot vector for `n` rows of `degree`.
/// Length is `n + degree - 1` (omits the redundant outer endpoint knots).
fn clamped_uniform_interior_knots(n: usize, degree: usize) -> Vec<f64> {
    let mut knots = Vec::with_capacity(n + degree - 1);
    knots.extend(std::iter::repeat_n(0.0, degree));
    for i in 1..n.saturating_sub(degree) {
        knots.push(i as f64);
    }
    knots.extend(std::iter::repeat_n((n - degree) as f64, degree));
    knots
}

/// Validate options and curve sections, and produce the V-section layout plan.
///
/// OURS:
/// - `Closed=Yes` requires `>= 3` curve sections and refuses `Point` taper ends.
/// - `Point` mode places start/end apex sections at the beginning/end of the
///   section list and requires at least 1 curve section (no all-point lofts).
/// - All curve sections must be uniformly open or uniformly closed.
/// - Closed `Loose` / `Normal` / `Tight` / `Uniform` lofts are periodic cubic
///   surfaces in V (`degree_v = 3`) with seam at section 0; closed `Straight` is
///   closed piecewise-linear (`degree_v = 1`) wrapping back to section 0.
pub fn plan_loft(
    style: u8,
    closed: bool,
    start_point: Option<[f64; 3]>,
    end_point: Option<[f64; 3]>,
    curve_closed_flags: &[bool],
) -> Result<LoftPlan, i32> {
    if style > STYLE_STRAIGHT {
        return Err(ERR_STYLE);
    }
    if let Some(p) = start_point {
        if !p.iter().all(|v| v.is_finite()) {
            return Err(ERR_NON_FINITE_POINT);
        }
    }
    if let Some(p) = end_point {
        if !p.iter().all(|v| v.is_finite()) {
            return Err(ERR_NON_FINITE_POINT);
        }
    }
    if closed && (start_point.is_some() || end_point.is_some()) {
        return Err(ERR_CLOSED_WITH_POINT);
    }
    let curve_count = curve_closed_flags.len();
    if curve_count > MAX_CURVES {
        return Err(ERR_INVALID);
    }
    if curve_count == 0 {
        return Err(ERR_NO_CURVES);
    }
    if closed && curve_count < 3 {
        return Err(ERR_CLOSED_MIN_SECTIONS);
    }
    let total_sections =
        curve_count + usize::from(start_point.is_some()) + usize::from(end_point.is_some());
    if !closed && total_sections < 2 {
        return Err(ERR_MIN_SECTIONS);
    }
    if curve_closed_flags.windows(2).any(|pair| pair[0] != pair[1]) {
        return Err(ERR_MIXED_CURVE_CLOSURE);
    }

    if closed {
        if style == STYLE_STRAIGHT {
            let mut row_tags: Vec<i32> = (0..curve_count as i32).collect();
            row_tags.push(0);
            let knots = (0..=curve_count).map(|i| i as f64).collect();
            return Ok(LoftPlan {
                degree_v: 1,
                is_periodic_v: false,
                row_tags,
                knots,
            });
        }
        if style == STYLE_LOOSE {
            let mut row_tags: Vec<i32> = (0..curve_count as i32).collect();
            row_tags.extend([0, 1, 2]);
            let knots = (0..=(curve_count + 4)).map(|i| i as f64).collect();
            return Ok(LoftPlan {
                degree_v: 3,
                is_periodic_v: true,
                row_tags,
                knots,
            });
        }
        let row_tags = (0..curve_count as i32).collect();
        return Ok(LoftPlan {
            degree_v: 3,
            is_periodic_v: true,
            row_tags,
            knots: Vec::new(),
        });
    }

    let mut row_tags = Vec::with_capacity(total_sections);
    if start_point.is_some() {
        row_tags.push(TAG_START_POINT);
    }
    row_tags.extend(0..curve_count as i32);
    if end_point.is_some() {
        row_tags.push(TAG_END_POINT);
    }
    let degree_v = if style == STYLE_STRAIGHT {
        1
    } else {
        (total_sections - 1).min(3)
    };
    let knots = if style == STYLE_STRAIGHT || style == STYLE_LOOSE {
        clamped_uniform_interior_knots(total_sections, degree_v)
    } else {
        Vec::new()
    };
    Ok(LoftPlan {
        degree_v: degree_v as u32,
        is_periodic_v: false,
        row_tags,
        knots,
    })
}

/// Exact periodic cubic B-spline V-skinning for closed lofts (`k >= 3` sections).
///
/// `sections` is section-major (`k` sections, each `width` Euclidean xyz points).
/// Returns width-major wrapped control net (`width * (k + 3)` points) and the
/// full unclamped periodic V-knot vector (`k + 7` knots). The seam lies at `v = 0`
/// / `v = 1`, passing directly through section `0`.
#[allow(clippy::needless_range_loop)]
pub fn closed_skin(
    sections: &[[f64; 3]],
    k: usize,
    width: usize,
    style: u8,
) -> Result<(Vec<[f64; 3]>, Vec<f64>), i32> {
    if !(3..=MAX_CURVES).contains(&k) || width == 0 || width > MAX_CURVES || style > STYLE_UNIFORM {
        return Err(if k < 3 {
            ERR_CLOSED_MIN_SECTIONS
        } else if style > STYLE_UNIFORM {
            ERR_STYLE
        } else {
            ERR_INVALID
        });
    }
    let expected = k.checked_mul(width).ok_or(ERR_INVALID)?;
    if sections.len() != expected || expected.checked_mul(3).is_none_or(|v| v > MAX_VALUES) {
        return Err(ERR_INVALID);
    }
    if sections.iter().flatten().any(|v| !v.is_finite()) {
        return Err(ERR_INVALID);
    }

    // Map loft style (0=Normal/Chord, 1=Tight/SqrtChrd, 2=Uniform) to
    // `interpolate::closed_parameters` style codes (0=Uniform, 1=Chord, 2=SqrtChrd).
    let interp_style = match style {
        STYLE_NORMAL => 1u8,
        STYLE_TIGHT => 2u8,
        _ => 0u8,
    };

    let params: Vec<f64> = if interp_style == 0 {
        (0..=k).map(|j| j as f64 / k as f64).collect()
    } else {
        let mut acc = vec![0.0; k + 1];
        let mut used = 0usize;
        for i in 0..width {
            let col: Vec<[f64; 3]> = (0..k).map(|j| sections[j * width + i]).collect();
            if let Ok(p) = closed_parameters(&col, interp_style) {
                used += 1;
                for j in 0..=k {
                    acc[j] += p[j];
                }
            }
        }
        if used == 0 {
            (0..=k).map(|j| j as f64 / k as f64).collect()
        } else {
            for v in &mut acc {
                *v /= used as f64;
            }
            acc[0] = 0.0;
            acc[k] = 1.0;
            acc
        }
    };

    // Full unclamped periodic cubic knot vector (`k + 7` knots), matching `interpolate::solve_periodic`.
    let knots: Vec<f64> = (-3..k as i64 + 4)
        .map(|i| params[i.rem_euclid(k as i64) as usize] + i.div_euclid(k as i64) as f64)
        .collect();

    let (mut sub, mut diag, mut sup) = (vec![0.0; k], vec![0.0; k], vec![0.0; k]);
    for row in 0..k {
        let v = basis(row + 3, params[row], 3, &knots);
        (sub[row], diag[row], sup[row]) = (v[0], v[1], v[2]);
    }

    // Sherman-Morrison cyclic tridiagonal factorization shared across all `width` columns.
    let (alpha, beta, gamma) = (sup[k - 1], sub[0], -diag[0]);
    if gamma.abs() < 1e-14 || !gamma.is_finite() {
        return Err(ERR_SINGULAR);
    }
    let mut bb = diag;
    bb[0] -= gamma;
    bb[k - 1] -= alpha * beta / gamma;

    let mut cp = vec![0.0; k];
    let mut inv_denom = vec![0.0; k];
    for i in 0..k {
        let denom = if i == 0 {
            bb[0]
        } else {
            bb[i] - sub[i] * cp[i - 1]
        };
        if denom.abs() < 1e-14 || !denom.is_finite() {
            return Err(ERR_SINGULAR);
        }
        inv_denom[i] = 1.0 / denom;
        cp[i] = sup[i] * inv_denom[i];
    }

    let solve_factored_scalar = |rhs_first: f64, rhs_last: f64| -> Vec<f64> {
        let mut dp = vec![0.0; k];
        for i in 0..k {
            let rhs_i = if i == 0 {
                rhs_first
            } else if i == k - 1 {
                rhs_last
            } else {
                0.0
            };
            let prev = if i == 0 { 0.0 } else { sub[i] * dp[i - 1] };
            dp[i] = (rhs_i - prev) * inv_denom[i];
        }
        for i in (0..k - 1).rev() {
            dp[i] -= cp[i] * dp[i + 1];
        }
        dp
    };

    let z = solve_factored_scalar(gamma, alpha);
    let denom_sm = 1.0 + z[0] + beta * z[k - 1] / gamma;
    if denom_sm.abs() < 1e-14 || !denom_sm.is_finite() {
        return Err(ERR_SINGULAR);
    }

    let mut out = Vec::with_capacity(width * (k + 3));
    let mut x = vec![[0.0; 3]; k];
    let mut shifted = vec![[0.0; 3]; k];

    for col in 0..width {
        for i in 0..k {
            let rhs = sections[i * width + col];
            for d in 0..3 {
                let prev = if i == 0 { 0.0 } else { sub[i] * x[i - 1][d] };
                x[i][d] = (rhs[d] - prev) * inv_denom[i];
            }
        }
        for i in (0..k - 1).rev() {
            let next = x[i + 1];
            for d in 0..3 {
                x[i][d] -= cp[i] * next[d];
            }
        }
        for d in 0..3 {
            let fact = (x[0][d] + beta * x[k - 1][d] / gamma) / denom_sm;
            for i in 0..k {
                shifted[i][d] = x[i][d] - fact * z[i];
            }
        }
        let col_start = out.len();
        for i in 0..k {
            out.push(shifted[(i + k - 1) % k]);
        }
        for wrap in 0..3 {
            out.push(out[col_start + wrap]);
        }
    }

    if out.iter().flatten().any(|v| !v.is_finite())
        || knots.iter().any(|v| !v.is_finite())
        || py_sum(knots.windows(2).map(|w| f64::from(u8::from(w[0] > w[1])))) > 0.0
    {
        return Err(ERR_SINGULAR);
    }

    Ok((out, knots))
}

/// Plan and validate a loft operation across the C ABI into caller-owned buffers.
///
/// Returns:
/// - `0`: success; `*out_degree_v`, `*out_is_periodic_v`, `*out_row_len`, `*out_knot_len`,
///   `out_row_tags[..*out_row_len]`, and `out_knots[..*out_knot_len]` are written.
/// - `1` (`ERR_SHORT`): `out_row_capacity` or `out_knot_capacity` is smaller than required;
///   `*out_row_len` and `*out_knot_len` receive required capacities and array buffers are untouched.
/// - `< 0`: invalid input, option conflict, or span/overlap error; no outputs are written.
///
/// # Safety
/// All non-empty caller buffers must point to disjoint valid memory for their stated lengths.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_loft_plan_v1(
    style: u8,
    closed: u8,
    has_start_point: u8,
    start_point: *const f64,
    has_end_point: u8,
    end_point: *const f64,
    curve_closed_flags: *const u8,
    curve_count: usize,
    out_degree_v: *mut u32,
    out_is_periodic_v: *mut u8,
    out_row_tags: *mut i32,
    out_row_capacity: usize,
    out_row_len: *mut usize,
    out_knots: *mut f64,
    out_knot_capacity: usize,
    out_knot_len: *mut usize,
) -> i32 {
    if closed > 1
        || has_start_point > 1
        || has_end_point > 1
        || curve_count > MAX_CURVES
        || out_row_capacity > MAX_CURVES + 8
        || out_knot_capacity > MAX_CURVES + 16
    {
        return ERR_INVALID;
    }
    if out_degree_v.is_null()
        || !raw_span_is_valid(out_degree_v.cast_const(), 1)
        || out_is_periodic_v.is_null()
        || !raw_span_is_valid(out_is_periodic_v.cast_const(), 1)
        || out_row_len.is_null()
        || !raw_span_is_valid(out_row_len.cast_const(), 1)
        || out_knot_len.is_null()
        || !raw_span_is_valid(out_knot_len.cast_const(), 1)
        || !raw_span_is_valid(out_row_tags.cast_const(), out_row_capacity)
        || !raw_span_is_valid(out_knots.cast_const(), out_knot_capacity)
    {
        return ERR_INVALID;
    }

    let Some(flags_raw) = (unsafe { checked_slice(curve_closed_flags, curve_count) }) else {
        return ERR_INVALID;
    };
    let start_slice = if has_start_point == 1 {
        if start_point.is_null() {
            return ERR_INVALID;
        }
        let Some(s) = (unsafe { checked_slice(start_point, 3) }) else {
            return ERR_INVALID;
        };
        Some(s)
    } else {
        None
    };
    let end_slice = if has_end_point == 1 {
        if end_point.is_null() {
            return ERR_INVALID;
        }
        let Some(s) = (unsafe { checked_slice(end_point, 3) }) else {
            return ERR_INVALID;
        };
        Some(s)
    } else {
        None
    };

    let inputs = [
        byte_span(curve_closed_flags, curve_count),
        start_slice.and_then(|s| byte_span(s.as_ptr(), s.len())),
        end_slice.and_then(|s| byte_span(s.as_ptr(), s.len())),
    ];
    let outputs = [
        byte_span(out_degree_v.cast_const(), 1),
        byte_span(out_is_periodic_v.cast_const(), 1),
        byte_span(out_row_tags.cast_const(), out_row_capacity),
        byte_span(out_row_len.cast_const(), 1),
        byte_span(out_knots.cast_const(), out_knot_capacity),
        byte_span(out_knot_len.cast_const(), 1),
    ];
    if any_buffer_overlap(&inputs, &outputs) {
        return ERR_INVALID;
    }

    if flags_raw.iter().any(|&f| f > 1) {
        return ERR_INVALID;
    }
    let flags: Vec<bool> = flags_raw.iter().map(|&f| f == 1).collect();
    let sp = start_slice.map(|s| [s[0], s[1], s[2]]);
    let ep = end_slice.map(|s| [s[0], s[1], s[2]]);

    let plan = match plan_loft(style, closed == 1, sp, ep, &flags) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let needed_rows = plan.row_tags.len();
    let needed_knots = plan.knots.len();
    unsafe {
        out_row_len.write(needed_rows);
        out_knot_len.write(needed_knots);
    }
    if out_row_capacity < needed_rows || out_knot_capacity < needed_knots {
        return ERR_SHORT;
    }
    unsafe {
        out_degree_v.write(plan.degree_v);
        out_is_periodic_v.write(u8::from(plan.is_periodic_v));
        if needed_rows > 0 {
            std::ptr::copy_nonoverlapping(plan.row_tags.as_ptr(), out_row_tags, needed_rows);
        }
        if needed_knots > 0 {
            std::ptr::copy_nonoverlapping(plan.knots.as_ptr(), out_knots, needed_knots);
        }
    }
    OK
}

pub const ERR_SECTION_INVALID_CURVE: i32 = -10;
pub const ERR_SECTION_INVALID_DOMAIN: i32 = -11;
pub const ERR_SECTION_DEGENERATE: i32 = -12;

/// Largest per-section control-point or sample count accepted by the section validator.
pub const MAX_SECTION_POINTS: usize = 1_000_000;

/// Distance at or below which every point of a section is the same point.
const SECTION_COLLAPSE_TOLERANCE: f64 = 1e-12;

/// One loft section as read from the host SDK. `points` holds homogeneous control points
/// `(x*w, y*w, z*w, w)`; a section with no NURBS form passes its samples with `w = 1`.
#[derive(Debug, Clone, Copy)]
pub struct LoftSectionInput<'a> {
    pub is_valid_curve: bool,
    pub domain: (f64, f64),
    pub points: &'a [[f64; 4]],
}

/// Check each section in order: a valid curve, a finite increasing domain, and not all
/// points coincident. Returns the refusal code and the 1-based index of the first bad section.
pub fn validate_loft_sections(sections: &[LoftSectionInput<'_>]) -> Result<(), (i32, usize)> {
    for (i, sec) in sections.iter().enumerate() {
        let index = i + 1;
        if !sec.is_valid_curve {
            return Err((ERR_SECTION_INVALID_CURVE, index));
        }
        let (t0, t1) = sec.domain;
        if !(t0.is_finite() && t1.is_finite() && t1 > t0) {
            return Err((ERR_SECTION_INVALID_DOMAIN, index));
        }
        if sec.points.len() < 2 {
            return Err((ERR_SECTION_INVALID_CURVE, index));
        }
        // A zero weight is treated as 1, as the SDK reader has always done.
        let euclid = |p: &[f64; 4]| {
            let w = if p[3] == 0.0 { 1.0 } else { p[3] };
            [p[0] / w, p[1] / w, p[2] / w]
        };
        let first = euclid(&sec.points[0]);
        let mut farthest = 0.0f64;
        for p in &sec.points[1..] {
            let q = euclid(p);
            if !(q[0].is_finite() && q[1].is_finite() && q[2].is_finite()) {
                return Err((ERR_SECTION_INVALID_CURVE, index));
            }
            let d =
                ((q[0] - first[0]).powi(2) + (q[1] - first[1]).powi(2) + (q[2] - first[2]).powi(2))
                    .sqrt();
            farthest = farthest.max(d);
        }
        if !first.iter().all(|c| c.is_finite()) {
            return Err((ERR_SECTION_INVALID_CURVE, index));
        }
        if farthest <= SECTION_COLLAPSE_TOLERANCE {
            return Err((ERR_SECTION_DEGENERATE, index));
        }
    }
    Ok(())
}

/// Validate loft sections across the C ABI.
///
/// `valid_flags[i]` is 1 when section `i` is a valid curve, `domains` holds `(t0, t1)` per
/// section, `point_counts[i]` (each >= 2) is the number of 4-double homogeneous points of
/// section `i` in `points`, laid out section after section.
///
/// Returns `0` when every section is acceptable. Returns `-10` (invalid curve), `-11`
/// (invalid domain) or `-12` (degenerate, zero length) and writes the 1-based index of the first
/// bad section to `*out_bad_section`. Returns `-1` for malformed arguments; nothing is written.
///
/// # Safety
/// All non-empty caller buffers must be valid for their stated lengths and must not overlap
/// `out_bad_section`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_loft_validate_sections_v1(
    section_count: usize,
    valid_flags: *const u8,
    domains: *const f64,
    point_counts: *const usize,
    points: *const f64,
    out_bad_section: *mut usize,
) -> i32 {
    if section_count > MAX_CURVES
        || out_bad_section.is_null()
        || !raw_span_is_valid(out_bad_section.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(flags) = (unsafe { checked_slice(valid_flags, section_count) }) else {
        return ERR_INVALID;
    };
    let Some(doms) = (unsafe { checked_slice(domains, section_count.saturating_mul(2)) }) else {
        return ERR_INVALID;
    };
    let Some(counts) = (unsafe { checked_slice(point_counts, section_count) }) else {
        return ERR_INVALID;
    };
    let mut total = 0usize;
    for &c in counts {
        if !(2..=MAX_SECTION_POINTS).contains(&c) {
            return ERR_INVALID;
        }
        let Some(next) = total.checked_add(c) else {
            return ERR_INVALID;
        };
        total = next;
    }
    if total > MAX_VALUES / 4 || flags.iter().any(|&f| f > 1) {
        return ERR_INVALID;
    }
    let Some(coords) = (unsafe { checked_slice(points, total * 4) }) else {
        return ERR_INVALID;
    };
    let inputs = [
        byte_span(valid_flags, section_count),
        byte_span(domains, section_count * 2),
        byte_span(point_counts, section_count),
        byte_span(points, total * 4),
    ];
    if any_buffer_overlap(&inputs, &[byte_span(out_bad_section.cast_const(), 1)]) {
        return ERR_INVALID;
    }

    let mut cursor = 0usize;
    let mut rows: Vec<&[[f64; 4]]> = Vec::with_capacity(section_count);
    for &c in counts {
        let flat = &coords[cursor * 4..(cursor + c) * 4];
        // SAFETY: `flat` has exactly c * 4 doubles and [f64; 4] has the alignment of f64.
        rows.push(unsafe { std::slice::from_raw_parts(flat.as_ptr().cast::<[f64; 4]>(), c) });
        cursor += c;
    }
    let sections: Vec<LoftSectionInput<'_>> = (0..section_count)
        .map(|i| LoftSectionInput {
            is_valid_curve: flags[i] == 1,
            domain: (doms[2 * i], doms[2 * i + 1]),
            points: rows[i],
        })
        .collect();
    match validate_loft_sections(&sections) {
        Ok(()) => OK,
        Err((code, index)) => {
            unsafe { out_bad_section.write(index) };
            code
        }
    }
}

/// Compute exact periodic cubic V-skinning for closed lofts across the C ABI.
///
/// Returns:
/// - `0`: success; `*out_net_len`, `*out_knot_len`, `out_net`, and `out_knots` written.
/// - `1` (`ERR_SHORT`): insufficient output buffer capacity; `*out_net_len` and
///   `*out_knot_len` receive required capacities and array buffers are untouched.
/// - `< 0`: invalid input, singular cyclic system, or span/overlap error; nothing written.
///
/// # Safety
/// All non-empty caller buffers must point to disjoint valid memory for their stated lengths.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_loft_closed_skin_v1(
    sections: *const f64,
    section_count: usize,
    width: usize,
    style: u8,
    out_net: *mut f64,
    out_net_capacity: usize,
    out_knots: *mut f64,
    out_knot_capacity: usize,
    out_net_len: *mut usize,
    out_knot_len: *mut usize,
) -> i32 {
    if section_count > MAX_CURVES
        || width > MAX_CURVES
        || out_net_capacity > MAX_VALUES
        || out_knot_capacity > MAX_CURVES + 16
    {
        return ERR_INVALID;
    }
    if out_net_len.is_null()
        || !raw_span_is_valid(out_net_len.cast_const(), 1)
        || out_knot_len.is_null()
        || !raw_span_is_valid(out_knot_len.cast_const(), 1)
        || !raw_span_is_valid(out_net.cast_const(), out_net_capacity)
        || !raw_span_is_valid(out_knots.cast_const(), out_knot_capacity)
    {
        return ERR_INVALID;
    }

    let Some(in_points) = section_count.checked_mul(width) else {
        return ERR_INVALID;
    };
    let Some(in_coords) = in_points.checked_mul(3) else {
        return ERR_INVALID;
    };
    if in_coords > MAX_VALUES {
        return ERR_INVALID;
    }
    let Some(flat) = (unsafe { checked_slice(sections, in_coords) }) else {
        return ERR_INVALID;
    };

    let inputs = [byte_span(sections, in_coords)];
    let outputs = [
        byte_span(out_net.cast_const(), out_net_capacity),
        byte_span(out_knots.cast_const(), out_knot_capacity),
        byte_span(out_net_len.cast_const(), 1),
        byte_span(out_knot_len.cast_const(), 1),
    ];
    if any_buffer_overlap(&inputs, &outputs) {
        return ERR_INVALID;
    }

    if style > STYLE_UNIFORM {
        return ERR_STYLE;
    }
    if section_count < 3 {
        return ERR_CLOSED_MIN_SECTIONS;
    }
    if width == 0 || flat.iter().any(|v| !v.is_finite()) {
        return ERR_INVALID;
    }

    let needed_net = width * (section_count + 3) * 3;
    let needed_knots = section_count + 7;
    unsafe {
        out_net_len.write(needed_net);
        out_knot_len.write(needed_knots);
    }
    if out_net_capacity < needed_net || out_knot_capacity < needed_knots {
        return ERR_SHORT;
    }

    let pts: Vec<[f64; 3]> = flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let (net, knots) = match closed_skin(&pts, section_count, width, style) {
        Ok(res) => res,
        Err(code) => return code,
    };

    for (i, p) in net.iter().enumerate() {
        unsafe {
            std::ptr::copy_nonoverlapping(p.as_ptr(), out_net.add(3 * i), 3);
        }
    }
    unsafe {
        std::ptr::copy_nonoverlapping(knots.as_ptr(), out_knots, needed_knots);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpolate::solve_periodic;
    use std::mem::MaybeUninit;

    fn section<'a>(points: &'a [[f64; 4]]) -> LoftSectionInput<'a> {
        LoftSectionInput {
            is_valid_curve: true,
            domain: (0.0, 1.0),
            points,
        }
    }

    #[test]
    fn section_zero_length_needs_dehomogenisation() {
        let ok = [[0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]];
        // (2,4,6,w=2) and (1,2,3,w=1) are both the Euclidean point (1,2,3).
        let rational = [[2.0, 4.0, 6.0, 2.0], [1.0, 2.0, 3.0, 1.0]];
        assert_eq!(
            validate_loft_sections(&[section(&ok), section(&rational)]),
            Err((ERR_SECTION_DEGENERATE, 2))
        );
        // (1,0,0,w=1) and (2,0,0,w=2) are both (1,0,0).
        let converse = [[1.0, 0.0, 0.0, 1.0], [2.0, 0.0, 0.0, 2.0]];
        assert_eq!(
            validate_loft_sections(&[section(&converse)]),
            Err((ERR_SECTION_DEGENERATE, 1))
        );
        // Raw homogeneous coordinates differ here but the points are distinct: accepted.
        let distinct = [[1.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 2.0]];
        assert_eq!(validate_loft_sections(&[section(&distinct)]), Ok(()));
    }

    #[test]
    fn section_collapse_threshold_is_one_e_minus_twelve() {
        let near = [[0.0, 0.0, 0.0, 1.0], [1e-9, 0.0, 0.0, 1.0]];
        assert_eq!(validate_loft_sections(&[section(&near)]), Ok(()));
        let tiny = [[0.0, 0.0, 0.0, 1.0], [1e-13, 0.0, 0.0, 1.0]];
        assert_eq!(
            validate_loft_sections(&[section(&tiny)]),
            Err((ERR_SECTION_DEGENERATE, 1))
        );
        let zero_weight = [[0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 0.0]];
        assert_eq!(validate_loft_sections(&[section(&zero_weight)]), Ok(()));
    }

    #[test]
    fn section_domain_and_validity_refusals_name_the_section() {
        let pts = [[0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]];
        let with = |domain| LoftSectionInput {
            is_valid_curve: true,
            domain,
            points: &pts,
        };
        for domain in [
            (1.0, 1.0),
            (2.0, 1.0),
            (0.0, f64::NAN),
            (0.0, f64::INFINITY),
            (f64::NAN, 1.0),
        ] {
            assert_eq!(
                validate_loft_sections(&[section(&pts), section(&pts), with(domain)]),
                Err((ERR_SECTION_INVALID_DOMAIN, 3))
            );
        }
        let bad = LoftSectionInput {
            is_valid_curve: false,
            domain: (0.0, 0.0),
            points: &[],
        };
        assert_eq!(
            validate_loft_sections(&[bad]),
            Err((ERR_SECTION_INVALID_CURVE, 1))
        );
        let nan_point = [[0.0, 0.0, 0.0, 1.0], [f64::NAN, 0.0, 0.0, 1.0]];
        assert_eq!(
            validate_loft_sections(&[section(&nan_point)]),
            Err((ERR_SECTION_INVALID_CURVE, 1))
        );
    }

    #[test]
    fn ffi_validate_sections_reports_index_and_rejects_malformed_input() {
        let flags = [1u8, 1u8];
        let domains = [0.0, 1.0, 0.0, 1.0];
        let counts = [2usize, 2usize];
        let pts = [
            0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, //
            2.0, 4.0, 6.0, 2.0, 1.0, 2.0, 3.0, 1.0,
        ];
        let mut bad = 0usize;
        let rc = unsafe {
            narwhal_pure_core_loft_validate_sections_v1(
                2,
                flags.as_ptr(),
                domains.as_ptr(),
                counts.as_ptr(),
                pts.as_ptr(),
                &mut bad,
            )
        };
        assert_eq!((rc, bad), (ERR_SECTION_DEGENERATE, 2));
        let short_counts = [1usize, 2usize];
        bad = 99;
        let rc = unsafe {
            narwhal_pure_core_loft_validate_sections_v1(
                2,
                flags.as_ptr(),
                domains.as_ptr(),
                short_counts.as_ptr(),
                pts.as_ptr(),
                &mut bad,
            )
        };
        assert_eq!((rc, bad), (ERR_INVALID, 99));
        let rc = unsafe {
            narwhal_pure_core_loft_validate_sections_v1(
                2,
                flags.as_ptr(),
                domains.as_ptr(),
                counts.as_ptr(),
                pts.as_ptr(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, ERR_INVALID);
    }

    #[test]
    fn closed_loft_requires_at_least_three_curves_and_refuses_point() {
        assert_eq!(
            plan_loft(STYLE_NORMAL, true, None, None, &[false, false]),
            Err(ERR_CLOSED_MIN_SECTIONS)
        );
        assert_eq!(
            plan_loft(
                STYLE_NORMAL,
                true,
                None,
                Some([0.0, 0.0, 5.0]),
                &[false, false, false]
            ),
            Err(ERR_CLOSED_WITH_POINT)
        );
        assert_eq!(
            plan_loft(
                STYLE_NORMAL,
                true,
                Some([0.0, 0.0, 0.0]),
                None,
                &[false, false, false]
            ),
            Err(ERR_CLOSED_WITH_POINT)
        );
    }

    #[test]
    fn point_loft_requires_at_least_one_curve_and_rejects_nonfinite_and_mixed() {
        assert_eq!(
            plan_loft(
                STYLE_NORMAL,
                false,
                Some([0.0, 0.0, 0.0]),
                Some([0.0, 0.0, 10.0]),
                &[]
            ),
            Err(ERR_NO_CURVES)
        );
        assert_eq!(
            plan_loft(STYLE_NORMAL, false, None, None, &[false]),
            Err(ERR_MIN_SECTIONS)
        );
        assert_eq!(
            plan_loft(
                STYLE_NORMAL,
                false,
                None,
                Some([0.0, f64::NAN, 10.0]),
                &[true]
            ),
            Err(ERR_NON_FINITE_POINT)
        );
        assert_eq!(
            plan_loft(
                STYLE_NORMAL,
                false,
                Some([f64::INFINITY, 0.0, 0.0]),
                None,
                &[false]
            ),
            Err(ERR_NON_FINITE_POINT)
        );
        assert_eq!(
            plan_loft(STYLE_NORMAL, false, None, None, &[false, true]),
            Err(ERR_MIXED_CURVE_CLOSURE)
        );
    }

    #[test]
    fn plan_orders_points_and_closed_wrapping_correctly() {
        let p_taper = plan_loft(
            STYLE_NORMAL,
            false,
            Some([0.0, 0.0, -5.0]),
            Some([0.0, 0.0, 5.0]),
            &[true, true],
        )
        .unwrap();
        assert_eq!(p_taper.degree_v, 3);
        assert!(!p_taper.is_periodic_v);
        assert_eq!(p_taper.row_tags, vec![TAG_START_POINT, 0, 1, TAG_END_POINT]);

        let p_loose_closed =
            plan_loft(STYLE_LOOSE, true, None, None, &[true, true, true, true]).unwrap();
        assert_eq!(p_loose_closed.degree_v, 3);
        assert!(p_loose_closed.is_periodic_v);
        assert_eq!(p_loose_closed.row_tags, vec![0, 1, 2, 3, 0, 1, 2]);
        assert_eq!(
            p_loose_closed.knots,
            vec![0., 1., 2., 3., 4., 5., 6., 7., 8.]
        );

        let p_straight_closed =
            plan_loft(STYLE_STRAIGHT, true, None, None, &[false, false, false]).unwrap();
        assert_eq!(p_straight_closed.degree_v, 1);
        assert!(!p_straight_closed.is_periodic_v);
        assert_eq!(p_straight_closed.row_tags, vec![0, 1, 2, 0]);
        assert_eq!(p_straight_closed.knots, vec![0.0, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn closed_skin_matches_periodic_curve_interpolation_for_width_one() {
        let ring = [
            [10.0, 0.0, 0.0],
            [0.0, 12.0, 1.0],
            [-9.0, 0.0, 0.5],
            [0.0, -11.0, -1.0],
        ];
        for (style, interp_style) in [
            (STYLE_NORMAL, 1u8),
            (STYLE_TIGHT, 2u8),
            (STYLE_UNIFORM, 0u8),
        ] {
            let (net, knots) = closed_skin(&ring, 4, 1, style).unwrap();
            let (ctrl, expected_knots, _) = solve_periodic(&ring, interp_style).unwrap();
            assert_eq!(knots, expected_knots);
            assert_eq!(net.len(), ctrl.len());
            for (a, b) in net.iter().zip(&ctrl) {
                for d in 0..3 {
                    assert!((a[d] - b[d]).abs() < 1e-12);
                }
            }
        }
    }

    #[test]
    fn closed_skin_handles_degenerate_column_fallback_and_multi_column_torus() {
        // Column 0 is constant (degenerate), column 1 varies around a circle.
        let sections = [
            [0.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 5.0, 0.0],
            [0.0, 0.0, 0.0],
            [-5.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, -5.0, 0.0],
        ];
        let (net, knots) = closed_skin(&sections, 4, 2, STYLE_NORMAL).unwrap();
        assert_eq!(net.len(), 2 * (4 + 3));
        assert_eq!(knots.len(), 4 + 7);
        // Column 0 remains constant at origin across all wrapped poles.
        for pt in net.iter().take(7) {
            for &coord in pt {
                assert!(coord.abs() < 1e-12);
            }
        }
        // Column 1 wraps its first 3 poles at the end.
        for w in 0..3 {
            assert_eq!(net[7 + w], net[7 + 4 + w]);
        }
    }

    #[test]
    fn closed_skin_minimum_three_nonuniform_sections_interpolates_and_matches_c2_seam() {
        // CodeRabbit verification case: 3 sections at (y, z) = (0, 0), (1, 0), (4, 2)
        let sections = [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 4.0, 2.0]];
        let (net, knots) = closed_skin(&sections, 3, 1, STYLE_NORMAL).unwrap();
        assert_eq!(net.len(), 6);
        assert_eq!(knots.len(), 10);

        // Evaluate cubic B-spline and its 1st/2nd derivatives on span `s` at parameter `u`.
        let eval_d012 = |s: usize, u: f64| -> ([f64; 3], [f64; 3], [f64; 3]) {
            let mut d0 = [0.0; 3];
            let mut d1 = [0.0; 3];
            let mut d2 = [0.0; 3];
            let b3 = basis(s, u, 3, &knots);
            let b2 = basis(s, u, 2, &knots);
            let b1 = basis(s, u, 1, &knots);
            for (j, &w) in b3.iter().enumerate() {
                let p = net[s - 3 + j];
                for c in 0..3 {
                    d0[c] += w * p[c];
                }
            }
            for (j, &w) in b2.iter().enumerate() {
                let idx = s - 2 + j;
                let denom = knots[idx + 3] - knots[idx];
                let q = [
                    3.0 * (net[idx][0] - net[idx - 1][0]) / denom,
                    3.0 * (net[idx][1] - net[idx - 1][1]) / denom,
                    3.0 * (net[idx][2] - net[idx - 1][2]) / denom,
                ];
                for c in 0..3 {
                    d1[c] += w * q[c];
                }
            }
            for (j, &w) in b1.iter().enumerate() {
                let idx = s - 1 + j;
                let d_a = knots[idx + 3] - knots[idx];
                let d_b = knots[idx + 2] - knots[idx - 1];
                let d_c = knots[idx + 2] - knots[idx];
                let q_r = [
                    3.0 * (net[idx][0] - net[idx - 1][0]) / d_a,
                    3.0 * (net[idx][1] - net[idx - 1][1]) / d_a,
                    3.0 * (net[idx][2] - net[idx - 1][2]) / d_a,
                ];
                let q_l = [
                    3.0 * (net[idx - 1][0] - net[idx - 2][0]) / d_b,
                    3.0 * (net[idx - 1][1] - net[idx - 2][1]) / d_b,
                    3.0 * (net[idx - 1][2] - net[idx - 2][2]) / d_b,
                ];
                for c in 0..3 {
                    d2[c] += w * 2.0 * (q_r[c] - q_l[c]) / d_c;
                }
            }
            (d0, d1, d2)
        };

        for (idx, &station) in [knots[3], knots[4], knots[5]].iter().enumerate() {
            let (p, _, _) = eval_d012(3 + idx, station);
            for c in 0..3 {
                assert!((p[c] - sections[idx][c]).abs() < 1e-12);
            }
        }
        let (p_start, d1_start, d2_start) = eval_d012(3, knots[3]);
        let (p_end, d1_end, d2_end) = eval_d012(5, knots[6]);
        for c in 0..3 {
            assert!((p_start[c] - p_end[c]).abs() < 1e-12);
            assert!((d1_start[c] - d1_end[c]).abs() < 1e-11);
            assert!((d2_start[c] - d2_end[c]).abs() < 1e-10);
        }
    }

    #[test]
    fn ffi_plan_maybeuninit_short_ok_and_overlap_checks() {
        let flags = [1u8, 1u8, 1u8];
        let mut deg = MaybeUninit::<u32>::uninit();
        let mut per = MaybeUninit::<u8>::uninit();
        let mut tags = [MaybeUninit::<i32>::uninit(); 8];
        let mut row_len = MaybeUninit::<usize>::uninit();
        let mut knots = [MaybeUninit::<f64>::uninit(); 12];
        let mut knot_len = MaybeUninit::<usize>::uninit();

        let rc_short = unsafe {
            narwhal_pure_core_loft_plan_v1(
                STYLE_LOOSE,
                1,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                flags.as_ptr(),
                flags.len(),
                deg.as_mut_ptr(),
                per.as_mut_ptr(),
                tags.as_mut_ptr().cast::<i32>(),
                2,
                row_len.as_mut_ptr(),
                knots.as_mut_ptr().cast::<f64>(),
                2,
                knot_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { row_len.assume_init() }, 6);
        assert_eq!(unsafe { knot_len.assume_init() }, 8);

        let rc_ok = unsafe {
            narwhal_pure_core_loft_plan_v1(
                STYLE_LOOSE,
                1,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                flags.as_ptr(),
                flags.len(),
                deg.as_mut_ptr(),
                per.as_mut_ptr(),
                tags.as_mut_ptr().cast::<i32>(),
                tags.len(),
                row_len.as_mut_ptr(),
                knots.as_mut_ptr().cast::<f64>(),
                knots.len(),
                knot_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(unsafe { deg.assume_init() }, 3);
        assert_eq!(unsafe { per.assume_init() }, 1);
        assert_eq!(unsafe { row_len.assume_init() }, 6);
        assert_eq!(unsafe { knot_len.assume_init() }, 8);
        assert_eq!(unsafe { tags[5].assume_init() }, 2);
        assert_eq!(unsafe { knots[7].assume_init() }, 7.0);

        // Overlap between out_row_tags and out_knots must be rejected before writing.
        let mut shared = [0x5555_5555u64; 8];
        let mut deg_v = 99u32;
        let mut per_v = 99u8;
        let mut rlen = 99usize;
        let mut klen = 99usize;
        let rc_overlap = unsafe {
            narwhal_pure_core_loft_plan_v1(
                STYLE_STRAIGHT,
                1,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                flags.as_ptr(),
                flags.len(),
                &mut deg_v,
                &mut per_v,
                shared.as_mut_ptr().cast::<i32>(),
                4,
                &mut rlen,
                shared.as_mut_ptr().cast::<f64>(),
                4,
                &mut klen,
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(deg_v, 99);
        assert_eq!(per_v, 99);
        assert_eq!(rlen, 99);
        assert_eq!(klen, 99);
    }

    #[test]
    fn ffi_closed_skin_maybeuninit_short_ok_and_overlap_checks() {
        let sections = [
            1.0, 0.0, 0.0, 2.0, 0.0, 0.0, // section 0 (width 2)
            0.0, 1.0, 0.0, 0.0, 2.0, 0.0, // section 1
            -1.0, 0.0, 0.0, -2.0, 0.0, 0.0, // section 2
            0.0, -1.0, 0.0, 0.0, -2.0, 0.0, // section 3
        ];
        let mut net_len = MaybeUninit::<usize>::uninit();
        let mut knot_len = MaybeUninit::<usize>::uninit();
        let mut net_buf = [MaybeUninit::<f64>::uninit(); 64];
        let mut knot_buf = [MaybeUninit::<f64>::uninit(); 16];

        let rc_short = unsafe {
            narwhal_pure_core_loft_closed_skin_v1(
                sections.as_ptr(),
                4,
                2,
                STYLE_NORMAL,
                net_buf.as_mut_ptr().cast::<f64>(),
                4,
                knot_buf.as_mut_ptr().cast::<f64>(),
                4,
                net_len.as_mut_ptr(),
                knot_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { net_len.assume_init() }, 2 * 7 * 3);
        assert_eq!(unsafe { knot_len.assume_init() }, 11);

        let rc_ok = unsafe {
            narwhal_pure_core_loft_closed_skin_v1(
                sections.as_ptr(),
                4,
                2,
                STYLE_NORMAL,
                net_buf.as_mut_ptr().cast::<f64>(),
                net_buf.len(),
                knot_buf.as_mut_ptr().cast::<f64>(),
                knot_buf.len(),
                net_len.as_mut_ptr(),
                knot_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(unsafe { net_len.assume_init() }, 42);
        assert_eq!(unsafe { knot_len.assume_init() }, 11);
        assert!((unsafe { knot_buf[3].assume_init() } - 0.0).abs() < 1e-12);
        assert!((unsafe { knot_buf[7].assume_init() } - 1.0).abs() < 1e-12);

        // Input/output overlap must fail without writing outputs.
        let mut aliased = sections;
        let mut nlen = 888usize;
        let mut klen = 888usize;
        let mut kbuf = [777.0f64; 16];
        let rc_overlap = unsafe {
            narwhal_pure_core_loft_closed_skin_v1(
                aliased.as_ptr(),
                4,
                2,
                STYLE_NORMAL,
                aliased.as_mut_ptr(),
                aliased.len(),
                kbuf.as_mut_ptr(),
                kbuf.len(),
                &mut nlen,
                &mut klen,
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(nlen, 888);
        assert_eq!(klen, 888);
        assert_eq!(kbuf, [777.0f64; 16]);
        assert_eq!(aliased, sections);
    }
}
