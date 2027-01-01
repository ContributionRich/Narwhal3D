//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Sweep1 `ClosedSweep` (#55): one surface along a closed rail, through two or more
//! cross-sections and on from the last to the first.
//!
//! Between two sections every control point goes over smoothly (a periodic cubic over the
//! rail's length) in a frame that turns with the rail as little as it can. Where that frame
//! does not come back to itself after one turn, as on a rail that is not flat, the rest is
//! spread evenly over the rail. The surface is a periodic cubic skin through copies placed
//! along the rail, close enough together that it stays within the tolerance of that rule;
//! it passes through the sections themselves.
use crate::arclength::ArcLengthTable;
use crate::detmath::DetMath;
use crate::loft::{closed_skin, STYLE_NORMAL};
use crate::nearest::Nurbs;
use crate::sweep_frames::{cross, dot, freeform_frames, scale, sub, unit, Frame};

type P3 = [f64; 3];

/// Most sections of one sweep.
pub const MAX_SECTIONS: usize = 32;
const FIRST_STATIONS: usize = 24;
const MAX_STATIONS: usize = 768;
/// Two sections this close, as a part of the rail's length, are at one place.
const MIN_GAP: f64 = 1e-3;
/// The largest turn (radians) of the tangent at a knot of a smooth rail.
const MAX_TURN: f64 = 1e-3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refusal {
    /// Too few or too many sections, or data that is not finite or does not fit together.
    Input,
    /// The rail is open.
    Open,
    /// The rail has a corner.
    Corner,
    /// Two sections stand at one place of the rail.
    SamePlace,
    /// The surface stays this far off.
    Tolerance(f64),
}

/// The periodic cubic skin: the layout of `loft::closed_skin`.
#[derive(Clone, Debug, PartialEq)]
pub struct Skin {
    /// Width-major: `width * (stations + 3)` points.
    pub net: Vec<P3>,
    pub knots: Vec<f64>,
    pub stations: usize,
    /// The largest distance from the rule, measured halfway between the stations.
    pub deviation: f64,
}

fn length(a: P3) -> f64 {
    dot(a, a).sqrt()
}

fn corner(rail: &Nurbs<'_>) -> bool {
    let (t0, t1) = rail.domain();
    let step = (t1 - t0) * 1e-9;
    let (_, knots) = rail.degree_and_knots();
    let turns = |before: f64, after: f64| {
        let d = |t| unit(rail.point_and_tangent(t)[1]);
        match (d(before), d(after)) {
            (Some(a), Some(b)) => length(sub(a, b)) > MAX_TURN,
            _ => true,
        }
    };
    turns(t1 - step, t0 + step)
        || knots
            .iter()
            .any(|&k| k > t0 + step && k < t1 - step && turns(k - step, k + step))
}

/// The slopes of the periodic cubic with the values `p` and the gaps `h` (to the next one).
fn periodic_slopes(p: &[P3], h: &[f64]) -> Vec<P3> {
    let n = p.len();
    let mut rows = vec![vec![0.0; n + 3]; n];
    for i in 0..n {
        let (before, after) = ((i + n - 1) % n, (i + 1) % n);
        let (hb, ha) = (h[before], h[i]);
        rows[i][before] += ha;
        rows[i][i] += 2.0 * (ha + hb);
        rows[i][after] += hb;
        for k in 0..3 {
            rows[i][n + k] =
                3.0 * (ha * (p[i][k] - p[before][k]) / hb + hb * (p[after][k] - p[i][k]) / ha);
        }
    }
    // Diagonally dominant: no pivoting is needed.
    for i in 0..n {
        let pivot = rows[i].clone();
        for (_, row) in rows.iter_mut().enumerate().filter(|(j, _)| *j != i) {
            let f = row[i] / pivot[i];
            for (v, p) in row.iter_mut().zip(&pivot) {
                *v -= f * p;
            }
        }
    }
    (0..n)
        .map(|i| [0, 1, 2].map(|k| rows[i][n + k] / rows[i][i]))
        .collect()
}

/// The turn about `z` that takes `a` to `b` (both square to it).
fn turn(a: P3, b: P3, z: P3) -> f64 {
    dot(cross(a, b), z).datan2(dot(a, b))
}

fn place(f: &Frame, q: P3) -> P3 {
    [0, 1, 2].map(|k| f.origin[k] + q[0] * f.x[k] + q[1] * f.y[k] + q[2] * f.z[k])
}

/// The distance of `q` from the periodic cubic column `cvs`, searched from `v`.
fn off_column(cvs: &[f64], knots: &[f64], q: P3, mut v: f64) -> Option<f64> {
    let c = Nurbs::new(4, &knots[1..knots.len() - 1], cvs, false)?;
    let (a, b) = c.domain();
    for _ in 0..4 {
        let [p, d] = c.point_and_tangent(v);
        let dd = dot(d, d);
        if dd <= 0.0 {
            break;
        }
        v = (v + dot(sub(q, p), d) / dd).clamp(a, b);
    }
    Some(length(sub(q, c.point(v))))
}

/// The surface along the closed `rail` through `sections`, one after the other `width`
/// control points each; `at` are their rail parameters. The seam is the section with the
/// lowest parameter.
pub fn closed_sweep(
    rail: &Nurbs<'_>,
    at: &[f64],
    sections: &[P3],
    width: usize,
    tolerance: f64,
) -> Result<Skin, Refusal> {
    let m = at.len();
    let (t0, t1) = rail.domain();
    if !(2..=MAX_SECTIONS).contains(&m)
        || width == 0
        || m.checked_mul(width) != Some(sections.len())
        || !(tolerance.is_finite() && tolerance > 0.0)
        || sections.iter().flatten().any(|v| !v.is_finite())
        || at.iter().any(|t| !(t0..=t1).contains(t))
    {
        return Err(Refusal::Input);
    }
    let (first, last) = (rail.point(t0), rail.point(t1));
    if length(sub(first, last)) > 1e-9 * (1.0 + length(first)) {
        return Err(Refusal::Open);
    }
    if corner(rail) {
        return Err(Refusal::Corner);
    }
    let table = ArcLengthTable::new(rail).ok_or(Refusal::Input)?;
    let total = table.total();
    if !(total.is_finite() && total > 0.0) {
        return Err(Refusal::Input);
    }
    let mut order: Vec<(f64, usize)> = Vec::with_capacity(m);
    for (i, &t) in at.iter().enumerate() {
        order.push((table.length_to(rail, t).ok_or(Refusal::Input)?, i));
    }
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    let gaps: Vec<f64> = (0..m)
        .map(|i| {
            let next = order[(i + 1) % m].0 + if i + 1 == m { total } else { 0.0 };
            next - order[i].0
        })
        .collect();
    if gaps.iter().any(|g| *g < MIN_GAP * total) {
        return Err(Refusal::SamePlace);
    }

    let mut wanted = FIRST_STATIONS;
    loop {
        // Twice the stations: the skin takes every second, the others measure it.
        let mut lengths = Vec::new();
        let mut owner = Vec::with_capacity(m);
        for (i, g) in gaps.iter().enumerate() {
            let parts = 2 * ((wanted as f64 * g / total).ceil() as usize).max(2);
            owner.push(lengths.len());
            lengths.extend((0..parts).map(|k| (i, k as f64 / parts as f64)));
        }
        let count = lengths.len();
        let from_first = |&(i, f): &(usize, f64)| order[i].0 - order[0].0 + f * gaps[i];
        let mut params = Vec::with_capacity(count + 1);
        for l in &lengths {
            let s = (order[0].0 + from_first(l)).rem_euclid(total);
            params.push(table.param_at(rail, s, 1e-12).ok_or(Refusal::Input)?);
        }
        params.push(params[0]);
        let mut frames = freeform_frames(rail, &params).map_err(|_| Refusal::Input)?;
        let end = frames.pop().ok_or(Refusal::Input)?;
        let rest = turn(end.x, frames[0].x, frames[0].z);
        for (f, l) in frames.iter_mut().zip(&lengths) {
            let (s, c) = (rest * from_first(l) / total).dsin_cos();
            let (x, y) = (f.x, f.y);
            f.x = [0, 1, 2].map(|k| c * x[k] + s * y[k]);
            f.y = [0, 1, 2].map(|k| c * y[k] - s * x[k]);
        }
        // The sections as their own frames see them, and the way from each to the next.
        let mut rows = vec![[0.0; 3]; count * width];
        for u in 0..width {
            let local: Vec<P3> = (0..m)
                .map(|i| {
                    let f = &frames[owner[i]];
                    let d = sub(sections[order[i].1 * width + u], f.origin);
                    [dot(d, f.x), dot(d, f.y), dot(d, f.z)]
                })
                .collect();
            let slopes = periodic_slopes(&local, &gaps);
            for (row, &(i, f)) in lengths.iter().enumerate() {
                let next = (i + 1) % m;
                let (a, b) = (f * f * (3.0 - 2.0 * f), f * (1.0 - f));
                let (da, db) = (b * (1.0 - f) * gaps[i], -b * f * gaps[i]);
                let q = [0, 1, 2].map(|k| {
                    (1.0 - a) * local[i][k]
                        + a * local[next][k]
                        + da * slopes[i][k]
                        + db * slopes[next][k]
                });
                rows[row * width + u] = place(&frames[row], q);
            }
        }
        let k = count / 2;
        let taken: Vec<P3> = (0..k)
            .flat_map(|r| rows[2 * r * width..(2 * r + 1) * width].iter().copied())
            .collect();
        let (net, knots) =
            closed_skin(&taken, k, width, STYLE_NORMAL).map_err(|_| Refusal::Input)?;
        let mut deviation = 0.0f64;
        for u in 0..width {
            let cvs: Vec<f64> = net[u * (k + 3)..(u + 1) * (k + 3)]
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect();
            for r in 0..k {
                let v = 0.5 * (knots[r + 3] + knots[r + 4]);
                let off = off_column(&cvs, &knots, rows[(2 * r + 1) * width + u], v)
                    .ok_or(Refusal::Input)?;
                deviation = deviation.max(off);
            }
        }
        if !deviation.is_finite() {
            return Err(Refusal::Input);
        }
        if deviation <= tolerance {
            return Ok(Skin {
                net,
                knots,
                stations: k,
                deviation,
            });
        }
        wanted *= 2;
        if wanted > MAX_STATIONS {
            return Err(Refusal::Tolerance(deviation));
        }
    }
}

/// `p` turned about `axis` (a unit vector) through `origin`: a circle's seam goes to another
/// place of the same circle.
pub fn turned(p: P3, origin: P3, axis: P3, angle: f64) -> P3 {
    let (s, c) = angle.dsin_cos();
    let d = sub(p, origin);
    let (w, along) = (cross(axis, d), scale(axis, dot(axis, d) * (1.0 - c)));
    [0, 1, 2].map(|k| origin[k] + c * d[k] + s * w[k] + along[k])
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f64 = std::f64::consts::FRAC_1_SQRT_2;
    /// The unit circle in four quarters: points and weights.
    const RING: [[f64; 3]; 9] = [
        [1.0, 0.0, 1.0],
        [1.0, 1.0, W],
        [0.0, 1.0, 1.0],
        [-1.0, 1.0, W],
        [-1.0, 0.0, 1.0],
        [-1.0, -1.0, W],
        [0.0, -1.0, 1.0],
        [1.0, -1.0, W],
        [1.0, 0.0, 1.0],
    ];
    const KNOTS: [f64; 10] = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];

    fn ring(center: P3, x: P3, y: P3, r: f64) -> Vec<P3> {
        RING.iter()
            .map(|q| [0, 1, 2].map(|k| center[k] + r * (q[0] * x[k] + q[1] * y[k])))
            .collect()
    }

    fn curve(points: &[P3]) -> Vec<f64> {
        points
            .iter()
            .zip(&RING)
            .flat_map(|(p, q)| [p[0] * q[2], p[1] * q[2], p[2] * q[2], q[2]])
            .collect()
    }

    /// The point of the skin at `u` of the rings and `v`.
    fn at(s: &Skin, u: f64, v: f64) -> P3 {
        let row: Vec<P3> = s
            .net
            .chunks_exact(s.stations + 3)
            .map(|c| {
                let cvs: Vec<f64> = c.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
                Nurbs::new(4, &s.knots[1..s.knots.len() - 1], &cvs, false)
                    .unwrap()
                    .point(v)
            })
            .collect();
        Nurbs::new(3, &KNOTS, &curve(&row), true).unwrap().point(u)
    }

    const X: P3 = [1.0, 0.0, 0.0];
    const Y: P3 = [0.0, 1.0, 0.0];
    const Z: P3 = [0.0, 0.0, 1.0];

    /// Circles of radius 1 and `r` on both sides of a flat ring of radius 10.
    fn on_ring(r: f64) -> Skin {
        let rail = curve(&ring([0.0; 3], X, Y, 10.0));
        let rail = Nurbs::new(3, &KNOTS, &rail, true).unwrap();
        let mut sections = ring([-10.0, 0.0, 0.0], scale(X, -1.0), Z, r);
        sections.extend(ring([10.0, 0.0, 0.0], X, Z, 1.0));
        closed_sweep(&rail, &[2.0, 0.0], &sections, 9, 1e-6).unwrap()
    }

    #[test]
    fn equal_circles_on_a_ring_make_the_torus() {
        let s = on_ring(1.0);
        assert!(s.deviation <= 1e-6, "{}", s.deviation);
        for i in 0..50 {
            let p = at(&s, f64::from(i) * 0.079, f64::from(i) / 50.0);
            let around = length([p[0], p[1], 0.0]) - 10.0;
            let off = length([around, p[2], 0.0]) - 1.0;
            assert!(off.abs() < 1e-6, "{i}: {off}");
        }
    }

    #[test]
    fn the_size_goes_over_evenly_and_both_sections_are_on_it() {
        let s = on_ring(2.0);
        // Seam: the ring at the start of the rail. Halfway: the other one.
        for (v, x, r) in [(0.0, 10.0, 1.0), (0.5, -10.0, 2.0), (1.0, 10.0, 1.0)] {
            for i in 0..8 {
                let p = at(&s, f64::from(i) * 0.5, v);
                assert!(p[1].abs() < 1e-9, "{p:?}");
                let d = length(sub(p, [x, 0.0, 0.0]));
                assert!((d - r).abs() < 1e-9, "{v} {d}");
            }
        }
        // In between it goes over as the periodic cubic does, without a corner at either.
        for k in 0..40 {
            let p = at(&s, 0.0, f64::from(k) / 40.0);
            let f = p[1].datan2(p[0]).abs() / std::f64::consts::PI;
            let r = 11.0 + f * f * (3.0 - 2.0 * f);
            assert!((length(p) - r).abs() < 1e-6, "{k}: {p:?}");
        }
    }

    #[test]
    fn the_size_runs_on_through_a_section() {
        let rail = curve(&ring([0.0; 3], X, Y, 10.0));
        let rail = Nurbs::new(3, &KNOTS, &rail, true).unwrap();
        let sections: Vec<P3> = [
            (X, 1.0),
            (Y, 2.0),
            (scale(X, -1.0), 3.0),
            (scale(Y, -1.0), 2.0),
        ]
        .iter()
        .flat_map(|(out, r)| ring(scale(*out, 10.0), *out, Z, *r))
        .collect();
        let s = closed_sweep(&rail, &[0.0, 1.0, 2.0, 3.0], &sections, 9, 1e-6).unwrap();
        // From 1 to 2 as the periodic cubic, which is at its fastest (1.5) at the second.
        let p = at(&s, 0.0, 0.125);
        let f = p[1].datan2(p[0]) / std::f64::consts::FRAC_PI_2;
        let r = 11.0 + f * f * (3.0 - 2.0 * f) - 1.5 * f * f * (1.0 - f);
        assert!(
            (length(p) - r).abs() < 1e-6 && (r - 11.31).abs() < 0.01,
            "{p:?} {r}"
        );
    }

    #[test]
    fn a_rail_that_is_not_flat_comes_back_to_the_first_section() {
        // Up and down without any symmetry: the least-turning frame does not close.
        let mut points = ring([0.0; 3], X, Y, 10.0);
        for (p, z) in points
            .iter_mut()
            .zip([2.5, 4., 3., 2., -0.5, -3., -1., 1., 2.5])
        {
            p[2] = z;
        }
        let cvs = curve(&points);
        let rail = Nurbs::new(3, &KNOTS, &cvs, true).unwrap();
        let d = unit(rail.point_and_tangent(0.0)[1]).unwrap();
        let side = unit(cross(d, X)).unwrap();
        let (a, b) = (points[0], points[4]);
        let mut sections = ring(a, X, side, 1.0);
        sections.extend(ring(b, X, side, 1.0));
        // The corner test passes: the quarters of this rail are smooth.
        let s = closed_sweep(&rail, &[0.0, 2.0], &sections, 9, 1e-5).unwrap();
        for i in 0..9 {
            let u = f64::from(i) * 0.5;
            let (p, q) = (at(&s, u, 0.0), at(&s, u, 1.0));
            assert!(length(sub(p, q)) < 1e-9, "{p:?} {q:?}");
            assert!((length(sub(p, a)) - 1.0).abs() < 1e-9, "{p:?}");
            // No sudden turn where the ends meet.
            let (e, f) = (at(&s, u, 2e-4), at(&s, u, 1.0 - 2e-4));
            let bend = length(sub(sub(e, p), sub(p, f)));
            assert!(bend < 1e-2 * length(sub(e, p)), "{bend}");
        }
    }

    #[test]
    fn what_cannot_be_swept_is_refused() {
        let cvs = curve(&ring([0.0; 3], X, Y, 10.0));
        let rail = Nurbs::new(3, &KNOTS, &cvs, true).unwrap();
        let two = [
            ring([10.0, 0.0, 0.0], X, Z, 1.0),
            ring([-10.0, 0.0, 0.0], X, Z, 1.0),
        ]
        .concat();
        let run = |rail: &Nurbs<'_>, at: &[f64]| closed_sweep(rail, at, &two, 9, 1e-6);
        assert_eq!(run(&rail, &[0.0, 0.001]), Err(Refusal::SamePlace));
        // The end of the rail is its start.
        assert_eq!(run(&rail, &[0.0, 4.0]), Err(Refusal::SamePlace));
        assert_eq!(run(&rail, &[0.0]), Err(Refusal::Input));
        assert_eq!(run(&rail, &[0.0, 9.0]), Err(Refusal::Input));
        let half = Nurbs::new(3, &KNOTS[..6], &cvs[..20], true).unwrap();
        assert_eq!(run(&half, &[0.0, 1.0]), Err(Refusal::Open));
        let square: Vec<f64> = [[0., 0.], [8., 0.], [8., 8.], [0., 8.], [0., 0.]]
            .iter()
            .flat_map(|p| [p[0], p[1], 0.0, 1.0])
            .collect();
        let square = Nurbs::new(2, &[0., 1., 2., 3., 4.], &square, false).unwrap();
        assert_eq!(run(&square, &[0.5, 2.5]), Err(Refusal::Corner));
        let tiny = closed_sweep(&rail, &[0.0, 2.0], &two, 9, 1e-16);
        assert!(
            matches!(tiny, Err(Refusal::Tolerance(d)) if d > 1e-16),
            "{tiny:?}"
        );
    }
}
