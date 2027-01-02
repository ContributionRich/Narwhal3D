//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Match`: the end of a NURBS curve moved so that it continues another curve with
//! position, tangency or curvature continuity. Only control points next to that end move,
//! by the end-derivative formulas of a (rational) B-spline; nothing is fitted, and the
//! degree and the weights stay.
//!
//! OURS:
//! * Tangency keeps the distance from the end control point to the next one; Curvature
//!   keeps how far the third one lies along the tangent.
//! * The other end keeps the asked continuity. Where the curve has too few control points
//!   for both ends, knots are added first (the same curve, exactly), each in the middle of
//!   the widest span.
//! * A curve of several smooth pieces (an arc of more than a quarter turn, a joined curve)
//!   is changed in its first piece only, which keeps the continuity it had at the joint.
//! * The average of two ends: the middle of the points, of the directions and of the
//!   curvature vectors.

use crate::nearest::Nurbs;
use crate::nurbs_trim::{self, reversed};
use crate::single_span::insert_knot_once;

type P3 = [f64; 3];

/// A NURBS curve as openNURBS stores it: `cvs` are `x*w, y*w, z*w, w`.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub order: usize,
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// The continuity made at the matched end, or kept at the other one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Continuity {
    Position,
    Tangency,
    Curvature,
}

impl Continuity {
    /// The control points that decide it.
    fn points(self) -> usize {
        self as usize + 1
    }
}

/// A curve's end: its point, the unit direction from it INTO the curve, and the curvature
/// vector there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct End {
    pub point: P3,
    pub into: P3,
    pub curvature: P3,
}

/// Why a curve cannot be matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not a NURBS curve.
    Invalid,
    /// The curve it is matched to has no direction at its end.
    TargetDirection,
    /// The first two control points of the curve coincide.
    Direction,
    /// Curvature needs degree 2 or more.
    Degree,
    /// A line or polyline with too few points to keep its other end; a knot would only add
    /// a corner.
    Straight,
    /// The two ends point the same way, so there is no direction between them.
    Opposed,
}

/// A matched curve and how many knots were added to it first.
#[derive(Clone, Debug, PartialEq)]
pub struct Matched {
    pub curve: Curve,
    pub added: usize,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn mul(a: P3, k: f64) -> P3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// `a` without its part along the unit vector `t`.
fn across(a: P3, t: P3) -> P3 {
    sub(a, mul(t, dot(a, t)))
}

impl Curve {
    fn view(&self) -> Option<Nurbs<'_>> {
        Nurbs::new(self.order, &self.knots, &self.cvs, self.rational)
    }

    fn count(&self) -> usize {
        self.cvs.len() / 4
    }

    fn point(&self, i: usize) -> P3 {
        let h = &self.cvs[4 * i..4 * i + 4];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }

    fn weight(&self, i: usize) -> f64 {
        self.cvs[4 * i + 3]
    }

    /// Control point `i` moved to `q`, its weight kept.
    fn set(&mut self, i: usize, q: P3) {
        let w = self.weight(i);
        self.cvs[4 * i..4 * i + 3].copy_from_slice(&mul(q, w));
    }

    fn reversed(&self) -> Self {
        let (knots, cvs) = reversed(&self.knots, &self.cvs);
        Self {
            knots,
            cvs,
            ..*self
        }
    }

    /// The same curve with its end control points on its ends.
    fn clamped(&self) -> Self {
        let (p, n) = (self.order - 1, self.knots.len());
        if self.knots[0] == self.knots[p - 1] && self.knots[n - p] == self.knots[n - 1] {
            return self.clone();
        }
        let mut c = nurbs_trim::Curve {
            order: self.order,
            rational: self.rational,
            knots: self.knots.clone(),
            cvs: self.cvs.clone(),
        };
        c.clamp_ends();
        Self {
            knots: c.knots,
            cvs: c.cvs,
            ..*self
        }
    }

    /// The curve up to its first joint (an interior knot of full multiplicity) and the
    /// rest, for degree 2 and more.
    fn first_piece(&self) -> Option<(Self, Self)> {
        let p = self.order - 1;
        if p < 2 {
            return None;
        }
        let at = (p..self.count() - 1).find(|&i| self.knots[i] == self.knots[i + p - 1])?;
        let part = |knots: &[f64], cvs: &[f64]| Self {
            knots: knots.to_vec(),
            cvs: cvs.to_vec(),
            ..*self
        };
        Some((
            part(&self.knots[..at + p], &self.cvs[..4 * (at + 1)]),
            part(&self.knots[at..], &self.cvs[4 * at..]),
        ))
    }

    /// A knot in the middle of the widest span.
    fn add_knot(&mut self) {
        let k = &self.knots;
        let widest = (1..k.len())
            .max_by(|&i, &j| (k[i] - k[i - 1]).total_cmp(&(k[j] - k[j - 1])))
            .expect("two knots or more");
        let u = 0.5 * (k[widest - 1] + k[widest]);
        let mut full = vec![k[0]];
        full.extend_from_slice(k);
        full.push(k[k.len() - 1]);
        let mut cvs: Vec<[f64; 4]> = self
            .cvs
            .chunks_exact(4)
            .map(|h| [h[0], h[1], h[2], h[3]])
            .collect();
        insert_knot_once(self.order - 1, &mut full, &mut cvs, u);
        self.knots = full[1..full.len() - 1].to_vec();
        self.cvs = cvs.concat();
    }
}

/// The end of `c` at its start or its end.
pub fn end(c: &Curve, at_start: bool) -> Result<End, Refusal> {
    let n = c.view().ok_or(Refusal::Invalid)?;
    let (a, b) = n.domain();
    let [point, d1, d2] = n.derivatives(if at_start { a } else { b });
    let s = len(d1);
    if s <= 1e-14 {
        return Err(Refusal::TargetDirection);
    }
    let t = mul(d1, 1.0 / s);
    Ok(End {
        point,
        into: if at_start { t } else { mul(t, -1.0) },
        // The same for either direction along the curve.
        curvature: mul(across(d2, t), 1.0 / (s * s)),
    })
}

/// The continuity two pieces have where the first ends and the second starts.
fn joint(first: &Curve, rest: &Curve) -> Continuity {
    let (Ok(a), Ok(b)) = (end(first, false), end(rest, true)) else {
        return Continuity::Position;
    };
    // OURS: within a millionth of a radian and of the curvature.
    if len(add(a.into, b.into)) > 1e-6 {
        return Continuity::Position;
    }
    let (ka, kb) = (len(a.curvature), len(b.curvature));
    if len(sub(a.curvature, b.curvature)) > 1e-6 * ka.max(kb) {
        return Continuity::Tangency;
    }
    Continuity::Curvature
}

/// The end halfway between two ends that are to meet, as the first curve has to continue
/// it; [`turned`] gives it for the second.
pub fn average(a: &End, b: &End) -> Result<End, Refusal> {
    let s = sub(b.into, a.into);
    let l = len(s);
    if l <= 1e-6 {
        return Err(Refusal::Opposed);
    }
    let into = mul(s, 1.0 / l);
    Ok(End {
        point: mul(add(a.point, b.point), 0.5),
        into,
        curvature: across(mul(add(a.curvature, b.curvature), 0.5), into),
    })
}

/// The same place seen from the other side.
pub fn turned(e: &End) -> End {
    End {
        into: mul(e.into, -1.0),
        ..*e
    }
}

/// `c` with its start (`at_start`) or end moved so that it continues `target`, its other
/// end keeping `keep` (None: free to move where there is no other way).
pub fn match_end(
    c: &Curve,
    at_start: bool,
    target: &End,
    make: Continuity,
    keep: Option<Continuity>,
) -> Result<Matched, Refusal> {
    c.view().ok_or(Refusal::Invalid)?;
    let p = c.order - 1;
    if make == Continuity::Curvature && p < 2 {
        return Err(Refusal::Degree);
    }
    // The work is done at the start.
    let clamped = c.clamped();
    let w = if at_start {
        clamped
    } else {
        clamped.reversed()
    };
    let (mut w, rest) = match w.first_piece() {
        Some((first, rest)) => (first, Some(rest)),
        None => (w, None),
    };
    let keep = match &rest {
        Some(r) => Some(joint(&w, r)),
        None => keep,
    };
    let kept = keep.map_or(0, Continuity::points);
    let mut added = 0;
    if p == 1 {
        // Two points keep everything a straight end has.
        if w.count() < make.points() + kept.min(2) {
            return Err(Refusal::Straight);
        }
    } else {
        while w.count() < make.points() + kept {
            w.add_knot();
            added += 1;
        }
    }
    let (p0, p1) = (w.point(0), w.point(1));
    w.set(0, target.point);
    if make != Continuity::Position {
        // It leaves the joint away from the target.
        let t = mul(target.into, -1.0);
        let l1 = len(sub(p1, p0));
        if l1 <= 1e-14 {
            return Err(Refusal::Direction);
        }
        let q1 = add(target.point, mul(t, l1));
        w.set(1, q1);
        if make == Continuity::Curvature {
            // curvature = (p - 1) / p * h1 / h2 * w0 w2 / w1^2 * across(P2 - P1) / l1^2
            let (h1, h2) = (w.knots[p] - w.knots[p - 1], w.knots[p + 1] - w.knots[p - 1]);
            let weights = w.weight(1) * w.weight(1) / (w.weight(0) * w.weight(2));
            let k = p as f64 / (p - 1) as f64 * h2 / h1 * weights * l1 * l1;
            let along = dot(sub(w.point(2), q1), t);
            w.set(
                2,
                add(add(q1, mul(t, along)), mul(across(target.curvature, t), k)),
            );
        }
    }
    if let Some(r) = rest {
        w.knots.extend_from_slice(&r.knots[p..]);
        w.cvs.extend_from_slice(&r.cvs[4..]);
    }
    Ok(Matched {
        curve: if at_start { w } else { w.reversed() },
        added,
    })
}

#[cfg(test)]
mod tests {
    use super::Continuity::{Curvature, Position, Tangency};
    use super::*;

    const ALL: [Continuity; 3] = [Position, Tangency, Curvature];

    /// A clamped curve with uniform knots through `(x, y, z, weight)`.
    fn curve(degree: usize, points: &[[f64; 4]]) -> Curve {
        let n = points.len();
        let mut knots = vec![0.0; degree];
        knots.extend((1..n - degree).map(|i| i as f64));
        knots.extend(vec![(n - degree) as f64; degree]);
        Curve {
            order: degree + 1,
            knots,
            cvs: points
                .iter()
                .flat_map(|q| [q[0] * q[3], q[1] * q[3], q[2] * q[3], q[3]])
                .collect(),
            rational: points.iter().any(|q| q[3] != 1.0),
        }
    }

    /// An arc of radius `r` about the origin by quarter turns, from the x axis.
    fn arc(r: f64, quarters: usize) -> Curve {
        let (s, mut pts) = (0.5f64.sqrt(), vec![[r, 0.0, 0.0, 1.0]]);
        let axis = [[1.0, 0.0], [0.0, 1.0], [-1.0, 0.0], [0.0, -1.0]];
        for q in 0..quarters {
            let (a, b) = (axis[q % 4], axis[(q + 1) % 4]);
            pts.push([r * (a[0] + b[0]), r * (a[1] + b[1]), 0.0, s]);
            pts.push([r * b[0], r * b[1], 0.0, 1.0]);
        }
        let mut c = curve(2, &pts);
        c.knots = (0..=quarters).flat_map(|q| [q as f64, q as f64]).collect();
        c
    }

    fn target() -> Curve {
        curve(
            3,
            &[
                [12.0, 0.0, 1.0, 1.0],
                [14.0, 2.0, 0.5, 2.0],
                [15.0, 5.0, 0.0, 0.7],
                [15.0, 8.0, 0.0, 1.0],
            ],
        )
    }

    fn near(a: P3, b: P3, tol: f64) -> bool {
        len(sub(a, b)) <= tol
    }

    /// The continuity `e` has with the end `t` it was matched to.
    fn reached(e: &End, t: &End) -> Option<Continuity> {
        if !near(e.point, t.point, 1e-11) {
            return None;
        }
        if !near(e.into, mul(t.into, -1.0), 1e-9) {
            return Some(Position);
        }
        if !near(e.curvature, t.curvature, 1e-9) {
            return Some(Tangency);
        }
        Some(Curvature)
    }

    /// The same as the end of the same curve before.
    fn kept(e: &End, was: &End) -> Option<Continuity> {
        reached(e, &turned(was))
    }

    fn at(c: &Curve, t: f64) -> P3 {
        c.view().unwrap().point(t)
    }

    /// Every pair of continuities, both ends, polynomial and rational, degrees 2 to 5, as
    /// few control points as the degree allows and more: exactly what was asked at the
    /// joint, at least what was asked at the other end, and knots only where needed.
    #[test]
    fn every_pair_of_continuities_holds_at_both_ends() {
        let t = end(&target(), true).unwrap();
        let w = [1.0, 2.0, 0.5, 1.5, 0.8, 1.2, 3.0, 1.0, 0.9];
        for degree in 2..=5 {
            for n in degree + 1..=8 {
                for rational in [false, true] {
                    let pts: Vec<[f64; 4]> = (0..n)
                        .map(|i| {
                            let x = i as f64;
                            [
                                x * 1.5,
                                wave(x * 1.7),
                                0.3 * x * x % 1.1,
                                if rational { w[i] } else { 1.0 },
                            ]
                        })
                        .collect();
                    let c = curve(degree, &pts);
                    for at_start in [false, true] {
                        let far = end(&c, !at_start).unwrap();
                        for make in ALL {
                            for keep in [None, Some(Position), Some(Tangency), Some(Curvature)] {
                                let what = (degree, n, rational, at_start, make, keep);
                                let m = match_end(&c, at_start, &t, make, keep).unwrap();
                                let e = end(&m.curve, at_start).unwrap();
                                assert_eq!(reached(&e, &t), Some(make), "{what:?}");
                                let f = end(&m.curve, !at_start).unwrap();
                                assert!(kept(&f, &far) >= keep, "{what:?}");
                                let need = make.points() + keep.map_or(0, Continuity::points);
                                assert_eq!(m.added, need.saturating_sub(n), "{what:?}");
                                assert_eq!(m.curve.count(), n + m.added, "{what:?}");
                                assert_eq!(m.curve.order, c.order);
                                assert_eq!(m.curve.rational, c.rational);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Some smooth up and down.
    fn wave(x: f64) -> f64 {
        let x = x % 2.0;
        if x < 1.0 {
            4.0 * x * (1.0 - x)
        } else {
            -4.0 * (x - 1.0) * (2.0 - x)
        }
    }

    /// Only the control points that decide the joint move, and the other ones stay to the
    /// last bit when no knot is added.
    #[test]
    fn the_other_control_points_stay() {
        let pts: Vec<[f64; 4]> = (0..7)
            .map(|i| [i as f64, (i % 3) as f64, 0.0, 1.0])
            .collect();
        let c = curve(3, &pts);
        let t = end(&target(), true).unwrap();
        for make in ALL {
            let m = match_end(&c, false, &t, make, Some(Position)).unwrap();
            assert_eq!((m.added, &m.curve.knots), (0, &c.knots));
            let still = 4 * (7 - make.points());
            assert_eq!(m.curve.cvs[..still], c.cvs[..still], "{make:?}");
            // Tangency keeps the length of the last leg.
            if make != Position {
                let leg = |c: &Curve| len(sub(c.point(6), c.point(5)));
                assert!((leg(&m.curve) - leg(&c)).abs() < 1e-12);
            }
        }
    }

    /// Adding knots changes nothing by itself: a curve matched to its own continuation
    /// stays as it is, everywhere.
    #[test]
    fn added_knots_keep_the_shape() {
        let c = curve(
            3,
            &[
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 2.0, 0.0, 2.0],
                [3.0, 2.0, 1.0, 0.5],
                [4.0, 0.0, 0.0, 1.0],
            ],
        );
        for at_start in [false, true] {
            let own = turned(&end(&c, at_start).unwrap());
            let m = match_end(&c, at_start, &own, Curvature, Some(Curvature)).unwrap();
            assert_eq!(m.added, 2);
            for i in 0..=20 {
                let t = i as f64 / 20.0;
                assert!(near(at(&m.curve, t), at(&c, t), 1e-12), "{at_start} {t}");
            }
        }
    }

    /// An arc of three quarters keeps its other two quarters, and stays smooth where they
    /// start, whatever is asked at its other end.
    #[test]
    fn a_long_arc_changes_in_its_last_quarter_only() {
        let c = arc(5.0, 3);
        let t = end(&target(), true).unwrap();
        for make in ALL {
            for keep in [None, Some(Curvature)] {
                let m = match_end(&c, false, &t, make, keep).unwrap();
                assert_eq!(reached(&end(&m.curve, false).unwrap(), &t), Some(make));
                for i in 0..=20 {
                    let u = i as f64 / 10.0;
                    let q = at(&m.curve, u);
                    assert!(near(q, at(&c, u), 1e-12), "{make:?} {u}");
                    assert!((len(q) - 5.0).abs() < 1e-12);
                }
                // The joint at 2 keeps its direction and curvature on the changed side.
                let back = m.curve.reversed();
                let (first, rest) = back.first_piece().unwrap();
                assert_eq!(joint(&first, &rest), Curvature, "{make:?}");
            }
        }
        // A corner only has to stay a corner: no knots for it.
        let mut bent = arc(5.0, 2);
        bent.cvs[4 * 3 + 1] += 3.0;
        let m = match_end(&bent, false, &t, Tangency, None).unwrap();
        assert_eq!(m.added, 0);
        assert!(near(m.curve.point(2), bent.point(2), 0.0));
        // Smooth but with a jump in curvature: two points of the piece stay.
        let mut jump = arc(5.0, 2);
        jump.cvs[4 * 4 + 1] -= 3.0;
        let m = match_end(&jump, false, &t, Tangency, None).unwrap();
        assert_eq!(m.added, 1);
    }

    /// An end whose knots are not clamped is clamped first, without a change of shape.
    #[test]
    fn unclamped_ends_are_clamped_first() {
        let mut c = curve(
            3,
            &[
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 2.0, 0.0, 1.0],
                [3.0, 2.0, 1.0, 1.0],
                [4.0, 0.0, 0.0, 1.0],
                [6.0, 0.0, 0.0, 1.0],
                [7.0, 1.0, 0.0, 1.0],
                [8.0, 3.0, 0.0, 1.0],
            ],
        );
        c.knots = (0..9).map(f64::from).collect();
        let (was, t) = (end(&c, true).unwrap(), end(&target(), true).unwrap());
        let m = match_end(&c, false, &t, Curvature, Some(Curvature)).unwrap();
        assert_eq!(reached(&end(&m.curve, false).unwrap(), &t), Some(Curvature));
        assert_eq!(kept(&end(&m.curve, true).unwrap(), &was), Some(Curvature));
        assert!(near(at(&m.curve, 2.5), at(&c, 2.5), 1e-12));
    }

    #[test]
    fn both_ends_meet_halfway() {
        let a = curve(
            3,
            &[
                [0.0, 0.0, 0.0, 1.0],
                [3.0, 1.0, 0.0, 1.0],
                [6.0, -1.0, 0.0, 1.0],
                [9.0, 2.0, 0.0, 1.0],
                [11.0, 1.0, 0.0, 1.0],
            ],
        );
        let b = target();
        let (ea, eb) = (end(&a, false).unwrap(), end(&b, true).unwrap());
        let mid = average(&ea, &eb).unwrap();
        assert!(near(mid.point, [11.5, 0.5, 0.5], 1e-12));
        // The same angle to both, and across the direction.
        let (da, db) = (-dot(mid.into, ea.into), dot(mid.into, eb.into));
        assert!((da - db).abs() < 1e-12 && da > 0.5, "{da} {db}");
        assert!(dot(mid.curvature, mid.into).abs() < 1e-12);
        let half = across(mul(add(ea.curvature, eb.curvature), 0.5), mid.into);
        assert!(near(mid.curvature, half, 1e-12));
        let ma = match_end(&a, false, &mid, Curvature, Some(Position)).unwrap();
        let mb = match_end(&b, true, &turned(&mid), Curvature, Some(Position)).unwrap();
        let (fa, fb) = (
            end(&ma.curve, false).unwrap(),
            end(&mb.curve, true).unwrap(),
        );
        assert_eq!(reached(&fa, &fb), Some(Curvature));
        assert!(near(fa.point, mid.point, 1e-12));
        // Two ends side by side that point the same way have no direction between them.
        assert_eq!(average(&eb, &eb), Err(Refusal::Opposed));
    }

    #[test]
    fn what_cannot_be_matched_says_why() {
        let t = end(&target(), true).unwrap();
        let line = curve(1, &[[0.0, 0.0, 0.0, 1.0], [5.0, 0.0, 0.0, 1.0]]);
        let go = |c: &Curve, make, keep| match_end(c, false, &t, make, keep);
        assert_eq!(go(&line, Curvature, None), Err(Refusal::Degree));
        assert_eq!(
            go(&line, Tangency, Some(Position)),
            Err(Refusal::Straight),
            "a knot would add a corner"
        );
        assert_eq!(go(&line, Position, Some(Tangency)), Err(Refusal::Straight));
        // Its end alone can move, and without a fixed end the whole line goes along.
        let m = go(&line, Position, Some(Position)).unwrap();
        assert_eq!(m.curve.point(0), [0.0; 3]);
        let m = go(&line, Tangency, None).unwrap();
        assert!((len(sub(m.curve.point(1), m.curve.point(0))) - 5.0).abs() < 1e-12);
        // A polyline's last leg turns; two points keep a straight other end.
        let poly = curve(
            1,
            &[
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 1.0, 0.0, 1.0],
                [2.0, 0.0, 0.0, 1.0],
                [4.0, 0.0, 0.0, 1.0],
            ],
        );
        let m = go(&poly, Tangency, Some(Curvature)).unwrap();
        assert_eq!(m.curve.cvs[..8], poly.cvs[..8]);
        let mut dull = curve(
            3,
            &[
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 1.0, 0.0, 1.0],
                [2.0, 0.0, 0.0, 1.0],
                [2.0, 0.0, 0.0, 1.0],
            ],
        );
        assert_eq!(go(&dull, Tangency, None), Err(Refusal::Direction));
        assert!(go(&dull, Position, None).is_ok());
        assert_eq!(end(&dull, false), Err(Refusal::TargetDirection));
        dull.knots.pop();
        assert_eq!(go(&dull, Position, None), Err(Refusal::Invalid));
        assert_eq!(end(&dull, false), Err(Refusal::Invalid));
    }
}
