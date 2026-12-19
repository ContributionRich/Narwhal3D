//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-core solver for curve `Offset` with `Loose=Yes` on NURBS curves.
//!
//! `Loose=Yes` preserves the exact degree, knot vector, control-point count,
//! rationality, and weights of the input NURBS curve. It computes the curve's
//! Greville abscissae `g_i`, evaluates the curve point `E_i = C(g_i)` and unit
//! in-plane normal `N_i = normalize(plane_normal x T(g_i))`, shifts each edit
//! point to `E'_i = E_i + distance * N_i`, and solves the rational B-spline
//! collocation system `sum_j R_{j,p}(g_i) * P'_j = E'_i` via Gaussian
//! elimination with partial pivoting.
//!
//! On a rational degree-2 9-control-point circle of radius `r`, solving with
//! the original weights and knots yields an exact circle of radius `r + distance`.

use crate::nearest::{basis, Nurbs, MAX_ORDER};
use crate::offset::{knots_are_periodic, points_are_coincident, tangent_at};
use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_INVALID: i32 = -1;

/// OURS: Conservative cap for dense O(n^3) Gaussian elimination.
pub const MAX_LOOSE_CVS: usize = 2048;

const EPS_LEN: f64 = 1e-12;
const EPS_PIVOT: f64 = 1e-14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetLooseError {
    InvalidInput,
    ZeroNormal,
    TangentParallelToNormal,
    DegenerateTangent,
    SingularSystem,
    NonFiniteOutput,
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn unit3(v: [f64; 3]) -> Option<[f64; 3]> {
    let [x, y, z] = v;
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return None;
    }
    let m = (x * x + y * y + z * z).sqrt();
    if !m.is_finite() || m <= EPS_LEN {
        return None;
    }
    let u = [x / m, y / m, z / m];
    u.iter().all(|c| c.is_finite()).then_some(u)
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

/// Compute raw Greville abscissae for `cv_count` control points of `degree`
/// using openNURBS knot indexing (`knots.len() == cv_count + degree - 1`):
/// `g_i = (1 / degree) * sum_{j=0..degree} knots[i + j]`.
pub fn greville_abscissae(knots: &[f64], cv_count: usize, degree: usize) -> Option<Vec<f64>> {
    if degree == 0 || cv_count <= degree || knots.len() != cv_count + degree - 1 {
        return None;
    }
    let inv_p = 1.0 / (degree as f64);
    let mut out = Vec::with_capacity(cv_count);
    for i in 0..cv_count {
        let slice = knots.get(i..i + degree)?;
        let sum: f64 = slice.iter().copied().sum();
        let g = sum * inv_p;
        if !g.is_finite() {
            return None;
        }
        out.push(g);
    }
    Some(out)
}

fn clamp_and_separate_greville(
    raw: &[f64],
    knots: &[f64],
    degree: usize,
    t0: f64,
    t1: f64,
) -> Option<Vec<f64>> {
    let n = raw.len();
    if n < 2 || !t0.is_finite() || !t1.is_finite() || t0 >= t1 {
        return None;
    }
    let span = t1 - t0;
    let min_sep = (span * 1e-9).max(1e-12);
    let mut u: Vec<f64> = raw.iter().map(|&g| g.clamp(t0, t1)).collect();

    let mut already_strict = true;
    for pair in u.windows(2) {
        let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) else {
            return None;
        };
        if b - a <= min_sep {
            already_strict = false;
            break;
        }
    }
    if already_strict {
        return Some(u);
    }

    // Separate any duplicate or clamped-together runs while keeping each parameter
    // strictly inside `[t0, t1]` and inside the active support of its basis function.
    let mut i = 0usize;
    while i < n {
        let mut j = i;
        while j + 1 < n {
            let cur = u.get(j).copied()?;
            let nxt = u.get(j + 1).copied()?;
            if nxt - cur <= min_sep {
                j += 1;
            } else {
                break;
            }
        }
        if j > i {
            let count = j - i + 1;
            let left = if i == 0 { t0 } else { u.get(i - 1).copied()? };
            let right = if j + 1 == n {
                t1
            } else {
                u.get(j + 1).copied()?
            };
            if i == 0 && j + 1 == n {
                for (k, slot) in u.iter_mut().enumerate() {
                    *slot = t0 + span * (k as f64) / ((n - 1) as f64);
                }
            } else if i == 0 {
                let target_hi = (t0 + (right - t0) * 1e-6)
                    .max(t0 + (count as f64) * min_sep * 2.0)
                    .min(t0 + 0.5 * (right - t0));
                if let Some(first_slot) = u.get_mut(0) {
                    *first_slot = t0;
                }
                for offset in 1..count {
                    let frac = (offset as f64) / (count as f64);
                    let mut val = t0 + (target_hi - t0) * frac;
                    let supp_hi = knots.get(offset + degree).copied().unwrap_or(t1).min(right);
                    if val >= supp_hi {
                        val = t0 + (supp_hi - t0) * (offset as f64) / ((count + 1) as f64);
                    }
                    if let Some(slot) = u.get_mut(offset) {
                        *slot = val;
                    }
                }
            } else if j + 1 == n {
                let target_lo = (t1 - (t1 - left) * 1e-6)
                    .min(t1 - (count as f64) * min_sep * 2.0)
                    .max(t1 - 0.5 * (t1 - left));
                if let Some(last_slot) = u.get_mut(n - 1) {
                    *last_slot = t1;
                }
                for offset in 0..(count - 1) {
                    let idx = i + offset;
                    let frac = ((count - 1 - offset) as f64) / (count as f64);
                    let mut val = t1 - (t1 - target_lo) * frac;
                    let supp_lo = knots.get(idx - 1).copied().unwrap_or(t0).max(left);
                    if val <= supp_lo {
                        val = t1
                            - (t1 - supp_lo) * ((count - 1 - offset) as f64) / ((count + 1) as f64);
                    }
                    if let Some(slot) = u.get_mut(idx) {
                        *slot = val;
                    }
                }
            } else {
                let center = u.get(i).copied()?;
                if count == 2 {
                    let supp_lo_b = knots.get(j - 1).copied().unwrap_or(t0);
                    let supp_hi_a = knots.get(i + degree).copied().unwrap_or(t1);
                    if supp_lo_b >= center - min_sep && supp_hi_a <= center + min_sep {
                        // Interior (p+1)-fold knot: keep right parameter at `center` and
                        // place left parameter strictly inside `(left, center)`.
                        let nudge = ((center - left) * 1e-7)
                            .max(min_sep * 2.0)
                            .min(0.5 * (center - left));
                        if let Some(slot_a) = u.get_mut(i) {
                            *slot_a = center - nudge;
                        }
                        if let Some(slot_b) = u.get_mut(j) {
                            *slot_b = center;
                        }
                        i = j + 1;
                        continue;
                    }
                }
                let half_band = ((right - left) * 1e-6)
                    .max((count as f64) * min_sep * 2.0)
                    .min(0.25 * (right - left));
                let band_lo = (center - half_band).max(left + 0.1 * (center - left));
                let band_hi = (center + half_band).min(right - 0.1 * (right - center));
                for offset in 0..count {
                    let frac = (offset as f64) / ((count - 1) as f64);
                    let val = band_lo + (band_hi - band_lo) * frac;
                    if let Some(slot) = u.get_mut(i + offset) {
                        *slot = val;
                    }
                }
            }
        }
        i = j + 1;
    }

    // Final monotonicity check
    for pair in u.windows(2) {
        let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) else {
            return None;
        };
        if !a.is_finite() || !b.is_finite() || a >= b {
            return None;
        }
    }
    Some(u)
}

fn is_periodic_nurbs(
    order: usize,
    count: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> bool {
    let degree = order - 1;
    if count <= degree || !knots_are_periodic(order, count, knots) {
        return false;
    }
    let unique = count - degree;
    if unique < 2 {
        return false;
    }
    (0..degree).all(|j| {
        let Some(a) = cvs.get(4 * j..4 * j + 4) else {
            return false;
        };
        let b_idx = unique + j;
        let Some(b) = cvs.get(4 * b_idx..4 * b_idx + 4) else {
            return false;
        };
        if rational {
            points_are_coincident(3, true, a, b)
        } else {
            let (Some(a3), Some(b3)) = (a.get(..3), b.get(..3)) else {
                return false;
            };
            points_are_coincident(3, false, a3, b3)
        }
    })
}

/// Evaluate the rational B-spline basis functions at parameter `u`:
/// returns `(span, R_{span,p}(u) .. R_{span+p,p}(u))`.
fn rational_basis_at(
    curve: &Nurbs<'_>,
    order: usize,
    knots: &[f64],
    weights: &[f64],
    u: f64,
) -> Option<(usize, [f64; MAX_ORDER])> {
    if !(2..=MAX_ORDER).contains(&order) {
        return None;
    }
    let span = curve.span_index(u);
    let knot_window = knots.get(span..span + 2 * order - 2)?;
    let mut scratch = [0.0_f64; MAX_ORDER * MAX_ORDER];
    let len = order * order;
    let scratch_slice = scratch.get_mut(..len)?;
    basis(order, knot_window, u, scratch_slice);

    let mut numer = [0.0_f64; MAX_ORDER];
    let mut denom = 0.0_f64;
    for k in 0..order {
        let n_val = scratch_slice.get(k).copied()?;
        let w_val = weights.get(span + k).copied()?;
        let prod = n_val * w_val;
        if !prod.is_finite() {
            return None;
        }
        if let Some(slot) = numer.get_mut(k) {
            *slot = prod;
        }
        denom += prod;
    }
    if !denom.is_finite() || denom.abs() <= EPS_PIVOT {
        return None;
    }
    let inv_denom = 1.0 / denom;
    if !inv_denom.is_finite() {
        return None;
    }
    for k in 0..order {
        if let Some(slot) = numer.get_mut(k) {
            *slot *= inv_denom;
            if !slot.is_finite() {
                return None;
            }
        }
    }
    Some((span, numer))
}

/// Solve `A * x = rhs` in place via Gaussian elimination with partial pivoting,
/// where `A` is `m x m` row-major and `rhs` has `m` 3D targets.
fn solve_linear_3d(m: usize, a: &mut [f64], rhs: &mut [[f64; 3]]) -> Result<(), OffsetLooseError> {
    if m == 0
        || a.len() != m.checked_mul(m).ok_or(OffsetLooseError::InvalidInput)?
        || rhs.len() != m
    {
        return Err(OffsetLooseError::InvalidInput);
    }

    for col in 0..m {
        let mut pivot_row = col;
        let mut pivot_abs = a
            .get(col * m + col)
            .copied()
            .ok_or(OffsetLooseError::InvalidInput)?
            .abs();
        for row in (col + 1)..m {
            let candidate = a
                .get(row * m + col)
                .copied()
                .ok_or(OffsetLooseError::InvalidInput)?
                .abs();
            if candidate > pivot_abs {
                pivot_abs = candidate;
                pivot_row = row;
            }
        }
        if !pivot_abs.is_finite() || pivot_abs <= EPS_PIVOT {
            return Err(OffsetLooseError::SingularSystem);
        }
        if pivot_row != col {
            for k in col..m {
                let idx_a = col * m + k;
                let idx_b = pivot_row * m + k;
                a.swap(idx_a, idx_b);
            }
            rhs.swap(col, pivot_row);
        }

        let diag = a
            .get(col * m + col)
            .copied()
            .ok_or(OffsetLooseError::InvalidInput)?;
        if !diag.is_finite() || diag.abs() <= EPS_PIVOT {
            return Err(OffsetLooseError::SingularSystem);
        }
        let inv_diag = 1.0 / diag;

        for row in (col + 1)..m {
            let factor = a
                .get(row * m + col)
                .copied()
                .ok_or(OffsetLooseError::InvalidInput)?
                * inv_diag;
            if !factor.is_finite() {
                return Err(OffsetLooseError::SingularSystem);
            }
            if let Some(slot) = a.get_mut(row * m + col) {
                *slot = 0.0;
            }
            if factor != 0.0 {
                for k in (col + 1)..m {
                    let pivot_k = a
                        .get(col * m + k)
                        .copied()
                        .ok_or(OffsetLooseError::InvalidInput)?;
                    let slot = a
                        .get_mut(row * m + k)
                        .ok_or(OffsetLooseError::InvalidInput)?;
                    *slot -= factor * pivot_k;
                }
                let rhs_col = rhs
                    .get(col)
                    .copied()
                    .ok_or(OffsetLooseError::InvalidInput)?;
                let rhs_row = rhs.get_mut(row).ok_or(OffsetLooseError::InvalidInput)?;
                rhs_row[0] -= factor * rhs_col[0];
                rhs_row[1] -= factor * rhs_col[1];
                rhs_row[2] -= factor * rhs_col[2];
            }
        }
    }

    for row in (0..m).rev() {
        let mut acc = rhs
            .get(row)
            .copied()
            .ok_or(OffsetLooseError::InvalidInput)?;
        for k in (row + 1)..m {
            let coeff = a
                .get(row * m + k)
                .copied()
                .ok_or(OffsetLooseError::InvalidInput)?;
            if coeff != 0.0 {
                let x_k = rhs.get(k).copied().ok_or(OffsetLooseError::InvalidInput)?;
                acc[0] -= coeff * x_k[0];
                acc[1] -= coeff * x_k[1];
                acc[2] -= coeff * x_k[2];
            }
        }
        let diag = a
            .get(row * m + row)
            .copied()
            .ok_or(OffsetLooseError::InvalidInput)?;
        if !diag.is_finite() || diag.abs() <= EPS_PIVOT {
            return Err(OffsetLooseError::SingularSystem);
        }
        let inv_diag = 1.0 / diag;
        let sol = [acc[0] * inv_diag, acc[1] * inv_diag, acc[2] * inv_diag];
        if !sol.iter().all(|v| v.is_finite()) {
            return Err(OffsetLooseError::NonFiniteOutput);
        }
        if let Some(slot) = rhs.get_mut(row) {
            *slot = sol;
        }
    }

    Ok(())
}

/// Offset a NURBS curve (`degree`, openNURBS `knots`, homogeneous `cvs`) by
/// moving its Greville edit points `E_i = C(g_i)` along the unit in-plane
/// normal `N_i = normalize(normal x T(g_i))` by `distance` and solving for the
/// new control points with the **exact same** degree, knots, and weights.
///
/// Returns homogeneous control points (`4 * cv_count` doubles) preserving the
/// input weight of every control point.
pub fn offset_loose_nurbs(
    cvs: &[f64],
    knots: &[f64],
    degree: usize,
    rational: bool,
    normal: [f64; 3],
    distance: f64,
) -> Result<Vec<f64>, OffsetLooseError> {
    if !distance.is_finite() || !(1..MAX_ORDER).contains(&degree) {
        return Err(OffsetLooseError::InvalidInput);
    }
    if !cvs.len().is_multiple_of(4) {
        return Err(OffsetLooseError::InvalidInput);
    }
    let cv_count = cvs.len() / 4;
    let order = degree + 1;
    if cv_count < order
        || cv_count > MAX_LOOSE_CVS
        || knots.len() != cv_count + degree - 1
        || !cvs.iter().all(|v| v.is_finite())
        || !knots.iter().all(|v| v.is_finite())
    {
        return Err(OffsetLooseError::InvalidInput);
    }
    if !knots
        .windows(2)
        .all(|w| w.first().is_some_and(|a| w.get(1).is_some_and(|b| a <= b)))
    {
        return Err(OffsetLooseError::InvalidInput);
    }

    let n = unit3(normal).ok_or(OffsetLooseError::ZeroNormal)?;

    // Build normalized homogeneous CVs for `Nurbs::new` (if non-rational, enforce w = 1.0).
    let mut norm_cvs = Vec::with_capacity(cvs.len());
    let mut weights = Vec::with_capacity(cv_count);
    for chunk in cvs.chunks_exact(4) {
        let (Some(&x), Some(&y), Some(&z), Some(&w_raw)) =
            (chunk.first(), chunk.get(1), chunk.get(2), chunk.get(3))
        else {
            return Err(OffsetLooseError::InvalidInput);
        };
        let w = if rational { w_raw } else { 1.0 };
        if !w.is_finite() || w <= 0.0 {
            return Err(OffsetLooseError::InvalidInput);
        }
        weights.push(w);
        if rational {
            norm_cvs.extend_from_slice(&[x, y, z, w]);
        } else {
            norm_cvs.extend_from_slice(&[x / w_raw, y / w_raw, z / w_raw, 1.0]);
        }
    }

    let curve =
        Nurbs::new(order, knots, &norm_cvs, rational).ok_or(OffsetLooseError::InvalidInput)?;
    let (t0, t1) = curve.domain();
    if !t0.is_finite() || !t1.is_finite() || t0 >= t1 {
        return Err(OffsetLooseError::InvalidInput);
    }

    let raw_g =
        greville_abscissae(knots, cv_count, degree).ok_or(OffsetLooseError::InvalidInput)?;
    let periodic = is_periodic_nurbs(order, cv_count, knots, &norm_cvs, rational);

    let (m, params) = if periodic {
        let unique = cv_count - degree;
        let period = t1 - t0;
        let mut wrapped = Vec::with_capacity(unique);
        for i in 0..unique {
            let mut u = raw_g
                .get(i)
                .copied()
                .ok_or(OffsetLooseError::InvalidInput)?;
            while u < t0 {
                u += period;
            }
            while u >= t1 {
                u -= period;
            }
            u = u.clamp(t0, t1);
            wrapped.push(u);
        }
        (unique, wrapped)
    } else {
        let sep = clamp_and_separate_greville(&raw_g, knots, degree, t0, t1)
            .ok_or(OffsetLooseError::InvalidInput)?;
        (cv_count, sep)
    };

    let mat_len = m.checked_mul(m).ok_or(OffsetLooseError::InvalidInput)?;
    let mut matrix = vec![0.0_f64; mat_len];
    let mut targets = Vec::with_capacity(m);

    for (row, &u) in params.iter().enumerate() {
        let e = curve.point(u);
        if !e.iter().all(|v| v.is_finite()) {
            return Err(OffsetLooseError::NonFiniteOutput);
        }
        let tan = tangent_at(&curve, u).map_err(|_| OffsetLooseError::DegenerateTangent)?;
        let off_n = unit3(cross3(n, tan)).ok_or(OffsetLooseError::TangentParallelToNormal)?;
        let e_moved = [
            e[0] + distance * off_n[0],
            e[1] + distance * off_n[1],
            e[2] + distance * off_n[2],
        ];
        if !e_moved.iter().all(|v| v.is_finite()) {
            return Err(OffsetLooseError::NonFiniteOutput);
        }
        targets.push(e_moved);

        let (span, r_vals) = rational_basis_at(&curve, order, knots, &weights, u)
            .ok_or(OffsetLooseError::SingularSystem)?;
        for k in 0..order {
            let r_val = r_vals
                .get(k)
                .copied()
                .ok_or(OffsetLooseError::InvalidInput)?;
            let col = if periodic { (span + k) % m } else { span + k };
            let cell = matrix
                .get_mut(row * m + col)
                .ok_or(OffsetLooseError::InvalidInput)?;
            *cell += r_val;
        }
    }

    solve_linear_3d(m, &mut matrix, &mut targets)?;

    let mut out = Vec::with_capacity(cv_count * 4);
    for j in 0..cv_count {
        let sol_idx = if periodic { j % m } else { j };
        let pt = targets
            .get(sol_idx)
            .copied()
            .ok_or(OffsetLooseError::InvalidInput)?;
        let w = weights
            .get(j)
            .copied()
            .ok_or(OffsetLooseError::InvalidInput)?;
        let homogeneous = if rational {
            [pt[0] * w, pt[1] * w, pt[2] * w, w]
        } else {
            [pt[0], pt[1], pt[2], 1.0]
        };
        if !homogeneous.iter().all(|v| v.is_finite()) {
            return Err(OffsetLooseError::NonFiniteOutput);
        }
        out.extend_from_slice(&homogeneous);
    }
    Ok(out)
}

/// C ABI: offset a NURBS curve (`Loose=Yes`) by moving its Greville edit points
/// along the unit in-plane normal and solving for the new control points with
/// the exact same degree, knot vector, and weights.
///
/// # Safety
/// Caller must pass valid, disjoint buffers for all non-empty spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_offset_loose_nurbs_v1(
    cvs: *const f64,
    cv_count: usize,
    knots: *const f64,
    knot_count: usize,
    degree: u32,
    rational: u32,
    normal: *const f64,
    distance: f64,
    out_cvs: *mut f64,
    out_double_cap: usize,
    out_doubles: *mut usize,
) -> i32 {
    let deg = degree as usize;
    if !(1..MAX_ORDER).contains(&deg)
        || !(deg + 1..=MAX_LOOSE_CVS).contains(&cv_count)
        || rational > 1
        || knot_count != cv_count + deg - 1
    {
        return ERR_INVALID;
    }
    let Some(cv_doubles) = cv_count.checked_mul(4) else {
        return ERR_INVALID;
    };
    if out_doubles.is_null()
        || !raw_span_is_valid(out_doubles.cast_const(), 1)
        || !raw_span_is_valid(out_cvs.cast_const(), out_double_cap)
    {
        return ERR_INVALID;
    }
    let Some(cvs_slice) = (unsafe { checked_slice(cvs, cv_doubles) }) else {
        return ERR_INVALID;
    };
    let Some(knots_slice) = (unsafe { checked_slice(knots, knot_count) }) else {
        return ERR_INVALID;
    };
    let Some(normal_slice) = (unsafe { checked_slice(normal, 3) }) else {
        return ERR_INVALID;
    };

    if ranges_overlap(cvs, cv_doubles, out_cvs.cast_const(), out_double_cap)
        || ranges_overlap(cvs, cv_doubles, out_doubles.cast_const(), 1)
        || ranges_overlap(knots, knot_count, out_cvs.cast_const(), out_double_cap)
        || ranges_overlap(knots, knot_count, out_doubles.cast_const(), 1)
        || ranges_overlap(normal, 3, out_cvs.cast_const(), out_double_cap)
        || ranges_overlap(normal, 3, out_doubles.cast_const(), 1)
        || ranges_overlap(
            out_cvs.cast_const(),
            out_double_cap,
            out_doubles.cast_const(),
            1,
        )
    {
        return ERR_INVALID;
    }

    let (Some(&nx), Some(&ny), Some(&nz)) = (
        normal_slice.first(),
        normal_slice.get(1),
        normal_slice.get(2),
    ) else {
        return ERR_INVALID;
    };

    let Ok(solved) = offset_loose_nurbs(
        cvs_slice,
        knots_slice,
        deg,
        rational != 0,
        [nx, ny, nz],
        distance,
    ) else {
        return ERR_INVALID;
    };

    let needed = solved.len();
    unsafe {
        out_doubles.write(needed);
    }
    if out_double_cap < needed {
        return ERR_SHORT;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(solved.as_ptr(), out_cvs, needed);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    const Z: [f64; 3] = [0.0, 0.0, 1.0];

    fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
        let dx = a[0] - b[0];
        let dy = a[1] - b[1];
        let dz = a[2] - b[2];
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    #[test]
    fn degree3_7cv_nonuniform_edit_points_move_by_exact_distance() {
        let pts = [
            [0.0, 0.0, 0.0],
            [1.0, 2.0, 0.0],
            [2.5, 3.0, 0.0],
            [4.0, 1.5, 0.0],
            [5.5, -0.5, 0.0],
            [7.0, 0.5, 0.0],
            [8.5, 2.0, 0.0],
        ];
        let cvs: Vec<f64> = pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
        let knots = [0.0, 0.0, 0.0, 0.3, 0.9, 1.8, 3.0, 3.0, 3.0];
        let distance = 2.0;

        let out_cvs = offset_loose_nurbs(&cvs, &knots, 3, false, Z, distance).unwrap();
        assert_eq!(out_cvs.len(), cvs.len());

        let src = Nurbs::new(4, &knots, &cvs, false).unwrap();
        let dst = Nurbs::new(4, &knots, &out_cvs, false).unwrap();
        assert_eq!(src.degree_and_knots(), dst.degree_and_knots());

        let g = greville_abscissae(&knots, 7, 3).unwrap();
        for &u in &g {
            let e_in = src.point(u);
            let t_in = tangent_at(&src, u).unwrap();
            let n_in = unit3(cross3(Z, t_in)).unwrap();
            let expected = [
                e_in[0] + distance * n_in[0],
                e_in[1] + distance * n_in[1],
                e_in[2] + distance * n_in[2],
            ];
            let e_out = dst.point(u);
            assert!(
                dist3(e_out, expected) < 1e-9,
                "at u={u}: got {e_out:?}, expected {expected:?}"
            );
        }
    }

    #[test]
    fn rational_degree2_9cv_circle_offsets_to_exact_circle_1000_samples() {
        let r = 5.0;
        let s2 = std::f64::consts::FRAC_1_SQRT_2;
        let raw = [
            [r, 0.0, 0.0, 1.0],
            [r, r, 0.0, s2],
            [0.0, r, 0.0, 1.0],
            [-r, r, 0.0, s2],
            [-r, 0.0, 0.0, 1.0],
            [-r, -r, 0.0, s2],
            [0.0, -r, 0.0, 1.0],
            [r, -r, 0.0, s2],
            [r, 0.0, 0.0, 1.0],
        ];
        let cvs: Vec<f64> = raw
            .iter()
            .flat_map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
            .collect();
        let half_pi = std::f64::consts::FRAC_PI_2;
        let knots = [
            0.0,
            0.0,
            half_pi,
            half_pi,
            2.0 * half_pi,
            2.0 * half_pi,
            3.0 * half_pi,
            3.0 * half_pi,
            4.0 * half_pi,
            4.0 * half_pi,
        ];

        // Normal (0,0,-1) with +1.0 offsets CCW circle outward to radius r + 1 = 6.0.
        let out_cvs = offset_loose_nurbs(&cvs, &knots, 2, true, [0.0, 0.0, -1.0], 1.0).unwrap();
        assert_eq!(out_cvs.len(), cvs.len());
        for (i, chunk) in out_cvs.chunks_exact(4).enumerate() {
            assert!((chunk[3] - raw[i][3]).abs() < 1e-15);
        }

        let dst = Nurbs::new(3, &knots, &out_cvs, true).unwrap();
        let (t0, t1) = dst.domain();
        for i in 0..=1000 {
            let u = t0 + (t1 - t0) * (i as f64) / 1000.0;
            let p = dst.point(u);
            let rad = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            assert!(
                (rad - (r + 1.0)).abs() < 1e-9,
                "sample {i} at u={u}: radius={rad}, expected {}",
                r + 1.0
            );
        }
    }

    #[test]
    fn duplicate_interior_greville_and_unclamped_endpoints_do_not_singularize() {
        // Interior quadruple knot (multiplicity p+1 = 4 for degree 3) -> g[3] == g[4] == 1.0.
        let pts = [
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [2.0, 1.0, 0.0],
            [3.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
            [4.0, 1.0, 0.0],
            [5.0, 1.0, 0.0],
            [6.0, 0.0, 0.0],
        ];
        let cvs: Vec<f64> = pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0];
        let out = offset_loose_nurbs(&cvs, &knots, 3, false, Z, 0.5).unwrap();
        assert_eq!(out.len(), cvs.len());
        assert!(out.iter().all(|v| v.is_finite()));

        // Unclamped uniform cubic (domain [2, 4], g[0]=1 < 2, g[4]=5 > 4).
        let u_pts = [
            [0.0, 0.0, 0.0],
            [1.0, 1.5, 0.0],
            [2.5, 2.0, 0.0],
            [4.0, 1.5, 0.0],
            [5.0, 0.0, 0.0],
        ];
        let u_cvs: Vec<f64> = u_pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
        let u_knots = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        let u_out = offset_loose_nurbs(&u_cvs, &u_knots, 3, false, Z, 0.5).unwrap();
        assert_eq!(u_out.len(), u_cvs.len());
        assert!(u_out.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn ffi_maybeuninit_short_ok_and_overlap_rejection() {
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let cvs = [
            0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 1.0, 3.0, 2.0, 0.0, 1.0, 4.0, 0.0, 0.0, 1.0,
        ];
        let mut out_len = MaybeUninit::<usize>::uninit();
        let rc_short = unsafe {
            narwhal_pure_core_offset_loose_nurbs_v1(
                cvs.as_ptr(),
                4,
                knots.as_ptr(),
                6,
                3,
                0,
                Z.as_ptr(),
                1.0,
                std::ptr::null_mut(),
                0,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { out_len.assume_init() }, 16);

        let mut out_buf = [MaybeUninit::<f64>::uninit(); 16];
        let rc_ok = unsafe {
            narwhal_pure_core_offset_loose_nurbs_v1(
                cvs.as_ptr(),
                4,
                knots.as_ptr(),
                6,
                3,
                0,
                Z.as_ptr(),
                1.0,
                out_buf.as_mut_ptr().cast::<f64>(),
                16,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(unsafe { out_len.assume_init() }, 16);

        let mut aliased = cvs;
        let mut len_guard = 999usize;
        let rc_overlap = unsafe {
            narwhal_pure_core_offset_loose_nurbs_v1(
                aliased.as_ptr(),
                4,
                knots.as_ptr(),
                6,
                3,
                0,
                Z.as_ptr(),
                1.0,
                aliased.as_mut_ptr(),
                16,
                &mut len_guard,
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(len_guard, 999);
    }
}
