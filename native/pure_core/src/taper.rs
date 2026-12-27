//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The map of `Taper` (#94): what is beside an axis is moved toward it or away from it, by a
//! factor that goes evenly from 1 at the start of the axis to the ratio of two distances at
//! its end.
//!
//! The factor and the place beside the axis are both of the degree of the curve or surface,
//! so the image is a NURBS of twice the degree: `Taper::image` gives that one, not one
//! close to it. Beyond the ends of the axis the factor stays what it is there. A curve, and
//! a surface that meets an end of the axis along one of its own parameter lines, has a
//! corner there; any other surface across an end has no such image and is approximated.

use crate::mapped_fit::{self, fit, image_of_degree, move_points, plane_breaks, Mapped, Net};

type P3 = [f64; 3];

/// Why there is no taper, or no image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The axis has no length, or a number is not finite.
    Axis,
    /// A distance from the axis that is not above zero.
    Distance,
    /// Part of the object is where the factor is zero or less.
    TurnedOver,
    Net(mapped_fit::Refusal),
}

/// The highest degree of an exact image.
const MOST_DEGREE: usize = 11;

/// A taper of space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Taper {
    start: P3,
    along: P3,
    length: f64,
    /// The one direction it moves things in, if not all beside the axis.
    side: Option<P3>,
    /// The factor at the end of the axis.
    pub ratio: f64,
    /// The factor goes on changing beyond the ends.
    pub infinite: bool,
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

fn unit(v: P3) -> Option<(P3, f64)> {
    let l = dot(v, v).sqrt();
    (l.is_finite() && l > 1e-12).then(|| (v.map(|x| x / l), l))
}

impl Taper {
    /// The axis alone, which changes nothing yet. `flat` is the normal of a plane, in which
    /// things then move across the axis; where the axis is along the normal, they move in
    /// the other direction given.
    pub fn along(axis: [P3; 2], flat: Option<[P3; 2]>) -> Result<Self, Refusal> {
        let to = std::array::from_fn(|c| axis[1][c] - axis[0][c]);
        let (along, length) = unit(to).ok_or(Refusal::Axis)?;
        let side = match flat {
            None => None,
            Some([normal, other]) => Some(match unit(cross(normal, along)) {
                Some((s, l)) if l > 1e-6 => s,
                _ => {
                    let off = dot(other, along);
                    let beside = std::array::from_fn(|c| other[c] - off * along[c]);
                    unit(beside).ok_or(Refusal::Axis)?.0
                }
            }),
        };
        Ok(Self {
            start: axis[0],
            along,
            length,
            side,
            ratio: 1.0,
            infinite: false,
        })
    }

    /// With what is at the first distance from the axis at its start brought to the second
    /// at its end.
    pub fn between(self, start: f64, end: f64) -> Result<Self, Refusal> {
        let ratio = end / start;
        let good = start > 0.0 && end > 0.0 && ratio.is_finite() && ratio > 0.0;
        good.then_some(Self { ratio, ..self })
            .ok_or(Refusal::Distance)
    }

    /// How far a point is from the axis, in the direction things move in.
    pub fn distance(&self, p: P3) -> f64 {
        let beside = self.beside([p[0], p[1], p[2], 1.0]).1;
        dot(beside, beside).sqrt()
    }

    /// The place along the axis and beside it, both times the weight.
    fn beside(&self, h: [f64; 4]) -> (f64, P3) {
        let d: P3 = std::array::from_fn(|c| h[c] - h[3] * self.start[c]);
        let s = dot(d, self.along);
        let beside = match self.side {
            Some(side) => side.map(|x| x * dot(d, side)),
            None => std::array::from_fn(|c| d[c] - s * self.along[c]),
        };
        (s, beside)
    }

    /// Where a homogeneous point goes; the weight becomes its square.
    fn homogeneous(&self, h: [f64; 4]) -> [f64; 4] {
        let (s, beside) = self.beside(h);
        let s = match self.infinite {
            true => s,
            false => s.clamp(0.0, h[3] * self.length),
        };
        let more = (self.ratio - 1.0) * s / self.length;
        let to: P3 = std::array::from_fn(|c| h[c] * h[3] + more * beside[c]);
        [to[0], to[1], to[2], h[3] * h[3]]
    }

    /// Where a point goes.
    pub fn point(&self, p: P3) -> P3 {
        let [x, y, z, _] = self.homogeneous([p[0], p[1], p[2], 1.0]);
        [x, y, z]
    }

    /// The factor at a place along the axis.
    fn factor(&self, s: f64) -> f64 {
        let s = match self.infinite {
            true => s,
            false => s.clamp(0.0, self.length),
        };
        1.0 + (self.ratio - 1.0) * s / self.length
    }

    /// Whether the factor is above zero at this point, so that nothing is turned over.
    pub fn keeps_sides(&self, p: P3) -> bool {
        self.factor(self.beside([p[0], p[1], p[2], 1.0]).0) > 1e-9
    }

    /// The image of a curve or surface. A deviation of 0 is one that is exact but for the
    /// rounding of numbers; else it is within the tolerance.
    pub fn image(&self, net: &Net, tolerance: f64) -> Result<Mapped, Refusal> {
        let points = || {
            net.cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        };
        // The hull of the control points holds the object, and the factor is even in it.
        if !points().all(|p| self.keeps_sides(p)) {
            return Err(Refusal::TurnedOver);
        }
        let (mut lo, mut hi, mut size) = (f64::INFINITY, f64::NEG_INFINITY, self.length);
        let mut still = true;
        for p in points() {
            let (s, beside) = self.beside([p[0], p[1], p[2], 1.0]);
            (lo, hi) = (lo.min(s), hi.max(s));
            still &= self.ratio == 1.0 || beside == [0.0; 3];
            size = size.max(s.abs()).max(dot(beside, beside).sqrt());
        }
        if still {
            return Ok(Mapped {
                net: net.clone(),
                deviation: 0.0,
            });
        }
        let rounding = 1e-12 * size.max(points().flatten().fold(0.0, |m, x| m.max(x.abs())));
        let ends: Vec<f64> = [0.0, self.length]
            .into_iter()
            .filter(|e| !self.infinite && lo < e - rounding && hi > e + rounding)
            .collect();
        if ends.is_empty() {
            // One factor for all, or one place beside the axis: the control points tell it.
            let moved = move_points(net, |p| self.point(p)).map_err(Refusal::Net)?;
            if moved.deviation <= 100.0 * rounding {
                return Ok(Mapped {
                    deviation: 0.0,
                    ..moved
                });
            }
        }
        let breaks = match ends.is_empty() {
            true => Some([Vec::new(), Vec::new()]),
            false => {
                let at: Vec<f64> = ends
                    .iter()
                    .map(|e| e + dot(self.start, self.along))
                    .collect();
                plane_breaks(net, self.along, &at, rounding)
            }
        };
        let low = net.order.iter().all(|o| 2 * (o - 1) <= MOST_DEGREE);
        if let Some(breaks) = breaks.filter(|_| low) {
            let mut made =
                image_of_degree(net, 2, &breaks, |h| self.homogeneous(h)).map_err(Refusal::Net)?;
            if made.deviation <= 1e4 * rounding {
                if net.cvs.chunks_exact(4).all(|h| h[3] == 1.0) {
                    made.net.cvs.chunks_exact_mut(4).for_each(|h| h[3] = 1.0);
                }
                made.deviation = 0.0;
                return Ok(made);
            }
        }
        fit(net, |p| self.point(p), tolerance).map_err(Refusal::Net)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const Z: P3 = [0.0, 0.0, 1.0];
    const X: P3 = [1.0, 0.0, 0.0];

    /// Along z from (1, 2, 3), 10 long, to half the size.
    fn half() -> Taper {
        let t = Taper::along([[1., 2., 3.], [1., 2., 13.]], None).unwrap();
        t.between(4.0, 2.0).unwrap()
    }

    fn near(a: P3, b: P3) {
        assert!((0..3).all(|c| (a[c] - b[c]).abs() < 1e-12), "{a:?} {b:?}");
    }

    fn curve(points: &[[f64; 4]], order: usize) -> Net {
        let n = points.len();
        let knots = (0..n + order - 2).map(|k| (k.max(order - 2).min(n - 1) + 2 - order) as f64);
        Net {
            order: [order, 1],
            count: [n, 1],
            knots: [knots.collect(), Vec::new()],
            cvs: points
                .iter()
                .flat_map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
                .collect(),
        }
    }

    #[test]
    fn the_factor_goes_evenly_from_one_to_the_ratio() {
        let t = half();
        near(t.point([5., 2., 3.]), [5., 2., 3.]);
        near(t.point([5., 2., 13.]), [3., 2., 13.]);
        near(t.point([5., 6., 8.]), [4., 5., 8.]);
        near(t.point([1., 2., 9.]), [1., 2., 9.]);
        // Beyond the ends it stays, or goes on.
        near(t.point([5., 2., 17.]), [3., 2., 17.]);
        near(t.point([5., 2., -7.]), [5., 2., -7.]);
        let on = Taper {
            infinite: true,
            ..t
        };
        near(on.point([5., 2., 17.]), [2.2, 2., 17.]);
        near(on.point([5., 2., -7.]), [7., 2., -7.]);
        assert!(on.keeps_sides([5., 2., 22.9]) && !on.keeps_sides([5., 2., 23.]));
        assert!(t.keeps_sides([5., 2., 99.]));
    }

    #[test]
    fn flat_moves_in_one_direction() {
        let axis = [[0.; 3], [10., 0., 0.]];
        let t = Taper::along(axis, Some([Z, X])).unwrap();
        assert_eq!(t.distance([5., -3., 7.]), 3.0);
        let t = t.between(1.0, 3.0).unwrap();
        near(t.point([10., 2., 2.]), [10., 6., 2.]);
        // Along the normal: in the other direction.
        let t = Taper::along([[0.; 3], Z], Some([Z, X])).unwrap();
        near(
            t.between(1.0, 3.0).unwrap().point([1., 1., 1.]),
            [3., 1., 1.],
        );
        assert_eq!(
            Taper::along(axis, None).unwrap().distance([5., -3., 4.]),
            5.0
        );
    }

    #[test]
    fn refusals() {
        assert_eq!(Taper::along([X, X], None), Err(Refusal::Axis));
        let t = Taper::along([[0.; 3], X], None).unwrap();
        for (a, b) in [
            (0., 1.),
            (1., 0.),
            (-1., 1.),
            (1., -1.),
            (f64::NAN, 1.),
            (1., f64::INFINITY),
        ] {
            assert_eq!(t.between(a, b), Err(Refusal::Distance), "{a} {b}");
        }
        let on = Taper {
            infinite: true,
            ..half()
        };
        let line = curve(&[[5., 2., 3., 1.], [5., 2., 24., 1.]], 2);
        assert_eq!(on.image(&line, 0.01), Err(Refusal::TurnedOver));
        let bad = curve(&[[5., 2., f64::NAN, 1.], [5., 2., 24., 1.]], 2);
        assert!(half().image(&bad, 0.01).is_err());
    }

    /// Points of the net and where they are in the image.
    fn follows(t: &Taper, net: &Net, made: &Net) -> f64 {
        let of = |n: &Net, u: f64, v: f64| mapped_fit::point(n, [u, v]).unwrap();
        let mut most = 0.0f64;
        let end = |d: usize| net.knots[d].last().copied().unwrap_or(1.0);
        for i in 0..=100 {
            for j in 0..=10 {
                let (u, v) = (end(0) * f64::from(i) / 100.0, end(1) * f64::from(j) / 10.0);
                let (want, is) = (t.point(of(net, u, v)), of(made, u, v));
                most = (0..3).fold(most, |m, c| m.max((want[c] - is[c]).abs()));
            }
        }
        most
    }

    #[test]
    fn images_are_exact_where_they_can_be() {
        let t = half();
        // Parallel to the axis, and across it: lines stay lines.
        for ends in [
            [[5., 2., 3., 1.], [5., 2., 13., 1.]],
            [[5., 2., 8., 1.], [9., -2., 8., 1.]],
            [[5., 2., 20., 1.], [9., -2., 40., 1.]],
        ] {
            let line = curve(&ends, 2);
            let m = t.image(&line, 0.01).unwrap();
            assert_eq!((m.net.order, m.deviation), ([2, 1], 0.0));
            assert!(follows(&t, &line, &m.net) < 1e-12);
        }
        // Nothing moves on the axis, across its ends too, or when both distances are one.
        let on = curve(&[[1., 2., 0., 1.], [1., 2., 20., 1.]], 2);
        assert_eq!(t.image(&on, 0.01).unwrap().net, on);
        let line = curve(&[[5., 2., 0., 1.], [1., 8., 20., 1.]], 2);
        let same = t.between(3.0, 3.0).unwrap();
        assert_eq!(same.image(&line, 0.01).unwrap().net, line);
        // A slanted line is a parabola: one span within the axis, corners at its ends.
        let line = curve(&[[5., 2., 4., 1.], [1., 8., 12., 1.]], 2);
        let m = t.image(&line, 0.01).unwrap();
        assert_eq!(
            (m.net.order, m.net.count, m.deviation),
            ([3, 1], [3, 1], 0.0)
        );
        assert!(m.net.cvs.chunks(4).all(|h| h[3] == 1.0));
        assert!(follows(&t, &line, &m.net) < 1e-12);
        let line = curve(&[[5., 2., 0., 1.], [1., 8., 20., 1.]], 2);
        let m = t.image(&line, 0.01).unwrap();
        assert_eq!((m.net.count, m.deviation), ([7, 1], 0.0));
        assert!(follows(&t, &line, &m.net) < 1e-12);
        let on = Taper {
            infinite: true,
            ..t
        };
        let short = curve(&[[5., 2., 0., 1.], [1., 8., 15., 1.]], 2);
        let m = on.image(&short, 0.01).unwrap();
        assert_eq!((m.net.count, m.deviation), ([3, 1], 0.0));
        assert!(follows(&on, &short, &m.net) < 1e-12);
        // With weights: a quarter circle standing up.
        let h = 0.5f64.sqrt();
        let arc = curve(&[[5., 2., 4., 1.], [5., 2., 10., h], [1., 2., 10., 1.]], 3);
        let m = t.image(&arc, 0.01).unwrap();
        assert_eq!((m.net.order, m.deviation), ([5, 1], 0.0));
        assert!(follows(&t, &arc, &m.net) < 1e-12);
    }

    #[test]
    fn surfaces_across_an_end() {
        let t = half();
        // Taller than the axis: broken along two lines of its own.
        let wall = |tilt: f64| Net {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 1.], vec![0., 1.]],
            cvs: [
                [5., 0., -2.],
                [7., 0., 18.],
                [-3., 4., -2. + tilt],
                [-1., 4., 18. + tilt],
            ]
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect(),
        };
        let m = t.image(&wall(0.0), 0.01).unwrap();
        assert_eq!((m.net.order, m.net.count), ([2 + 1, 3], [3, 7]));
        assert_eq!(m.deviation, 0.0);
        assert!(follows(&t, &wall(0.0), &m.net) < 1e-12);
        // Tilted, the ends go across the parameter lines: within the tolerance, and said so.
        let m = t.image(&wall(1.0), 0.05).unwrap();
        assert!(m.deviation > 0.0 && m.deviation <= 0.05);
        assert!(follows(&t, &wall(1.0), &m.net) < 0.06);
    }

    /// A degree above 5 has no exact image here, which would have one above 11.
    #[test]
    fn high_degrees_are_approximated() {
        let points = |n: usize| -> Vec<[f64; 4]> {
            (0..n)
                .map(|i| [5.0 + (i % 2) as f64, 2.0, 3.5 + i as f64, 1.0])
                .collect()
        };
        let t = half();
        assert_eq!(
            t.image(&curve(&points(6), 6), 1e-3).unwrap().net.order[0],
            11
        );
        let m = t.image(&curve(&points(7), 7), 1e-3).unwrap();
        assert_eq!(m.net.order[0], 7);
        assert!(m.deviation > 0.0 && m.deviation <= 1e-3);
    }
}
