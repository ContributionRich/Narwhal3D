//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! One knot taken out of a NURBS curve when the shape allows it (`RemoveKnot`, #1208), or
//! the repeats of all of them ([`remove_repeats`], `RemoveMultiKnot`, #91).
//!
//! Removal is the inverse of Boehm insertion. With `p` the degree and `s` the multiplicity
//! left at the knot, insertion makes `p - s` control points
//!
//! ```text
//! Q[i] = a[i] * P[i] + (1 - a[i]) * P[i - 1]
//! ```
//!
//! from two known and `p - s - 1` unknown ones, so there is one equation too many. It holds
//! exactly when the curve does not need the knot. Otherwise the `Q` must move, and the
//! smallest largest move is known in closed form: with `n` the one combination of the rows
//! that cancels every unknown and `r = sum(n[i] * Q[i])` (known points subtracted), every
//! `Q[i]` moves by `|r| / sum(|n[i]|)`. Both curves have the moved and unmoved `Q` as
//! control points on the same knots, which bounds how far apart they are.
//!
//! OURS: the closed-form split of the error and the bound (derived here; nothing sampled).
//!
//! Knots are openNURBS's (`order + cv_count - 2` values) and control points are homogeneous
//! `(x*w, y*w, z*w, w)`.

/// A curve with one knot less.
#[derive(Clone, Debug, PartialEq)]
pub struct RemovedKnot {
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    /// No point of the new curve is farther than this from the old one at the same
    /// parameter.
    pub deviation: f64,
}

/// The distinct knots strictly inside the domain, ascending, or `None` for a malformed
/// curve.
pub fn interior_knots(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Option<Vec<f64>> {
    let (t0, t1) = crate::nearest::Nurbs::new(order, knots, cvs, rational)?.domain();
    let mut out: Vec<f64> = knots
        .iter()
        .copied()
        .filter(|k| *k > t0 && *k < t1)
        .collect();
    out.dedup();
    Some(out)
}

/// Takes the interior knot `t` (one of [`interior_knots`]) out once. `None` when `t` is no
/// interior knot, when its multiplicity is above the degree, or when no curve with positive
/// weights remains. The caller compares `deviation` with its tolerance.
pub fn remove_knot(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    t: f64,
) -> Option<RemovedKnot> {
    let p = order.checked_sub(1)?;
    if !interior_knots(order, knots, cvs, rational)?.contains(&t) {
        return None;
    }
    let held = knots.iter().filter(|k| **k == t).count();
    if held > p {
        return None;
    }
    let left = held - 1;
    let q: Vec<[f64; 4]> = cvs
        .chunks_exact(4)
        .map(|h| [h[0], h[1], h[2], if rational { h[3] } else { 1.0 }])
        .collect();
    let at = knots.iter().position(|k| *k == t)?;
    let mut out = knots.to_vec();
    out.remove(at);
    // The textbook knot vector of the new curve; `t` lies in its span `u[k] <= t < u[k+1]`.
    let mut u = Vec::with_capacity(out.len() + 2);
    u.push(out[0]);
    u.extend_from_slice(&out);
    u.push(*out.last()?);
    let k = u.iter().rposition(|x| *x <= t)?;
    // Rows first..=last; P[first - 1] = Q[first - 1] and P[last] = Q[last + 1].
    let (first, last) = (k.checked_sub(p)? + 1, k - left);
    if first < 1 || last + 1 >= q.len() {
        return None;
    }
    let a: Vec<f64> = (first..=last)
        .map(|i| (t - u[i]) / (u[i + p] - u[i]))
        .collect();
    if a.iter().any(|a| !(*a > 0.0 && *a < 1.0)) {
        return None;
    }
    // The combination of the rows without any unknown; its signs alternate.
    let mut n = vec![1.0];
    for i in 1..a.len() {
        n.push(-n[i - 1] * a[i - 1] / (1.0 - a[i]));
    }
    let total: f64 = n.iter().map(|n: &f64| n.abs()).sum();
    let (before, after) = (q[first - 1], q[last + 1]);
    let m = a.len();
    let move_by: [f64; 4] = std::array::from_fn(|c| {
        let mut r = 0.0;
        for i in 0..m {
            r += n[i] * q[first + i][c];
        }
        r -= n[0] * (1.0 - a[0]) * before[c];
        r -= n[m - 1] * a[m - 1] * after[c];
        r / total
    });
    let moved: Vec<[f64; 4]> = (0..m)
        .map(|i| std::array::from_fn(|c| q[first + i][c] - n[i].signum() * move_by[c]))
        .collect();
    // The unknowns, from both ends to the middle.
    let mut inner = vec![[0.0; 4]; m - 1];
    let half = (m - 1) / 2;
    let mut known = before;
    for i in 0..half {
        known = std::array::from_fn(|c| (moved[i][c] - (1.0 - a[i]) * known[c]) / a[i]);
        inner[i] = known;
    }
    known = after;
    for i in (half..m - 1).rev() {
        known = std::array::from_fn(|c| (moved[i + 1][c] - a[i + 1] * known[c]) / (1.0 - a[i + 1]));
        inner[i] = known;
    }
    let mut points = q[..first].to_vec();
    points.extend(&inner);
    points.extend(&q[last + 1..]);
    if !rational {
        points.iter_mut().for_each(|p| p[3] = 1.0);
    }
    if points.iter().flatten().any(|v| !v.is_finite()) || points.iter().any(|p| p[3] <= 0.0) {
        return None;
    }
    Some(RemovedKnot {
        deviation: deviation(&q, &moved, first, move_by)?,
        knots: out,
        cvs: points.concat(),
    })
}

/// A curve with its interior knots repeated no more than its shape needs.
#[derive(Clone, Debug, PartialEq)]
pub struct RemovedRepeats {
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    /// How many repeats came out.
    pub removed: usize,
    /// No point of the new curve is farther than this from the old one at the same
    /// parameter: the sum over the removals.
    pub deviation: f64,
    /// How many repeats are still there.
    pub kept: usize,
}

/// Takes the repeats of every interior knot out, so that each is there once, as long as the
/// curve stays within `tolerance` of where it was before the first. Repeats that
/// move it little go first: one that moves it much does not use up their room. A knot
/// that is there once stays. `None` for a malformed curve.
pub fn remove_repeats(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    tolerance: f64,
) -> Option<RemovedRepeats> {
    let at = interior_knots(order, knots, cvs, rational)?;
    let repeats = |knots: &[f64], t: f64| knots.iter().filter(|k| **k == t).count() - 1;
    let mut out = RemovedRepeats {
        knots: knots.to_vec(),
        cvs: cvs.to_vec(),
        removed: 0,
        deviation: 0.0,
        kept: 0,
    };
    for limit in [1e-3, 0.1, 1.0].map(|part| part * tolerance) {
        for &t in &at {
            while repeats(&out.knots, t) > 0 {
                let Some(r) = remove_knot(order, &out.knots, &out.cvs, rational, t) else {
                    break;
                };
                let total = out.deviation + r.deviation;
                if !(r.deviation <= limit && total <= tolerance) {
                    break;
                }
                (out.knots, out.cvs, out.deviation) = (r.knots, r.cvs, total);
                out.removed += 1;
            }
        }
    }
    out.kept = at.iter().map(|&t| repeats(&out.knots, t)).sum();
    Some(out)
}

/// Bounds the distance of the curves with control points `q` and `q` with `moved` in place
/// from `first` on, on equal knots, where each moved point differs by `move_by` or its
/// negative. With `C'` the moved curve, `C - C' = (dA - dw * C') / w`, and every term is
/// bounded by the control points. Coordinates are taken from a point of the curve, so the
/// place of the curve does not weaken the bound.
fn deviation(q: &[[f64; 4]], moved: &[[f64; 4]], first: usize, move_by: [f64; 4]) -> Option<f64> {
    let base = q[first];
    let centre: [f64; 3] = std::array::from_fn(|c| base[c] / base[3]);
    let dw = move_by[3].abs();
    let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let da = length(std::array::from_fn(|c| move_by[c] - centre[c] * move_by[3]));
    let (mut least, mut reach) = (f64::INFINITY, 0.0f64);
    for (i, old) in q.iter().enumerate() {
        let new = i
            .checked_sub(first)
            .and_then(|j| moved.get(j))
            .unwrap_or(old);
        if old[3] <= 0.0 || new[3] <= 0.0 {
            return None;
        }
        least = least.min(old[3]);
        reach = reach.max(length(std::array::from_fn(|c| new[c] / new[3] - centre[c])));
    }
    let bound = (da + dw * reach) / least;
    bound.is_finite().then_some(bound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearest::Nurbs;
    use crate::nurbs_kinks::{insert_kink, InsertedKink};

    fn h(p: &[[f64; 3]], w: &[f64]) -> Vec<f64> {
        p.iter()
            .zip(w)
            .flat_map(|(p, w)| [p[0] * w, p[1] * w, p[2] * w, *w])
            .collect()
    }

    /// The largest distance at 400 parameters.
    fn apart(order: usize, a: (&[f64], &[f64]), b: (&[f64], &[f64]), rational: bool) -> f64 {
        let a = Nurbs::new(order, a.0, a.1, rational).unwrap();
        let b = Nurbs::new(order, b.0, b.1, rational).unwrap();
        assert_eq!(a.domain(), b.domain());
        let (t0, t1) = a.domain();
        (0..=400)
            .map(|i| {
                let s = t0 + (t1 - t0) * f64::from(i) / 400.0;
                let (p, q) = (a.point(s), b.point(s));
                (0..3)
                    .map(|c| (p[c] - q[c]) * (p[c] - q[c]))
                    .sum::<f64>()
                    .sqrt()
            })
            .fold(0.0, f64::max)
    }

    const POINTS: [[f64; 3]; 6] = [
        [100., 0., 0.],
        [101., 4., 0.],
        [103., 5., 1.],
        [106., 1., 2.],
        [108., 0., 0.],
        [110., 3., 1.],
    ];
    const KNOTS: [f64; 8] = [0., 0., 0., 1., 3., 4., 4., 4.];

    /// Knots put in by exact insertion come out again, one at a time, and give back the
    /// original control points; also with weights, and at a knot that was there before.
    #[test]
    fn inserted_knots_come_out_exactly() {
        for weights in [[1.; 6], [1., 2., 0.5, 3., 1., 1.]] {
            let rational = weights != [1.; 6];
            let cvs = h(&POINTS, &weights);
            for t in [0.3, 1.0, 2.2, 3.0, 3.9] {
                let Some(InsertedKink::Inserted {
                    mut knots,
                    cvs: mut v,
                    ..
                }) = insert_kink(4, &KNOTS, &cvs, rational, t)
                else {
                    panic!("nothing inserted at {t}")
                };
                while knots.len() > KNOTS.len() {
                    let held = knots.iter().filter(|k| **k == t).count();
                    let r = remove_knot(4, &knots, &v, rational, t).unwrap();
                    assert!(r.deviation < 1e-11, "{t}: {}", r.deviation);
                    assert_eq!(r.knots.iter().filter(|k| **k == t).count(), held - 1);
                    assert_eq!(r.knots.len(), knots.len() - 1);
                    assert_eq!(r.cvs.len(), v.len() - 4);
                    (knots, v) = (r.knots, r.cvs);
                }
                assert_eq!(knots, KNOTS);
                assert!(
                    v.iter().zip(&cvs).all(|(a, b)| (a - b).abs() < 1e-9),
                    "{t}: {v:?}"
                );
            }
        }
    }

    /// A knot the curve needs: the reported deviation is never below the real one, and for a
    /// plain curve not far above it.
    #[test]
    fn a_needed_knot_reports_how_far_the_curve_moves() {
        for weights in [[1.; 6], [1., 2., 0.5, 3., 1., 1.]] {
            let rational = weights != [1.; 6];
            let cvs = h(&POINTS, &weights);
            for t in [1.0, 3.0] {
                let r = remove_knot(4, &KNOTS, &cvs, rational, t).unwrap();
                let real = apart(4, (&KNOTS, &cvs), (&r.knots, &r.cvs), rational);
                assert!(real > 0.05, "{t}: {real}");
                assert!(r.deviation >= real, "{t}: {} < {real}", r.deviation);
                if !rational {
                    assert!(r.deviation < 4.0 * real, "{t}: {} > {real}", r.deviation);
                }
            }
        }
    }

    /// Every knot `t` of [`KNOTS`]' curve three times, exactly.
    fn repeated(cvs: &[f64], rational: bool, at: &[f64]) -> (Vec<f64>, Vec<f64>) {
        let (mut k, mut v) = (KNOTS.to_vec(), cvs.to_vec());
        for &t in at {
            let Some(InsertedKink::Inserted { knots, cvs, .. }) =
                insert_kink(4, &k, &v, rational, t)
            else {
                panic!("nothing inserted at {t}")
            };
            (k, v) = (knots, cvs);
        }
        (k, v)
    }

    /// Repeats that the shape does not need all come out and leave each knot once, also with
    /// weights; the single knots are not touched.
    #[test]
    fn repeats_come_out_and_every_knot_stays_once() {
        for weights in [[1.; 6], [1., 2., 0.5, 3., 1., 1.]] {
            let rational = weights != [1.; 6];
            let cvs = h(&POINTS, &weights);
            let (k, v) = repeated(&cvs, rational, &[1.0, 2.2, 3.0]);
            let r = remove_repeats(4, &k, &v, rational, 1e-6).unwrap();
            assert_eq!(r.knots, [0., 0., 0., 1., 2.2, 3., 4., 4., 4.]);
            assert_eq!((r.removed, r.kept), (6, 0));
            assert!(r.deviation < 1e-10, "{}", r.deviation);
            assert!(apart(4, (&k, &v), (&r.knots, &r.cvs), rational) < 1e-9);
            let again = remove_repeats(4, &r.knots, &r.cvs, rational, 1e-6).unwrap();
            assert_eq!((again.removed, &again.cvs), (0, &r.cvs));
        }
    }

    /// Repeats that hold the shape: the curve never moves by more than the tolerance in all,
    /// although every single removal would be inside it, and those that cost nothing come
    /// out also after one that does.
    /// Four repeats of one knot in a curve of degree 5, a straight line at even speed.
    #[test]
    fn many_repeats_of_one_knot_come_out() {
        let k = [[0.0; 5], [1.0; 5], [2.0; 5]].concat();
        let greville = k.windows(5).map(|w| w.iter().sum::<f64>() / 5.0);
        let v: Vec<f64> = greville.flat_map(|g| [g, 2.0 * g, 0.0, 1.0]).collect();
        let r = remove_repeats(6, &k, &v, false, 1e-6).unwrap();
        assert_eq!(r.knots, [&[0.0; 5][..], &[1.0], &[2.0; 5]].concat());
        assert_eq!((r.removed, r.kept), (4, 0));
    }

    /// The first knot's kink takes nearly all of the tolerance; the later ones, which move
    /// the curve less, come out all the same.
    #[test]
    fn repeats_that_move_the_curve_little_go_first() {
        let cvs = h(&POINTS, &[1.; 6]);
        let (k, v) = repeated(&cvs, false, &[1.0, 2.2, 3.0]);
        let kink = |v: &mut Vec<f64>, t: f64, size: f64| {
            let first = k.iter().position(|x| *x == t).unwrap();
            v[first * 4 + 2] += size;
        };
        let mut big = v;
        kink(&mut big, 1.0, 0.1);
        let alone = remove_repeats(4, &k, &big, false, 1.0).unwrap();
        let mut both = big;
        kink(&mut both, 2.2, 0.005);
        let r = remove_repeats(4, &k, &both, false, alone.deviation * 1.02).unwrap();
        let count = |t: f64| r.knots.iter().filter(|x| **x == t).count();
        assert_eq!((count(2.2), count(3.0)), (1, 1));
        assert!(count(1.0) > 1 && r.kept == count(1.0) - 1);
    }

    #[test]
    fn repeats_together_stay_within_the_tolerance() {
        let cvs = h(&POINTS, &[1.; 6]);
        let (k, mut v) = repeated(&cvs, false, &[1.0, 2.2, 3.0]);
        // The first two knots get a small kink of their own, the third none.
        for t in [1.0, 2.2] {
            let first = k.iter().position(|x| *x == t).unwrap();
            v[first * 4 + 2] += 0.01;
        }
        let all = remove_repeats(4, &k, &v, false, 1.0).unwrap();
        assert_eq!((all.removed, all.kept), (6, 0));
        let mut least = usize::MAX;
        for part in [0.9, 0.6, 0.3, 0.1] {
            let tolerance = all.deviation * part;
            let r = remove_repeats(4, &k, &v, false, tolerance).unwrap();
            assert!(r.deviation <= tolerance, "{part}: {}", r.deviation);
            let real = apart(4, (&k, &v), (&r.knots, &r.cvs), false);
            assert!(real <= r.deviation + 1e-12, "{part}: {real}");
            assert_eq!(r.removed + r.kept, 6);
            assert!(r.removed >= 2, "{part}: the free ones come out");
            assert_eq!(r.knots.iter().filter(|x| **x == 3.0).count(), 1);
            assert!(r.removed < 6 && r.removed <= least, "{part}: {}", r.removed);
            least = r.removed;
        }
    }

    /// A real corner stays, whatever the order the knots come in.
    #[test]
    fn a_corner_keeps_its_repeats() {
        let p = [
            [0., 0., 0.],
            [1., 2., 0.],
            [2., 3., 0.],
            [3., 3., 0.],
            [3., 2., 0.],
            [3., 1., 0.],
            [3., 0., 0.],
        ];
        let knots = [0., 0., 0., 1., 1., 1., 2., 2., 2.];
        let r = remove_repeats(4, &knots, &h(&p, &[1.; 7]), false, 0.01).unwrap();
        assert_eq!((r.removed, r.kept), (0, 2));
        assert_eq!(r.knots, knots);
        assert_eq!(
            remove_repeats(4, &knots[1..], &h(&p, &[1.; 7]), false, 1.0),
            None
        );
    }

    /// By hand: the corner of a polyline goes to the chord, whose middle (1.5, 2) is
    /// 2.5 from the corner (0, 4) at the same parameter.
    #[test]
    fn a_corner_moves_to_the_chord() {
        let cvs = h(&[[0., 0., 0.], [0., 4., 0.], [3., 4., 0.]], &[1.; 3]);
        let r = remove_knot(2, &[0., 1., 2.], &cvs, false, 1.0).unwrap();
        assert_eq!(r.knots, [0., 2.]);
        assert_eq!(r.cvs, h(&[[0., 0., 0.], [3., 4., 0.]], &[1.; 2]));
        assert!((r.deviation - 2.5).abs() < 1e-12, "{}", r.deviation);
    }

    #[test]
    fn a_periodic_curve_gives_an_inserted_knot_back() {
        let p: Vec<[f64; 3]> = (0..7).map(|i| POINTS[i % 4]).collect();
        let knots: Vec<f64> = (-2..7).map(f64::from).collect();
        let cvs = h(&p, &[1.; 7]);
        for t in [0.25, 1.0, 3.75] {
            let Some(InsertedKink::Inserted {
                knots: k, cvs: v, ..
            }) = insert_kink(4, &knots, &cvs, false, t)
            else {
                panic!("nothing inserted at {t}")
            };
            let r = remove_knot(4, &k, &v, false, t).unwrap();
            assert!(r.deviation < 1e-11, "{t}: {}", r.deviation);
            assert!(apart(4, (&k, &v), (&r.knots, &r.cvs), false) < 1e-9);
        }
    }

    #[test]
    fn only_interior_knots_come_out() {
        let cvs = h(&POINTS, &[1.; 6]);
        assert_eq!(interior_knots(4, &KNOTS, &cvs, false), Some(vec![1., 3.]));
        for t in [0., 4., 2., -1., f64::NAN] {
            assert_eq!(remove_knot(4, &KNOTS, &cvs, false, t), None, "{t}");
        }
        assert_eq!(remove_knot(4, &KNOTS[1..], &cvs, false, 1.0), None);
        assert_eq!(interior_knots(4, &KNOTS[1..], &cvs, false), None);
    }
}
