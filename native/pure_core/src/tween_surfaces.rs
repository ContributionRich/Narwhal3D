//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Surfaces between two NURBS surfaces (`TweenSurfaces`, #1217).
//!
//! - The second surface is first laid along the first: of its eight parametrizations (u
//!   and v exchanged, u reversed, v reversed) the one whose points are nearest is used.
//!   That changes no point of it.
//! - [`by_controls`]: two surfaces of the same degrees are given the same knots by exact
//!   knot insertion, and the control points and the weights are interpolated
//!   ([`crate::tween`]). Surface `i` of `n` is the point-by-point blend at `i / (n + 1)`
//!   only when the weights of the two are the same but for one factor
//!   ([`blends_evenly`]).
//! - [`by_samples`]: a grid of points on each surface is interpolated, and each new surface
//!   passes through its grid. Between the points it is an approximation. The degrees are
//!   the first surface's, and the two may differ in degree.
//!
//! OURS: the alignment, the sample grid (even in each surface's own domain) and the limits.
//!
//! Knots are openNURBS's (`order + count - 2` values per direction) and control points are
//! homogeneous, index `(i * count[1] + j) * 4`.

use crate::fit::basis;

/// Knots this close, in a domain of length 1, are one knot.
const SAME: f64 = 1e-9;
/// Most samples in each direction.
pub const MAX_SAMPLES: usize = 200;
/// Most control point values in all the new surfaces together.
const MAX_VALUES: usize = 5_000_000;
/// The grid that decides how the second surface lies along the first.
const ALIGN: usize = 5;

/// A NURBS surface.
#[derive(Clone, Debug, PartialEq)]
pub struct Surface {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// Why there are no surfaces between two.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    Invalid,
    /// No parametrization gives the two the same degrees.
    Degree([[usize; 2]; 2]),
    /// The number of surfaces is 0.
    Number,
    /// Fewer samples than this, or more than [`MAX_SAMPLES`].
    Samples(usize),
    TooLarge,
}

impl Surface {
    fn valid(&self) -> bool {
        (0..2).all(|d| {
            let (o, n, k) = (self.order[d], self.count[d], &self.knots[d]);
            o >= 2
                && n >= o
                && k.len() == o + n - 2
                && k.iter().all(|x| x.is_finite())
                && k.windows(2).all(|w| w[0] <= w[1])
                && k[o - 2] < k[n - 1]
        }) && self.cvs.len() == self.count[0] * self.count[1] * 4
            && self.cvs.iter().all(|x| x.is_finite())
            && self.cvs.chunks_exact(4).all(|p| {
                if self.rational {
                    p[3] > 0.0
                } else {
                    p[3] == 1.0
                }
            })
    }

    /// Both domains moved to `[0, 1]`.
    fn unit(&self) -> Self {
        let mut s = self.clone();
        for d in 0..2 {
            let (a, b) = (s.knots[d][s.order[d] - 2], s.knots[d][s.count[d] - 1]);
            for k in &mut s.knots[d] {
                // A knot next to an end is that end.
                *k = match (*k - a) / (b - a) {
                    x if x.abs() <= SAME => 0.0,
                    x if (x - 1.0).abs() <= SAME => 1.0,
                    x => x,
                };
            }
        }
        s
    }

    /// u and v exchanged.
    fn exchanged(&self) -> Self {
        let [n, m] = self.count;
        let at = |j: usize, i: usize| (i * m + j) * 4;
        Self {
            order: [self.order[1], self.order[0]],
            count: [m, n],
            knots: [self.knots[1].clone(), self.knots[0].clone()],
            cvs: (0..m)
                .flat_map(|j| (0..n).map(move |i| at(j, i)))
                .flat_map(|k| self.cvs[k..k + 4].iter().copied())
                .collect(),
            rational: self.rational,
        }
    }

    /// u running the other way (the domain is `[0, 1]`).
    fn reversed_u(&self) -> Self {
        let mut s = self.clone();
        s.knots[0] = self.knots[0].iter().rev().map(|k| 1.0 - k).collect();
        s.cvs = self
            .cvs
            .chunks_exact(self.count[1] * 4)
            .rev()
            .flatten()
            .copied()
            .collect();
        s
    }

    fn reversed_v(&self) -> Self {
        self.exchanged().reversed_u().exchanged()
    }

    /// The points at `rows[0]` x `rows[1]` even parameters, u first.
    fn grid(&self, rows: usize) -> Vec<[f64; 3]> {
        let of = |d: usize| -> Vec<Vec<f64>> {
            let full = full(&self.knots[d]);
            (0..rows)
                .map(|i| basis(&full, self.order[d] - 1, even(i, rows), self.count[d]))
                .collect()
        };
        let (bu, bv) = (of(0), of(1));
        let mut out = Vec::with_capacity(rows * rows);
        for u in &bu {
            // The curve at this u.
            let mut row = vec![0.0; self.count[1] * 4];
            for (w, cvs) in u.iter().zip(self.cvs.chunks_exact(row.len())) {
                if *w != 0.0 {
                    row.iter_mut().zip(cvs).for_each(|(r, c)| *r += w * c);
                }
            }
            for v in &bv {
                let mut h = [0.0; 4];
                for (w, c) in v.iter().zip(row.chunks_exact(4)) {
                    (0..4).for_each(|k| h[k] += w * c[k]);
                }
                out.push([h[0] / h[3], h[1] / h[3], h[2] / h[3]]);
            }
        }
        out
    }

    /// The knot `x` inserted once in u; no point moves.
    fn insert_u(&mut self, x: f64) {
        let (p, row) = (self.order[0] - 1, self.count[1] * 4);
        let f = full(&self.knots[0]);
        let k = (p..self.count[0]).rev().find(|&k| f[k] <= x).unwrap_or(p);
        let mut cvs = Vec::with_capacity(self.cvs.len() + row);
        for i in 0..=self.count[0] {
            let of = |i: usize| &self.cvs[i * row..(i + 1) * row];
            if i + p <= k {
                cvs.extend_from_slice(of(i));
            } else if i > k {
                cvs.extend_from_slice(of(i - 1));
            } else {
                let t = (x - f[i]) / (f[i + p] - f[i]);
                let (a, b) = (of(i - 1), of(i));
                cvs.extend(a.iter().zip(b).map(|(a, b)| (1.0 - t) * a + t * b));
            }
        }
        self.cvs = cvs;
        self.count[0] += 1;
        self.knots[0].insert(k, x);
    }

    /// The start of u as a full knot, and nothing before it.
    fn clamp_start_u(&mut self) {
        let p = self.order[0] - 1;
        while self.knots[0].iter().filter(|k| **k == 0.0).count() < p {
            self.insert_u(0.0);
        }
        let last = self.knots[0].iter().rposition(|k| *k == 0.0).unwrap_or(p);
        let drop = last + 1 - p;
        self.knots[0].drain(..drop);
        self.cvs.drain(..drop * self.count[1] * 4);
        self.count[0] -= drop;
    }

    fn clamp_u(&mut self) {
        self.clamp_start_u();
        *self = self.reversed_u();
        self.clamp_start_u();
        *self = self.reversed_u();
    }
}

/// The knots with the first and last repeated, as [`basis`] takes them.
fn full(knots: &[f64]) -> Vec<f64> {
    let mut f = Vec::with_capacity(knots.len() + 2);
    f.push(knots[0]);
    f.extend_from_slice(knots);
    f.push(knots[knots.len() - 1]);
    f
}

fn even(i: usize, n: usize) -> f64 {
    i as f64 / (n - 1) as f64
}

/// `b` parametrized so that its points are nearest those of `a`, among the ways that
/// `admit` takes. The way it is wins a tie.
fn aligned(a: &Surface, b: &Surface, admit: impl Fn(&Surface) -> bool) -> Option<Surface> {
    let there = a.grid(ALIGN);
    let mut best: Option<(f64, Surface)> = None;
    for way in 0..8 {
        let mut s = if way & 4 == 0 {
            b.clone()
        } else {
            b.exchanged()
        };
        if way & 1 != 0 {
            s = s.reversed_u();
        }
        if way & 2 != 0 {
            s = s.reversed_v();
        }
        if !admit(&s) {
            continue;
        }
        let far: f64 = s
            .grid(ALIGN)
            .iter()
            .zip(&there)
            .flat_map(|(p, q)| (0..3).map(move |k| (p[k] - q[k]) * (p[k] - q[k])))
            .sum();
        if best.as_ref().is_none_or(|b| far < b.0 * (1.0 - 1e-9)) {
            best = Some((far, s));
        }
    }
    best.map(|b| b.1)
}

/// The knots inside `(0, 1)`, each with the number of times it is there.
fn inside(knots: &[f64]) -> Vec<(f64, usize)> {
    let mut out: Vec<(f64, usize)> = Vec::new();
    for &k in knots.iter().filter(|k| **k > 0.0 && **k < 1.0) {
        match out.last_mut() {
            Some(l) if k - l.0 <= SAME => l.1 += 1,
            _ => out.push((k, 1)),
        }
    }
    out
}

fn same_knots(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= SAME)
}

/// The same u knots for both, by knot insertion.
fn match_u(a: &mut Surface, b: &mut Surface) {
    if same_knots(&a.knots[0], &b.knots[0]) {
        return;
    }
    a.clamp_u();
    b.clamp_u();
    let (ka, kb) = (inside(&a.knots[0]), inside(&b.knots[0]));
    let fill = |s: &mut Surface, own: &[(f64, usize)], other: &[(f64, usize)]| {
        for &(x, n) in other {
            let (at, have) = own
                .iter()
                .find(|o| (o.0 - x).abs() <= SAME)
                .map_or((x, 0), |o| *o);
            (have..n).for_each(|_| s.insert_u(at));
        }
    };
    fill(a, &ka, &kb);
    fill(b, &kb, &ka);
}

fn ready(a: &Surface, b: &Surface, number: usize) -> Result<(Surface, Surface), Refused> {
    if number == 0 {
        return Err(Refused::Number);
    }
    if !a.valid() || !b.valid() {
        return Err(Refused::Invalid);
    }
    Ok((a.unit(), b.unit()))
}

fn small_enough(values: usize, number: usize) -> Result<(), Refused> {
    match values.checked_mul(number) {
        Some(n) if n <= MAX_VALUES => Ok(()),
        _ => Err(Refused::TooLarge),
    }
}

/// The two on `[0, 1]`, the second along the first, with the same knots.
fn matched(a: &Surface, b: &Surface, number: usize) -> Result<(Surface, Surface), Refused> {
    let (mut a, b) = ready(a, b, number)?;
    let degrees = [a.order, b.order].map(|o| o.map(|o| o - 1));
    let mut b = aligned(&a, &b, |b| b.order == a.order).ok_or(Refused::Degree(degrees))?;
    match_u(&mut a, &mut b);
    (a, b) = (a.exchanged(), b.exchanged());
    match_u(&mut a, &mut b);
    (a, b) = (a.exchanged(), b.exchanged());
    if a.count != b.count {
        return Err(Refused::Invalid);
    }
    Ok((a, b))
}

/// Whether [`by_controls`] gives the point-by-point blend of `a` and `b`: each weight of the
/// one is the same multiple of the other's.
pub fn blends_evenly(a: &Surface, b: &Surface) -> Result<bool, Refused> {
    let (a, b) = matched(a, b, 1)?;
    let mut weights = a.cvs.chunks_exact(4).zip(b.cvs.chunks_exact(4));
    let first = a.cvs[3] / b.cvs[3];
    Ok(weights.all(|(p, q)| (p[3] / q[3] / first - 1.0).abs() <= SAME))
}

/// `number` surfaces between `a` and `b` by their control points and weights, on the domain
/// `[0, 1]`.
pub fn by_controls(a: &Surface, b: &Surface, number: usize) -> Result<Vec<Surface>, Refused> {
    let (a, b) = matched(a, b, number)?;
    small_enough(a.cvs.len(), number)?;
    let mut cvs = vec![0.0; a.cvs.len() * number];
    let mut written = 0u64;
    // SAFETY: both inputs hold `cvs.len() / 4` control points and the output `number` times
    // as many.
    let code = unsafe {
        crate::tween::narwhal_pure_core_tween_plan_v1(
            a.cvs.as_ptr(),
            b.cvs.as_ptr(),
            a.cvs.len() / 4,
            number,
            0,
            u32::from(a.rational) | u32::from(b.rational) << 1,
            cvs.as_mut_ptr(),
            cvs.len(),
            &mut written,
        )
    };
    if code != 0 || written as usize != cvs.len() {
        return Err(Refused::Invalid);
    }
    let rational = a.rational || b.rational;
    Ok(cvs
        .chunks_exact(a.cvs.len())
        .map(|cvs| Surface {
            cvs: cvs.to_vec(),
            rational,
            ..a.clone()
        })
        .collect())
}

/// `number` surfaces between `a` and `b` through `samples` x `samples` points each.
pub fn by_samples(
    a: &Surface,
    b: &Surface,
    number: usize,
    samples: usize,
) -> Result<Vec<Surface>, Refused> {
    let (a, b) = ready(a, b, number)?;
    let least = a.order[0].max(a.order[1]);
    if samples < least || samples > MAX_SAMPLES {
        return Err(Refused::Samples(least));
    }
    small_enough(samples * samples * 4, number)?;
    let b = aligned(&a, &b, |_| true).ok_or(Refused::Invalid)?;
    let (from, to) = (a.grid(samples), b.grid(samples));
    let through = [0, 1].map(|d| Through::new(a.order[d], samples));
    let [Some(u), Some(v)] = &through else {
        return Err(Refused::Invalid);
    };
    Ok((1..=number)
        .map(|i| {
            let t = i as f64 / (number + 1) as f64;
            let points: Vec<[f64; 3]> = from
                .iter()
                .zip(&to)
                .map(|(p, q)| [0, 1, 2].map(|k| p[k] + t * (q[k] - p[k])))
                .collect();
            // In v along every row, then in u along every column.
            let across = |rows: &[[f64; 3]], of: &Through| -> Vec<[f64; 3]> {
                let solved: Vec<Vec<[f64; 3]>> =
                    rows.chunks_exact(samples).map(|r| of.controls(r)).collect();
                (0..samples)
                    .flat_map(|j| solved.iter().map(move |r| r[j]))
                    .collect()
            };
            let cvs = across(&across(&points, v), u);
            Surface {
                order: a.order,
                count: [samples; 2],
                knots: [u.knots.clone(), v.knots.clone()],
                cvs: cvs.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
                rational: false,
            }
        })
        .collect())
}

/// The curve of one order through as many points as control points, at even parameters.
struct Through {
    knots: Vec<f64>,
    /// The inverse of the basis matrix, by rows.
    inverse: Vec<Vec<f64>>,
}

impl Through {
    fn new(order: usize, n: usize) -> Option<Self> {
        let p = order - 1;
        let mut knots = vec![0.0; p];
        knots.extend((1..n - p).map(|j| (j..j + p).map(|i| even(i, n)).sum::<f64>() / p as f64));
        knots.extend(vec![1.0; p]);
        let f = full(&knots);
        // Gauss-Jordan with row pivoting on [basis | identity].
        let mut m: Vec<Vec<f64>> = (0..n)
            .map(|i| {
                let mut row = basis(&f, p, even(i, n), n);
                row.extend((0..n).map(|j| f64::from(u8::from(i == j))));
                row
            })
            .collect();
        for c in 0..n {
            let r = (c..n).max_by(|&x, &y| m[x][c].abs().total_cmp(&m[y][c].abs()))?;
            if m[r][c].abs() < 1e-12 {
                return None;
            }
            m.swap(c, r);
            let by = m[c][c];
            m[c].iter_mut().for_each(|x| *x /= by);
            let row = m[c].clone();
            for (r, other) in m.iter_mut().enumerate() {
                let by = other[c];
                if r != c && by != 0.0 {
                    other.iter_mut().zip(&row).for_each(|(x, y)| *x -= by * y);
                }
            }
        }
        Some(Self {
            knots,
            inverse: m.into_iter().map(|r| r[n..].to_vec()).collect(),
        })
    }

    fn controls(&self, points: &[[f64; 3]]) -> Vec<[f64; 3]> {
        self.inverse
            .iter()
            .map(|row| {
                let mut c = [0.0; 3];
                for (w, p) in row.iter().zip(points) {
                    (0..3).for_each(|k| c[k] += w * p[k]);
                }
                c
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clamped surface with even knots and the height `z` at control point `(i, j)`.
    fn surface(
        order: [usize; 2],
        count: [usize; 2],
        z: impl Fn(usize, usize) -> [f64; 3],
    ) -> Surface {
        let knots = [0, 1].map(|d| {
            let p = order[d] - 1;
            let spans = count[d] - p;
            let mut k = vec![0.0; p];
            k.extend((1..spans).map(|i| i as f64));
            k.extend(vec![spans as f64; p]);
            k
        });
        Surface {
            order,
            count,
            knots,
            cvs: (0..count[0])
                .flat_map(|i| (0..count[1]).map(move |j| (i, j)))
                .flat_map(|(i, j)| {
                    let p = z(i, j);
                    [p[0], p[1], p[2], 1.0]
                })
                .collect(),
            rational: false,
        }
    }

    fn plane(z: f64) -> Surface {
        surface([2, 2], [2, 2], |i, j| [4.0 * i as f64, 3.0 * j as f64, z])
    }

    fn bump(n: usize, z: f64) -> Surface {
        surface([4, 3], [n, 4], |i, j| {
            let (x, y) = (i as f64 / (n - 1) as f64, j as f64 / 3.0);
            [6.0 * x, 5.0 * y, z + (i * j % 3) as f64]
        })
    }

    /// A cylinder of radius `r` about z from 0 to `h`: nine rational points around.
    fn cylinder(r: f64, h: f64) -> Surface {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let ring = [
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
        Surface {
            order: [3, 2],
            count: [9, 2],
            knots: [vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], vec![0., h]],
            cvs: ring
                .iter()
                .enumerate()
                .flat_map(|(i, p)| {
                    let w = if i % 2 == 0 { 1.0 } else { w };
                    [0.0, h].map(|z| [r * p[0] * w, r * p[1] * w, z * w, w])
                })
                .flatten()
                .collect(),
            rational: true,
        }
    }

    fn near(a: &[[f64; 3]], b: &[[f64; 3]], by: f64) -> bool {
        a.len() == b.len()
            && a.iter()
                .flatten()
                .zip(b.iter().flatten())
                .all(|(x, y)| (x - y).abs() < by)
    }

    /// The blend of the two grids at `t`.
    fn between(a: &Surface, b: &Surface, t: f64) -> Vec<[f64; 3]> {
        let (a, b) = (a.unit().grid(9), b.unit().grid(9));
        a.iter()
            .zip(&b)
            .map(|(p, q)| [0, 1, 2].map(|k| (1.0 - t) * p[k] + t * q[k]))
            .collect()
    }

    #[test]
    fn three_planes_at_quarter_distances() {
        for made in [
            by_controls(&plane(0.0), &plane(8.0), 3).unwrap(),
            by_samples(&plane(0.0), &plane(8.0), 3, 5).unwrap(),
        ] {
            assert_eq!(made.len(), 3);
            for (s, z) in made.iter().zip([2.0, 4.0, 6.0]) {
                assert_eq!(s.order, [2, 2]);
                assert!(s.valid());
                assert!(near(&s.grid(9), &plane(z).unit().grid(9), 1e-12), "{z}");
            }
        }
        assert_eq!(
            by_controls(&plane(0.), &plane(8.), 1).unwrap()[0].count,
            [2, 2]
        );
    }

    #[test]
    fn the_second_surface_is_laid_along_the_first() {
        let (a, b) = (bump(6, 0.0), bump(6, 9.0));
        let straight = by_controls(&a, &b, 2).unwrap();
        let unit = b.unit();
        for other in [
            unit.reversed_u(),
            unit.reversed_v(),
            unit.exchanged(),
            unit.exchanged().reversed_v().reversed_u(),
        ] {
            let made = by_controls(&a, &other, 2).unwrap();
            for (m, s) in made.iter().zip(&straight) {
                assert_eq!(m.order, [4, 3]);
                assert!(near(&m.grid(9), &s.grid(9), 1e-12));
            }
            let made = by_samples(&a, &other, 1, 12).unwrap();
            assert_eq!(made[0].order, [4, 3]);
            assert!(near(
                &made[0].grid(12),
                &by_samples(&a, &b, 1, 12).unwrap()[0].grid(12),
                1e-9
            ));
        }
        // A closed surface that runs the other way has the same corners.
        let made =
            by_controls(&cylinder(1., 5.), &cylinder(3., 5.).unit().reversed_u(), 1).unwrap();
        for p in made[0].grid(9) {
            assert!(
                ((p[0] * p[0] + p[1] * p[1]).sqrt() - 2.0).abs() < 1e-12,
                "{p:?}"
            );
        }
    }

    #[test]
    fn unlike_knots_are_matched_exactly() {
        let (a, b) = (bump(5, 0.0), bump(8, 9.0));
        let made = by_controls(&a, &b, 3).unwrap();
        assert_eq!(made.len(), 3);
        for (i, s) in made.iter().enumerate() {
            assert!(s.valid());
            // Spans at halves and at fifths: one and four knots inside.
            assert_eq!((s.order, s.count), ([4, 3], [9, 4]));
            assert!(near(
                &s.grid(9),
                &between(&a, &b, (i + 1) as f64 / 4.0),
                1e-12
            ));
        }
        // A knot that both have is counted once, as often as either has it.
        let mut twice = bump(5, 0.0).unit();
        twice.insert_u(0.5);
        let made = by_controls(&twice, &bump(5, 9.0), 1).unwrap();
        assert_eq!(made[0].count, [6, 4]);
        assert!(near(
            &made[0].grid(9),
            &between(&bump(5, 0.0), &bump(5, 9.0), 0.5),
            1e-12
        ));
        let made = by_controls(&bump(5, 9.0), &twice, 1).unwrap();
        assert_eq!(made[0].count, [6, 4]);
    }

    #[test]
    fn a_periodic_surface_is_clamped_only_when_it_has_to_be() {
        // Six points around with three repeated, and one knot after another.
        let ring = |r: f64| {
            let p = [
                [2., 0.],
                [1., 2.],
                [-1., 2.],
                [-2., 0.],
                [-1., -2.],
                [1., -2.],
            ];
            Surface {
                knots: [(0..11).map(f64::from).collect(), vec![0., 1.]],
                ..surface([4, 2], [9, 2], |i, j| {
                    [r * p[i % 6][0], r * p[i % 6][1], 4.0 * j as f64]
                })
            }
        };
        let (a, b) = (ring(1.0), ring(3.0));
        let same = by_controls(&a, &b, 1).unwrap();
        assert_eq!(same[0].count, [9, 2]);
        assert!(same[0].knots[0][0] < 0.0, "still periodic");
        assert!(near(&same[0].grid(9), &between(&a, &b, 0.5), 1e-12));
        let mut other = b.unit();
        other.insert_u(0.3);
        let made = by_controls(&a, &other, 1).unwrap();
        assert!(made[0].valid());
        assert_eq!(made[0].knots[0][..4], [0., 0., 0., made[0].knots[0][3]]);
        assert_eq!(made[0].knots[0][made[0].knots[0].len() - 3..], [1.; 3]);
        assert_eq!(made[0].count, [10, 2]);
        assert!(near(&made[0].grid(9), &between(&a, &b, 0.5), 1e-12));
    }

    #[test]
    fn samples_pass_through_the_blended_points() {
        let (a, b) = (bump(5, 0.0), cylinder(4.0, 5.0));
        // Degrees 3 x 2 and 2 x 1: only by samples.
        assert_eq!(
            by_controls(&a, &b, 1),
            Err(Refused::Degree([[3, 2], [2, 1]]))
        );
        let made = by_samples(&a, &b, 2, 9).unwrap();
        assert_eq!(
            (made.len(), made[0].order, made[0].count),
            (2, [4, 3], [9, 9])
        );
        let b = aligned(&a.unit(), &b.unit(), |_| true).unwrap();
        for (i, s) in made.iter().enumerate() {
            assert!(s.valid());
            assert!(near(
                &s.grid(9),
                &between(&a, &b, (i + 1) as f64 / 3.0),
                1e-10
            ));
        }
        // As many samples as the degree needs.
        assert_eq!(by_samples(&a, &b, 1, 4).unwrap()[0].count, [4, 4]);
        assert_eq!(by_samples(&a, &b, 1, 3), Err(Refused::Samples(4)));
        assert_eq!(by_samples(&a, &b, 1, 201), Err(Refused::Samples(4)));
    }

    #[test]
    fn a_rational_surface_keeps_its_weights() {
        let made = by_controls(&cylinder(1.0, 5.0), &cylinder(3.0, 9.0), 1).unwrap();
        assert!(made[0].rational);
        assert_eq!(made[0].cvs[2 * 4 + 3], std::f64::consts::FRAC_1_SQRT_2);
        for p in made[0].grid(9) {
            assert!(((p[0] * p[0] + p[1] * p[1]).sqrt() - 2.0).abs() < 1e-12 && p[2] < 7.0 + 1e-12);
        }
    }

    /// The blend is even exactly when the weights agree but for a factor; the core says so.
    #[test]
    fn unlike_weights_do_not_blend_evenly() {
        // One flat sheet, curved in u only by its parameter: the middle weight is `w`.
        let sheet = |z: f64, w: f64, all: f64| Surface {
            rational: true,
            cvs: surface([3, 2], [3, 2], |i, j| [3.0 * i as f64, 2.0 * j as f64, z])
                .cvs
                .chunks_exact(4)
                .enumerate()
                .flat_map(|(k, p)| {
                    let w = if k / 2 == 1 { w * all } else { all };
                    [p[0] * w, p[1] * w, p[2] * w, w]
                })
                .collect(),
            ..surface([3, 2], [3, 2], |_, _| [0.0; 3])
        };
        let plain = |z: f64| surface([3, 2], [3, 2], |i, j| [3.0 * i as f64, 2.0 * j as f64, z]);
        // Knots of its own, so that weights are compared after the insertion.
        let mut cut = sheet(8.0, 0.5, 1.0);
        cut.insert_u(0.25);
        for (a, b, even) in [
            (plain(0.0), plain(8.0), true),
            (sheet(0.0, 0.5, 1.0), sheet(8.0, 0.5, 1.0), true),
            (sheet(0.0, 0.5, 1.0), sheet(8.0, 0.5, 4.0), true),
            (sheet(0.0, 0.5, 1.0), cut, true),
            (plain(0.0), sheet(8.0, 1.0, 2.0), true),
            (plain(0.0), sheet(8.0, 0.5, 1.0), false),
            (sheet(0.0, 0.5, 1.0), plain(8.0), false),
            (sheet(0.0, 2.0, 1.0), sheet(8.0, 0.5, 1.0), false),
        ] {
            assert_eq!(blends_evenly(&a, &b), Ok(even));
            let made = by_controls(&a, &b, 3).unwrap();
            assert_eq!(near(&made[0].grid(9), &between(&a, &b, 0.25), 1e-9), even);
        }
        assert!(blends_evenly(&plain(0.0), &plane(1.0)).is_err());
    }

    #[test]
    fn bad_input_is_refused() {
        let a = plane(0.0);
        assert_eq!(by_controls(&a, &a, 0), Err(Refused::Number));
        assert_eq!(by_controls(&a, &a, usize::MAX), Err(Refused::TooLarge));
        assert_eq!(by_samples(&a, &a, 100_000, 10), Err(Refused::TooLarge));
        let broken = [
            Surface {
                count: [3, 2],
                ..a.clone()
            },
            Surface {
                knots: [vec![1., 0.], vec![0., 1.]],
                ..a.clone()
            },
            Surface {
                knots: [vec![0., 0.], vec![0., 1.]],
                ..a.clone()
            },
            Surface {
                cvs: vec![f64::NAN; 16],
                ..a.clone()
            },
            Surface {
                cvs: vec![0.0; 16],
                rational: true,
                ..a.clone()
            },
        ];
        for bad in &broken {
            assert_eq!(by_controls(&a, bad, 1), Err(Refused::Invalid));
            assert_eq!(by_samples(bad, &a, 1, 5), Err(Refused::Invalid));
        }
    }
}
