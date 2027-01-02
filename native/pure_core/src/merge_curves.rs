//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Two curves that meet end to end with one tangent, as one curve (`MergeCrv`, #1211).
//!
//! - Two straight curves become one line, and two arcs of one circle one arc.
//! - Anything else becomes one NURBS curve of the higher of the two degrees. The second
//!   curve's domain is scaled so that both have the same speed at the join, and the knots
//!   at the join are then taken out one by one ([`crate::remove_knot`]) while the curve
//!   stays where it is. Curves cut from one curve give that curve back.
//!
//! Nothing is fitted or sampled, and no end is moved: ends that do not coincide and corners
//! are refused.
//!
//! OURS: the case split and the numbers below.
//!
//! Knots are openNURBS's (`order + cv_count - 2` values) and control points are homogeneous
//! `(x*w, y*w, z*w, w)`.

use crate::detmath::DetMath;
use crate::nearest::Nurbs;
use std::f64::consts::{FRAC_PI_2, TAU};

type P3 = [f64; 3];

/// Points this close, times the size of the coordinates when that is above 1, coincide.
const SAME: f64 = 1e-9;
/// Tangents within this angle (radians) are one direction.
const ANGLE: f64 = 1e-6;

/// A NURBS curve.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub order: usize,
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// Why two curves do not merge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// Curve data that openNURBS would not accept.
    Invalid,
    /// One of the curves is closed, so it has no end to merge at.
    Closed,
    /// The nearest two ends are this far apart.
    Apart(f64),
    /// The curves turn by this angle (degrees) where they meet.
    Corner(f64),
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3, s: f64) -> P3 {
    [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> Option<P3> {
    let n = norm(a);
    (n > 0.0).then(|| add([0.0; 3], a, 1.0 / n))
}

impl Curve {
    fn nurbs(&self) -> Option<Nurbs<'_>> {
        Nurbs::new(self.order, &self.knots, &self.cvs, self.rational)
    }

    /// The control points as points.
    pub(crate) fn points(&self) -> Vec<P3> {
        self.cvs
            .chunks_exact(4)
            .map(|h| {
                let w = if self.rational { h[3] } else { 1.0 };
                [h[0] / w, h[1] / w, h[2] / w]
            })
            .collect()
    }

    fn reversed(&self) -> Self {
        let ends = self.knots[0] + self.knots[self.knots.len() - 1];
        Self {
            order: self.order,
            knots: self.knots.iter().rev().map(|k| ends - k).collect(),
            cvs: self.cvs.chunks_exact(4).rev().flatten().copied().collect(),
            rational: self.rational,
        }
    }

    /// The same curve starting and ending on its first and last control points, with weight
    /// 1 written out when it is not rational.
    pub(crate) fn clamped(&self) -> Option<Self> {
        self.nurbs()?;
        // Not a trim to the domain: openNURBS returns the curve as it is for that.
        let mut c = crate::nurbs_trim::Curve {
            order: self.order,
            rational: self.rational,
            knots: self.knots.clone(),
            cvs: self.cvs.clone(),
        };
        c.clamp_ends();
        let mut c = Self {
            order: c.order,
            knots: c.knots,
            cvs: c.cvs,
            rational: c.rational,
        };
        if !c.rational {
            c.cvs.chunks_exact_mut(4).for_each(|h| h[3] = 1.0);
        }
        Some(c)
    }
}

/// MergeCrv's options (MEASURED commands/mergecrv.htm: Tolerance, Roundness).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// Ends up to this far apart merge: the second curve's end control point moves onto
    /// the first curve's end. Ends closer than the rounding always merge.
    pub tolerance: f64,
    /// Roundness 0: a corner joins as it is, a kink of the one curve (a polycurve's shape).
    pub corners: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tolerance: 0.0,
            corners: false,
        }
    }
}

/// `a` and `b` as one curve that runs the way `a` does. Two curves that meet at both ends
/// are joined where they turn least.
pub fn merge(a: &Curve, b: &Curve) -> Result<Curve, Refused> {
    merge_with(a, b, &Options::default())
}

/// Every curve of `curves` end to end as one curve that runs the way the first does: each
/// step merges the first remaining curve that meets what is merged so far. The refusal is
/// that of the first curve that meets nothing.
pub fn merge_all(curves: &[Curve], o: &Options) -> Result<Curve, Refused> {
    let (first, rest) = curves.split_first().ok_or(Refused::Invalid)?;
    let mut merged = first.clone();
    let mut left: Vec<&Curve> = rest.iter().collect();
    while !left.is_empty() {
        let mut refused = None;
        let found = left
            .iter()
            .enumerate()
            .find_map(|(k, c)| match merge_with(&merged, c, o) {
                Ok(m) => Some((k, m)),
                Err(e) => {
                    refused.get_or_insert(e);
                    None
                }
            });
        let Some((k, m)) = found else {
            return Err(refused.expect("one refusal per curve left"));
        };
        merged = m;
        left.remove(k);
    }
    Ok(merged)
}

/// [`merge`] with MergeCrv's options.
pub fn merge_with(a: &Curve, b: &Curve, o: &Options) -> Result<Curve, Refused> {
    let (a, b) = (
        a.clamped().ok_or(Refused::Invalid)?,
        b.clamped().ok_or(Refused::Invalid)?,
    );
    let largest = |c: &Curve| {
        c.points()
            .iter()
            .flatten()
            .fold(1.0f64, |m, x| m.max(x.abs()))
    };
    let same = SAME * largest(&a).max(largest(&b));
    // Each end and the direction there: toward the nearest control point somewhere else.
    let ends = |c: &Curve| -> Option<[(P3, P3); 2]> {
        let points = c.points();
        let (p, q) = (*points.first()?, *points.last()?);
        let to = points
            .iter()
            .map(|x| sub(*x, p))
            .find(|d| norm(*d) > same)?;
        let from = points
            .iter()
            .map(|x| sub(q, *x))
            .rfind(|d| norm(*d) > same)?;
        Some([(p, unit(to)?), (q, unit(from)?)])
    };
    let (ea, eb) = (
        ends(&a).ok_or(Refused::Invalid)?,
        ends(&b).ok_or(Refused::Invalid)?,
    );
    if [ea, eb].iter().any(|e| norm(sub(e[0].0, e[1].0)) <= same) {
        return Err(Refused::Closed);
    }
    let mut nearest = f64::INFINITY;
    let mut best: Option<(f64, usize, usize)> = None;
    let reach = same.max(o.tolerance);
    for (i, (p, u)) in ea.iter().enumerate().rev() {
        for (j, (q, v)) in eb.iter().enumerate() {
            let gap = norm(sub(*p, *q));
            nearest = nearest.min(gap);
            if gap > reach {
                continue;
            }
            // Going on in the same direction: the tangents agree when an end meets a
            // start, and are opposite when two starts or two ends meet.
            let v = if i == j { add([0.0; 3], *v, -1.0) } else { *v };
            let turn = 2.0 * norm(sub(*u, v)).datan2(norm(add(*u, v, 1.0)));
            if best.is_none_or(|b| turn < b.0) {
                best = Some((turn, i, j));
            }
        }
    }
    let (turn, i, j) = best.ok_or(Refused::Apart(nearest))?;
    if turn > ANGLE && !o.corners {
        return Err(Refused::Corner(turn.to_degrees()));
    }
    let b = if i == j { b.reversed() } else { b };
    let (first, second) = if i == 1 { (a, b) } else { (b, a) };
    line(&first, &second, same)
        .or_else(|| arc(&first, &second, same))
        .or_else(|| chain(&first, &second, same))
        .ok_or(Refused::Invalid)
}

/// Two straight curves that both run forward: one line, its domain as long as it is.
fn line(a: &Curve, b: &Curve, same: f64) -> Option<Curve> {
    let mut points = a.points();
    points.extend(b.points());
    let (p, q) = (points[0], *points.last()?);
    let u = unit(sub(q, p))?;
    let mut last = 0.0;
    for x in &points {
        let d = sub(*x, p);
        let along = dot(d, u);
        if norm(add(d, u, -along)) > same || along < last - same {
            return None;
        }
        last = along;
    }
    let t = a.knots[0];
    Some(Curve {
        order: 2,
        knots: vec![t, t + norm(sub(q, p))],
        cvs: [p, q]
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect(),
        rational: false,
    })
}

/// A circular arc: its centre, axis (it runs counter-clockwise about it) and angle.
struct Arc {
    centre: P3,
    axis: P3,
    angle: f64,
}

impl Curve {
    /// The curve as one circular arc, read from the control points of its spans, or `None`
    /// when it is none.
    fn as_arc(&self, same: f64) -> Option<Arc> {
        if self.order != 3 || !self.rational {
            return None;
        }
        let (_, cvs) = crate::curve_degree_approx::increase_degree(3, &self.knots, &self.cvs, 2)?;
        let n = cvs.len() / 4;
        let at = |i: usize| {
            let h = &cvs[4 * i..4 * i + 4];
            ([h[0] / h[3], h[1] / h[3], h[2] / h[3]], h[3])
        };
        let mut found: Option<Arc> = None;
        for i in (0..n - 2).step_by(2) {
            let ((p0, w0), (p1, w1), (p2, w2)) = (at(i), at(i + 1), at(i + 2));
            let (leg, half) = (norm(sub(p1, p0)), norm(sub(p2, p0)) / 2.0);
            // With t the half angle of the span: half = r sin t, leg = r tan t.
            let rest = leg * leg - half * half;
            if (norm(sub(p2, p1)) - leg).abs() > same || rest <= same * same {
                return None;
            }
            let cos = half / leg;
            if (w1 * w1 / (w0 * w2) - cos * cos).abs() > SAME {
                return None;
            }
            let middle = add([0.0; 3], add(p0, p2, 1.0), 0.5);
            let arc = Arc {
                centre: add(p1, sub(middle, p1), leg * leg / rest),
                axis: unit(cross(sub(p1, p0), sub(p2, p1)))?,
                angle: 2.0 * rest.sqrt().datan2(half),
            };
            found = Some(match found {
                None => arc,
                Some(before) => before.with(&arc, same)?,
            });
        }
        found
    }
}

impl Arc {
    /// This arc followed by `next`, when that goes on around the same circle.
    fn with(self, next: &Arc, same: f64) -> Option<Arc> {
        // The centres carry the rounding of flat arcs, whose centre is far away.
        let least = self.angle.min(next.angle);
        let flat = 1.0 + 1.0 / (least * least);
        let one = norm(sub(self.centre, next.centre)) <= same * flat
            && norm(cross(self.axis, next.axis)) <= ANGLE
            && dot(self.axis, next.axis) > 0.0;
        one.then_some(Arc {
            angle: self.angle + next.angle,
            ..self
        })
    }
}

/// Two arcs that go on around one circle: one arc of evenly divided quadratic spans, or
/// the full circle.
fn arc(a: &Curve, b: &Curve, same: f64) -> Option<Curve> {
    let whole = a.as_arc(same)?.with(&b.as_arc(same)?, same)?;
    if whole.angle > TAU + ANGLE {
        return None;
    }
    let angle = whole.angle.min(TAU);
    let (start, end) = (*a.points().first()?, *b.points().last()?);
    let x = sub(start, whole.centre);
    let y = cross(whole.axis, x);
    let spans = (angle / FRAC_PI_2 - ANGLE).ceil().max(1.0) as usize;
    let step = angle / spans as f64;
    let w = (step / 2.0).dcos();
    let on = |t: f64, s: f64| add(add(whole.centre, x, s * t.dcos()), y, s * t.dsin());
    let t0 = a.knots[0];
    let radius = norm(x);
    let mut cvs = vec![start[0], start[1], start[2], 1.0];
    let mut knots = vec![t0, t0];
    for i in 0..spans {
        let t = step * i as f64;
        let m = on(t + step / 2.0, 1.0 / w);
        // The ends are the given ones, to the last bit.
        let q = if i + 1 == spans {
            end
        } else {
            on(t + step, 1.0)
        };
        cvs.extend([m[0] * w, m[1] * w, m[2] * w, w, q[0], q[1], q[2], 1.0]);
        knots.extend([t0 + radius * step * (i + 1) as f64; 2]);
    }
    Some(Curve {
        order: 3,
        knots,
        cvs,
        rational: true,
    })
}

/// `a` then `b` as one NURBS curve.
fn chain(a: &Curve, b: &Curve, same: f64) -> Option<Curve> {
    let p = a.order.max(b.order) - 1;
    let raised = |c: &Curve| -> Option<Curve> {
        if c.order == p + 1 {
            return Some(c.clone());
        }
        let (knots, cvs) =
            crate::curve_degree_approx::increase_degree(c.order, &c.knots, &c.cvs, p)?;
        Some(Curve {
            order: p + 1,
            knots,
            cvs,
            rational: c.rational,
        })
    };
    let (a, b) = (raised(a)?, raised(b)?);
    let rational = a.rational || b.rational;
    let speed = |c: &Curve, end: bool| -> Option<f64> {
        let n = c.nurbs()?;
        let (t0, t1) = n.domain();
        Some(norm(n.derivatives(if end { t1 } else { t0 })[1]))
    };
    let (va, vb) = (speed(&a, true)?, speed(&b, false)?);
    let scale = if va > 0.0 && vb > 0.0 { vb / va } else { 1.0 };
    let weight = a.cvs[a.cvs.len() - 1] / b.cvs[3];
    let (join, b0) = (a.knots[a.knots.len() - 1], b.knots[0]);
    let mut knots = a.knots;
    knots.extend(b.knots[p..].iter().map(|k| join + (k - b0) * scale));
    let mut cvs = a.cvs;
    cvs.extend(b.cvs[4..].iter().map(|x| x * weight));
    let mut moved = 0.0;
    while let Some(r) = crate::remove_knot::remove_knot(p + 1, &knots, &cvs, rational, join) {
        moved += r.deviation;
        if moved > same {
            break;
        }
        (knots, cvs) = (r.knots, r.cvs);
    }
    let out = Curve {
        order: p + 1,
        knots,
        cvs,
        rational,
    };
    out.nurbs().is_some().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poly(order: usize, points: &[P3]) -> Curve {
        let spans = points.len() + 1 - order;
        let mut knots = vec![0.0; order - 2];
        knots.extend((0..=spans).map(|k| k as f64));
        knots.extend(vec![spans as f64; order - 2]);
        Curve {
            order,
            knots,
            cvs: points
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            rational: false,
        }
    }

    /// The arc about (1, 2, 3) of radius 5 in the xy plane, `spans` spans from `from` over
    /// `step` each.
    fn circle(from: f64, step: f64, spans: usize) -> Curve {
        let w = (step / 2.0).dcos();
        let mut cvs = Vec::new();
        for i in 0..=2 * spans {
            let t = from + step / 2.0 * i as f64;
            let (r, w) = if i % 2 == 1 { (5.0 / w, w) } else { (5.0, 1.0) };
            cvs.extend([
                (1.0 + r * t.dcos()) * w,
                (2.0 + r * t.dsin()) * w,
                3.0 * w,
                w,
            ]);
        }
        Curve {
            order: 3,
            knots: (0..=spans).flat_map(|k| [k as f64; 2]).collect(),
            cvs,
            rational: true,
        }
    }

    fn point(c: &Curve, s: f64) -> P3 {
        let n = c.nurbs().unwrap();
        let (t0, t1) = n.domain();
        n.point(t0 + (t1 - t0) * s)
    }
    fn near(a: P3, b: P3) -> bool {
        norm(sub(a, b)) < 1e-9
    }
    /// Every point of `part` is on `whole`.
    fn covers(whole: &Curve, part: &Curve) -> bool {
        let n = whole.nurbs().unwrap();
        (0..=40).all(|i| {
            let p = point(part, f64::from(i) / 40.0);
            crate::nearest::search(&n, p, false).distance < 1e-9
        })
    }

    #[test]
    fn collinear_lines_give_one_line_whichever_ends_meet() {
        let (o, m, e) = ([1., 1., 1.], [3., 2., 3.], [7., 4., 7.]);
        for (a, b, from, to) in [
            ([o, m], [m, e], o, e),
            ([o, m], [e, m], o, e),
            ([m, o], [m, e], e, o),
            ([m, o], [e, m], e, o),
        ] {
            let c = merge(&poly(2, &a), &poly(2, &b)).unwrap();
            assert_eq!((c.order, c.points()), (2, vec![from, to]));
            assert_eq!(c.knots, [0.0, 9.0], "as long as both together");
        }
    }

    #[test]
    fn arcs_of_one_circle_give_one_arc() {
        // Uneven steps, 40 + 100 degrees, and a reversed second arc.
        let d = |x: f64| x.to_radians();
        let (a, b) = (circle(d(10.), d(40.), 1), circle(d(50.), d(50.), 2));
        for b in [b.clone(), b.reversed()] {
            let c = merge(&a, &b).unwrap();
            let arc = c.as_arc(1e-9).expect("one arc");
            assert!((arc.angle - d(140.)).abs() < 1e-12, "{}", arc.angle);
            assert!(near(arc.centre, [1., 2., 3.]) && near(arc.axis, [0., 0., 1.]));
            assert_eq!(c.cvs.len() / 4, 5, "two even spans");
            assert_eq!(c.points()[0], a.points()[0]);
            assert!(covers(&c, &a) && covers(&c, &b));
            let half = point(&c, 0.5);
            assert!(near(
                half,
                [1. + 5. * d(80.).dcos(), 2. + 5. * d(80.).dsin(), 3.]
            ));
        }
    }

    #[test]
    fn two_arcs_can_close_the_circle() {
        let d = |x: f64| x.to_radians();
        let c = merge(&circle(0., d(90.), 1), &circle(d(90.), d(90.), 3)).unwrap();
        assert_eq!(c.cvs.len() / 4, 9);
        assert!(near(point(&c, 0.0), point(&c, 1.0)));
        assert!(near(point(&c, 0.5), [-4., 2., 3.]));
    }

    #[test]
    fn arcs_of_two_circles_stay_two_shapes_in_one_curve() {
        let d = |x: f64| x.to_radians();
        let a = circle(0., d(90.), 1);
        // Turned over about its end tangent: an S.
        let mut b = circle(d(90.), d(60.), 1);
        b.cvs.chunks_mut(4).for_each(|h| h[1] = 14.0 * h[3] - h[1]);
        let c = merge(&a, &b).unwrap();
        assert!(c.as_arc(1e-9).is_none());
        assert!(covers(&c, &a) && covers(&c, &b));
    }

    /// Rational curves whose meeting ends carry different weights (each curve's homogeneous
    /// points scaled as a whole, so its shape is unchanged): the second curve is re-weighted
    /// to the first's end weight, or the joined curve would leave both shapes.
    #[test]
    fn rational_curves_with_different_end_weights_keep_their_shapes() {
        let d = |x: f64| x.to_radians();
        let mut a = circle(0., d(90.), 1);
        a.cvs.iter_mut().for_each(|x| *x *= 0.5);
        let mut b = circle(d(90.), d(60.), 1);
        b.cvs.chunks_mut(4).for_each(|h| h[1] = 14.0 * h[3] - h[1]);
        b.cvs.iter_mut().for_each(|x| *x *= 3.0);
        let c = merge(&a, &b).unwrap();
        assert!(c.rational);
        assert!(covers(&c, &a) && covers(&c, &b));
        assert!(near(point(&c, 0.0), point(&a, 0.0)) && near(point(&c, 1.0), point(&b, 1.0)));
    }

    #[test]
    fn a_curve_cut_in_two_comes_back() {
        let whole = Curve {
            knots: vec![0., 0., 0., 1., 2.5, 4., 4., 4.],
            ..poly(
                4,
                &[
                    [0., 0., 0.],
                    [1., 5., 0.],
                    [4., 5., 2.],
                    [6., -1., 1.],
                    [9., 0., 0.],
                    [11., 4., 3.],
                ],
            )
        };
        for cut in [1.7, 1.0] {
            let part = |a, b| {
                let (knots, cvs) =
                    crate::nurbs_trim::trimmed(4, false, &whole.knots, &whole.cvs, a, b).unwrap();
                Curve {
                    knots,
                    cvs,
                    ..whole.clone()
                }
            };
            let mut second = part(cut, 4.0);
            // Its own parameters, three times as fast.
            second.knots.iter_mut().for_each(|k| *k = *k / 3.0 + 7.0);
            let c = merge(&part(0.0, cut), &second).unwrap();
            let close = |a: &[f64], b: &[f64]| {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
            };
            // A knot that is needed stays: at 1.0 the whole curve has one itself.
            assert!(close(&c.knots, &whole.knots), "{cut}: {:?}", c.knots);
            assert!(close(&c.cvs, &whole.cvs), "{cut}: {:?}", c.cvs);
        }
    }

    #[test]
    fn a_line_and_an_arc_keep_both_shapes() {
        let a = circle(0., FRAC_PI_2, 1);
        let line = poly(2, &[[1., 7., 3.], [-3., 7., 3.]]);
        let c = merge(&line, &a).unwrap();
        assert_eq!((c.order, c.rational), (3, true));
        assert!(covers(&c, &a) && covers(&c, &line));
        // The line runs the way it did.
        assert!(near(point(&c, 1.0), [-3., 7., 3.]));
    }

    /// Knots that go on past the domain: the curve runs from (1, 0) to (2, 1), not from its
    /// first control point to its last.
    #[test]
    fn a_curve_meets_at_its_ends_not_at_its_control_points() {
        let a = Curve {
            order: 3,
            knots: vec![0.0, 1.0, 2.0, 3.0],
            cvs: vec![0., 0., 0., 1., 2., 0., 0., 1., 2., 2., 0., 1.],
            rational: false,
        };
        let line = |y: f64| Curve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![2., y, 0., 1., 2., y + 2.0, 0., 1.],
            rational: false,
        };
        let points = merge(&a, &line(1.0)).unwrap().points();
        assert_eq!(points[0], [1.0, 0.0, 0.0]);
        assert_eq!(points[points.len() - 1], [2.0, 3.0, 0.0]);
        assert!(matches!(merge(&a, &line(2.0)), Err(Refused::Apart(d)) if (d - 1.0).abs() < 1e-12));
    }

    #[test]
    fn gaps_corners_and_closed_curves_are_refused() {
        let a = poly(2, &[[0., 0., 0.], [4., 0., 0.]]);
        let b = |p: P3, q: P3| merge(&a, &poly(2, &[p, q]));
        assert_eq!(
            b([4.001, 0., 0.], [9., 0., 0.]).map_err(|e| match e {
                Refused::Apart(d) => (d * 1e6).round(),
                e => panic!("{e:?}"),
            }),
            Err(1000.0)
        );
        for (to, turn) in [([4., 3., 0.], 90.0), ([1., 0., 0.], 180.0)] {
            match b([4., 0., 0.], to) {
                Err(Refused::Corner(d)) => assert!((d - turn).abs() < 1e-9, "{d}"),
                r => panic!("{r:?}"),
            }
        }
        let ring = circle(0., FRAC_PI_2, 4);
        assert_eq!(merge(&a, &ring), Err(Refused::Closed));
        assert_eq!(merge(&ring, &a), Err(Refused::Closed));
        let bad = Curve {
            knots: vec![0.0],
            ..a.clone()
        };
        assert_eq!(merge(&a, &bad), Err(Refused::Invalid));
    }

    /// Tolerance: a gap up to it merges, the second curve's end moved onto the first's; a
    /// wider one is still refused.
    #[test]
    fn a_gap_within_the_tolerance_merges() {
        let a = poly(2, &[[0., 0., 0.], [4., 0., 0.]]);
        let b = poly(2, &[[4.001, 0., 0.], [9., 0., 0.]]);
        let o = Options {
            tolerance: 0.01,
            corners: false,
        };
        let c = merge_with(&a, &b, &o).unwrap();
        assert!(near(point(&c, 0.0), [0., 0., 0.]) && near(point(&c, 1.0), [9., 0., 0.]));
        assert!(near(point(&c, 4.0 / 9.0), [4., 0., 0.]), "{c:?}");
        let tight = Options {
            tolerance: 0.0005,
            ..o
        };
        assert!(matches!(merge_with(&a, &b, &tight), Err(Refused::Apart(_))));
    }

    /// Roundness 0: a corner joins as a kink, the shape exactly the two curves'.
    #[test]
    fn roundness_zero_joins_a_corner_as_it_is() {
        let a = poly(2, &[[0., 0., 0.], [4., 0., 0.]]);
        let b = poly(2, &[[4., 0., 0.], [4., 3., 0.]]);
        let o = Options {
            tolerance: 0.0,
            corners: true,
        };
        let c = merge_with(&a, &b, &o).unwrap();
        assert_eq!(c.points(), vec![[0., 0., 0.], [4., 0., 0.], [4., 3., 0.]]);
        assert_eq!(c.order, 2);
        assert!(matches!(merge(&a, &b), Err(Refused::Corner(_))));
    }

    /// Three or more curves end to end, in any order and direction, become one.
    #[test]
    fn a_chain_of_curves_merges_into_one() {
        let pieces = [
            poly(2, &[[4., 0., 0.], [4., 3., 0.]]),
            poly(2, &[[0., 0., 0.], [4., 0., 0.]]),
            poly(2, &[[0., 3., 0.], [4., 3., 0.]]),
            poly(2, &[[-5., 3., 0.], [0., 3., 0.]]),
        ];
        let o = Options {
            tolerance: 0.0,
            corners: true,
        };
        let c = merge_all(&pieces, &o).unwrap();
        let mut ends = [point(&c, 0.0), point(&c, 1.0)];
        ends.sort_by(|p, q| p[0].total_cmp(&q[0]));
        assert!(
            near(ends[0], [-5., 3., 0.]) && near(ends[1], [0., 0., 0.]),
            "{c:?}"
        );
        // The two collinear pieces along y = 3 are one span; the corners stay.
        assert_eq!(c.points().len(), 4, "{:?}", c.points());
        let apart = [pieces[1].clone(), poly(2, &[[9., 9., 0.], [9., 10., 0.]])];
        assert!(matches!(merge_all(&apart, &o), Err(Refused::Apart(_))));
    }

    /// Two curves that meet at both ends, once smoothly: joined there.
    #[test]
    fn a_ring_is_joined_where_it_is_smooth() {
        let a = circle(0., FRAC_PI_2, 1);
        let b = poly(
            4,
            &[[1., 7., 3.], [-3., 7., 3.], [6., -8., 3.], [6., 2., 3.]],
        );
        // At (6, 2) the arc starts upward and the cubic arrives upward: smooth. At (1, 7)
        // both run in -x: smooth too. Bend the first end to leave one.
        let mut bent = b.clone();
        bent.cvs[4..7].copy_from_slice(&[1., 9., 3.]);
        let c = merge(&a, &bent).unwrap();
        assert!(near(point(&c, 0.0), [1., 7., 3.]) && near(point(&c, 1.0), [1., 7., 3.]));
        // The curve crosses itself, so compare by parameter: the cubic's domain is [0, 1].
        let (n, end) = (c.nurbs().unwrap(), c.knots[c.knots.len() - 1]);
        for i in 0..=20 {
            let s = f64::from(i) / 20.0;
            assert!(near(n.point(s), point(&bent, s)));
            assert!(
                crate::nearest::search(&a.nurbs().unwrap(), n.point(1.0 + (end - 1.0) * s), false)
                    .distance
                    < 1e-9
            );
        }
    }
}
