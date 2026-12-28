//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The map of `Stretch` (#94): what lies between two planes across an axis gets longer or
//! shorter along it by a factor, what lies beyond the second plane moves along as it is, and
//! what lies before the first one stays.
//!
//! Each of the three parts is moved by an affine map, so the image of a NURBS curve or
//! surface is a NURBS of the same degree with a corner where it crosses a plane:
//! `Stretch::image` gives that one, not one close to it. A surface that crosses a plane
//! across its own parameter lines has no such image and is refused.

use crate::mapped_fit::{self, image_of_degree, move_points, plane_breaks, Net};

type P3 = [f64; 3];

/// Why there is no stretch, or no image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The axis has no length, or a number is not finite.
    Axis,
    /// A factor that is not above zero.
    Factor,
    /// It crosses an end of the axis where its image would not be exact.
    Slant,
    Net(mapped_fit::Refusal),
}

/// A stretch of space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stretch {
    start: P3,
    along: P3,
    length: f64,
    pub factor: f64,
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Stretch {
    /// The axis alone, which changes nothing yet.
    pub fn along(axis: [P3; 2]) -> Result<Self, Refusal> {
        let to: P3 = std::array::from_fn(|c| axis[1][c] - axis[0][c]);
        let length = dot(to, to).sqrt();
        if !(length.is_finite() && length > 1e-12) {
            return Err(Refusal::Axis);
        }
        Ok(Self {
            start: axis[0],
            along: to.map(|x| x / length),
            length,
            factor: 1.0,
        })
    }

    pub fn by(self, factor: f64) -> Result<Self, Refusal> {
        let good = factor.is_finite() && factor > 1e-9;
        good.then_some(Self { factor, ..self })
            .ok_or(Refusal::Factor)
    }

    /// With the end of the axis brought beside this point.
    pub fn to(self, p: P3) -> Result<Self, Refusal> {
        self.by(self.place([p[0], p[1], p[2], 1.0]) / self.length)
    }

    /// The place along the axis, times the weight.
    fn place(&self, h: [f64; 4]) -> f64 {
        dot(
            std::array::from_fn(|c| h[c] - h[3] * self.start[c]),
            self.along,
        )
    }

    /// Where a homogeneous point goes; the weight stays.
    fn homogeneous(&self, h: [f64; 4]) -> [f64; 4] {
        let more = (self.factor - 1.0) * self.place(h).clamp(0.0, h[3] * self.length);
        let to: P3 = std::array::from_fn(|c| h[c] + more * self.along[c]);
        [to[0], to[1], to[2], h[3]]
    }

    /// Where a point goes.
    pub fn point(&self, p: P3) -> P3 {
        let [x, y, z, _] = self.homogeneous([p[0], p[1], p[2], 1.0]);
        [x, y, z]
    }

    /// The image of a curve or surface, exact but for the rounding of numbers.
    pub fn image(&self, net: &Net) -> Result<Net, Refusal> {
        let (mut lo, mut hi, mut size) = (f64::INFINITY, f64::NEG_INFINITY, self.length);
        for h in net.cvs.chunks_exact(4) {
            let p = [h[0] / h[3], h[1] / h[3], h[2] / h[3], 1.0];
            let s = self.place(p);
            (lo, hi) = (lo.min(s), hi.max(s));
            size = p.iter().fold(size.max(s.abs()), |m, x| m.max(x.abs()));
        }
        let rounding = 1e-12 * size;
        if self.factor == 1.0 || hi <= rounding {
            return Ok(net.clone());
        }
        let ends: Vec<f64> = [0.0, self.length]
            .into_iter()
            .filter(|e| lo < e - rounding && hi > e + rounding)
            .collect();
        if ends.is_empty() {
            // All of it is in one part: the control points move as the points do.
            let moved = move_points(net, |p| self.point(p)).map_err(Refusal::Net)?;
            return Ok(moved.net);
        }
        let off = dot(self.start, self.along);
        let at: Vec<f64> = ends.iter().map(|e| e + off).collect();
        let breaks = plane_breaks(net, self.along, &at, rounding).ok_or(Refusal::Slant)?;
        let mut made =
            image_of_degree(net, 1, &breaks, |h| self.homogeneous(h)).map_err(Refusal::Net)?;
        if made.deviation > 1e4 * rounding {
            return Err(Refusal::Slant);
        }
        if net.cvs.chunks_exact(4).all(|h| h[3] == 1.0) {
            made.net.cvs.chunks_exact_mut(4).for_each(|h| h[3] = 1.0);
        }
        Ok(made.net)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Along x from (1, 2, 3), 10 long, to twice the length.
    fn twice() -> Stretch {
        let s = Stretch::along([[1., 2., 3.], [11., 2., 3.]]).unwrap();
        s.by(2.0).unwrap()
    }

    fn near(a: P3, b: P3) {
        assert!((0..3).all(|c| (a[c] - b[c]).abs() < 1e-12), "{a:?} {b:?}");
    }

    /// A net with clamped knots over whole numbers.
    fn net(points: &[[f64; 4]], order: [usize; 2], count: [usize; 2]) -> Net {
        let knots = |d: usize| -> Vec<f64> {
            let (o, n) = (order[d], count[d]);
            match o {
                1 => Vec::new(),
                _ => (0..n + o - 2)
                    .map(|k| (k.max(o - 2).min(n - 1) + 2 - o) as f64)
                    .collect(),
            }
        };
        Net {
            order,
            count,
            knots: [knots(0), knots(1)],
            cvs: points
                .iter()
                .flat_map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
                .collect(),
        }
    }

    fn curve(points: &[[f64; 4]], order: usize) -> Net {
        net(points, [order, 1], [points.len(), 1])
    }

    /// The largest distance between the image and where the points of the net go.
    fn off(s: &Stretch, from: &Net, made: &Net) -> f64 {
        let end = |d: usize| from.knots[d].last().copied().unwrap_or(1.0);
        let mut most = 0.0f64;
        for i in 0..=100 {
            for j in 0..=10 {
                let at = [end(0) * f64::from(i) / 100.0, end(1) * f64::from(j) / 10.0];
                let [want, is] = [from, made].map(|n| mapped_fit::point(n, at).unwrap());
                let want = s.point(want);
                most = (0..3).fold(most, |m, c| m.max((want[c] - is[c]).abs()));
            }
        }
        most
    }

    #[test]
    fn before_between_and_beyond() {
        let s = twice();
        near(s.point([-4., 5., 6.]), [-4., 5., 6.]);
        near(s.point([1., 5., 6.]), [1., 5., 6.]);
        near(s.point([4., 5., 6.]), [7., 5., 6.]);
        near(s.point([11., 5., 6.]), [21., 5., 6.]);
        near(s.point([15., 5., 6.]), [25., 5., 6.]);
        let s = s.by(0.5).unwrap();
        near(s.point([4., 5., 6.]), [2.5, 5., 6.]);
        near(s.point([15., 5., 6.]), [10., 5., 6.]);
        // To a point: only its place along the axis counts.
        assert_eq!(s.to([26., -8., 9.]).unwrap().factor, 2.5);
        // Along any direction.
        let s = Stretch::along([[0.; 3], [3., 4., 0.]]).unwrap();
        near(s.by(3.0).unwrap().point([6., 8., 1.]), [12., 16., 1.]);
    }

    #[test]
    fn refusals() {
        for end in [[1., 2., 3.], [f64::NAN, 0., 0.], [f64::INFINITY, 0., 0.]] {
            assert_eq!(Stretch::along([[1., 2., 3.], end]), Err(Refusal::Axis));
        }
        for f in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(twice().by(f), Err(Refusal::Factor), "{f}");
        }
        assert_eq!(twice().to([1., 9., 9.]), Err(Refusal::Factor));
        assert_eq!(twice().to([-3., 2., 3.]), Err(Refusal::Factor));
        let bad = curve(&[[5., 2., f64::NAN, 1.], [5., 2., 24., 1.]], 2);
        assert!(matches!(twice().image(&bad), Err(Refusal::Net(_))));
    }

    #[test]
    fn curves_are_exact_and_keep_their_degree() {
        let s = twice();
        // In one part: the same number of control points, and one before the axis stays.
        let before = curve(&[[-9., 1., 0., 1.], [1., 8., 2., 1.]], 2);
        assert_eq!(s.image(&before).unwrap(), before);
        let across = curve(&[[-9., 1., 0., 1.], [31., 9., 4., 1.]], 2);
        assert_eq!(s.by(1.0).unwrap().image(&across).unwrap(), across);
        for x in [2.0, 20.0] {
            let c = curve(&[[x, 1., 0., 1.], [x + 5., 8., 2., 1.]], 2);
            let m = s.image(&c).unwrap();
            assert_eq!(m.count, [2, 1]);
            assert!(off(&s, &c, &m) < 1e-12);
        }
        // Across both ends: a corner at each.
        let c = curve(&[[-9., 1., 0., 1.], [31., 9., 4., 1.]], 2);
        let m = s.image(&c).unwrap();
        assert_eq!((m.order, m.count), ([2, 1], [4, 1]));
        assert_eq!(&m.knots[0][..], &[0., 0.25, 0.5, 1.][..]);
        assert!(m.cvs.chunks(4).all(|h| h[3] == 1.0));
        assert!(off(&s, &c, &m) < 1e-12);
        // A cubic that goes through the end of the axis and comes back.
        let c = curve(
            &[
                [2., 0., 0., 1.],
                [9., 4., 0., 1.],
                [30., 4., 5., 1.],
                [12., 0., 0., 1.],
                [3., -5., 1., 1.],
            ],
            4,
        );
        let m = s.image(&c).unwrap();
        assert_eq!((m.order, m.count), ([4, 1], [11, 1]));
        assert!(off(&s, &c, &m) < 1e-11);
        // A quarter circle, with weights.
        let h = 0.5f64.sqrt();
        let c = curve(&[[5., 0., 0., 1.], [15., 0., 0., h], [15., 10., 0., 1.]], 3);
        let m = s.image(&c).unwrap();
        assert_eq!((m.order, m.count), ([3, 1], [5, 1]));
        assert!(off(&s, &c, &m) < 1e-12);
    }

    #[test]
    fn surfaces_across_an_end() {
        let s = twice();
        let sheet = |tilt: f64| {
            let p = [[0., 0.], [20., 0.], [tilt, 7.], [20. + tilt, 7.]];
            net(&p.map(|[x, y]| [x, y, x * 0.1, 1.0]), [2, 2], [2, 2])
        };
        // Along its own lines: exact, with two corners across.
        let m = s.image(&sheet(0.0)).unwrap();
        assert_eq!((m.order, m.count), ([2, 2], [2, 4]));
        assert!(off(&s, &sheet(0.0), &m) < 1e-12);
        // At a slant there is no exact one, unless all of it is in one part.
        assert_eq!(s.image(&sheet(3.0)), Err(Refusal::Slant));
        let long = Stretch::along([[-1., 0., 0.], [40., 0., 0.]]).unwrap();
        let long = long.by(2.0).unwrap();
        let m = long.image(&sheet(3.0)).unwrap();
        assert!(off(&long, &sheet(3.0), &m) < 1e-12);
    }
}
