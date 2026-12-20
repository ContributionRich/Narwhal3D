//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Multi-span NURBS curve rebuilt as one single-span Bezier-form curve of the same
//! degree, within a stated tolerance (`ConvertToSingleSpans`, #1287).
//!
//! A NURBS curve with interior knots is a chain of Bezier spans joined with some
//! continuity. Representing that whole chain as ONE Bezier of the same degree is in
//! general an approximation, so this module fits the single span and measures what
//! the fit costs:
//!
//! * The source curve is evaluated exactly (de Boor on its homogeneous control
//!   points), never from display samples.
//! * A clamped Bezier of the SAME degree is least-squares fitted to samples spread
//!   over every span, with both end control points pinned to the source's exact
//!   ends. A non-rational source stays non-rational (weights exactly 1); a rational
//!   source is fitted in homogeneous space and keeps weights, refused if any
//!   solved weight is not finite and positive.
//! * The reported deviation is the maximum Euclidean distance
//!   `||C_source(u(t)) - C_fit(t)||` at the same normalized parameter, over a dense
//!   verification pass (at least [`MIN_VERIFY_SAMPLES`] samples) with a
//!   golden-section refinement around the worst sample.
//! * If the deviation exceeds the caller's tolerance the conversion is refused by
//!   [`SingleSpanError::ToleranceNotMet`], carrying the best deviation; nothing is
//!   approximated silently.
//! * A curve that already has one span is returned unchanged and flagged
//!   ([`SingleSpanCurve::unchanged`]); no fitting runs.
//!
//! OURS: the fitting method (weighted least squares on the Bernstein basis with
//! pinned ends), the sample counts, and the deviation definition (same parameter,
//! not closest point). The output is always exact NURBS data in openNURBS form:
//! `degree` copies of the start knot then `degree` copies of the end knot.

/// Highest accepted degree (openNURBS order 32), matching `curve_input::MAX_DEGREE`.
pub const MAX_DEGREE: usize = 31;

/// Fewest parameters the verification pass samples (the acceptance requirement).
pub const MIN_VERIFY_SAMPLES: usize = 100;

/// Most parameters the verification pass samples.
pub const MAX_VERIFY_SAMPLES: usize = 8192;

/// Most samples the least-squares fit uses.
pub const MAX_FIT_SAMPLES: usize = 4096;

/// Golden-section iterations around the worst verification sample.
const GOLDEN_STEPS: usize = 24;

/// Golden ratio conjugate `(sqrt(5) - 1) / 2`.
const PHI_INV: f64 = 0.618_033_988_749_894_9;

/// One converted curve: exact NURBS data plus what the conversion measured.
#[derive(Clone, Debug, PartialEq)]
pub struct SingleSpanCurve {
    /// The source degree, unchanged.
    pub degree: usize,
    /// True when any output weight differs from 1.
    pub rational: bool,
    /// openNURBS knots: `degree` copies of the start then `degree` of the end.
    pub knots: Vec<f64>,
    /// Homogeneous `x*w, y*w, z*w, w`, four doubles per control point.
    pub cvs: Vec<f64>,
    /// Number of positive-length spans in the source.
    pub span_count: usize,
    /// Maximum Euclidean deviation at the same parameter (0 when unchanged).
    pub max_deviation: f64,
    /// The source already had one span: `knots`/`cvs` are the source's own.
    pub unchanged: bool,
}

impl SingleSpanCurve {
    /// Control point count (degree + 1 for a converted Bezier).
    pub fn control_point_count(&self) -> usize {
        self.cvs.len() / 4
    }

    /// True when the output is in Bezier form: one span, clamped ends.
    pub fn is_single_span(&self) -> bool {
        let p = self.degree;
        self.cvs.len() / 4 == p + 1
            && self.knots.len() == 2 * p
            && self.knots[..p].iter().all(|&k| k == self.knots[0])
            && self.knots[p..].iter().all(|&k| k == self.knots[p])
    }
}

/// Why a conversion was refused.
#[derive(Clone, Debug, PartialEq)]
pub enum SingleSpanError {
    /// Degree, knots, control points, weights or tolerance are not valid.
    InvalidInput,
    /// The least-squares system is singular or produced an invalid weight.
    SolveFailed,
    /// The best single-span fit deviates more than the requested tolerance.
    ToleranceNotMet { best_deviation: f64 },
}

/// A validated curve view over the caller's openNURBS arrays.
struct Curve<'a> {
    degree: usize,
    order: usize,
    knots: &'a [f64],
    cvs: &'a [f64],
    count: usize,
}

impl<'a> Curve<'a> {
    /// Validates degree, array lengths, monotone finite knots, a positive domain and
    /// finite control points with positive weights.
    fn new(degree: usize, knots: &'a [f64], cvs: &'a [f64]) -> Option<Self> {
        if !(1..=MAX_DEGREE).contains(&degree) || !cvs.len().is_multiple_of(4) {
            return None;
        }
        let order = degree + 1;
        let count = cvs.len() / 4;
        if count < order || knots.len() != count + order - 2 {
            return None;
        }
        if knots.iter().any(|k| !k.is_finite())
            || knots.windows(2).any(|w| w[1] < w[0])
            || cvs.iter().any(|v| !v.is_finite())
            || cvs.chunks_exact(4).any(|cv| cv[3] <= 0.0)
        {
            return None;
        }
        let curve = Self {
            degree,
            order,
            knots,
            cvs,
            count,
        };
        let (t0, t1) = curve.domain();
        (t1 > t0).then_some(curve)
    }

    fn domain(&self) -> (f64, f64) {
        (self.knots[self.order - 2], self.knots[self.count - 1])
    }

    /// Number of positive-length knot spans in the domain.
    fn span_count(&self) -> usize {
        (0..=self.count - self.order)
            .filter(|&s| self.knots[s + self.order - 1] > self.knots[s + self.order - 2])
            .count()
    }

    /// True when every weight is exactly 1 (a polynomial curve).
    fn is_polynomial(&self) -> bool {
        self.cvs.chunks_exact(4).all(|cv| cv[3] == 1.0)
    }

    /// Span index of `u` (`ON_NurbsSpanIndex` without a side or hint).
    fn span_index(&self, u: f64) -> usize {
        let last = self.count - self.order;
        if u >= self.knots[self.count - 1] {
            return last;
        }
        // Largest span whose start knot is <= u.
        let mut lo = 0;
        let mut hi = last;
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if self.knots[mid + self.order - 2] <= u {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo
    }

    /// De Boor evaluation in homogeneous space: `x*w, y*w, z*w, w`.
    fn homogeneous(&self, u: f64) -> [f64; 4] {
        let p = self.degree;
        let s = self.span_index(u);
        // The full openNURBS knot vector omits its first and last knot; `kn` reads it
        // with the textbook indices.
        let kn = |i: usize| -> f64 {
            if i == 0 {
                self.knots[0]
            } else {
                self.knots
                    .get(i - 1)
                    .copied()
                    .unwrap_or(self.knots[self.knots.len() - 1])
            }
        };
        let mut d = [[0.0f64; 4]; MAX_DEGREE + 1];
        for (j, dj) in d.iter_mut().enumerate().take(p + 1) {
            let cv = &self.cvs[(s + j) * 4..(s + j) * 4 + 4];
            *dj = [cv[0], cv[1], cv[2], cv[3]];
        }
        for r in 1..=p {
            for j in (r..=p).rev() {
                let i = s + j;
                let den = kn(i + p + 1 - r) - kn(i);
                let alpha = if den == 0.0 { 0.0 } else { (u - kn(i)) / den };
                let prev = d[j - 1];
                for (v, pv) in d[j].iter_mut().zip(prev) {
                    *v = (1.0 - alpha) * pv + alpha * *v;
                }
            }
        }
        d[p]
    }

    /// Euclidean point at `u` (the same dehomogenization as `nearest::Nurbs::point`).
    fn point(&self, u: f64) -> [f64; 3] {
        let h = self.homogeneous(u);
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }
}

/// Euclidean distance between two 3D points.
fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// All degree-`p` Bernstein basis values at `t`, by the degree recurrence.
fn bernstein(p: usize, t: f64, b: &mut [f64]) {
    b[..=p].fill(0.0);
    b[0] = 1.0;
    for n in 1..=p {
        b[n] = t * b[n - 1];
        for j in (1..n).rev() {
            b[j] = (1.0 - t) * b[j] + t * b[j - 1];
        }
        b[0] *= 1.0 - t;
    }
}

/// In-place Cholesky factorisation of a symmetric positive-definite matrix
/// (`a` becomes the lower factor). `None` when it is not numerically positive.
fn cholesky(a: &mut [Vec<f64>]) -> Option<()> {
    let n = a.len();
    let scale = (0..n)
        .map(|i| a[i][i].abs())
        .fold(0.0f64, f64::max)
        .max(1.0);
    for i in 0..n {
        for j in 0..=i {
            let s = a[i][j]
                - a[i][..j]
                    .iter()
                    .zip(&a[j][..j])
                    .map(|(x, y)| x * y)
                    .sum::<f64>();
            if i == j {
                if !s.is_finite() || s <= 1e-14 * scale {
                    return None;
                }
                a[i][i] = s.sqrt();
            } else {
                a[i][j] = s / a[j][j];
            }
        }
    }
    Some(())
}

/// Solves `L L^T X = B` given the lower factor `l`; each row of `b` is one
/// right-hand side, using the first `dim` columns, in place.
fn cholesky_solve_multi(l: &[Vec<f64>], b: &mut [[f64; 4]], dim: usize) {
    let n = l.len();
    for i in 0..n {
        for k in 0..i {
            let f = l[i][k];
            let (solved, rest) = b.split_at_mut(i);
            for (v, sv) in rest[0][..dim].iter_mut().zip(&solved[k][..dim]) {
                *v -= f * sv;
            }
        }
        let d = l[i][i];
        for v in &mut b[i][..dim] {
            *v /= d;
        }
    }
    for i in (0..n).rev() {
        for (k, row_k) in l.iter().enumerate().skip(i + 1) {
            let f = row_k[i];
            let (row, later) = b.split_at_mut(k);
            for (v, nv) in row[i][..dim].iter_mut().zip(&later[0][..dim]) {
                *v -= f * nv;
            }
        }
        let d = l[i][i];
        for v in &mut b[i][..dim] {
            *v /= d;
        }
    }
}

/// Parameters sampled for the least-squares fit: uniform over `[0, 1]`, at least
/// enough for every span, capped at [`MAX_FIT_SAMPLES`].
fn fit_sample_count(degree: usize, span_count: usize) -> usize {
    let per_span = (2 * (degree + 1)).clamp(4, 32);
    (span_count * per_span)
        .saturating_add(1)
        .clamp(degree + 2, MAX_FIT_SAMPLES)
}

/// Approximates one single-span Bezier from the source curve.
///
/// This is an approximation, not an exact conversion: a multi-span NURBS chain
/// generally has no same-degree single-Bezier representation of the same shape.
/// The interior control points are least-squares fitted, with both end points
/// pinned to the source's exact ends.
///
/// There is no analytic error bound. The deviation is bounded by measurement in
/// [`deviation`]: the maximum same-parameter Euclidean distance over a dense
/// pass (at least [`MIN_VERIFY_SAMPLES`] samples) refined by golden section
/// around the worst sample. That measured maximum is returned in
/// [`SingleSpanCurve::max_deviation`], and the caller refuses the result when it
/// exceeds the requested tolerance ([`SingleSpanError::ToleranceNotMet`]).
fn approx_fit(
    curve: &Curve<'_>,
    verify_samples: usize,
) -> Result<SingleSpanCurve, SingleSpanError> {
    let p = curve.degree;
    let (t0, t1) = curve.domain();
    let span_count = curve.span_count();
    let polynomial = curve.is_polynomial();
    let dim = if polynomial { 3 } else { 4 };

    // Source values at a normalized parameter t in [0, 1].
    let source = |t: f64| curve.homogeneous(t0 + t * (t1 - t0));
    let end0 = source(0.0);
    let end1 = source(1.0);

    let samples = fit_sample_count(p, span_count);
    let mut basis = vec![0.0; p + 1];
    let mut a = vec![vec![0.0; p - 1]; p - 1];
    let mut rhs = vec![[0.0f64; 4]; p - 1];
    for i in 0..=samples {
        let t = i as f64 / samples as f64;
        let pt = source(t);
        bernstein(p, t, &mut basis);
        let mut rest = [0.0f64; 4];
        for (c, r) in rest.iter_mut().enumerate().take(dim) {
            *r = pt[c] - basis[0] * end0[c] - basis[p] * end1[c];
        }
        for k in 0..p.saturating_sub(1) {
            let bk = basis[k + 1];
            for (l, row) in a[k].iter_mut().enumerate().take(k + 1) {
                *row += bk * basis[l + 1];
            }
            for (c, r) in rhs[k].iter_mut().enumerate().take(dim) {
                *r += bk * rest[c];
            }
        }
    }
    let mut interior = rhs;
    if p >= 2 {
        cholesky(&mut a).ok_or(SingleSpanError::SolveFailed)?;
        cholesky_solve_multi(&a, &mut interior, dim);
    }

    let mut out_cvs = Vec::with_capacity((p + 1) * 4);
    let mut push = |h: [f64; 4]| {
        if polynomial {
            out_cvs.extend([h[0], h[1], h[2], 1.0]);
        } else {
            out_cvs.extend(h);
        }
    };
    push(end0);
    for q in &interior {
        let mut h = *q;
        if polynomial {
            h[3] = 1.0;
        }
        if !h.iter().all(|v| v.is_finite()) || h[3] <= 0.0 {
            return Err(SingleSpanError::SolveFailed);
        }
        push(h);
    }
    push(end1);

    let rational = out_cvs.chunks_exact(4).any(|cv| cv[3] != 1.0);
    let knots: Vec<f64> = std::iter::repeat_n(t0, p)
        .chain(std::iter::repeat_n(t1, p))
        .collect();
    let out = Curve::new(p, &knots, &out_cvs).ok_or(SingleSpanError::SolveFailed)?;
    let max_deviation = deviation(curve, &out, t0, t1, verify_samples);
    if !max_deviation.is_finite() {
        return Err(SingleSpanError::SolveFailed);
    }
    Ok(SingleSpanCurve {
        degree: p,
        rational,
        knots,
        cvs: out_cvs,
        span_count,
        max_deviation,
        unchanged: false,
    })
}

/// Maximum same-parameter Euclidean deviation over a dense pass, refined around
/// the worst sample.
fn deviation(source: &Curve<'_>, out: &Curve<'_>, t0: f64, t1: f64, verify_samples: usize) -> f64 {
    let n = verify_samples.clamp(MIN_VERIFY_SAMPLES, MAX_VERIFY_SAMPLES);
    let at = |t: f64| {
        let u = t0 + t * (t1 - t0);
        dist3(source.point(u), out.point(u))
    };
    let mut best = 0.0f64;
    let mut best_t = 0.0f64;
    for i in 0..=n {
        let t = i as f64 / n as f64;
        let d = at(t);
        if d > best {
            best = d;
            best_t = t;
        }
    }
    // Golden-section refinement inside the bracket around the worst sample.
    let mut lo = ((best_t * n as f64).floor() - 1.0).max(0.0) / n as f64;
    let mut hi = ((best_t * n as f64).ceil() + 1.0).min(n as f64) / n as f64;
    let mut x1 = hi - PHI_INV * (hi - lo);
    let mut x2 = lo + PHI_INV * (hi - lo);
    let mut f1 = at(x1);
    let mut f2 = at(x2);
    for _ in 0..GOLDEN_STEPS {
        if f1 > f2 {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - PHI_INV * (hi - lo);
            f1 = at(x1);
        } else {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + PHI_INV * (hi - lo);
            f2 = at(x2);
        }
    }
    best.max(f1).max(f2)
}

/// Rebuilds a multi-span NURBS curve as one single-span Bezier-form curve of the
/// same degree.
///
/// `cvs` holds homogeneous `x*w, y*w, z*w, w` per control point (openNURBS form).
/// `tolerance` is a positive model-unit distance the measured deviation must not
/// exceed; `verify_samples` is clamped to
/// [`MIN_VERIFY_SAMPLES`..=`MAX_VERIFY_SAMPLES`] (0 means the minimum).
///
/// A curve with one span is returned unchanged with [`SingleSpanCurve::unchanged`]
/// set. Otherwise the single span is fitted, the deviation measured, and the
/// result refused with [`SingleSpanError::ToleranceNotMet`] when it exceeds
/// `tolerance`.
pub fn convert_to_single_span(
    degree: usize,
    knots: &[f64],
    cvs: &[f64],
    tolerance: f64,
    verify_samples: usize,
) -> Result<SingleSpanCurve, SingleSpanError> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(SingleSpanError::InvalidInput);
    }
    let curve = Curve::new(degree, knots, cvs).ok_or(SingleSpanError::InvalidInput)?;
    let span_count = curve.span_count();
    if span_count == 1 {
        return Ok(SingleSpanCurve {
            degree,
            rational: !curve.is_polynomial(),
            knots: knots.to_vec(),
            cvs: cvs.to_vec(),
            span_count,
            max_deviation: 0.0,
            unchanged: true,
        });
    }
    let fitted = approx_fit(&curve, verify_samples)?;
    if fitted.max_deviation > tolerance {
        return Err(SingleSpanError::ToleranceNotMet {
            best_deviation: fitted.max_deviation,
        });
    }
    Ok(fitted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;

    fn w(p: [f64; 3]) -> [f64; 4] {
        [p[0], p[1], p[2], 1.0]
    }

    fn flat(points: &[[f64; 4]]) -> Vec<f64> {
        points.iter().flat_map(|p| *p).collect()
    }

    /// Boehm knot insertion once at `u` (openNURBS arrays in, out). The textbook
    /// algorithm runs on the full knot vector; openNURBS omits its first and last knot.
    fn insert_knot(degree: usize, knots: &[f64], cvs: &[f64], u: f64) -> (Vec<f64>, Vec<f64>) {
        let p = degree;
        let count = cvs.len() / 4;
        let mut full = Vec::with_capacity(knots.len() + 2);
        full.push(knots[0]);
        full.extend_from_slice(knots);
        full.push(knots[knots.len() - 1]);
        assert_eq!(full.len(), count + p + 1);
        let mut k = p;
        while k < count - 1 && full[k + 1] <= u {
            k += 1;
        }
        let cv = |i: usize| -> [f64; 4] {
            let s = &cvs[i * 4..i * 4 + 4];
            [s[0], s[1], s[2], s[3]]
        };
        let mut q = Vec::with_capacity(count + 1);
        for i in 0..=k - p {
            q.push(cv(i));
        }
        for i in k - p + 1..=k {
            let alpha = (u - full[i]) / (full[i + p] - full[i]);
            let (a, b) = (cv(i), cv(i - 1));
            let mut h = [0.0; 4];
            for c in 0..4 {
                h[c] = alpha * a[c] + (1.0 - alpha) * b[c];
            }
            q.push(h);
        }
        for i in k + 1..=count {
            q.push(cv(i - 1));
        }
        let mut new_full = full[..=k].to_vec();
        new_full.push(u);
        new_full.extend_from_slice(&full[k + 1..]);
        (new_full[1..new_full.len() - 1].to_vec(), flat(&q))
    }

    /// The cubic Bezier with the given control points, split into four spans at
    /// 0.25, 0.5 and 0.75 by knot insertion.
    fn split_cubic(bezier: [[f64; 3]; 4]) -> (Vec<f64>, Vec<f64>) {
        let mut knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let mut cvs = flat(&bezier.map(w));
        for u in [0.25, 0.5, 0.75] {
            (knots, cvs) = insert_knot(3, &knots, &cvs, u);
        }
        (knots, cvs)
    }

    #[test]
    fn four_span_cubic_becomes_one_span_with_degree_plus_one_cvs() {
        let bezier = [
            [0.0, 0.0, 0.0],
            [1.0, 3.0, 0.0],
            [3.0, 3.0, 0.0],
            [4.0, 0.0, 0.0],
        ];
        let (knots, cvs) = split_cubic(bezier);
        assert_eq!(cvs.len() / 4, 7, "four spans of a cubic");
        // The inserted curve is the same cubic: check against de Casteljau.
        let src = Curve::new(3, &knots, &cvs).unwrap();
        for i in 0..=10 {
            let t = i as f64 / 10.0;
            let mut q = bezier;
            for r in 1..4 {
                for j in 0..4 - r {
                    let (a, b) = (q[j], q[j + 1]);
                    for (v, (av, bv)) in q[j].iter_mut().zip(a.into_iter().zip(b)) {
                        *v = (1.0 - t) * av + t * bv;
                    }
                }
            }
            assert!(
                dist3(src.point(t), q[0]) < 1e-12,
                "insertion changed the curve at {t}: {:?} != {:?}",
                src.point(t),
                q[0]
            );
        }
        let out = convert_to_single_span(3, &knots, &cvs, 1e-9, 100).unwrap();
        assert_eq!(out.span_count, 4);
        assert!(!out.unchanged);
        assert_eq!(out.degree, 3);
        assert_eq!(out.control_point_count(), 4, "degree + 1 control points");
        assert_eq!(out.knots, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        assert!(out.is_single_span());
        assert!(out.max_deviation < 1e-12, "{}", out.max_deviation);
        // The original Bezier control points come back.
        let got: Vec<[f64; 3]> = out
            .cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        for (g, want) in got.iter().zip([
            [0.0, 0.0, 0.0],
            [1.0, 3.0, 0.0],
            [3.0, 3.0, 0.0],
            [4.0, 0.0, 0.0],
        ]) {
            assert!(dist3(*g, want) < 1e-12, "{g:?} != {want:?}");
        }
    }

    #[test]
    fn hundred_independent_samples_stay_within_the_reported_deviation() {
        // A genuinely wavy cubic chain: not one polynomial, so the fit has a cost.
        let knots = vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0];
        let cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([1.0, 4.0, 0.0]),
            w([2.0, -2.0, 0.0]),
            w([3.0, 5.0, 0.0]),
            w([4.0, -1.0, 0.0]),
            w([5.0, 3.0, 0.0]),
            w([6.0, 0.0, 0.0]),
        ]);
        let out = convert_to_single_span(3, &knots, &cvs, 10.0, 100).unwrap();
        assert!(out.max_deviation > 0.0);
        let source = Curve::new(3, &knots, &cvs).unwrap();
        let fit = Curve::new(3, &out.knots, &out.cvs).unwrap();
        let (t0, t1) = source.domain();
        // An independent grid (midpoints), not the one the module samples.
        for i in 0..100 {
            let t = (i as f64 + 0.5) / 100.0;
            let u = t0 + t * (t1 - t0);
            let d = dist3(source.point(u), fit.point(u));
            assert!(
                d <= out.max_deviation + 1e-12,
                "sample {i}: {d} > reported {}",
                out.max_deviation
            );
        }
    }

    #[test]
    fn one_span_curve_is_unchanged_and_reported_as_such() {
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([1.0, 2.0, 0.0]),
            w([2.0, 2.0, 0.0]),
            w([3.0, 0.0, 0.0]),
        ]);
        let out = convert_to_single_span(3, &knots, &cvs, 1e-6, 100).unwrap();
        assert!(out.unchanged);
        assert_eq!(out.span_count, 1);
        assert_eq!(out.knots, knots);
        assert_eq!(out.cvs, cvs);
        assert_eq!(out.max_deviation, 0.0);
    }

    #[test]
    fn tolerance_not_met_reports_the_best_deviation_and_converts_nothing() {
        let knots = vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0];
        let cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([1.0, 4.0, 0.0]),
            w([2.0, -2.0, 0.0]),
            w([3.0, 5.0, 0.0]),
            w([4.0, -1.0, 0.0]),
            w([5.0, 3.0, 0.0]),
            w([6.0, 0.0, 0.0]),
        ]);
        match convert_to_single_span(3, &knots, &cvs, 1e-12, 100) {
            Err(SingleSpanError::ToleranceNotMet { best_deviation }) => {
                assert!(best_deviation > 1e-12);
            }
            other => panic!("expected a tolerance refusal, got {other:?}"),
        }
    }

    #[test]
    fn rational_circle_spans_fit_one_rational_quadratic_with_exact_ends() {
        // Full circle: four quarter-arc spans, weight cos(pi/4) at the quadrant points,
        // the seam clamped (openNURBS omits the repeated end knots).
        let wq = std::f64::consts::FRAC_1_SQRT_2;
        let knots = vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0];
        let mut cvs = Vec::new();
        for k in 0..8 {
            let angle = std::f64::consts::FRAC_PI_4 * k as f64;
            let weight = if k % 2 == 0 { 1.0 } else { wq };
            cvs.extend([angle.dcos() * weight, angle.dsin() * weight, 0.0, weight]);
        }
        let out = convert_to_single_span(2, &knots, &cvs, 1.0, 100).unwrap();
        assert!(out.rational);
        assert_eq!(out.control_point_count(), 3);
        assert!(out.is_single_span());
        // The ends are the source's exact ends.
        let src = Curve::new(2, &knots, &cvs).unwrap();
        let fit = Curve::new(2, &out.knots, &out.cvs).unwrap();
        let (t0, t1) = src.domain();
        assert!(dist3(src.point(t0), fit.point(t0)) < 1e-12);
        assert!(dist3(src.point(t1), fit.point(t1)) < 1e-12);
        // A circle is not exactly one quadratic Bezier: there is a measured cost.
        assert!(out.max_deviation > 0.0);
    }

    #[test]
    fn cholesky_solves_a_known_system() {
        // L = [[2, 0], [1, 3]] from A = [[4, 2], [2, 10]]; L L^T x = [4, 5]
        // forward: y = [2, 1]; back: x = [5/6, 1/3].
        let mut a = vec![vec![4.0, 2.0], vec![2.0, 10.0]];
        cholesky(&mut a).unwrap();
        assert!((a[0][0] - 2.0).abs() < 1e-15);
        assert!((a[1][0] - 1.0).abs() < 1e-15);
        assert!((a[1][1] - 3.0).abs() < 1e-15);
        let mut b = [[4.0, 0.0, 0.0, 0.0], [5.0, 0.0, 0.0, 0.0]];
        cholesky_solve_multi(&a, &mut b, 1);
        assert!((b[0][0] - 5.0 / 6.0).abs() < 1e-15, "{b:?}");
        assert!((b[1][0] - 1.0 / 3.0).abs() < 1e-15, "{b:?}");
    }

    #[test]
    fn malformed_inputs_are_refused() {
        let good_knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let good_cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([1.0, 2.0, 0.0]),
            w([2.0, 2.0, 0.0]),
            w([3.0, 0.0, 0.0]),
        ]);
        // Degree 0.
        assert_eq!(
            convert_to_single_span(0, &good_knots, &good_cvs, 1e-6, 100),
            Err(SingleSpanError::InvalidInput)
        );
        // A non-positive tolerance.
        assert_eq!(
            convert_to_single_span(3, &good_knots, &good_cvs, 0.0, 100),
            Err(SingleSpanError::InvalidInput)
        );
        // Decreasing knots.
        let mut bad = good_knots;
        bad[3] = -1.0;
        assert_eq!(
            convert_to_single_span(3, &bad, &good_cvs, 1e-6, 100),
            Err(SingleSpanError::InvalidInput)
        );
        // A zero weight.
        let mut bad_cvs = good_cvs.clone();
        bad_cvs[3] = 0.0;
        assert_eq!(
            convert_to_single_span(3, &good_knots, &bad_cvs, 1e-6, 100),
            Err(SingleSpanError::InvalidInput)
        );
        // Short knot vector.
        assert_eq!(
            convert_to_single_span(3, &good_knots[..5], &good_cvs, 1e-6, 100),
            Err(SingleSpanError::InvalidInput)
        );
    }
}
