//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `HBar` (#91): a place on a curve or surface and its tangent there, as a bar with a handle
//! at the place and at both ends, and the edit that puts a handle somewhere else.
//!
//! Only control points move, by the least sum of squares that gives the place and the
//! tangents what was asked: degree, knots and weights stay. What holds of the control points
//! before holds after:
//!
//! * those at the two sides of a seam, and those of an edge that is one point (the pole of a
//!   sphere), stay together;
//! * where the pieces of a curve meet in one direction, as the arcs of a circle do, they
//!   still do. On a surface that is for joints whose rows all continue in the same ratio.
//!
//! An affine map keeps all of that, and there is one for every place and tangents, so there
//! is always a solution.
//!
//! An end of the bar is a `degree`-th of the knot span's length away along the derivative:
//! at the start of a Bezier curve it is the second control point.
use crate::mapped_fit::{Axis, Net};

type P3 = [f64; 3];

/// A handle of the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    /// The place itself.
    Place,
    /// An end of the tangent in a direction (0 or 1), the one towards lower parameters if
    /// `back`.
    End { along: usize, back: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The numbers do not make a curve or surface.
    Invalid,
    /// It closes up in a way that is not understood, so it could open.
    Seam,
    /// Too many pieces that must stay smooth.
    TooMany,
    /// The tangent would have no length.
    NoTangent,
}

/// The bar at a place.
#[derive(Clone, Debug)]
pub struct Handlebar {
    place: P3,
    /// From the place to the forward end, per direction that has a tangent.
    arms: [Option<P3>; 2],
    /// For each control point that can move: how far it goes when the place, the first or
    /// the second arm changes by 1.
    shares: Vec<(usize, [f64; 3])>,
}

fn sub(a: P3, b: P3) -> P3 {
    std::array::from_fn(|c| a[c] - b[c])
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn length(a: P3) -> f64 {
    dot(&a, &a).sqrt()
}

/// `row` without its parts along the `unit` vectors, which are at right angles.
fn rest(row: &[f64], unit: &[Vec<f64>]) -> Vec<f64> {
    let mut out = row.to_vec();
    // Once more takes away what rounding left.
    for _ in 0..2 {
        for u in unit {
            let k = dot(&out, u);
            out.iter_mut().zip(u).for_each(|(o, u)| *o -= k * u);
        }
    }
    out
}

/// Adds `row` to the `unit` vectors unless it depends on them.
fn add(row: &[f64], unit: &mut Vec<Vec<f64>>) -> bool {
    let r = rest(row, unit);
    let (now, before) = (dot(&r, &r).sqrt(), dot(row, row).sqrt());
    // Written so that not a number does not count.
    let new = now > 1e-9 * before;
    if new {
        unit.push(r.iter().map(|x| x / now).collect());
    }
    new
}

/// Smooth joints: three control points in a line and the ratio of their legs.
type Joints = Vec<([usize; 3], f64)>;
/// Which control points go together: each has the number of the first of them.
struct Ties(Vec<usize>);

impl Ties {
    fn of(&self, mut i: usize) -> usize {
        while self.0[i] != i {
            i = self.0[i];
        }
        i
    }

    fn join(&mut self, i: usize, j: usize) {
        let (i, j) = (self.of(i), self.of(j));
        self.0[i.max(j)] = i.min(j);
    }
}

/// The control points and what is known of them.
struct Shape<'a> {
    net: &'a Net,
    axes: [Axis; 2],
    points: Vec<P3>,
    /// Points nearer than this are in one spot.
    near: f64,
}

impl<'a> Shape<'a> {
    fn new(net: &'a Net) -> Option<Self> {
        let axes = [Axis::of(net, 0)?, Axis::of(net, 1)?];
        let good = net.cvs.len() == 4 * net.count[0] * net.count[1]
            && net.cvs.iter().all(|x| x.is_finite())
            && net.cvs.chunks_exact(4).all(|h| h[3] > 0.0);
        if !good {
            return None;
        }
        let points: Vec<P3> = (net.cvs.chunks_exact(4))
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        let far = points.iter().flatten().fold(0.0_f64, |m, x| m.max(x.abs()));
        Some(Self {
            net,
            axes,
            points,
            near: 1e-9 * far,
        })
    }

    /// The control point `i` along direction `d` in line `j` across it.
    fn index(&self, d: usize, i: usize, j: usize) -> usize {
        match d {
            0 => i * self.net.count[1] + j,
            _ => j * self.net.count[1] + i,
        }
    }

    fn same(&self, a: usize, b: usize) -> bool {
        length(sub(self.points[a], self.points[b])) <= self.near
    }

    /// The values and first derivatives there, each with its control point's number: rows
    /// for the place and for both directions.
    #[allow(clippy::needless_range_loop)] // i and j index u, v and the net alike
    fn rows(&self, at: [f64; 2]) -> [Vec<(usize, f64)>; 3] {
        let span: [usize; 2] = std::array::from_fn(|d| self.axes[d].span(at[d]));
        let [u, v] = [0, 1].map(|d| self.axes[d].jet(span[d], at[d]));
        let mut rows = [0; 3].map(|_| Vec::new());
        for i in 0..u[0].len() {
            for j in 0..v[0].len() {
                let first = [0, 1].map(|d| span[d] - self.axes[d].degree);
                let k = self.index(0, first[0] + i, first[1] + j);
                let w = self.net.cvs[4 * k + 3];
                rows[0].push((k, w * u[0][i] * v[0][j]));
                rows[1].push((k, w * u[1][i] * v[0][j]));
                rows[2].push((k, w * u[0][i] * v[1][j]));
            }
        }
        // The quotient rule, with the weights as they are.
        let sum = [0, 1, 2].map(|r: usize| rows[r].iter().map(|x| x.1).sum::<f64>());
        for k in 0..rows[0].len() {
            let value = rows[0][k].1 / sum[0];
            rows[0][k].1 = value;
            for r in 1..3 {
                rows[r][k].1 = (rows[r][k].1 - value * sum[r]) / sum[0];
            }
        }
        rows
    }

    fn at(&self, row: &[(usize, f64)]) -> P3 {
        std::array::from_fn(|c| row.iter().map(|(k, x)| x * self.points[*k][c]).sum())
    }

    /// The control points that go together, and for each smooth joint the three in a line
    /// with the ratio of the second leg to the first.
    fn kept(&self) -> Result<(Ties, Joints), Refusal> {
        let mut ties = Ties((0..self.points.len()).collect());
        let mut joints = Vec::new();
        for d in 0..2 {
            let (p, n, across) = (
                self.axes[d].degree,
                self.net.count[d],
                self.net.count[1 - d],
            );
            if p == 0 {
                continue;
            }
            let k = &self.net.knots[d];
            let all = |i: usize, i2: usize| {
                (0..across).all(|j| self.same(self.index(d, i, j), self.index(d, i2, j)))
            };
            // An edge that is one point.
            for i in [0, n - 1] {
                let first = self.index(d, i, 0);
                if across > 1 && (1..across).all(|j| self.same(first, self.index(d, i, j))) {
                    (1..across).for_each(|j| ties.join(first, self.index(d, i, j)));
                }
            }
            let clamped = k[0] == k[p - 1] && k[n - 1] == k[n + p - 2];
            let mut smooth: Vec<[usize; 3]> = Vec::new();
            if clamped && all(0, n - 1) {
                (0..across).for_each(|j| ties.join(self.index(d, 0, j), self.index(d, n - 1, j)));
                smooth.push([n - 2, 0, 1]);
            } else if !clamped && n > p && (0..p).all(|i| all(i, n - p + i)) {
                for i in 0..p {
                    (0..across)
                        .for_each(|j| ties.join(self.index(d, i, j), self.index(d, n - p + i, j)));
                }
            } else if !clamped && self.closes(d) {
                return Err(Refusal::Seam);
            }
            smooth.extend(
                (1..n - 1)
                    .filter(|i| k[*i] == k[i + p - 1])
                    .map(|i| [i - 1, i, i + 1]),
            );
            // The pieces of a polyline are for the person to bend.
            for three in smooth.into_iter().filter(|_| p > 1) {
                let lines: Vec<[usize; 3]> = (0..across)
                    .map(|j| three.map(|i| self.index(d, i, j)))
                    .collect();
                let legs: Vec<[P3; 2]> = lines
                    .iter()
                    .map(|l| {
                        let [a, b, c] = l.map(|i| self.points[i]);
                        [sub(b, a), sub(c, b)]
                    })
                    .collect();
                let first: f64 = legs.iter().map(|[a, _]| dot(a, a)).sum();
                let ratio = legs.iter().map(|[a, b]| dot(a, b)).sum::<f64>() / first;
                let off = |[a, b]: &[P3; 2]| {
                    let o = length(std::array::from_fn(|c| b[c] - ratio * a[c]));
                    o <= 1e-6 * length(*b) + self.near
                };
                if ratio > 0.0 && ratio.is_finite() && legs.iter().all(off) {
                    joints.extend(lines.into_iter().map(|l| (l, ratio)));
                }
            }
        }
        Ok((ties, joints))
    }

    /// Whether the two ends of the domain in direction `d` are in the same place.
    fn closes(&self, d: usize) -> bool {
        let ends = |d: usize| {
            let (k, n) = (&self.net.knots[d], self.net.count[d]);
            let p = self.axes[d].degree;
            match p {
                0 => [0.0, 0.0],
                _ => [k[p - 1], k[n - 1]],
            }
        };
        let ([a, b], [c, e]) = (ends(d), ends(1 - d));
        (0..=8).all(|i| {
            let t = c + (e - c) * f64::from(i) / 8.0;
            let [p, q] = [a, b].map(|s| {
                let [row, ..] = self.rows(if d == 0 { [s, t] } else { [t, s] });
                self.at(&row)
            });
            length(sub(p, q)) <= self.near
        })
    }
}

/// The most joints times joints times control points that are worked through.
const MOST: usize = 3_000_000_000;

impl Handlebar {
    /// The bar where the parameters are `at` (a curve has only the first).
    pub fn new(net: &Net, at: [f64; 2]) -> Result<Self, Refusal> {
        let shape = Shape::new(net).ok_or(Refusal::Invalid)?;
        let mut rows = shape.rows(at);
        for d in 0..2 {
            let axis = &shape.axes[d];
            let span = axis.span(at[d]);
            let reach = (axis.knots[span + 1] - axis.knots[span]) / axis.degree.max(1) as f64;
            rows[d + 1].iter_mut().for_each(|x| x.1 *= reach);
        }
        let (ties, joints) = shape.kept()?;
        // The control points that are reached from those at the place, over the joints.
        let mut number = vec![usize::MAX; shape.points.len()];
        let mut moving: Vec<usize> = Vec::new();
        let take = |i: usize, number: &mut Vec<usize>, moving: &mut Vec<usize>| {
            let i = ties.of(i);
            let new = number[i] == usize::MAX;
            if new {
                number[i] = moving.len();
                moving.push(i);
            }
            new
        };
        for (k, _) in &rows[0] {
            take(*k, &mut number, &mut moving);
        }
        let mut used = vec![false; joints.len()];
        let mut more = true;
        while more {
            more = false;
            for (three, used) in joints.iter().map(|j| j.0).zip(&mut used) {
                if !*used && three.iter().any(|i| number[ties.of(*i)] != usize::MAX) {
                    *used = true;
                    for i in three {
                        more |= take(i, &mut number, &mut moving);
                    }
                }
            }
        }
        // How many control points each of them stands for.
        let members: Vec<(usize, usize)> = (0..shape.points.len())
            .map(|i| (i, number[ties.of(i)]))
            .filter(|(_, n)| *n != usize::MAX)
            .collect();
        let mut weight = vec![0.0_f64; moving.len()];
        members.iter().for_each(|(_, n)| weight[*n] += 1.0);
        weight.iter_mut().for_each(|w| *w = w.sqrt());
        let count = used.iter().filter(|u| **u).count();
        if count.saturating_mul(count).saturating_mul(moving.len()) > MOST {
            return Err(Refusal::TooMany);
        }
        let dense = |row: &[(usize, f64)]| {
            let mut out = vec![0.0; moving.len()];
            for (k, x) in row {
                let n = number[ties.of(*k)];
                out[n] += x / weight[n];
            }
            out
        };
        let mut held = Vec::new();
        for (([a, b, c], ratio), _) in joints.iter().zip(&used).filter(|(_, u)| **u) {
            add(
                &dense(&[(*a, *ratio), (*b, -1.0 - ratio), (*c, 1.0)]),
                &mut held,
            );
        }
        // The place always has an answer; a tangent without a length has none.
        let wanted = rows.each_ref().map(|r| dense(r));
        let mut so_far = held.clone();
        let arms = rows.each_ref().map(|r| shape.at(r));
        let free: Vec<usize> = (0..3)
            .filter(|r| (*r == 0 || length(arms[*r]) > shape.near) && add(&wanted[*r], &mut so_far))
            .collect();
        if free.first() != Some(&0) {
            return Err(Refusal::Invalid);
        }
        let mut shares = vec![[0.0; 3]; moving.len()];
        for r in &free {
            let mut others = held.clone();
            for o in free.iter().filter(|o| *o != r) {
                add(&wanted[*o], &mut others);
            }
            let own = rest(&wanted[*r], &others);
            let size = dot(&own, &own);
            for (s, (x, w)) in shares.iter_mut().zip(own.iter().zip(&weight)) {
                s[*r] = x / size / w;
            }
        }
        Ok(Self {
            place: arms[0],
            arms: [1, 2].map(|r| free.contains(&r).then_some(arms[r])),
            shares: members.into_iter().map(|(i, n)| (i, shares[n])).collect(),
        })
    }

    /// The handles there are, and where.
    pub fn handles(&self) -> Vec<(Handle, P3)> {
        let mut out = vec![(Handle::Place, self.place)];
        for along in 0..2 {
            for back in [false, true] {
                let h = Handle::End { along, back };
                out.extend(self.position(h).map(|p| (h, p)));
            }
        }
        out
    }

    pub fn position(&self, handle: Handle) -> Option<P3> {
        match handle {
            Handle::Place => Some(self.place),
            Handle::End { along, back } => {
                let side = if back { -1.0 } else { 1.0 };
                self.arms[along].map(|a| std::array::from_fn(|c| self.place[c] + side * a[c]))
            }
        }
    }

    /// The bar as it is once `handle` is `to` there.
    pub fn put(&self, handle: Handle, to: P3) -> Self {
        let mut bar = self.clone();
        match handle {
            Handle::Place => bar.place = to,
            Handle::End { along, back } => {
                let arm = sub(to, self.place);
                bar.arms[along] = Some(if back { arm.map(|x| -x) } else { arm });
            }
        }
        bar
    }

    /// The control points of `net`, which the bar was made for, when `handle` goes `to`
    /// there. The place keeps the tangents as they are, an end keeps the place and the other
    /// tangent.
    pub fn moved(&self, net: &Net, handle: Handle, to: P3) -> Result<Vec<f64>, Refusal> {
        let from = self.position(handle).ok_or(Refusal::NoTangent)?;
        let mut by = sub(to, from);
        if !by.iter().all(|x| x.is_finite()) {
            return Err(Refusal::Invalid);
        }
        let which = match handle {
            Handle::Place => 0,
            Handle::End { along, back } => {
                let size = self.place.iter().fold(0.0_f64, |m, x| m.max(x.abs()));
                if length(sub(to, self.place)) <= 1e-9 * size.max(length(sub(from, self.place))) {
                    return Err(Refusal::NoTangent);
                }
                if back {
                    by = by.map(|x| -x);
                }
                along + 1
            }
        };
        let mut cvs = net.cvs.clone();
        for (i, share) in &self.shares {
            let h = &mut cvs[4 * i..4 * i + 4];
            let k = share[which] * h[3];
            (0..3).for_each(|c| h[c] += k * by[c]);
        }
        Ok(cvs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORWARD: Handle = Handle::End {
        along: 0,
        back: false,
    };
    const BACK: Handle = Handle::End {
        along: 0,
        back: true,
    };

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

    fn with(net: &Net, cvs: Vec<f64>) -> Net {
        Net { cvs, ..net.clone() }
    }

    fn points(net: &Net) -> Vec<P3> {
        net.cvs
            .chunks(4)
            .map(|h| [0, 1, 2].map(|c| h[c] / h[3]))
            .collect()
    }

    fn near(a: P3, b: P3) {
        assert!(length(sub(a, b)) < 1e-9, "{a:?} {b:?}");
    }

    /// Four quarter arcs of radius 2, the start at (2, 0, 0).
    fn circle() -> Net {
        let w = 0.5_f64.sqrt();
        let at = [[2., 0.], [2., 2.], [0., 2.], [-2., 2.], [-2., 0.]];
        let rest = [[-2., -2.], [0., -2.], [2., -2.], [2., 0.]];
        let p: Vec<[f64; 4]> = at
            .iter()
            .chain(&rest)
            .enumerate()
            .map(|(i, [x, y])| [*x, *y, 0., if i % 2 == 1 { w } else { 1. }])
            .collect();
        curve(3, &[0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], &p)
    }

    /// The angle's sine between the legs at every joint of the circle and at its seam.
    fn kinks(net: &Net) -> f64 {
        let p = points(net);
        let n = p.len() - 1;
        (0..n)
            .step_by(2)
            .map(|i| {
                let (a, b) = (sub(p[i], p[(i + n - 1) % n]), sub(p[i + 1], p[i]));
                assert!(dot(&a, &b) > 0.0);
                let c = [
                    a[1] * b[2] - a[2] * b[1],
                    a[2] * b[0] - a[0] * b[2],
                    a[0] * b[1] - a[1] * b[0],
                ];
                length(c) / length(a) / length(b)
            })
            .fold(0.0, f64::max)
    }

    /// At the start of a Bezier curve the bar is the first leg of the control polygon.
    #[test]
    fn a_bezier_start_has_its_first_leg_as_the_bar() {
        let p = [
            [0., 0., 0., 1.],
            [1., 2., 0., 1.],
            [4., 2., 1., 1.],
            [5., 0., 0., 1.],
        ];
        let net = curve(4, &[0., 0., 0., 2., 2., 2.], &p);
        let bar = Handlebar::new(&net, [0., 0.]).unwrap();
        let h = bar.handles();
        assert_eq!(h.len(), 3);
        near(bar.position(Handle::Place).unwrap(), [0., 0., 0.]);
        near(bar.position(FORWARD).unwrap(), [1., 2., 0.]);
        near(bar.position(BACK).unwrap(), [-1., -2., 0.]);
        // The place takes its tangent along: two control points go, the others stay.
        let after = points(&with(
            &net,
            bar.moved(&net, Handle::Place, [0., 0., 3.]).unwrap(),
        ));
        near(after[0], [0., 0., 3.]);
        near(after[1], [1., 2., 3.]);
        near(after[2], [4., 2., 1.]);
        // An end moves the second only, and the other end is its mirror image.
        for (handle, to) in [(FORWARD, [3., 1., 1.]), (BACK, [-3., -1., -1.])] {
            let after = with(&net, bar.moved(&net, handle, to).unwrap());
            near(points(&after)[1], [3., 1., 1.]);
            assert_eq!(after.cvs[..4], net.cvs[..4]);
            assert_eq!(after.cvs[8..], net.cvs[8..]);
        }
    }

    fn wavy() -> Net {
        let p = [
            [0., 0., 0., 1.],
            [1., 2., 1., 2.],
            [3., -1., 0., 0.5],
            [4., 2., 2., 1.],
            [6., 1., 0., 3.],
            [8., 3., 1., 1.],
            [9., 0., 0., 1.],
        ];
        curve(4, &[0., 0., 0., 1., 2.5, 3., 4., 4., 4.], &p)
    }

    /// Inside a rational curve: what was asked comes out, what was not stays, and the
    /// control points out of reach keep their very numbers.
    #[test]
    fn a_rational_curve_goes_where_it_is_asked() {
        let net = wavy();
        let at = [1.7, 0.];
        let bar = Handlebar::new(&net, at).unwrap();
        // The derivative, measured another way.
        let p = |t: f64| crate::mapped_fit::point(&net, [t, 0.]).unwrap();
        let (a, b) = (p(1.7 - 1e-5), p(1.7 + 1e-5));
        let want = sub(b, a).map(|x| x / 2e-5 * 1.5 / 3.);
        let arm = sub(bar.position(FORWARD).unwrap(), p(1.7));
        assert!(length(sub(arm, want)) < 1e-8, "{arm:?} {want:?}");
        for (handle, to) in [
            (Handle::Place, [3., 5., 1.]),
            (FORWARD, [7., 1., 2.]),
            (BACK, [1., 1., 2.]),
        ] {
            let made = with(&net, bar.moved(&net, handle, to).unwrap());
            let now = Handlebar::new(&made, at).unwrap();
            near(now.position(handle).unwrap(), to);
            let told = bar.put(handle, to);
            for (a, b) in now.handles().iter().zip(told.handles()) {
                assert_eq!(a.0, b.0);
                near(a.1, b.1);
            }
            match handle {
                Handle::Place => near(sub(now.position(FORWARD).unwrap(), now.place), arm),
                _ => near(now.place, bar.place),
            }
            near(crate::mapped_fit::point(&made, at).unwrap(), now.place);
            assert_eq!(made.cvs[..4], net.cvs[..4]);
            assert_eq!(made.cvs[20..], net.cvs[20..]);
            let w = |n: &Net| n.cvs.chunks(4).map(|h| h[3]).collect::<Vec<_>>();
            assert_eq!(w(&made), w(&net));
        }
    }

    /// Moves of four points that the rows of the place and the tangent do not see, one for
    /// each pair left free.
    fn unseen(net: &Net, at: [f64; 2]) -> Vec<[f64; 4]> {
        let rows = Shape::new(net).unwrap().rows(at);
        let [r0, r1, _] = rows
            .each_ref()
            .map(|r| r.iter().map(|x| x.1).collect::<Vec<_>>());
        let pairs = [(0, 1), (1, 2), (2, 3), (3, 0)].into_iter();
        pairs
            .map(|(i, j)| {
                let (k, l) = ((i + 2) % 4, (j + 2) % 4);
                let det = r0[k] * r1[l] - r0[l] * r1[k];
                let (a, b) = (r0[i] + 2. * r0[j], r1[i] + 2. * r1[j]);
                let mut v = [0.0; 4];
                (v[i], v[j]) = (1., 2.);
                v[k] = (r0[l] * b - a * r1[l]) / det;
                v[l] = (r1[k] * a - b * r0[k]) / det;
                assert!(dot(&v, &r0).abs() + dot(&v, &r1).abs() < 1e-12);
                v
            })
            .collect()
    }

    /// Of all moves that do it this is the least: it is at right angles to every move of the
    /// control points that changes neither the place nor the tangent.
    #[test]
    fn the_move_is_the_least() {
        let net = wavy();
        let at = [1.7, 0.];
        let bar = Handlebar::new(&net, at).unwrap();
        assert_eq!(bar.shares.len(), 4);
        for v in unseen(&net, at) {
            for which in 0..2 {
                let s: f64 = bar.shares.iter().zip(&v).map(|(s, v)| s.1[which] * v).sum();
                assert!(s.abs() < 1e-12, "{s}");
            }
        }
    }

    /// The same on a closed curve, where three of the four points at its start are two
    /// control points each: every control point counts.
    #[test]
    fn the_move_is_the_least_where_points_go_together() {
        let net = periodic();
        let at = [0.5, 0.];
        let bar = Handlebar::new(&net, at).unwrap();
        let moving: Vec<usize> = bar.shares.iter().map(|s| s.0).collect();
        assert_eq!(moving, [0, 1, 2, 3, 5, 6, 7]);
        for v in unseen(&net, at) {
            for which in 0..2 {
                let s: f64 = bar.shares.iter().map(|(i, s)| s[which] * v[i % 5]).sum();
                assert!(s.abs() < 1e-12, "{s}");
            }
        }
    }

    /// Where the second piece starts three times as fast as the first one ends, it still does.
    #[test]
    fn a_smooth_joint_keeps_its_ratio() {
        let p = [[0., 0.], [1., 1.], [2., 1.], [5., 1.], [6., 0.]].map(|[x, y]| [x, y, 0., 1.]);
        let net = curve(3, &[0., 0., 1., 1., 2., 2.], &p);
        let bar = Handlebar::new(&net, [0.5, 0.]).unwrap();
        for (handle, to) in [(Handle::Place, [1., 4., 2.]), (FORWARD, [2., 3., 1.])] {
            let after = points(&with(&net, bar.moved(&net, handle, to).unwrap()));
            let legs = [sub(after[2], after[1]), sub(after[3], after[2])];
            assert!(legs[0][1].abs() > 1e-3, "it turned");
            near(legs[1], legs[0].map(|x| 3. * x));
        }
    }

    /// Anywhere on a circle, its seam and its other joints included: closed and without a
    /// kink after every edit, and the next.
    #[test]
    fn a_circle_stays_closed_and_smooth() {
        for t in [0., 0.4, 1., 2.5, 3.9, 4.] {
            let mut net = circle();
            assert!(kinks(&net) < 1e-15);
            for (handle, by) in [
                (Handle::Place, [1., 0.5, 2.]),
                (FORWARD, [0.3, -0.4, 0.7]),
                (BACK, [0.1, 0.2, 0.]),
            ] {
                let bar = Handlebar::new(&net, [t, 0.]).unwrap();
                let from = bar.position(handle).unwrap();
                let to = std::array::from_fn(|c| from[c] + by[c]);
                net = with(&net, bar.moved(&net, handle, to).unwrap());
                near(
                    Handlebar::new(&net, [t, 0.])
                        .unwrap()
                        .position(handle)
                        .unwrap(),
                    to,
                );
                let p = points(&net);
                near(p[0], p[8]);
                assert!(kinks(&net) < 1e-9, "{t} {handle:?} {}", kinks(&net));
            }
        }
    }

    /// A corner is no smooth joint: what is beyond it stays.
    #[test]
    fn a_corner_holds_nothing() {
        let p = [[0., 0.], [1., 1.], [2., 0.], [3., 1.], [4., 0.]].map(|[x, y]| [x, y, 0., 1.]);
        let net = curve(3, &[0., 0., 1., 1., 2., 2.], &p);
        let bar = Handlebar::new(&net, [0.5, 0.]).unwrap();
        let made = bar.moved(&net, Handle::Place, [1., 4., 0.]).unwrap();
        assert_eq!(made[12..], net.cvs[12..]);
        // A bend that goes on forwards is a corner too.
        let p = [[0., 0.], [1., 0.], [2., 0.], [3., 1.], [4., 0.]].map(|[x, y]| [x, y, 0., 1.]);
        let net = curve(3, &[0., 0., 1., 1., 2., 2.], &p);
        let bar = Handlebar::new(&net, [0.3, 0.]).unwrap();
        let made = bar.moved(&net, Handle::Place, [1., 4., 0.]).unwrap();
        assert_eq!(made[12..], net.cvs[12..]);
        // A cusp is none either.
        let p = [[0., 0.], [1., 1.], [2., 0.], [1., 1.], [4., 0.]].map(|[x, y]| [x, y, 0., 1.]);
        let net = curve(3, &[0., 0., 1., 1., 2., 2.], &p);
        let bar = Handlebar::new(&net, [0.5, 0.]).unwrap();
        let made = bar.moved(&net, Handle::Place, [1., 4., 0.]).unwrap();
        assert_eq!(made[12..], net.cvs[12..]);
    }

    /// The pieces of a polyline bend, also when three points are in a line.
    #[test]
    fn a_polyline_bends_at_its_points() {
        let p = [0., 1., 2., 3.].map(|x| [x, 0., 0., 1.]);
        let net = curve(2, &[0., 1., 2., 3.], &p);
        let bar = Handlebar::new(&net, [1.5, 0.]).unwrap();
        let after = points(&with(
            &net,
            bar.moved(&net, Handle::Place, [1.5, 2., 0.]).unwrap(),
        ));
        for (p, q) in after.iter().zip([[0., 0.], [1., 2.], [2., 2.], [3., 0.]]) {
            near(*p, [q[0], q[1], 0.]);
        }
    }

    /// Eight control points of which the last three are the first three again.
    fn periodic() -> Net {
        let q = [[2., 0.], [1., 2.], [-1., 2.], [-2., 0.], [0., -2.]];
        let p: Vec<[f64; 4]> = (0..8).map(|i| [q[i % 5][0], q[i % 5][1], 0., 1.]).collect();
        let k: Vec<f64> = (-2..8).map(f64::from).collect();
        curve(4, &k, &p)
    }

    /// A closed curve without a clamped end stays closed and smooth, and one that closes
    /// without its control points repeating is refused.
    #[test]
    fn a_periodic_curve_stays_closed() {
        let net = periodic();
        for t in [0., 0.5, 2.2, 5.] {
            let bar = Handlebar::new(&net, [t, 0.]).unwrap();
            let to = [1., 1., 3.];
            let made = with(&net, bar.moved(&net, Handle::Place, to).unwrap());
            near(crate::mapped_fit::point(&made, [t, 0.]).unwrap(), to);
            let p = points(&made);
            (0..3).for_each(|i| near(p[i], p[i + 5]));
        }
        // Degree 2, both ends of the domain at the origin.
        let p = [[-1., 0.], [1., 0.], [0., 3.], [-1., 1.], [1., -1.]].map(|[x, y]| [x, y, 0., 1.]);
        let k: Vec<f64> = (-1..5).map(f64::from).collect();
        let net = curve(3, &k, &p);
        let ends = [0., 3.].map(|t| crate::mapped_fit::point(&net, [t, 0.]).unwrap());
        near(ends[0], ends[1]);
        assert_eq!(Handlebar::new(&net, [1.5, 0.]).unwrap_err(), Refusal::Seam);
    }

    /// Half circles turned into a sphere of radius 2 around z.
    fn sphere() -> Net {
        let round = circle();
        let w = 0.5_f64.sqrt();
        let arc = [
            [0., -2., 1.],
            [2., -2., w],
            [2., 0., 1.],
            [2., 2., w],
            [0., 2., 1.],
        ];
        let mut cvs = Vec::new();
        for h in round.cvs.chunks(4) {
            for [r, z, v] in arc {
                let w = h[3] * v;
                cvs.extend([h[0] / h[3] / 2. * r * w, h[1] / h[3] / 2. * r * w, z * w, w]);
            }
        }
        Net {
            order: [3, 3],
            count: [9, 5],
            knots: [round.knots[0].clone(), vec![0., 0., 1., 1., 2., 2.]],
            cvs,
        }
    }

    /// A sphere keeps its seam and its poles, and its joints both ways.
    #[test]
    fn a_sphere_stays_whole() {
        let net = sphere();
        for at in [[0.5, 1.3], [0., 1.], [2., 0.4]] {
            let bar = Handlebar::new(&net, at).unwrap();
            assert_eq!(bar.handles().len(), 5);
            let second = Handle::End {
                along: 1,
                back: false,
            };
            for handle in [Handle::Place, FORWARD, second] {
                let from = bar.position(handle).unwrap();
                let to = [from[0] + 0.5, from[1] - 0.3, from[2] + 1.];
                let made = with(&net, bar.moved(&net, handle, to).unwrap());
                let now = Handlebar::new(&made, at).unwrap();
                near(now.position(handle).unwrap(), to);
                if handle != Handle::Place {
                    near(now.place, bar.place);
                    let other = if handle == second { FORWARD } else { second };
                    near(now.position(other).unwrap(), bar.position(other).unwrap());
                }
                let p = points(&made);
                for i in 0..9 {
                    near(p[5 * i], p[0]);
                    near(p[5 * i + 4], p[4]);
                }
                (0..5).for_each(|j| near(p[j], p[40 + j]));
                for j in 0..5 {
                    let row: Vec<[f64; 4]> = (0..9)
                        .map(|i| {
                            let [x, y, z] = p[5 * i + j];
                            [x, y, z, 1.]
                        })
                        .collect();
                    if (1..4).contains(&j) {
                        assert!(kinks(&curve(3, &net.knots[0], &row)) < 1e-9);
                    }
                }
                for i in 0..9 {
                    let [a, b, c] = [1, 2, 3].map(|j| p[5 * i + j]);
                    near(sub(b, a), sub(c, b));
                }
            }
        }
        // At a pole there is no tangent around.
        let bar = Handlebar::new(&net, [0.5, 0.]).unwrap();
        assert_eq!(bar.position(FORWARD), None);
        assert_eq!(bar.moved(&net, FORWARD, [1.; 3]), Err(Refusal::NoTangent));
        assert_eq!(bar.handles().len(), 3);
    }

    #[test]
    fn what_cannot_be_is_refused() {
        let net = wavy();
        let bar = Handlebar::new(&net, [1.7, 0.]).unwrap();
        let place = bar.position(Handle::Place).unwrap();
        assert_eq!(bar.moved(&net, FORWARD, place), Err(Refusal::NoTangent));
        assert_eq!(bar.moved(&net, BACK, place), Err(Refusal::NoTangent));
        assert_eq!(bar.moved(&net, Handle::Place, place).unwrap(), net.cvs);
        let bad = bar.moved(&net, Handle::Place, [f64::NAN, 0., 0.]);
        assert_eq!(bad, Err(Refusal::Invalid));
        let mut wrong = net.clone();
        wrong.cvs[7] = 0.;
        assert_eq!(
            Handlebar::new(&wrong, [1.7, 0.]).unwrap_err(),
            Refusal::Invalid
        );
        wrong.cvs.truncate(8);
        assert!(Handlebar::new(&wrong, [1.7, 0.]).is_err());
    }
}
