// SPDX-License-Identifier: GPL-3.0-or-later
//! `FilletSrfToRail` (#1639): the fillet between two surfaces whose one contact curve, the
//! rail, is given.
//!
//! At a point of the rail the ball that touches the first surface there and the second one
//! somewhere has its centre on the first surface's normal, at the distance `r` where the
//! second surface is `r` away too. The arc of a great circle of that ball between the two
//! contacts is tangent to both surfaces: a rational quadratic. The fillet is the surface of
//! these arcs along the rail.
//!
//! Where the first and the last arc joined by straight lines give all of them (two planes and
//! a straight rail: a cylinder or a cone), that is the surface, and it is exact. Else the arcs
//! are interpolated along the rail by a cubic spline that is halved where it is too far from
//! them: an approximation with a measured deviation.
//!
//! `FilletSrfCrv` (#1695) uses the same surface of arcs: its ball rests on a curve and touches
//! one surface, so each arc runs from that contact to the point of the curve.

use crate::detmath::DetMath;

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn along(p: V3, d: V3, s: f64) -> V3 {
    [p[0] + d[0] * s, p[1] + d[1] * s, p[2] + d[2] * s]
}
fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}

/// The arc over one point of the rail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arc {
    pub centre: V3,
    pub radius: f64,
    /// The contact with the first surface (on the rail), where the end tangents meet, and the
    /// contact with the second surface or the curve.
    pub points: [V3; 3],
    /// The weight of the middle point.
    pub weight: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A number or a count makes no sense.
    Invalid,
    /// No ball that touches the first surface at the rail touches the second one.
    Unreachable,
    /// The rail lies on the second surface, or both contacts face each other or coincide.
    Degenerate,
    /// The tolerance would take too many control points.
    TooFine,
}

/// The most steps to a radius, and halvings of an interval that holds it.
const STEPS: usize = 200;

/// How the second surface lies to a ball that depends on one number.
struct Near {
    /// Its distance from the ball, below 0 where it cuts into it, and how that changes.
    gap: f64,
    slope: f64,
    centre: V3,
    /// Its point nearest to the centre and its unit normal there.
    foot: V3,
    normal: V3,
}

/// The first ball from 0 to `most` that touches the surface, and its number. `safe` times the
/// gap is a step that cannot pass it.
fn touching(
    most: f64,
    safe: f64,
    small: f64,
    at: &mut dyn FnMut(f64) -> Result<Near, Refusal>,
) -> Result<(f64, Near), Refusal> {
    let (mut x, mut here) = (0.0, at(0.0)?);
    if here.gap <= 1e3 * small {
        return Err(Refusal::Degenerate);
    }
    for _ in 0..STEPS {
        let g = here.gap;
        if g <= small {
            return Ok((x, here));
        }
        let next = x + (g / -here.slope.min(-1e-9)).max(g * safe);
        if next > most {
            // The safe step alone decides that there is none.
            x += g * safe;
            if x > most {
                return Err(Refusal::Unreachable);
            }
            here = at(x)?;
            continue;
        }
        let there = at(next)?;
        if there.gap >= -small {
            (x, here) = (next, there);
            continue;
        }
        // Past it: between the two, by the chord (halving the end that stays: Illinois).
        let (mut a, mut ga, mut b, mut gb) = (x, g, next, there.gap);
        for _ in 0..STEPS {
            let chord = (a * gb - b * ga) / (gb - ga);
            let m = if chord > a && chord < b {
                chord
            } else {
                0.5 * (a + b)
            };
            if b - a <= small || m <= a || m >= b {
                break;
            }
            let between = at(m)?;
            if between.gap >= 0.0 {
                (a, ga, here) = (m, between.gap, between);
                gb *= 0.5;
                if ga <= small {
                    break;
                }
            } else {
                (b, gb) = (m, between.gap);
                ga *= 0.5;
            }
        }
        return Ok((a, here));
    }
    Err(Refusal::Unreachable)
}

/// The arc of the ball about `centre` from its point `p` to its point `q`.
fn between(centre: V3, radius: f64, p: V3, q: V3) -> Result<Arc, Refusal> {
    let e = sub(p, centre).map(|v| v / radius);
    let f = sub(q, centre).map(|v| v / radius);
    let cosine = dot(e, f);
    if !(-1.0 + 1e-9..=1.0 - 1e-12).contains(&cosine) {
        return Err(Refusal::Degenerate);
    }
    let middle = along(
        centre,
        [e[0] + f[0], e[1] + f[1], e[2] + f[2]],
        radius / (1.0 + cosine),
    );
    Ok(Arc {
        centre,
        radius,
        points: [p, middle, q],
        weight: (0.5 * (1.0 + cosine)).sqrt(),
    })
}

/// Off the end of a surface a ball touches its edge, not its face.
fn on_the_face(near: &Near) -> bool {
    let d = sub(near.foot, near.centre);
    dot(d, near.normal).abs() >= (1.0 - 1e-9) * length(d)
}

/// The arc at the point `p` of the rail with the unit normal `n` of the first surface, on the
/// side the ball lies on. `nearest`: the nearest point of the second surface and its unit
/// normal there. Balls larger than `most` do not count.
pub fn arc(
    p: V3,
    n: V3,
    most: f64,
    nearest: &mut dyn FnMut(V3) -> Option<(V3, V3)>,
) -> Result<Arc, Refusal> {
    // The gap closes by at most twice the step, so half of it is always safe.
    let (r, near) = touching(most, 0.5, 1e-12 * most, &mut |r| {
        let centre = along(p, n, r);
        let (foot, normal) = nearest(centre).ok_or(Refusal::Invalid)?;
        let d = sub(centre, foot);
        Ok(Near {
            gap: length(d) - r,
            slope: dot(d, n) / length(d) - 1.0,
            centre,
            foot,
            normal,
        })
    })?;
    if r <= 0.0 || !on_the_face(&near) {
        return Err(Refusal::Unreachable);
    }
    between(near.centre, r, p, near.foot)
}

/// `FilletSrfCrv` (#1695): the arc of the ball of `radius` that touches a surface and rests
/// on a curve at its point `c`, where the unit tangent is `t`: from the contact with the
/// surface to `c`, in the plane across the curve. `side` 1 or -1: which way round the curve
/// the ball lies. `nearest`: as for [`arc`].
pub fn arc_to_curve(
    c: V3,
    t: V3,
    radius: f64,
    side: f64,
    nearest: &mut dyn FnMut(V3) -> Option<(V3, V3)>,
) -> Result<Arc, Refusal> {
    if !(radius > 0.0 && radius.is_finite()) {
        return Err(Refusal::Invalid);
    }
    let (foot, _) = nearest(c).ok_or(Refusal::Invalid)?;
    let d = sub(foot, c);
    let d = along(d, t, -dot(d, t));
    let l = length(d);
    if l <= 1e-9 * radius {
        return Err(Refusal::Degenerate);
    }
    // Away from the surface, and across.
    let u = d.map(|v| -v / l);
    let v = [
        side * (t[1] * u[2] - t[2] * u[1]),
        side * (t[2] * u[0] - t[0] * u[2]),
        side * (t[0] * u[1] - t[1] * u[0]),
    ];
    let small = 1e-12 * radius.max(length(c));
    // The ball turns about the curve from the far side towards the surface.
    let (_, near) = touching(core::f64::consts::PI, 1.0 / radius, small, &mut |a| {
        let (s, k) = (a.dsin(), a.dcos());
        let centre = along(along(c, u, radius * k), v, radius * s);
        let (foot, normal) = nearest(centre).ok_or(Refusal::Invalid)?;
        let d = sub(centre, foot);
        let turn = radius * (k * dot(d, v) - s * dot(d, u));
        Ok(Near {
            gap: length(d) - radius,
            slope: turn / length(d),
            centre,
            foot,
            normal,
        })
    })?;
    if !on_the_face(&near) {
        return Err(Refusal::Unreachable);
    }
    between(near.centre, radius, near.foot, c)
}

impl Arc {
    /// The point at `s` in `0..=1`.
    pub fn point(&self, s: f64) -> V3 {
        section(
            &[
                self.homogeneous(0),
                self.homogeneous(1),
                self.homogeneous(2),
            ],
            s,
        )
    }

    fn homogeneous(&self, i: usize) -> [f64; 4] {
        let w = if i == 1 { self.weight } else { 1.0 };
        let p = self.points[i];
        [p[0] * w, p[1] * w, p[2] * w, w]
    }
}

fn section(rows: &[[f64; 4]; 3], s: f64) -> V3 {
    let b = [(1.0 - s) * (1.0 - s), 2.0 * s * (1.0 - s), s * s];
    let h: [f64; 4] = std::array::from_fn(|k| (0..3).map(|i| b[i] * rows[i][k]).sum());
    [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
}

/// The surface of the arcs: degree 2 across (knots 0, 0, 1, 1).
#[derive(Clone, Debug, PartialEq)]
pub struct Fillet {
    /// Along the rail: 1 where that is exact, else 3.
    pub degree: usize,
    /// openNURBS knots along the rail, in the rail's own parameter.
    pub knots: Vec<f64>,
    /// `rows[i]`: the homogeneous control points along the rail, `i` 0 at the rail, 1 where
    /// the end tangents meet, 2 at the second surface.
    pub rows: [Vec<[f64; 4]>; 3],
    /// The control points (of the same spline) of the balls' centres.
    pub centres: Vec<V3>,
    /// The largest distance found between the surface and the arcs.
    pub deviation: f64,
}

const DEGREE: usize = 3;
/// Coordinates fitted along the rail: three homogeneous points and the centre.
const WIDTH: usize = 15;
/// The most control points along the rail.
pub const MOST: usize = 500;
/// Where each span is measured, and across the section.
const ALONG: [f64; 4] = [0.1, 0.35, 0.65, 0.9];
const ACROSS: usize = 4;
/// The deviation, relative to the coordinates, of a surface that counts as exact.
const EXACT: f64 = 1e-9;

/// The basis functions at `t` in the span that starts at knot `k` (full knots).
fn basis(knots: &[f64], k: usize, t: f64) -> [f64; DEGREE + 1] {
    let mut n = [0.0; DEGREE + 1];
    n[0] = 1.0;
    for j in 1..=DEGREE {
        let mut saved = 0.0;
        for r in 0..j {
            let (right, left) = (knots[k + r + 1] - t, t - knots[k + 1 + r - j]);
            let v = n[r] / (right + left);
            n[r] = saved + right * v;
            saved = left * v;
        }
        n[j] = saved;
    }
    n
}

fn span(knots: &[f64], count: usize, t: f64) -> usize {
    let k = knots.partition_point(|x| *x <= t);
    k.clamp(DEGREE + 1, count) - 1
}

/// Solves `a x = b` in place; the matrix has entries at most `DEGREE` beside the diagonal
/// and needs no row exchange (interpolation at the averages of the knots).
#[allow(clippy::needless_range_loop)] // one index into two rows of the matrix
fn solve(a: &mut [Vec<f64>], b: &mut [[f64; WIDTH]]) -> Option<()> {
    let n = a.len();
    for i in 0..n {
        let p = a[i][i];
        if p.is_nan() || p.abs() < 1e-14 {
            return None;
        }
        for r in i + 1..n.min(i + DEGREE + 1) {
            let f = a[r][i] / p;
            if f == 0.0 {
                continue;
            }
            for c in i..n.min(i + 2 * DEGREE + 1) {
                a[r][c] -= f * a[i][c];
            }
            for k in 0..WIDTH {
                b[r][k] -= f * b[i][k];
            }
        }
    }
    for i in (0..n).rev() {
        for k in 0..WIDTH {
            let known: f64 = (i + 1..n.min(i + 2 * DEGREE + 1))
                .map(|c| a[i][c] * b[c][k])
                .sum();
            b[i][k] = (b[i][k] - known) / a[i][i];
        }
    }
    Some(())
}

/// The surface between the first and the last arc, if all others lie on it.
fn ruled(
    breaks: &[f64],
    at: &mut dyn FnMut(f64) -> Result<Arc, Refusal>,
) -> Result<Option<Fillet>, Refusal> {
    let (first, last) = (breaks[0], breaks[breaks.len() - 1]);
    let (a, b) = (at(first)?, at(last)?);
    let rows: [Vec<[f64; 4]>; 3] =
        std::array::from_fn(|r| vec![a.homogeneous(r), b.homogeneous(r)]);
    let scale = (a.points.iter().chain(&b.points)).fold(1.0f64, |m, p| m.max(length(*p)));
    let mut deviation = 0.0f64;
    for w in breaks.windows(2) {
        for f in ALONG {
            let t = w[0] + (w[1] - w[0]) * f;
            let s = (t - first) / (last - first);
            let here: [[f64; 4]; 3] = std::array::from_fn(|r| {
                std::array::from_fn(|c| rows[r][0][c] + (rows[r][1][c] - rows[r][0][c]) * s)
            });
            let arc = at(t)?;
            for i in 0..=ACROSS {
                let u = i as f64 / ACROSS as f64;
                deviation = deviation.max(length(sub(section(&here, u), arc.point(u))));
            }
        }
    }
    // As exact as the contacts are known.
    Ok((deviation <= EXACT * scale).then_some(Fillet {
        degree: 1,
        knots: vec![first, last],
        rows,
        centres: vec![a.centre, b.centre],
        deviation,
    }))
}

/// The surface of the arcs `at` over the parameters `breaks` (ascending, the ends and where
/// the rail has knots), within `tolerance` of them.
pub fn surface(
    breaks: &[f64],
    tolerance: f64,
    at: &mut dyn FnMut(f64) -> Result<Arc, Refusal>,
) -> Result<Fillet, Refusal> {
    let ascending = breaks.windows(2).all(|w| w[0] < w[1]);
    if breaks.len() < 2 || !ascending || !breaks.iter().all(|t| t.is_finite()) {
        return Err(Refusal::Invalid);
    }
    if let Some(ruled) = ruled(breaks, at)? {
        return Ok(ruled);
    }
    let mut breaks = breaks.to_vec();
    loop {
        let (first, last) = (breaks[0], breaks[breaks.len() - 1]);
        let mut knots = vec![first; DEGREE];
        knots.extend(&breaks);
        knots.extend([last; DEGREE]);
        let count = knots.len() - DEGREE - 1;
        if count > MOST {
            return Err(Refusal::TooFine);
        }
        let mut a = vec![vec![0.0; count]; count];
        let mut b = vec![[0.0; WIDTH]; count];
        for i in 0..count {
            let mean = knots[i + 1..=i + DEGREE].iter().sum::<f64>() / DEGREE as f64;
            let t = mean.clamp(first, last);
            let k = span(&knots, count, t);
            for (j, v) in basis(&knots, k, t).into_iter().enumerate() {
                a[i][k - DEGREE + j] = v;
            }
            let arc = at(t)?;
            for r in 0..3 {
                b[i][4 * r..4 * r + 4].copy_from_slice(&arc.homogeneous(r));
            }
            b[i][12..].copy_from_slice(&arc.centre);
        }
        solve(&mut a, &mut b).ok_or(Refusal::Invalid)?;
        let mut deviation = 0.0f64;
        let mut finer = Vec::with_capacity(2 * breaks.len());
        for w in breaks.windows(2) {
            let mut worst = 0.0f64;
            for f in ALONG {
                let t = w[0] + (w[1] - w[0]) * f;
                let k = span(&knots, count, t);
                let n = basis(&knots, k, t);
                let rows: [[f64; 4]; 3] = std::array::from_fn(|r| {
                    std::array::from_fn(|c| {
                        (0..=DEGREE)
                            .map(|j| n[j] * b[k - DEGREE + j][4 * r + c])
                            .sum()
                    })
                });
                let arc = at(t)?;
                for i in 0..=ACROSS {
                    let s = i as f64 / ACROSS as f64;
                    worst = worst.max(length(sub(section(&rows, s), arc.point(s))));
                }
            }
            if !worst.is_finite() {
                return Err(Refusal::Invalid);
            }
            deviation = deviation.max(worst);
            finer.push(w[0]);
            if worst > tolerance {
                finer.push(0.5 * (w[0] + w[1]));
            }
        }
        finer.push(last);
        if finer.len() == breaks.len() {
            let row = |r: usize| {
                b.iter()
                    .map(move |v| [v[4 * r], v[4 * r + 1], v[4 * r + 2], v[4 * r + 3]])
            };
            return Ok(Fillet {
                degree: DEGREE,
                centres: b.iter().map(|v| [v[12], v[13], v[14]]).collect(),
                knots: knots[1..knots.len() - 1].to_vec(),
                rows: std::array::from_fn(|r| row(r).collect()),
                deviation,
            });
        }
        if finer.windows(2).any(|w| w[0] >= w[1]) {
            return Err(Refusal::TooFine);
        }
        breaks = finer;
    }
}
