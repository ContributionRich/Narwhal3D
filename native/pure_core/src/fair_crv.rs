//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Evens out the curvature of a NURBS curve within a tolerance (`Fair`, #1434). Degree,
//! knots and the control points that hold the ends stay; the others move.
//!
//! The moved control points make a quadratic measure least: the third derivative squared,
//! integrated over the curve, plus the jumps of the second derivative at the knots where it
//! may jump. A penalty on the moves themselves is as weak as the tolerance lets it be: no
//! control point goes farther than the tolerance, and since both curves have the same basis
//! functions (not negative, sum 1), neither does any point of the curve.
//!
//! That measure depends on the parameters, the unevenness that counts does not: the change
//! of the curvature binormal along the length, squared (for a plane curve the change of the
//! curvature). A result that does not lower it is not given.

use crate::planar_area::gauss_legendre;

type P3 = [f64; 3];

/// Why a curve cannot be faired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The counts or numbers do not make a curve.
    Invalid,
    /// Degree 1 has no curvature to even out.
    Degree,
    /// The weights differ.
    Weights,
    /// Neither periodic nor clamped at both ends.
    Unclamped,
    /// A knot of full multiplicity: a kink may be there.
    Kink,
    /// The held ends leave no control point to move.
    TooFew,
    /// The speed is zero somewhere, so there is no curvature.
    Stops,
}

/// A faired curve.
#[derive(Clone, Debug, PartialEq)]
pub struct Faired {
    pub cvs: Vec<f64>,
    /// No point of the curve moved farther.
    pub moved: f64,
    /// The unevenness left, as a part of what it was.
    pub left: f64,
}

/// A squared linear combination of control points, times a weight.
struct Term {
    parts: Vec<(usize, f64)>,
    weight: f64,
}

/// The curve with one more knot at either end, so knot `i + degree + 1` ends the reach of
/// control point `i`.
struct Shape {
    degree: usize,
    knots: Vec<f64>,
    points: Vec<P3>,
    periodic: bool,
}

impl Shape {
    /// The factors of control points `span - degree ..= span` in the derivative of order `r`
    /// at `t`, taken from the polynomial of `span`.
    fn row(&self, r: usize, span: usize, t: f64) -> Vec<f64> {
        let (p, u) = (self.degree, &self.knots);
        let q = p - r;
        // Basis functions of the degree that is left (the triangular scheme).
        let mut c = vec![1.0];
        for d in 1..=q {
            let mut next = vec![0.0; d + 1];
            for (i, b) in c.iter().enumerate() {
                let (lo, hi) = (u[span + 1 + i - d], u[span + 1 + i]);
                let s = b / (hi - lo);
                next[i] += s * (hi - t);
                next[i + 1] += s * (t - lo);
            }
            c = next;
        }
        // Back through the differences of the control points.
        for d in q + 1..=p {
            let mut next = vec![0.0; d + 1];
            for (i, b) in c.iter().enumerate() {
                let s = b * d as f64 / (u[span + 1 + i] - u[span + 1 + i - d]);
                next[i] -= s;
                next[i + 1] += s;
            }
            c = next;
        }
        c
    }

    fn derivative(&self, r: usize, span: usize, t: f64) -> P3 {
        let row = self.row(r, span, t);
        let on = &self.points[span - self.degree..=span];
        std::array::from_fn(|c| row.iter().zip(on).map(|(b, p)| b * p[c]).sum())
    }

    fn spans(&self) -> Vec<usize> {
        (self.degree..self.points.len())
            .filter(|&j| self.knots[j] < self.knots[j + 1])
            .collect()
    }

    /// Neighbouring spans whose shared knot lets the second derivative jump, the seam of a
    /// periodic curve included.
    fn breaks(&self) -> Vec<(usize, usize)> {
        let spans = self.spans();
        let mut out: Vec<_> = spans
            .windows(2)
            .map(|w| (w[0], w[1]))
            .filter(|(a, b)| b - a + 1 >= self.degree)
            .collect();
        // The seam knot of a periodic curve is a simple one.
        if self.periodic && self.degree == 2 {
            out.push((spans[spans.len() - 1], spans[0]));
        }
        out
    }

    /// The control point that `i` repeats (itself but on a periodic curve).
    fn own(&self, i: usize) -> usize {
        match self.periodic {
            true => i % (self.points.len() - self.degree),
            false => i,
        }
    }

    fn terms(&self) -> Vec<Term> {
        let (p, u) = (self.degree, &self.knots);
        let parts = |span: usize, row: Vec<f64>, sign: f64| -> Vec<(usize, f64)> {
            let at = |(i, b): (usize, f64)| (self.own(span - p + i), sign * b);
            row.into_iter().enumerate().map(at).collect()
        };
        let mut out = Vec::new();
        if p >= 3 {
            let (nodes, weights) = gauss_legendre(p - 2);
            for span in self.spans() {
                let half = 0.5 * (u[span + 1] - u[span]);
                for (x, w) in nodes.iter().zip(&weights) {
                    let t = u[span] + half * (1.0 + x);
                    out.push(Term {
                        parts: parts(span, self.row(3, span, t), 1.0),
                        weight: w * half,
                    });
                }
            }
        }
        for (a, b) in self.breaks() {
            let mut both = parts(b, self.row(2, b, u[b]), 1.0);
            both.extend(parts(a, self.row(2, a, u[a + 1]), -1.0));
            let width = 0.5 * (u[a + 1] - u[a] + u[b + 1] - u[b]);
            out.push(Term {
                parts: both,
                weight: 1.0 / width,
            });
        }
        out
    }

    /// The curvature binormal `C' x C'' / |C'|^3`, its change with the parameter and the
    /// speed.
    fn bend(&self, span: usize, t: f64) -> (P3, P3, f64) {
        let d1 = self.derivative(1, span, t);
        let d2 = self.derivative(2, span, t);
        let d3 = match self.degree {
            2 => [0.0; 3],
            _ => self.derivative(3, span, t),
        };
        let speed = dot(d1, d1).sqrt();
        let cube = speed * speed * speed;
        let b = cross(d1, d2).map(|x| x / cube);
        let turn = 3.0 * dot(d1, d2) / (speed * speed);
        let c = cross(d1, d3);
        let change = std::array::from_fn(|k| c[k] / cube - turn * b[k]);
        (b, change, speed)
    }

    /// The change of the curvature binormal along the length, squared and integrated, and
    /// the length.
    fn unevenness(&self) -> (f64, f64) {
        let (nodes, weights) = gauss_legendre(12);
        let u = &self.knots;
        let mut sum = 0.0;
        let mut lengths = vec![0.0; self.points.len()];
        for span in self.spans() {
            let half = 0.5 * (u[span + 1] - u[span]);
            for (x, w) in nodes.iter().zip(&weights) {
                let (_, change, speed) = self.bend(span, u[span] + half * (1.0 + x));
                sum += w * half * dot(change, change) / speed;
                lengths[span] += w * half * speed;
            }
        }
        for (a, b) in self.breaks() {
            let (before, after) = (self.bend(a, u[a + 1]).0, self.bend(b, u[b]).0);
            let jump: P3 = std::array::from_fn(|c| after[c] - before[c]);
            sum += dot(jump, jump) / (0.5 * (lengths[a] + lengths[b]));
        }
        (sum, lengths.iter().sum())
    }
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

/// A symmetric matrix, each row from its first entry that is not zero to the diagonal.
struct Rows(Vec<(usize, Vec<f64>)>);

impl Rows {
    /// The solution of `(self + shift I) x = b`, by the Cholesky factor, which fills only
    /// what is stored.
    fn solve(&self, shift: f64, b: &[P3]) -> Option<Vec<P3>> {
        let mut low: Vec<(usize, Vec<f64>)> = Vec::with_capacity(self.0.len());
        for (i, (first, row)) in self.0.iter().enumerate() {
            let mut new = row.clone();
            new[i - first] += shift;
            for j in *first..=i {
                let mut s = new[j - first];
                let (from, other) = if j == i {
                    (*first, &new)
                } else {
                    (low[j].0, &low[j].1)
                };
                for k in from.max(*first)..j {
                    s -= new[k - first] * other[k - from];
                }
                if j == i {
                    if s.is_nan() || s <= 0.0 {
                        return None;
                    }
                    new[j - first] = s.sqrt();
                } else {
                    new[j - first] = s / low[j].1[j - low[j].0];
                }
            }
            low.push((*first, new));
        }
        let mut x = b.to_vec();
        for (i, (first, row)) in low.iter().enumerate() {
            for k in *first..i {
                (0..3).for_each(|c| x[i][c] -= row[k - first] * x[k][c]);
            }
            x[i] = x[i].map(|v| v / row[i - first]);
        }
        for (i, (first, row)) in low.iter().enumerate().rev() {
            x[i] = x[i].map(|v| v / row[i - first]);
            for k in *first..i {
                (0..3).for_each(|c| x[k][c] -= row[k - first] * x[i][c]);
            }
        }
        Some(x)
    }
}

fn longest(moves: &[P3]) -> f64 {
    moves.iter().map(|v| dot(*v, *v).sqrt()).fold(0.0, f64::max)
}

/// The curve faired, no point of it moved farther than `tolerance`; `None` when it is as
/// even as this makes it. `held` control points stay at each end of a curve that is not
/// periodic: 1 for the end points, 2 for the tangents too, 3 for the curvature too.
pub fn fair(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    tolerance: f64,
    held: usize,
) -> Result<Option<Faired>, Refusal> {
    let n = cvs.len() / 4;
    let ok = order >= 2
        && n >= order
        && cvs.len().is_multiple_of(4)
        && knots.len() == order + n - 2
        && knots.windows(2).all(|w| w[0] <= w[1])
        && knots.iter().chain(cvs).all(|x| x.is_finite())
        && cvs.chunks_exact(4).all(|h| h[3] > 0.0)
        && tolerance > 0.0
        && tolerance.is_finite();
    if !ok || knots[order - 2] >= knots[n - 1] {
        return Err(Refusal::Invalid);
    }
    if order == 2 {
        return Err(Refusal::Degree);
    }
    let weight = cvs[3];
    if cvs.chunks_exact(4).any(|h| h[3] != weight) {
        return Err(Refusal::Weights);
    }
    let p = order - 1;
    let periodic = crate::crv_seam::is_periodic(order, false, knots, cvs);
    let clamped = knots[0] == knots[p - 1] && knots[n - 1] == knots[knots.len() - 1];
    if !periodic && !clamped {
        return Err(Refusal::Unclamped);
    }
    let mut padded = vec![knots[0]];
    padded.extend(knots);
    padded.push(knots[knots.len() - 1]);
    let mut shape = Shape {
        degree: p,
        knots: padded,
        points: cvs
            .chunks_exact(4)
            .map(|h| [h[0] / weight, h[1] / weight, h[2] / weight])
            .collect(),
        periodic,
    };
    if shape.spans().windows(2).any(|w| w[1] - w[0] >= p) {
        return Err(Refusal::Kink);
    }
    let (before, length) = shape.unevenness();
    if !before.is_finite() {
        return Err(Refusal::Stops);
    }
    // A straight line, but for rounding.
    if before * length * length * length < 1e-18 {
        return Ok(None);
    }
    let free = match periodic {
        true => 0..n - p,
        false => held..n.saturating_sub(held),
    };
    if free.is_empty() {
        return Err(Refusal::TooFew);
    }

    let mut rows = Rows(free.clone().map(|i| (i - free.start, vec![0.0])).collect());
    let mut pull = vec![[0.0; 3]; free.len()];
    for term in shape.terms() {
        let mut now = [0.0; 3];
        for (i, b) in &term.parts {
            (0..3).for_each(|c| now[c] += b * shape.points[*i][c]);
        }
        let moving = || term.parts.iter().filter(|(i, _)| free.contains(i));
        for (i, b) in moving() {
            let at = i - free.start;
            (0..3).for_each(|c| pull[at][c] -= term.weight * b * now[c]);
            for (k, d) in moving().filter(|(k, _)| k <= i) {
                let k = k - free.start;
                let (first, row) = &mut rows.0[at];
                if k < *first {
                    let mut wider = vec![0.0; *first - k];
                    wider.append(row);
                    (*first, *row) = (k, wider);
                }
                row[k - *first] += term.weight * b * d;
            }
        }
    }
    let size: f64 = (rows.0.iter().map(|(_, r)| r[r.len() - 1]).sum::<f64>()) / free.len() as f64;
    // The weakest penalty whose moves stay within the tolerance, by halving its exponent.
    let within = tolerance * (1.0 - 1e-9);
    let moves = |e: f64| {
        let shift = size * crate::detmath::DetMath::dpowf(10.0, e);
        rows.solve(shift, &pull).ok_or(Refusal::Invalid)
    };
    let (mut weak, mut strong) = (-9.0, 12.0);
    let mut best = moves(weak)?;
    if longest(&best) > within {
        best = moves(strong)?;
        for _ in 0..40 {
            let mid = 0.5 * (weak + strong);
            let m = moves(mid)?;
            if longest(&m) > within {
                weak = mid;
            } else {
                (strong, best) = (mid, m);
            }
        }
    }
    let old = shape.points.clone();
    let largest = old.iter().flatten().fold(0.0, |m: f64, x| m.max(x.abs()));
    if longest(&best) <= 1e-13 * largest {
        return Ok(None);
    }
    // A shorter move the same way when the full one does not make the curve more even.
    for part in [1.0, 0.5, 0.25, 0.125] {
        for (i, from) in old.iter().enumerate() {
            if let Some(m) = shape
                .own(i)
                .checked_sub(free.start)
                .and_then(|k| best.get(k))
            {
                shape.points[i] = std::array::from_fn(|c| from[c] + part * m[c]);
            }
        }
        let (after, _) = shape.unevenness();
        if after < before {
            let mut new = cvs.to_vec();
            for (h, (p, from)) in new.chunks_exact_mut(4).zip(shape.points.iter().zip(&old)) {
                if p != from {
                    (0..3).for_each(|c| h[c] = p[c] * weight);
                }
            }
            return Ok(Some(Faired {
                cvs: new,
                moved: part * longest(&best),
                left: after / before,
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearest::Nurbs;

    fn cvs(points: &[P3]) -> Vec<f64> {
        points
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect()
    }

    fn clamped(order: usize, n: usize) -> Vec<f64> {
        let inner = n + 1 - order;
        let mut k = vec![0.0; order - 1];
        k.extend((1..inner).map(|i| i as f64));
        k.extend(vec![inner as f64; order - 1]);
        k
    }

    /// A flat arch with one control point off by 0.01.
    fn dented() -> Vec<f64> {
        let mut p: Vec<P3> = [0., 1., 3., 6., 9., 12., 15., 18., 20., 21.]
            .map(|x| [x, 0.004 * x * (21.0 - x), 0.05 * x])
            .into();
        p[4][1] += 0.01;
        cvs(&p)
    }

    /// The farthest of many points from those of the other curve at the same parameter.
    fn apart(order: usize, knots: &[f64], a: &[f64], b: &[f64]) -> f64 {
        let a = Nurbs::new(order, knots, a, false).unwrap();
        let b = Nurbs::new(order, knots, b, false).unwrap();
        let (lo, hi) = (knots[order - 2], knots[knots.len() + 1 - order]);
        (0..=500)
            .map(|i| lo + (hi - lo) * i as f64 / 500.0)
            .map(|t| {
                let (p, q) = (a.point(t), b.point(t));
                let d = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
                dot(d, d).sqrt()
            })
            .fold(0.0, f64::max)
    }

    /// The change of curvature squared along the length, from differences of points alone.
    fn measured(order: usize, knots: &[f64], cvs: &[f64]) -> f64 {
        let c = Nurbs::new(order, knots, cvs, false).unwrap();
        let (lo, hi) = (knots[order - 2], knots[knots.len() + 1 - order]);
        let p: Vec<P3> = (0..=900)
            .map(|i| c.point(lo + (hi - lo) * i as f64 / 900.0))
            .collect();
        let gap = |a: P3, b: P3| -> P3 { [b[0] - a[0], b[1] - a[1], b[2] - a[2]] };
        let len = |v: P3| dot(v, v).sqrt();
        let bend: Vec<P3> = p
            .windows(3)
            .map(|w| {
                let (a, b, c) = (gap(w[0], w[1]), gap(w[1], w[2]), gap(w[0], w[2]));
                cross(a, b).map(|x| 2.0 * x / (len(a) * len(b) * len(c)))
            })
            .collect();
        bend.windows(2)
            .zip(p.windows(2).skip(1))
            .map(|(b, p)| {
                let d = gap(b[0], b[1]);
                dot(d, d) / len(gap(p[0], p[1]))
            })
            .sum()
    }

    #[test]
    fn a_dent_goes_within_the_tolerance() {
        let (k, c) = (clamped(4, 10), dented());
        for (held, tolerance) in [(1, 0.02), (2, 0.02), (3, 0.02), (1, 0.002), (2, 5.0)] {
            let f = fair(4, &k, &c, tolerance, held).unwrap().unwrap();
            assert!(f.moved <= tolerance, "{held} {tolerance}: {}", f.moved);
            let far = apart(4, &k, &c, &f.cvs);
            assert!(far > 0.0 && far <= f.moved, "{far} {}", f.moved);
            let (was, is) = (measured(4, &k, &c), measured(4, &k, &f.cvs));
            assert!((is / was - f.left).abs() < 0.01, "{} {}", is / was, f.left);
            assert!(f.left < 0.8, "{held} {tolerance}: {}", f.left);
            // The held control points to the last bit.
            assert_eq!(f.cvs[..4 * held], c[..4 * held]);
            assert_eq!(f.cvs[40 - 4 * held..], c[40 - 4 * held..]);
            assert_ne!(f.cvs[4 * held..4 * held + 4], c[4 * held..4 * held + 4]);
        }
        // The tolerance is used up when the curve would go farther without it.
        let f = fair(4, &k, &c, 0.002, 1).unwrap().unwrap();
        assert!(f.moved > 0.0019, "{}", f.moved);
        // A second run goes on from there.
        let again = fair(4, &k, &f.cvs, 0.002, 1).unwrap().unwrap();
        assert!(again.left < 1.0);
    }

    /// The unevenness of a parabola and of a cubic by its formula, at several degrees.
    #[test]
    fn unevenness_is_measured_right() {
        let shape = |order: usize, points: Vec<P3>, k: Vec<f64>| {
            let mut knots = vec![k[0]];
            knots.extend(&k);
            knots.push(k[k.len() - 1]);
            Shape {
                degree: order - 1,
                knots,
                points,
                periodic: false,
            }
        };
        // y = x^2 on 0..1: k = 2/(1+4x^2)^(3/2), so k'(s)^2 ds = 576 x^2 / (1+4x^2)^(11/2) dx.
        let want: f64 = (0..20000)
            .map(|i| {
                let x = (i as f64 + 0.5) / 20000.0;
                let s = 1.0 + 4.0 * x * x;
                576.0 * x * x / (s * s * s * s * s * s.sqrt()) / 20000.0
            })
            .sum();
        let two = vec![[0.; 3], [0.5, 0., 0.], [1., 1., 0.]];
        let three = vec![
            [0.; 3],
            [1. / 3., 0., 0.],
            [2. / 3., 1. / 3., 0.],
            [1., 1., 0.],
        ];
        for s in [
            shape(3, two, vec![0., 0., 1., 1.]),
            shape(4, three, vec![0., 0., 0., 1., 1., 1.]),
        ] {
            assert!(
                (s.unevenness().0 - want).abs() < 1e-6,
                "{want} {}",
                s.unevenness().0
            );
        }
        // Two parabolas that meet with one tangent: their curvatures jump from 2 to -2.
        let k = vec![0., 0., 1., 2., 2.];
        let s = shape(
            3,
            vec![[-1., 1., 0.], [-0.5, 0., 0.], [0.5, 0., 0.], [1., -1., 0.]],
            k,
        );
        let (sum, length) = s.unevenness();
        assert!(
            (sum - 2.0 * want - 16.0 / (0.5 * length)).abs() < 1e-5,
            "{sum}"
        );
    }

    #[test]
    fn what_is_even_stays() {
        let line: Vec<P3> = [0., 1., 1.5, 4., 5., 7.]
            .map(|t| [t, 2. * t, 0.3 * t])
            .into();
        for order in [3, 4, 5] {
            let k = clamped(order, 6);
            assert_eq!(fair(order, &k, &cvs(&line), 0.1, 1), Ok(None), "{order}");
            // Also when nothing could move.
            assert_eq!(fair(order, &k, &cvs(&line), 0.1, 3), Ok(None), "{order}");
        }
        // The least of the measure already: a cubic that is one parabola.
        let k = clamped(4, 4);
        let one = [
            [0.; 3],
            [1. / 3., 0., 0.],
            [2. / 3., 1. / 3., 0.],
            [1., 1., 0.],
        ];
        let f = fair(4, &k, &cvs(&one), 0.1, 1).unwrap();
        assert!(f.is_none_or(|f| f.moved < 1e-12));
    }

    /// Degree 2 has a jump of curvature at every knot; those get smaller. So do higher
    /// degrees, with double knots too.
    #[test]
    fn other_degrees() {
        for order in [3, 5, 6] {
            let k = clamped(order, 10);
            let f = fair(order, &k, &dented(), 0.02, 1).unwrap().unwrap();
            assert!(f.moved <= 0.02 && f.left < 0.8, "{order}: {f:?}");
        }
        let k = [0., 0., 0., 1., 1., 2., 3., 3., 4., 5., 5., 5.];
        let f = fair(4, &k, &dented(), 0.02, 2).unwrap().unwrap();
        assert!(f.moved <= 0.02 && f.left < 0.96, "{}", f.left);
    }

    /// A periodic curve stays periodic, and no place of it is held.
    #[test]
    fn a_ring_stays_periodic() {
        for order in [3, 4] {
            let ring = [
                [4., 0.],
                [3., 3.],
                [0., 4.],
                [-3., 3.1],
                [-4., 0.],
                [-3., -3.],
            ];
            let ring = [&ring[..], &[[0., -4.], [3., -3.]]].concat();
            let p: Vec<P3> = (0..8 + order - 1)
                .map(|i| [ring[i % 8][0], ring[i % 8][1], 1.])
                .collect();
            let k: Vec<f64> = (0..p.len() + order - 2).map(|i| i as f64).collect();
            let c = cvs(&p);
            let f = fair(order, &k, &c, 0.15, 3).unwrap().unwrap();
            assert!(f.moved <= 0.15 && f.left < 0.8, "{f:?}");
            assert_eq!(f.cvs[..4 * (order - 1)], f.cvs[32..]);
            assert_ne!(f.cvs[..4], c[..4]);
            // The seam is a place like any other: with it elsewhere the ring is the same.
            let turned = |c: &[f64]| -> Vec<f64> {
                (0..p.len())
                    .flat_map(|i| c[4 * ((i + 3) % 8)..][..4].to_vec())
                    .collect()
            };
            let g = fair(order, &k, &turned(&c), 0.15, 3).unwrap().unwrap();
            for (x, y) in g.cvs.iter().zip(turned(&f.cvs)) {
                assert!((x - y).abs() < 1e-8, "{order}: {x} {y}");
            }
        }
    }

    /// One weight everywhere is no weight; it stays.
    #[test]
    fn a_common_weight_stays() {
        let (k, c) = (clamped(4, 10), dented());
        let twice: Vec<f64> = c.iter().map(|x| 2.0 * x).collect();
        let (f, g) = (fair(4, &k, &c, 0.02, 1), fair(4, &k, &twice, 0.02, 1));
        let (f, g) = (f.unwrap().unwrap(), g.unwrap().unwrap());
        for (x, y) in f.cvs.iter().zip(&g.cvs) {
            assert!((2.0 * x - y).abs() < 1e-12);
        }
        assert_eq!(g.cvs[23], 2.0);
    }

    #[test]
    fn what_cannot_be_faired_is_refused_by_name() {
        let (k, c) = (clamped(4, 10), dented());
        let no = |order, k: &[f64], c: &[f64], tol, held| fair(order, k, c, tol, held).unwrap_err();
        assert_eq!(no(2, &clamped(2, 10), &c, 0.1, 1), Refusal::Degree);
        let mut w = c.clone();
        w[7] = 1.1;
        assert_eq!(no(4, &k, &w, 0.1, 1), Refusal::Weights);
        w[7] = 0.0;
        assert_eq!(no(4, &k, &w, 0.1, 1), Refusal::Invalid);
        w[7] = f64::NAN;
        assert_eq!(no(4, &k, &w, 0.1, 1), Refusal::Invalid);
        for (at, x) in [(0, -1.0), (11, 9.0)] {
            let mut open = k.clone();
            open[at] = x;
            assert_eq!(no(4, &open, &c, 0.1, 1), Refusal::Unclamped);
        }
        let kink = [0., 0., 0., 1., 2., 2., 2., 3., 4., 5., 5., 5.];
        assert_eq!(no(4, &kink, &c, 0.1, 1), Refusal::Kink);
        assert_eq!(no(4, &clamped(4, 6), &c[..24], 0.1, 3), Refusal::TooFew);
        assert_eq!(no(4, &clamped(4, 5), &c[..20], 0.1, 3), Refusal::TooFew);
        let same = cvs(&[[1.; 3]; 6]);
        assert_eq!(no(4, &clamped(4, 6), &same, 0.1, 1), Refusal::Stops);
        for tol in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(no(4, &k, &c, tol, 1), Refusal::Invalid);
        }
        assert_eq!(no(4, &k[1..], &c, 0.1, 1), Refusal::Invalid);
        assert_eq!(no(4, &k, &c[..39], 0.1, 1), Refusal::Invalid);
        let mut back = k.clone();
        back[4] = 0.5;
        assert_eq!(no(4, &back, &c, 0.1, 1), Refusal::Invalid);
    }
}
