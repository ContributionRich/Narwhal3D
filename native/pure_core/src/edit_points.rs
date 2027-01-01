//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The edit points of a NURBS curve: points on the curve, one at the Greville parameter of
//! each control point. Moving some of them solves for the control points that put the curve
//! through the new places and leave every other edit point where it is; the degree, the knots
//! and the weights stay.
//!
//! A closed curve repeats its first control points at its end. `grips` is then how many
//! control points differ: `k` and `k + grips` are one grip, and so one edit point.
//!
//! The system has one row for each edit point and at most `degree` entries on either side of
//! its diagonal, round the seam for a closed curve. It is solved for the MOVES of the control
//! points, in time linear in their number: the last `degree` rows and columns (where the seam
//! wraps) are a dense border round a banded block. That block is a minor of a totally
//! positive matrix, so it needs no pivoting.

use crate::nearest::{Nurbs, MAX_ORDER};
use crate::offset_loose::{greville_abscissae, rational_basis_at, solve_linear_3d};

/// Why a curve has no edit points, or why they cannot be moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Not a curve that can be evaluated: wrong counts, or a weight that is not positive.
    Invalid,
    /// Two edit points fall together (a knot repeated so often that the curve may break
    /// there), or one is not on the curve (knots that run past an open end).
    NoPoints,
    /// The equations have no usable solution.
    Unsolvable,
}

/// How near to the asked places the solved curve has to pass, relative to the size of the
/// numbers (OURS).
const CLOSE: f64 = 1e-9;
/// The least pivot of the banded block, whose rows sum to 1 (OURS).
const PIVOT: f64 = 1e-12;

type P3 = [f64; 3];

/// `p - f * q`
fn less(p: P3, f: f64, q: P3) -> P3 {
    [0, 1, 2].map(|i| p[i] - f * q[i])
}

/// A curve's equations: the basis values at every edit point.
struct Equations {
    degree: usize,
    /// Edit points, and as many unknown control points.
    m: usize,
    /// Control points, with the repeated ones.
    n: usize,
    /// The first control point each row meets, and its `degree + 1` values.
    rows: Vec<(usize, [f64; MAX_ORDER])>,
    parameters: Vec<f64>,
}

fn equations(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    grips: Option<usize>,
) -> Result<Equations, Refused> {
    let finite = |v: &[f64]| v.iter().all(|x| x.is_finite());
    if !finite(knots) || !finite(cvs) {
        return Err(Refused::Invalid);
    }
    let curve = Nurbs::new(order, knots, cvs, true).ok_or(Refused::Invalid)?;
    let (degree, n) = (order - 1, cvs.len() / 4);
    let m = grips.unwrap_or(n);
    if m < 2 || m > n || n - m > degree {
        return Err(Refused::Invalid);
    }
    let (t0, t1) = curve.domain();
    let period = t1 - t0;
    if period <= 0.0 {
        return Err(Refused::Invalid);
    }
    // A mean of equal knots can miss them by rounding.
    let near = 1e-12 * (t0.abs().max(t1.abs()) + period);
    let mut g = greville_abscissae(knots, n, degree).ok_or(Refused::Invalid)?;
    g.truncate(m);
    if m < n {
        // The next one round the seam is the first again.
        g.push(g[0] + period);
    }
    if g.windows(2).any(|w| w[1] - w[0] <= 1e-9 * period) {
        return Err(Refused::NoPoints);
    }
    g.truncate(m);
    for t in &mut g {
        if m < n && *t < t0 - near {
            *t += period;
        }
        if *t < t0 - near || *t > t1 + near {
            return Err(Refused::NoPoints);
        }
        *t = t.clamp(t0, t1);
    }
    let weights: Vec<f64> = cvs.chunks_exact(4).map(|h| h[3]).collect();
    let rows = g
        .iter()
        .map(|&t| rational_basis_at(&curve, order, knots, &weights, t).ok_or(Refused::Invalid))
        .collect::<Result<_, _>>()?;
    Ok(Equations {
        degree,
        m,
        n,
        rows,
        parameters: g,
    })
}

impl Equations {
    /// Where each edit point is with the control points `cvs`.
    fn points(&self, cvs: &[f64]) -> Vec<P3> {
        self.rows
            .iter()
            .map(|(first, values)| {
                let mut p = [0.0; 3];
                let near = cvs[4 * first..].chunks_exact(4);
                for (h, v) in near.zip(&values[..=self.degree]) {
                    for (x, c) in p.iter_mut().zip(h) {
                        *x += v * c / h[3];
                    }
                }
                p
            })
            .collect()
    }

    /// The moves of the `m` control points that move the edit points by `by`.
    fn solve(&self, by: &[P3]) -> Result<Vec<P3>, Refused> {
        let (d, m) = (self.degree, self.m);
        let b = d.min(m); // the border
        let a = m - b; // the banded block
        let wide = 2 * d + 1;
        let mut band = vec![0.0; a * wide]; // row r, column c at r * wide + c + d - r
        let mut right = vec![0.0; a * b]; // the banded rows' last b columns
        let mut low = vec![0.0; b * m]; // the last b rows
        let mut x = by.to_vec();
        for (r, (first, values)) in self.rows.iter().enumerate() {
            for (k, v) in values[..=d].iter().enumerate() {
                if *v == 0.0 {
                    continue;
                }
                let c = (first + k) % m;
                if r >= a {
                    low[(r - a) * m + c] += v;
                } else if c >= a {
                    right[r * b + c - a] += v;
                } else if c + d >= r && c <= r + d {
                    band[r * wide + c + d - r] += v;
                } else {
                    return Err(Refused::Unsolvable);
                }
            }
        }
        for c in 0..a {
            let pivot = band[c * wide + d];
            if pivot.is_nan() || pivot.abs() <= PIVOT {
                return Err(Refused::Unsolvable);
            }
            let end = (c + d + 1).min(a);
            for r in c + 1..end {
                let f = band[r * wide + c + d - r] / pivot;
                if f == 0.0 {
                    continue;
                }
                for k in c..end {
                    band[r * wide + k + d - r] -= f * band[c * wide + k + d - c];
                }
                for k in 0..b {
                    right[r * b + k] -= f * right[c * b + k];
                }
                x[r] = less(x[r], f, x[c]);
            }
            for r in 0..b {
                let f = low[r * m + c] / pivot;
                if f == 0.0 {
                    continue;
                }
                for k in c..end {
                    low[r * m + k] -= f * band[c * wide + k + d - c];
                }
                for k in 0..b {
                    low[r * m + a + k] -= f * right[c * b + k];
                }
                x[a + r] = less(x[a + r], f, x[c]);
            }
        }
        let mut corner: Vec<f64> = (0..b)
            .flat_map(|r| low[r * m + a..(r + 1) * m].to_vec())
            .collect();
        solve_linear_3d(b, &mut corner, &mut x[a..]).map_err(|_| Refused::Unsolvable)?;
        for r in (0..a).rev() {
            let mut p = x[r];
            for c in r + 1..(r + d + 1).min(a) {
                p = less(p, band[r * wide + c + d - r], x[c]);
            }
            for k in 0..b {
                p = less(p, right[r * b + k], x[a + k]);
            }
            x[r] = p.map(|v| v / band[r * wide + d]);
        }
        Ok(x)
    }
}

/// The parameters of the edit points, one for each control point that differs.
pub fn edit_parameters(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    grips: Option<usize>,
) -> Result<Vec<f64>, Refused> {
    equations(order, knots, cvs, grips).map(|e| e.parameters)
}

/// The edit points, one for each control point: a closed curve's repeated ones again at its
/// end, as its control points are.
pub fn edit_points(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    grips: Option<usize>,
) -> Result<Vec<P3>, Refused> {
    let e = equations(order, knots, cvs, grips)?;
    let p = e.points(cvs);
    Ok((0..e.n).map(|k| p[k % e.m]).collect())
}

/// The homogeneous control points that move edit point `k` by `by[k]` and leave those whose
/// move is zero where they are. `by` has one move for each edit point or for each control
/// point; a repeated one's is not read.
pub fn move_edit_points(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    grips: Option<usize>,
    by: &[P3],
) -> Result<Vec<f64>, Refused> {
    let e = equations(order, knots, cvs, grips)?;
    let by = by.get(..e.m).ok_or(Refused::Invalid)?;
    if !by.iter().flatten().all(|v| v.is_finite()) {
        return Err(Refused::Invalid);
    }
    let moves = e.solve(by)?;
    let mut out = cvs.to_vec();
    for (k, h) in out.chunks_exact_mut(4).enumerate() {
        for i in 0..3 {
            h[i] += moves[k % e.m][i] * h[3];
        }
    }
    // What was asked is what came out.
    let (was, now) = (e.points(cvs), e.points(&out));
    for ((w, n), d) in was.iter().zip(&now).zip(by) {
        for i in 0..3 {
            let to = w[i] + d[i];
            let off = (n[i] - to).abs();
            if off.is_nan() || off > CLOSE * (1.0 + to.abs().max(w[i].abs())) {
                return Err(Refused::Unsolvable);
            }
        }
    }
    Ok(out)
}
