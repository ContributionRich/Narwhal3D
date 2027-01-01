// SPDX-License-Identifier: GPL-3.0-or-later
//! The curves that hang together end to end with one curve (`SelChain`, #1393).
//!
//! Two ends meet when they are no further apart than the tolerance given. With a largest
//! turn, the walk also has to go on in the same direction there, by the exact end tangents.
//! Where several curves meet at one point, every one that fits is followed (OURS).
//!
//! A closed curve has no ends, so nothing hangs on it.

use crate::detmath::DetMath;
use crate::merge_curves::Curve;

type P3 = [f64; 3];

/// Points this close, times the size of the coordinates when that is above 1, are one point.
const SAME: f64 = 1e-12;

/// The two ends of an open curve: start, then end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ends {
    pub points: [P3; 2],
    /// Unit tangents, both the way the curve runs.
    pub tangents: [P3; 2],
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn dist(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

impl Ends {
    /// `None` for a closed curve, one without length and one with invalid data.
    pub fn of(curve: &Curve) -> Option<Self> {
        let points = curve.clamped()?.points();
        let (first, last) = (points[0], points[points.len() - 1]);
        let size = first
            .iter()
            .chain(&last)
            .fold(1.0f64, |m, x| m.max(x.abs()));
        let same = |a: P3, b: P3| dist(a, b) <= SAME * size;
        if same(first, last) {
            return None;
        }
        // The curve leaves an end toward the first control point that is not on it.
        let start = *points.iter().find(|p| !same(**p, first))?;
        let end = *points.iter().rev().find(|p| !same(**p, last))?;
        let unit = |a: P3, b: P3| sub(b, a).map(|x| x / dist(a, b));
        Some(Self {
            points: [first, last],
            tangents: [unit(first, start), unit(end, last)],
        })
    }

    /// The direction out of the curve at `end` (0 or 1).
    fn out(&self, end: usize) -> P3 {
        self.tangents[end].map(|x| if end == 0 { -x } else { x })
    }
}

/// The chain through `seed`, `seed` included, in ascending order. `None` in `curves` is a
/// curve that cannot be part of one. `leave` says whether to go on from the start and from
/// the end of `seed`. `turn` is the largest angle (radians) between two curves where they
/// meet; without it corners are passed.
pub fn chain(
    curves: &[Option<Ends>],
    seed: usize,
    tolerance: f64,
    turn: Option<f64>,
    leave: [bool; 2],
) -> Vec<usize> {
    // Every end in the order of x, to look near a point only.
    let mut near: Vec<(f64, usize, usize)> = curves
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.map(|c| (i, c)))
        .flat_map(|(i, c)| [0, 1].map(|e| (c.points[e][0], i, e)))
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let smooth = |a: P3, b: P3| {
        turn.is_none_or(|t| {
            let d = dot(a, b);
            // The sine of the angle, from the part of `b` across `a`.
            let across = [0, 1, 2].map(|k| b[k] - d * a[k]);
            d > 0.0 && dot(across, across).sqrt() <= t.dsin() + SAME
        })
    };
    let mut member = vec![false; curves.len()];
    let mut left = vec![[false; 2]; curves.len()];
    if seed < curves.len() {
        member[seed] = true;
        left[seed] = [true; 2];
    }
    let mut todo: Vec<(usize, usize)> = (0..2).filter(|e| leave[*e]).map(|e| (seed, e)).collect();
    while let Some((i, end)) = todo.pop() {
        let Some(c) = curves.get(i).copied().flatten() else {
            continue;
        };
        let p = c.points[end];
        let from = near.partition_point(|n| n.0 < p[0] - tolerance);
        for &(x, j, e) in &near[from..] {
            if x > p[0] + tolerance {
                break;
            }
            let Some(other) = curves[j] else { continue };
            // Into the other curve is against the direction out of it.
            let on = other.out(e).map(|x| -x);
            if j == i || dist(other.points[e], p) > tolerance || !smooth(c.out(end), on) {
                continue;
            }
            member[j] = true;
            if !std::mem::replace(&mut left[j][1 - e], true) {
                todo.push((j, 1 - e));
            }
        }
    }
    (0..curves.len()).filter(|i| member[*i]).collect()
}

/// Two ways on from one end that differ less than this (in the cosine of the turn) are a fork.
const FORK: f64 = 1e-3;

/// `seed` and the curves that go on from it one after the other, `seed` first: a path, where
/// [`chain`] takes every branch. Where several curves go on, the path takes the straightest;
/// it ends where two are equally straight. The other arguments are those of [`chain`].
pub fn path(
    curves: &[Option<Ends>],
    seed: usize,
    tolerance: f64,
    turn: Option<f64>,
    leave: [bool; 2],
) -> Vec<usize> {
    let least = turn.map_or(-1.0, |t| t.dcos() - SAME);
    let mut found = vec![seed];
    for first in [1, 0].into_iter().filter(|e| leave[*e]) {
        let (mut at, mut end) = (seed, first);
        while let Some(c) = curves.get(at).copied().flatten() {
            let mut ways: Vec<(f64, usize, usize)> = curves
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != at)
                .filter_map(|(j, c)| c.map(|c| (j, c)))
                .flat_map(|(j, other)| [0, 1].map(|e| (j, e, other)))
                .filter(|(_, e, other)| dist(other.points[*e], c.points[end]) <= tolerance)
                .map(|(j, e, other)| (-dot(c.out(end), other.out(e)), j, e))
                .filter(|way| way.0 >= least)
                .collect();
            ways.sort_by(|a, b| b.0.total_cmp(&a.0));
            let Some(&(straight, j, e)) = ways.first() else {
                break;
            };
            if found.contains(&j) || ways.get(1).is_some_and(|w| straight - w.0 < FORK) {
                break;
            }
            found.push(j);
            (at, end) = (j, 1 - e);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_1_SQRT_2;

    fn polyline(points: &[P3]) -> Curve {
        Curve {
            order: 2,
            knots: (0..points.len()).map(|k| k as f64).collect(),
            cvs: points
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            rational: false,
        }
    }

    fn line(a: [f64; 2], b: [f64; 2]) -> Option<Ends> {
        Ends::of(&polyline(&[[a[0], a[1], 0.0], [b[0], b[1], 0.0]]))
    }

    const TOL: f64 = 0.01;
    const BOTH: [bool; 2] = [true, true];
    const DEGREE: f64 = std::f64::consts::PI / 180.0;

    #[test]
    fn the_chain_ends_at_a_gap() {
        // The second runs the other way; the fourth starts 0.02 further on.
        let c = [
            line([0., 0.], [1., 0.]),
            line([2., 1.], [1., 0.]),
            line([2., 1.], [3., 1.]),
            line([3.02, 1.], [4., 1.]),
        ];
        for seed in 0..3 {
            assert_eq!(chain(&c, seed, TOL, None, BOTH), [0, 1, 2]);
        }
        assert_eq!(chain(&c, 3, TOL, None, BOTH), [3]);
        assert_eq!(chain(&c, 0, 0.03, None, BOTH), [0, 1, 2, 3]);
        // As near in x, but not in y.
        let c = [line([0., 0.], [1., 0.]), line([1., 0.5], [2., 0.5])];
        assert_eq!(chain(&c, 0, TOL, None, BOTH), [0]);
    }

    #[test]
    fn tangency_ends_at_a_corner() {
        // Straight on, straight on in the other direction, a corner, a hairpin.
        let c = [
            line([0., 0.], [1., 0.]),
            line([1., 0.], [2., 0.]),
            line([3., 0.], [2., 0.]),
            line([3., 0.], [3., 1.]),
            line([0., 0.], [0.5, 0.]),
        ];
        assert_eq!(chain(&c, 1, TOL, Some(DEGREE), BOTH), [0, 1, 2]);
        assert_eq!(chain(&c, 1, TOL, None, BOTH), [0, 1, 2, 3, 4]);
        // The turn allowed is the one given.
        let bent = [line([0., 0.], [1., 0.]), line([1., 0.], [2., 0.1])];
        assert_eq!(chain(&bent, 0, TOL, Some(DEGREE), BOTH), [0]);
        assert_eq!(chain(&bent, 0, TOL, Some(6.0 * DEGREE), BOTH), [0, 1]);
    }

    #[test]
    fn one_direction_leaves_one_end() {
        let c = [
            line([0., 0.], [1., 0.]),
            line([1., 0.], [2., 0.]),
            line([2., 0.], [3., 0.]),
        ];
        assert_eq!(chain(&c, 1, TOL, None, [false, true]), [1, 2]);
        assert_eq!(chain(&c, 1, TOL, None, [true, false]), [0, 1]);
        assert_eq!(chain(&c, 1, TOL, None, [false, false]), [1]);
        // Round a loop, but not on through the first curve to what hangs on its start.
        let c = [
            line([0., 0.], [1., 0.]),
            line([1., 0.], [1., 1.]),
            line([1., 1.], [0., 0.]),
            line([1., 0.], [9., 0.]),
        ];
        assert_eq!(chain(&c, 2, TOL, None, [false, true]), [0, 1, 2, 3]);
        let c = [
            line([0., 0.], [1., 0.]),
            line([1., 0.], [2., 0.]),
            line([-1., 0.], [0., 0.]),
        ];
        assert_eq!(chain(&c, 0, TOL, None, [false, true]), [0, 1]);
        // A loop that comes back to the end it left by does not go on through the first curve.
        let c = [
            line([0., 0.], [1., 0.]),
            line([1., 0.], [2., 0.]),
            line([2., 0.], [2., 1.]),
            line([2., 1.], [1., 0.]),
            line([-1., 0.], [0., 0.]),
        ];
        assert_eq!(chain(&c, 0, TOL, None, [false, true]), [0, 1, 2, 3]);
    }

    /// Every curve at a branch, and round a ring without end.
    #[test]
    fn branches_and_rings() {
        let c = [
            line([0., 0.], [1., 0.]),
            line([1., 0.], [2., 1.]),
            line([2., -1.], [1., 0.]),
            line([2., 1.], [2., -1.]),
        ];
        assert_eq!(chain(&c, 0, TOL, None, BOTH), [0, 1, 2, 3]);
    }

    /// The tangents are those of the curve, not of its chord: a quarter circle, one with its
    /// first control point twice, and a periodic knot vector.
    #[test]
    fn ends_of_curves() {
        let w = FRAC_1_SQRT_2;
        let arc = Curve {
            order: 3,
            knots: vec![0., 0., 1., 1.],
            cvs: vec![1., 0., 0., 1., w, w, 0., w, 0., 1., 0., 1.],
            rational: true,
        };
        let e = Ends::of(&arc).unwrap();
        assert_eq!(e.points, [[1., 0., 0.], [0., 1., 0.]]);
        assert!(dist(e.tangents[0], [0., 1., 0.]) < 1e-15);
        assert!(dist(e.tangents[1], [-1., 0., 0.]) < 1e-15);
        let twice = Curve {
            order: 4,
            knots: vec![0., 0., 0., 1., 1., 1.],
            cvs: vec![
                0., 0., 0., 1., 0., 0., 0., 1., 0., 2., 0., 1., 5., 5., 0., 1.,
            ],
            rational: false,
        };
        assert_eq!(Ends::of(&twice).unwrap().tangents[0], [0., 1., 0.]);
        // Knots that go on past the domain: the ends are not control points.
        let open = Curve {
            order: 3,
            knots: vec![0., 1., 2., 3.],
            cvs: vec![0., 0., 0., 1., 2., 0., 0., 1., 2., 2., 0., 1.],
            rational: false,
        };
        let e = Ends::of(&open).unwrap();
        assert_eq!(e.points, [[1., 0., 0.], [2., 1., 0.]]);
        assert_eq!(e.tangents, [[1., 0., 0.], [0., 1., 0.]]);
        let ring = polyline(&[[0.; 3], [1., 0., 0.], [1., 1., 0.], [0.; 3]]);
        assert_eq!(Ends::of(&ring), None);
        assert_eq!(Ends::of(&polyline(&[[2.; 3], [2.; 3]])), None);
        // A curve without ends is a chain of its own and joins none.
        let c = [line([0., 0.], [1., 0.]), None];
        assert_eq!(chain(&c, 1, TOL, None, BOTH), [1]);
        assert_eq!(chain(&c, 0, TOL, None, BOTH), [0]);
    }

    #[test]
    fn a_path_takes_the_straightest_way_and_ends_at_a_fork() {
        let line = |a: P3, b: P3| Ends::of(&polyline(&[a, b]));
        let o = [0.0; 3];
        let curves = [
            line([-4.0, 0.0, 0.0], o),
            line(o, [0.0, 0.0, -2.0]),
            // 45 degrees to the left, drawn toward the first.
            line([3.0, 3.0, 0.0], o),
            line([3.0, 3.0, 0.0], [3.0, 3.0, 5.0]),
            line([3.0, 3.0, 0.0], [3.0, 3.0, -5.0]),
            None,
        ];
        let go = |turn: Option<f64>, leave| path(&curves, 0, 1e-3, turn, leave);
        // On over the corner, not down; then up and down are equally straight.
        assert_eq!(go(None, [true; 2]), [0, 2]);
        assert_eq!(go(None, [true, false]), [0]);
        assert_eq!(go(Some(0.5), [true; 2]), [0]);
        assert_eq!(go(Some(0.8), [false, true]), [0, 2]);
        assert_eq!(path(&curves, 4, 1e-3, None, [true; 2]), [4, 3]);
        // A curve with no ends is a path of its own.
        assert_eq!(path(&curves, 5, 1e-3, None, [true; 2]), [5]);
        // A closed path ends where it began.
        let corners = [o, [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
        let square: Vec<_> = (0..4)
            .map(|k| line(corners[k], corners[(k + 1) % 4]))
            .collect();
        assert_eq!(path(&square, 1, 1e-3, None, [true; 2]), [1, 2, 3, 0]);
    }
}
