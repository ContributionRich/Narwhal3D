//! SPDX-License-Identifier: GPL-3.0-or-later
//! A control point, or a row of them, that changes the shape (`InsertControlPoint` with
//! `ChangeShape=Yes`, #1436): a knot goes in exactly, then the nearest of the control points
//! this made moves to the picked location. The degree stays and the result is one NURBS.
//!
//! OURS: inserting a knot replaces up to `degree` control points; any of them counts as new,
//! and the one nearest to the pick moves. On a surface the nearest row moves as a whole, by
//! the vector from the nearest place of its control polygon to the pick, so it does not slide
//! along itself and what is straight along the row stays straight. Control points on a side that
//! is one point (the pole of a sphere) stay, so the pole does not open. A periodic curve or
//! surface stays periodic: its knots and control points are inserted once per period.
use crate::nurbs_kinks::{insert_control_point, InsertedKink};

type P3 = [f64; 3];

/// A surface net: homogeneous control points, the second index faster, openNURBS knots.
/// A curve has `order[1]` 1, `count[1]` 1 and no `knots[1]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
    pub rational: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Inserted {
    pub net: Net,
    /// The parameters of the new knots.
    pub at: [Option<f64>; 2],
    /// How far the control points moved.
    pub moved: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Invalid,
    /// The place is an end of the curve or an edge of the surface.
    AtEnd,
    /// The knot there has full multiplicity already.
    Sharp,
}

fn distance(a: P3, b: P3) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// The point of the segment `a` to `b` nearest to `q`.
fn on_segment(a: P3, b: P3, q: P3) -> P3 {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let along = (0..3).map(|c| d[c] * (q[c] - a[c])).sum::<f64>();
    let length = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    let s = if length > 0.0 {
        (along / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    [a[0] + s * d[0], a[1] + s * d[1], a[2] + s * d[2]]
}

impl Net {
    fn point(&self, i: usize, j: usize) -> P3 {
        let h = &self.cvs[4 * (i * self.count[1] + j)..][..4];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }

    /// The weights are checked with the insertion, which every line goes through.
    pub(crate) fn valid(&self) -> bool {
        let axis = |d: usize| {
            let (order, count, knots) = (self.order[d], self.count[d], &self.knots[d]);
            order >= 2 && count >= order && knots.len() == order + count - 2
        };
        let curve = self.order[1] == 1 && self.count[1] == 1 && self.knots[1].is_empty();
        axis(0)
            && (curve || axis(1))
            && self.cvs.len() == 4 * self.count[0] * self.count[1]
            && self.cvs.iter().all(|x| x.is_finite())
    }

    /// The control points along direction `d`, one line for each index of the other.
    pub(crate) fn lines(&self, d: usize) -> Vec<Vec<f64>> {
        (0..self.count[1 - d])
            .map(|k| {
                (0..self.count[d])
                    .flat_map(|i| {
                        let at = if d == 0 { (i, k) } else { (k, i) };
                        self.cvs[4 * (at.0 * self.count[1] + at.1)..][..4].to_vec()
                    })
                    .collect()
            })
            .collect()
    }

    fn periodic(&self, d: usize) -> bool {
        (self.lines(d).iter())
            .all(|c| crate::crv_seam::is_periodic(self.order[d], self.rational, &self.knots[d], c))
    }

    /// One knot more at `t` in direction `d`: the knot used, the new control points as
    /// indices, and how many there are before they repeat.
    fn insert(&mut self, d: usize, t: f64) -> Result<(f64, Vec<usize>, usize), Refusal> {
        let (order, degree) = (self.order[d], self.order[d] - 1);
        let periodic = self.periodic(d);
        let mut out = Vec::new();
        let mut made = None;
        for line in self.lines(d) {
            let knots = &self.knots[d];
            let (at, k, c) = match insert_control_point(order, knots, &line, self.rational, t) {
                Some(InsertedKink::Inserted { t, knots, cvs }) => (t, knots, cvs),
                Some(InsertedKink::AtEnd(_)) => return Err(Refusal::AtEnd),
                Some(InsertedKink::AlreadySharp(_)) => return Err(Refusal::Sharp),
                None => return Err(Refusal::Invalid),
            };
            let (k, c) = if periodic {
                insert_periodic(order, knots, &line, self.rational, at).ok_or(Refusal::Invalid)?
            } else {
                (k, c)
            };
            out.push(c);
            made = Some((at, k));
        }
        let (at, knots) = made.ok_or(Refusal::Invalid)?;
        let n = self.count[d] + 1;
        let cycle = if periodic { n - degree } else { n };
        // The new knot is the last of its equals. It and the control points it changed:
        let last = knots
            .iter()
            .rposition(|k| *k == at)
            .ok_or(Refusal::Invalid)?;
        let held = self.knots[d].iter().filter(|k| **k == at).count();
        let new = (last + 1 - degree..=last - held)
            .map(|i| i % cycle)
            .collect();
        self.count[d] = n;
        self.knots[d] = knots;
        self.cvs = (0..self.count[0] * self.count[1])
            .flat_map(|x| {
                let ij = [x / self.count[1], x % self.count[1]];
                out[ij[1 - d]][4 * ij[d]..][..4].to_vec()
            })
            .collect();
        Ok((at, new, cycle))
    }
}

/// The periodic curve with one more knot at `t`, periodic again. The curve is unrolled far
/// enough on both sides, `t` goes in once per period, and the middle period is the result.
fn insert_periodic(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    t: f64,
) -> Option<(Vec<f64>, Vec<f64>)> {
    let degree = order - 1;
    let m = cvs.len() / 4 - degree;
    let start = degree - 1;
    let period = knots[start + m] - knots[start];
    let turns = 2 * degree + 3;
    // The knot `i` places after the start of the domain, of a period of `own`.
    let place = |own: &[f64], i: i64| {
        let n = own.len() as i64;
        own[i.rem_euclid(n) as usize] + period * i.div_euclid(n) as f64
    };
    let own = &knots[start..start + m];
    let long: Vec<f64> = (0..turns * m + 2 * degree - 1)
        .map(|i| place(own, i as i64 - start as i64))
        .collect();
    let mut points: Vec<f64> = (0..turns * m + degree)
        .flat_map(|i| cvs[4 * (i % m)..][..4].to_vec())
        .collect();
    let mut long = long;
    for turn in 0..turns {
        let at = t + period * turn as f64;
        match insert_control_point(order, &long, &points, rational, at)? {
            InsertedKink::Inserted { knots, cvs, .. } => (long, points) = (knots, cvs),
            _ => return None,
        }
    }
    let mut own = own.to_vec();
    own.insert(own.iter().filter(|k| **k <= t).count(), t);
    let n = m + 1;
    let new_knots = (0..n + 2 * degree - 1)
        .map(|i| place(&own, i as i64 - start as i64))
        .collect();
    let first = (degree + 1) * n;
    let new_points = (0..n + degree)
        .flat_map(|i| points[4 * (first + i % n)..][..4].to_vec())
        .collect();
    Some((new_knots, new_points))
}

/// Inserts a knot at `at[0]` in the first direction, at `at[1]` in the second, or at both,
/// and moves the nearest new control point, with its row, to `pick`.
pub fn insert(net: &Net, at: [Option<f64>; 2], pick: P3) -> Result<Inserted, Refusal> {
    if !net.valid() || at == [None; 2] || !pick.iter().all(|x| x.is_finite()) {
        return Err(Refusal::Invalid);
    }
    let mut out = net.clone();
    let mut used = [None; 2];
    let mut new = [0, 1].map(|d| (0..net.count[d]).collect::<Vec<_>>());
    let mut cycle = net.count;
    for d in 0..2 {
        if let Some(t) = at[d] {
            let (t, n, c) = out.insert(d, t)?;
            (used[d], new[d], cycle[d]) = (Some(t), n, c);
        }
    }
    let places = (new[0].iter()).flat_map(|i| new[1].iter().map(|j| (*i, *j)));
    // The place of a row is anywhere on its control polygon, not only at a control point.
    let place = |(i, j): (usize, usize)| {
        let p = out.point(i, j);
        let next = match at {
            [Some(_), None] if j + 1 < out.count[1] => out.point(i, j + 1),
            [None, Some(_)] if i + 1 < out.count[0] => out.point(i + 1, j),
            _ => p,
        };
        on_segment(p, next, pick)
    };
    let (i, j) = places
        .min_by(|a, b| distance(place(*a), pick).total_cmp(&distance(place(*b), pick)))
        .ok_or(Refusal::Invalid)?;
    let from = place((i, j));
    let by = [pick[0] - from[0], pick[1] - from[1], pick[2] - from[2]];
    let [nu, nv] = out.count;
    // A side that is one point: all its control points are the same.
    let pole = |side: &mut dyn Iterator<Item = (usize, usize)>| {
        let p: Vec<P3> = side.map(|(i, j)| out.point(i, j)).collect();
        let size = p[0].iter().fold(1.0f64, |m, x| m.max(x.abs()));
        p.len() > 1 && p.iter().all(|q| distance(*q, p[0]) <= 1e-12 * size)
    };
    let poles = [
        pole(&mut (0..nv).map(|j| (0, j))),
        pole(&mut (0..nv).map(|j| (nu - 1, j))),
        pole(&mut (0..nu).map(|i| (i, 0))),
        pole(&mut (0..nu).map(|i| (i, nv - 1))),
    ];
    for x in 0..nu {
        for y in 0..nv {
            let on =
                (at[0].is_some() && x % cycle[0] == i) || (at[1].is_some() && y % cycle[1] == j);
            let still = [x == 0, x == nu - 1, y == 0, y == nv - 1];
            if on && !(0..4).any(|k| poles[k] && still[k]) {
                let h = &mut out.cvs[4 * (x * nv + y)..][..4];
                for c in 0..3 {
                    h[c] += by[c] * h[3];
                }
            }
        }
    }
    Ok(Inserted {
        net: out,
        at: used,
        moved: distance(from, pick),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearest::Nurbs;

    fn net(order: usize, knots: &[f64], points: &[[f64; 4]]) -> Net {
        Net {
            order: [order, 1],
            count: [points.len(), 1],
            knots: [knots.to_vec(), Vec::new()],
            cvs: (points.iter())
                .flat_map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
                .collect(),
            rational: points.iter().any(|p| p[3] != 1.0),
        }
    }

    fn points(n: &Net) -> Vec<P3> {
        (0..n.count[0] * n.count[1])
            .map(|k| n.point(k / n.count[1], k % n.count[1]))
            .collect()
    }

    fn arch() -> Net {
        net(
            4,
            &[0., 0., 0., 1., 1., 1.],
            &[
                [0., 0., 0., 1.],
                [0., 6., 0., 1.],
                [6., 6., 0., 1.],
                [6., 0., 0., 1.],
            ],
        )
    }

    /// Acceptance 1 and 2: five control points, one knot more, degree 3, the ends where
    /// they were, and another shape.
    #[test]
    fn a_curve_gets_one_control_point_at_the_pick() {
        let made = insert(&arch(), [Some(0.5), None], [3., 8., 1.]).unwrap();
        let n = &made.net;
        assert_eq!((n.order, n.count), ([4, 1], [5, 1]));
        assert_eq!(n.knots[0], [0., 0., 0., 0.5, 1., 1., 1.]);
        // The knot alone gives (0,0) (0,3) (3,6) (6,3) (6,0): the middle one is nearest.
        let want = [
            [0., 0., 0.],
            [0., 3., 0.],
            [3., 8., 1.],
            [6., 3., 0.],
            [6., 0., 0.],
        ];
        for (p, q) in points(n).iter().zip(want) {
            assert!(distance(*p, q) < 1e-12, "{p:?} {q:?}");
        }
        assert!((made.moved - 5.0f64.sqrt()).abs() < 1e-12);
        let at = |n: &Net, t| {
            let c = Nurbs::new(4, &n.knots[0], &n.cvs, false).unwrap();
            c.point(t)
        };
        // Half of the move at the knot, where the basis function is 1/2.
        assert!(distance(at(n, 0.5), [3., 5.5, 0.5]) < 1e-12);
        for t in [0.0, 1.0] {
            assert_eq!(at(n, t), at(&arch(), t));
        }
        // Another pick at the same knot takes the control point nearest to it.
        let side = insert(&arch(), [Some(0.5), None], [-1., 3., 0.]).unwrap();
        assert!(distance(points(&side.net)[1], [-1., 3., 0.]) < 1e-12);
        assert!(distance(points(&side.net)[2], [3., 6., 0.]) < 1e-12);
    }

    /// Weights stay, and the moved control point is where the pick is.
    #[test]
    fn a_weighted_curve_keeps_its_weights() {
        let s = 0.5f64.sqrt();
        let arc = net(
            3,
            &[0., 0., 1., 1.],
            &[[1., 0., 0., 1.], [1., 1., 0., s], [0., 1., 0., 1.]],
        );
        let made = insert(&arc, [Some(0.5), None], [1.5, 0.5, 0.]).unwrap().net;
        let w: Vec<f64> = made.cvs.chunks(4).map(|h| h[3]).collect();
        let half = 0.5 * (1.0 + s);
        assert!((w[1] - half).abs() < 1e-15 && (w[2] - half).abs() < 1e-15);
        assert!(distance(made.point(1, 0), [1.5, 0.5, 0.]) < 1e-12);
        assert!(made.rational);
    }

    /// Acceptance 3: a periodic curve stays periodic, wherever the knot goes.
    #[test]
    fn a_periodic_curve_stays_periodic() {
        for order in [3usize, 4, 5] {
            let p = order - 1;
            let m = 6;
            let ring = [
                [4., 0.],
                [2., 3.],
                [-2., 3.],
                [-4., 0.],
                [-2., -3.],
                [2., -3.],
            ];
            let pts: Vec<[f64; 4]> = (0..m + p)
                .map(|i| [ring[i % m][0], ring[i % m][1], 0.5, 1.0])
                .collect();
            let knots: Vec<f64> = (0..m + 2 * p - 1)
                .map(|i| i as f64 - p as f64 + 1.0)
                .collect();
            let c = net(order, &knots, &pts);
            assert!(c.periodic(0));
            let eval = |n: &Net, t| {
                let c = Nurbs::new(order, &n.knots[0], &n.cvs, false).unwrap();
                assert_eq!(c.domain(), (0.0, 6.0));
                c.point(t)
            };
            for t in [0.25, 2.0, 3.5, 5.75] {
                // The pick on a new control point: the knot alone, the same shape.
                let near = eval(&c, t);
                let new = insert(&c, [Some(t), None], near).unwrap();
                assert!(new.net.periodic(0) && new.net.count == [m + p + 1, 1]);
                let mut bare = c.clone();
                let (_, made, cycle) = bare.insert(0, t).unwrap();
                assert_eq!(cycle, m + 1);
                for i in 0..=60 {
                    let s = f64::from(i) / 10.0;
                    assert!(
                        distance(eval(&bare, s), eval(&c, s)) < 1e-12,
                        "{order} {t} {s}"
                    );
                }
                let q = [9., 9., 9.];
                let moved = insert(&c, [Some(t), None], q).unwrap();
                assert!(moved.net.periodic(0), "{order} {t}");
                assert!(distance(eval(&moved.net, 0.0), eval(&moved.net, 6.0)) < 1e-12);
                // One control point, with its repeat, is at the pick; it is a new one.
                let at: Vec<usize> = (0..m + 1)
                    .filter(|i| distance(moved.net.point(*i, 0), q) < 1e-12)
                    .collect();
                assert_eq!(at.len(), 1);
                assert!(made.contains(&at[0]));
                for i in 0..m + 1 {
                    let same = distance(moved.net.point(i, 0), bare.point(i, 0)) < 1e-12;
                    assert!(same || i == at[0]);
                }
            }
        }
    }

    fn sheet() -> Net {
        Net {
            order: [2, 3],
            count: [2, 3],
            knots: [vec![0., 1.], vec![0., 0., 1., 1.]],
            cvs: (0..6)
                .flat_map(|k| [f64::from(k / 3) * 4.0, f64::from(k % 3) * 2.0, 0.0, 1.0])
                .collect(),
            rational: false,
        }
    }

    /// A row moves as one, by the vector from its nearest place to the pick.
    #[test]
    fn a_surface_gets_a_row_in_either_direction_or_both() {
        let first = insert(&sheet(), [Some(0.5), None], [2., 2., 3.]).unwrap();
        assert_eq!(first.net.count, [3, 3]);
        for (k, p) in points(&first.net).iter().enumerate() {
            let z = if k / 3 == 1 { 3.0 } else { 0.0 };
            let want = [(k / 3) as f64 * 2.0, (k % 3) as f64 * 2.0, z];
            assert!(distance(*p, want) < 1e-12, "{k} {p:?}");
        }
        assert!((first.moved - 3.0).abs() < 1e-12);
        let second = insert(&sheet(), [None, Some(0.5)], [4., 3.5, 1.]).unwrap();
        assert_eq!(second.net.count, [2, 4]);
        // The knot alone gives rows at y = 0, 1, 3, 4.
        for (k, p) in points(&second.net).iter().enumerate() {
            let (y, z) = [(0., 0.), (1., 0.), (3.5, 1.), (4., 0.)][k % 4];
            assert!(
                distance(*p, [(k / 4) as f64 * 4.0, y, z]) < 1e-12,
                "{k} {p:?}"
            );
        }
        // Between two control points of the row: straight up, not along the row.
        let between = insert(&sheet(), [None, Some(0.5)], [1.0, 3., 2.]).unwrap();
        assert!((between.moved - 2.0).abs() < 1e-12);
        assert!(distance(between.net.point(0, 2), [0., 3., 2.]) < 1e-12);
        assert!(distance(between.net.point(1, 2), [4., 3., 2.]) < 1e-12);
        let both = insert(&sheet(), [Some(0.5), Some(0.5)], [2., 3., 1.]).unwrap();
        assert_eq!((both.net.count, both.at), ([3, 4], [Some(0.5); 2]));
        for (k, p) in points(&both.net).iter().enumerate() {
            let z = if k / 4 == 1 || k % 4 == 2 { 1.0 } else { 0.0 };
            assert!((p[2] - z).abs() < 1e-12, "{k} {p:?}");
        }
    }

    /// The side of a cone that is one point stays one point.
    #[test]
    fn a_pole_does_not_open() {
        let mut cone = sheet();
        for k in [0, 1, 2] {
            cone.cvs[4 * k..4 * k + 3].copy_from_slice(&[0., 2., 5.]);
        }
        let made = insert(&cone, [None, Some(0.5)], [8., 0., -5.]).unwrap().net;
        for j in 0..4 {
            assert_eq!(made.point(0, j), [0., 2., 5.]);
        }
        assert!(distance(made.point(1, 1), [8., 0., -5.]) < 1e-12);
    }

    #[test]
    fn places_that_take_no_control_point_are_refused() {
        let c = arch();
        let q = [1., 2., 3.];
        for (t, e) in [
            (0.0, Refusal::AtEnd),
            (1.0, Refusal::AtEnd),
            (2.0, Refusal::AtEnd),
            (f64::NAN, Refusal::Invalid),
        ] {
            assert_eq!(insert(&c, [Some(t), None], q), Err(e), "{t}");
        }
        let corner = net(
            2,
            &[0., 1., 2.],
            &[[0., 0., 0., 1.], [1., 0., 0., 1.], [1., 1., 0., 1.]],
        );
        assert_eq!(insert(&corner, [Some(1.0), None], q), Err(Refusal::Sharp));
        assert_eq!(
            insert(&sheet(), [Some(0.5), Some(1.0)], q),
            Err(Refusal::AtEnd)
        );
        assert_eq!(insert(&c, [None; 2], q), Err(Refusal::Invalid));
        let mut bad = c.clone();
        bad.cvs[7] = -1.0;
        assert_eq!(insert(&bad, [Some(0.5), None], q), Err(Refusal::Invalid));
        let mut bad = net(
            3,
            &[0., 0., 1., 1.],
            &[[1., 0., 0., 1.], [1., 1., 0., -0.5], [0., 1., 0., 1.]],
        );
        assert_eq!(insert(&bad, [Some(0.9), None], q), Err(Refusal::Invalid));
        bad.cvs[7] = 0.5;
        assert!(insert(&bad, [Some(0.9), None], q).is_ok());
        // Also in the direction that gets no knot.
        let mut other = sheet();
        other.knots[1].pop();
        assert_eq!(insert(&other, [Some(0.5), None], q), Err(Refusal::Invalid));
        let mut short = c.clone();
        short.knots[0].pop();
        assert_eq!(insert(&short, [Some(0.5), None], q), Err(Refusal::Invalid));
        assert_eq!(
            insert(&c, [Some(0.5), None], [f64::NAN; 3]),
            Err(Refusal::Invalid)
        );
    }
}
