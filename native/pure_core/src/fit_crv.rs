// SPDX-License-Identifier: GPL-3.0-or-later
//! FitCrv: a curve refitted to a chosen degree within a chosen distance.
//!
//! The result is an approximation: a non-rational B-spline with as few control points as
//! the search finds, fitted by [`rebuild_curve`]. It is accepted only when the largest
//! distance measured between the two curves, in both directions, is within the tolerance.
//! The end points of an open curve are kept exactly. A closed curve gives a periodic one.
//!
//! OURS: at most [`MAX_POINTS`] control points; kinks are not kept as kinks, so a curve
//! with a sharp corner is refused at a small tolerance.
use crate::nearest::{self, Nurbs};
use crate::rebuild_curve::{rebuild_curve, Rebuilt, MAX_DEGREE};

/// The most control points tried.
pub const MAX_POINTS: usize = 200;

/// Samples per direction of the deviation measure (at least this many).
const SAMPLES: usize = 2000;
/// Samples per knot span (at least this many).
const SPAN_SAMPLES: usize = 48;
/// Ternary-search steps around each sampled peak.
const REFINE: usize = 40;

/// Why no curve was fitted.
#[derive(Clone, Debug, PartialEq)]
pub enum FitError {
    /// The degree is outside `1..=`[`MAX_DEGREE`], or the tolerance is not positive.
    BadOption,
    /// The source is not a curve that can be measured.
    BadCurve,
    /// No curve with up to [`MAX_POINTS`] control points is within the tolerance.
    /// `best` is the smallest deviation reached.
    Unreachable { best: f64 },
}

/// A fitted curve. [`Rebuilt::deviation`] is the largest measured deviation and
/// [`Rebuilt::point_count`] the control point count.
pub type Fitted = Rebuilt;

fn closed(c: &Nurbs) -> bool {
    let (t0, t1) = c.domain();
    let (a, b) = (c.point(t0), c.point(t1));
    (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum::<f64>() <= 1e-20
}

/// The largest distance from `src` to `dst`: samples in every knot span of `src`, then a
/// search around each sampled peak.
fn one_sided(src: &Nurbs, dst: &Nurbs, dst_closed: bool) -> f64 {
    let (_, knots) = src.degree_and_knots();
    let (t0, t1) = src.domain();
    let mut breaks: Vec<f64> = std::iter::once(t0)
        .chain(knots.iter().copied().filter(|&k| k > t0 && k < t1))
        .chain(std::iter::once(t1))
        .collect();
    breaks.dedup();
    let m = SPAN_SAMPLES.max(SAMPLES.div_ceil(breaks.len() - 1));
    let distance = |t: f64| nearest::search(dst, src.point(t), dst_closed).distance;
    let mut worst = 0.0f64;
    for w in breaks.windows(2) {
        let at = |i: usize| w[0] + (w[1] - w[0]) * i as f64 / m as f64;
        let d: Vec<f64> = (0..=m).map(|i| distance(at(i))).collect();
        for i in 0..=m {
            worst = worst.max(d[i]);
            let peak = i > 0 && i < m && d[i] >= d[i - 1] && d[i] >= d[i + 1];
            if !peak || d[i] < 0.5 * worst {
                continue;
            }
            let (mut a, mut b) = (at(i - 1), at(i + 1));
            for _ in 0..REFINE {
                let (l, r) = (a + (b - a) / 3.0, b - (b - a) / 3.0);
                let (dl, dr) = (distance(l), distance(r));
                worst = worst.max(dl).max(dr);
                if dl < dr {
                    a = l;
                } else {
                    b = r;
                }
            }
        }
    }
    worst
}

/// The largest measured distance between `a` and `b`, in both directions.
pub fn measured_deviation(a: &Nurbs, b: &Nurbs) -> f64 {
    one_sided(a, b, closed(b)).max(one_sided(b, a, closed(a)))
}

/// Refits the curve (openNURBS order and knots, homogeneous CVs) to `degree`, within
/// `tolerance`.
pub fn fit_crv(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    degree: usize,
    tolerance: f64,
) -> Result<Fitted, FitError> {
    if !((1..=MAX_DEGREE).contains(&degree) && tolerance.is_finite() && tolerance > 0.0) {
        return Err(FitError::BadOption);
    }
    let source = Nurbs::new(order, knots, cvs, rational).ok_or(FitError::BadCurve)?;
    let least = if closed(&source) {
        3.max(degree + 1)
    } else {
        degree + 1
    };
    // The arc-length solve of the sample positions.
    let solve = tolerance.clamp(1e-9, 1e-3);
    let mut best = f64::INFINITY;
    let mut measurable = false;
    let mut attempt = |n: usize| -> Option<Fitted> {
        let mut r = rebuild_curve(order, knots, cvs, rational, n, degree, false, solve).ok()?;
        measurable = true;
        // The quick measure of the fit first: no full measure where it already fails.
        if r.deviation > tolerance {
            best = best.min(r.deviation);
            return None;
        }
        let fit = Nurbs::new(r.order, &r.knots, &r.cvs, false)?;
        r.deviation = r.deviation.max(measured_deviation(&source, &fit));
        best = best.min(r.deviation);
        (r.deviation <= tolerance).then_some(r)
    };
    // Grow the count until a fit passes, then look between the last failure and it.
    let (mut failed, mut n) = (least - 1, least);
    let mut found = loop {
        if let Some(r) = attempt(n) {
            break r;
        }
        if n == MAX_POINTS {
            return Err(if measurable {
                FitError::Unreachable { best }
            } else {
                FitError::BadCurve
            });
        }
        failed = n;
        n = (n + (n / 3).max(1)).min(MAX_POINTS);
    };
    while found.point_count > failed + 1 {
        let mid = failed + (found.point_count - failed) / 2;
        match attempt(mid) {
            Some(r) => found = r,
            None => failed = mid,
        }
    }
    Ok(found)
}
