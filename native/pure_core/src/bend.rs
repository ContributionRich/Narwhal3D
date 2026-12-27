//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The map of `Bend` (#1437): a straight spine becomes a circular arc of the same length,
//! and what is beside it goes along. A place is measured along the spine and across it;
//! the cross-section there is turned and moved with the arc, not changed.

use crate::detmath::DetMath;

type P3 = [f64; 3];

/// Why no bend is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The spine has no length, or a number is not finite.
    Spine,
    /// More than a full turn.
    Turns,
}

/// A bend of space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bend {
    start: P3,
    /// Along the spine, and the side it bends to.
    along: P3,
    side: P3,
    length: f64,
    /// The angle of the whole spine, in radians.
    pub angle: f64,
    /// Beyond the spine: straight on, not farther around.
    pub limit: bool,
    /// The other side of the start bends too, as a mirror image.
    pub symmetric: bool,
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

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn unit(v: P3) -> Option<(P3, f64)> {
    let l = dot(v, v).sqrt();
    (l.is_finite() && l > 1e-12).then(|| (v.map(|x| x / l), l))
}

impl Bend {
    /// The spine bent by `angle` (radians), to the left of it seen against `normal`; where
    /// the spine is along `normal`, to the side of `other`.
    pub fn by_angle(spine: [P3; 2], normal: P3, other: P3, angle: f64) -> Result<Self, Refusal> {
        let (along, length) = unit(sub(spine[1], spine[0])).ok_or(Refusal::Spine)?;
        let side = match unit(cross(normal, along)) {
            Some((s, l)) if l > 1e-6 => s,
            _ => {
                let off = dot(other, along);
                let flat = std::array::from_fn(|c| other[c] - off * along[c]);
                unit(flat).ok_or(Refusal::Spine)?.0
            }
        };
        if !angle.is_finite() {
            return Err(Refusal::Spine);
        }
        if angle.abs() > std::f64::consts::TAU * (1.0 + 1e-12) {
            return Err(Refusal::Turns);
        }
        Ok(Self {
            start: spine[0],
            along,
            side,
            length,
            angle,
            limit: true,
            symmetric: false,
        })
    }

    /// The spine bent so that the circle of its arc goes through a point. A point on the
    /// line of the spine leaves it straight.
    pub fn through(spine: [P3; 2], point: P3) -> Result<Self, Refusal> {
        let (along, _) = unit(sub(spine[1], spine[0])).ok_or(Refusal::Spine)?;
        let to = sub(point, spine[0]);
        let off = dot(to, along);
        let across: P3 = std::array::from_fn(|c| to[c] - off * along[c]);
        let far = dot(to, to);
        if !far.is_finite() {
            return Err(Refusal::Spine);
        }
        let Some((side, height)) = unit(across).filter(|(_, h)| *h > 1e-9 * far.sqrt()) else {
            return Self::by_angle(spine, [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 0.0);
        };
        // The circle that starts along the spine and goes through the point.
        let length = dot(sub(spine[1], spine[0]), along);
        Self::by_angle(spine, cross(along, side), side, 2.0 * height / far * length)
    }

    /// The angle at `p` and its place along the spine, both without a sign for the
    /// mirrored side, and what is straight on beyond the spine.
    fn place(&self, s: f64) -> (f64, f64, f64) {
        let on = if s <= 0.0 && !self.symmetric {
            0.0
        } else {
            s.abs()
        };
        let bent = if self.limit { on.min(self.length) } else { on };
        (self.angle * bent / self.length, bent, s.abs() - bent)
    }

    /// Where a point goes.
    pub fn point(&self, p: P3) -> P3 {
        let d = sub(p, self.start);
        let (s, h) = (dot(d, self.along), dot(d, self.side));
        let (angle, bent, rest) = self.place(s);
        if angle == 0.0 {
            return p;
        }
        let (sin, cos) = (angle.dsin(), angle.dcos());
        let half = (0.5 * angle).dsin();
        // Along and beside the spine: the arc, then across it, then straight on.
        let x = bent * sin / angle - h * sin + rest * cos;
        let y = bent * 2.0 * half * half / angle + h * cos + rest * sin;
        let x = if s < 0.0 { -x } else { x };
        std::array::from_fn(|c| p[c] + (x - s) * self.along[c] + (y - h) * self.side[c])
    }

    /// The rigid motion of the cross-section at `p`, as a row-major matrix.
    pub fn motion(&self, p: P3) -> [f64; 16] {
        let s = dot(sub(p, self.start), self.along);
        let (angle, ..) = self.place(s);
        let angle = if s < 0.0 { -angle } else { angle };
        let (sin, cos) = (angle.dsin(), angle.dcos());
        let (a, b) = (self.along, self.side);
        let turn = |v: P3| -> P3 {
            let (x, y) = (dot(v, a), dot(v, b));
            let (dx, dy) = (x * cos - y * sin - x, x * sin + y * cos - y);
            std::array::from_fn(|c| v[c] + dx * a[c] + dy * b[c])
        };
        let columns = [
            turn([1.0, 0.0, 0.0]),
            turn([0.0, 1.0, 0.0]),
            turn([0.0, 0.0, 1.0]),
        ];
        let (to, from) = (self.point(p), turn(p));
        let mut m = [0.0; 16];
        for r in 0..3 {
            for (c, column) in columns.iter().enumerate() {
                m[4 * r + c] = column[r];
            }
            m[4 * r + 3] = to[r] - from[r];
        }
        m[15] = 1.0;
        m
    }

    /// The one rigid motion that all these points share, when the bend is no more than that
    /// for them: before the start, or beyond the end of a limited spine.
    pub fn rigid(&self, points: impl Iterator<Item = P3>) -> Option<[f64; 16]> {
        let mut range: Option<(f64, f64, P3)> = None;
        for p in points {
            let s = dot(sub(p, self.start), self.along);
            range = Some(range.map_or((s, s, p), |(lo, hi, q)| (lo.min(s), hi.max(s), q)));
        }
        let (lo, hi, p) = range?;
        let same = self.angle == 0.0
            || (hi <= 0.0 && !self.symmetric)
            || (self.limit && (lo >= self.length || self.symmetric && hi <= -self.length));
        same.then(|| self.motion(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_PI_2, PI, TAU};

    const Z: P3 = [0.0, 0.0, 1.0];
    const X: P3 = [1.0, 0.0, 0.0];

    fn near(a: P3, b: P3) {
        let d = sub(a, b);
        assert!(dot(d, d).sqrt() < 1e-12, "{a:?} {b:?}");
    }

    /// A spine of length 10 along x, bent by a quarter turn to y.
    fn quarter() -> Bend {
        Bend::by_angle([[1., 2., 3.], [11., 2., 3.]], Z, X, FRAC_PI_2).unwrap()
    }

    #[test]
    fn the_spine_becomes_an_arc_of_its_length() {
        let b = quarter();
        let r = 10.0 / FRAC_PI_2;
        near(b.point([1., 2., 3.]), [1., 2., 3.]);
        near(b.point([11., 2., 3.]), [1. + r, 2. + r, 3.]);
        let h = 0.5f64.sqrt();
        near(b.point([6., 2., 3.]), [1. + r * h, 2. + r - r * h, 3.]);
        // Across the spine by 1 to the inside, and out of the plane.
        near(b.point([11., 3., 5.]), [r, 2. + r, 5.]);
        // Before the start nothing moves; beyond the end it goes straight on, or around.
        near(b.point([-4., 3., 5.]), [-4., 3., 5.]);
        near(b.point([13., 2., 3.]), [1. + r, 4. + r, 3.]);
        let on = Bend { limit: false, ..b };
        near(on.point([21., 2., 3.]), [1., 2. + 2. * r, 3.]);
        let both = Bend {
            symmetric: true,
            ..b
        };
        near(both.point([-9., 2., 3.]), [1. - r, 2. + r, 3.]);
        near(both.point([-11., 3., 3.]), [2. - r, 4. + r, 3.]);
        // The other way.
        let back = Bend::by_angle([[1., 2., 3.], [11., 2., 3.]], Z, X, -FRAC_PI_2).unwrap();
        near(back.point([11., 2., 3.]), [1. + r, 2. - r, 3.]);
        near(back.point([11., 3., 3.]), [2. + r, 2. - r, 3.]);
    }

    #[test]
    fn the_circle_goes_through_the_point() {
        let spine = [[0.; 3], [4., 0., 0.]];
        // A circle of radius 2 about (0, 0, 2).
        for q in [[2., 0., 2.], [0., 0., 4.], [-2., 0., 2.]] {
            let b = Bend::through(spine, q).unwrap();
            assert!((b.angle - 2.0).abs() < 1e-12, "{q:?}");
            near(b.point([PI, 0., 0.]), [2., 0., 2.]);
        }
        // Straight: nothing moves.
        for q in [[9., 0., 0.], [0.; 3], [-2., 0., 0.]] {
            let b = Bend::through(spine, q).unwrap();
            assert_eq!((b.angle, b.point([1., 2., 3.])), (0.0, [1., 2., 3.]));
        }
        assert_eq!(Bend::through(spine, [0.1, 0.1, 0.]), Err(Refusal::Turns));
        assert_eq!(
            Bend::through(spine, [f64::NAN, 0., 0.]),
            Err(Refusal::Spine)
        );
        assert_eq!(Bend::through([X, X], Z), Err(Refusal::Spine));
    }

    #[test]
    fn angles_have_a_side() {
        // Along the normal: to the side of the other direction.
        let b = Bend::by_angle([[0.; 3], Z], Z, X, PI).unwrap();
        near(b.point(Z), [2.0 / PI, 0., 0.]);
        assert!(Bend::by_angle([[0.; 3], X], Z, X, TAU).is_ok());
        assert_eq!(Bend::by_angle([[0.; 3], X], Z, X, 6.3), Err(Refusal::Turns));
        assert_eq!(
            Bend::by_angle([[0.; 3], X], Z, X, f64::NAN),
            Err(Refusal::Spine)
        );
    }

    /// The motion takes the point where the bend takes it, keeps lengths, and is the bend
    /// itself for what lies beyond the spine.
    #[test]
    fn motions() {
        let put = |m: [f64; 16], p: P3| -> P3 {
            std::array::from_fn(|r| (0..3).map(|c| m[4 * r + c] * p[c]).sum::<f64>() + m[4 * r + 3])
        };
        for b in [
            quarter(),
            Bend {
                symmetric: true,
                ..quarter()
            },
        ] {
            for p in [[4., 5., 6.], [-3., 1., 0.], [30., 1., 2.], [-30., 4., 2.]] {
                let m = b.motion(p);
                near(put(m, p), b.point(p));
                let (x, y) = (sub(put(m, [1.; 3]), put(m, [2., 3., 5.])), [-1., -2., -4.]);
                assert!((dot(x, x) - dot(y, y)).abs() < 1e-12);
                // The cross-section goes along.
                let q = [p[0], p[1] + 2.0, p[2] - 1.0];
                near(put(m, q), b.point(q));
            }
            let far = [[11., 0., 0.], [15., 4., 1.], [20., -4., 0.]];
            let m = b.rigid(far.into_iter()).unwrap();
            for p in far {
                near(put(m, p), b.point(p));
            }
            assert!(b
                .rigid([[10., 0., 0.], [15., 0., 0.]].into_iter())
                .is_none());
            assert!(Bend { limit: false, ..b }.rigid(far.into_iter()).is_none());
            let before = [[1., 9., 0.], [-9., 0., 1.]];
            assert_eq!(b.rigid(before.into_iter()).is_some(), !b.symmetric);
            let past = [[-9., 9., 0.], [-12., 0., 1.]];
            let m = b.rigid(past.into_iter()).unwrap();
            for p in past {
                near(put(m, p), b.point(p));
            }
        }
        assert!(quarter().rigid(std::iter::empty()).is_none());
    }
}
