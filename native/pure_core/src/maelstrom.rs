//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The map of `Maelstrom` (#1884): space turned about an axis, by the full angle up to a
//! first radius and not at all from a second one on. Between them the angle falls off
//! smoothly (OURS: `1 - t^3 (10 - 15 t + 6 t^2)`, so that it meets both sides without a
//! jump in the direction or the curvature). Every point keeps its distance from the axis
//! and its height along it.

use crate::detmath::DetMath;
use crate::mapped_fit::{self, apart, fit_image, move_points, Mapped, Net, Shape};
use std::f64::consts::FRAC_PI_2;

type P3 = [f64; 3];

/// Why there is no such map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The axis has no direction, or a number is not finite.
    Axis,
    /// A radius below 0.
    Radius,
    /// The second radius is not larger than the first.
    Order,
}

/// A twist of space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Maelstrom {
    center: P3,
    axis: P3,
    inner: f64,
    outer: f64,
    /// In radians, counter-clockwise against the axis.
    angle: f64,
}

/// What becomes of a curve or a surface.
#[derive(Clone, Debug, PartialEq)]
pub enum Image {
    /// It lies beyond the second radius.
    Still,
    /// It lies within the first radius: one rigid motion, as a row-major matrix.
    Motion([f64; 16]),
    Made(Mapped),
}

/// The most pieces a net is looked at in.
const PIECES: usize = 10_000;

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

fn length(v: P3) -> f64 {
    dot(v, v).sqrt()
}

impl Maelstrom {
    pub fn new(
        center: P3,
        axis: P3,
        [inner, outer]: [f64; 2],
        angle: f64,
    ) -> Result<Self, Refusal> {
        let l = length(axis);
        let numbers = [inner, outer, angle, l];
        if !(l > 1e-12 && numbers.iter().chain(&center).all(|x| x.is_finite())) {
            return Err(Refusal::Axis);
        }
        if inner < 0.0 {
            return Err(Refusal::Radius);
        }
        if outer - inner <= 1e-9 * outer.max(1.0) {
            return Err(Refusal::Order);
        }
        Ok(Self {
            center,
            axis: axis.map(|x| x / l),
            inner,
            outer,
            angle,
        })
    }

    /// From the axis, square to it.
    fn across(&self, p: P3) -> P3 {
        let d: P3 = std::array::from_fn(|c| p[c] - self.center[c]);
        let up = dot(d, self.axis);
        std::array::from_fn(|c| d[c] - up * self.axis[c])
    }

    /// The distance of a point from the axis.
    pub fn radius(&self, p: P3) -> f64 {
        length(self.across(p))
    }

    /// The angle at a distance from the axis.
    fn angle_at(&self, r: f64) -> f64 {
        let t = (r - self.inner) / (self.outer - self.inner);
        if t <= 0.0 {
            self.angle
        } else if t >= 1.0 {
            0.0
        } else {
            self.angle * (1.0 - t * t * t * (10.0 - t * (15.0 - 6.0 * t)))
        }
    }

    /// Where a point goes.
    pub fn point(&self, p: P3) -> P3 {
        let d = self.across(p);
        let angle = self.angle_at(length(d));
        if angle == 0.0 {
            return p;
        }
        let side = cross(self.axis, d);
        let (sin, half) = (angle.dsin(), (0.5 * angle).dsin());
        let less = 2.0 * half * half;
        std::array::from_fn(|c| p[c] + sin * side[c] - less * d[c])
    }

    /// The turn of the place `p`, as a row-major matrix; `None` where nothing moves.
    pub fn motion(&self, p: P3) -> Option<[f64; 16]> {
        let angle = self.angle_at(self.radius(p));
        (angle != 0.0).then(|| self.turn(angle))
    }

    fn turn(&self, angle: f64) -> [f64; 16] {
        let (sin, half) = (angle.dsin(), (0.5 * angle).dsin());
        let less = 2.0 * half * half;
        let mut m = [0.0; 16];
        for c in 0..3 {
            let e: P3 = std::array::from_fn(|k| f64::from(u8::from(k == c)));
            let side = cross(self.axis, e);
            for r in 0..3 {
                let flat = e[r] - self.axis[c] * self.axis[r];
                m[4 * r + c] = e[r] + sin * side[r] - less * flat;
            }
        }
        for r in 0..3 {
            let turned: f64 = (0..3).map(|c| m[4 * r + c] * self.center[c]).sum();
            m[4 * r + 3] = self.center[r] - turned;
        }
        m[15] = 1.0;
        m
    }

    /// The place of a point in the plane across the axis.
    fn flat(&self, [x, y]: [P3; 2], p: P3) -> [f64; 2] {
        let d = self.across(p);
        [dot(d, x), dot(d, y)]
    }

    /// What becomes of a curve or an untrimmed surface: with its own control points moved
    /// (`structure`), or else within the tolerance.
    pub fn image(
        &self,
        net: &Net,
        structure: bool,
        tolerance: f64,
    ) -> Result<Image, mapped_fit::Refusal> {
        let from = Shape::new(net).ok_or(mapped_fit::Refusal::Invalid)?;
        // No more than a quarter turn of change over one piece.
        let size = (self.outer - self.inner) / (self.angle.abs() / FRAC_PI_2).max(1.0);
        let (breaks, mut side) = self.pieces(net, from.breaks(), size)?;
        if side == Side::Close {
            // Perhaps smaller pieces show that it lies on one side.
            if let Ok((_, known)) = self.pieces(net, breaks.clone(), size / 1024.0) {
                side = known;
            }
        }
        match side {
            Side::Beyond => return Ok(Image::Still),
            Side::Within if self.angle == 0.0 => return Ok(Image::Still),
            Side::Within => return Ok(Image::Motion(self.turn(self.angle))),
            Side::Between | Side::Close => {}
        }
        let at = |at: [f64; 2]| self.point(from.point(at));
        if !structure {
            return fit_image(&frame(net, &breaks), at, tolerance).map(Image::Made);
        }
        let mut made = move_points(net, |p| self.point(p))?;
        // A few points in the spans of the net itself can all be beside the twist.
        let to = Shape::new(&made.net).ok_or(mapped_fit::Refusal::Invalid)?;
        let [u, v] = breaks.each_ref().map(|b| inside(b));
        for s in &u {
            for t in &v {
                made.deviation = made.deviation.max(apart(at([*s, *t]), to.point([*s, *t])));
            }
        }
        Ok(Image::Made(made))
    }

    /// The net cut into pieces that are small where the angle changes, and where it lies.
    fn pieces(
        &self,
        net: &Net,
        mut breaks: [Vec<f64>; 2],
        size: f64,
    ) -> Result<([Vec<f64>; 2], Side), mapped_fit::Refusal> {
        let plane = {
            let k = (0..3).fold(0, |k, c| {
                if self.axis[c].abs() < self.axis[k].abs() {
                    c
                } else {
                    k
                }
            });
            let mut e = [0.0; 3];
            e[k] = 1.0;
            let x = cross(self.axis, e);
            let l = length(x);
            let x = x.map(|c| c / l);
            [x, cross(self.axis, x)]
        };
        loop {
            let count = breaks.each_ref().map(|b| b.len() - 1);
            if count[0] * count[1] > PIECES {
                return Err(mapped_fit::Refusal::TooFine);
            }
            let mut cut = count.map(|n| vec![false; n]);
            let (mut beyond, mut within, mut touched) = (true, true, false);
            for i in 0..count[0] {
                for j in 0..count[1] {
                    let to = [[i, 0], [j, 1]].map(|[k, d]| [breaks[d][k], breaks[d][k + 1]]);
                    let points = piece(net, to);
                    let flat: Vec<_> = points.iter().map(|p| self.flat(plane, *p)).collect();
                    let is_beyond = clear(&flat, self.outer);
                    let is_within = flat
                        .iter()
                        .all(|[x, y]| x * x + y * y <= self.inner * self.inner * (1.0 + 1e-12));
                    beyond &= is_beyond;
                    within &= is_within;
                    if is_beyond || is_within {
                        continue;
                    }
                    let n = net.order;
                    for k in [0, n[1] - 1, (n[0] - 1) * n[1], n[0] * n[1] - 1] {
                        let t = (self.radius(points[k]) - self.inner) / (self.outer - self.inner);
                        touched |= 1e-9 < t && t < 1.0 - 1e-9;
                    }
                    let long = |step: usize, lines: usize, next: usize, many: usize| {
                        (0..lines).any(|l| {
                            let p = |k: usize| points[l * step + k * next];
                            (1..many).map(|k| apart(p(k), p(k - 1))).sum::<f64>() > size
                        })
                    };
                    cut[0][i] |= long(1, n[1], n[1], n[0]);
                    cut[1][j] |= long(n[1], n[0], 1, n[1]);
                }
            }
            if !cut.iter().flatten().any(|c| *c) {
                let side = match (beyond, within) {
                    (true, _) => Side::Beyond,
                    (_, true) => Side::Within,
                    _ if touched => Side::Between,
                    _ => Side::Close,
                };
                return Ok((breaks, side));
            }
            for (b, cut) in breaks.iter_mut().zip(&cut) {
                let mut next = vec![b[0]];
                for (w, cut) in b.windows(2).zip(cut) {
                    let half = 0.5 * (w[0] + w[1]);
                    if *cut {
                        if !(w[0] < half && half < w[1]) {
                            return Err(mapped_fit::Refusal::TooFine);
                        }
                        next.push(half);
                    }
                    next.push(w[1]);
                }
                *b = next;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Beyond,
    Within,
    /// A point of it is between the radii.
    Between,
    /// No such point was found, and no proof that there is none.
    Close,
}

/// Parameters inside the spans between the breaks.
fn inside(breaks: &[f64]) -> Vec<f64> {
    let of = |w: &[f64]| [1.0, 3.0, 5.0, 7.0].map(|k| w[0] + (w[1] - w[0]) * k / 8.0);
    breaks.windows(2).flat_map(of).collect()
}

/// Whether the hull of the points lies beyond a circle about the origin: on the far side
/// of a line that does not cut it.
fn clear(points: &[[f64; 2]], radius: f64) -> bool {
    let far = radius * (1.0 - 1e-12);
    let beyond = |[x, y]: [f64; 2]| {
        let l = (x * x + y * y).sqrt();
        l > 0.0 && points.iter().all(|p| p[0] * x + p[1] * y >= far * l)
    };
    if points.iter().any(|[x, y]| x * x + y * y < far * far) {
        return false;
    }
    // The point of the hull that is nearest to the origin is a corner or on a side.
    points.iter().enumerate().any(|(i, a)| {
        beyond(*a)
            || points[..i].iter().any(|b| {
                let (x, y) = (b[1] - a[1], a[0] - b[0]);
                beyond([x, y]) || beyond([-x, -y])
            })
    })
}

/// The values of one direction at the ends and between them: the control points of the
/// part `[from, to]` of one span, by blossoms.
fn part(order: usize, knots: &[f64], [from, to]: [f64; 2], row: &[[f64; 4]]) -> Vec<[f64; 4]> {
    let p = order - 1;
    if p == 0 {
        return row.to_vec();
    }
    // The span, with openNURBS knots: `knots[j - 1]` is the full vector's knot `j`.
    let last = row.len() - 1;
    let half = 0.5 * (from + to);
    let j = knots[..last].partition_point(|k| *k <= half).max(p);
    (0..=p)
        .map(|n| {
            let mut d = row[j - p..=j].to_vec();
            for r in 1..=p {
                let t = if r <= n { to } else { from };
                for i in (r..=p).rev() {
                    let (lo, hi) = (knots[j - p + i - 1], knots[i + j - r]);
                    let s = (t - lo) / (hi - lo);
                    let before = d[i - 1];
                    (0..4).for_each(|c| d[i][c] = before[c] + s * (d[i][c] - before[c]));
                }
            }
            d[p]
        })
        .collect()
}

/// The control points of a part of one span of each direction, the second index the faster.
fn piece(net: &Net, [u, v]: [[f64; 2]; 2]) -> Vec<P3> {
    let cv = |k: usize| -> [f64; 4] { std::array::from_fn(|c| net.cvs[4 * k + c]) };
    let rows: Vec<Vec<[f64; 4]>> = (0..net.count[0])
        .map(|i| {
            let row: Vec<_> = (0..net.count[1])
                .map(|j| cv(i * net.count[1] + j))
                .collect();
            part(net.order[1], &net.knots[1], v, &row)
        })
        .collect();
    let columns: Vec<Vec<[f64; 4]>> = (0..net.order[1])
        .map(|j| {
            let column: Vec<_> = rows.iter().map(|r| r[j]).collect();
            part(net.order[0], &net.knots[0], u, &column)
        })
        .collect();
    (0..net.order[0])
        .flat_map(|i| columns.iter().map(move |c| c[i]))
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect()
}

/// A net over the same domain with spans between these breaks: as smooth as the old one at
/// its knots, and smooth at the others. Only its knots count.
fn frame(net: &Net, breaks: &[Vec<f64>; 2]) -> Net {
    let mut made = Net {
        order: net.order,
        count: net.count,
        knots: Default::default(),
        cvs: Vec::new(),
    };
    for (d, breaks) in breaks.iter().enumerate() {
        if net.order[d] == 1 {
            continue;
        }
        let p = net.order[d] - 1;
        let q = p.max(3);
        let last = breaks.len() - 1;
        for (i, b) in breaks.iter().enumerate() {
            let old = net.knots[d].iter().filter(|k| *k == b).count();
            let many = match (i == 0 || i == last, old) {
                (true, _) => q,
                (_, 0) => 1,
                (_, m) => q + m.min(p) - p,
            };
            made.knots[d].extend(std::iter::repeat_n(*b, many));
        }
        made.order[d] = q + 1;
        made.count[d] = made.knots[d].len() + 1 - q;
    }
    made.cvs = [0.0, 0.0, 0.0, 1.0].repeat(made.count[0] * made.count[1]);
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

    const Z: P3 = [0.0, 0.0, 1.0];

    fn near(a: P3, b: P3) {
        assert!(apart(a, b) < 1e-12, "{a:?} {b:?}");
    }

    /// About x = 1, y = 2, from radius 2 to 6, by a quarter turn.
    fn quarter() -> Maelstrom {
        Maelstrom::new([1., 2., 3.], Z, [2., 6.], FRAC_PI_2).unwrap()
    }

    fn curve(order: usize, knots: &[f64], points: &[[f64; 4]]) -> Net {
        Net {
            order: [order, 1],
            count: [points.len(), 1],
            knots: [knots.to_vec(), Vec::new()],
            cvs: points
                .iter()
                .flat_map(|[x, y, z, w]| [x * w, y * w, z * w, *w])
                .collect(),
        }
    }

    fn line(a: P3, b: P3) -> Net {
        curve(
            2,
            &[0., 1.],
            &[[a[0], a[1], a[2], 1.], [b[0], b[1], b[2], 1.]],
        )
    }

    /// A full circle of four quarters.
    fn circle([x, y]: [f64; 2], r: f64) -> Net {
        let s = FRAC_1_SQRT_2;
        let at = [
            (1., 0., 1.),
            (1., 1., s),
            (0., 1., 1.),
            (-1., 1., s),
            (-1., 0., 1.),
            (-1., -1., s),
            (0., -1., 1.),
            (1., -1., s),
            (1., 0., 1.),
        ];
        let at = at.map(|(a, b, w)| [x + r * a, y + r * b, 0., w]);
        curve(3, &[0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], &at)
    }

    fn made(i: Image) -> Mapped {
        match i {
            Image::Made(m) => m,
            i => panic!("{i:?}"),
        }
    }

    /// The largest distance at the same parameters, looked for between many points.
    fn worst(m: &Maelstrom, from: &Net, to: &Net) -> f64 {
        let (a, b) = (Shape::new(from).unwrap(), Shape::new(to).unwrap());
        let [[lo, hi], [low, high]] = a.domain();
        let across = if from.order[1] == 1 { 0 } else { 60 };
        let along = if across == 0 { 20_000 } else { 200 };
        let mut most = 0.0f64;
        for i in 0..=along {
            for j in 0..=across {
                let t = [
                    lo + (hi - lo) * f64::from(i) / f64::from(along),
                    low + (high - low) * f64::from(j) / f64::from(across.max(1)),
                ];
                most = most.max(apart(m.point(a.point(t)), b.point(t)));
            }
        }
        most
    }

    #[test]
    fn the_angle_is_full_at_the_first_radius_and_gone_at_the_second() {
        let m = quarter();
        near(m.point([3., 2., 7.]), [1., 4., 7.]);
        near(m.point([2., 2., 7.]), [1., 3., 7.]);
        near(m.point([1., 2., 7.]), [1., 2., 7.]);
        for p in [[7., 2., 7.], [1., -4., 0.], [50., 2., 1.]] {
            assert_eq!(m.point(p), p);
            assert_eq!(m.motion(p), None);
        }
        // Halfway between: half the angle.
        let h = 4.0 * FRAC_1_SQRT_2;
        near(m.point([5., 2., 0.]), [1. + h, 2. + h, 0.]);
        // The other way, about a tilted axis, the distance and the height stay.
        let m = Maelstrom::new([1., 0., 0.], [1., 2., 2.], [0., 9.], -2.0).unwrap();
        let p = [3., 1., -2.];
        let q = m.point(p);
        assert!((m.radius(p) - m.radius(q)).abs() < 1e-12);
        assert!((dot(p, m.axis) - dot(q, m.axis)).abs() < 1e-12);
        let (a, b) = (m.across(p), m.across(q));
        assert!(dot(cross(a, b), m.axis) < 0.0);
    }

    /// 1 to 0 without a jump in the first two derivatives.
    #[test]
    fn the_angle_falls_off_smoothly() {
        let m = Maelstrom::new([0.; 3], Z, [1., 2.], 1.0).unwrap();
        let mut last = 1.0;
        for i in 1..=100 {
            let a = m.angle_at(1.0 + f64::from(i) / 100.0);
            assert!(a < last);
            last = a;
        }
        for (r, full) in [(1.0, 1.0), (2.0, 0.0)] {
            let h = 1e-3;
            for s in [-h, h] {
                assert!((m.angle_at(r + s) - full).abs() < 11.0 * h * h * h);
            }
        }
    }

    #[test]
    fn the_motion_is_the_turn_of_the_place() {
        let m = Maelstrom::new([1., 0., 2.], [1., 2., 2.], [1., 9.], 1.3).unwrap();
        for p in [[3., 1., -2.], [1.5, 0., 2.]] {
            let t = m.motion(p).unwrap();
            let on = |p: P3| -> P3 {
                std::array::from_fn(|r| {
                    t[4 * r] * p[0] + t[4 * r + 1] * p[1] + t[4 * r + 2] * p[2] + t[4 * r + 3]
                })
            };
            near(on(p), m.point(p));
            // Rigid: the axis stays, lengths stay.
            near(on([2., 2., 4.]), [2., 2., 4.]);
            assert!((apart(on([5., 5., 5.]), on([1., 7., 5.])) - 20f64.sqrt()).abs() < 1e-12);
        }
    }

    #[test]
    fn what_is_on_one_side_stays_or_moves_rigidly() {
        let m = quarter();
        let of = |net: &Net| m.image(net, false, 0.01).unwrap();
        // Beyond: a line, one that touches, a circle far around, one that is close.
        assert_eq!(of(&line([8., -50., 0.], [8., 50., 0.])), Image::Still);
        assert_eq!(of(&line([7., -50., 0.], [7., 50., 0.])), Image::Still);
        assert_eq!(of(&circle([1., 2.], 100.)), Image::Still);
        assert_eq!(of(&circle([1., 2.], 6.5)), Image::Still);
        assert_eq!(of(&circle([1.4, 2.], 6.5)), Image::Still);
        // Within: the full turn, exactly.
        let small = of(&circle([1.5, 2.], 1.));
        assert_eq!(small, Image::Motion(m.motion([1., 2., 0.]).unwrap()));
        // Both ends beyond, the middle not.
        made(of(&line([-50., 2., 0.], [50., 2., 0.])));
        made(of(&circle([1.6, 2.], 6.5)));
        // No angle moves nothing.
        let none = Maelstrom::new([0.; 3], Z, [5., 6.], 0.0).unwrap();
        assert_eq!(
            none.image(&circle([0.; 2], 1.), false, 0.01),
            Ok(Image::Still)
        );
    }

    #[test]
    fn a_line_becomes_a_spiral_within_the_tolerance() {
        for (m, far, tolerance) in [
            (quarter(), 20., 1e-3),
            (quarter(), 20., 1e-6),
            // A small twist far inside a long line, and several turns.
            (
                Maelstrom::new([0.3, 0.1, 0.], Z, [0.5, 1.], PI).unwrap(),
                5000.,
                1e-3,
            ),
            (
                Maelstrom::new([0.; 3], Z, [0., 10.], 3.0 * TAU).unwrap(),
                20.,
                1e-3,
            ),
        ] {
            let net = line([-far, 0., 1.], [far, 0., 1.]);
            let got = made(m.image(&net, false, tolerance).unwrap());
            assert!(got.deviation > 0.0 && got.deviation <= tolerance);
            let off = worst(&m, &net, &got.net);
            assert!(off <= 1.05 * tolerance, "{off} {tolerance}");
            // Smooth all along: no knot is more than simple inside.
            let k = &got.net.knots[0];
            assert!(k.windows(2).filter(|w| w[0] == w[1]).count() == 4);
        }
    }

    #[test]
    fn a_surface_follows_within_the_tolerance() {
        let m = quarter();
        let at = |x: f64, y: f64| [x, y, 0.1 * x, 1.];
        let net = Net {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 1.], vec![0., 1.]],
            cvs: [at(-9., -9.), at(-9., 9.), at(9., -9.), at(9., 9.)].concat(),
        };
        let got = made(m.image(&net, false, 0.01).unwrap());
        assert!(got.deviation <= 0.01);
        let off = worst(&m, &net, &got.net);
        assert!(off <= 0.0105, "{off}");
        // Moved by its own control points: all beyond, and it says how far that is off.
        let kept = made(m.image(&net, true, 0.01).unwrap());
        assert_eq!(kept.net, net);
        assert!(kept.deviation > 2.0, "{}", kept.deviation);
    }

    /// The points looked at in a long span itself would all miss the twist.
    #[test]
    fn moved_control_points_say_how_far_they_are_off() {
        let m = Maelstrom::new([0.3, 0.1, 0.], Z, [0.5, 1.], FRAC_PI_2).unwrap();
        let net = line([-700., 0., 0.], [5000., 0., 0.]);
        let got = made(m.image(&net, true, 0.01).unwrap());
        assert_eq!(got.net, net);
        assert!(got.deviation > 0.5, "{}", got.deviation);
        // Denser control points do move, in their places.
        let net = curve(
            3,
            &[0., 0., 1., 2., 2.],
            &[
                [-9., 0., 0., 1.],
                [0., 0., 0., 2.],
                [2., 0.1, 0., 1.],
                [9., 0., 0., 1.],
            ],
        );
        let m = quarter();
        let got = made(m.image(&net, true, 0.01).unwrap());
        assert_eq!((got.net.count, &got.net.knots), (net.count, &net.knots));
        let want = m.point([0., 0., 0.]);
        near(std::array::from_fn(|c| got.net.cvs[4 + c] / 2.), want);
        assert_eq!(got.net.cvs[7], 2.);
    }

    /// The pieces are parts of the net, with their ends and middles on it.
    #[test]
    fn pieces_are_parts_of_the_net() {
        let c = circle([1., 2.], 3.);
        let b = curve(
            4,
            &[0., 0., 0., 1., 3., 4., 4., 4.],
            &[
                [0., 0., 0., 1.],
                [1., 2., 0., 2.],
                [3., 1., 1., 1.],
                [4., -2., 0., 0.5],
                [6., 0., 2., 1.],
                [7., 3., 0., 1.],
            ],
        );
        for (net, from, to) in [(&c, 1.25, 1.5), (&b, 1., 3.), (&b, 1.5, 2.), (&b, 3., 4.)] {
            let p = piece(net, [[from, to], [0., 1.]]);
            near(p[0], mapped_fit::point(net, [from, 0.5]).unwrap());
            let last = mapped_fit::point(net, [to, 0.5]).unwrap();
            near(p[p.len() - 1], last);
        }
    }

    #[test]
    fn radii_out_of_order_are_refused() {
        let of = |r, angle| Maelstrom::new([0.; 3], Z, r, angle).unwrap_err();
        assert_eq!(of([2., 2.], 1.), Refusal::Order);
        assert_eq!(of([3., 2.], 1.), Refusal::Order);
        assert_eq!(of([-1., 2.], 1.), Refusal::Radius);
        assert_eq!(of([1., 2.], f64::NAN), Refusal::Axis);
        let flat = Maelstrom::new([0.; 3], [0.; 3], [1., 2.], 1.);
        assert_eq!(flat, Err(Refusal::Axis));
        // Far too many turns for a curve.
        let m = Maelstrom::new([0.; 3], Z, [1., 2.], 1e9).unwrap();
        let net = line([0.; 3], [9., 0., 0.]);
        let e = m.image(&net, false, 0.01).unwrap_err();
        assert_eq!(e, mapped_fit::Refusal::TooFine);
    }
}
