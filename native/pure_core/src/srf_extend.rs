// SPDX-License-Identifier: GPL-3.0-or-later
//! An untrimmed surface made longer at one edge (`ExtendSrf`, #1213).
//!
//! - `Smooth` carries the last polynomial (or rational) piece on past its end. The added part
//!   lies on the same algebraic surface: a cylinder stays that cylinder, and every derivative
//!   agrees at the edge.
//! - `Line` goes straight on along the tangent that leaves the surface at each point of the
//!   edge.
//!
//! Both are exact NURBS; nothing is fitted or sampled, and the control points of the original
//! part stay as they are.
//!
//! OURS: the length is measured from the middle of the edge, along the added part, because
//! the curves that leave one edge differ in length on most surfaces. Knots are openNURBS's
//! (`order + count - 2` values), control points homogeneous `(x*w, y*w, z*w, w)`.

use crate::arclength::nurbs_curve_length;
use crate::curvex::Curve as Clamping;
use crate::nearest::Nurbs;

type H = [f64; 4];

/// Points this close, times the size of the coordinates when that is above 1, are one point.
const SAME: f64 = 1e-12;
/// The largest error of the length made, as a part of it.
const LENGTH_ERROR: f64 = 1e-9;
/// The parameter length is doubled this often at most, and then narrowed in this many steps.
const LONGEST: u32 = 24;
const STEPS: u32 = 100;

/// An untrimmed surface; control point `(i, j)` starts at `(i * count[1] + j) * 4`.
#[derive(Clone, Debug, PartialEq)]
pub struct Surface {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
    pub rational: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Style {
    #[default]
    Smooth,
    Line,
}

/// Which point of the edge is pulled (#1619): the middle extends the whole edge by the
/// same length; a corner extends by that length at the corner and linearly less across
/// the edge, to nothing at the opposite corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pull {
    #[default]
    Middle,
    /// The corner where the other direction's parameter starts.
    CornerStart,
    /// The corner where the other direction's parameter ends.
    CornerEnd,
}

impl Pull {
    /// The length at a column whose normalised position across the edge is `s` (0 at the
    /// first column, 1 at the last), when `by` is pulled at the chosen point.
    fn at(self, s: f64, by: f64) -> f64 {
        match self {
            Pull::Middle => by,
            Pull::CornerStart => by * (1.0 - s),
            Pull::CornerEnd => by * s,
        }
    }
}

/// Why there is no extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Data openNURBS would not accept.
    Invalid,
    /// The length is not a number above zero.
    Length,
    /// The surface is closed in this direction, so it has no edge there.
    Closed,
    /// The edge is one point, as at the pole of a sphere.
    Pole,
    /// The surface has no direction at the edge.
    NoDirection,
    /// The added part never gets this long.
    TooFar,
}

/// The surface with the added part, and the added part alone.
#[derive(Clone, Debug, PartialEq)]
pub struct Extended {
    pub whole: Surface,
    pub added: Surface,
}

fn lerp(a: H, b: H, t: f64) -> H {
    [0, 1, 2, 3].map(|k| a[k] + (b[k] - a[k]) * t)
}

fn apart(a: H, b: H) -> f64 {
    let d = [0, 1, 2].map(|k| a[k] / a[3] - b[k] / b[3]);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Rows of control points from one side of the surface to the other.
type Rows = Vec<Vec<H>>;

/// The Bezier strip `b` over 0..1 carried on over 1..1+t: the last points of the levels of
/// de Casteljau's scheme.
fn carried_on(b: &Rows, t: f64) -> Rows {
    let mut level = b.clone();
    let mut out = Vec::with_capacity(b.len());
    while let Some(last) = level.last() {
        out.push(last.clone());
        level = level
            .windows(2)
            .map(|w| {
                (w[0].iter().zip(&w[1]))
                    .map(|(x, y)| lerp(*x, *y, 1.0 + t))
                    .collect()
            })
            .collect();
    }
    out
}

/// The largest weight of the row before the edge, as a part of the weight on the edge.
fn heaviest(b: &Rows) -> f64 {
    let p = b.len() - 1;
    (b[p].iter().zip(&b[p - 1])).fold(0.0, |m, (e, q)| m.max(q[3] / e[3]))
}

/// The part added to the Bezier strip `b` for the parameter length `t`, a Bezier strip too.
/// `None` where a weight would not stay above zero. `most` is [`heaviest`] of the whole strip.
fn part(b: &Rows, style: Style, most: f64, t: f64) -> Option<Rows> {
    let p = b.len() - 1;
    let made: Rows = match style {
        Style::Smooth => carried_on(b, t),
        // Any multiple of the edge may be added to its derivative without a change of the
        // lines; `most` keeps every weight at least what it is on the edge.
        Style::Line => (0..=p)
            .map(|i| {
                let f = t * i as f64;
                let on = |(e, q): (&H, &H)| {
                    [0, 1, 2, 3].map(|k| e[k] + f * ((e[k] - q[k]) + (most - 1.0) * e[k]))
                };
                b[p].iter().zip(&b[p - 1]).map(on).collect()
            })
            .collect(),
    };
    let good = |h: &H| h[3] > 0.0 && h.iter().all(|x| x.is_finite());
    made.iter().flatten().all(good).then_some(made)
}

/// [`part`] with a parameter length per column: each column of the strip is carried on
/// by its own `t`, so the added part tapers across the edge (#1619).
fn part_tapered(b: &Rows, style: Style, most: f64, ts: &[f64]) -> Option<Rows> {
    let cols: Vec<Rows> = (0..b[0].len())
        .map(|j| {
            let column: Rows = b.iter().map(|row| vec![row[j]]).collect();
            part(&column, style, most, ts[j])
        })
        .collect::<Option<Vec<_>>>()?;
    Some(
        (0..b.len())
            .map(|i| cols.iter().map(|c| c[i][0]).collect())
            .collect(),
    )
}

/// Normalised Greville positions of the `count` control columns of one direction:
/// 0 at the first column, 1 at the last.
fn greville(order: usize, knots: &[f64], count: usize) -> Vec<f64> {
    let raw: Vec<f64> = (0..count)
        .map(|j| knots[j..j + order - 1].iter().sum::<f64>() / (order - 1) as f64)
        .collect();
    let (lo, hi) = (raw[0], raw[count - 1]);
    if hi > lo {
        raw.iter().map(|g| (g - lo) / (hi - lo)).collect()
    } else {
        vec![0.0; count]
    }
}

/// The length of a Bezier strip that is one curve.
fn length(b: &Rows) -> Option<f64> {
    let p = b.len() - 1;
    let knots: Vec<f64> = (0..2 * p).map(|k| if k < p { 0.0 } else { 1.0 }).collect();
    let cvs: Vec<f64> = b.iter().flatten().flatten().copied().collect();
    nurbs_curve_length(p + 1, &knots, &cvs, true).ok()
}

/// The parameter length that makes the curve `b` longer by `by`.
fn parameter(b: &Rows, style: Style, most: f64, by: f64) -> Result<f64, Refused> {
    let p = b.len() - 1;
    let (edge, before) = (b[p][0], b[p - 1][0]);
    let speed = p as f64 * apart(edge, before) * before[3] / edge[3];
    let size = (0..3).fold(1.0f64, |m, k| m.max((edge[k] / edge[3]).abs()));
    if apart(edge, before) <= SAME * size {
        return Err(Refused::NoDirection);
    }
    let made = |t: f64| length(&part(b, style, most, t)?).filter(|l| l.is_finite());
    let enough = |l: Option<f64>| l.is_none_or(|l| l >= by);
    // Right at once wherever the speed does not change.
    let (mut low, mut high) = ((0.0, 0.0), (by / speed, made(by / speed)));
    for _ in 0..LONGEST {
        match high.1 {
            Some(l) if l < by * (1.0 - SAME) => (low, high) = ((high.0, l), (2.0 * high.0, None)),
            _ => break,
        }
        high.1 = made(high.0);
    }
    if !enough(high.1.map(|l| l * (1.0 + 2.0 * SAME))) {
        return Err(Refused::TooFar);
    }
    let error = |l: Option<f64>| l.map_or(f64::INFINITY, |l| (l - by).abs());
    let mut best = (high.0, error(high.1));
    for k in 0..STEPS {
        if best.1 <= SAME * by {
            break;
        }
        // Along the chord, and by halves in turn so that it always ends.
        let chord = (high.1.filter(|_| k % 2 == 0))
            .map(|l| low.0 + (high.0 - low.0) * (by - low.1) / (l - low.1));
        let t = chord
            .filter(|t| *t > low.0 && *t < high.0)
            .unwrap_or(low.0 + (high.0 - low.0) / 2.0);
        let l = made(t);
        if error(l) < best.1 {
            best = (t, error(l));
        }
        match l {
            Some(l) if l < by => low = (t, l),
            _ => high = (t, l),
        }
    }
    (best.1 <= LENGTH_ERROR * by)
        .then_some(best.0)
        .ok_or(Refused::TooFar)
}

/// The surface in one of its directions: every column has the same knots.
struct Strip {
    order: usize,
    knots: Vec<f64>,
    rows: Rows,
}

impl Strip {
    /// Turned round, each parameter `t` becoming `about - t`.
    fn reversed(mut self, about: f64) -> Self {
        self.knots = self.knots.iter().rev().map(|k| about - k).collect();
        self.rows.reverse();
        self
    }

    fn each_column(&self, f: impl Fn(Vec<f64>) -> Option<(Vec<f64>, Vec<f64>)>) -> Option<Self> {
        let mut out = Self {
            order: self.order,
            knots: Vec::new(),
            rows: Vec::new(),
        };
        for j in 0..self.rows[0].len() {
            let (knots, cvs) = f(self.rows.iter().flat_map(|r| r[j]).collect())?;
            out.knots = knots;
            out.rows.resize(cvs.len() / 4, Vec::new());
            for (row, h) in out.rows.iter_mut().zip(cvs.chunks_exact(4)) {
                row.push([h[0], h[1], h[2], h[3]]);
            }
        }
        Some(out)
    }

    /// Starting and ending on its first and last row.
    fn clamped(&self) -> Option<Self> {
        self.each_column(|cvs| {
            let mut c = Clamping {
                order: self.order,
                cv_count: cvs.len() / 4,
                rational: true,
                cvs,
                knots: self.knots.clone(),
            };
            c.clamp_ends();
            Some((c.knots, c.cvs))
        })
    }

    fn into_surface(self, like: &Surface, dir: usize) -> Surface {
        let mut s = like.clone();
        s.count[dir] = self.rows.len();
        s.cvs = if dir == 0 {
            self.rows.iter().flatten().flatten().copied().collect()
        } else {
            (0..like.count[0])
                .flat_map(|i| self.rows.iter().flat_map(move |r| r[i]))
                .collect()
        };
        s.knots[dir] = self.knots;
        s
    }
}

/// The surface extended by `by` at the edge where direction `dir` ends (`end` 1) or starts
/// (`end` 0). The parameters of the original part stay.
pub fn extend(
    s: &Surface,
    dir: usize,
    end: usize,
    by: f64,
    style: Style,
) -> Result<Extended, Refused> {
    extend_pulled(s, dir, end, by, style, Pull::Middle)
}

/// [`extend`] pulling one of the edge's three points (#1619): `Pull::Middle` is
/// [`extend`]; a corner pull is full length at that corner, tapering linearly to
/// nothing at the opposite corner (per column, by Greville position across the edge).
pub fn extend_pulled(
    s: &Surface,
    dir: usize,
    end: usize,
    by: f64,
    style: Style,
    pull: Pull,
) -> Result<Extended, Refused> {
    let ok = |d: usize| {
        let (n, order, k) = (s.count[d], s.order[d], &s.knots[d]);
        order >= 2
            && n >= order
            && k.len() == n + order - 2
            && k.windows(2).all(|w| w[0] <= w[1])
            && k[order - 2] < k[n - 1]
    };
    let [m, n] = s.count;
    let points: Vec<H> = (s.cvs.chunks_exact(4))
        .map(|h| [h[0], h[1], h[2], if s.rational { h[3] } else { 1.0 }])
        .collect();
    let good = |h: &H| h[3] > 0.0 && h.iter().all(|x| x.is_finite());
    if !(ok(0) && ok(1)) || points.len() != m * n || !points.iter().all(good) {
        return Err(Refused::Invalid);
    }
    if !(by > 0.0 && by.is_finite()) {
        return Err(Refused::Length);
    }
    let across = s.count[1 - dir];
    let at = |i: usize, j: usize| points[if dir == 0 { i * n + j } else { j * n + i }];
    let strip = Strip {
        order: s.order[dir],
        knots: s.knots[dir].clone(),
        rows: (0..s.count[dir])
            .map(|i| (0..across).map(|j| at(i, j)).collect())
            .collect(),
    };
    let strip = strip.clamped().ok_or(Refused::Invalid)?;
    let about = strip.knots[0] + strip.knots[strip.knots.len() - 1];
    let turned = |s: Strip| if end == 0 { s.reversed(about) } else { s };
    let mut whole = turned(strip);

    let size = (points.iter().flat_map(|h| [0, 1, 2].map(|k| h[k] / h[3])))
        .fold(1.0f64, |m, x| m.max(x.abs()));
    let same = |a: &H, b: &H| apart(*a, *b) <= SAME * size;
    let (first, edge) = (&whole.rows[0], &whole.rows[whole.rows.len() - 1]);
    if edge.iter().all(|h| same(h, &edge[0])) {
        return Err(Refused::Pole);
    }
    if first.iter().zip(edge).all(|(a, b)| same(a, b)) {
        return Err(Refused::Closed);
    }

    // The last piece, as a Bezier strip.
    let p = whole.order - 1;
    let t1 = whole.knots[whole.knots.len() - 1];
    let t0 = *(whole.knots.iter().rev().find(|k| **k < t1)).ok_or(Refused::Invalid)?;
    let last = if t0 > whole.knots[0] {
        whole
            .each_column(|cvs| {
                crate::nurbs_trim::trimmed(whole.order, true, &whole.knots, &cvs, t0, t1)
            })
            .ok_or(Refused::Invalid)?
            .rows
    } else {
        whole.rows.clone()
    };
    let most = heaviest(&last);
    // The parameter length(s): one from the middle of the edge for a middle pull (the
    // measured behavior of `extend`), one per column for a corner pull (#1619).
    let ts: Vec<f64> = match pull {
        Pull::Middle => {
            // The curve that leaves the middle of the edge.
            let (order, knots) = (s.order[1 - dir], &s.knots[1 - dir]);
            let middle = knots[order - 2] + (knots[across - 1] - knots[order - 2]) / 2.0;
            let curve: Option<Rows> = (last.iter())
                .map(|row| {
                    let of = |f: fn(&H) -> [f64; 4]| {
                        let cvs: Vec<f64> = row.iter().flat_map(f).collect();
                        Some(Nurbs::new(order, knots, &cvs, false)?.point(middle))
                    };
                    let [x, y, z] = of(|h| [h[0], h[1], h[2], 1.0])?;
                    let [w, _, _] = of(|h| [h[3], 0.0, 0.0, 1.0])?;
                    Some(vec![[x, y, z, w]])
                })
                .collect();
            let t = parameter(&curve.ok_or(Refused::Invalid)?, style, most, by)?;
            vec![t; across]
        }
        corner => {
            let spots = greville(s.order[1 - dir], &s.knots[1 - dir], across);
            (0..across)
                .map(|j| {
                    let len = corner.at(spots[j], by);
                    if len <= 0.0 {
                        Ok(0.0)
                    } else {
                        let column: Rows = last.iter().map(|row| vec![row[j]]).collect();
                        parameter(&column, style, most, len)
                    }
                })
                .collect::<Result<Vec<f64>, Refused>>()?
        }
    };
    // The added span runs to the furthest column carried on (the middle for a middle
    // pull, the pulled corner otherwise); arc lengths are parameter-invariant.
    let t = ts.iter().copied().fold(0.0f64, f64::max);
    // One knot span, as long as the parameter runs on; its first row is the edge itself.
    let mut rows = part_tapered(&last, style, most, &ts).ok_or(Refused::TooFar)?;
    rows[0] = whole.rows[whole.rows.len() - 1].clone();
    let to = t1 + t * (t1 - t0);
    let added = Strip {
        order: whole.order,
        knots: (0..2 * p).map(|k| if k < p { t1 } else { to }).collect(),
        rows,
    };
    whole.knots.extend(&added.knots[p..]);
    whole.rows.extend_from_slice(&added.rows[1..]);
    Ok(Extended {
        whole: turned(whole).into_surface(s, dir),
        added: turned(added).into_surface(s, dir),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI};

    type P3 = [f64; 3];

    fn surface(order: [usize; 2], knots: [&[f64]; 2], cvs: &[H], rational: bool) -> Surface {
        Surface {
            order,
            count: [0, 1].map(|d| knots[d].len() + 2 - order[d]),
            knots: knots.map(<[f64]>::to_vec),
            cvs: cvs.concat(),
            rational,
        }
    }

    fn control(s: &Surface, i: usize, j: usize) -> P3 {
        let h = &s.cvs[(i * s.count[1] + j) * 4..][..4];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }

    /// Rows `S, Su, Sv` at `(u, v)`.
    fn at(s: &Surface, u: f64, v: f64) -> [P3; 3] {
        let n = s.count[1];
        let point = |u: f64, v: f64| {
            let row = |i: usize| -> H {
                let r = &s.cvs[i * n * 4..(i + 1) * n * 4];
                let xyz: Vec<f64> = r.chunks(4).flat_map(|h| [h[0], h[1], h[2], 1.0]).collect();
                let w: Vec<f64> = r.chunks(4).flat_map(|h| [h[3], 0.0, 0.0, 1.0]).collect();
                let of = |c: &[f64]| {
                    Nurbs::new(s.order[1], &s.knots[1], c, false)
                        .unwrap()
                        .point(v)
                };
                let ([x, y, z], [w, _, _]) = (of(&xyz), of(&w));
                [x, y, z, w]
            };
            let column: Vec<f64> = (0..s.count[0]).flat_map(row).collect();
            let c = Nurbs::new(s.order[0], &s.knots[0], &column, true).unwrap();
            c.point_and_tangent(u)
        };
        let [p, du] = point(u, v);
        let e = 1e-6;
        let (a, b) = (point(u, v - e)[0], point(u, v + e)[0]);
        [p, du, [0, 1, 2].map(|k| (b[k] - a[k]) / (2.0 * e))]
    }

    fn domain(s: &Surface, d: usize) -> [f64; 2] {
        [s.knots[d][s.order[d] - 2], s.knots[d][s.count[d] - 1]]
    }

    fn near(a: P3, b: P3, by: f64) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() <= by)
    }

    fn unit(v: P3) -> P3 {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        v.map(|x| x / l)
    }

    /// A 4 x 3 rectangle at z = 2.
    fn plane() -> Surface {
        let cvs = [
            [0., 0., 2., 1.],
            [0., 3., 2., 1.],
            [4., 0., 2., 1.],
            [4., 3., 2., 1.],
        ];
        surface([2, 2], [&[0., 1.], &[0., 1.]], &cvs, false)
    }

    /// A quarter of a cylinder of radius 2 about the z axis, 5 high.
    fn cylinder() -> Surface {
        let w = FRAC_1_SQRT_2;
        let mut cvs = Vec::new();
        for (x, y, w) in [(2., 0., 1.), (2., 2., w), (0., 2., 1.)] {
            for z in [0., 5.] {
                cvs.push([x * w, y * w, z * w, w]);
            }
        }
        surface([3, 2], [&[0., 0., 1., 1.], &[0., 1.]], &cvs, true)
    }

    /// Two cubic pieces by two quadratic ones, nothing symmetric.
    fn sheet() -> Surface {
        let (u, v) = ([0., 0., 0., 1., 3., 3., 3.], [0., 0., 1., 2., 2.]);
        let mut cvs = Vec::new();
        for i in 0..5 {
            for j in 0..4 {
                let (x, y) = (f64::from(i), f64::from(j));
                cvs.push([
                    x * 2. + 0.3 * y,
                    y * 1.5 - 0.1 * x * x,
                    0.2 * x * y - 0.05 * x * x * x,
                    1.,
                ]);
            }
        }
        surface([4, 3], [&u, &v], &cvs, false)
    }

    fn area(s: &Surface) -> f64 {
        let [a, b, c] =
            [(0, 0), (s.count[0] - 1, 0), (0, s.count[1] - 1)].map(|(i, j)| control(s, i, j));
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    }

    #[test]
    fn a_rectangle_grows_by_the_length_times_the_edge() {
        let s = plane();
        assert_eq!(area(&s), 12.0);
        for style in [Style::Smooth, Style::Line] {
            for (dir, end, edge) in [(0, 0, 3.), (0, 1, 3.), (1, 0, 4.), (1, 1, 4.)] {
                let e = extend(&s, dir, end, 5.0, style).unwrap();
                assert!((area(&e.whole) - 12.0 - 5.0 * edge).abs() < 1e-12);
                assert!((area(&e.added) - 5.0 * edge).abs() < 1e-12);
                assert_eq!(e.whole.count[1 - dir], 2);
                // The original part keeps its parameters.
                let [u, v] = [0.25, 0.75];
                assert!(near(at(&e.whole, u, v)[0], [1.0, 2.25, 2.0], 1e-12));
            }
        }
        let e = extend(&s, 0, 0, 5.0, Style::Smooth).unwrap();
        assert_eq!(e.whole.knots[0], [-1.25, 0.0, 1.0]);
        assert_eq!(control(&e.whole, 0, 1), [-5.0, 3.0, 2.0]);
        assert_eq!(e.added.knots[0], [-1.25, 0.0]);
        assert_eq!(control(&e.added, 1, 1), [0.0, 3.0, 2.0]);
    }

    /// Every point stays on the cylinder and the arc grows by the length.
    #[test]
    fn a_cylinder_stays_a_cylinder() {
        let s = cylinder();
        for (by, end) in [(1.0, 1), (1.0, 0), (PI, 1), (4.5, 1)] {
            let e = extend(&s, 0, end, by, Style::Smooth).unwrap();
            let [u0, u1] = domain(&e.whole, 0);
            for i in 0..=200 {
                let u = u0 + (u1 - u0) * f64::from(i) / 200.0;
                let [p, ..] = at(&e.whole, u, 0.5);
                assert!((p[0].dhypot(p[1]) - 2.0).abs() < 1e-9, "{by}: {p:?}");
                assert!((p[2] - 2.5).abs() < 1e-9);
            }
            // The free end, worked by hand.
            let angle = by / 2.0;
            let (u, a) = if end == 1 {
                (u1, FRAC_PI_2 + angle)
            } else {
                (u0, -angle)
            };
            let want = [2.0 * a.dcos(), 2.0 * a.dsin(), 2.5];
            assert!(near(at(&e.whole, u, 0.5)[0], want, 1e-8), "{by}");
            assert!(e.whole.cvs.chunks(4).all(|h| h[3] > 0.0));
        }
        // The parameter runs to infinity 135 degrees past the edge.
        let far = extend(&s, 0, 1, 4.8, Style::Smooth);
        assert_eq!(far, Err(Refused::TooFar));
    }

    #[test]
    fn a_cylinder_goes_straight_on_with_line() {
        // The tangent plane at x = 0 is y = 2.
        let e = extend(&cylinder(), 0, 1, 30.0, Style::Line).unwrap();
        let [u0, u1] = domain(&e.added, 0);
        for i in 0..=10 {
            let [p, ..] = at(&e.added, u0 + (u1 - u0) * f64::from(i) / 10.0, 0.25);
            assert!((p[1] - 2.0).abs() < 1e-12 && p[0] <= 1e-12, "{p:?}");
        }
        assert!(near(at(&e.whole, u1, 0.25)[0], [-30.0, 2.0, 1.25], 1e-9));
    }

    /// The original part is untouched, and at each point of the edge both sides have one
    /// tangent plane; with `Smooth` the whole tangent agrees, also from the side.
    #[test]
    fn the_added_part_is_tangent_along_the_whole_edge() {
        let mut heavy = sheet();
        heavy.rational = true;
        for (k, h) in heavy.cvs.chunks_exact_mut(4).enumerate() {
            let w = 1.0 + 0.1 * (k * k % 7) as f64;
            h.iter_mut().for_each(|x| *x *= w);
        }
        for s in [sheet(), heavy] {
            for (style, dir, end) in [
                (Style::Smooth, 0, 1),
                (Style::Smooth, 0, 0),
                (Style::Line, 0, 1),
                (Style::Line, 0, 0),
            ] {
                let e = extend(&s, dir, end, 2.0, style).unwrap();
                let edge = domain(&s, 0)[end];
                for j in 1..20 {
                    let v = 0.1 * f64::from(j);
                    for i in 0..=10 {
                        let u = 0.3 * f64::from(i);
                        assert!(near(at(&e.whole, u, v)[0], at(&s, u, v)[0], 1e-12));
                    }
                    let (a, b) = (at(&s, edge, v), at(&e.added, edge, v));
                    assert!(near(a[0], b[0], 1e-12));
                    assert!(near(unit(a[1]), unit(b[1]), 1e-9), "{style:?} {end} {v}");
                    if style == Style::Smooth {
                        assert!(near(a[1], b[1], 1e-9));
                    }
                }
                // As long as asked at the middle of the edge.
                let [u0, u1] = domain(&e.added, 0);
                let points: Vec<P3> = (0..=4000)
                    .map(|i| at(&e.added, u0 + (u1 - u0) * f64::from(i) / 4000.0, 1.0)[0])
                    .collect();
                let length: f64 = (points.windows(2))
                    .map(|w| [0, 1, 2].map(|k| w[1][k] - w[0][k]))
                    .map(|d| (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt())
                    .sum();
                assert!((length - 2.0).abs() < 1e-5, "{length}");
                assert_eq!(e.whole.rational, s.rational);
            }
        }
    }

    /// The other direction gives the same surface with u and v exchanged.
    #[test]
    fn both_directions_are_one() {
        let exchanged = |s: &Surface| {
            let [m, n] = s.count;
            let mut t = s.clone();
            t.order.reverse();
            t.count.reverse();
            t.knots.reverse();
            t.cvs = (0..n)
                .flat_map(|j| (0..m).flat_map(move |i| (0..4).map(move |k| (i * n + j) * 4 + k)))
                .map(|k| s.cvs[k])
                .collect();
            t
        };
        let s = sheet();
        for end in [0, 1] {
            let a = extend(&s, 0, end, 1.5, Style::Smooth).unwrap();
            let b = extend(&exchanged(&s), 1, end, 1.5, Style::Smooth).unwrap();
            assert_eq!(exchanged(&a.whole), b.whole);
            assert_eq!(exchanged(&a.added), b.added);
        }
    }

    /// Knots that go on past the surface's ends: it ends at x = 2, not at the last row.
    #[test]
    fn the_true_edge_is_used() {
        let mut cvs = Vec::new();
        for x in [0., 1., 3., 5.] {
            cvs.extend([[x, 0., 0., 1.], [x, 1., 0., 1.]]);
        }
        let s = surface([3, 2], [&[0., 1., 2., 3., 4.], &[0., 1.]], &cvs, false);
        assert_eq!(at(&s, 3.0, 0.5)[0][0], 4.0);
        let e = extend(&s, 0, 1, 1.0, Style::Line).unwrap();
        let [u0, u1] = domain(&e.whole, 0);
        assert!(near(at(&e.whole, u1, 0.5)[0], [5.0, 0.5, 0.0], 1e-9));
        assert!(near(at(&e.whole, u0, 0.5)[0], [0.5, 0.5, 0.0], 1e-12));
    }

    /// The weights of the added part come to zero before it is long enough: along the whole
    /// edge, and at one end of it only, where the middle would be long enough.
    #[test]
    fn weights_that_run_out_are_refused() {
        let strip = |w: [[f64; 2]; 3]| {
            let mut cvs = Vec::new();
            for (x, w) in w.into_iter().enumerate() {
                for (y, w) in w.into_iter().enumerate() {
                    cvs.push([x as f64 * w, y as f64 * w, 0.0, w]);
                }
            }
            surface([3, 2], [&[0., 0., 1., 1.], &[0., 1.]], &cvs, true)
        };
        let whole = strip([[100., 100.], [2., 2.], [1., 1.]]);
        let end = strip([[1., 1.], [1., 1.], [0.5, 3.]]);
        for (s, near, far) in [(whole, 0.1, 1000.0), (end, 0.1, 0.5)] {
            let made = |by| extend(&s, 0, 1, by, Style::Smooth);
            assert!(made(near).unwrap().whole.cvs.chunks(4).all(|h| h[3] > 0.0));
            assert_eq!(made(far), Err(Refused::TooFar));
        }
    }

    /// A corner pull (#1619): full length at the pulled corner, nothing at the other.
    #[test]
    fn a_corner_pull_tapers_to_nothing_at_the_far_corner() {
        let s = plane();
        // Right edge (u end), pulled at v start: added part is a 5 by 3 triangle
        // (`area` is the corner parallelogram, twice the triangle = 15).
        let e = extend_pulled(&s, 0, 1, 5.0, Style::Smooth, Pull::CornerStart).unwrap();
        assert!((area(&e.added) - 15.0).abs() < 1e-12, "{}", area(&e.added));
        // The pulled corner reaches x = 9; the far corner stays at x = 4.
        assert_eq!(control(&e.whole, 2, 0), [9.0, 0.0, 2.0]);
        assert_eq!(control(&e.whole, 2, 1), [4.0, 3.0, 2.0]);
        // The other corner mirrors it (the corner parallelogram degenerates, so the
        // corner control points are the check here).
        let e = extend_pulled(&s, 0, 1, 5.0, Style::Smooth, Pull::CornerEnd).unwrap();
        assert_eq!(control(&e.whole, 2, 0), [4.0, 0.0, 2.0]);
        assert_eq!(control(&e.whole, 2, 1), [9.0, 3.0, 2.0]);
        // Line agrees on a plane.
        let e = extend_pulled(&s, 0, 1, 5.0, Style::Line, Pull::CornerStart).unwrap();
        assert!((area(&e.added) - 15.0).abs() < 1e-12);
        // A middle pull is `extend` exactly.
        assert_eq!(
            extend_pulled(&s, 0, 1, 5.0, Style::Smooth, Pull::Middle).unwrap(),
            extend(&s, 0, 1, 5.0, Style::Smooth).unwrap()
        );
    }

    /// A corner-pulled cylinder: the pulled and far columns stay exactly on the
    /// cylinder (#1619; between the corners the sheet is pulled through its control
    /// net, which no tapered extension can keep on the cylinder for a degree-1 edge).
    #[test]
    fn a_corner_pulled_cylinder_stays_a_cylinder() {
        let s = cylinder();
        let e = extend_pulled(&s, 0, 1, 1.0, Style::Smooth, Pull::CornerStart).unwrap();
        let [u0, u1] = domain(&e.whole, 0);
        for i in 0..=100 {
            let u = u0 + (u1 - u0) * f64::from(i) / 100.0;
            for v in [0.0, 1.0] {
                let [p, ..] = at(&e.whole, u, v);
                assert!((p[0].dhypot(p[1]) - 2.0).abs() < 1e-9, "{u}: {p:?}");
            }
        }
        // The pulled corner (v = 0) grew by one unit of arc: half a radian past 90 degrees.
        let a = FRAC_PI_2 + 0.5;
        let want = [2.0 * a.dcos(), 2.0 * a.dsin(), 0.0];
        assert!(near(at(&e.whole, u1, 0.0)[0], want, 1e-8));
        // The far corner (v = 1) did not move.
        assert!(near(at(&e.whole, u1, 1.0)[0], [0.0, 2.0, 5.0], 1e-9));
        // G1 at the edge, on the pulled column, between original and added part.
        let edge = domain(&s, 0)[1];
        let (a, b) = (at(&s, edge, 0.0), at(&e.added, edge, 0.0));
        assert!(near(unit(a[1]), unit(b[1]), 1e-9));
        assert!(
            near(a[1], b[1], 1e-9),
            "Smooth: tangent agrees, not only its direction"
        );
    }

    #[test]
    fn what_cannot_be_extended_is_refused() {
        let no = |s: &Surface, dir, by| extend(s, dir, 1, by, Style::Smooth).unwrap_err();
        for by in [0.0, -5.0, f64::NAN, f64::INFINITY] {
            assert_eq!(no(&plane(), 0, by), Refused::Length);
        }
        let mut bad = plane();
        bad.cvs.pop();
        assert_eq!(no(&bad, 0, 1.0), Refused::Invalid);
        // A cone: its tip is one point, and the side toward the base is not.
        let mut cone = plane();
        cone.cvs[8..16].copy_from_slice(&[9., 9., 9., 1., 9., 9., 9., 1.]);
        assert_eq!(no(&cone, 0, 1.0), Refused::Pole);
        assert!(extend(&cone, 0, 0, 1.0, Style::Smooth).is_ok());
        // A tube with a square section, open at the top.
        let ring = [[0., 0.], [1., 0.], [1., 1.], [0., 1.], [0., 0.]];
        let cvs: Vec<H> = ring
            .iter()
            .flat_map(|p| [[p[0], p[1], 0., 1.], [p[0], p[1], 3., 1.]])
            .collect();
        let tube = surface([2, 2], [&[0., 1., 2., 3., 4.], &[0., 1.]], &cvs, false);
        assert_eq!(no(&tube, 0, 1.0), Refused::Closed);
        assert!(extend(&tube, 1, 1, 1.0, Style::Smooth).is_ok());
        // The last two rows are one.
        let row = [[1., 0., 0., 1.], [1., 1., 0., 1.]];
        let cvs = [
            [0., 0., 0., 1.],
            [0., 1., 0., 1.],
            row[0],
            row[1],
            row[0],
            row[1],
        ];
        let still = surface([3, 2], [&[0., 0., 1., 1.], &[0., 1.]], &cvs, false);
        assert_eq!(no(&still, 0, 1.0), Refused::NoDirection);
    }
}
