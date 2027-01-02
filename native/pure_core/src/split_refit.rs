//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! One NURBS surface split exactly along one of its own isocurves (`SplitRefitSurface`,
//! #1890).
//!
//! MEASURED (reference help, SplitRefitSurface): the command "splits a surface using a
//! curve, and refits the two parts so that the edges from the split operation become
//! untrimmed edges of two surfaces"; "The curve must traverse the surface in either the U
//! or V direction"; "The refitting is generally not exact".
//!
//! Where the curve IS an isocurve, no refit is needed: the knot at the curve's parameter is
//! raised to full multiplicity (the degree) by knot insertion on homogeneous coordinates,
//! which does not change the surface, and the control net is divided at that row
//! ([`crate::crease_split::divide`]). Both pieces are untrimmed and exact, and they share
//! the same row of control points, so their edges match. Nothing is fitted or sampled.
//!
//! OURS: a curve that is not an isocurve (the case the reference refits approximately) is
//! refused by the caller as not implemented yet; [`classify`] only tells the two apart.

use crate::crease_split::{divide, Rows};
use crate::detmath::DetMath;
use crate::srf_seam::Surface;

type P3 = [f64; 3];

/// Why the surface cannot be split at a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitRefusal {
    /// The surface data is not a valid NURBS surface.
    Invalid,
    /// The parameter is not strictly inside the surface's domain.
    AtEdge,
}

fn valid(s: &Surface) -> bool {
    (0..2).all(|d| {
        let (order, count) = (s.order[d], s.count[d]);
        order >= 2 && count >= order && s.knots[d].len() == order + count - 2
    }) && s.cvs.len() == s.count[0] * s.count[1] * 4
        && s.cvs
            .iter()
            .chain(s.knots.iter().flatten())
            .all(|x| x.is_finite())
        && s.knots.iter().all(|k| k.windows(2).all(|w| w[0] <= w[1]))
}

/// The domain of direction `dir`.
pub fn domain(s: &Surface, dir: usize) -> (f64, f64) {
    let (order, count) = (s.order[dir], s.count[dir]);
    (s.knots[dir][order - 2], s.knots[dir][count - 1])
}

/// Control point `k` of direction `dir`, `j` of the other one.
fn cv(s: &Surface, dir: usize, k: usize, j: usize) -> [f64; 4] {
    let at = 4 * if dir == 0 {
        k * s.count[1] + j
    } else {
        j * s.count[1] + k
    };
    std::array::from_fn(|i| s.cvs[at + i])
}

/// `s` with the knot `t` of direction `dir` inserted once (Boehm, on the homogeneous
/// control points, so rational surfaces stay the same surface).
fn insert_once(s: &Surface, dir: usize, t: f64) -> Surface {
    let p = s.order[dir] - 1;
    let n = s.count[dir];
    let other = s.count[1 - dir];
    // The full (clamped, with end knots) vector of the direction.
    let k = &s.knots[dir];
    let mut full = Vec::with_capacity(k.len() + 2);
    full.push(k[0]);
    full.extend_from_slice(k);
    full.push(k[k.len() - 1]);
    // The span: full[span] <= t < full[span + 1].
    let span = (p..n).rfind(|&i| full[i] <= t).unwrap_or(p);
    let rows: Vec<Vec<[f64; 4]>> = (0..other)
        .map(|j| {
            (0..=n)
                .map(|i| {
                    if i + p <= span {
                        cv(s, dir, i, j)
                    } else if i > span {
                        cv(s, dir, i - 1, j)
                    } else {
                        let a = (t - full[i]) / (full[i + p] - full[i]);
                        let (q, r) = (cv(s, dir, i, j), cv(s, dir, i - 1, j));
                        std::array::from_fn(|c| a * q[c] + (1.0 - a) * r[c])
                    }
                })
                .collect()
        })
        .collect();
    let mut knots = s.knots.clone();
    let at = knots[dir].partition_point(|&x| x <= t);
    knots[dir].insert(at, t);
    let mut count = s.count;
    count[dir] = n + 1;
    let cvs = (0..count[0])
        .flat_map(|a| (0..count[1]).map(move |b| (a, b)))
        .flat_map(|(a, b)| {
            let (i, j) = if dir == 0 { (a, b) } else { (b, a) };
            rows[j][i]
        })
        .collect();
    Surface {
        order: s.order,
        count,
        rational: s.rational,
        knots,
        cvs,
    }
}

/// The two untrimmed pieces of `s` on either side of its isocurve at parameter `t` of
/// direction `dir` (0: U, the pieces run from the U start to `t` and from `t` to the U
/// end), exact: the same surface, divided.
pub fn split_at(s: &Surface, dir: usize, t: f64) -> Result<[Surface; 2], SplitRefusal> {
    if dir > 1 || !valid(s) || !t.is_finite() {
        return Err(SplitRefusal::Invalid);
    }
    let (t0, t1) = domain(s, dir);
    if t <= t0 || t >= t1 {
        return Err(SplitRefusal::AtEdge);
    }
    let p = s.order[dir] - 1;
    let mut s = s.clone();
    let have = s.knots[dir].iter().filter(|&&x| x == t).count();
    for _ in have..p {
        s = insert_once(&s, dir, t);
    }
    let row = s.knots[dir]
        .iter()
        .position(|&x| x == t)
        .ok_or(SplitRefusal::Invalid)?;
    let mut rows: Rows = [Vec::new(), Vec::new()];
    rows[dir].push(row);
    let pieces = divide(&s, &rows);
    <[Surface; 2]>::try_from(pieces).map_err(|_| SplitRefusal::Invalid)
}

/// The surface point at `(u, v)` (de Boor on the homogeneous net), `None` outside it.
pub fn point(s: &Surface, u: f64, v: f64) -> Option<P3> {
    if !valid(s) {
        return None;
    }
    let basis = |dir: usize, t: f64| -> Option<Vec<f64>> {
        let (t0, t1) = domain(s, dir);
        if !(t0..=t1).contains(&t) {
            return None;
        }
        let p = s.order[dir] - 1;
        let n = s.count[dir];
        let k = &s.knots[dir];
        let mut full = Vec::with_capacity(k.len() + 2);
        full.push(k[0]);
        full.extend_from_slice(k);
        full.push(k[k.len() - 1]);
        let span = (p..n)
            .rfind(|&i| full[i] <= t && full[i] < full[i + 1])
            .unwrap_or(p);
        // Cox-de Boor, the p + 1 functions that are not zero at `t`.
        let mut b = vec![0.0; p + 1];
        b[0] = 1.0;
        let mut left = vec![0.0; p + 1];
        let mut right = vec![0.0; p + 1];
        for j in 1..=p {
            left[j] = t - full[span + 1 - j];
            right[j] = full[span + j] - t;
            let mut saved = 0.0;
            for r in 0..j {
                let d = right[r + 1] + left[j - r];
                let tmp = if d == 0.0 { 0.0 } else { b[r] / d };
                b[r] = saved + right[r + 1] * tmp;
                saved = left[j - r] * tmp;
            }
            b[j] = saved;
        }
        let mut all = vec![0.0; n];
        for (r, x) in b.into_iter().enumerate() {
            all[span - p + r] = x;
        }
        Some(all)
    };
    let (bu, bv) = (basis(0, u)?, basis(1, v)?);
    let mut h = [0.0; 4];
    for (i, a) in bu.iter().enumerate().filter(|(_, a)| **a != 0.0) {
        for (j, b) in bv.iter().enumerate().filter(|(_, b)| **b != 0.0) {
            let c = cv(s, 0, i, j);
            (0..4).for_each(|k| h[k] += a * b * c[k]);
        }
    }
    (h[3] != 0.0 && h[3].is_finite()).then(|| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
}

/// What a curve on the surface is, from its samples' surface parameters `uv` and points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Along {
    /// An isocurve at parameter `t` of direction `dir` from edge to edge; `deviation` is the
    /// largest distance measured from a sample to that isocurve.
    Iso { dir: usize, t: f64, deviation: f64 },
    /// It follows an isocurve but stops short of an edge.
    Short,
    /// It is not an isocurve (a refit would be needed).
    NotIso,
}

fn dist(a: P3, b: P3) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).dpowi(2)).sum::<f64>().sqrt()
}

/// Is the curve sampled at `points` (with their surface parameters `uv`, in order along
/// it) one isocurve of `s` across the whole surface, within `tol`? Measured in model
/// space: every sample within `tol` of the isocurve at the mean parameter, and the two
/// ends of the samples within `tol` of the surface's two edges across it.
pub fn classify(s: &Surface, uv: &[[f64; 2]], points: &[P3], tol: f64) -> Along {
    if uv.len() < 2 || uv.len() != points.len() {
        return Along::NotIso;
    }
    let mut best: Option<Along> = None;
    for dir in 0..2 {
        let t = uv.iter().map(|q| q[dir]).sum::<f64>() / uv.len() as f64;
        let at = |q: [f64; 2]| {
            let mut w = q;
            w[dir] = t;
            point(s, w[0], w[1])
        };
        let mut deviation = 0.0f64;
        let mut on = true;
        for (q, p) in uv.iter().zip(points) {
            match at(*q) {
                Some(x) => deviation = deviation.max(dist(x, *p)),
                None => on = false,
            }
        }
        if !on || deviation > tol {
            continue;
        }
        let across = 1 - dir;
        let (a, b) = domain(s, across);
        let lo = uv.iter().map(|q| q[across]).fold(f64::INFINITY, f64::min);
        let hi = uv
            .iter()
            .map(|q| q[across])
            .fold(f64::NEG_INFINITY, f64::max);
        let edge = |from: f64, to: f64| {
            let mut w = [t, t];
            w[across] = from;
            let mut z = [t, t];
            z[across] = to;
            match (point(s, w[0], w[1]), point(s, z[0], z[1])) {
                (Some(x), Some(y)) => dist(x, y) <= tol,
                _ => false,
            }
        };
        best = Some(if edge(lo, a) && edge(hi, b) {
            Along::Iso { dir, t, deviation }
        } else {
            Along::Short
        });
        if matches!(best, Some(Along::Iso { .. })) {
            break;
        }
    }
    best.unwrap_or(Along::NotIso)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cubic-by-quadratic bumpy sheet on [0,4] x [0,2], rational when `w` is not 1.
    fn sheet(w: f64) -> Surface {
        let mut cvs = Vec::new();
        for i in 0..5 {
            for j in 0..3 {
                let z = ((i * 7 + j * 3) % 5) as f64 * 0.3;
                let wt = if i == 2 && j == 1 { w } else { 1.0 };
                cvs.extend([i as f64 * wt, j as f64 * wt, z * wt, wt]);
            }
        }
        Surface {
            order: [4, 3],
            count: [5, 3],
            rational: w != 1.0,
            knots: [
                vec![0.0, 0.0, 0.0, 2.0, 4.0, 4.0, 4.0],
                vec![0.0, 0.0, 2.0, 2.0],
            ],
            cvs,
        }
    }

    /// Both pieces are the surface itself on their halves: exact, at many places, for
    /// rational and non-rational nets, in both directions.
    #[test]
    fn pieces_are_the_same_surface() {
        for w in [1.0, 2.5] {
            let s = sheet(w);
            for (dir, t) in [(0, 1.3), (0, 2.0), (1, 0.7)] {
                let [a, b] = split_at(&s, dir, t).unwrap();
                let (lo, hi) = domain(&s, 1 - dir);
                for k in 0..=10 {
                    for m in 0..=10 {
                        let f = k as f64 / 10.0;
                        let across = lo + (hi - lo) * m as f64 / 10.0;
                        let (t0, t1) = domain(&s, dir);
                        for (piece, x) in [(&a, t0 + (t - t0) * f), (&b, t + (t1 - t) * f)] {
                            let (u, v) = if dir == 0 { (x, across) } else { (across, x) };
                            let (p, q) = (point(piece, u, v).unwrap(), point(&s, u, v).unwrap());
                            assert!(dist(p, q) < 1e-12, "{w} {dir} {t}: {p:?} {q:?}");
                        }
                    }
                }
                // Untrimmed pieces meeting on the same row: their edge points are equal.
                let (ta, _) = domain(&b, dir);
                assert_eq!(ta, t);
                assert_eq!(domain(&a, dir).1, t);
            }
        }
    }

    #[test]
    fn edge_parameters_are_refused() {
        let s = sheet(1.0);
        assert_eq!(split_at(&s, 0, 0.0).err(), Some(SplitRefusal::AtEdge));
        assert_eq!(split_at(&s, 1, 2.0).err(), Some(SplitRefusal::AtEdge));
        assert_eq!(split_at(&s, 0, 9.0).err(), Some(SplitRefusal::AtEdge));
    }

    fn samples(s: &Surface, f: impl Fn(f64) -> [f64; 2]) -> (Vec<[f64; 2]>, Vec<P3>) {
        let uv: Vec<[f64; 2]> = (0..=16).map(|k| f(k as f64 / 16.0)).collect();
        let p = uv.iter().map(|q| point(s, q[0], q[1]).unwrap()).collect();
        (uv, p)
    }

    #[test]
    fn isocurves_are_told_from_other_curves() {
        let s = sheet(1.0);
        let (uv, p) = samples(&s, |f| [1.5, 2.0 * f]);
        match classify(&s, &uv, &p, 1e-6) {
            Along::Iso { dir, t, deviation } => {
                assert_eq!(dir, 0);
                assert!((t - 1.5).abs() < 1e-12 && deviation < 1e-9);
            }
            other => panic!("{other:?}"),
        }
        let (uv, p) = samples(&s, |f| [4.0 * f, 0.5]);
        assert!(matches!(
            classify(&s, &uv, &p, 1e-6),
            Along::Iso { dir: 1, .. }
        ));
        // A diagonal on the surface is no isocurve.
        let (uv, p) = samples(&s, |f| [4.0 * f, 2.0 * f]);
        assert_eq!(classify(&s, &uv, &p, 1e-6), Along::NotIso);
        // Half an isocurve does not cross the surface.
        let (uv, p) = samples(&s, |f| [1.5, f]);
        assert_eq!(classify(&s, &uv, &p, 1e-6), Along::Short);
    }
}
