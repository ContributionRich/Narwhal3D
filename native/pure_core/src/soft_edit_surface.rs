//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `SoftEditSrf` (#1867): a place on a surface is moved, and the move fades out along the
//! surface.
//!
//! Only control points move: degree, knots and weights stay, so the result is an exact edit,
//! not a refit. Control point `i` goes by `d * f(x_i) / S`: `d` the move, `f` the smooth step
//! `1 - 3x^2 + 2x^3`, `x_i` how far along the surface its own place (the averages of its
//! knots) is from the picked one, as a part of the falloff distance, and `S = sum R_i f_i` with `R_i` the
//! surface's rational basis at the picked place, which so lands exactly where it is wanted.
//!
//! How far along the surface is the length of the curve on it that is straight in the
//! parameters: the shortest way on a plane or a cylinder, never shorter than that elsewhere.
//! On a closed surface the ways over the seam count too, and so do the ways over a pole.
//! The number only weighs the move, no geometry is made from it.
//!
//! U and V have their own falloff distances `U` and `V`. A piece of the way that goes `a`
//! along U and `b` along V is measured by the distance `1 / sqrt(((a/U)^2 + (b/V)^2) /
//! (a^2 + b^2))`, which lies between the two: where U and V are square to each other, the
//! move ends on an ellipse. Equal distances are one distance, whatever the surface.

use crate::nurbs_record::SurfaceRecord;
use crate::surface_offset::{domain, point_at, surface_is_valid};

type P3 = [f64; 3];

/// Chords per curve on the surface.
const CHORDS: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The numbers do not make a surface.
    Invalid,
    /// No control point that matters at the place is within the distance.
    Far,
    /// Only control points that hold the edges are.
    Held,
}

/// Which part of the move every control point takes.
#[derive(Clone, Debug, PartialEq)]
pub struct SoftEdit {
    parts: Vec<f64>,
}

fn dist(a: P3, b: P3) -> f64 {
    let d: P3 = std::array::from_fn(|c| a[c] - b[c]);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// The part of the move at `x`: 0 at the place, 1 at the distance.
fn fade(x: f64) -> f64 {
    if x >= 1.0 {
        return 0.0;
    }
    1.0 - x * x * (3.0 - 2.0 * x)
}

/// A surface with what it does at its sides.
struct Shape<'a> {
    s: &'a SurfaceRecord,
    /// Domains.
    ends: [[f64; 2]; 2],
    /// The averages of the knots of each row, inside the domain.
    sites: [Vec<f64>; 2],
    /// How many rows shape the side at the start and the end.
    rows: [[usize; 2]; 2],
    closed: [bool; 2],
    /// The sides that are one point.
    pole: [[bool; 2]; 2],
}

impl<'a> Shape<'a> {
    fn new(s: &'a SurfaceRecord) -> Option<Self> {
        let good = s.rational
            && surface_is_valid(s)
            && s.cvs.iter().all(|x| x.is_finite())
            && s.cvs.chunks_exact(4).all(|h| h[3] > 0.0);
        if !good {
            return None;
        }
        let ends = [0, 1].map(|d| {
            let (a, b) = domain(s, d);
            [a, b]
        });
        let mut shape = Self {
            s,
            ends,
            sites: [Vec::new(), Vec::new()],
            rows: [[0; 2]; 2],
            closed: [false; 2],
            pole: [[false; 2]; 2],
        };
        for (d, [a, b]) in ends.into_iter().enumerate() {
            let (deg, n, k) = (s.order[d] - 1, s.count[d], &s.knots[d]);
            shape.sites[d] = (0..n)
                .map(|i| k[i..i + deg].iter().sum::<f64>() / deg as f64)
                .collect();
            let same = |k: &[f64], x: f64| k.iter().filter(|t| **t == x).count();
            shape.rows[d] = [deg + 1 - same(&k[..deg], a), deg + 1 - same(&k[n - 1..], b)];
        }
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for h in s.cvs.chunks_exact(4) {
            for c in 0..3 {
                (lo[c], hi[c]) = (lo[c].min(h[c] / h[3]), hi[c].max(h[c] / h[3]));
            }
        }
        let small = 1e-9 * dist(lo, hi);
        for d in 0..2 {
            let sides: Vec<[P3; 2]> = shape.sites[1 - d]
                .iter()
                .map(|t| {
                    let t = t.clamp(ends[1 - d][0], ends[1 - d][1]);
                    let at = |x| if d == 0 { [x, t] } else { [t, x] };
                    Some([shape.on(at(ends[d][0]))?, shape.on(at(ends[d][1]))?])
                })
                .collect::<Option<_>>()?;
            shape.closed[d] = sides.iter().all(|[p, q]| dist(*p, *q) <= small);
            for e in 0..2 {
                shape.pole[d][e] = sides.iter().all(|p| dist(p[e], sides[0][e]) <= small);
            }
        }
        for (d, [a, b]) in ends.into_iter().enumerate() {
            let closed = shape.closed[d];
            for t in &mut shape.sites[d] {
                *t = if closed && !(a..=b).contains(t) {
                    a + (*t - a).rem_euclid(b - a)
                } else {
                    t.clamp(a, b)
                };
            }
        }
        Some(shape)
    }

    /// The point there; a parameter beyond a closed side comes in again at the other.
    fn on(&self, at: [f64; 2]) -> Option<P3> {
        let [u, v] = [0, 1].map(|d| {
            let [a, b] = self.ends[d];
            if self.closed[d] && !(a..=b).contains(&at[d]) {
                a + (at[d] - a).rem_euclid(b - a)
            } else {
                at[d].clamp(a, b)
            }
        });
        point_at(self.s, u, v).ok()
    }

    /// The length of the curve on the surface that is straight in the parameters, as a part
    /// of the falloff distances.
    fn way(&self, from: [f64; 2], to: [f64; 2], by: [f64; 2]) -> Option<f64> {
        if from == to {
            return Some(0.0);
        }
        let place = |i: u32| {
            let t = f64::from(i) / f64::from(CHORDS);
            [0, 1].map(|d| from[d] + t * (to[d] - from[d]))
        };
        let points: Vec<P3> = (0..=CHORDS)
            .map(|i| self.on(place(i)))
            .collect::<Option<_>>()?;
        // The distance that measures the chord over the parameters `p` to `q`.
        let measure = |p: [f64; 2], q: [f64; 2]| {
            if by[0] == by[1] || p[1] == q[1] {
                return Some(by[0]);
            }
            if p[0] == q[0] {
                return Some(by[1]);
            }
            let middle = [0, 1].map(|d| 0.5 * (p[d] + q[d]));
            let a = dist(self.on([p[0], middle[1]])?, self.on([q[0], middle[1]])?);
            let b = dist(self.on([middle[0], p[1]])?, self.on([middle[0], q[1]])?);
            let (x, y) = (a / by[0], b / by[1]);
            let part = ((x * x + y * y) / (a * a + b * b)).sqrt();
            // Where the surface stands still the chord is nothing too.
            Some(if part > 0.0 { 1.0 / part } else { by[0] })
        };
        let sum = |step: u32| {
            (0..CHORDS / step)
                .map(|k| {
                    let (i, j) = (k * step, (k + 1) * step);
                    let chord = dist(points[i as usize], points[j as usize]);
                    Some(chord / measure(place(i), place(j))?)
                })
                .sum::<Option<f64>>()
        };
        // Chords are too short by the square of their length, but for the next power.
        Some((4.0 * sum(1)? - sum(2)?) / 3.0)
    }

    /// How far along the surface it is from one place to the other, as a part of the falloff
    /// distances.
    fn far(&self, from: [f64; 2], to: [f64; 2], by: [f64; 2]) -> Option<f64> {
        let turns = |d: usize| {
            let period = self.ends[d][1] - self.ends[d][0];
            let over: &[f64] = if self.closed[d] {
                &[0., -1., 1.]
            } else {
                &[0.]
            };
            over.iter().map(move |k| to[d] + k * period)
        };
        let mut least = f64::INFINITY;
        for u in turns(0) {
            for v in turns(1) {
                least = least.min(self.way(from, [u, v], by)?);
            }
        }
        for d in 0..2 {
            for e in (0..2).filter(|e| self.pole[d][*e]) {
                let (mut there, mut on) = (from, to);
                (there[d], on[d]) = (self.ends[d][e], self.ends[d][e]);
                least = least.min(self.way(from, there, by)? + self.way(on, to, by)?);
            }
        }
        Some(least)
    }

    /// What every control point takes of the move, before the place is made to arrive.
    fn parts(&self, at: [f64; 2], by: [f64; 2], hold: bool) -> Option<Vec<f64>> {
        let [m, n] = self.s.count;
        let from = self.on(at)?;
        let reach = by[0].max(by[1]);
        let mut far = vec![f64::INFINITY; m * n];
        for i in 0..m {
            for j in 0..n {
                let to = [self.sites[0][i], self.sites[1][j]];
                // No way is shorter than the straight one through space.
                if dist(from, self.on(to)?) < reach {
                    far[i * n + j] = self.far(at, to, by)?;
                }
            }
        }
        let index = |d: usize, k: usize, l: usize| if d == 0 { k * n + l } else { l * n + k };
        for d in 0..2 {
            let (rows, across) = (self.s.count[d], self.s.count[1 - d]);
            // What is one point stays one, whichever way was the shorter to each.
            for e in (0..2).filter(|e| self.pole[d][*e]) {
                let row = |l| index(d, if e == 0 { 0 } else { rows - 1 }, l);
                let least = (0..across)
                    .map(|l| far[row(l)])
                    .fold(f64::INFINITY, f64::min);
                (0..across).for_each(|l| far[row(l)] = least);
            }
        }
        for d in (0..2).filter(|d| hold && !self.closed[*d]) {
            let (rows, across) = (self.s.count[d], self.s.count[1 - d]);
            for e in (0..2).filter(|e| !self.pole[d][*e]) {
                for k in 0..self.rows[d][e].min(rows) {
                    let k = if e == 0 { k } else { rows - 1 - k };
                    (0..across).for_each(|l| far[index(d, k, l)] = f64::INFINITY);
                }
            }
        }
        Some(far.iter().map(|x| fade(*x)).collect())
    }

    /// How far the place goes when every control point goes by its part of 1.
    fn sum(&self, at: [f64; 2], parts: &[f64]) -> Option<f64> {
        let mut s = self.s.clone();
        for (h, f) in s.cvs.chunks_exact_mut(4).zip(parts) {
            (h[0], h[1], h[2]) = (f * h[3], 0.0, 0.0);
        }
        point_at(&s, at[0], at[1]).ok().map(|p| p[0])
    }
}

impl SoftEdit {
    /// For the place at the parameters `at` of a surface with homogeneous control points.
    /// `by`: the falloff distances along U and V.
    /// `hold` keeps the edges where they are; a seam or a pole is no edge.
    pub fn new(s: &SurfaceRecord, at: [f64; 2], by: [f64; 2], hold: bool) -> Result<Self, Refusal> {
        /// A place that takes less of the move than this would throw its control points far.
        const LEAST: f64 = 1e-6;
        let shape = Shape::new(s).ok_or(Refusal::Invalid)?;
        let good = by.iter().all(|d| d.is_finite() && *d > 0.0);
        if !(good && at.iter().all(|x| x.is_finite())) {
            return Err(Refusal::Invalid);
        }
        let made = |hold| {
            let parts = shape.parts(at, by, hold).ok_or(Refusal::Invalid)?;
            let sum = shape.sum(at, &parts).ok_or(Refusal::Invalid)?;
            Ok((parts, sum))
        };
        let (mut parts, sum) = made(hold)?;
        if sum < LEAST {
            let held = hold && made(false)?.1 >= LEAST;
            return Err(if held { Refusal::Held } else { Refusal::Far });
        }
        parts.iter_mut().for_each(|f| *f /= sum);
        Ok(Self { parts })
    }

    /// The control points with the place moved by `by`.
    pub fn moved(&self, cvs: &[f64], by: P3) -> Vec<f64> {
        let mut out = cvs.to_vec();
        for (h, f) in out.chunks_exact_mut(4).zip(&self.parts) {
            if *f > 0.0 {
                (0..3).for_each(|c| h[c] += f * by[c] * h[3]);
            }
        }
        out
    }
}

/// The length along the longer middle line of the surface.
pub fn length(s: &SurfaceRecord) -> Option<f64> {
    let shape = Shape::new(s)?;
    let middle = shape.ends.map(|[a, b]| 0.5 * (a + b));
    let along = |d: usize| {
        let (mut from, mut to) = (middle, middle);
        (from[d], to[d]) = (shape.ends[d][0], shape.ends[d][1]);
        // In halves, so that the ends of a closed one are not one place.
        Some(shape.way(from, middle, [1.0; 2])? + shape.way(middle, to, [1.0; 2])?)
    };
    Some(along(0)?.max(along(1)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_1_SQRT_2, PI};

    fn clamped(order: usize, count: usize, to: f64) -> Vec<f64> {
        let (deg, spans) = (order - 1, count + 1 - order);
        let mut k = vec![0.0; deg];
        k.extend((1..spans).map(|i| to * i as f64 / spans as f64));
        k.extend(vec![to; deg]);
        k
    }

    /// A flat bicubic square, 10 by 10, with `n` by `n` control points at their sites.
    fn flat(n: usize) -> SurfaceRecord {
        let k = clamped(4, n, 10.0);
        let site = |i: usize| k[i..i + 3].iter().sum::<f64>() / 3.0;
        SurfaceRecord {
            rational: true,
            order: [4, 4],
            count: [n, n],
            cvs: (0..n * n)
                .flat_map(|i| [site(i / n), site(i % n), 0.0, 1.0])
                .collect(),
            knots: [k.clone(), k],
        }
    }

    const ROUND: [f64; 10] = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];

    /// The exact circle's control points: x, y, weight.
    fn circle() -> Vec<[f64; 3]> {
        let ring = [
            [1, 0],
            [1, 1],
            [0, 1],
            [-1, 1],
            [-1, 0],
            [-1, -1],
            [0, -1],
            [1, -1],
            [1, 0],
        ];
        let w = |i: usize| if i % 2 == 1 { FRAC_1_SQRT_2 } else { 1.0 };
        ring.iter()
            .enumerate()
            .map(|(i, p)| [f64::from(p[0]) * w(i), f64::from(p[1]) * w(i), w(i)])
            .collect()
    }

    /// A cylinder of radius 1 about z, `rows` control points up to z = 4.
    fn pipe(rows: usize) -> SurfaceRecord {
        let knots = clamped(2, rows, 4.0);
        let up = |j: usize| 4.0 * j as f64 / (rows - 1) as f64;
        SurfaceRecord {
            rational: true,
            order: [3, 2],
            count: [9, rows],
            cvs: circle()
                .iter()
                .flat_map(|[x, y, w]| (0..rows).flat_map(move |j| [*x, *y, up(j) * w, *w]))
                .collect(),
            knots: [ROUND.to_vec(), knots],
        }
    }

    /// The unit sphere about the origin, its poles on z.
    fn ball() -> SurfaceRecord {
        let half = &circle()[..5];
        let cvs = circle()
            .iter()
            .flat_map(|[x, y, w]| {
                half.iter()
                    .map(move |[z, r, h]| [x * r, y * r, -z * w, w * h])
                    .collect::<Vec<_>>()
            })
            .flatten()
            .collect();
        SurfaceRecord {
            rational: true,
            order: [3, 3],
            count: [9, 5],
            knots: [ROUND.to_vec(), ROUND[..6].to_vec()],
            cvs,
        }
    }

    fn with(s: &SurfaceRecord, cvs: Vec<f64>) -> SurfaceRecord {
        SurfaceRecord { cvs, ..s.clone() }
    }

    #[test]
    fn fades() {
        assert_eq!([fade(0.0), fade(0.5), fade(1.0)], [1.0, 0.5, 0.0]);
        assert_eq!([fade(1.5), fade(f64::INFINITY)], [0.0, 0.0]);
        assert_eq!(fade(0.25), 0.84375);
    }

    /// The middle is the highest place and lands exactly; the edges are held.
    #[test]
    fn a_flat_square() {
        let s = flat(8);
        let edit = SoftEdit::new(&s, [5.0, 5.0], [4.0; 2], true).unwrap();
        let t = with(&s, edit.moved(&s.cvs, [0.0, 0.0, 2.0]));
        let z = |u: f64, v: f64| point_at(&t, u, v).unwrap()[2];
        assert!((z(5.0, 5.0) - 2.0).abs() < 1e-14);
        for i in 0..=40 {
            let x = f64::from(i) / 4.0;
            for p in [[x, 0.0], [x, 10.0], [0.0, x], [10.0, x]] {
                assert_eq!(z(p[0], p[1]), 0.0, "{p:?}");
            }
            for j in 0..=40 {
                assert!(z(x, f64::from(j) / 4.0) <= 2.0 + 1e-14);
            }
        }
        // By their distance: a control point beyond it keeps its very numbers.
        let sites: Vec<[f64; 2]> = s.cvs.chunks(4).map(|h| [h[0], h[1]]).collect();
        let most = edit.parts.iter().fold(0.0f64, |a, b| a.max(*b));
        let near = fade(dist([4.0, 4.0, 0.0], [5.0, 5.0, 0.0]) / 4.0);
        for (p, f) in sites.iter().zip(&edit.parts) {
            let far = dist([p[0], p[1], 0.0], [5.0, 5.0, 0.0]);
            let want = fade(far / 4.0) / near * most;
            assert!((f - want).abs() < 1e-9, "{p:?} {f} {want}");
        }
        assert_eq!(t.cvs[..4], s.cvs[..4]);
    }

    /// U and V with a falloff each: the move ends on an ellipse on a flat square, and along
    /// U and along V it is the falloff of that distance alone.
    #[test]
    fn u_and_v_fall_off_by_their_own_distances() {
        let s = flat(9);
        let middle = [5.0, 5.0];
        let edit = SoftEdit::new(&s, middle, [4.0, 2.5], false).unwrap();
        let most = edit.parts[4 * 9 + 4];
        for (h, f) in s.cvs.chunks(4).zip(&edit.parts) {
            let (x, y) = ((h[0] - 5.0) / 4.0, (h[1] - 5.0) / 2.5);
            let want = fade((x * x + y * y).sqrt()) * most;
            assert!((f - want).abs() < 1e-9, "{h:?} {f} {want}");
        }
        let turned = SoftEdit::new(&s, middle, [2.5, 4.0], false).unwrap();
        for k in 0..81 {
            assert!((turned.parts[k] - edit.parts[9 * (k % 9) + k / 9]).abs() < 1e-12);
        }
        let t = with(&s, edit.moved(&s.cvs, [0.0, 0.0, 2.0]));
        assert!((point_at(&t, 5.0, 5.0).unwrap()[2] - 2.0).abs() < 1e-14);
        for bad in [
            [0.0, 1.0],
            [1.0, 0.0],
            [f64::NAN, 1.0],
            [1.0, f64::INFINITY],
        ] {
            let e = SoftEdit::new(&s, middle, bad, false);
            assert_eq!(e, Err(Refusal::Invalid), "{bad:?}");
        }
    }

    /// On a cylinder each is a length along the surface, over the seam too; between them a
    /// way counts by both, and never more than by the shorter or less than by the longer.
    #[test]
    fn the_two_distances_are_lengths_along_the_surface() {
        let s = pipe(9);
        let shape = Shape::new(&s).unwrap();
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-6, "{a} {b}");
        let by = [2.0, 5.0];
        near(shape.far([0.5, 1.0], [3.5, 1.0], by).unwrap(), PI / 4.0);
        near(shape.far([0.5, 1.0], [0.5, 3.0], by).unwrap(), 0.4);
        let both = shape.far([1.0, 1.0], [2.0, 3.0], by).unwrap();
        let (x, y) = (PI / 4.0, 0.4);
        // A rational quarter is not run evenly, so the sum is near the straight one only.
        assert!((both - (x * x + y * y).sqrt()).abs() < 2e-3, "{both}");
        let pole = Shape::new(&ball()).unwrap().far([0.0, 1.0], [0.7, 2.0], by);
        near(pole.unwrap(), PI / 10.0);
    }

    /// Without holding, an edge moves; held, a place on it cannot.
    #[test]
    fn the_edges_and_the_distance() {
        let s = flat(8);
        let edge = [0.0, 5.0];
        let e = SoftEdit::new(&s, edge, [4.0; 2], false).unwrap();
        let t = with(&s, e.moved(&s.cvs, [1.0, -2.0, 3.0]));
        assert!(dist(point_at(&t, 0.0, 5.0).unwrap(), [1.0, 3.0, 3.0]) < 1e-14);
        assert_eq!(SoftEdit::new(&s, edge, [4.0; 2], true), Err(Refusal::Held));
        // Four corners only: none is near, or all are held.
        let k = vec![0.0, 10.0];
        let four = SurfaceRecord {
            rational: true,
            order: [2, 2],
            count: [2, 2],
            knots: [k.clone(), k],
            cvs: [[0., 0.], [0., 10.], [10., 0.], [10., 10.]]
                .iter()
                .flat_map(|p| [p[0], p[1], 0.0, 1.0])
                .collect(),
        };
        let middle = [5.0, 5.0];
        assert_eq!(
            SoftEdit::new(&four, middle, [7.0; 2], false),
            Err(Refusal::Far)
        );
        assert_eq!(
            SoftEdit::new(&four, middle, [7.0; 2], true),
            Err(Refusal::Far)
        );
        assert_eq!(
            SoftEdit::new(&four, middle, [9.0; 2], true),
            Err(Refusal::Held)
        );
        assert_eq!(
            SoftEdit::new(&four, middle, [9.0; 2], false).unwrap().parts,
            [1.0; 4]
        );
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let e = SoftEdit::new(&s, middle, [bad; 2], false);
            assert_eq!(e, Err(Refusal::Invalid), "{bad}");
        }
    }

    /// An unclamped edge is shaped by three rows: all are held.
    #[test]
    fn an_unclamped_edge_is_held() {
        let mut s = flat(9);
        let even: Vec<f64> = (0..11).map(|i| f64::from(i) - 2.0).collect();
        s.knots = [even.clone(), even];
        s.cvs = (0..81)
            .flat_map(|k| [f64::from(k / 9) - 1.0, f64::from(k % 9) - 1.0, 0.0, 1.0])
            .collect();
        let e = SoftEdit::new(&s, [3.0, 3.0], [3.5; 2], true).unwrap();
        let t = with(&s, e.moved(&s.cvs, [0.0, 0.0, 2.0]));
        assert!(dist(point_at(&t, 3.0, 3.0).unwrap(), [3.0, 3.0, 2.0]) < 1e-14);
        for i in 0..=12 {
            let x = f64::from(i) / 2.0;
            for p in [[x, 0.0], [x, 6.0], [0.0, x], [6.0, x]] {
                assert_eq!(point_at(&t, p[0], p[1]).unwrap()[2], 0.0, "{p:?}");
            }
        }
    }

    /// Round a cylinder the shorter way counts, over the seam too, and it stays closed.
    #[test]
    fn a_seam_is_no_edge() {
        let s = pipe(9);
        let shape = Shape::new(&s).unwrap();
        assert_eq!((shape.closed, shape.pole), ([true, false], [[false; 2]; 2]));
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-6, "{a} {b}");
        near(shape.far([0.0, 1.0], [2.0, 1.0], [1.0; 2]).unwrap(), PI);
        near(
            shape.far([0.5, 1.0], [3.5, 1.0], [1.0; 2]).unwrap(),
            PI / 2.0,
        );
        near(
            shape.far([3.5, 1.0], [0.5, 1.0], [1.0; 2]).unwrap(),
            PI / 2.0,
        );
        near(length(&s).unwrap(), 2.0 * PI);
        for u in [0.0, 0.2, 3.9, 4.0] {
            let e = SoftEdit::new(&s, [u, 2.0], [2.0; 2], true).unwrap();
            let p = point_at(&s, u, 2.0).unwrap();
            let t = with(&s, e.moved(&s.cvs, [0.5, 0.25, 0.125]));
            let want = [p[0] + 0.5, p[1] + 0.25, p[2] + 0.125];
            assert!(dist(point_at(&t, u, 2.0).unwrap(), want) < 1e-14);
            for j in 0..9 {
                let gap = |c: usize| (t.cvs[4 * j + c] - t.cvs[4 * (72 + j) + c]).abs();
                assert!((0..4).all(|c| gap(c) < 1e-14), "{u} {j}");
            }
            // The bottom and the top are edges.
            assert_eq!(t.cvs[..4], s.cvs[..4]);
        }
    }

    /// Control points that repeat round a periodic surface go on repeating.
    #[test]
    fn a_periodic_surface_stays_so() {
        let n = 11;
        let mut s = pipe(5);
        (s.order, s.count) = ([4, 2], [n, 5]);
        s.knots[0] = (0..n + 2).map(|i| i as f64).collect();
        let round = |i: usize| {
            [
                [3., 0.],
                [2., 2.],
                [0., 3.],
                [-2., 2.],
                [-3., 0.],
                [-2., -2.],
                [0., -3.],
                [2., -2.],
            ][i % 8]
        };
        s.cvs = (0..n * 5)
            .flat_map(|k| [round(k / 5)[0], round(k / 5)[1], (k % 5) as f64, 1.0])
            .collect();
        assert_eq!(Shape::new(&s).unwrap().closed, [true, false]);
        for u in [2.0, 2.4, 6.0, 9.9] {
            let e = SoftEdit::new(&s, [u, 2.0], [3.0; 2], false).unwrap();
            assert_eq!(e.parts[..15], e.parts[40..], "{u}");
            let p = point_at(&s, u, 2.0).unwrap();
            let t = with(&s, e.moved(&s.cvs, [0.0, 0.0, 1.0]));
            assert!((point_at(&t, u, 2.0).unwrap()[2] - p[2] - 1.0).abs() < 1e-14);
        }
    }

    /// A pole stays one point, and over it is a way.
    #[test]
    fn a_pole_stays_one_point() {
        let s = ball();
        let shape = Shape::new(&s).unwrap();
        assert_eq!(
            (shape.closed, shape.pole),
            ([true, false], [[false; 2], [true; 2]])
        );
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-6, "{a} {b}");
        near(shape.far([0.0, 1.0], [2.0, 1.0], [1.0; 2]).unwrap(), PI);
        // At 45 degrees up on either side: over the top, not round.
        let up = 1.5;
        near(shape.far([0.0, up], [2.0, up], [1.0; 2]).unwrap(), PI / 2.0);
        for at in [[0.3, 2.0], [1.7, 1.8]] {
            let e = SoftEdit::new(&s, at, [1.2; 2], true).unwrap();
            let p = point_at(&s, at[0], at[1]).unwrap();
            let t = with(&s, e.moved(&s.cvs, [0.0, 0.0, 0.5]));
            assert!((point_at(&t, at[0], at[1]).unwrap()[2] - p[2] - 0.5).abs() < 1e-14);
            let top: Vec<f64> = t
                .cvs
                .chunks(4)
                .skip(4)
                .step_by(5)
                .map(|h| h[2] / h[3])
                .collect();
            assert!(top.iter().all(|z| (z - top[0]).abs() < 1e-14), "{top:?}");
            assert!(top[0] > 1.1);
        }
        // Where the lines to the pole wind, other ways to it are shorter for some.
        let mut wound = s.clone();
        for h in wound.cvs.chunks_exact_mut(4).skip(3).step_by(5) {
            let (sin, cos) = (0.96, 0.28);
            (h[0], h[1]) = (cos * h[0] - sin * h[1], sin * h[0] + cos * h[1]);
        }
        let e = SoftEdit::new(&wound, [0.3, 1.4], [3.0; 2], false).unwrap();
        let top: Vec<f64> = e.parts.iter().skip(4).step_by(5).copied().collect();
        assert!(top[0] > 0.0 && top.iter().all(|f| *f == top[0]), "{top:?}");
        // From the pole itself all sides are alike.
        let e = SoftEdit::new(&s, [0.3, 2.0], [2.0; 2], false).unwrap();
        let ring: Vec<f64> = e.parts.iter().skip(3).step_by(5).copied().collect();
        assert!(ring.iter().all(|f| (f - ring[0]).abs() < 1e-12), "{ring:?}");
        assert!(ring[0] > 0.0);
    }

    #[test]
    fn what_is_no_surface_is_refused() {
        let mut s = flat(5);
        s.cvs[3] = 0.0;
        assert_eq!(
            SoftEdit::new(&s, [5.0; 2], [4.0; 2], false),
            Err(Refusal::Invalid)
        );
        s.cvs[3] = -1.0;
        assert_eq!(length(&s), None);
        s.cvs[3] = f64::NAN;
        assert_eq!(length(&s), None);
    }
}
