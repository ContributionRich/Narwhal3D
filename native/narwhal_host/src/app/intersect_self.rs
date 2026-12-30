// SPDX-License-Identifier: GPL-3.0-or-later
//! IntersectSelf (#1462), run by the host itself in the `shape_cmds` session: each
//! selected curve against itself. Crossings become point objects and stretches where
//! the curve runs back over itself become curves; intersections between different
//! curves are not looked for.
//!
//! The curve is cut into pieces at its knots (degree > 1 spans further split, so a
//! piece never loops on itself in the cases this handles) with the exact openNURBS trim
//! (`nurbs_trim::trimmed`), and every pair of pieces goes through the same pure_core
//! curve x curve intersector Intersect uses (`curvex::curve_curve_hits`, tol 1e-6). A
//! pair that runs within tolerance over a stretch is an overlap: its ends are refined by
//! bisection on the exact distance and the stretch is cut from the source curve with the
//! same exact trim -- never a polyline.
//!
//! OURS (flagged): joints between pieces and the seam of a closed curve are not
//! crossings and are not reported; a loop entirely inside one piece of a degree > 1 curve
//! (shorter than a sixteenth of the curve's span count) is not found; one Undo step for
//! everything added; the report counts per curve.
use crate::document::NurbsCurve;
use crate::tess::P3;
use narwhal_pure_core::{curvex, nearest, nurbs_trim};

const TOL: f64 = 1e-6;
/// OURS: pieces a curve of degree > 1 is cut into, at least.
const MIN_PIECES: usize = 16;
/// Samples per piece for the overlap test.
const SAMPLES: usize = 32;

fn view(c: &NurbsCurve) -> curvex::NurbsView<'_> {
    curvex::NurbsView {
        order: c.order,
        knots: &c.knots,
        cvs: &c.cvs,
        rational: c.rational,
    }
}

fn dist(a: P3, b: P3) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn trim(c: &NurbsCurve, a: f64, b: f64) -> Option<NurbsCurve> {
    let (knots, cvs) = nurbs_trim::trimmed(c.order, c.rational, &c.knots, &c.cvs, a, b)?;
    Some(NurbsCurve {
        order: c.order,
        knots,
        cvs,
        rational: c.rational,
    })
}

/// The piece boundaries of `c` in its own parameter.
fn breaks(c: &NurbsCurve, t0: f64, t1: f64) -> Vec<f64> {
    let mut ks: Vec<f64> = vec![t0];
    for &k in &c.knots {
        if k > t0 && k < t1 && k - ks.last().copied().unwrap_or(t0) > 0.0 {
            ks.push(k);
        }
    }
    ks.push(t1);
    let spans = ks.len() - 1;
    if c.order <= 2 || spans >= MIN_PIECES {
        return ks;
    }
    let m = MIN_PIECES.div_ceil(spans);
    let mut out = vec![t0];
    for w in ks.windows(2) {
        for i in 1..=m {
            out.push(w[0] + (w[1] - w[0]) * i as f64 / m as f64);
        }
    }
    out
}

/// What IntersectSelf finds on one curve: crossing points and overlap curves.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub(super) points: Vec<P3>,
    pub(super) overlaps: Vec<NurbsCurve>,
}

pub(super) fn self_intersections(c: &NurbsCurve) -> Result<Found, String> {
    within(c, TOL, 0.0)
}

/// [`self_intersections`] at the model tolerance (SelSelfIntersectingCrv, #1688). Pieces
/// that lie close along the curve are within tolerance of each other without crossing, so a
/// contact counts only when the curve goes farther than twice the tolerance from it in
/// between (both ways round a closed curve).
pub(super) fn self_intersections_within(c: &NurbsCurve, tol: f64) -> Result<Found, String> {
    within(c, tol.max(TOL), 2.0 * tol.max(TOL))
}

fn within(c: &NurbsCurve, tol: f64, leave: f64) -> Result<Found, String> {
    let n = nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
        .ok_or("the curve cannot be evaluated")?;
    let (t0, t1) = n.domain();
    let span = t1 - t0;
    let closed = dist(n.point(t0), n.point(t1)) <= tol;
    // Whether the curve goes farther than `leave` from its point at `a` between the
    // parameters `a` and `b`.
    let leaves = |a: f64, b: f64| {
        if leave <= 0.0 {
            return true;
        }
        let (a, b) = (a.min(b), a.max(b));
        let from = n.point(a);
        let goes = |lo: f64, length: f64| {
            (0..=SAMPLES * 4).any(|k| {
                let t = lo + length * k as f64 / (SAMPLES * 4) as f64;
                let t = if t > t1 { t - span } else { t };
                dist(from, n.point(t)) > leave
            })
        };
        goes(a, b - a) && (!closed || goes(b, span - (b - a)))
    };
    let ks = breaks(c, t0, t1);
    let pieces: Vec<(f64, f64, NurbsCurve)> = ks
        .windows(2)
        .map(|w| trim(c, w[0], w[1]).map(|p| (w[0], w[1], p)))
        .collect::<Option<_>>()
        .ok_or("the curve could not be cut into pieces")?;
    let mut intervals: Vec<(f64, f64)> = Vec::new();
    let mut points: Vec<(f64, P3)> = Vec::new();
    for i in 0..pieces.len() {
        for j in i + 1..pieces.len() {
            let (a0, a1, pa) = &pieces[i];
            let pb = &pieces[j].2;
            let nb = nearest::Nurbs::new(pb.order, &pb.knots, &pb.cvs, pb.rational)
                .ok_or("a piece cannot be evaluated")?;
            let on = |t: f64| nearest::search(&nb, n.point(t), false).distance <= tol;
            let at = |k: usize| a0 + (a1 - a0) * k as f64 / SAMPLES as f64;
            // Adjacent pieces meet at their joint (the seam for the last and first of a
            // closed curve): a hit there is the joint, not a crossing.
            let chord = |p: &(f64, f64, NurbsCurve)| dist(n.point(p.0), n.point(p.1));
            let near = 1e-4 * chord(&pieces[i]).min(chord(&pieces[j]));
            let shared = if j == i + 1 {
                Some(n.point(pieces[i].1))
            } else if closed && i == 0 && j == pieces.len() - 1 {
                Some(n.point(t0))
            } else {
                None
            };
            let flags: Vec<bool> = (0..=SAMPLES).map(|k| on(at(k))).collect();
            let mut overlapped = false;
            let mut k = 0;
            while k <= SAMPLES {
                if !flags[k] {
                    k += 1;
                    continue;
                }
                let start = k;
                while k <= SAMPLES && flags[k] {
                    k += 1;
                }
                let end = k - 1;
                if end - start < 2 {
                    continue;
                }
                // Refine both ends by bisection on the exact distance.
                let refine = |mut inside: f64, mut outside: f64| {
                    for _ in 0..60 {
                        let m = 0.5 * (inside + outside);
                        if on(m) {
                            inside = m;
                        } else {
                            outside = m;
                        }
                    }
                    inside
                };
                let lo = if start == 0 {
                    at(0)
                } else {
                    refine(at(start), at(start - 1))
                };
                let hi = if end == SAMPLES {
                    at(SAMPLES)
                } else {
                    refine(at(end), at(end + 1))
                };
                let mid = 0.5 * (lo + hi);
                if leave > 0.0 && !leaves(mid, nearest::search(&nb, n.point(mid), false).t) {
                    continue;
                }
                intervals.push((lo, hi));
                overlapped = true;
            }
            if overlapped {
                continue;
            }
            let hits = curvex::curve_curve_hits(view(pa), view(pb), tol, 40)
                .ok_or("the curve is not one the intersector reads")?;
            for h in hits {
                if shared.is_some_and(|q| dist(q, h.point) <= near) {
                    continue;
                }
                let joint = (h.t_a - h.t_b).abs() <= 1e-9 * span.max(1.0);
                let seam = closed
                    && ((h.t_a - t0).abs() <= 1e-9 * span.max(1.0)
                        && (h.t_b - t1).abs() <= 1e-9 * span.max(1.0));
                if !joint && !seam && leaves(h.t_a, h.t_b) {
                    points.push((h.t_a, h.point));
                }
            }
        }
    }
    // Merge touching overlap intervals and cut each from the source curve.
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (a, b) in intervals {
        match merged.last_mut() {
            Some(m) if a <= m.1 + 1e-9 * span.max(1.0) => m.1 = m.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    let mut found = Found::default();
    for (a, b) in &merged {
        if b - a > 0.0 {
            found
                .overlaps
                .push(trim(c, *a, *b).ok_or("an overlap could not be cut out")?);
        }
    }
    for (t, p) in points {
        let in_overlap = merged.iter().any(|(a, b)| t >= *a && t <= *b);
        if !in_overlap && !found.points.iter().any(|q| dist(*q, p) <= 10.0 * tol) {
            found.points.push(p);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn length(c: &NurbsCurve) -> f64 {
        let n = nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (a, b) = n.domain();
        let k = 2000;
        (0..k)
            .map(|i| {
                let t = |i: usize| a + (b - a) * i as f64 / k as f64;
                dist(n.point(t(i)), n.point(t(i + 1)))
            })
            .sum()
    }

    /// An interpolated figure eight through the origin twice: ONE crossing, there.
    #[test]
    fn figure_eight_has_one_crossing_at_the_origin() {
        let pts: Vec<P3> = (1..=7)
            .map(|k| {
                let t = std::f64::consts::FRAC_PI_2 + k as f64 * std::f64::consts::FRAC_PI_4;
                [t.sin(), t.sin() * t.cos(), 0.0]
            })
            .collect();
        let c = super::super::curve_cmds::interpolated_curve(&pts, 3, 0, false).unwrap();
        let f = self_intersections(&c).unwrap();
        assert_eq!(f.points.len(), 1, "{:?}", f.points);
        assert!(dist(f.points[0], [0.0; 3]) < 1e-6, "{:?}", f.points);
        assert!(f.overlaps.is_empty());
    }

    /// A circle: its seam and joints are not crossings.
    #[test]
    fn circle_has_none() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let p = [
            (1., 0., 1.),
            (1., 1., w),
            (0., 1., 1.),
            (-1., 1., w),
            (-1., 0., 1.),
            (-1., -1., w),
            (0., -1., 1.),
            (1., -1., w),
            (1., 0., 1.),
        ];
        let mut cvs = Vec::new();
        for (x, y, wt) in p {
            cvs.extend_from_slice(&[3.0 * x * wt, 3.0 * y * wt, 0.0, wt]);
        }
        let c = NurbsCurve {
            order: 3,
            knots: vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
            cvs,
            rational: true,
        };
        let f = self_intersections(&c).unwrap();
        assert!(f.points.is_empty() && f.overlaps.is_empty(), "{f:?}");
    }

    /// A polyline that runs back over [2, 4] of the x axis: one overlap of length 2.
    #[test]
    fn doubled_back_polyline_overlaps_over_length_two() {
        let c = crate::geom::polyline(&[[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [2.0, 0.0, 0.0]]);
        let f = self_intersections(&c).unwrap();
        assert_eq!(f.overlaps.len(), 1, "{f:?}");
        // The ends are found to the 1e-6 tolerance.
        assert!(
            (length(&f.overlaps[0]) - 2.0).abs() < 1e-5,
            "{}",
            length(&f.overlaps[0])
        );
        assert!(f.points.is_empty(), "{:?}", f.points);
    }

    /// A plain line and an open polyline that never meets itself: nothing.
    #[test]
    fn a_simple_polyline_has_none() {
        let c = crate::geom::polyline(&[[0., 0., 0.], [4., 0., 0.], [4., 3., 0.], [0., 3., 1.]]);
        let f = self_intersections(&c).unwrap();
        assert!(f.points.is_empty() && f.overlaps.is_empty(), "{f:?}");
    }

    /// A polyline crossing itself once (a bow tie, open): one point at the crossing.
    #[test]
    fn bow_tie_polyline_crosses_once() {
        let c = crate::geom::polyline(&[[0., 0., 0.], [2., 2., 0.], [2., 0., 0.], [0., 2., 0.]]);
        let f = self_intersections(&c).unwrap();
        assert_eq!(f.points.len(), 1, "{f:?}");
        assert!(dist(f.points[0], [1., 1., 0.]) < 1e-9);
    }
}
