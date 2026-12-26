// SPDX-License-Identifier: GPL-3.0-or-later
//! Two untrimmed surfaces that share an edge as one surface (`MergeSrf`, #1214).
//!
//! - The edges have to match end to end: with one degree and one knot vector their control
//!   points are no further apart than the tolerance. Degrees are raised and knots inserted
//!   for that, which changes neither surface. The seam is halfway between the two edges.
//! - Without `smooth` nothing else moves, so the surfaces stay as they are.
//! - With `smooth` only the control points beside the seam move, along straight lines through
//!   the seam, as little as possible in the least squares sense; with a blend of 1 the merged
//!   surface has one tangent plane along the whole seam.
//!
//! OURS: how the edges are paired (the two that are nearest to each other), the seam halfway
//! and the least squares. Knots are openNURBS's (`order + count - 2` values), control points
//! homogeneous `(x*w, y*w, z*w, w)`.

use crate::curve_degree_approx::increase_degree;
use crate::curvex::Curve as Clamping;
use crate::nearest::Nurbs;
use crate::single_span::insert_knot_once;

type P3 = [f64; 3];
type H = [f64; 4];

/// Lengths this small, times the size of the coordinates when that is above 1, are zero.
const SAME: f64 = 1e-12;
/// Weights this near in proportion, and knots this near as a part of the domain, are equal.
const EQUAL: f64 = 1e-9;
/// Points along an edge that the matching ones are found by.
const ALONG: usize = 32;

/// An untrimmed surface; control point `(i, j)` starts at `(i * count[1] + j) * 4`.
#[derive(Clone, Debug, PartialEq)]
pub struct Surface {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// Why the surfaces are not merged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// Data openNURBS would not accept.
    Invalid,
    /// The corners of the nearest edges are this far apart.
    Apart(f64),
    /// The corners meet, but the edges differ by up to this much at equal parameters.
    Unlike(f64),
    /// The weights beside the seam change along it, so moving points cannot make it smooth.
    Weights,
    /// The surfaces fold back on each other at the seam, or have no direction there.
    Fold,
}

/// What the merge did.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Report {
    /// How far apart the two edges were at most.
    pub gap: f64,
    /// How far the control points beside the seam moved at most.
    pub moved: f64,
}

fn point(h: H) -> P3 {
    [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
}
fn weighted(p: P3, w: f64) -> H {
    [p[0] * w, p[1] * w, p[2] * w, w]
}
fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn dist(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

/// The surface as rows of control points; direction 0 goes from row to row.
#[derive(Clone)]
struct Grid {
    order: [usize; 2],
    knots: [Vec<f64>; 2],
    rows: Vec<Vec<H>>,
}

impl Grid {
    /// Clamped in both directions.
    fn of(s: &Surface) -> Option<Self> {
        let ok = |d: usize| {
            let (n, order, k) = (s.count[d], s.order[d], &s.knots[d]);
            order >= 2
                && n >= order
                && k.len() == n + order - 2
                && k.windows(2).all(|w| w[0] <= w[1])
                && k[order - 2] < k[n - 1]
        };
        let points: Vec<H> = (s.cvs.chunks_exact(4))
            .map(|h| [h[0], h[1], h[2], if s.rational { h[3] } else { 1.0 }])
            .collect();
        let good = |h: &H| h[3] > 0.0 && h.iter().all(|x| x.is_finite());
        if !(ok(0) && ok(1))
            || s.cvs.len() != s.count[0] * s.count[1] * 4
            || !points.iter().all(good)
        {
            return None;
        }
        let g = Self {
            order: s.order,
            knots: s.knots.clone(),
            rows: points.chunks(s.count[1]).map(<[H]>::to_vec).collect(),
        };
        g.clamped()?.transposed().clamped().map(Self::transposed)
    }

    fn into_surface(self, rational: bool) -> Surface {
        Surface {
            order: self.order,
            count: [self.rows.len(), self.rows[0].len()],
            knots: self.knots,
            cvs: self.rows.into_iter().flatten().flatten().collect(),
            rational,
        }
    }

    fn transposed(mut self) -> Self {
        self.order.reverse();
        self.knots.reverse();
        self.rows = (0..self.rows[0].len())
            .map(|j| self.rows.iter().map(|r| r[j]).collect())
            .collect();
        self
    }

    /// Direction 0 turned round on the same domain.
    fn reversed(mut self) -> Self {
        let k = &self.knots[0];
        let about = k[0] + k[k.len() - 1];
        self.knots[0] = k.iter().rev().map(|k| about - k).collect();
        self.rows.reverse();
        self
    }

    /// Every curve in direction 0 put through `f`, which gives all of them the same knots.
    fn each(
        mut self,
        order: usize,
        f: impl Fn(&[f64], Vec<f64>) -> Option<(Vec<f64>, Vec<f64>)>,
    ) -> Option<Self> {
        let mut rows: Vec<Vec<H>> = Vec::new();
        let mut made = Vec::new();
        for j in 0..self.rows[0].len() {
            let column = self.rows.iter().flat_map(|r| r[j]).collect();
            let (knots, cvs) = f(&self.knots[0], column)?;
            made = knots;
            rows.resize(cvs.len() / 4, Vec::new());
            for (row, h) in rows.iter_mut().zip(cvs.chunks_exact(4)) {
                row.push([h[0], h[1], h[2], h[3]]);
            }
        }
        (self.order[0], self.knots[0], self.rows) = (order, made, rows);
        Some(self)
    }

    fn clamped(self) -> Option<Self> {
        let order = self.order[0];
        self.each(order, |knots, cvs| {
            let mut c = Clamping {
                order,
                cv_count: cvs.len() / 4,
                rational: true,
                cvs,
                knots: knots.to_vec(),
            };
            c.clamp_ends();
            Some((c.knots, c.cvs))
        })
    }

    /// Direction 0 raised to `order`, exactly.
    fn raised(self, order: usize) -> Option<Self> {
        let from = self.order[0];
        if from >= order {
            return Some(self);
        }
        self.each(order, |k, c| increase_degree(from, k, &c, order - 1))
    }

    /// Direction 0 with the knots of `other` inserted that it lacks, exactly.
    fn refined(self, other: &[f64]) -> Option<Self> {
        let order = self.order[0];
        self.each(order, |knots, cvs| {
            let mut full = vec![knots[0]];
            full.extend_from_slice(knots);
            full.push(knots[knots.len() - 1]);
            let mut cvs: Vec<H> = (cvs.chunks_exact(4))
                .map(|h| [h[0], h[1], h[2], h[3]])
                .collect();
            let count = |k: &[f64], u: f64| k.iter().filter(|x| **x == u).count();
            let mut last = f64::NAN;
            for &u in &other[order - 1..other.len() - (order - 1)] {
                if u != last {
                    for _ in count(knots, u)..count(other, u) {
                        insert_knot_once(order - 1, &mut full, &mut cvs, u);
                    }
                }
                last = u;
            }
            Some((full[1..full.len() - 1].to_vec(), cvs.concat()))
        })
    }

    /// Points at equal steps of the parameter along the first row; `None` when it is a point.
    fn edge(&self) -> Option<Vec<P3>> {
        let (row, k) = (&self.rows[0], &self.knots[1]);
        let same = |h: &H| dist(point(*h), point(row[0])) <= SAME * self.size();
        if row.iter().all(same) {
            return None;
        }
        let cvs: Vec<f64> = row.iter().flatten().copied().collect();
        let c = Nurbs::new(self.order[1], k, &cvs, true)?;
        let (a, b) = c.domain();
        let at = |i: usize| c.point(a + (b - a) * i as f64 / ALONG as f64);
        Some((0..=ALONG).map(at).collect())
    }

    fn size(&self) -> f64 {
        let of = |h: &H| point(*h).iter().fold(0.0f64, |m, x| m.max(x.abs()));
        self.rows.iter().flatten().map(of).fold(1.0, f64::max)
    }
}

/// `b`'s knots over the domain of `a`, and those of its values that are nearly in `a` the
/// same as there.
fn onto(a: &[f64], b: &[f64]) -> Vec<f64> {
    let ([a0, a1], [b0, b1]) = ([a, b].map(|k| [k[0], k[k.len() - 1]])).into();
    let scale = (a1 - a0) / (b1 - b0);
    b.iter()
        .map(|k| {
            let u = a0 + (k - b0) * scale;
            let near = a.iter().find(|x| (**x - u).abs() <= EQUAL * (a1 - a0));
            near.copied().unwrap_or(u)
        })
        .collect()
}

/// Moves the last row but one of `a` and the second of `b` by the part `blend` of the way to
/// where the tangents agree along the whole seam; gives the largest move.
fn align(a: &mut Grid, b: &mut Grid, blend: f64, size: f64) -> Result<f64, Refused> {
    let n = a.rows.len();
    let (seam, before, after) = (&b.rows[0], &a.rows[n - 2], &b.rows[1]);
    let even = |row: &[H]| {
        let first = row[0][3] / seam[0][3];
        (row.iter().zip(seam)).all(|(h, s)| (h[3] / s[3] / first - 1.0).abs() <= EQUAL)
    };
    if !(even(before) && even(after)) {
        return Err(Refused::Weights);
    }
    let to: Vec<P3> = (before.iter().zip(seam))
        .map(|(h, s)| sub(point(*s), point(*h)))
        .collect();
    let on: Vec<P3> = (after.iter().zip(seam))
        .map(|(h, s)| sub(point(*h), point(*s)))
        .collect();
    let sum = |v: &[P3]| v.iter().map(|d| dot(*d, *d)).sum::<f64>();
    // One proportion for the whole seam: then the tangents of the edges between the control
    // points agree too.
    let ratio = (sum(&on) / sum(&to)).sqrt();
    if !(ratio.is_finite() && ratio > 0.0) {
        return Err(Refused::Fold);
    }
    let mut most = 0.0f64;
    let mut made = [Vec::new(), Vec::new()];
    for (j, s) in seam.iter().enumerate() {
        let t = [0, 1, 2].map(|k| (to[j][k] + ratio * on[j][k]) / (1.0 + ratio * ratio));
        if dot(t, to[j]) <= 0.0 || dot(t, on[j]) <= 0.0 {
            return Err(Refused::Fold);
        }
        for (side, (old, by)) in [(before[j], -1.0), (after[j], ratio)]
            .into_iter()
            .enumerate()
        {
            let (p, s) = (point(old), point(*s));
            let q = [0, 1, 2].map(|k| p[k] + blend * (s[k] + by * t[k] - p[k]));
            most = most.max(dist(p, q));
            made[side].push(weighted(q, old[3]));
        }
    }
    if most <= SAME * size {
        return Ok(0.0);
    }
    let [before, after] = made;
    (a.rows[n - 2], b.rows[1]) = (before, after);
    Ok(most)
}

/// The surfaces as one, which runs the way `a` does and keeps its parameters. `smooth` is the
/// blend at the seam, from 0 (left as it is) to 1 (one tangent plane).
pub fn merge(
    a: &Surface,
    b: &Surface,
    tolerance: f64,
    smooth: Option<f64>,
) -> Result<(Surface, Report), Refused> {
    let rational = a.rational || b.rational;
    let (a, b) = (
        Grid::of(a).ok_or(Refused::Invalid)?,
        Grid::of(b).ok_or(Refused::Invalid)?,
    );
    // Each edge as the first row: direction, end.
    let turned = |g: &Grid, dir: usize, end: usize| {
        let g = g.clone();
        let g = if dir == 1 { g.transposed() } else { g };
        if end == 1 {
            g.reversed()
        } else {
            g
        }
    };
    let places = [(0, 0), (0, 1), (1, 0), (1, 1)];
    let edges = |g: &Grid| places.map(|(d, e)| turned(g, d, e).edge());
    let (ea, eb) = (edges(&a), edges(&b));
    let mut best: Option<(f64, f64, usize, usize, bool)> = None;
    for (i, p) in ea.iter().enumerate() {
        for (j, q) in eb.iter().enumerate() {
            let (Some(p), Some(q)) = (p, q) else { continue };
            for flip in [false, true] {
                let at = |k: usize| if flip { q[ALONG - k] } else { q[k] };
                let far = (0..=ALONG).fold(0.0f64, |m, k| m.max(dist(p[k], at(k))));
                let ends = dist(p[0], at(0)).max(dist(p[ALONG], at(ALONG)));
                if best.is_none_or(|b| (ends > tolerance, far) < (b.1 > tolerance, b.0)) {
                    best = Some((far, ends, i, j, flip));
                }
            }
        }
    }
    let (far, ends, i, j, flip) = best.ok_or(Refused::Fold)?;
    if ends > tolerance {
        return Err(Refused::Apart(ends));
    }
    let (dir, end) = places[i];
    // The seam is the last row of `a` and the first of `b`, both running one way.
    let a = turned(&a, dir, 1 - end);
    let b = turned(&b, places[j].0, places[j].1);
    let b = if flip {
        b.transposed().reversed().transposed()
    } else {
        b
    };

    // One degree in each direction, and one knot vector along the seam.
    let both = |g: Grid, order: [usize; 2]| {
        let g = g.raised(order[0])?.transposed().raised(order[1])?;
        Some(g.transposed())
    };
    let order = [0, 1].map(|d| a.order[d].max(b.order[d]));
    let mut a = both(a, order).ok_or(Refused::Invalid)?;
    let mut b = both(b, order).ok_or(Refused::Invalid)?;
    b.knots[1] = onto(&a.knots[1], &b.knots[1]);
    let along = |g: Grid, k: &[f64]| Some(g.transposed().refined(k)?.transposed());
    let (ka, kb) = (a.knots[1].clone(), b.knots[1].clone());
    a = along(a, &kb).ok_or(Refused::Invalid)?;
    b = along(b, &ka).ok_or(Refused::Invalid)?;

    // One seam.
    let last = a.rows.len() - 1;
    let scale = a.rows[last][0][3] / b.rows[0][0][3];
    if scale != 1.0 {
        let all = b.rows.iter_mut().flatten().flatten();
        all.for_each(|x| *x *= scale);
    }
    let mut gap = 0.0f64;
    let mut seam = Vec::new();
    for (p, q) in a.rows[last].iter().zip(&b.rows[0]) {
        if (q[3] / p[3] - 1.0).abs() > EQUAL {
            return Err(Refused::Unlike(far));
        }
        let (x, y) = (point(*p), point(*q));
        gap = gap.max(dist(x, y));
        seam.push(if x == y {
            *p
        } else {
            weighted([0, 1, 2].map(|k| (x[k] + y[k]) / 2.0), p[3])
        });
    }
    if gap > tolerance {
        return Err(Refused::Unlike(gap));
    }
    a.rows[last].clone_from(&seam);
    b.rows[0] = seam;

    let size = a.size().max(b.size());
    let mut moved = 0.0;
    if let Some(blend) = smooth {
        let (mut p, mut q) = (a.clone(), b.clone());
        moved = align(&mut p, &mut q, blend, size)?;
        if moved > 0.0 && order[0] == 2 {
            // The rows beside the seam are the far edges here; they have to stay.
            (p, q) = (
                a.raised(3).ok_or(Refused::Invalid)?,
                b.raised(3).ok_or(Refused::Invalid)?,
            );
            moved = align(&mut p, &mut q, blend, size)?;
        }
        (a, b) = (p, q);
    }

    // `b` runs on after `a`, as fast at the seam as `a` arrives there.
    let p = a.order[0] - 1;
    let last = a.rows.len() - 1;
    let step = |beside: &[H]| {
        let seam = &a.rows[last];
        let far = (beside.iter().zip(seam)).map(|(h, s)| dist(point(*h), point(*s)));
        far.sum::<f64>() * beside[0][3]
    };
    let (sa, sb) = (step(&a.rows[last - 1]), step(&b.rows[1]));
    let (ka, kb) = (&a.knots[0], &b.knots[0]);
    let (t1, u0) = (ka[ka.len() - 1], kb[0]);
    let speed = (sb * (t1 - ka[ka.len() - 1 - p])) / (sa * (kb[p] - u0));
    let speed = if speed.is_finite() && speed > 0.0 {
        speed
    } else {
        1.0
    };
    let on: Vec<f64> = kb[p..].iter().map(|k| t1 + (k - u0) * speed).collect();
    a.knots[0].extend(on);
    a.rows.extend(b.rows.into_iter().skip(1));
    // As `a` was: its own parameters stay when it is turned back.
    if end == 0 {
        let about = a.knots[0][0] + t1;
        a.knots[0] = a.knots[0].iter().rev().map(|k| about - k).collect();
        a.rows.reverse();
    }
    let g = if dir == 1 { a.transposed() } else { a };
    Ok((g.into_surface(rational), Report { gap, moved }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use std::f64::consts::FRAC_1_SQRT_2;

    const TOL: f64 = 0.001;

    fn surface(order: [usize; 2], knots: [&[f64]; 2], cvs: &[H], rational: bool) -> Surface {
        Surface {
            order,
            count: [0, 1].map(|d| knots[d].len() + 2 - order[d]),
            knots: knots.map(<[f64]>::to_vec),
            cvs: cvs.concat(),
            rational,
        }
    }

    /// A flat rectangle between two corners, u along x.
    fn rectangle(a: [f64; 2], b: [f64; 2]) -> Surface {
        let at = |x: f64, y: f64| [x, y, 0.0, 1.0];
        let cvs = [
            at(a[0], a[1]),
            at(a[0], b[1]),
            at(b[0], a[1]),
            at(b[0], b[1]),
        ];
        surface([2, 2], [&[0., 1.], &[0., 1.]], &cvs, false)
    }

    /// The eight ways to run through a surface.
    fn ways(s: &Surface) -> Vec<Surface> {
        let mut g = Grid {
            order: s.order,
            knots: s.knots.clone(),
            rows: (s
                .cvs
                .chunks(4)
                .map(|h| [h[0], h[1], h[2], h[3]])
                .collect::<Vec<_>>())
            .chunks(s.count[1])
            .map(<[H]>::to_vec)
            .collect(),
        };
        let mut out = Vec::new();
        for k in 0..8 {
            out.push(g.clone().into_surface(s.rational));
            g = if k % 2 == 0 {
                g.reversed()
            } else {
                g.transposed()
            };
        }
        out
    }

    /// `S` and the unit tangent along u at `(u, v)`.
    fn at(s: &Surface, u: f64, v: f64) -> [P3; 2] {
        let row = |r: &[f64]| -> H {
            let of = |f: fn(&[f64]) -> H| {
                let c: Vec<f64> = r.chunks(4).flat_map(f).collect();
                Nurbs::new(s.order[1], &s.knots[1], &c, false)
                    .unwrap()
                    .point(v)
            };
            let ([x, y, z], [w, _, _]) = (
                of(|h| [h[0], h[1], h[2], 1.0]),
                of(|h| [h[3], 0.0, 0.0, 1.0]),
            );
            [x, y, z, w]
        };
        let c: Vec<f64> = s.cvs.chunks(s.count[1] * 4).flat_map(row).collect();
        let [p, t] = Nurbs::new(s.order[0], &s.knots[0], &c, true)
            .unwrap()
            .point_and_tangent(u);
        let l = dot(t, t).sqrt();
        [p, t.map(|x| x / l)]
    }

    fn domain(s: &Surface, d: usize) -> [f64; 2] {
        [s.knots[d][s.order[d] - 2], s.knots[d][s.count[d] - 1]]
    }

    fn area(s: &Surface) -> f64 {
        let n = s.count[1];
        let p = |i: usize, j: usize| {
            let h = &s.cvs[(i * n + j) * 4..];
            [h[0] / h[3], h[1] / h[3]]
        };
        let mut sum = 0.0;
        for i in 1..s.count[0] {
            for j in 1..n {
                let (a, b, c) = (p(i - 1, j - 1), p(i, j - 1), p(i - 1, j));
                sum += (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            }
        }
        sum.abs()
    }

    fn near(a: &Surface, b: &Surface) -> bool {
        let close = |x: &[f64], y: &[f64]| {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| (x - y).abs() < 1e-9)
        };
        a.count == b.count
            && close(&a.cvs, &b.cvs)
            && (0..2).all(|d| close(&a.knots[d], &b.knots[d]))
    }

    #[test]
    fn two_squares_make_one_rectangle() {
        let (a, b) = (rectangle([0., 0.], [3., 3.]), rectangle([3., 0.], [6., 3.]));
        for smooth in [None, Some(1.0)] {
            let (m, report) = merge(&a, &b, TOL, smooth).unwrap();
            assert_eq!(report, Report::default());
            assert_eq!((m.order, m.count), ([2, 2], [3, 2]));
            assert_eq!(m.knots[0], [0.0, 1.0, 2.0]);
            assert_eq!(area(&m), 18.0);
            assert_eq!(m.cvs[16..], [6., 0., 0., 1., 6., 3., 0., 1.]);
        }
        // As fast on as before: half as wide, half as long.
        let (m, _) = merge(&a, &rectangle([3., 0.], [4.5, 3.]), TOL, None).unwrap();
        assert_eq!(m.knots[0], [0.0, 1.0, 1.5]);
        // However the two run, the result runs as the first one does.
        for a in ways(&a) {
            for b in ways(&b) {
                let (m, _) = merge(&a, &b, TOL, None).unwrap();
                assert_eq!(area(&m), 18.0);
                let step = |s: &Surface, d: usize| {
                    let k = [s.count[1] * 4, 4][d];
                    sub(
                        point([s.cvs[k], s.cvs[k + 1], 0., 1.]),
                        point([s.cvs[0], s.cvs[1], 0., 1.]),
                    )
                };
                for d in 0..2 {
                    assert!(dot(step(&m, d), step(&a, d)) > 0.0);
                }
            }
        }
    }

    /// Two bent sheets with unlike degrees and knots in both directions. They share the curve
    /// at x = 4; the first has it at the end of u, the second at the start.
    fn sheets() -> [Surface; 2] {
        // The shared curve: a cubic with one inner knot, and as control points of the first.
        let shared = [
            [4., 0., 1.],
            [4., 1., 2.],
            [4., 3., 0.],
            [4., 5., 1.],
            [4., 6., 3.],
        ];
        let v = [0., 0., 0., 1., 2., 2., 2.];
        let grid = |us: usize, f: &dyn Fn(f64, P3) -> P3| -> Vec<H> {
            (0..us)
                .flat_map(|i| shared.map(|p| weighted(f(i as f64 / (us - 1) as f64, p), 1.0)))
                .collect()
        };
        let a = grid(4, &|t, p| {
            [
                4.0 * t,
                p[1] + 0.3 * (1. - t),
                p[2] * t + (1. - t) * (1. - t),
            ]
        });
        let b = grid(3, &|t, p| {
            [4.0 + 5.0 * t, p[1] - 0.2 * t, p[2] + 2.0 * t * t + 0.7 * t]
        });
        let a = surface([3, 4], [&[0., 0., 1., 3., 3.], &v], &a, false);
        let b = surface(
            [3, 4],
            [&[0., 0., 1., 1.], &v.map(|k| 5.0 + 2.0 * k)],
            &b,
            false,
        );
        // Another knot along the seam of the second only.
        let g = Grid::of(&b).unwrap().transposed();
        let more = [5., 5., 5., 6., 7., 9., 9., 9.];
        let b = g.refined(&more).unwrap().transposed().into_surface(false);
        assert_eq!(b.count, [3, 6]);
        [a, b]
    }

    #[test]
    fn both_surfaces_stay_as_they_are_without_smooth() {
        let [a, b] = sheets();
        let (m, report) = merge(&a, &b, TOL, None).unwrap();
        assert!(report.gap < 1e-12 && report.moved == 0.0);
        let ([t0, t1], [_, t2]) = (domain(&a, 0), domain(&m, 0));
        for i in 0..=20 {
            for j in 0..=20 {
                let (s, t) = (f64::from(i) / 20.0, f64::from(j) / 20.0);
                let first = [t0 + s * (t1 - t0), 2.0 * t];
                assert!(dist(at(&m, first[0], first[1])[0], at(&a, first[0], first[1])[0]) < 1e-12);
                let second = at(&b, s, 5.0 + 4.0 * t)[0];
                assert!(dist(at(&m, t1 + s * (t2 - t1), 2.0 * t)[0], second) < 1e-12);
            }
        }
        // The same surface whichever way the second runs, and with the first turned the
        // result is turned.
        for b in ways(&b) {
            assert!(near(&merge(&a, &b, TOL, None).unwrap().0, &m));
        }
        let turned = ways(&m);
        for (a, m) in ways(&a).iter().zip(&turned) {
            let (made, _) = merge(a, &b, TOL, None).unwrap();
            assert_eq!(made.count, m.count);
            assert!(near(
                &Surface {
                    knots: m.knots.clone(),
                    ..made
                },
                m
            ));
        }
        // The parameters of the first stay also when the seam is at its start.
        let back = Grid::of(&a).unwrap().reversed().into_surface(false);
        let (made, _) = merge(&back, &b, TOL, None).unwrap();
        assert!(dist(at(&made, 0.5, 1.0)[0], at(&back, 0.5, 1.0)[0]) < 1e-12);
    }

    /// One tangent plane along the whole seam, which stays where it was, as do the far edges;
    /// half the blend goes half the way.
    #[test]
    fn smooth_makes_one_tangent_along_the_whole_seam() {
        let [a, b] = sheets();
        let (sharp, _) = merge(&a, &b, TOL, None).unwrap();
        let (m, report) = merge(&a, &b, TOL, Some(1.0)).unwrap();
        let ([t0, t1], [_, t2]) = (domain(&a, 0), domain(&m, 0));
        let turn = |s: &Surface, v: f64| {
            let e = 1e-9;
            dist(at(s, t1 - e, v)[1], at(s, t1 + e, v)[1])
        };
        for j in 0..=40 {
            let v = 0.05 * f64::from(j);
            assert!(turn(&m, v) < 1e-6, "{v}: {}", turn(&m, v));
            assert!(dist(at(&m, t1, v)[0], at(&a, t1, v)[0]) < 1e-12);
            for (u, s, w) in [(t0, &a, t0), (t2, &sharp, domain(&sharp, 0)[1])] {
                assert!(dist(at(&m, u, v)[0], at(s, w, v)[0]) < 1e-12);
            }
        }
        assert!(turn(&sharp, 1.0) > 0.1 && report.moved > 0.1);
        let (_, half) = merge(&a, &b, TOL, Some(0.5)).unwrap();
        assert!((half.moved - report.moved / 2.0).abs() < 1e-12);
        let (none, still) = merge(&a, &b, TOL, Some(0.0)).unwrap();
        assert!(near(&none, &sharp) && still.moved == 0.0);
        // What is smooth already does not move.
        let (_, again) = merge(&a, &ways(&extended(&a))[3], TOL, Some(1.0)).unwrap();
        assert!(again.moved < 1e-12, "{again:?}");
    }

    /// Straight on from the end of `a`, twice as far as its last control points.
    fn extended(a: &Surface) -> Surface {
        let g = Grid::of(a).unwrap();
        let n = g.rows.len();
        let on = |f: f64| -> Vec<H> {
            (g.rows[n - 1].iter().zip(&g.rows[n - 2]))
                .map(|(s, p)| [0, 1, 2, 3].map(|k| s[k] + f * (s[k] - p[k])))
                .collect()
        };
        let mut g = g.clone();
        g.rows = vec![on(0.0), on(2.0), on(4.0)];
        g.knots[0] = vec![0., 0., 1., 1.];
        g.into_surface(false)
    }

    /// Flat faces at a corner get degree 2, so that their far edges stay.
    #[test]
    fn smooth_keeps_the_far_edges_of_flat_faces() {
        let a = rectangle([0., 0.], [3., 3.]);
        let mut b = rectangle([3., 0.], [6., 3.]);
        (b.cvs[8..]).copy_from_slice(&[3., 0., 3., 1., 3., 3., 3., 1.]);
        let (m, report) = merge(&a, &b, TOL, Some(1.0)).unwrap();
        assert_eq!((m.order, m.count), ([3, 2], [5, 2]));
        // By hand: the points beside the seam at (1.5, 0) and (3, 1.5) in x and z go to
        // 0.75 on each side of (3, 0) along (1, 1).
        let row = |i: usize| [m.cvs[i * 8], m.cvs[i * 8 + 2]];
        let want = [[0., 0.], [2.25, -0.75], [3., 0.], [3.75, 0.75], [3., 3.]];
        for (i, w) in want.iter().enumerate() {
            assert!(
                (row(i)[0] - w[0]).abs() + (row(i)[1] - w[1]).abs() < 1e-12,
                "{i}"
            );
        }
        assert!((report.moved - 1.125f64.sqrt()).abs() < 1e-12);
    }

    /// Two quarters of a cylinder make its half, also when all weights of one are doubled.
    #[test]
    fn weights_are_kept() {
        let w = FRAC_1_SQRT_2;
        let quarter = |p: [[f64; 2]; 3], by: f64| {
            let mut cvs = Vec::new();
            for (k, [x, y]) in p.into_iter().enumerate() {
                let w = by * if k == 1 { w } else { 1.0 };
                cvs.extend([weighted([x, y, 0.], w), weighted([x, y, 5.], w)]);
            }
            surface([3, 2], [&[0., 0., 1., 1.], &[0., 1.]], &cvs, true)
        };
        let a = quarter([[2., 0.], [2., 2.], [0., 2.]], 1.0);
        let b = quarter([[0., 2.], [-2., 2.], [-2., 0.]], 2.0);
        for smooth in [None, Some(1.0)] {
            let (m, report) = merge(&a, &b, TOL, smooth).unwrap();
            assert!(m.rational && report.moved == 0.0);
            assert_eq!(m.count, [5, 2]);
            assert!((m.knots[0][5] - 2.0).abs() < 1e-12);
            for i in 0..=100 {
                let [p, _] = at(&m, 0.02 * f64::from(i), 0.3);
                assert!((p[0].dhypot(p[1]) - 2.0).abs() < 1e-12 && (p[2] - 1.5).abs() < 1e-12);
            }
            assert!(dist(at(&m, 2.0, 0.0)[0], [-2., 0., 0.]) < 1e-12);
        }
        // Beside the seam, one weight more at one end only.
        let mut odd = b;
        odd.cvs[8..12].iter_mut().for_each(|x| *x *= 1.5);
        assert_eq!(merge(&a, &odd, TOL, Some(1.0)), Err(Refused::Weights));
        assert!(merge(&a, &odd, TOL, None).is_ok());
    }

    #[test]
    fn a_small_gap_is_closed_halfway_and_a_large_one_refused() {
        let a = rectangle([0., 0.], [3., 3.]);
        let b = rectangle([3.2, 0.], [6., 3.]);
        assert_eq!(
            merge(&a, &b, 0.1, None),
            Err(Refused::Apart(b.cvs[0] - 3.0))
        );
        let (m, report) = merge(&a, &b, 0.25, None).unwrap();
        assert!((report.gap - 0.2).abs() < 1e-12);
        assert!((m.cvs[8] - 3.1).abs() < 1e-12 && (m.cvs[12] - 3.1).abs() < 1e-12);
        // One corner meets, the other does not.
        let b = rectangle([3., 0.], [6., 2.]);
        assert_eq!(merge(&a, &b, TOL, None), Err(Refused::Apart(1.0)));
    }

    #[test]
    fn edges_that_do_not_match_are_refused() {
        let a = rectangle([0., 0.], [3., 3.]);
        // Both corners meet; the edge is a parabola that bulges by 1.
        let bulge = [
            [3., 0., 0., 1.],
            [3., 1.5, 2., 1.],
            [3., 3., 0., 1.],
            [6., 0., 0., 1.],
            [6., 1.5, 0., 1.],
            [6., 3., 0., 1.],
        ];
        let b = surface([2, 3], [&[0., 1.], &[0., 0., 1., 1.]], &bulge, false);
        assert_eq!(merge(&a, &b, TOL, None), Err(Refused::Unlike(2.0)));
        // The same straight edge at another speed: its middle weight is 3.
        let mut fast = bulge;
        fast[1] = [9., 4.5, 0., 3.];
        let b = surface([2, 3], [&[0., 1.], &[0., 0., 1., 1.]], &fast, true);
        assert!(matches!(merge(&a, &b, TOL, None), Err(Refused::Unlike(_))));
        // Folded back onto the first one.
        let b = rectangle([3., 0.], [1., 3.]);
        assert_eq!(merge(&a, &b, TOL, Some(1.0)), Err(Refused::Fold));
        assert!(merge(&a, &b, TOL, None).is_ok());
        let mut bad = a.clone();
        bad.cvs.pop();
        assert_eq!(merge(&bad, &a, TOL, None), Err(Refused::Invalid));
        assert_eq!(merge(&a, &bad, TOL, None), Err(Refused::Invalid));
    }

    /// Two cones that touch at the tip: a point is not an edge.
    #[test]
    fn a_point_is_no_seam() {
        let cone = |z: f64| {
            let cvs = [
                [0., 0., 0., 1.],
                [0., 0., 0., 1.],
                [1., 0., z, 1.],
                [0., 1., z, 1.],
            ];
            surface([2, 2], [&[0., 1.], &[0., 1.]], &cvs, false)
        };
        let far = merge(&cone(1.0), &cone(-1.0), TOL, None);
        assert!(matches!(far, Err(Refused::Apart(d)) if d > 1.0), "{far:?}");
    }
}
