//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Control points taken out of a NURBS curve that changes as little as possible
//! (`RemoveControlPoint`, #1291).
//!
//! A curve of one degree has one control point less exactly when it has one knot less, so a
//! control point goes with a knot. The knots that shape a point are those inside the span
//! of parameters the point acts on; each of them is tried with
//! [`remove_knot`](crate::remove_knot::remove_knot), which places the points around it
//! anew with the smallest largest move, and the one that moves the curve least is taken. A
//! point that an exact knot insertion made has that knot among them, so the curve before
//! the insertion comes back.
//!
//! Between two kinks no knot lies inside that span. Then the kinks at its ends are tried.
//!
//! OURS: the choice of the knot, and the order in which several points go: always the one
//! that moves the curve least at that moment.
//!
//! Knots are openNURBS's (`order + cv_count - 2` values) and control points are homogeneous
//! `(x*w, y*w, z*w, w)`.

use crate::remove_knot::{remove_knot, RemovedKnot};

/// Why nothing is removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Malformed curve data, or a point the curve does not have.
    Invalid,
    /// So many control points would be left, fewer than the order.
    TooFew(usize),
    /// The ends of the curve are not clamped, as on a periodic curve.
    NotClamped,
    /// The first or the last control point, which hold the ends of the curve.
    End,
    /// No curve with positive weights is left without this point.
    Needed(usize),
}

/// Takes the control points `points` out. In the result, no point of the new curve is
/// farther than `deviation` from the old one at the same parameter. The ends stay.
pub fn remove_control_points(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    points: &[usize],
) -> Result<RemovedKnot, Refused> {
    crate::nearest::Nurbs::new(order, knots, cvs, rational).ok_or(Refused::Invalid)?;
    let count = cvs.len() / 4;
    let mut points = points.to_vec();
    points.sort_unstable();
    points.dedup();
    if points.is_empty() || points[points.len() - 1] >= count {
        return Err(Refused::Invalid);
    }
    let left = count - points.len();
    if left < order {
        return Err(Refused::TooFew(left));
    }
    let p = order - 1;
    let (start, end) = knots.split_at(knots.len() - p);
    if start[..p].iter().any(|k| *k != knots[0]) || end.iter().any(|k| *k != end[0]) {
        return Err(Refused::NotClamped);
    }
    if points[0] == 0 || points[points.len() - 1] == count - 1 {
        return Err(Refused::End);
    }
    let mut now = RemovedKnot {
        knots: knots.to_vec(),
        cvs: cvs.to_vec(),
        deviation: 0.0,
    };
    // The best knot of each point left to remove, and how far the curve moves without it.
    let mut found: Vec<Option<Option<(f64, f64)>>> = vec![None; points.len()];
    while !points.is_empty() {
        for (i, f) in points.iter().zip(&mut found) {
            f.get_or_insert_with(|| best(order, &now, rational, *i));
        }
        let Some((k, (t, _))) = found
            .iter()
            .enumerate()
            .filter_map(|(k, f)| Some((k, (*f)??)))
            .min_by(|(_, a), (_, b)| a.1.total_cmp(&b.1))
        else {
            return Err(Refused::Needed(points[0]));
        };
        let next = remove_knot(order, &now.knots, &now.cvs, rational, t)
            .ok_or(Refused::Needed(points[k]))?;
        now = RemovedKnot {
            deviation: now.deviation + next.deviation,
            ..next
        };
        let gone = points.remove(k);
        found.remove(k);
        for (i, f) in points.iter_mut().zip(&mut found) {
            // Two spans of the degree on either side see the knot or the points it moved.
            if i.abs_diff(gone) <= 3 * order {
                *f = None;
            }
            if *i > gone {
                *i -= 1;
            }
        }
    }
    Ok(now)
}

/// The knot to take out with the inner control point `i`, and the deviation without it.
fn best(order: usize, c: &RemovedKnot, rational: bool, i: usize) -> Option<(f64, f64)> {
    // The point acts on the parameters from knot i - 1 to knot i + p.
    let near = &c.knots[i - 1..i + order];
    let (lo, hi) = (near[0], near[order]);
    let mut inside: Vec<f64> = near
        .iter()
        .copied()
        .filter(|t| *t > lo && *t < hi)
        .collect();
    inside.dedup();
    if inside.is_empty() {
        inside = vec![lo, hi];
    }
    inside
        .into_iter()
        .filter_map(|t| {
            Some((
                t,
                remove_knot(order, &c.knots, &c.cvs, rational, t)?.deviation,
            ))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearest::Nurbs;
    use crate::nurbs_kinks::{insert_kink, InsertedKink};

    const POINTS: [[f64; 3]; 7] = [
        [100., 0., 0.],
        [101., 4., 0.],
        [103., 5., 1.],
        [106., 1., 2.],
        [108., 0., 0.],
        [110., 3., 1.],
        [113., 3., 0.],
    ];
    const KNOTS: [f64; 9] = [0., 0., 0., 1., 3., 4., 6., 6., 6.];
    const WEIGHTS: [f64; 7] = [1., 2., 0.5, 3., 1., 1., 2.];

    fn curve(w: &[f64]) -> Vec<f64> {
        POINTS
            .iter()
            .zip(w)
            .flat_map(|(p, w)| [p[0] * w, p[1] * w, p[2] * w, *w])
            .collect()
    }

    /// The largest distance at 600 parameters.
    fn apart(order: usize, a: (&[f64], &[f64]), b: &RemovedKnot) -> f64 {
        let a = Nurbs::new(order, a.0, a.1, true).unwrap();
        let b = Nurbs::new(order, &b.knots, &b.cvs, true).unwrap();
        assert_eq!(a.domain(), b.domain());
        let (t0, t1) = a.domain();
        (0..=600)
            .map(|i| {
                let s = t0 + (t1 - t0) * f64::from(i) / 600.0;
                let (p, q) = (a.point(s), b.point(s));
                (0..3)
                    .map(|c| (p[c] - q[c]) * (p[c] - q[c]))
                    .sum::<f64>()
                    .sqrt()
            })
            .fold(0.0, f64::max)
    }

    /// Every control point that one inserted knot made takes just that knot out again.
    #[test]
    fn a_point_of_an_inserted_knot_goes_without_a_trace() {
        for (weights, rational) in [([1.; 7], false), (WEIGHTS, true)] {
            let cvs = curve(&weights);
            for (t, made) in [(0.3, 1..=3), (2.0, 2..=4), (3.5, 3..=5), (5.9, 4..=6)] {
                let Some(InsertedKink::Inserted { knots, cvs: v, .. }) =
                    insert_kink(4, &KNOTS, &cvs, rational, t)
                else {
                    panic!("nothing inserted at {t}")
                };
                // The kink is three knots; two of them come out, and one is left.
                let once = remove_knot(4, &knots, &v, rational, t).unwrap();
                let once = remove_knot(4, &once.knots, &once.cvs, rational, t).unwrap();
                assert_eq!(once.cvs.len(), 4 * 8);
                for i in made {
                    let r =
                        remove_control_points(4, &once.knots, &once.cvs, rational, &[i]).unwrap();
                    assert!(r.deviation < 1e-10, "{t} {i}: {}", r.deviation);
                    assert_eq!(r.knots, KNOTS, "{t} {i}");
                    assert!(r.cvs.iter().zip(&cvs).all(|(a, b)| (a - b).abs() < 1e-9));
                }
            }
        }
    }

    /// A needed point: no other knot in reach would move the curve less, the ends stay, and
    /// the deviation is never below the real one.
    #[test]
    fn a_needed_point_moves_the_curve_as_little_as_it_can() {
        for (weights, rational) in [([1.; 7], false), (WEIGHTS, true)] {
            let cvs = curve(&weights);
            for (i, reach) in [
                (1, &[1.][..]),
                (2, &[1., 3.]),
                (3, &[1., 3., 4.]),
                (4, &[3., 4.]),
                (5, &[4.]),
            ] {
                let r = remove_control_points(4, &KNOTS, &cvs, rational, &[i]);
                if rational && i == 5 {
                    // Only the knot 4 is in reach, and without it a weight is negative.
                    assert_eq!(r, Err(Refused::Needed(5)));
                    continue;
                }
                let r = r.unwrap();
                assert_eq!((r.cvs.len(), r.knots.len()), (4 * 6, 8));
                assert!(r.cvs[..4] == cvs[..4] && r.cvs[20..] == cvs[24..]);
                let real = apart(4, (&KNOTS, &cvs), &r);
                assert!(real > 0.01 && r.deviation >= real, "{i}: {real}");
                let least = reach
                    .iter()
                    .filter_map(|t| remove_knot(4, &KNOTS, &cvs, rational, *t))
                    .map(|r| r.deviation)
                    .fold(f64::INFINITY, f64::min);
                assert_eq!(r.deviation, least, "{i}");
            }
        }
    }

    /// By hand: the vertices picked from a polyline go, and no others.
    #[test]
    fn a_polyline_loses_just_the_picked_vertices() {
        let at = |i: i32| [f64::from(i), f64::from(i * i % 7), 0., 1.];
        let cvs: Vec<f64> = (0..40).flat_map(at).collect();
        let knots: Vec<f64> = (0..40).map(f64::from).collect();
        let gone = [30, 2, 3, 38, 1, 17, 3];
        let r = remove_control_points(2, &knots, &cvs, false, &gone).unwrap();
        let kept: Vec<f64> = (0..40)
            .filter(|i| !gone.contains(&(*i as usize)))
            .flat_map(at)
            .collect();
        assert_eq!(r.cvs, kept);
        assert!(r.deviation >= apart(2, (&knots, &cvs), &r) - 1e-12);
        // The moves add up: (1, 2) goes to (1, 1.5), then (2, 3) to (2, 0).
        let cvs = [
            0., 0., 0., 1., 1., 2., 0., 1., 2., 3., 0., 1., 3., 0., 0., 1.,
        ];
        let two = remove_control_points(2, &[0., 1., 2., 3.], &cvs, false, &[1, 2]).unwrap();
        assert!((two.deviation - 3.5).abs() < 1e-12, "{}", two.deviation);
    }

    /// Several points: the count, the ends, and a bound for all the moves together.
    #[test]
    fn several_points_at_once() {
        for (weights, rational) in [([1.; 7], false), (WEIGHTS, true)] {
            let cvs = curve(&weights);
            for points in [&[2, 4][..], &[1, 2, 3], &[5, 3, 1]] {
                let r = remove_control_points(4, &KNOTS, &cvs, rational, points).unwrap();
                assert_eq!(r.cvs.len() / 4, 7 - points.len());
                assert_eq!(r.knots.len(), 9 - points.len());
                assert!(r.cvs[..4] == cvs[..4] && r.cvs[r.cvs.len() - 4..] == cvs[24..]);
                let real = apart(4, (&KNOTS, &cvs), &r);
                assert!(r.deviation >= real, "{points:?}: {} {real}", r.deviation);
            }
        }
    }

    /// A handle between two kinks has no knot of its own: the kink that matters less goes.
    #[test]
    fn a_handle_between_kinks_takes_the_flatter_kink() {
        let p = [
            [0., 0.],
            [1., 0.],
            [2., 0.],
            [3., 0.1],
            [4., 0.],
            [5., 0.],
            [6., 0.],
            [6., 9.],
            [7., 9.],
            [8., 9.],
        ];
        let cvs: Vec<f64> = p.iter().flat_map(|q| [q[0], q[1], 0., 1.]).collect();
        let knots = [0., 0., 0., 1., 1., 1., 2., 2., 2., 3., 3., 3.];
        for i in [4, 5] {
            let r = remove_control_points(4, &knots, &cvs, false, &[i]).unwrap();
            assert_eq!(r.knots.iter().filter(|k| **k == 1.).count(), 2, "{i}");
            assert_eq!(r.cvs.len() / 4, 9);
        }
    }

    #[test]
    fn what_cannot_go_is_refused_by_name() {
        let cvs = curve(&[1.; 7]);
        let on = |points: &[usize]| {
            remove_control_points(4, &KNOTS, &cvs, false, points).map(|r| r.cvs.len() / 4)
        };
        assert_eq!(on(&[1, 2, 3, 4]), Err(Refused::TooFew(3)));
        assert_eq!(on(&[0, 1, 2, 3, 4, 5, 6]), Err(Refused::TooFew(0)));
        assert_eq!(on(&[1, 2, 3]), Ok(4));
        assert_eq!(on(&[0]), Err(Refused::End));
        assert_eq!(on(&[2, 6]), Err(Refused::End));
        assert_eq!(on(&[7]), Err(Refused::Invalid));
        assert_eq!(on(&[]), Err(Refused::Invalid));
        // One end or the other not clamped.
        for k in [0, 8] {
            let mut knots = KNOTS;
            knots[k] += if k == 0 { -1. } else { 1. };
            assert_eq!(
                remove_control_points(4, &knots, &cvs, false, &[3]),
                Err(Refused::NotClamped)
            );
        }
        assert_eq!(
            remove_control_points(4, &KNOTS[1..], &cvs, false, &[3]),
            Err(Refused::Invalid)
        );
    }
}
