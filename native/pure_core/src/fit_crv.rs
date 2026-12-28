// SPDX-License-Identifier: GPL-3.0-or-later
//! FitCrv: a curve refitted to a chosen degree within a chosen distance.
//!
//! The result is an approximation: a non-rational B-spline with as few control points as
//! the search finds, fitted by [`rebuild_curve`]. It is accepted only when the largest
//! distance measured between the two curves, in both directions, is within the tolerance.
//! The end points of an open curve are kept exactly. A closed curve gives a periodic one.
//!
//! OURS: at most [`MAX_POINTS`] control points. [`fit_crv`] does not keep kinks, so a curve
//! with a sharp corner is refused at a small tolerance; [`fit_crv_keeping_kinks`] keeps them.
use crate::detmath::DetMath;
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
    /// A closed curve with exactly one kink to keep and a smooth seam: its one part would
    /// close on itself and be fitted smoothly round the kink, so it is refused.
    LoneKink,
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

/// The control point indices where the curve (openNURBS order and knots, homogeneous CVs)
/// passes through a CV at an interior knot of multiplicity exactly the degree and turns
/// there by more than `angle` radians: its kinks. Exact: at such a knot the one-sided
/// tangents point along the adjacent control polygon legs.
pub fn kinks(order: usize, knots: &[f64], cvs: &[f64], angle: f64) -> Vec<usize> {
    let degree = order.saturating_sub(1);
    let n = cvs.len() / 4;
    if degree == 0 || knots.len() + 1 != n + degree || n < 3 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for k in 1..n - 1 {
        let t = knots[k];
        let full = knots[k..k + degree].iter().all(|&u| u == t)
            && knots[k - 1] != t
            && knots.get(k + degree).is_some_and(|&u| u != t);
        if full && turn(cvs, k - 1, k, k + 1).is_some_and(|t| t > angle) {
            out.push(k);
        }
    }
    out
}

/// One open, clamped curve as openNURBS order, knots and homogeneous CVs.
type Piece = (Vec<f64>, Vec<f64>);

/// CVs `k0..=k1` of a curve whose CVs `k0` and `k1` sit at full-multiplicity knots (or the
/// ends): exactly that part of the curve.
fn piece(degree: usize, knots: &[f64], cvs: &[f64], k0: usize, k1: usize) -> Piece {
    (
        knots[k0..k1 + degree].to_vec(),
        cvs[k0 * 4..(k1 + 1) * 4].to_vec(),
    )
}

/// `b` appended to `a` (same degree; `b` starts where `a` ends): exactly the two curves, one
/// after the other, with a full-multiplicity knot at the joint. `b`'s weights are scaled to
/// meet `a`'s at the shared control point (the same curve).
fn join(degree: usize, a: &Piece, b: &Piece) -> Piece {
    let shift = a.0[a.0.len() - 1] - b.0[0];
    let mut knots = a.0.clone();
    knots.extend(b.0[degree..].iter().map(|u| u + shift));
    let scale = a.1[a.1.len() - 1] / b.1[3];
    let mut cvs = a.1.clone();
    cvs.extend(b.1[4..].iter().map(|v| v * scale));
    (knots, cvs)
}

/// [`fit_crv`] keeping the source's kinks sharper than `angle` radians (FitCrv
/// AngleTolerance, MEASURED commands/fitcrv.htm: a kink this angle or less from tangent is
/// refit smoothly, otherwise the result keeps a kink there). The curve is cut exactly at
/// those kinks, each part fitted with its end points kept, and the parts joined with a
/// full-multiplicity knot at each kink; a closed curve's seam joins its last and first part.
/// The deviation is measured over the whole joined curve.
pub fn fit_crv_keeping_kinks(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    degree: usize,
    tolerance: f64,
    angle: f64,
) -> Result<Fitted, FitError> {
    let at = kinks(order, knots, cvs, angle);
    if at.is_empty() || !(angle.is_finite() && angle >= 0.0) {
        return fit_crv(order, knots, cvs, rational, degree, tolerance);
    }
    let source = Nurbs::new(order, knots, cvs, rational).ok_or(FitError::BadCurve)?;
    let d = order - 1;
    let n = cvs.len() / 4;
    let mut cuts = vec![0];
    cuts.extend(&at);
    cuts.push(n - 1);
    let mut parts: Vec<Piece> = cuts
        .windows(2)
        .map(|w| piece(d, knots, cvs, w[0], w[1]))
        .collect();
    if closed(&source) && !seam_kink(d, knots, cvs, angle) {
        // A smooth seam is no kink: the last part continues into the first.
        let (first, last) = (parts.remove(0), parts.pop().expect("two cuts"));
        let lap = join(d, &last, &first);
        if parts.is_empty() {
            // One kink and a smooth seam: the one part would close on itself and be
            // fitted periodic, smoothing the kink; a cut anywhere else would add one.
            return Err(FitError::LoneKink);
        }
        parts.push(lap);
    }
    let mut joined: Option<Piece> = None;
    let mut worst: f64 = 0.0;
    let mut order_out = degree + 1;
    for (pk, pc) in &parts {
        let f = fit_crv(order, pk, pc, rational, degree, tolerance)?;
        worst = worst.max(f.deviation);
        order_out = f.order;
        let fitted = (f.knots, f.cvs);
        joined = Some(match joined {
            None => fitted,
            Some(j) => join(order_out - 1, &j, &fitted),
        });
    }
    let (fk, fc) = joined.expect("at least one part");
    let fit = Nurbs::new(order_out, &fk, &fc, false).ok_or(FitError::BadCurve)?;
    let deviation = worst.max(measured_deviation(&source, &fit));
    if deviation > tolerance {
        return Err(FitError::Unreachable { best: deviation });
    }
    Ok(Rebuilt {
        order: order_out,
        point_count: fc.len() / 4,
        degree: order_out - 1,
        closed: false,
        deviation,
        notes: Vec::new(),
        knots: fk,
        cvs: fc,
    })
}

/// The angle (radians) between the control polygon legs `a -> b` and `b -> c` of homogeneous
/// CVs; `None` when a leg has no length.
fn turn(cvs: &[f64], a: usize, b: usize, c: usize) -> Option<f64> {
    let at = |i: usize| {
        let w = cvs[i * 4 + 3];
        [cvs[i * 4] / w, cvs[i * 4 + 1] / w, cvs[i * 4 + 2] / w]
    };
    let (p, q, r) = (at(a), at(b), at(c));
    let l = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
    let m = [r[0] - q[0], r[1] - q[1], r[2] - q[2]];
    let len = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let (ll, ml) = (len(l), len(m));
    if ll == 0.0 || ml == 0.0 {
        return None;
    }
    let cos = (l[0] * m[0] + l[1] * m[1] + l[2] * m[2]) / (ll * ml);
    Some(cos.clamp(-1.0, 1.0).dacos())
}

/// Does a closed, clamped curve turn by more than `angle` radians where its end meets its
/// start (the legs into its last and out of its first control point)?
fn seam_kink(degree: usize, knots: &[f64], cvs: &[f64], angle: f64) -> bool {
    let n = cvs.len() / 4;
    let clamped = knots[..degree].iter().all(|&u| u == knots[0])
        && knots[knots.len() - degree..]
            .iter()
            .all(|&u| u == knots[knots.len() - 1]);
    // The seam passes through CV n-1 == CV 0: legs n-2 -> n-1 and 0 -> 1.
    let shifted: Vec<f64> = [n - 2, n - 1, 1]
        .iter()
        .flat_map(|&i| cvs[i * 4..i * 4 + 4].to_vec())
        .collect();
    clamped && turn(&shifted, 0, 1, 2).is_some_and(|t| t > angle)
}
