//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The image of a NURBS curve or surface under a map of space that is not affine (`Bend`,
//! #1437), as a NURBS of its own: an approximation, since the exact image seldom is one.
//!
//! The image is interpolated at the averages of the knots (Greville) in a spline space that
//! has the breaks of the source and at least degree 3. Spans where the result is farther
//! than the tolerance from the image at the same parameters are halved until none is. The
//! distance is measured at points inside each span, which are not those interpolated.

type P3 = [f64; 3];

/// A curve (`order[1]` 1, `count[1]` 1, no knots there) or a surface: openNURBS knots,
/// homogeneous control points `(w*x, w*y, w*z, w)`, the second index the faster one.
#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
}

/// An approximation and the largest distance found from what it stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct Mapped {
    pub net: Net,
    pub deviation: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The counts or numbers do not make a curve or surface.
    Invalid,
    /// The tolerance would take too many control points.
    TooFine,
}

/// The most control points of a result.
pub const MOST: usize = 40_000;
/// The most control points in one direction.
const MOST_ALONG: usize = 2_000;

/// One direction: a degree and knots with one more at either end than openNURBS has.
#[derive(Clone)]
struct Axis {
    degree: usize,
    knots: Vec<f64>,
}

impl Axis {
    fn of(net: &Net, d: usize) -> Option<Self> {
        let (order, count, k) = (net.order[d], net.count[d], &net.knots[d]);
        if order == 1 {
            // A curve has one row.
            return (d == 1 && count == 1 && k.is_empty()).then(|| Self {
                degree: 0,
                knots: vec![0.0, 1.0],
            });
        }
        let ok = order >= 2
            && count >= order
            && k.len() == order + count - 2
            && k.iter().all(|x| x.is_finite())
            && k.windows(2).all(|w| w[0] <= w[1])
            && k[order - 2] < k[count - 1];
        ok.then(|| {
            let mut knots = vec![k[0]];
            knots.extend(k);
            knots.push(k[k.len() - 1]);
            Self {
                degree: order - 1,
                knots,
            }
        })
    }

    fn count(&self) -> usize {
        self.knots.len() - self.degree - 1
    }

    fn spans(&self) -> Vec<usize> {
        (self.degree..self.count())
            .filter(|&j| self.knots[j] < self.knots[j + 1])
            .collect()
    }

    /// The span of `t` in the domain, the one before a knot only at the end.
    fn span(&self, t: f64) -> usize {
        let last = self.count() - 1;
        let mut j = self.knots[..=last].partition_point(|k| *k <= t);
        j = j.max(self.degree + 1) - 1;
        while self.knots[j] == self.knots[j + 1] {
            j -= 1;
        }
        j
    }

    /// The basis functions `span - degree ..= span` at `t`.
    fn basis(&self, span: usize, t: f64) -> Vec<f64> {
        let u = &self.knots;
        let mut c = vec![1.0];
        for d in 1..=self.degree {
            let mut next = vec![0.0; d + 1];
            for (i, b) in c.iter().enumerate() {
                let (lo, hi) = (u[span + 1 + i - d], u[span + 1 + i]);
                let s = b / (hi - lo);
                next[i] += s * (hi - t);
                next[i + 1] += s * (t - lo);
            }
            c = next;
        }
        c
    }

    /// At least degree 3, clamped, with the breaks and the smoothness at them this has.
    fn raised(&self) -> Self {
        if self.degree == 0 {
            return self.clone();
        }
        let (p, q) = (self.degree, self.degree.max(3));
        let spans = self.spans();
        let (a, b) = (self.knots[p], self.knots[self.count()]);
        let mut knots = vec![a; q + 1];
        for w in spans.windows(2) {
            let times = (w[1] - w[0] + q - p).min(q);
            knots.extend(vec![self.knots[w[1]]; times]);
        }
        knots.extend(vec![b; q + 1]);
        Self { degree: q, knots }
    }

    /// The averages of the knots, one for each control point.
    fn sites(&self) -> Vec<f64> {
        if self.degree == 0 {
            return vec![0.5];
        }
        let q = self.degree;
        (0..self.count())
            .map(|i| self.knots[i + 1..=i + q].iter().sum::<f64>() / q as f64)
            .map(|t| t.clamp(self.knots[0], self.knots[self.knots.len() - 1]))
            .collect()
    }

    /// Parameters inside each span, with the number of the span.
    fn inside(&self, each: usize) -> Vec<(usize, f64)> {
        if self.degree == 0 {
            return vec![(0, 0.5)];
        }
        let at = |j: usize, i: usize| {
            let part = (i as f64 + 0.5) / each as f64;
            self.knots[j] + part * (self.knots[j + 1] - self.knots[j])
        };
        self.spans()
            .into_iter()
            .flat_map(|j| (0..each).map(move |i| (j, at(j, i))))
            .collect()
    }

    /// Control points that take the lines of `values`, one for each site, at the sites. The
    /// matrix has positive minors, so its banded elimination needs no exchange of rows.
    fn through(&self, mut values: Vec<Vec<P3>>) -> Option<Vec<Vec<P3>>> {
        let (n, q) = (self.count(), self.degree);
        let wide = 2 * q + 1;
        // Row i holds columns i - q ..= i + q.
        let mut m = vec![0.0; n * wide];
        for (i, t) in self.sites().into_iter().enumerate() {
            let span = self.span(t);
            for (k, b) in self.basis(span, t).into_iter().enumerate() {
                let column = span - q + k;
                if b != 0.0 {
                    *m.get_mut(i * wide + (column + q).checked_sub(i)?)? = b;
                }
            }
        }
        for i in 0..n {
            let pivot = m[i * wide + q];
            if pivot.is_nan() || pivot <= 0.0 {
                return None;
            }
            for r in i + 1..n.min(i + q + 1) {
                let f = m[r * wide + q + i - r] / pivot;
                if f == 0.0 {
                    continue;
                }
                for c in i..n.min(i + q + 1) {
                    m[r * wide + q + c - r] -= f * m[i * wide + q + c - i];
                }
                let (above, below) = values.split_at_mut(r);
                for (x, y) in below[0].iter_mut().zip(&above[i]) {
                    (0..3).for_each(|k| x[k] -= f * y[k]);
                }
            }
        }
        for i in (0..n).rev() {
            let (above, below) = values.split_at_mut(i + 1);
            let row = &mut above[i];
            for c in i + 1..n.min(i + q + 1) {
                let f = m[i * wide + q + c - i];
                for (x, y) in row.iter_mut().zip(&below[c - i - 1]) {
                    (0..3).for_each(|k| x[k] -= f * y[k]);
                }
            }
            for x in row {
                *x = x.map(|v| v / m[i * wide + q]);
            }
        }
        Some(values)
    }

    /// Halves spans until the lines are met within the tolerance inside each span.
    fn refined(mut self, line: impl Fn(f64) -> Vec<P3>, tolerance: f64) -> Result<Self, Refusal> {
        if self.degree == 0 {
            return Ok(self);
        }
        loop {
            let c = self
                .through(self.sites().into_iter().map(&line).collect())
                .ok_or(Refusal::Invalid)?;
            let mut bad: Vec<usize> = Vec::new();
            for (span, t) in self.inside(6) {
                if bad.last() == Some(&span) {
                    continue;
                }
                let b = self.basis(span, t);
                let far = line(t).iter().enumerate().any(|(l, want)| {
                    let on = &c[span - self.degree..=span];
                    let is: P3 =
                        std::array::from_fn(|k| b.iter().zip(on).map(|(b, r)| b * r[l][k]).sum());
                    let away = apart(is, *want);
                    away.is_nan() || away > tolerance
                });
                if far {
                    bad.push(span);
                }
            }
            if bad.is_empty() {
                return Ok(self);
            }
            for j in bad.into_iter().rev() {
                let middle = 0.5 * (self.knots[j] + self.knots[j + 1]);
                if middle <= self.knots[j] || middle >= self.knots[j + 1] {
                    return Err(Refusal::TooFine);
                }
                self.knots.insert(j + 1, middle);
            }
            if self.count() > MOST_ALONG {
                return Err(Refusal::TooFine);
            }
        }
    }
}

fn apart(a: P3, b: P3) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// A net that can be evaluated.
struct Shape<'a> {
    axes: [Axis; 2],
    cvs: &'a [f64],
}

impl<'a> Shape<'a> {
    fn new(net: &'a Net) -> Option<Self> {
        let ok = net.count[0].checked_mul(net.count[1])?.checked_mul(4)? == net.cvs.len()
            && net
                .cvs
                .chunks_exact(4)
                .all(|h| h[3] > 0.0 && h.iter().all(|x| x.is_finite()));
        ok.then_some(())?;
        Some(Self {
            axes: [Axis::of(net, 0)?, Axis::of(net, 1)?],
            cvs: &net.cvs,
        })
    }

    fn point(&self, at: [f64; 2]) -> P3 {
        let [u, v] = &self.axes;
        let (i, j) = (u.span(at[0]), v.span(at[1]));
        let (bu, bv) = (u.basis(i, at[0]), v.basis(j, at[1]));
        let mut h = [0.0; 4];
        for (a, x) in bu.iter().enumerate() {
            for (b, y) in bv.iter().enumerate() {
                let k = 4 * ((i - u.degree + a) * v.count() + j - v.degree + b);
                (0..4).for_each(|c| h[c] += x * y * self.cvs[k + c]);
            }
        }
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }
}

/// The largest distance between `made` and the image of `net`, at points inside the spans
/// of `made`.
fn deviation(net: &Net, made: &Net, map: &impl Fn(P3) -> P3) -> Option<f64> {
    let (from, to) = (Shape::new(net)?, Shape::new(made)?);
    let mut most = 0.0f64;
    for (_, u) in to.axes[0].inside(7) {
        for (_, v) in to.axes[1].inside(7) {
            let d = apart(map(from.point([u, v])), to.point([u, v]));
            if d.is_nan() {
                return None;
            }
            most = most.max(d);
        }
    }
    Some(most)
}

/// The control points moved by the map: degree, knots, weights and number stay. How far
/// that is from the image depends on how dense they are.
pub fn move_points(net: &Net, map: impl Fn(P3) -> P3) -> Result<Mapped, Refusal> {
    Shape::new(net).ok_or(Refusal::Invalid)?;
    let mut made = net.clone();
    for h in made.cvs.chunks_exact_mut(4) {
        let q = map([h[0] / h[3], h[1] / h[3], h[2] / h[3]]);
        (0..3).for_each(|c| h[c] = q[c] * h[3]);
    }
    let deviation = deviation(net, &made, &map).ok_or(Refusal::Invalid)?;
    Ok(Mapped {
        net: made,
        deviation,
    })
}

/// The image within the tolerance, without weights.
pub fn fit(net: &Net, map: impl Fn(P3) -> P3, tolerance: f64) -> Result<Mapped, Refusal> {
    let from = Shape::new(net).ok_or(Refusal::Invalid)?;
    if !(tolerance > 0.0 && tolerance.is_finite()) {
        return Err(Refusal::Invalid);
    }
    let image = |u: f64, v: f64| map(from.point([u, v]));
    let mut part = 0.5;
    for _ in 0..5 {
        // Each direction along lines of the other, then both.
        let [u, v] = [from.axes[0].raised(), from.axes[1].raised()];
        let across: Vec<f64> = v.inside(4).into_iter().map(|x| x.1).collect();
        let along: Vec<f64> = u.inside(4).into_iter().map(|x| x.1).collect();
        let u = u.refined(
            |t| across.iter().map(|s| image(t, *s)).collect(),
            part * tolerance,
        )?;
        let v = v.refined(
            |t| along.iter().map(|s| image(*s, t)).collect(),
            part * tolerance,
        )?;
        let count = [u.count(), v.count()];
        if count[0] * count[1] > MOST {
            return Err(Refusal::TooFine);
        }
        let (su, sv) = (u.sites(), v.sites());
        let rows = su
            .iter()
            .map(|a| sv.iter().map(|b| image(*a, *b)).collect())
            .collect();
        let rows = u.through(rows).ok_or(Refusal::Invalid)?;
        let columns = (0..count[1])
            .map(|j| rows.iter().map(|r| r[j]).collect())
            .collect();
        let columns = v.through(columns).ok_or(Refusal::Invalid)?;
        let cvs = (0..count[0])
            .flat_map(|i| columns.iter().map(move |c| c[i]))
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect();
        let inner = |a: &Axis| match a.degree {
            0 => Vec::new(),
            _ => a.knots[1..a.knots.len() - 1].to_vec(),
        };
        let made = Net {
            order: [u.degree + 1, v.degree + 1],
            count,
            knots: [inner(&u), inner(&v)],
            cvs,
        };
        let deviation = deviation(net, &made, &map).ok_or(Refusal::Invalid)?;
        if deviation <= tolerance {
            return Ok(Mapped {
                net: made,
                deviation,
            });
        }
        part *= 0.25;
    }
    Err(Refusal::TooFine)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(order: usize, knots: &[f64], points: &[[f64; 4]]) -> Net {
        Net {
            order: [order, 1],
            count: [points.len(), 1],
            knots: [knots.to_vec(), Vec::new()],
            cvs: points
                .iter()
                .flat_map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
                .collect(),
        }
    }

    /// `(x, y, z)` to `(x, y + x^2 / 10, z + x y / 10)`: polynomial, so a spline of enough
    /// degree is the image itself.
    fn warp(p: P3) -> P3 {
        [p[0], p[1] + 0.1 * p[0] * p[0], p[2] + 0.1 * p[0] * p[1]]
    }

    /// Not polynomial.
    fn wave(p: P3) -> P3 {
        let r = (1.0 + p[0] * p[0] + p[1] * p[1]).sqrt();
        [p[0] / r, p[1] + r, p[2] * r]
    }

    fn worst(net: &Net, made: &Net, map: impl Fn(P3) -> P3) -> f64 {
        let (a, b) = (Shape::new(net).unwrap(), Shape::new(made).unwrap());
        let range = |s: &Axis| (s.knots[s.degree], s.knots[s.count()]);
        let (u, v) = (range(&a.axes[0]), range(&a.axes[1]));
        let mut most = 0.0f64;
        for i in 0..=200 {
            for j in 0..=20 {
                let at = [
                    u.0 + (u.1 - u.0) * f64::from(i) / 200.0,
                    v.0 + (v.1 - v.0) * f64::from(j) / 20.0,
                ];
                most = most.max(apart(map(a.point(at)), b.point(at)));
            }
        }
        most
    }

    #[test]
    fn what_a_cubic_can_be_is_met_without_refining() {
        let line = curve(2, &[0., 1.], &[[0., 0., 0., 1.], [4., 2., 1., 1.]]);
        let f = fit(&line, warp, 1e-9).unwrap();
        assert_eq!((f.net.order, f.net.count), ([4, 1], [4, 1]));
        assert_eq!(f.net.knots, [vec![0., 0., 0., 1., 1., 1.], vec![]]);
        assert!(f.deviation < 1e-13 && worst(&line, &f.net, warp) < 1e-13);
    }

    /// Kinks of a polyline stay kinks, at their knots.
    #[test]
    fn a_polyline_keeps_its_corners() {
        let p = [
            [0., 0., 0., 1.],
            [2., 0., 0., 1.],
            [2., 3., 1., 1.],
            [5., 3., 1., 1.],
        ];
        let net = curve(2, &[0., 1., 3., 4.], &p);
        for tolerance in [1e-2, 1e-6] {
            let f = fit(&net, wave, tolerance).unwrap();
            assert!(f.deviation <= tolerance && worst(&net, &f.net, wave) <= tolerance);
            for knot in [1., 3.] {
                assert_eq!(f.net.knots[0].iter().filter(|k| **k == knot).count(), 3);
            }
            let made = Shape::new(&f.net).unwrap();
            for (t, q) in [0., 1., 3., 4.].iter().zip(p) {
                let far = apart(made.point([*t, 0.0]), wave([q[0], q[1], q[2]]));
                assert!(far < 1e-12, "{far}");
            }
        }
    }

    #[test]
    fn weights_unclamped_ends_and_higher_degrees() {
        let h = 0.5f64.sqrt();
        let arc = curve(
            3,
            &[0., 0., 1., 1.],
            &[[3., 0., 1., 1.], [3., 3., 1., h], [0., 3., 1., 1.]],
        );
        let ring: Vec<[f64; 4]> = (0..7)
            .map(|i| [[2., 0.], [0., 2.], [-2., 0.], [0., -2.]][i % 4])
            .map(|p| [p[0], p[1], 0., 1.])
            .collect();
        let ring = curve(4, &(0..9).map(f64::from).collect::<Vec<_>>(), &ring);
        let six = curve(
            6,
            &[0., 0., 0., 0., 0., 1., 2., 2., 2., 2., 2.],
            &[
                [0.; 3],
                [1., 2., 0.],
                [2., 0., 1.],
                [3., 1., 0.],
                [4., 0., 2.],
                [5., 5., 0.],
                [6., 0., 0.],
            ]
            .map(|p| [p[0], p[1], p[2], 1.]),
        );
        for (net, order) in [(&arc, 4), (&ring, 4), (&six, 6)] {
            let f = fit(net, wave, 1e-4).unwrap();
            assert_eq!(f.net.order, [order, 1]);
            assert!(f.deviation <= 1e-4 && worst(net, &f.net, wave) <= 1.1e-4);
            // Not finer than it has to be.
            assert!(f.net.count[0] < 60, "{:?}", f.net.count);
        }
        // Closed stays closed.
        let made = fit(&ring, wave, 1e-4).unwrap().net.cvs;
        let ends = |k: usize| [made[k], made[k + 1], made[k + 2]];
        assert!(apart(ends(0), ends(made.len() - 4)) < 1e-12);
    }

    fn patch() -> Net {
        let cvs = (0..12)
            .flat_map(|k| {
                let (i, j) = ((k / 3) as f64, (k % 3) as f64);
                let w = if k == 4 { 2.0 } else { 1.0 };
                [i * w, 2.0 * j * w, 0.3 * i * j * w, w]
            })
            .collect();
        Net {
            order: [3, 2],
            count: [4, 3],
            knots: [vec![0., 0., 1., 2., 2.], vec![0., 1., 5.]],
            cvs,
        }
    }

    #[test]
    fn surfaces_in_both_directions() {
        let net = patch();
        for tolerance in [1e-2, 1e-4] {
            let f = fit(&net, wave, tolerance).unwrap();
            assert_eq!(f.net.order, [4, 4]);
            let far = worst(&net, &f.net, wave);
            assert!(f.deviation <= tolerance && far <= 1.1 * tolerance, "{far}");
            // The kink across the second direction.
            assert_eq!(f.net.knots[1].iter().filter(|k| **k == 1.0).count(), 3);
        }
    }

    #[test]
    fn moved_points_keep_the_structure_and_say_how_far_off_they_are() {
        for net in [
            patch(),
            curve(2, &[0., 1.], &[[0., 0., 0., 1.], [4., 2., 1., 1.]]),
        ] {
            let m = move_points(&net, warp).unwrap();
            assert_eq!((m.net.order, m.net.count), (net.order, net.count));
            assert_eq!(m.net.knots, net.knots);
            for (h, was) in m.net.cvs.chunks(4).zip(net.cvs.chunks(4)) {
                assert_eq!(h[3], was[3]);
                let q = warp([was[0] / was[3], was[1] / was[3], was[2] / was[3]]);
                assert!(apart([h[0] / h[3], h[1] / h[3], h[2] / h[3]], q) < 1e-12);
            }
            let far = worst(&net, &m.net, warp);
            assert!(
                m.deviation > 0.9 * far && m.deviation <= far + 1e-9,
                "{far} {m:?}"
            );
        }
    }

    /// A quarter circle with weights comes back without them, on the same circle.
    #[test]
    fn the_weights_of_the_source_count() {
        let s = 0.5f64.sqrt();
        let arc = curve(
            3,
            &[0., 0., 1., 1.],
            &[[1., 0., 0., 1.], [1., 1., 0., s], [0., 1., 0., 1.]],
        );
        let made = fit(&arc, |p| p, 1e-4).unwrap().net;
        assert!(made.cvs.chunks(4).all(|h| h[3] == 1.0));
        let shape = Shape::new(&made).unwrap();
        for i in 0..=100 {
            let p = shape.point([f64::from(i) / 100.0, 0.5]);
            assert!((apart(p, [0.0; 3]) - 1.0).abs() <= 1e-4, "{p:?}");
        }
    }

    /// A spike that only the last check meets is not passed over.
    #[test]
    fn a_result_outside_the_tolerance_is_not_given() {
        let line = curve(2, &[0., 1.], &[[0., 0., 0., 1.], [1., 0., 0., 1.]]);
        let spike = |p: P3| match (p[0] - 0.5).abs() < 1e-3 {
            true => [p[0], 1.0, 0.0],
            false => p,
        };
        assert_eq!(fit(&line, spike, 0.1), Err(Refusal::TooFine));
    }

    #[test]
    fn what_is_no_net_or_too_fine_is_refused() {
        let good = patch();
        assert_eq!(fit(&good, wave, 1e-15), Err(Refusal::TooFine));
        for t in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(fit(&good, wave, t), Err(Refusal::Invalid));
        }
        assert_eq!(fit(&good, |_| [f64::NAN; 3], 0.1), Err(Refusal::TooFine));
        let bad = |change: fn(&mut Net)| {
            let mut n = patch();
            change(&mut n);
            assert_eq!(fit(&n, wave, 0.1), Err(Refusal::Invalid));
            assert_eq!(move_points(&n, wave), Err(Refusal::Invalid));
        };
        bad(|n| n.cvs[7] = 0.0);
        bad(|n| (4..8).for_each(|k| n.cvs[k] *= -1.0));
        bad(|n| n.cvs[6] = f64::NAN);
        bad(|n| n.cvs.truncate(44));
        bad(|n| n.count = [3, 4]);
        bad(|n| n.knots[0][2] = 3.0);
        bad(|n| n.knots[0][2] = f64::NAN);
        bad(|n| n.knots[0] = vec![1.0; 5]);
        bad(|n| n.order = [1, 2]);
        bad(|n| n.order = [6, 2]);
    }
}
