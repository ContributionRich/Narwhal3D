// SPDX-License-Identifier: GPL-3.0-or-later
//! A profile revolved about an axis while its end follows a rail curve (`RailRevolve`, #1376).
//!
//! With `e` the arm from the axis to the end of the profile, and `f` the arm at right angles
//! to it, every profile point has an arm `a * e + b * f`. Turning and scaling the section so
//! that `e` becomes the arm `r` of a rail point gives `a * r + b * (axis x r)`: linear in the
//! profile and linear in the rail. So the result is the product of the two NURBS curves,
//! exactly, for every rail; a circle about the axis gives a plain revolve.
//!
//! OURS: along the axis the section moves with the rail, or with `scale_height` is stretched
//! from the start of the axis, so that its end stays on the rail either way.
//!
//! Knots are openNURBS's (`order + count - 2` values), control points homogeneous
//! `(x*w, y*w, z*w, w)`.

use crate::curvex::Curve as Clamping;
use crate::nearest::{search, Nurbs};

type P3 = [f64; 3];

/// Lengths this small, times the size of the coordinates when that is above 1, are zero.
const SAME: f64 = 1e-12;

#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub order: usize,
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// Direction 0 is the profile and 1 the rail; control point `(i, j)` starts at
/// `(i * count[1] + j) * 4`.
#[derive(Clone, Debug, PartialEq)]
pub struct Surface {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// Why there is no surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// Data openNURBS would not accept.
    Invalid,
    /// The two axis points are one.
    NoAxis,
    /// The nearest end of the profile is this far from the rail.
    Apart(f64),
    /// That end is on the axis.
    EndOnAxis,
    /// The rail touches the axis, or comes this near to it.
    RailOnAxis(f64),
    /// The end is at the height of the axis start, so its height cannot be stretched.
    NoHeight,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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

impl Curve {
    /// Clamped at both ends, with weights.
    fn clamped(&self) -> Option<Self> {
        let n = self.cvs.len() / 4;
        let k = &self.knots;
        if self.order < 2
            || n < self.order
            || self.cvs.len() != n * 4
            || k.len() != n + self.order - 2
            || k.windows(2).any(|w| w[0] > w[1])
            || k[self.order - 2] >= k[n - 1]
        {
            return None;
        }
        let mut cvs = self.cvs.clone();
        for h in cvs.chunks_exact_mut(4) {
            if !self.rational {
                h[3] = 1.0;
            }
            if !h.iter().all(|x| x.is_finite()) {
                return None;
            }
        }
        let mut c = Clamping {
            order: self.order,
            cv_count: n,
            rational: true,
            cvs,
            knots: k.clone(),
        };
        c.clamp_ends();
        Some(Self {
            order: self.order,
            knots: c.knots,
            cvs: c.cvs,
            rational: self.rational,
        })
    }

    fn nurbs(&self) -> Option<Nurbs<'_>> {
        Nurbs::new(self.order, &self.knots, &self.cvs, true)
    }

    fn points(&self) -> impl Iterator<Item = (P3, f64)> + '_ {
        let point = |h: &[f64]| ([h[0] / h[3], h[1] / h[3], h[2] / h[3]], h[3]);
        self.cvs.chunks_exact(4).map(point)
    }
}

/// The surface that `profile` sweeps about the axis from `axis[0]` to `axis[1]` while its end
/// follows `rail`; the end is the one on the rail within `tolerance`.
pub fn revolve(
    profile: &Curve,
    rail: &Curve,
    axis: [P3; 2],
    scale_height: bool,
    tolerance: f64,
) -> Result<Surface, Refused> {
    let profile = profile.clamped().ok_or(Refused::Invalid)?;
    let rail = rail.clamped().ok_or(Refused::Invalid)?;
    let (p, r) = (
        profile.nurbs().ok_or(Refused::Invalid)?,
        rail.nurbs().ok_or(Refused::Invalid)?,
    );
    let size = (profile.points().chain(rail.points()))
        .flat_map(|(p, _)| p)
        .fold(1.0f64, |m, x| m.max(x.abs()));
    let least = SAME * size;

    let along = sub(axis[1], axis[0]);
    let length = dot(along, along).sqrt();
    if !(length.is_finite() && length > least) {
        return Err(Refused::NoAxis);
    }
    let up = along.map(|x| x / length);
    // The arm from the axis, and the height above the axis start.
    let split = |q: P3| {
        let d = sub(q, axis[0]);
        let h = dot(d, up);
        ([0, 1, 2].map(|k| d[k] - h * up[k]), h)
    };

    let near = |c: &Nurbs, q: P3| {
        let (t0, t1) = c.domain();
        let gap = sub(c.point(t0), c.point(t1));
        search(c, q, dot(gap, gap).sqrt() <= least)
    };
    let (t0, t1) = p.domain();
    let [start, end] = [t0, t1].map(|t| {
        let q = p.point(t);
        (q, near(&r, q))
    });
    let (end, on) = if start.1.distance < end.1.distance {
        start
    } else {
        end
    };
    // A distance that is no number is refused too.
    if on.distance.is_nan() || on.distance > tolerance {
        return Err(Refused::Apart(on.distance));
    }
    let (e, height) = split(end);
    let square = dot(e, e);
    if square.sqrt() <= tolerance.max(least) {
        return Err(Refused::EndOnAxis);
    }
    // The rail seen along the axis: its nearest point to the axis.
    let mut flat = rail.clone();
    for h in flat.cvs.chunks_exact_mut(4) {
        let q = split([h[0] / h[3], h[1] / h[3], h[2] / h[3]]).0;
        (0..3).for_each(|k| h[k] = q[k] * h[3]);
    }
    let away = near(&flat.nurbs().ok_or(Refused::Invalid)?, [0.0; 3]).distance;
    if away.is_nan() || away <= tolerance.max(least) {
        return Err(Refused::RailOnAxis(away));
    }
    if scale_height && height.abs() <= tolerance.max(least) {
        return Err(Refused::NoHeight);
    }

    let f = cross(up, e);
    let mut cvs = Vec::new();
    for (q, w) in profile.points() {
        let (arm, h) = split(q);
        let (a, b) = (dot(arm, e) / square, dot(arm, f) / square);
        for (q, v) in rail.points() {
            let (r, to) = split(q);
            let side = cross(up, r);
            let h = if scale_height {
                h * to / height
            } else {
                h + to - height
            };
            let w = w * v;
            cvs.extend([0, 1, 2].map(|k| (axis[0][k] + a * r[k] + b * side[k] + h * up[k]) * w));
            cvs.push(w);
        }
    }
    Ok(Surface {
        order: [profile.order, rail.order],
        count: [profile.cvs.len() / 4, rail.cvs.len() / 4],
        knots: [profile.knots, rail.knots],
        cvs,
        rational: profile.rational || rail.rational,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_1_SQRT_2;

    const TOL: f64 = 0.001;
    const UP: [P3; 2] = [[0., 0., 0.], [0., 0., 7.]];

    fn curve(order: usize, knots: &[f64], points: &[P3]) -> Curve {
        let cvs = points.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]);
        Curve {
            order,
            knots: knots.to_vec(),
            cvs: cvs.collect(),
            rational: false,
        }
    }

    /// A full circle about the z axis.
    fn circle(radius: f64, z: f64) -> Curve {
        let corners = [
            [1., 0.],
            [1., 1.],
            [0., 1.],
            [-1., 1.],
            [-1., 0.],
            [-1., -1.],
            [0., -1.],
            [1., -1.],
            [1., 0.],
        ];
        let mut cvs = Vec::new();
        for (k, [x, y]) in corners.into_iter().enumerate() {
            let w = if k % 2 == 1 { FRAC_1_SQRT_2 } else { 1.0 };
            cvs.extend([x * radius * w, y * radius * w, z * w, w]);
        }
        Curve {
            order: 3,
            knots: vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
            cvs,
            rational: true,
        }
    }

    /// A bent profile that is not in one plane with the axis; its end is at (2, 0, 5).
    fn profile() -> Curve {
        let points = [[0.5, 1., 0.], [3., 1.5, 1.], [1., -1., 3.], [2., 0., 5.]];
        curve(3, &[0., 0., 1., 3., 3.], &points)
    }

    /// An open rail of changing height through (2, 0, 5), which it reaches at 1.
    fn rail() -> Curve {
        let points = [
            [3., -4., 4.],
            [2., -2., 5.],
            [2., 2., 5.],
            [-1., 4., 9.],
            [-3., 1., 6.],
        ];
        curve(3, &[0., 0., 1., 2., 3., 3.], &points)
    }

    fn at(s: &Surface, u: f64, v: f64) -> P3 {
        let row = |r: &[f64]| {
            let of = |c: Vec<f64>| {
                Nurbs::new(s.order[1], &s.knots[1], &c, false)
                    .unwrap()
                    .point(v)
            };
            let [x, y, z] = of(r.to_vec());
            let [w, ..] = of(r.chunks(4).flat_map(|h| [h[3], 0., 0., 1.]).collect());
            [x, y, z, w]
        };
        let c: Vec<f64> = s.cvs.chunks(s.count[1] * 4).flat_map(row).collect();
        Nurbs::new(s.order[0], &s.knots[0], &c, true)
            .unwrap()
            .point(u)
    }

    fn dist(a: P3, b: P3) -> f64 {
        let d = sub(a, b);
        dot(d, d).sqrt()
    }

    fn steps(from: f64, to: f64) -> impl Iterator<Item = f64> {
        (0..=20).map(move |k| from + (to - from) * f64::from(k) / 20.0)
    }

    /// Each section is the profile turned about the axis by the angle of the rail point.
    #[test]
    fn a_circle_gives_a_plain_revolve() {
        let (p, r) = (profile(), circle(2.0, 5.0));
        let s = revolve(&p, &r, UP, false, TOL).unwrap();
        assert_eq!((s.order, s.count, s.rational), ([3, 3], [4, 9], true));
        assert_eq!(s.knots, [p.knots.clone(), r.knots.clone()]);
        for scaled in [false, true] {
            let s = revolve(&p, &r, UP, scaled, TOL).unwrap();
            for v in steps(0.0, 4.0) {
                let [x, y, _] = r.nurbs().unwrap().point(v);
                let (c, d) = (x / 2.0, y / 2.0);
                for u in steps(0.0, 3.0) {
                    let q = p.nurbs().unwrap().point(u);
                    let turned = [c * q[0] - d * q[1], d * q[0] + c * q[1], q[2]];
                    assert!(dist(at(&s, u, v), turned) < 1e-12);
                }
            }
        }
    }

    /// Both curves lie on the surface at their own parameters, whichever end of the profile
    /// is on the rail and wherever the axis is; each section keeps its shape seen along the
    /// axis.
    #[test]
    fn the_surface_contains_the_profile_and_the_rail() {
        // A turn that takes z to a slanted axis, and a move.
        let moved = |q: P3| {
            let [x, y, z] = q;
            let (c, s) = (0.6, 0.8);
            let [x, y, z] = [c * x + s * z, y, c * z - s * x];
            [x + 10.0, c * y - s * z - 3.0, s * y + c * z + 1.0]
        };
        let put = |c: &Curve| {
            let points: Vec<P3> = c.points().map(|(q, _)| moved(q)).collect();
            curve(c.order, &c.knots, &points)
        };
        let mut back = profile();
        back.cvs = back.cvs.chunks(4).rev().flatten().copied().collect();
        back.knots = back.knots.iter().rev().map(|k| 3.0 - k).collect();
        let r = rail();
        for (p, end) in [(profile(), 3.0), (back, 0.0)] {
            for scaled in [false, true] {
                let axis = UP.map(moved);
                let s = revolve(&put(&p), &put(&r), axis, scaled, TOL).unwrap();
                assert!(!s.rational);
                for v in steps(0.0, 3.0) {
                    let [x, y, z] = r.nurbs().unwrap().point(v);
                    assert!(dist(at(&s, end, v), moved([x, y, z])) < 1e-12);
                    for u in steps(0.0, 3.0) {
                        let q = p.nurbs().unwrap().point(u);
                        assert!(dist(at(&s, u, 1.0), moved(q)) < 1e-12);
                        // The end of the profile is at (2, 0, 5).
                        let (a, b) = (q[0] / 2.0, q[1] / 2.0);
                        let h = if scaled {
                            q[2] * z / 5.0
                        } else {
                            q[2] + z - 5.0
                        };
                        let want = moved([a * x - b * y, a * y + b * x, h]);
                        assert!(dist(at(&s, u, v), want) < 1e-12);
                    }
                }
            }
        }
    }

    /// Only the shape of the curves counts, not how their ends are written.
    #[test]
    fn unclamped_knots_are_clamped() {
        let free = curve(
            3,
            &[-1., 0., 1., 2.],
            &[[2., -2., 5.], [2., 2., 5.], [2., 6., 5.]],
        );
        let s = revolve(&profile(), &free, UP, false, TOL).unwrap();
        assert_eq!(s.knots[1], [0., 0., 1., 1.]);
        for v in steps(0.0, 1.0) {
            assert!(dist(at(&s, 3.0, v), free.nurbs().unwrap().point(v)) < 1e-12);
        }
    }

    #[test]
    fn what_cannot_be_revolved_is_refused() {
        let (p, r) = (profile(), rail());
        let line = |a: P3, b: P3| curve(2, &[0., 1.], &[a, b]);
        let made = |p: &Curve, r: &Curve, scaled| revolve(p, r, UP, scaled, TOL);
        let one = [[1., 1., 1.]; 2];
        assert_eq!(revolve(&p, &r, one, false, TOL), Err(Refused::NoAxis));
        assert_eq!(made(&p, &circle(2.5, 5.0), false), Err(Refused::Apart(0.5)));
        assert!(revolve(&p, &circle(2.5, 5.0), UP, false, 0.6).is_ok());
        // The profile ends on the axis, where the rail begins.
        let to_axis = line([3., 1., 0.], [0., 0., 5.]);
        let from_axis = line([0., 0., 5.], [4., 0., 5.]);
        assert_eq!(made(&to_axis, &from_axis, false), Err(Refused::EndOnAxis));
        // The rail goes through the axis between its ends, at another height.
        let through = line([2., 0., 5.], [-2., 0., 8.]);
        let Err(Refused::RailOnAxis(d)) = made(&p, &through, false) else {
            panic!("not refused");
        };
        assert!(d < 1e-9);
        // The end at the height of the axis start.
        let low = line([1., 0., 4.], [2., 0., 0.]);
        assert_eq!(made(&low, &circle(2.0, 0.0), true), Err(Refused::NoHeight));
        assert!(made(&low, &circle(2.0, 0.0), false).is_ok());
        let mut bad = p.clone();
        bad.cvs.pop();
        assert_eq!(made(&bad, &r, false), Err(Refused::Invalid));
        assert_eq!(made(&p, &bad, false), Err(Refused::Invalid));
        for w in [0.0, -1.0, f64::NAN] {
            let mut weight = circle(2.0, 5.0);
            weight.cvs[7] = w;
            assert_eq!(made(&p, &weight, false), Err(Refused::Invalid), "{w}");
        }
    }
}
