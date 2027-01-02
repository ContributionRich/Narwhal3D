//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! One knot taken out of a NURBS curve, or one knot line of a surface ([`remove_line`]), when
//! the shape allows it (`RemoveKnot`, #1208), or the repeats of all knots of a curve
//! ([`remove_repeats`], `RemoveMultiKnot`, #91).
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
//! A surface is the same removal in every line of control points across the knot line. A point
//! of it is a combination of those lines with weights that are never negative and sum to one,
//! so the largest move of any line bounds the move of the surface.
//!
//! OURS: the closed-form split of the error and the bound (derived here; nothing sampled).
//!
//! Knots are openNURBS's (`order + cv_count - 2` values) and control points are homogeneous
//! `(x*w, y*w, z*w, w)`.

use crate::insert_moved::Net;

/// A curve with one knot less.
#[derive(Clone, Debug, PartialEq)]
pub struct RemovedKnot {
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    /// No point of the new curve is farther than this from the old one at the same
    /// parameter.
    pub deviation: f64,
}

/// A surface with one knot less in one direction.
#[derive(Clone, Debug, PartialEq)]
pub struct RemovedLine {
    pub net: Net,
    /// No point of the new surface is farther than this from the old one at the same
    /// parameters.
    pub deviation: f64,
}

/// One line of control points without the knot, and what the bound on its move needs.
struct Taken {
    knots: Vec<f64>,
    cvs: Vec<f64>,
    /// The control points before, those of the new curve on the old knots from `first` on,
    /// and how far each of these is from the one before, up to its sign.
    before: Vec<[f64; 4]>,
    moved: Vec<[f64; 4]>,
    first: usize,
    move_by: [f64; 4],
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
    let taken = take_out(order, knots, cvs, rational, t)?;
    Some(RemovedKnot {
        deviation: deviation(std::slice::from_ref(&taken))?,
        knots: taken.knots,
        cvs: taken.cvs,
    })
}

/// [`interior_knots`] of a surface in direction `d` (0 = U): one for each of its knot lines
/// across `d`.
pub fn interior_lines(net: &Net, d: usize) -> Option<Vec<f64>> {
    if d > 1 || net.order[1] < 2 || !net.valid() {
        return None;
    }
    let lines = net.lines(d);
    interior_knots(net.order[d], &net.knots[d], lines.first()?, net.rational)
}

/// Takes the knot line at `t` (one of [`interior_lines`]) out once: the knot vector of
/// direction `d` is one shorter, and so is every line of control points along `d`. `None` as
/// for [`remove_knot`]. The caller compares `deviation` with its tolerance.
pub fn remove_line(net: &Net, d: usize, t: f64) -> Option<RemovedLine> {
    if !interior_lines(net, d)?.contains(&t) {
        return None;
    }
    let taken: Vec<Taken> = (net.lines(d).iter())
        .map(|line| take_out(net.order[d], &net.knots[d], line, net.rational, t))
        .collect::<Option<_>>()?;
    let mut out = net.clone();
    out.count[d] -= 1;
    out.knots[d].clone_from(&taken.first()?.knots);
    out.cvs = (0..out.count[0] * out.count[1])
        .flat_map(|x| {
            let ij = [x / out.count[1], x % out.count[1]];
            taken[ij[1 - d]].cvs[4 * ij[d]..][..4].to_vec()
        })
        .collect();
    Some(RemovedLine {
        deviation: deviation(&taken)?,
        net: out,
    })
}

fn take_out(order: usize, knots: &[f64], cvs: &[f64], rational: bool, t: f64) -> Option<Taken> {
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
    Some(Taken {
        knots: out,
        cvs: points.concat(),
        before: q,
        moved,
        first,
        move_by,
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

/// Bounds the distance of the curves, or surfaces, before and after, on equal knots, where
/// each moved point differs by its line's `move_by` or its negative. With `C'` the new one,
/// `C - C' = (dA - dw * C') / w`, and every term is bounded by the control points of all
/// lines. Coordinates are taken from a control point, so the place of the object does not
/// weaken the bound.
fn deviation(lines: &[Taken]) -> Option<f64> {
    let start = lines.first()?;
    let base = start.before[start.first];
    let centre: [f64; 3] = std::array::from_fn(|c| base[c] / base[3]);
    let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let (mut da, mut dw) = (0.0f64, 0.0f64);
    let (mut least, mut reach) = (f64::INFINITY, 0.0f64);
    for line in lines {
        let by = line.move_by;
        dw = dw.max(by[3].abs());
        da = da.max(length(std::array::from_fn(|c| by[c] - centre[c] * by[3])));
        for (i, old) in line.before.iter().enumerate() {
            let new = i
                .checked_sub(line.first)
                .and_then(|j| line.moved.get(j))
                .unwrap_or(old);
            if old[3] <= 0.0 || new[3] <= 0.0 {
                return None;
            }
            least = least.min(old[3]);
            reach = reach.max(length(std::array::from_fn(|c| new[c] / new[3] - centre[c])));
        }
    }
    let bound = (da + dw * reach) / least;
    bound.is_finite().then_some(bound)
}

/// A net reduced knot line by knot line, and what the reductions cost.
#[derive(Clone, Debug, PartialEq)]
pub struct Reduced {
    pub net: Net,
    /// Knot lines taken out per direction.
    pub removed: [usize; 2],
    /// Sum of the per-removal deviation bounds: no point of the reduced net is
    /// farther than this from the original at the same parameters.
    pub bound: f64,
}

/// Greedy reduction (the REDUCE route of Merge Patches): repeatedly take out
/// the interior knot line whose removal bound is smallest, while the
/// accumulated bound stays within `tolerance`. Each bound is the rigorous one
/// of [`remove_line`], so the result is never farther than `bound` from the
/// input at equal parameters; lines the shape needs stay. `None` for a
/// malformed net or a negative/non-finite tolerance.
pub fn reduce_to_tolerance(net: &Net, tolerance: f64) -> Option<Reduced> {
    if !tolerance.is_finite() || tolerance < 0.0 || !net.valid() {
        return None;
    }
    let mut cur = net.clone();
    let mut removed = [0usize; 2];
    let mut bound = 0.0f64;
    loop {
        let mut best: Option<(usize, RemovedLine)> = None;
        for d in 0..2 {
            let Some(lines) = interior_lines(&cur, d) else {
                continue;
            };
            for t in lines {
                let Some(r) = remove_line(&cur, d, t) else {
                    continue;
                };
                if bound + r.deviation <= tolerance
                    && best.as_ref().is_none_or(|(_, b)| r.deviation < b.deviation)
                {
                    best = Some((d, r));
                }
            }
        }
        match best {
            Some((d, r)) => {
                bound += r.deviation;
                removed[d] += 1;
                cur = r.net;
            }
            None => break,
        }
    }
    Some(Reduced {
        net: cur,
        removed,
        bound,
    })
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

    /// A bent 6 by 4 net, degrees 3 and 2, uneven knots, far from the origin: no two lines
    /// are alike in either direction.
    fn net(rational: bool) -> Net {
        let mut cvs = Vec::new();
        for (i, p) in POINTS.iter().enumerate() {
            for j in 0..4 {
                let (a, b) = (i as f64, f64::from(j));
                let w = if rational {
                    2.0 + 0.3 * a * b - 0.05 * a * a
                } else {
                    1.0
                };
                let q = [
                    p[0] + 0.4 * b * a,
                    p[1] + 5.0 * b,
                    p[2] + b * b - 0.7 * a * b,
                ];
                cvs.extend([q[0] * w, q[1] * w, q[2] * w, w]);
            }
        }
        Net {
            order: [4, 3],
            count: [6, 4],
            knots: [KNOTS.to_vec(), vec![0., 0., 2., 5., 5.]],
            cvs,
            rational,
        }
    }

    /// The same surface with one more knot line, by insertion into every line.
    fn with_line(net: &Net, d: usize, t: f64) -> Net {
        let mut out = net.clone();
        let made: Vec<_> = (net.lines(d).iter())
            .map(|line| {
                let one = crate::nurbs_kinks::insert_control_point(
                    net.order[d],
                    &net.knots[d],
                    line,
                    net.rational,
                    t,
                );
                let Some(InsertedKink::Inserted { knots, cvs, .. }) = one else {
                    panic!("nothing inserted at {t}")
                };
                (knots, cvs)
            })
            .collect();
        out.count[d] += 1;
        out.knots[d] = made[0].0.clone();
        out.cvs = (0..out.count[0])
            .flat_map(|i| (0..out.count[1]).map(move |j| [i, j]))
            .flat_map(|ij| made[ij[1 - d]].1[4 * ij[d]..][..4].to_vec())
            .collect();
        out
    }

    /// The point at (`u`, `v`): every line along U at `u`, then the curve through these.
    fn at(net: &Net, u: f64, v: f64) -> [f64; 3] {
        let channel = |order: usize, knots: &[f64], line: &[f64], c: usize, t: f64| {
            let one: Vec<f64> = line
                .chunks_exact(4)
                .flat_map(|h| [h[c], 0.0, 0.0, 1.0])
                .collect();
            Nurbs::new(order, knots, &one, false).unwrap().point(t)[0]
        };
        let across: Vec<f64> = (net.lines(0).iter())
            .flat_map(|line| [0, 1, 2, 3].map(|c| channel(net.order[0], &net.knots[0], line, c, u)))
            .collect();
        let h = [0, 1, 2, 3].map(|c| channel(net.order[1], &net.knots[1], &across, c, v));
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }

    /// The largest distance on a grid of 41 by 41 parameters.
    fn surfaces_apart(a: &Net, b: &Net) -> f64 {
        let mut most = 0.0f64;
        for i in 0..=40 {
            for j in 0..=40 {
                let (u, v) = (4.0 * f64::from(i) / 40.0, 5.0 * f64::from(j) / 40.0);
                let (p, q) = (at(a, u, v), at(b, u, v));
                let d = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
                most = most.max((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt());
            }
        }
        most
    }

    /// An inserted knot line comes out again in either direction, at a new knot and at one
    /// that was there, and gives back the original control points.
    #[test]
    fn inserted_knot_lines_come_out_exactly() {
        for rational in [false, true] {
            let first = net(rational);
            for (d, places) in [(0, [0.3, 1.0, 2.2, 3.0]), (1, [0.7, 2.0, 3.1, 4.9])] {
                for t in places {
                    let more = with_line(&first, d, t);
                    assert!(surfaces_apart(&first, &more) < 1e-11);
                    let held = |n: &Net| n.knots[d].iter().filter(|k| **k == t).count();
                    let r = remove_line(&more, d, t).unwrap();
                    assert!(r.deviation < 1e-10, "{d} {t}: {}", r.deviation);
                    assert_eq!(held(&r.net), held(&more) - 1);
                    assert_eq!((r.net.count, &r.net.knots), (first.count, &first.knots));
                    let same = |(a, b): (&f64, &f64)| (a - b).abs() < 1e-9;
                    assert!(r.net.cvs.iter().zip(&first.cvs).all(same), "{d} {t}");
                }
            }
        }
    }

    /// A knot line the surface needs: the reported deviation is never below the real one,
    /// and for a plain surface not far above it. One line of control points that needs the
    /// knot is enough, wherever it is.
    #[test]
    fn a_needed_knot_line_reports_how_far_the_surface_moves() {
        for rational in [false, true] {
            for (d, t) in [(0, 1.0), (0, 3.0), (1, 2.0)] {
                let first = net(rational);
                let r = remove_line(&first, d, t).unwrap();
                let real = surfaces_apart(&first, &r.net);
                assert!(real > 0.05, "{d} {t}: {real}");
                assert!(r.deviation >= real, "{d} {t}: {} < {real}", r.deviation);
                assert!(rational || r.deviation < 5.0 * real, "{d} {t}: {real}");
                // A dent beside a line that is not needed, in one line only.
                let more = with_line(&first, d, t + 0.5);
                for k in [0, more.count[1 - d] - 1] {
                    let mut dent = more.clone();
                    let i = dent.count[d] / 2;
                    let x = if d == 0 { [i, k] } else { [k, i] };
                    dent.cvs[4 * (x[0] * dent.count[1] + x[1]) + 2] += 5.0;
                    let r = remove_line(&dent, d, t + 0.5).unwrap();
                    let real = surfaces_apart(&dent, &r.net);
                    assert!(real > 0.01 && r.deviation >= real, "{d} {t} {k}: {real}");
                }
            }
        }
    }

    /// A knot line that is needed for its weight alone: the middle control points are where
    /// the new surface has a point too, but the parameters slide along it. By hand, a quarter
    /// of the way along, x is -20/3 before and -5 after.
    #[test]
    fn a_weight_alone_can_need_the_knot_line() {
        let cvs = [[-10.0, 2.0], [0.0, 1.0], [10.0, 2.0]]
            .iter()
            .flat_map(|[x, w]| [0.0, 1.0].map(|y| [x * w, y * w, 0.0, *w]).concat())
            .collect();
        let n = Net {
            order: [2, 2],
            count: [3, 2],
            knots: [vec![0., 2., 4.], vec![0., 5.]],
            cvs,
            rational: true,
        };
        let r = remove_line(&n, 0, 2.0).unwrap();
        assert!((at(&n, 1.0, 0.0)[0] + 20.0 / 3.0).abs() < 1e-12);
        assert!((at(&r.net, 1.0, 0.0)[0] + 5.0).abs() < 1e-12);
        assert!(r.deviation >= 5.0 / 3.0, "{}", r.deviation);
    }

    #[test]
    fn only_interior_knot_lines_come_out() {
        let n = net(false);
        assert_eq!(interior_lines(&n, 0), Some(vec![1., 3.]));
        assert_eq!(interior_lines(&n, 1), Some(vec![2.]));
        assert_eq!(interior_lines(&n, 2), None);
        for (d, t) in [(0, 0.), (0, 2.), (1, 1.), (1, 5.), (1, f64::NAN), (2, 1.)] {
            assert_eq!(remove_line(&n, d, t), None, "{d} {t}");
        }
        let mut short = n.clone();
        short.knots[1].pop();
        let mut one = n.clone();
        (one.order[1], one.count[1]) = (1, 1);
        one.knots[1].clear();
        one.cvs.truncate(24);
        for bad in [short, one] {
            assert_eq!(interior_lines(&bad, 0), None);
            assert_eq!(remove_line(&bad, 0, 1.0), None);
        }
    }

    #[test]
    fn inserted_lines_reduce_back_to_the_original() {
        let first = net(false);
        let mut more = with_line(&first, 0, 0.3);
        more = with_line(&more, 0, 2.2);
        more = with_line(&more, 1, 0.7);
        more = with_line(&more, 1, 3.1);
        let r = reduce_to_tolerance(&more, 1e-9).unwrap();
        assert_eq!(r.removed, [2, 2], "{:?}", r.removed);
        assert_eq!((r.net.count, &r.net.knots), (first.count, &first.knots));
        assert!(r.bound < 1e-9, "{}", r.bound);
        assert!(surfaces_apart(&first, &r.net) < 1e-9);
    }

    #[test]
    fn needed_lines_stay_at_a_tight_tolerance() {
        let first = net(false);
        let r = reduce_to_tolerance(&first, 1e-6).unwrap();
        assert_eq!(r.removed, [0, 0]);
        assert_eq!(r.net.cvs, first.cvs);
        assert_eq!(r.bound, 0.0);
    }

    #[test]
    fn a_loose_tolerance_removes_and_the_bound_holds() {
        let first = net(false);
        let r = reduce_to_tolerance(&first, 1e3).unwrap();
        assert!(r.removed[0] + r.removed[1] > 0, "{:?}", r.removed);
        assert!(r.bound <= 1e3);
        let real = surfaces_apart(&first, &r.net);
        assert!(real <= r.bound + 1e-9, "{real} > {}", r.bound);
    }

    #[test]
    fn reduction_refuses_bad_input() {
        let first = net(false);
        assert!(reduce_to_tolerance(&first, -1.0).is_none());
        assert!(reduce_to_tolerance(&first, f64::NAN).is_none());
        let mut bad = first.clone();
        bad.knots[0].pop();
        assert!(reduce_to_tolerance(&bad, 1.0).is_none());
    }
}
