// SPDX-License-Identifier: GPL-3.0-or-later
//!
//! A closed non-periodic NURBS curve becomes a periodic curve of the same shape
//! (`MakePeriodic`, #1288).
//!
//! The output knot vector repeats the input's knot pattern over one period: the
//! distinct interior knots keep their multiplicities, and the seam knot (the
//! domain start, identified with the domain end) is simple -- openNURBS
//! validity (`ON_IsValidKnotVector`) requires it. The periodic spline space
//! over one period is therefore the space of splines with the input's
//! breakpoints and continuity, plus continuity across the seam up to
//! `degree - 1` on the homogeneous control points. A closed curve whose seam
//! has that continuity (every curve obtained by clamping a periodic one, for
//! instance) is reproduced exactly; one whose seam is only C0 is refused
//! (`NotExact`) rather than silently reshaped. The cyclic control points are then the
//! exact solution of that (banded, cyclic) spline space: collocation at
//! `degree + 1` points inside every span, solved through the normal equations
//! on the homogeneous control points. Rational curves stay rational; weights
//! are solved, never fitted. The result is verified by sampling: every sample
//! must agree with the input within `1e-9` of the curve's scale, or the
//! conversion is refused (`NotExact`) and nothing is produced.
//!
//! * An already-periodic curve is returned unchanged and flagged
//!   ([`PeriodicCurve::unchanged`]).
//! * An open curve is refused (`Open`); a degree-1 curve cannot be periodic in
//!   openNURBS (`DegreeTooLow`).
//! * The output is wrapped: its last `degree` control points repeat its first
//!   `degree`, and its knot vector is one period of the repeating pattern, so
//!   `ON_NurbsCurve::IsPeriodic` holds (periodic knots and wrapped control
//!   points).
//!
//! OURS: the repeating knot pattern (simple seam, interior multiplicities
//! kept) and the collocation solve: shape and parameterisation are the
//! input's exactly, restricted to the curves that have an exact periodic form.

use crate::nearest::{basis, Nurbs};
use crate::offset::{knots_are_periodic, points_are_coincident};

/// Highest accepted degree (openNURBS order 32), matching `curve_input::MAX_DEGREE`.
pub const MAX_DEGREE: usize = 31;

/// Most cyclic control points taken on (the dense normal-equation solve is cubic).
pub const MAX_CYCLIC_CVS: usize = 1024;

/// One converted curve: the exact periodic NURBS data of the input.
#[derive(Clone, Debug, PartialEq)]
pub struct PeriodicCurve {
    /// The source degree, unchanged.
    pub degree: usize,
    /// True when any output weight differs from 1.
    pub rational: bool,
    /// openNURBS knots (`cv_count + order - 2` values) of the wrapped curve.
    pub knots: Vec<f64>,
    /// Homogeneous `x*w, y*w, z*w, w`, four doubles per control point; the last
    /// `degree` points repeat the first `degree`.
    pub cvs: Vec<f64>,
    /// The source was already periodic: `knots`/`cvs` are the source's own.
    pub unchanged: bool,
}

/// Why a conversion was refused.
#[derive(Clone, Debug, PartialEq)]
pub enum MakePeriodicError {
    /// Degree, knots or control points are not valid NURBS data.
    InvalidInput,
    /// A degree-1 curve has no periodic form in openNURBS.
    DegreeTooLow,
    /// The curve's ends do not coincide: only closed curves can become periodic.
    Open,
    /// The collocation system has no unique solution.
    Singular,
    /// The solved curve does not reproduce the input within tolerance.
    NotExact,
    /// More cyclic control points than the exact solve takes on.
    TooManySpans,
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

    /// True when every weight is exactly 1 (a polynomial curve).
    fn is_polynomial(&self) -> bool {
        self.cvs.chunks_exact(4).all(|cv| cv[3] == 1.0)
    }

    /// The textbook knot vector: openNURBS omits the first and last knot.
    fn full_knots(&self) -> Vec<f64> {
        let mut full = Vec::with_capacity(self.count + self.order);
        full.push(self.knots[0]);
        full.extend_from_slice(self.knots);
        full.push(self.knots[self.knots.len() - 1]);
        full
    }

    fn cv(&self, i: usize) -> [f64; 4] {
        let s = &self.cvs[i * 4..i * 4 + 4];
        [s[0], s[1], s[2], s[3]]
    }

    /// `ON_NurbsCurve::IsPeriodic`: a periodic knot vector whose last `degree`
    /// control points repeat its first `degree`.
    fn is_periodic(&self) -> bool {
        if !knots_are_periodic(self.order, self.count, self.knots) {
            return false;
        }
        let p = self.degree;
        (0..p).all(|j| {
            let (a, b) = (self.cv(p - 1 - j), self.cv(self.count - 1 - j));
            points_are_coincident(3, !self.is_polynomial(), &a, &b)
                || points_are_coincident(3, false, &a[..3], &b[..3])
        })
    }
}

/// Basis values of the `order` basis functions active at `t` on the full knot
/// vector `full`, and the index of the first active control point.
fn active_basis(order: usize, full: &[f64], cv_count: usize, t: f64) -> (usize, Vec<f64>) {
    let p = order - 1;
    // Largest knot index `s` with full[s] <= t, clamped to the domain spans.
    let mut s = p;
    while s < cv_count && full[s + 1] <= t {
        s += 1;
    }
    let first = s - p;
    let mut n = vec![0.0; order * order];
    basis(order, &full[first + 1..first + 1 + 2 * p], t, &mut n);
    (first, n[..order].to_vec())
}

/// The homogeneous spline value at `t` of the curve on `full` knots.
fn homogeneous_at(curve: &Curve<'_>, full: &[f64], t: f64) -> [f64; 4] {
    let (first, w) = active_basis(curve.order, full, curve.count, t);
    let mut out = [0.0; 4];
    for (j, &wj) in w.iter().enumerate() {
        let cv = curve.cv(first + j);
        for c in 0..4 {
            out[c] += wj * cv[c];
        }
    }
    out
}

/// Gaussian elimination with partial pivoting on an `m x (m + 4)` augmented
/// matrix; `None` when a pivot vanishes against the matrix scale.
fn solve(aug: &mut [Vec<f64>], m: usize) -> Option<Vec<[f64; 4]>> {
    let scale = (0..m).map(|i| aug[i][i].abs()).fold(0.0_f64, f64::max);
    for col in 0..m {
        let mut pivot = col;
        for row in col + 1..m {
            if aug[row][col].abs() > aug[pivot][col].abs() {
                pivot = row;
            }
        }
        if aug[pivot][col].abs() <= 1e-12 * (1.0 + scale) {
            return None;
        }
        aug.swap(col, pivot);
        let diag = aug[col][col];
        let pivot_row = aug[col].clone();
        for row in &mut aug[col + 1..m] {
            let factor = row[col] / diag;
            if factor != 0.0 {
                for k in col..m + 4 {
                    let v = pivot_row[k] * factor;
                    row[k] -= v;
                }
            }
        }
    }
    let mut out = vec![[0.0; 4]; m];
    for i in (0..m).rev() {
        for c in 0..4 {
            let mut sum = aug[i][m + c];
            for k in i + 1..m {
                sum -= aug[i][k] * out[k][c];
            }
            out[i][c] = sum / aug[i][i];
        }
    }
    Some(out)
}

/// Turns a closed non-periodic NURBS curve into a periodic curve of the same
/// shape and parameterisation (see the module docs). `cvs` holds homogeneous
/// `x*w, y*w, z*w, w` per control point (openNURBS form).
pub fn make_periodic(
    degree: usize,
    knots: &[f64],
    cvs: &[f64],
) -> Result<PeriodicCurve, MakePeriodicError> {
    let curve = Curve::new(degree, knots, cvs).ok_or(MakePeriodicError::InvalidInput)?;
    let p = curve.degree;
    if p < 2 {
        return Err(MakePeriodicError::DegreeTooLow);
    }
    if curve.is_periodic() {
        return Ok(PeriodicCurve {
            degree: p,
            rational: !curve.is_polynomial(),
            knots: knots.to_vec(),
            cvs: cvs.to_vec(),
            unchanged: true,
        });
    }
    let rational_in = !curve.is_polynomial();
    let input =
        Nurbs::new(curve.order, knots, cvs, rational_in).ok_or(MakePeriodicError::InvalidInput)?;
    let (t0, t1) = curve.domain();
    let (pa, pb) = (input.point(t0), input.point(t1));
    if !points_are_coincident(3, false, &pa, &pb) {
        return Err(MakePeriodicError::Open);
    }
    let full = curve.full_knots();
    // Distinct breaks of one period with their multiplicities: the seam break
    // `t0` (identified with `t1`) is simple (openNURBS validity requires a
    // simple seam knot); every interior break keeps the multiplicity it has
    // in the input's full knot vector.
    let mut distinct: Vec<f64> = vec![t0];
    for &u in &full {
        if t0 < u && u < t1 && distinct.last() != Some(&u) {
            distinct.push(u);
        }
    }
    distinct.push(t1);
    let mut pattern: Vec<f64> = Vec::new();
    pattern.push(t0);
    for &d in &distinct[1..distinct.len() - 1] {
        let m = full.iter().filter(|&&u| u == d).count();
        if m == 0 || m > p {
            return Err(MakePeriodicError::InvalidInput);
        }
        pattern.extend(std::iter::repeat_n(d, m));
    }
    let m_cyc = pattern.len();
    if m_cyc > MAX_CYCLIC_CVS {
        return Err(MakePeriodicError::TooManySpans);
    }
    let period = t1 - t0;
    // The output's full knot vector: the pattern repeated over every period.
    let out_count = m_cyc + p;
    let mut out_full = vec![0.0; out_count + p + 1];
    for (idx, slot) in out_full.iter_mut().enumerate() {
        let j = idx as i64 - p as i64;
        let q = j.div_euclid(m_cyc as i64) as f64;
        let r = j.rem_euclid(m_cyc as i64) as usize;
        *slot = pattern[r] + q * period;
    }
    // Collocation normal equations over the homogeneous control points.
    let mut aug = vec![vec![0.0; m_cyc + 4]; m_cyc];
    let mut rows_rhs: Vec<[f64; 4]> = Vec::new();
    for wnd in distinct.windows(2) {
        let (a, b) = (wnd[0], wnd[1]);
        for j in 0..=p {
            let frac = (2 * j + 1) as f64 / (2 * (p + 1)) as f64;
            let t = a + (b - a) * frac;
            let target = homogeneous_at(&curve, &full, t);
            rows_rhs.push(target);
            let (first, weights) = active_basis(curve.order, &out_full, out_count, t);
            let folded: Vec<usize> = (0..=p).map(|k| (first + k) % m_cyc).collect();
            for (jj, &wj) in weights.iter().enumerate() {
                let row = &mut aug[folded[jj]];
                for c in 0..4 {
                    row[m_cyc + c] += wj * target[c];
                }
                for (kk, &wk) in weights.iter().enumerate() {
                    aug[folded[jj]][folded[kk]] += wj * wk;
                }
            }
        }
    }
    let solved = solve(&mut aug, m_cyc).ok_or(MakePeriodicError::Singular)?;
    let mut wrapped: Vec<[f64; 4]> = solved.clone();
    wrapped.extend((0..p).map(|i| solved[i % m_cyc]));
    // A polynomial input solves to unit weights up to rounding; snap them so
    // the output is polynomial exactly when the input is.
    if solved.iter().all(|cv| (cv[3] - 1.0).abs() <= 1e-12) {
        for cv in &mut wrapped {
            cv[3] = 1.0;
        }
    }
    if wrapped
        .iter()
        .any(|cv| !cv.iter().all(|v| v.is_finite()) || cv[3] <= 0.0)
    {
        return Err(MakePeriodicError::NotExact);
    }
    let rational = wrapped.iter().any(|cv| cv[3] != 1.0);
    let out_knots: Vec<f64> = out_full[1..out_full.len() - 1].to_vec();
    let out_cvs: Vec<f64> = wrapped.iter().flat_map(|cv| *cv).collect();
    // Verify against the input before anything is handed back.
    let output = Nurbs::new(curve.order, &out_knots, &out_cvs, rational)
        .ok_or(MakePeriodicError::NotExact)?;
    let scale = curve
        .cvs
        .chunks_exact(4)
        .map(|cv| {
            let w = cv[3];
            (0..3).map(|c| (cv[c] / w).abs()).fold(0.0_f64, f64::max)
        })
        .fold(1.0_f64, f64::max);
    let tol = 1e-9 * scale;
    let mut worst2 = 0.0_f64;
    for wnd in distinct.windows(2) {
        let (a, b) = (wnd[0], wnd[1]);
        for i in 0..=8 {
            let t = a + (b - a) * i as f64 / 8.0;
            let (pa, pb) = (input.point(t), output.point(t));
            let d2 = (0..3)
                .map(|c| (pa[c] - pb[c]) * (pa[c] - pb[c]))
                .sum::<f64>();
            if d2 > worst2 {
                worst2 = d2;
            }
        }
    }
    if worst2 > tol * tol {
        return Err(MakePeriodicError::NotExact);
    }
    // The output must satisfy openNURBS' own periodicity test.
    let out_view = Curve::new(p, &out_knots, &out_cvs).ok_or(MakePeriodicError::NotExact)?;
    if !out_view.is_periodic() {
        return Err(MakePeriodicError::NotExact);
    }
    Ok(PeriodicCurve {
        degree: p,
        rational,
        knots: out_knots,
        cvs: out_cvs,
        unchanged: false,
    })
}

/// `MakePeriodic Smooth=Yes`: a closed non-periodic curve becomes the periodic
/// uniform curve on its own control points, so every kink (at the seam or
/// inside) is smoothed away and the control points stay where they are while
/// the curve moves off them -- openNURBS `ON_NurbsCurve::CreatePeriodicUniformNurbs`
/// on the cyclic control points. The closing control point, when it repeats the
/// first, is taken once. The degree, the domain and the weights (homogeneous
/// points, so a rational input stays rational) are kept; the result is an exact
/// NURBS curve, no fit. An already-periodic curve is returned unchanged.
///
/// OURS: keeping the input's domain (uniform spacing over it) and the
/// homogeneous control points; at least `degree + 1` cyclic control points are
/// required (`Singular` otherwise).
pub fn make_periodic_smooth(
    degree: usize,
    knots: &[f64],
    cvs: &[f64],
) -> Result<PeriodicCurve, MakePeriodicError> {
    let curve = Curve::new(degree, knots, cvs).ok_or(MakePeriodicError::InvalidInput)?;
    let p = curve.degree;
    if p < 2 {
        return Err(MakePeriodicError::DegreeTooLow);
    }
    if curve.is_periodic() {
        return make_periodic(degree, knots, cvs);
    }
    let rational_in = !curve.is_polynomial();
    let input =
        Nurbs::new(curve.order, knots, cvs, rational_in).ok_or(MakePeriodicError::InvalidInput)?;
    let (t0, t1) = curve.domain();
    if !points_are_coincident(3, false, &input.point(t0), &input.point(t1)) {
        return Err(MakePeriodicError::Open);
    }
    let mut cyclic: Vec<[f64; 4]> = (0..curve.count).map(|i| curve.cv(i)).collect();
    let (first, last) = (cyclic[0], cyclic[curve.count - 1]);
    let euclid = |cv: [f64; 4]| [cv[0] / cv[3], cv[1] / cv[3], cv[2] / cv[3]];
    if points_are_coincident(3, false, &euclid(first), &euclid(last)) {
        cyclic.pop();
    }
    let m = cyclic.len();
    if m <= p {
        return Err(MakePeriodicError::Singular);
    }
    if m > MAX_CYCLIC_CVS {
        return Err(MakePeriodicError::TooManySpans);
    }
    let count = m + p;
    let delta = (t1 - t0) / m as f64;
    // ON_MakePeriodicUniformKnotVector: knot[order - 2] is the domain start.
    let out_knots: Vec<f64> = (0..count + p - 1)
        .map(|i| t0 + (i as f64 - (p as f64 - 1.0)) * delta)
        .collect();
    let wrapped: Vec<[f64; 4]> = (0..count).map(|i| cyclic[i % m]).collect();
    let out_cvs: Vec<f64> = wrapped.iter().flat_map(|cv| *cv).collect();
    let view = Curve::new(p, &out_knots, &out_cvs).ok_or(MakePeriodicError::InvalidInput)?;
    if !view.is_periodic() {
        return Err(MakePeriodicError::NotExact);
    }
    Ok(PeriodicCurve {
        degree: p,
        rational: wrapped.iter().any(|cv| cv[3] != 1.0),
        knots: out_knots,
        cvs: out_cvs,
        unchanged: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use crate::nearest::Nurbs;

    fn w(p: [f64; 3]) -> [f64; 4] {
        [p[0], p[1], p[2], 1.0]
    }

    fn flat(points: &[[f64; 4]]) -> Vec<f64> {
        points.iter().flat_map(|p| *p).collect()
    }

    /// A closed clamped cubic whose seam is parametrically C2: with uniform
    /// spans the end derivatives are 3(P1-P0) and 6P0-9P1+3P2 at the start,
    /// -3P7+3P8 and 3P6-9P7+6P8 at the end, and the last points below make
    /// both pairs agree. A periodic cubic (simple seam knot) can therefore
    /// reproduce this curve exactly.
    fn closed_clamped_cubic() -> (Vec<f64>, Vec<f64>) {
        let knots = vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 6.0, 6.0];
        let cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([2.0, 0.0, 0.0]),
            w([3.0, 1.0, 0.0]),
            w([3.0, 4.0, 0.0]),
            w([0.0, 6.0, 0.0]),
            w([-3.0, 4.0, 0.0]),
            w([-9.0, 1.0, 0.0]),
            w([-2.0, 0.0, 0.0]),
            w([0.0, 0.0, 0.0]),
        ]);
        (knots, cvs)
    }

    /// The output is periodic (openNURBS test) and samples within 1e-9 of the
    /// input at matching parameters.
    fn assert_periodic_and_equal(degree: usize, knots: &[f64], cvs: &[f64], out: &PeriodicCurve) {
        assert_eq!(out.degree, degree);
        assert!(!out.unchanged);
        let view = Curve::new(degree, &out.knots, &out.cvs).unwrap();
        assert!(view.is_periodic(), "the output must be periodic");
        let rational_in = cvs.chunks_exact(4).any(|cv| cv[3] != 1.0);
        let src = Nurbs::new(degree + 1, knots, cvs, rational_in).unwrap();
        let dst = Nurbs::new(degree + 1, &out.knots, &out.cvs, out.rational).unwrap();
        let (t0, t1) = src.domain();
        assert_eq!(dst.domain(), (t0, t1), "the domain is unchanged");
        for i in 0..=200 {
            let t = t0 + (t1 - t0) * i as f64 / 200.0;
            let (pa, pb) = (src.point(t), dst.point(t));
            let d = (0..3).map(|c| (pa[c] - pb[c]).dpowi(2)).sum::<f64>().sqrt();
            assert!(d < 1e-9, "at {t}: {pb:?} != {pa:?} (d={d})");
        }
    }

    #[test]
    fn closed_degree3_curve_becomes_periodic_of_the_same_shape() {
        let (knots, cvs) = closed_clamped_cubic();
        let out = make_periodic(3, &knots, &cvs).unwrap();
        assert!(!out.rational, "a polynomial stays polynomial");
        assert_periodic_and_equal(3, &knots, &cvs, &out);
    }

    /// A closed clamped cubic with an interior double knot at t=1 (C1 there)
    /// and a C2 seam at t=0/2. Its periodic output must keep the interior
    /// knot's multiplicity of 2 and match the input by sampling < 1e-9;
    /// dropping interior multiplicities in the pattern fails both assertions.
    #[test]
    fn closed_cubic_with_repeated_interior_knot_keeps_multiplicity() {
        // openNURBS knot vector (first and last clamped knots omitted):
        // full vector [0,0,0,0, 1,1, 2,2,2,2], so t=1 is a C1 double knot
        // and t=0/2 is a C2 seam. Derived by collocation from the periodic
        // cubic with cyclic CVs (0,0),(4,0),(2,4) and cyclic knot pattern
        // [0, 1,1] over period 2; the periodic output reproduces this
        // clamped curve to 1.6e-15 by sampling.
        let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 2.0];
        let cvs = flat(&[
            w([2.5, 1.0, 0.0]),
            w([3.0, 2.0, 0.0]),
            w([2.0, 4.0, 0.0]),
            w([0.0, 0.0, 0.0]),
            w([2.0, 0.0, 0.0]),
            w([2.5, 1.0, 0.0]),
        ]);
        let out = make_periodic(3, &knots, &cvs).unwrap();
        assert_periodic_and_equal(3, &knots, &cvs, &out);
        assert_eq!(
            out.knots.iter().filter(|&&u| u == 1.0).count(),
            2,
            "interior double knot multiplicity lost: {:?}",
            out.knots
        );
    }

    #[test]
    fn rational_circle_with_a_homogeneous_seam_kink_is_refused() {
        // The clamped rational circle of the single_span tests: its seam is
        // C0 on the homogeneous control points (the end weights' derivatives
        // disagree), so no periodic curve of the same breakpoints reproduces
        // it exactly; the conversion is refused rather than reshaping it.
        let wq = std::f64::consts::FRAC_1_SQRT_2;
        let knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        let mut cvs = Vec::new();
        for k in 0..9 {
            let angle = std::f64::consts::FRAC_PI_4 * k as f64;
            let weight = if k % 2 == 0 { 1.0 } else { wq };
            let radius = if k % 2 == 0 { 1.0 } else { 1.0 / wq };
            cvs.extend([
                radius * angle.dcos() * weight,
                radius * angle.dsin() * weight,
                0.0,
                weight,
            ]);
        }
        assert_eq!(
            make_periodic(2, &knots, &cvs),
            Err(MakePeriodicError::NotExact)
        );
    }

    #[test]
    fn a_rational_curve_keeps_its_weights() {
        // The C2-seam cubic with every weight scaled by 2.5: homogeneous
        // seam continuity is preserved, so it converts exactly and stays
        // rational.
        let (knots, plain) = closed_clamped_cubic();
        let cvs: Vec<f64> = plain
            .chunks_exact(4)
            .flat_map(|h| [h[0] * 2.5, h[1] * 2.5, h[2] * 2.5, 2.5])
            .collect();
        let out = make_periodic(3, &knots, &cvs).unwrap();
        assert!(out.rational);
        assert_periodic_and_equal(3, &knots, &cvs, &out);
    }

    #[test]
    fn single_span_closed_cubic_cannot_be_periodic_exactly() {
        // One span per period at a simple seam knot leaves a one-dimensional
        // periodic space (the constant curves): a genuinely looping single
        // cubic Bezier has no exact periodic form.
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([1.0, 3.0, 0.0]),
            w([3.0, 3.0, 0.0]),
            w([0.0, 0.0, 0.0]),
        ]);
        assert_eq!(
            make_periodic(3, &knots, &cvs),
            Err(MakePeriodicError::NotExact)
        );
    }

    #[test]
    fn an_open_curve_is_refused() {
        let (mut knots, mut cvs) = closed_clamped_cubic();
        knots[0] = 0.0;
        cvs[32] = 5.0; // move the last control point: the ends no longer meet
        assert_eq!(make_periodic(3, &knots, &cvs), Err(MakePeriodicError::Open));
    }

    #[test]
    fn a_degree1_closed_polyline_is_refused() {
        let knots = [0.0, 1.0, 2.0, 3.0];
        let cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([1.0, 0.0, 0.0]),
            w([1.0, 1.0, 0.0]),
            w([0.0, 0.0, 0.0]),
        ]);
        assert_eq!(
            make_periodic(1, &knots, &cvs),
            Err(MakePeriodicError::DegreeTooLow)
        );
    }

    #[test]
    fn an_already_periodic_curve_is_returned_unchanged() {
        // Eight cyclic control points on a circle, wrapped by the first three
        // (the periodic cubic of the single_span tests).
        let points: Vec<[f64; 3]> = (0..8)
            .map(|k| {
                let a = std::f64::consts::FRAC_PI_4 * k as f64;
                [2.0 * a.dcos(), 2.0 * a.dsin(), 0.0]
            })
            .collect();
        let wrapped: Vec<[f64; 4]> = (0..11).map(|k| w(points[k % 8])).collect();
        let knots: Vec<f64> = (1..=13).map(|k| k as f64).collect();
        let cvs = flat(&wrapped);
        let out = make_periodic(3, &knots, &cvs).unwrap();
        assert!(out.unchanged);
        assert_eq!(out.knots, knots);
        assert_eq!(out.cvs, cvs);
    }

    #[test]
    fn malformed_inputs_are_refused() {
        let (knots, cvs) = closed_clamped_cubic();
        // Degree 0.
        assert_eq!(
            make_periodic(0, &knots, &cvs),
            Err(MakePeriodicError::InvalidInput)
        );
        // Decreasing knots.
        let mut bad = knots.clone();
        bad[4] = -1.0;
        assert_eq!(
            make_periodic(3, &bad, &cvs),
            Err(MakePeriodicError::InvalidInput)
        );
        // A zero weight.
        let mut bad_cvs = cvs.clone();
        bad_cvs[3] = 0.0;
        assert_eq!(
            make_periodic(3, &knots, &bad_cvs),
            Err(MakePeriodicError::InvalidInput)
        );
        // Short knot vector.
        assert_eq!(
            make_periodic(3, &knots[..10], &cvs),
            Err(MakePeriodicError::InvalidInput)
        );
    }

    /// Smooth=Yes: a closed clamped cubic square whose seam (and every corner)
    /// is a C0 kink -- the exact conversion refuses it -- becomes the periodic
    /// uniform cubic on the four corners: periodic, domain kept, and C2 across
    /// the seam (no kink).
    #[test]
    fn smooth_removes_the_seam_kink() {
        // Degree 3, corners with triple interior knots: a closed square polygon.
        let knots = vec![
            0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 3.0, 3.0, 3.0, 4.0, 4.0, 4.0,
        ];
        let c = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]];
        let mut pts = Vec::new();
        for i in 0..4 {
            let (a, b) = (c[i], c[(i + 1) % 4]);
            for k in 0..3 {
                let f = k as f64 / 3.0;
                pts.push(w([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, 0.0]));
            }
        }
        pts.push(w([0.0, 0.0, 0.0]));
        let cvs = flat(&pts);
        assert!(
            make_periodic(3, &knots, &cvs).is_err(),
            "the kinked seam has no exact form"
        );
        let out = make_periodic_smooth(3, &knots, &cvs).unwrap();
        let view = Curve::new(3, &out.knots, &out.cvs).unwrap();
        assert!(view.is_periodic());
        assert!(!out.rational);
        // The closing point repeats the first and is taken once: 12 cyclic
        // control points, wrapped by 3, at the input's own locations.
        assert_eq!(out.cvs.len() / 4, 12 + 3);
        assert_eq!(&out.cvs[..12 * 4], &cvs[..12 * 4]);
        let dst = Nurbs::new(4, &out.knots, &out.cvs, false).unwrap();
        assert_eq!(dst.domain(), (0.0, 4.0));
        // No kink at the seam: the tangent just after the start equals the one
        // just before the end.
        let h = 1e-6;
        let tan = |a: f64, b: f64| {
            let (p, q) = (dst.point(a), dst.point(b));
            [(q[0] - p[0]) / h, (q[1] - p[1]) / h]
        };
        let (s0, s1) = (tan(0.0, h), tan(4.0 - h, 4.0));
        assert!(
            (s0[0] - s1[0]).abs() < 1e-4 && (s0[1] - s1[1]).abs() < 1e-4,
            "{s0:?} {s1:?}"
        );
        // The start and end agree (closed).
        let (a, b) = (dst.point(0.0), dst.point(4.0));
        assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1e-12), "{a:?} {b:?}");
    }
}
