//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Tolerance-checked curve degree lowering (`..._approx`).
//!
//! Lowering a NURBS curve's degree from `p` to `q < p` is in general an
//! **approximation**: a degree-`p` polynomial span cannot be represented
//! exactly at degree `q < p` unless its higher-order derivatives vanish.
//! Following the reference `ChangeDegree` behaviour (`commands/changedegree.htm`),
//! this module fits a clamped, non-rational B-spline of degree `q` with
//! **simple** interior knots to the original curve on its exact parameter
//! domain `[t0, t1]`, pinning both endpoints exactly and adaptively refining
//! interior knots until the measured maximum deviation (dense sampling plus
//! golden-section local refinement) is within the requested tolerance.
//!
//! If the knot budget cannot achieve the requested tolerance, the operation
//! refuses cleanly (`ERR_TOLERANCE`) rather than returning an out-of-tolerance
//! curve.

use std::ptr;

use crate::nearest::{Nurbs, MAX_ORDER};
use crate::{checked_slice, raw_span_is_valid};

pub const ABI_VERSION: u32 = 1;

pub const ERR_OK: i32 = 0;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_SHORT: i32 = -3;
pub const ERR_TOLERANCE: i32 = -4;
pub const ERR_SOLVE: i32 = -5;

/// Default maximum number of simple interior knots when the caller passes 0.
pub const DEFAULT_MAX_INTERIOR_KNOTS: usize = 256;
/// Hard safety cap on interior knots to bound memory and runtime.
pub const MAX_INTERIOR_KNOTS: usize = 512;
/// Maximum refinement iterations.
const MAX_REFINE_ROUNDS: usize = 32;
/// Golden ratio conjugate `(sqrt(5) - 1) / 2` for local peak refinement.
const PHI_INV: f64 = 0.618_033_988_749_894_9;
/// Iterations of golden-section search per worst-sample bracket.
const GOLDEN_STEPS: usize = 20;
/// Minimum uniform samples in the final verification pass.
const FINAL_VERIFY_MIN_SAMPLES: usize = 2048;

/// Result of a successful tolerance-checked degree-lowering approximation.
#[derive(Debug, Clone)]
pub struct LowerDegreeApproxResult {
    /// Non-rational 3D control points `[x, y, z]`.
    pub cvs: Vec<[f64; 3]>,
    /// OpenNURBS knot vector of length `cvs.len() + target_degree - 1`
    /// with clamped ends and strictly simple interior knots.
    pub knots: Vec<f64>,
    /// Measured maximum Euclidean deviation `max_t ||C_orig(t) - C_fit(t)||`.
    pub max_deviation: f64,
}

/// Failure modes for [`lower_degree_approx`].
#[derive(Debug, Clone, PartialEq)]
pub enum LowerDegreeApproxError {
    /// Invalid degree, tolerance, budget, or curve definition.
    InvalidInput,
    /// Could not meet the requested tolerance within the knot budget.
    ToleranceNotMet { best_deviation: f64 },
    /// Numerical failure in the linear solve.
    SolveFailed,
}

/// Euclidean distance between two 3D points.
#[inline]
fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Build a clamped openNURBS knot vector of degree `q` on `[t0, t1]`
/// with the given sorted, strictly simple interior knots.
fn build_clamped_opennurbs_knots(t0: f64, t1: f64, q: usize, interior: &[f64]) -> Vec<f64> {
    let mut knots = Vec::with_capacity(2 * q + interior.len());
    knots.extend(std::iter::repeat_n(t0, q));
    knots.extend_from_slice(interior);
    knots.extend(std::iter::repeat_n(t1, q));
    knots
}

/// Extract distinct interior knots of the original curve strictly inside `(t0, t1)`.
fn initial_simple_interior_knots(orig_knots: &[f64], t0: f64, t1: f64) -> Vec<f64> {
    let span = t1 - t0;
    let grain = span.abs() * 1e-12;
    let mut inner: Vec<f64> = orig_knots
        .iter()
        .copied()
        .filter(|&k| k.is_finite() && k > t0 + grain && k < t1 - grain)
        .collect();
    inner.sort_by(f64::total_cmp);
    let mut out: Vec<f64> = Vec::with_capacity(inner.len());
    for k in inner {
        if let Some(&prev) = out.last() {
            if k - prev <= grain {
                continue;
            }
        }
        out.push(k);
    }
    out
}

/// Evaluate the `q + 1` nonzero B-spline basis functions at `t` on a clamped
/// openNURBS knot vector `knots` (length `m + q - 1`, `m = cv_count`).
///
/// Returns `Some((first_cv_index, basis_values))` where `basis_values` has length `q + 1`
/// corresponding to control points `first_cv_index ..= first_cv_index + q`.
fn eval_clamped_basis(
    knots: &[f64],
    m: usize,
    q: usize,
    t: f64,
    nb: &mut [f64],
    left: &mut [f64],
    right: &mut [f64],
) -> Option<usize> {
    if m < q + 1
        || knots.len() != m + q - 1
        || nb.len() < q + 1
        || left.len() < q + 1
        || right.len() < q + 1
    {
        return None;
    }
    let t0 = *knots.get(q - 1)?;
    let t1 = *knots.get(m - 1)?;
    let t = t.clamp(t0, t1);

    // Find full-knot span index `full_span` in `q .. m` (openNURBS index = full_index - 1).
    // In openNURBS knots, `full_knot[i]` is `knots[i - 1]` for `1 <= i <= m + q - 1`,
    // `full_knot[0] = knots[0]`, `full_knot[m + q] = knots[m + q - 2]`.
    let span = if t >= t1 {
        m - 1
    } else {
        // Binary search in knots[q - 1 .. m] for knots[k] <= t < knots[k + 1]
        let mut lo = q;
        let mut hi = m;
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            let km = *knots.get(mid - 1)?;
            if t < km {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        lo
    };

    let get_full_knot = |idx: usize| -> Option<f64> {
        if idx == 0 {
            knots.first().copied()
        } else if idx >= m + q {
            knots.last().copied()
        } else {
            knots.get(idx - 1).copied()
        }
    };

    *nb.get_mut(0)? = 1.0;
    for j in 1..=q {
        let kl = get_full_knot(span + 1 - j)?;
        let kr = get_full_knot(span + j)?;
        *left.get_mut(j)? = t - kl;
        *right.get_mut(j)? = kr - t;
        let mut saved = 0.0;
        for r in 0..j {
            let r_val = *right.get(r + 1)?;
            let l_val = *left.get(j - r)?;
            let denom = r_val + l_val;
            let prev = *nb.get(r)?;
            let tmp = if denom != 0.0 { prev / denom } else { 0.0 };
            *nb.get_mut(r)? = saved + r_val * tmp;
            saved = l_val * tmp;
        }
        *nb.get_mut(j)? = saved;
    }

    Some(span - q)
}

/// Solve a symmetric positive-definite banded linear system `A X = B` for 3 RHS columns.
///
/// `band` stores the upper triangle (row `i`, offset `d = j - i` in `0..=bw`)
/// at index `i * (bw + 1) + d`, for `n` unknowns.
/// Returns `Some(solution)` of length `n`, or `None` if singular / non-finite.
fn solve_banded_spd_3(
    n: usize,
    bw: usize,
    band: &[f64],
    rhs: &[[f64; 3]],
) -> Option<Vec<[f64; 3]>> {
    if n == 0 {
        return Some(Vec::new());
    }
    let stride = bw + 1;
    if band.len() != n.checked_mul(stride)? || rhs.len() != n {
        return None;
    }

    // Cholesky factorization: store lower triangular factor L where
    // L[i + d, i] is stored at `chol[i * stride + d]` for `0 <= d <= bw`.
    let mut chol = vec![0.0_f64; n * stride];

    for i in 0..n {
        // Compute diagonal L[i, i]
        let mut diag = *band.get(i * stride)?;
        let k_start = i.saturating_sub(bw);
        for k in k_start..i {
            let d = i - k;
            let lik = *chol.get(k * stride + d)?;
            diag -= lik * lik;
        }
        if !diag.is_finite() || diag <= 1e-28 {
            return None;
        }
        let lii = diag.sqrt();
        *chol.get_mut(i * stride)? = lii;

        // Compute subdiagonal L[i + d, i] for d = 1..=min(bw, n - 1 - i)
        let max_d = bw.min(n - 1 - i);
        for d in 1..=max_d {
            let mut sum = *band.get(i * stride + d)?;
            let j = i + d;
            let k_lo = j.saturating_sub(bw);
            for k in k_lo..i {
                let lik = *chol.get(k * stride + (i - k))?;
                let ljk = *chol.get(k * stride + (j - k))?;
                sum -= lik * ljk;
            }
            let val = sum / lii;
            if !val.is_finite() {
                return None;
            }
            *chol.get_mut(i * stride + d)? = val;
        }
    }

    // Forward substitution: L Y = B
    let mut y = vec![[0.0_f64; 3]; n];
    for i in 0..n {
        let mut acc = *rhs.get(i)?;
        let k_start = i.saturating_sub(bw);
        for k in k_start..i {
            let lik = *chol.get(k * stride + (i - k))?;
            let yk = *y.get(k)?;
            acc[0] -= lik * yk[0];
            acc[1] -= lik * yk[1];
            acc[2] -= lik * yk[2];
        }
        let lii = *chol.get(i * stride)?;
        let yi = [acc[0] / lii, acc[1] / lii, acc[2] / lii];
        if !yi[0].is_finite() || !yi[1].is_finite() || !yi[2].is_finite() {
            return None;
        }
        *y.get_mut(i)? = yi;
    }

    // Backward substitution: L^T X = Y
    let mut x = vec![[0.0_f64; 3]; n];
    for i in (0..n).rev() {
        let mut acc = *y.get(i)?;
        let max_d = bw.min(n - 1 - i);
        for d in 1..=max_d {
            let lji = *chol.get(i * stride + d)?;
            let xj = *x.get(i + d)?;
            acc[0] -= lji * xj[0];
            acc[1] -= lji * xj[1];
            acc[2] -= lji * xj[2];
        }
        let lii = *chol.get(i * stride)?;
        let xi = [acc[0] / lii, acc[1] / lii, acc[2] / lii];
        if !xi[0].is_finite() || !xi[1].is_finite() || !xi[2].is_finite() {
            return None;
        }
        *x.get_mut(i)? = xi;
    }

    Some(x)
}

/// Fit a clamped non-rational B-spline of degree `q` with simple interior knots `interior`
/// to `orig` on `domain = (t0, t1)`, pinning `P_0 = ends.0` and `P_{m-1} = ends.1`.
fn fit_fixed_knots(
    orig: &Nurbs<'_>,
    orig_degree: usize,
    domain: (f64, f64),
    q: usize,
    interior: &[f64],
    ends: ([f64; 3], [f64; 3]),
) -> Option<(Vec<[f64; 3]>, Vec<f64>)> {
    let (t0, t1) = domain;
    let (p_start, p_end) = ends;
    let knots = build_clamped_opennurbs_knots(t0, t1, q, interior);
    let m = interior.len() + q + 1;

    if m == 2 {
        return Some((vec![p_start, p_end], knots));
    }

    let k_free = m - 2;
    let stride = q + 1;
    let mut band = vec![0.0_f64; k_free.checked_mul(stride)?];
    let mut rhs = vec![[0.0_f64; 3]; k_free];

    let mut nb = vec![0.0_f64; q + 1];
    let mut left = vec![0.0_f64; q + 1];
    let mut right = vec![0.0_f64; q + 1];

    // Samples per span: enough to guarantee full column rank and capture degree-p variation.
    let samples_per_span = (2 * orig_degree + 4).max(2 * q + 4).max(10);
    let num_spans = interior.len() + 1;

    for s in 0..num_spans {
        let a = if s == 0 { t0 } else { *interior.get(s - 1)? };
        let b = if s == num_spans - 1 {
            t1
        } else {
            *interior.get(s)?
        };
        if b <= a {
            return None;
        }
        let width = b - a;
        for i in 0..samples_per_span {
            let frac = (i as f64 + 0.5) / (samples_per_span as f64);
            let t = a + width * frac;
            let q_pt = orig.point(t);
            if !q_pt[0].is_finite() || !q_pt[1].is_finite() || !q_pt[2].is_finite() {
                return None;
            }
            let first = eval_clamped_basis(&knots, m, q, t, &mut nb, &mut left, &mut right)?;

            // Subtract pinned endpoint contributions.
            let mut target = q_pt;
            for local_i in 0..=q {
                let cv_idx = first + local_i;
                let bi = *nb.get(local_i)?;
                if cv_idx == 0 {
                    target[0] -= bi * p_start[0];
                    target[1] -= bi * p_start[1];
                    target[2] -= bi * p_start[2];
                } else if cv_idx == m - 1 {
                    target[0] -= bi * p_end[0];
                    target[1] -= bi * p_end[1];
                    target[2] -= bi * p_end[2];
                }
            }

            // Accumulate into banded normal equations.
            for local_i in 0..=q {
                let cv_i = first + local_i;
                if cv_i == 0 || cv_i == m - 1 {
                    continue;
                }
                let iu = cv_i - 1;
                let bi = *nb.get(local_i)?;
                let r_slot = rhs.get_mut(iu)?;
                r_slot[0] += bi * target[0];
                r_slot[1] += bi * target[1];
                r_slot[2] += bi * target[2];

                for local_j in local_i..=q {
                    let cv_j = first + local_j;
                    if cv_j == 0 || cv_j == m - 1 {
                        continue;
                    }
                    let d = cv_j - cv_i;
                    let bj = *nb.get(local_j)?;
                    *band.get_mut(iu * stride + d)? += bi * bj;
                }
            }
        }
    }

    let free_cvs = solve_banded_spd_3(k_free, q, &band, &rhs)?;
    let mut cvs = Vec::with_capacity(m);
    cvs.push(p_start);
    cvs.extend(free_cvs);
    cvs.push(p_end);

    Some((cvs, knots))
}

/// Golden-section maximization of `||orig(t) - fit(t)||` on `[lo, hi]`.
fn refine_peak_golden(orig: &Nurbs<'_>, fit: &Nurbs<'_>, mut lo: f64, mut hi: f64) -> (f64, f64) {
    if hi <= lo {
        let d = dist3(orig.point(lo), fit.point(lo));
        return (lo, d);
    }
    let mut c = hi - PHI_INV * (hi - lo);
    let mut d_t = lo + PHI_INV * (hi - lo);
    let mut fc = dist3(orig.point(c), fit.point(c));
    let mut fd = dist3(orig.point(d_t), fit.point(d_t));

    for _ in 0..GOLDEN_STEPS {
        if fc < fd {
            lo = c;
            c = d_t;
            fc = fd;
            d_t = lo + PHI_INV * (hi - lo);
            fd = dist3(orig.point(d_t), fit.point(d_t));
        } else {
            hi = d_t;
            d_t = c;
            fd = fc;
            c = hi - PHI_INV * (hi - lo);
            fc = dist3(orig.point(c), fit.point(c));
        }
    }

    let mid = 0.5 * (lo + hi);
    let fm = dist3(orig.point(mid), fit.point(mid));
    if fc >= fd && fc >= fm {
        (c, fc)
    } else if fd >= fm {
        (d_t, fd)
    } else {
        (mid, fm)
    }
}

/// Measure per-span maximum deviation via dense sampling plus golden-section local refinement.
///
/// Returns `(overall_max_dev, per_span_max_devs)` where `per_span_max_devs` has length `interior.len() + 1`.
fn measure_span_deviations(
    orig: &Nurbs<'_>,
    fit: &Nurbs<'_>,
    orig_degree: usize,
    t0: f64,
    t1: f64,
    interior: &[f64],
    min_total_samples: usize,
) -> Option<(f64, Vec<f64>)> {
    let num_spans = interior.len() + 1;
    let per_span = (min_total_samples.div_ceil(num_spans))
        .max(4 * orig_degree)
        .max(16);

    let mut span_devs = Vec::with_capacity(num_spans);
    let mut overall = 0.0_f64;

    for s in 0..num_spans {
        let a = if s == 0 { t0 } else { *interior.get(s - 1)? };
        let b = if s == num_spans - 1 {
            t1
        } else {
            *interior.get(s)?
        };
        let width = b - a;
        let mut best_idx = 0usize;
        let mut best_d = 0.0_f64;

        for i in 0..=per_span {
            let t = a + width * (i as f64) / (per_span as f64);
            let d = dist3(orig.point(t), fit.point(t));
            if !d.is_finite() {
                return None;
            }
            if d > best_d {
                best_d = d;
                best_idx = i;
            }
        }

        // Local golden-section refinement around the worst sample bracket.
        let lo_idx = best_idx.saturating_sub(1);
        let hi_idx = (best_idx + 1).min(per_span);
        let t_lo = a + width * (lo_idx as f64) / (per_span as f64);
        let t_hi = a + width * (hi_idx as f64) / (per_span as f64);
        let (_, refined_d) = refine_peak_golden(orig, fit, t_lo, t_hi);
        let span_max = best_d.max(refined_d);
        if !span_max.is_finite() {
            return None;
        }
        if span_max > overall {
            overall = span_max;
        }
        span_devs.push(span_max);
    }

    Some((overall, span_devs))
}

/// Pack 3D non-rational control points into homogeneous stride-4 `[x, y, z, 1.0]` for `Nurbs`.
fn pack_non_rational_cvs(cvs: &[[f64; 3]]) -> Vec<f64> {
    let mut packed = Vec::with_capacity(cvs.len() * 4);
    for p in cvs {
        packed.push(p[0]);
        packed.push(p[1]);
        packed.push(p[2]);
        packed.push(1.0);
    }
    packed
}

/// Approximate a NURBS curve at a strictly lower `target_degree` with simple interior knots
/// within `tolerance`.
///
/// This function is named `..._approx` because lowering a NURBS curve's degree is in general
/// an approximation (except when the curve was previously degree-elevated, in which case the
/// fit recovers it to near machine precision).
///
/// `max_interior_knots == 0` selects [`DEFAULT_MAX_INTERIOR_KNOTS`].
pub fn lower_degree_approx(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    target_degree: usize,
    tolerance: f64,
    max_interior_knots: usize,
) -> Result<LowerDegreeApproxResult, LowerDegreeApproxError> {
    if !(3..=MAX_ORDER).contains(&order) {
        return Err(LowerDegreeApproxError::InvalidInput);
    }
    let orig_degree = order - 1;
    if target_degree < 1 || target_degree >= orig_degree {
        return Err(LowerDegreeApproxError::InvalidInput);
    }
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(LowerDegreeApproxError::InvalidInput);
    }
    if max_interior_knots > MAX_INTERIOR_KNOTS {
        return Err(LowerDegreeApproxError::InvalidInput);
    }
    let budget = if max_interior_knots == 0 {
        DEFAULT_MAX_INTERIOR_KNOTS
    } else {
        max_interior_knots
    };
    if !knots.iter().all(|v| v.is_finite()) || !cvs.iter().all(|v| v.is_finite()) {
        return Err(LowerDegreeApproxError::InvalidInput);
    }
    let orig =
        Nurbs::new(order, knots, cvs, rational).ok_or(LowerDegreeApproxError::InvalidInput)?;
    let (t0, t1) = orig.domain();
    let domain_len = t1 - t0;
    if !domain_len.is_finite() || domain_len <= 0.0 {
        return Err(LowerDegreeApproxError::InvalidInput);
    }

    let p_start = orig.point(t0);
    let p_end = orig.point(t1);
    if !p_start.iter().all(|v| v.is_finite()) || !p_end.iter().all(|v| v.is_finite()) {
        return Err(LowerDegreeApproxError::InvalidInput);
    }

    let mut interior = initial_simple_interior_knots(knots, t0, t1);
    if interior.len() > budget {
        // If the original curve already has more distinct interior knots than the budget,
        // downsample uniformly to fit the budget before trying.
        let mut reduced = Vec::with_capacity(budget);
        if budget > 0 {
            for i in 0..budget {
                let idx = (i * interior.len()) / budget;
                if let Some(&k) = interior.get(idx) {
                    reduced.push(k);
                }
            }
        }
        interior = reduced;
    }

    let min_span_width = domain_len * 1e-12;
    let mut best_deviation = f64::INFINITY;

    for _round in 0..=MAX_REFINE_ROUNDS {
        let (fit_cvs, fit_knots) = fit_fixed_knots(
            &orig,
            orig_degree,
            (t0, t1),
            target_degree,
            &interior,
            (p_start, p_end),
        )
        .ok_or(LowerDegreeApproxError::SolveFailed)?;

        let packed_fit = pack_non_rational_cvs(&fit_cvs);
        let fit_nurbs = Nurbs::new(target_degree + 1, &fit_knots, &packed_fit, false)
            .ok_or(LowerDegreeApproxError::SolveFailed)?;

        let (coarse_max, mut span_devs) =
            measure_span_deviations(&orig, &fit_nurbs, orig_degree, t0, t1, &interior, 512)
                .ok_or(LowerDegreeApproxError::SolveFailed)?;

        if coarse_max < best_deviation {
            best_deviation = coarse_max;
        }

        if coarse_max <= tolerance {
            // Final dense verification pass + local golden-section refinement.
            let (verified_max, verified_span_devs) = measure_span_deviations(
                &orig,
                &fit_nurbs,
                orig_degree,
                t0,
                t1,
                &interior,
                FINAL_VERIFY_MIN_SAMPLES,
            )
            .ok_or(LowerDegreeApproxError::SolveFailed)?;

            if verified_max <= tolerance {
                return Ok(LowerDegreeApproxResult {
                    cvs: fit_cvs,
                    knots: fit_knots,
                    max_deviation: verified_max,
                });
            }
            // The denser pass found a peak above tolerance; refine those spans.
            if verified_max < best_deviation {
                best_deviation = verified_max;
            }
            span_devs = verified_span_devs;
        }

        // Collect all spans whose measured deviation exceeds tolerance and can be split.
        let remaining = budget.saturating_sub(interior.len());
        if remaining == 0 {
            return Err(LowerDegreeApproxError::ToleranceNotMet { best_deviation });
        }

        let num_spans = interior.len() + 1;
        let mut candidates: Vec<(f64, f64)> = Vec::new();
        for (s, &dev) in span_devs.iter().enumerate() {
            if dev <= tolerance {
                continue;
            }
            let a = if s == 0 {
                t0
            } else {
                match interior.get(s - 1) {
                    Some(&v) => v,
                    None => return Err(LowerDegreeApproxError::SolveFailed),
                }
            };
            let b = if s == num_spans - 1 {
                t1
            } else {
                match interior.get(s) {
                    Some(&v) => v,
                    None => return Err(LowerDegreeApproxError::SolveFailed),
                }
            };
            if b - a > min_span_width {
                candidates.push((dev, 0.5 * (a + b)));
            }
        }

        if candidates.is_empty() {
            return Err(LowerDegreeApproxError::ToleranceNotMet { best_deviation });
        }

        // Sort worst-error spans first so budget-constrained rounds split the worst spans.
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        let take = candidates.len().min(remaining);
        for &(_, mid) in candidates.iter().take(take) {
            interior.push(mid);
        }
        interior.sort_by(f64::total_cmp);
        // Ensure strict simplicity.
        let mut deduped: Vec<f64> = Vec::with_capacity(interior.len());
        for k in interior {
            if let Some(&prev) = deduped.last() {
                if k - prev <= min_span_width * 0.5 {
                    continue;
                }
            }
            deduped.push(k);
        }
        interior = deduped;
    }

    Err(LowerDegreeApproxError::ToleranceNotMet { best_deviation })
}

// ---------------------------------------------------------------------------
// C ABI
// ---------------------------------------------------------------------------

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if !raw_span_is_valid(ptr, len) {
        return None;
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 != a.1 && b.0 != b.1 && a.0 < b.1 && b.0 < a.1
}

/// Stable ABI version for the curve-degree approximation exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_curve_degree_approx_abi() -> u32 {
    ABI_VERSION
}

/// Lower a NURBS curve's degree as a tolerance-checked approximation with simple knots.
///
/// Output buffers (`out_cvs`, `out_knots`) may be uninitialized; this function never
/// forms `&mut [f64]` over them and writes only via `ptr::write` / `ptr::copy_nonoverlapping`.
///
/// When `out_cvs_cap < 3 * needed_cvs` or `out_knots_cap < needed_knots`, returns
/// [`ERR_SHORT`] after writing `out_cv_count`, `out_knot_count`, and `out_max_deviation`
/// so the caller can allocate the exact buffer sizes and retry.
///
/// # Safety
/// All non-empty input pointers must be readable for their given lengths, and all
/// non-empty output pointers must be exclusively writable for their given capacities.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_lower_degree_approx_v1(
    order: usize,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_count: usize,
    rational: u8,
    target_degree: usize,
    tolerance: f64,
    max_interior_knots: usize,
    out_cvs: *mut f64,
    out_cvs_cap: usize,
    out_knots: *mut f64,
    out_knots_cap: usize,
    out_cv_count: *mut usize,
    out_knot_count: *mut usize,
    out_max_deviation: *mut f64,
) -> i32 {
    // 1. Validate all pointer metadata and compute byte ranges before any read or write.
    let Some(r_out_cv_count) = byte_range(out_cv_count.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_out_knot_count) = byte_range(out_knot_count.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_out_max_dev) = byte_range(out_max_deviation.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_out_cvs) = byte_range(out_cvs.cast_const(), out_cvs_cap) else {
        return ERR_NULL;
    };
    let Some(r_out_knots) = byte_range(out_knots.cast_const(), out_knots_cap) else {
        return ERR_NULL;
    };
    let Some(cv_doubles) = cv_count.checked_mul(4) else {
        return ERR_INPUT;
    };
    let Some(r_knots) = byte_range(knots, knot_count) else {
        return ERR_NULL;
    };
    let Some(r_cvs) = byte_range(cvs, cv_doubles) else {
        return ERR_NULL;
    };

    let outs = [
        r_out_cv_count,
        r_out_knot_count,
        r_out_max_dev,
        r_out_cvs,
        r_out_knots,
    ];
    let ins = [r_knots, r_cvs];

    // Pairwise output-output and output-input overlap checks.
    for i in 0..outs.len() {
        let Some(&oi) = outs.get(i) else {
            return ERR_NULL;
        };
        for j in (i + 1)..outs.len() {
            let Some(&oj) = outs.get(j) else {
                return ERR_NULL;
            };
            if ranges_overlap(oi, oj) {
                return ERR_NULL;
            }
        }
        for &inp in &ins {
            if ranges_overlap(oi, inp) {
                return ERR_NULL;
            }
        }
    }

    // Initialize scalar outputs safely via ptr::write.
    unsafe {
        ptr::write(out_cv_count, 0);
        ptr::write(out_knot_count, 0);
        ptr::write(out_max_deviation, 0.0);
    }

    if rational > 1 {
        return ERR_INPUT;
    }

    let Some(knots_slice) = (unsafe { checked_slice(knots, knot_count) }) else {
        return ERR_NULL;
    };
    let Some(cvs_slice) = (unsafe { checked_slice(cvs, cv_doubles) }) else {
        return ERR_NULL;
    };

    match lower_degree_approx(
        order,
        knots_slice,
        cvs_slice,
        rational != 0,
        target_degree,
        tolerance,
        max_interior_knots,
    ) {
        Ok(res) => {
            let needed_cvs = res.cvs.len();
            let needed_knots = res.knots.len();
            unsafe {
                ptr::write(out_cv_count, needed_cvs);
                ptr::write(out_knot_count, needed_knots);
                ptr::write(out_max_deviation, res.max_deviation);
            }
            let Some(needed_cv_doubles) = needed_cvs.checked_mul(3) else {
                return ERR_SOLVE;
            };
            if out_cvs_cap < needed_cv_doubles || out_knots_cap < needed_knots {
                return ERR_SHORT;
            }
            let mut flat_cvs = Vec::with_capacity(needed_cv_doubles);
            for p in &res.cvs {
                flat_cvs.push(p[0]);
                flat_cvs.push(p[1]);
                flat_cvs.push(p[2]);
            }
            unsafe {
                if !flat_cvs.is_empty() {
                    ptr::copy_nonoverlapping(flat_cvs.as_ptr(), out_cvs, flat_cvs.len());
                }
                if !res.knots.is_empty() {
                    ptr::copy_nonoverlapping(res.knots.as_ptr(), out_knots, res.knots.len());
                }
            }
            ERR_OK
        }
        Err(LowerDegreeApproxError::InvalidInput) => ERR_INPUT,
        Err(LowerDegreeApproxError::ToleranceNotMet { best_deviation }) => {
            unsafe {
                ptr::write(out_max_deviation, best_deviation);
            }
            ERR_TOLERANCE
        }
        Err(LowerDegreeApproxError::SolveFailed) => ERR_SOLVE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    /// Pack 3D non-rational control points `[x, y, z]` into homogeneous `[x, y, z, 1.0]`.
    fn pack3(pts: &[[f64; 3]]) -> Vec<f64> {
        let mut out = Vec::with_capacity(pts.len() * 4);
        for p in pts {
            out.extend_from_slice(&[p[0], p[1], p[2], 1.0]);
        }
        out
    }

    struct CurveRef<'a> {
        knots: &'a [f64],
        cvs_4d: &'a [f64],
        degree: usize,
        rational: bool,
    }

    /// Independent clamped B-spline / NURBS de Boor evaluator (does NOT call `crate::nearest::Nurbs`).
    ///
    /// Expects openNURBS clamped knots of length `cv_count + degree - 1` and stride-4 homogeneous
    /// control points `[w*x, w*y, w*z, w]` (with `w = 1.0` when `rational == false`).
    fn eval_clamped_bspline_independent(curve: &CurveRef<'_>, t: f64) -> [f64; 3] {
        let m = curve.cvs_4d.len() / 4;
        assert_eq!(curve.cvs_4d.len(), m * 4);
        assert!(m > curve.degree);
        assert_eq!(curve.knots.len(), m + curve.degree - 1);

        let t0 = curve.knots[curve.degree - 1];
        let t1 = curve.knots[m - 1];
        let t = t.clamp(t0, t1);

        // Full Cox-de Boor knot vector: one extra copy of the end knots at each side.
        let mut full = Vec::with_capacity(curve.knots.len() + 2);
        full.push(curve.knots[0]);
        full.extend_from_slice(curve.knots);
        full.push(curve.knots[curve.knots.len() - 1]);

        let k = if t >= t1 {
            m - 1
        } else {
            let mut idx = curve.degree;
            while idx < m - 1 && full[idx + 1] <= t {
                idx += 1;
            }
            idx
        };

        let mut d: Vec<[f64; 4]> = (0..=curve.degree)
            .map(|j| {
                let base = (k - curve.degree + j) * 4;
                if curve.rational {
                    [
                        curve.cvs_4d[base],
                        curve.cvs_4d[base + 1],
                        curve.cvs_4d[base + 2],
                        curve.cvs_4d[base + 3],
                    ]
                } else {
                    [
                        curve.cvs_4d[base],
                        curve.cvs_4d[base + 1],
                        curve.cvs_4d[base + 2],
                        1.0,
                    ]
                }
            })
            .collect();

        for r in 1..=curve.degree {
            for j in (r..=curve.degree).rev() {
                let lo = full[j + k - curve.degree];
                let hi = full[j + 1 + k - r];
                let a = if hi == lo { 0.0 } else { (t - lo) / (hi - lo) };
                let prev = d[j - 1];
                let curr = d[j];
                d[j] = std::array::from_fn(|c| (1.0 - a) * prev[c] + a * curr[c]);
            }
        }

        if curve.rational {
            let w = d[curve.degree][3];
            assert!(w > 0.0 && w.is_finite(), "degenerate rational weight {w}");
            [
                d[curve.degree][0] / w,
                d[curve.degree][1] / w,
                d[curve.degree][2] / w,
            ]
        } else {
            [d[curve.degree][0], d[curve.degree][1], d[curve.degree][2]]
        }
    }

    /// Independent N-sample max Euclidean deviation between two openNURBS curves on `[t0, t1]`
    /// using `eval_clamped_bspline_independent` (not `Nurbs::point`).
    fn sample_max_deviation_independent(
        orig: &CurveRef<'_>,
        fit_knots: &[f64],
        fit_cvs_3d: &[[f64; 3]],
        fit_degree: usize,
        samples: usize,
    ) -> f64 {
        let orig_m = orig.cvs_4d.len() / 4;
        let t0 = orig.knots[orig.degree - 1];
        let t1 = orig.knots[orig_m - 1];
        let fit_cvs_4d = pack3(fit_cvs_3d);
        let fit = CurveRef {
            knots: fit_knots,
            cvs_4d: &fit_cvs_4d,
            degree: fit_degree,
            rational: false,
        };
        let mut worst = 0.0_f64;
        for i in 0..=samples {
            let t = t0 + (t1 - t0) * (i as f64) / (samples as f64);
            let p_orig = eval_clamped_bspline_independent(orig, t);
            let p_fit = eval_clamped_bspline_independent(&fit, t);
            let d = dist3(p_orig, p_fit);
            if d > worst {
                worst = d;
            }
        }
        worst
    }

    /// Verify that `knots` is clamped at both ends and all interior knots strictly inside `(t0, t1)`
    /// are simple (multiplicity 1).
    fn assert_simple_interior_knots(knots: &[f64], degree: usize) {
        let n = knots.len();
        assert!(n >= 2 * degree);
        let t0 = knots[0];
        let t1 = knots[n - 1];
        assert!(t1 > t0, "domain must be positive: [{t0}, {t1}]");
        for i in 0..degree {
            assert_eq!(knots[i], t0, "start clamp knot {i}");
            assert_eq!(knots[n - 1 - i], t1, "end clamp knot {i}");
        }
        let interior = &knots[degree..n - degree];
        let grain = 1e-12 * (t1 - t0);
        for w in interior.windows(2) {
            assert!(
                w[1] > w[0] + grain,
                "interior knots must be strictly simple: {} vs {}",
                w[0],
                w[1]
            );
        }
        for &k in interior {
            assert!(
                k > t0 + grain && k < t1 - grain,
                "interior knot {k} not strictly inside ({t0}, {t1})"
            );
        }
    }

    /// Degree-elevate a single-span Bezier curve of degree `p` by 1 exactly (closed-form formula):
    /// `Q_i = (i / (p+1)) P_{i-1} + (1 - i / (p+1)) P_i`.
    fn elevate_bezier_once(pts: &[[f64; 3]]) -> Vec<[f64; 3]> {
        let p = pts.len() - 1;
        let mut out = Vec::with_capacity(p + 2);
        out.push(pts[0]);
        for i in 1..=p {
            let a = (i as f64) / ((p + 1) as f64);
            let prev = pts[i - 1];
            let curr = pts[i];
            out.push([
                a * prev[0] + (1.0 - a) * curr[0],
                a * prev[1] + (1.0 - a) * curr[1],
                a * prev[2] + (1.0 - a) * curr[2],
            ]);
        }
        out.push(pts[p]);
        out
    }

    #[test]
    fn degree_5_lowered_to_3_meets_tolerance_on_10000_samples() {
        // Non-trivial 3D degree-5 Bezier with genuine 5th-degree oscillation (not reducible to deg 3).
        let pts = [
            [0.0, 0.0, 0.0],
            [1.0, 5.0, -2.0],
            [3.0, -4.0, 4.0],
            [6.0, 6.0, -3.0],
            [8.0, -3.0, 2.5],
            [10.0, 1.0, 0.5],
        ];
        let knots = [0.0, 0.0, 0.0, 0.0, 0.0, 2.5, 2.5, 2.5, 2.5, 2.5];
        let cvs = pack3(&pts);
        let tol = 1e-3;

        let res = lower_degree_approx(6, &knots, &cvs, false, 3, tol, 0)
            .expect("degree 5 -> 3 must succeed within 1e-3");

        assert_simple_interior_knots(&res.knots, 3);
        assert!(
            res.knots.len() > 6,
            "genuine degree-5 curve must require interior knot refinement to reach 1e-3"
        );
        assert!(
            res.max_deviation <= tol,
            "reported max_deviation {} > {}",
            res.max_deviation,
            tol
        );

        // Endpoints match within 1e-12.
        assert!(dist3(pts[0], res.cvs[0]) < 1e-12);
        assert!(dist3(pts[5], res.cvs[res.cvs.len() - 1]) < 1e-12);

        // Independent 10,000-sample de Boor verification.
        let orig_ref = CurveRef {
            knots: &knots,
            cvs_4d: &cvs,
            degree: 5,
            rational: false,
        };
        let dev_10k = sample_max_deviation_independent(&orig_ref, &res.knots, &res.cvs, 3, 10_000);
        assert!(
            dev_10k < tol,
            "10,000-sample independent de Boor deviation {dev_10k} exceeded tolerance {tol}"
        );
    }

    #[test]
    fn secretly_degree_2_raised_to_3_lowered_back_to_2_is_exact() {
        // Quadratic Bezier elevated to degree 3 via exact closed-form elevation.
        let quad = [[0.0, 0.0, 0.0], [3.5, 7.2, -1.8], [9.0, 1.0, 4.0]];
        let quad_knots = [0.0, 0.0, 1.0, 1.0];
        let quad_cvs = pack3(&quad);

        let cubic = elevate_bezier_once(&quad);
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let cvs = pack3(&cubic);

        let res = lower_degree_approx(4, &knots, &cvs, false, 2, 1e-3, 0)
            .expect("raised quadratic lowered to degree 2 must succeed");

        assert_simple_interior_knots(&res.knots, 2);
        // Should need ZERO interior knots (4 knots total for degree 2 single span).
        assert_eq!(res.knots.len(), 4);
        assert!(
            res.max_deviation < 1e-10,
            "expected < 1e-10, got {}",
            res.max_deviation
        );

        let elevated_ref = CurveRef {
            knots: &knots,
            cvs_4d: &cvs,
            degree: 3,
            rational: false,
        };
        let dev_vs_elevated =
            sample_max_deviation_independent(&elevated_ref, &res.knots, &res.cvs, 2, 10_000);
        assert!(
            dev_vs_elevated < 1e-10,
            "10k sample dev vs elevated {dev_vs_elevated} >= 1e-10"
        );

        let quad_ref = CurveRef {
            knots: &quad_knots,
            cvs_4d: &quad_cvs,
            degree: 2,
            rational: false,
        };
        let dev_vs_quad =
            sample_max_deviation_independent(&quad_ref, &res.knots, &res.cvs, 2, 10_000);
        assert!(
            dev_vs_quad < 1e-10,
            "10k sample dev vs hidden quad {dev_vs_quad} >= 1e-10"
        );
    }

    #[test]
    fn impossible_tolerance_with_small_knot_budget_refuses_cleanly() {
        let pts = [
            [0.0, 0.0, 0.0],
            [1.0, 5.0, -2.0],
            [3.0, -4.0, 4.0],
            [6.0, 6.0, -3.0],
            [8.0, -3.0, 2.5],
            [10.0, 1.0, 0.5],
        ];
        let knots = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0];
        let cvs = pack3(&pts);

        let err = lower_degree_approx(6, &knots, &cvs, false, 3, 1e-12, 2)
            .expect_err("must refuse when knot budget cannot meet 1e-12");
        match err {
            LowerDegreeApproxError::ToleranceNotMet { best_deviation } => {
                assert!(best_deviation > 1e-12 && best_deviation.is_finite());
            }
            other => panic!("expected ToleranceNotMet, got {other:?}"),
        }
    }

    #[test]
    fn clustered_interior_knots_deg5_to_3_and_deg4_c1_to_2_meet_tolerance_on_10000_samples() {
        // Degree-5 curve on non-uniform domain [1.0, 5.0] with multiplicity-2 (2.2)
        // and multiplicity-3 (3.8) clustered interior knots -> 11 control points, 15 knots.
        let pts5 = [
            [0.0, 0.0, 0.0],
            [0.8, 2.1, 0.4],
            [1.7, -1.6, 1.2],
            [2.6, 3.4, -0.9],
            [3.5, 0.2, 2.0],
            [4.6, -2.8, 0.5],
            [5.8, 1.9, -1.5],
            [7.0, 4.1, 0.8],
            [8.1, -1.2, 1.6],
            [9.2, 2.3, -0.4],
            [10.0, 0.5, 0.2],
        ];
        let knots5 = [
            1.0, 1.0, 1.0, 1.0, 1.0, 2.2, 2.2, 3.8, 3.8, 3.8, 5.0, 5.0, 5.0, 5.0, 5.0,
        ];
        let cvs5 = pack3(&pts5);
        let tol = 1e-3;

        let res5 = lower_degree_approx(6, &knots5, &cvs5, false, 3, tol, 0)
            .expect("clustered degree 5 -> 3 must succeed");
        assert_simple_interior_knots(&res5.knots, 3);
        assert!(res5.max_deviation <= tol);
        assert!(dist3(pts5[0], res5.cvs[0]) < 1e-12);
        assert!(dist3(pts5[10], res5.cvs[res5.cvs.len() - 1]) < 1e-12);

        let orig5_ref = CurveRef {
            knots: &knots5,
            cvs_4d: &cvs5,
            degree: 5,
            rational: false,
        };
        let dev5_10k =
            sample_max_deviation_independent(&orig5_ref, &res5.knots, &res5.cvs, 3, 10_000);
        assert!(
            dev5_10k < tol,
            "clustered deg 5->3 10k independent deviation {dev5_10k} >= {tol}"
        );

        // Degree-4 curve on [0.0, 2.0] with a C^1 multiplicity-3 clustered knot at t = 1.0
        // (order 5, 11 knots => 8 control points).
        let pts4 = [
            [0.0, 0.0, 0.0],
            [1.0, 3.0, -1.0],
            [2.1, -2.0, 1.5],
            [3.4, 1.2, 0.2],
            [4.5, 3.5, -0.8],
            [5.8, -1.5, 1.1],
            [6.9, 2.2, -0.3],
            [8.0, 0.5, 0.0],
        ];
        let knots4 = [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 2.0];
        let cvs4 = pack3(&pts4);
        let res4 = lower_degree_approx(5, &knots4, &cvs4, false, 2, tol, 0)
            .expect("C^1 clustered degree 4 -> 2 must succeed");
        assert_simple_interior_knots(&res4.knots, 2);
        assert!(res4.max_deviation <= tol);
        assert!(dist3(pts4[0], res4.cvs[0]) < 1e-12);
        assert!(dist3(pts4[7], res4.cvs[res4.cvs.len() - 1]) < 1e-12);

        let orig4_ref = CurveRef {
            knots: &knots4,
            cvs_4d: &cvs4,
            degree: 4,
            rational: false,
        };
        let dev4_10k =
            sample_max_deviation_independent(&orig4_ref, &res4.knots, &res4.cvs, 2, 10_000);
        assert!(
            dev4_10k < tol,
            "C^1 clustered deg 4->2 10k independent deviation {dev4_10k} >= {tol}"
        );
    }

    #[test]
    fn rational_quarter_circle_lowered_to_degree_1_meets_tolerance() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let cvs = [
            1.0, 0.0, 0.0, 1.0, // P0
            w, w, 0.0, w, // P1 * w
            0.0, 1.0, 0.0, 1.0, // P2
        ];
        let knots = [0.0, 0.0, 1.0, 1.0];
        let tol = 1e-3;
        let res = lower_degree_approx(3, &knots, &cvs, true, 1, tol, 0)
            .expect("rational arc -> degree 1 must succeed");
        assert_simple_interior_knots(&res.knots, 1);
        assert!(res.max_deviation <= tol);

        assert!(dist3([1.0, 0.0, 0.0], res.cvs[0]) < 1e-12);
        assert!(dist3([0.0, 1.0, 0.0], res.cvs[res.cvs.len() - 1]) < 1e-12);

        let orig_ref = CurveRef {
            knots: &knots,
            cvs_4d: &cvs,
            degree: 2,
            rational: true,
        };
        let dev_10k = sample_max_deviation_independent(&orig_ref, &res.knots, &res.cvs, 1, 10_000);
        assert!(dev_10k < tol, "rational arc 10k dev {dev_10k} >= {tol}");

        // Closed-form exact circle oracle: every point on the fit must stay within `tol` of unit radius.
        let fit_cvs_4d = pack3(&res.cvs);
        let fit_ref = CurveRef {
            knots: &res.knots,
            cvs_4d: &fit_cvs_4d,
            degree: 1,
            rational: false,
        };
        for i in 0..=10_000 {
            let t = (i as f64) / 10_000.0;
            let p = eval_clamped_bspline_independent(&fit_ref, t);
            let radial_err = ((p[0] * p[0] + p[1] * p[1]).sqrt() - 1.0).abs();
            assert!(
                radial_err <= tol,
                "radial err {radial_err} > {tol} at t={t}"
            );
            assert!(p[2].abs() < 1e-12);
        }
    }

    #[test]
    fn rational_weighted_clustered_deg4_lowered_to_2_meets_tolerance_on_10000_samples() {
        // Genuine 3D weighted rational degree-4 curve with clustered interior knot (0.4, 0.4).
        let weighted_pts: [([f64; 3], f64); 7] = [
            ([0.0, 0.0, 0.0], 1.0),
            ([1.2, 4.0, -1.0], 2.5),
            ([2.8, -3.0, 2.2], 0.5),
            ([4.5, 5.2, 1.5], 3.0),
            ([6.1, -2.5, -1.8], 0.75),
            ([8.0, 3.0, 1.2], 1.5),
            ([9.5, 0.5, 0.0], 1.0),
        ];
        let mut cvs = Vec::with_capacity(weighted_pts.len() * 4);
        for (p, w) in weighted_pts {
            cvs.extend_from_slice(&[p[0] * w, p[1] * w, p[2] * w, w]);
        }
        let knots = [0.0, 0.0, 0.0, 0.0, 0.4, 0.4, 1.0, 1.0, 1.0, 1.0];
        let tol = 1e-3;

        let res = lower_degree_approx(5, &knots, &cvs, true, 2, tol, 0)
            .expect("rational clustered degree 4 -> 2 must succeed");
        assert_simple_interior_knots(&res.knots, 2);
        assert!(res.max_deviation <= tol);
        assert!(dist3(weighted_pts[0].0, res.cvs[0]) < 1e-12);
        assert!(dist3(weighted_pts[6].0, res.cvs[res.cvs.len() - 1]) < 1e-12);

        let orig_ref = CurveRef {
            knots: &knots,
            cvs_4d: &cvs,
            degree: 4,
            rational: true,
        };
        let dev_10k = sample_max_deviation_independent(&orig_ref, &res.knots, &res.cvs, 2, 10_000);
        assert!(
            dev_10k < tol,
            "rational clustered deg 4->2 10k dev {dev_10k} >= {tol}"
        );
    }

    #[test]
    fn closed_degree_5_curve_preserves_closure() {
        let pts = [
            [0.0, 0.0, 0.0],
            [2.0, 4.0, 1.0],
            [5.0, 3.0, -2.0],
            [4.0, -3.0, 2.0],
            [-1.0, -2.0, -1.0],
            [0.0, 0.0, 0.0],
        ];
        let knots = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0];
        let cvs = pack3(&pts);
        let tol = 1e-3;
        let res = lower_degree_approx(6, &knots, &cvs, false, 3, tol, 0)
            .expect("closed degree 5 -> 3 must succeed");
        assert_simple_interior_knots(&res.knots, 3);
        let first = res.cvs[0];
        let last = res.cvs[res.cvs.len() - 1];
        assert!(dist3(first, last) < 1e-12, "closure must be preserved");
        assert!(res.max_deviation <= tol);
        let orig_ref = CurveRef {
            knots: &knots,
            cvs_4d: &cvs,
            degree: 5,
            rational: false,
        };
        let dev_10k = sample_max_deviation_independent(&orig_ref, &res.knots, &res.cvs, 3, 10_000);
        assert!(dev_10k < tol, "closed deg 5->3 10k dev {dev_10k} >= {tol}");
    }

    #[test]
    fn ffi_handles_maybe_uninit_short_then_ok_and_rejects_bad_inputs() {
        assert_eq!(narwhal_pure_core_curve_degree_approx_abi(), 1);
        let pts = [
            [0.0, 0.0, 0.0],
            [1.0, 5.0, -2.0],
            [3.0, -4.0, 4.0],
            [6.0, 6.0, -3.0],
            [8.0, -3.0, 2.5],
            [10.0, 1.0, 0.5],
        ];
        let knots = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0];
        let cvs = pack3(&pts);

        // Pass 1: query size with uninitialized small buffers (ERR_SHORT).
        let mut small_cvs: [MaybeUninit<f64>; 3] = [MaybeUninit::uninit(); 3];
        let mut small_knots: [MaybeUninit<f64>; 2] = [MaybeUninit::uninit(); 2];
        let mut out_cv_count = MaybeUninit::<usize>::uninit();
        let mut out_knot_count = MaybeUninit::<usize>::uninit();
        let mut out_max_dev = MaybeUninit::<f64>::uninit();

        let rc = unsafe {
            narwhal_pure_core_lower_degree_approx_v1(
                6,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                pts.len(),
                0,
                3,
                1e-3,
                0,
                small_cvs.as_mut_ptr().cast::<f64>(),
                small_cvs.len(),
                small_knots.as_mut_ptr().cast::<f64>(),
                small_knots.len(),
                out_cv_count.as_mut_ptr(),
                out_knot_count.as_mut_ptr(),
                out_max_dev.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SHORT);
        let needed_cvs = unsafe { out_cv_count.assume_init() };
        let needed_knots = unsafe { out_knot_count.assume_init() };
        let dev_query = unsafe { out_max_dev.assume_init() };
        assert!(needed_cvs >= 4);
        assert_eq!(needed_knots, needed_cvs + 3 - 1);
        assert!(dev_query <= 1e-3);

        // Pass 2: allocate uninitialized buffers of exact size and succeed (ERR_OK).
        let mut buf_cvs: Vec<MaybeUninit<f64>> = vec![MaybeUninit::uninit(); needed_cvs * 3];
        let mut buf_knots: Vec<MaybeUninit<f64>> = vec![MaybeUninit::uninit(); needed_knots];
        let rc2 = unsafe {
            narwhal_pure_core_lower_degree_approx_v1(
                6,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                pts.len(),
                0,
                3,
                1e-3,
                0,
                buf_cvs.as_mut_ptr().cast::<f64>(),
                buf_cvs.len(),
                buf_knots.as_mut_ptr().cast::<f64>(),
                buf_knots.len(),
                out_cv_count.as_mut_ptr(),
                out_knot_count.as_mut_ptr(),
                out_max_dev.as_mut_ptr(),
            )
        };
        assert_eq!(rc2, ERR_OK);
        let written_cvs: Vec<f64> = buf_cvs.iter().map(|v| unsafe { v.assume_init() }).collect();
        let written_knots: Vec<f64> = buf_knots
            .iter()
            .map(|v| unsafe { v.assume_init() })
            .collect();
        assert_simple_interior_knots(&written_knots, 3);
        assert!((written_cvs[0] - pts[0][0]).abs() < 1e-12);
        assert!((written_cvs[needed_cvs * 3 - 3] - pts[5][0]).abs() < 1e-12);

        // Reject null scalar/array pointers (ERR_NULL).
        let rc_null = unsafe {
            narwhal_pure_core_lower_degree_approx_v1(
                6,
                ptr::null(),
                knots.len(),
                cvs.as_ptr(),
                pts.len(),
                0,
                3,
                1e-3,
                0,
                buf_cvs.as_mut_ptr().cast::<f64>(),
                buf_cvs.len(),
                buf_knots.as_mut_ptr().cast::<f64>(),
                buf_knots.len(),
                out_cv_count.as_mut_ptr(),
                out_knot_count.as_mut_ptr(),
                out_max_dev.as_mut_ptr(),
            )
        };
        assert_eq!(rc_null, ERR_NULL);

        // Reject overlapping outputs.
        let rc_overlap = unsafe {
            narwhal_pure_core_lower_degree_approx_v1(
                6,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                pts.len(),
                0,
                3,
                1e-3,
                0,
                buf_cvs.as_mut_ptr().cast::<f64>(),
                buf_cvs.len(),
                buf_cvs.as_mut_ptr().cast::<f64>(),
                needed_knots,
                out_cv_count.as_mut_ptr(),
                out_knot_count.as_mut_ptr(),
                out_max_dev.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overlap, ERR_NULL);

        // Reject output overlapping input (aliasing knots buffer as out_knots).
        let mut aliased_knots = knots.to_vec();
        let rc_io_overlap = unsafe {
            narwhal_pure_core_lower_degree_approx_v1(
                6,
                aliased_knots.as_ptr(),
                aliased_knots.len(),
                cvs.as_ptr(),
                pts.len(),
                0,
                3,
                1e-3,
                0,
                buf_cvs.as_mut_ptr().cast::<f64>(),
                buf_cvs.len(),
                aliased_knots.as_mut_ptr(),
                aliased_knots.len(),
                out_cv_count.as_mut_ptr(),
                out_knot_count.as_mut_ptr(),
                out_max_dev.as_mut_ptr(),
            )
        };
        assert_eq!(rc_io_overlap, ERR_NULL);

        // Reject invalid target_degree >= orig_degree and invalid rational flag.
        let rc_bad_deg = unsafe {
            narwhal_pure_core_lower_degree_approx_v1(
                6,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                pts.len(),
                0,
                5,
                1e-3,
                0,
                buf_cvs.as_mut_ptr().cast::<f64>(),
                buf_cvs.len(),
                buf_knots.as_mut_ptr().cast::<f64>(),
                buf_knots.len(),
                out_cv_count.as_mut_ptr(),
                out_knot_count.as_mut_ptr(),
                out_max_dev.as_mut_ptr(),
            )
        };
        assert_eq!(rc_bad_deg, ERR_INPUT);

        let rc_bad_rat = unsafe {
            narwhal_pure_core_lower_degree_approx_v1(
                6,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                pts.len(),
                2,
                3,
                1e-3,
                0,
                buf_cvs.as_mut_ptr().cast::<f64>(),
                buf_cvs.len(),
                buf_knots.as_mut_ptr().cast::<f64>(),
                buf_knots.len(),
                out_cv_count.as_mut_ptr(),
                out_knot_count.as_mut_ptr(),
                out_max_dev.as_mut_ptr(),
            )
        };
        assert_eq!(rc_bad_rat, ERR_INPUT);

        // Reject non-finite / non-positive tolerance (ERR_INPUT).
        for bad_tol in [f64::NAN, f64::INFINITY, 0.0, -1e-3] {
            let rc_tol_bad = unsafe {
                narwhal_pure_core_lower_degree_approx_v1(
                    6,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    pts.len(),
                    0,
                    3,
                    bad_tol,
                    0,
                    buf_cvs.as_mut_ptr().cast::<f64>(),
                    buf_cvs.len(),
                    buf_knots.as_mut_ptr().cast::<f64>(),
                    buf_knots.len(),
                    out_cv_count.as_mut_ptr(),
                    out_knot_count.as_mut_ptr(),
                    out_max_dev.as_mut_ptr(),
                )
            };
            assert_eq!(rc_tol_bad, ERR_INPUT);
        }

        // Reject non-finite knots and non-finite CVs (ERR_INPUT).
        let mut nan_knots = knots;
        nan_knots[5] = f64::NAN;
        let rc_nan_knot = unsafe {
            narwhal_pure_core_lower_degree_approx_v1(
                6,
                nan_knots.as_ptr(),
                nan_knots.len(),
                cvs.as_ptr(),
                pts.len(),
                0,
                3,
                1e-3,
                0,
                buf_cvs.as_mut_ptr().cast::<f64>(),
                buf_cvs.len(),
                buf_knots.as_mut_ptr().cast::<f64>(),
                buf_knots.len(),
                out_cv_count.as_mut_ptr(),
                out_knot_count.as_mut_ptr(),
                out_max_dev.as_mut_ptr(),
            )
        };
        assert_eq!(rc_nan_knot, ERR_INPUT);

        let mut inf_cvs = cvs.clone();
        inf_cvs[4] = f64::INFINITY;
        let rc_inf_cv = unsafe {
            narwhal_pure_core_lower_degree_approx_v1(
                6,
                knots.as_ptr(),
                knots.len(),
                inf_cvs.as_ptr(),
                pts.len(),
                0,
                3,
                1e-3,
                0,
                buf_cvs.as_mut_ptr().cast::<f64>(),
                buf_cvs.len(),
                buf_knots.as_mut_ptr().cast::<f64>(),
                buf_knots.len(),
                out_cv_count.as_mut_ptr(),
                out_knot_count.as_mut_ptr(),
                out_max_dev.as_mut_ptr(),
            )
        };
        assert_eq!(rc_inf_cv, ERR_INPUT);

        // Reject impossible tolerance (ERR_TOLERANCE).
        let rc_tol = unsafe {
            narwhal_pure_core_lower_degree_approx_v1(
                6,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                pts.len(),
                0,
                3,
                1e-12,
                2,
                buf_cvs.as_mut_ptr().cast::<f64>(),
                buf_cvs.len(),
                buf_knots.as_mut_ptr().cast::<f64>(),
                buf_knots.len(),
                out_cv_count.as_mut_ptr(),
                out_knot_count.as_mut_ptr(),
                out_max_dev.as_mut_ptr(),
            )
        };
        assert_eq!(rc_tol, ERR_TOLERANCE);
    }
}

/// Exact degree elevation of an openNURBS NURBS curve (`ON_NurbsCurve::IncreaseDegree`):
/// the curve is made piecewise Bezier (each interior knot inserted to full multiplicity)
/// and every span is elevated in homogeneous coordinates, so the geometry and its
/// parameterization are unchanged and the interior knots end at multiplicity
/// `new_degree`. `cvs` are homogeneous `[x*w, y*w, z*w, w]`; knots are openNURBS'
/// (`cv_count + order - 2`). Returns `(knots, cvs)` at order `new_degree + 1`, or `None`
/// for an invalid curve, a target below the current degree, or unclamped (periodic) ends.
pub fn increase_degree(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    new_degree: usize,
) -> Option<(Vec<f64>, Vec<f64>)> {
    let p = order.checked_sub(1)?;
    if p < 1 || new_degree < p || new_degree > MAX_ORDER - 1 || !cvs.len().is_multiple_of(4) {
        return None;
    }
    let n = cvs.len() / 4;
    if n < order || knots.len() != n + order - 2 {
        return None;
    }
    // Clamped ends: the first and last p knots are equal.
    if knots[..p].iter().any(|k| *k != knots[0])
        || knots[knots.len() - p..]
            .iter()
            .any(|k| *k != knots[knots.len() - 1])
    {
        return None;
    }
    // Full knot vector (one extra end knot each side).
    let mut u: Vec<f64> = Vec::with_capacity(knots.len() + 2);
    u.push(knots[0]);
    u.extend_from_slice(knots);
    u.push(knots[knots.len() - 1]);
    let mut pts: Vec<[f64; 4]> = cvs
        .chunks_exact(4)
        .map(|c| [c[0], c[1], c[2], c[3]])
        .collect();
    // Insert every interior knot up to multiplicity p (Boehm).
    let (lo, hi) = (u[0], u[u.len() - 1]);
    let mut values: Vec<f64> = u.iter().copied().filter(|k| *k > lo && *k < hi).collect();
    values.dedup();
    for v in values {
        loop {
            let s = u.iter().filter(|k| **k == v).count();
            if s >= p {
                break;
            }
            let k = u.iter().rposition(|x| *x <= v)?;
            let mut q = pts.clone();
            q.insert(k - s, [0.0; 4]);
            for i in (k + 1 - p)..=(k - s) {
                let a = (v - u[i]) / (u[i + p] - u[i]);
                q[i] = std::array::from_fn(|c| a * pts[i][c] + (1.0 - a) * pts[i - 1][c]);
            }
            let len = q.len();
            q[(k - s + 1)..].copy_from_slice(&pts[(k - s)..(len - 1)]);
            pts = q;
            u.insert(k + 1, v);
        }
    }
    if !(pts.len() - 1).is_multiple_of(p) {
        return None;
    }
    let segments = (pts.len() - 1) / p;
    let mut out: Vec<[f64; 4]> = Vec::with_capacity(segments * new_degree + 1);
    for s in 0..segments {
        let mut b: Vec<[f64; 4]> = pts[s * p..=s * p + p].to_vec();
        while b.len() - 1 < new_degree {
            let d = b.len() - 1; // current degree
            let mut e = Vec::with_capacity(d + 2);
            e.push(b[0]);
            for i in 1..=d {
                let a = i as f64 / (d + 1) as f64;
                e.push(std::array::from_fn(|c| {
                    a * b[i - 1][c] + (1.0 - a) * b[i][c]
                }));
            }
            e.push(b[d]);
            b = e;
        }
        out.extend_from_slice(if s == 0 { &b[..] } else { &b[1..] });
    }
    let mut distinct: Vec<f64> = u.clone();
    distinct.dedup();
    let mut k = Vec::with_capacity(out.len() + new_degree - 1);
    for v in distinct {
        k.extend(std::iter::repeat_n(v, new_degree));
    }
    if k.len() != out.len() + new_degree - 1 {
        return None;
    }
    Some((k, out.into_iter().flatten().collect()))
}

#[cfg(test)]
mod increase_degree_tests {
    use super::*;

    /// de Boor evaluation in homogeneous coordinates, projected.
    fn eval(order: usize, knots: &[f64], cvs: &[f64], t: f64) -> [f64; 3] {
        let p = order - 1;
        let mut u = vec![knots[0]];
        u.extend_from_slice(knots);
        u.push(knots[knots.len() - 1]);
        let n = cvs.len() / 4;
        let k = (p..n).rev().find(|&k| u[k] <= t).unwrap_or(p);
        let mut d: Vec<[f64; 4]> = (0..=p)
            .map(|j| {
                let c = &cvs[(j + k - p) * 4..][..4];
                [c[0], c[1], c[2], c[3]]
            })
            .collect();
        for r in 1..=p {
            for j in (r..=p).rev() {
                let i = j + k - p;
                let a = (t - u[i]) / (u[i + p + 1 - r] - u[i]);
                d[j] = std::array::from_fn(|c| (1.0 - a) * d[j - 1][c] + a * d[j][c]);
            }
        }
        [d[p][0] / d[p][3], d[p][1] / d[p][3], d[p][2] / d[p][3]]
    }

    /// A rational quadratic circle quarter-split curve and a cubic with interior knots keep
    /// every point when raised, and the interior knots end at full multiplicity.
    #[test]
    fn raising_keeps_the_curve() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        // Half circle, degree 2, rational, two spans.
        let knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0];
        let cvs = [
            1.0, 0.0, 0.0, 1.0, w, w, 0.0, w, 0.0, 1.0, 0.0, 1.0, -w, w, 0.0, w, -1.0, 0.0, 0.0,
            1.0,
        ];
        let cubic_k = [0.0, 0.0, 0.0, 0.5, 1.5, 3.0, 3.0, 3.0];
        let cubic_c = [
            0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 1.0, 2.0, -1.0, 1.0, 1.0, 3.0, 3.0, 0.0, 1.0, 4.0,
            0.0, 2.0, 1.0, 5.0, 1.0, 0.0, 1.0,
        ];
        for (order, k, c, to, dom) in [
            (3, &knots[..], &cvs[..], 5, 2.0),
            (4, &cubic_k[..], &cubic_c[..], 5, 3.0),
        ] {
            let (nk, nc) = increase_degree(order, k, c, to).unwrap();
            assert_eq!(nk.len(), nc.len() / 4 + to - 1);
            for i in 0..=50 {
                let t = dom * i as f64 / 50.0;
                let (a, b) = (eval(order, k, c, t), eval(to + 1, &nk, &nc, t));
                for j in 0..3 {
                    assert!((a[j] - b[j]).abs() < 1e-12, "t={t} {a:?} {b:?}");
                }
            }
        }
        assert!(increase_degree(4, &cubic_k, &cubic_c, 2).is_none());
    }
}
