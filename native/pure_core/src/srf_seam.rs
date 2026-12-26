//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The seam of a closed NURBS surface moved to another parameter (`SrfSeam`, #1372).
//!
//! The control net is treated as a set of curves running in the closed direction, one per
//! control point index of the other direction, and the seam of every one of them is moved
//! with [`crv_seam::move_seam`] (knot insertion and control point rotation on homogeneous
//! coordinates). The same knot operations are made on every one of them, so the result is
//! the same surface: nothing is fitted or sampled.

use crate::crv_seam::{self, SeamError};
use crate::nurbs_trim;

/// An openNURBS-form NURBS surface with homogeneous control points, 4 per point, at
/// `(i * count[1] + j) * 4`.
#[derive(Clone, Debug, PartialEq)]
pub struct Surface {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub rational: bool,
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
}

impl Surface {
    fn valid(&self) -> bool {
        (0..2).all(|d| {
            let (order, count) = (self.order[d], self.count[d]);
            order >= 2 && count >= order && self.knots[d].len() == order + count - 2
        }) && self.cvs.len() == self.count[0] * self.count[1] * 4
    }

    /// The parameter interval in direction `dir`.
    pub fn domain(&self, dir: usize) -> (f64, f64) {
        (
            self.knots[dir][self.order[dir] - 2],
            self.knots[dir][self.count[dir] - 1],
        )
    }

    /// The control points of the curve running in `dir` at index `k` of the other one.
    fn line(&self, dir: usize, k: usize) -> Vec<f64> {
        (0..self.count[dir])
            .flat_map(|i| {
                let at = if dir == 0 {
                    i * self.count[1] + k
                } else {
                    k * self.count[1] + i
                };
                self.cvs[at * 4..at * 4 + 4].to_vec()
            })
            .collect()
    }

    fn periodic(&self, dir: usize) -> bool {
        (0..self.count[1 - dir]).all(|k| {
            crv_seam::is_periodic(
                self.order[dir],
                self.rational,
                &self.knots[dir],
                &self.line(dir, k),
            )
        })
    }

    /// Is the surface closed in direction `dir`: periodic, or with its two boundary curves
    /// identical. The weights of the two boundaries may differ only by one common factor.
    pub fn closed(&self, dir: usize) -> bool {
        if !self.valid() {
            return false;
        }
        if self.periodic(dir) {
            return true;
        }
        let (t0, t1) = self.domain(dir);
        let size = self
            .cvs
            .chunks_exact(4)
            .flat_map(|p| [p[0] / p[3], p[1] / p[3], p[2] / p[3]])
            .fold(1.0f64, |m, v| m.max(v.abs()));
        let mut factor = None;
        (0..self.count[1 - dir]).all(|k| {
            let Some((_, c)) = nurbs_trim::trimmed(
                self.order[dir],
                self.rational,
                &self.knots[dir],
                &self.line(dir, k),
                t0,
                t1,
            ) else {
                return false;
            };
            let (a, b) = (&c[..4], &c[c.len() - 4..]);
            let ratio = b[3] / a[3];
            let common = *factor.get_or_insert(ratio);
            (0..3).all(|i| (a[i] / a[3] - b[i] / b[3]).abs() <= 1e-12 * size)
                && (ratio - common).abs() <= 1e-12 * common.abs()
        })
    }
}

/// The surface with its seam in direction `dir` at `t`, or `Ok(None)` when the seam is
/// already there. The caller decides that the surface is closed in that direction.
pub fn move_seam(s: &Surface, dir: usize, t: f64) -> Result<Option<Surface>, SeamError> {
    if dir > 1 || !s.valid() {
        return Err(SeamError::Invalid);
    }
    let (t0, t1) = s.domain(dir);
    if !t.is_finite() || t < t0 || t > t1 {
        return Err(SeamError::OutOfDomain);
    }
    // A parameter within rounding of an end or of a knot is taken as that value.
    let near = 1e-9 * (t1 - t0);
    if t - t0 <= near || t1 - t <= near {
        return Ok(None);
    }
    let t = s.knots[dir]
        .iter()
        .copied()
        .find(|k| (k - t).abs() <= near)
        .unwrap_or(t);
    let mut lines = Vec::with_capacity(s.count[1 - dir]);
    let mut knots: Option<Vec<f64>> = None;
    for k in 0..s.count[1 - dir] {
        let moved =
            crv_seam::move_seam(s.order[dir], s.rational, &s.knots[dir], &s.line(dir, k), t)?;
        let Some((new_knots, cvs)) = moved else {
            return Ok(None);
        };
        if knots.get_or_insert_with(|| new_knots.clone()) != &new_knots {
            return Err(SeamError::Cut);
        }
        lines.push(cvs);
    }
    let knots = knots.ok_or(SeamError::Invalid)?;
    let mut out = s.clone();
    out.count[dir] = lines[0].len() / 4;
    out.knots[dir] = knots;
    out.cvs = vec![0.0; out.count[0] * out.count[1] * 4];
    for (k, line) in lines.iter().enumerate() {
        for (i, p) in line.chunks_exact(4).enumerate() {
            let at = if dir == 0 {
                i * out.count[1] + k
            } else {
                k * out.count[1] + i
            };
            out.cvs[at * 4..at * 4 + 4].copy_from_slice(p);
        }
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use crate::nearest::Nurbs;

    fn point(s: &Surface, u: f64, v: f64) -> [f64; 3] {
        // Each homogeneous channel evaluated as a non-rational curve.
        let eval = |knots: &[f64], order, values: Vec<f64>, t| {
            let cvs: Vec<f64> = values.iter().flat_map(|x| [*x, 0.0, 0.0, 1.0]).collect();
            Nurbs::new(order, knots, &cvs, false)
                .expect("valid")
                .point(t)[0]
        };
        let h: Vec<f64> = (0..4)
            .map(|c| {
                let across = (0..s.count[1])
                    .map(|j| {
                        let line = s.line(0, j).chunks_exact(4).map(|p| p[c]).collect();
                        eval(&s.knots[0], s.order[0], line, u)
                    })
                    .collect();
                eval(&s.knots[1], s.order[1], across, v)
            })
            .collect();
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }

    /// The exact rational cylinder of radius 3 about +Z, closed in U, z from 0 to 5.
    fn cylinder() -> Surface {
        let h = std::f64::consts::FRAC_1_SQRT_2;
        let pts = [
            [1.0, 0.0, 1.0],
            [1.0, 1.0, h],
            [0.0, 1.0, 1.0],
            [-1.0, 1.0, h],
            [-1.0, 0.0, 1.0],
            [-1.0, -1.0, h],
            [0.0, -1.0, 1.0],
            [1.0, -1.0, h],
            [1.0, 0.0, 1.0],
        ];
        let cvs = pts
            .iter()
            .flat_map(|p| {
                [0.0, 5.0]
                    .into_iter()
                    .flat_map(move |z| [3.0 * p[0] * p[2], 3.0 * p[1] * p[2], z * p[2], p[2]])
            })
            .collect();
        Surface {
            order: [3, 2],
            count: [9, 2],
            rational: true,
            knots: [
                vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
                vec![0.0, 5.0],
            ],
            cvs,
        }
    }

    /// A surface periodic in V (cubic), non-rational.
    fn periodic_tube() -> Surface {
        let pts = [[2.0, 0.0], [0.0, 2.0], [-2.0, 0.0], [0.0, -2.0]];
        let n = 4 + 3;
        let cvs = [0.0, 4.0]
            .into_iter()
            .flat_map(|z| (0..n).flat_map(move |j| [pts[j % 4][0], pts[j % 4][1], z, 1.0]))
            .collect();
        Surface {
            order: [2, 4],
            count: [2, n],
            rational: false,
            knots: [vec![0.0, 1.0], (0..n + 2).map(|i| i as f64 - 2.0).collect()],
            cvs,
        }
    }

    /// The new surface starts at `t` in `dir` and every point of it is the old surface's
    /// point at the same parameters, wrapped.
    fn same_shape(s: &Surface, dir: usize, t: f64) -> Surface {
        let moved = move_seam(s, dir, t).expect("moved").expect("not there");
        let (t0, t1) = s.domain(dir);
        let (s0, s1) = moved.domain(dir);
        assert!((s0 - t).abs() < 1e-12, "starts at the seam: {s0} vs {t}");
        assert!(((s1 - s0) - (t1 - t0)).abs() < 1e-12, "same domain length");
        assert!(moved.closed(dir), "still closed");
        let (o0, o1) = s.domain(1 - dir);
        for i in 0..=80 {
            for j in 0..=10 {
                let a = s0 + (s1 - s0) * i as f64 / 80.0;
                let b = o0 + (o1 - o0) * j as f64 / 10.0;
                let old = if a > t1 { a - (t1 - t0) } else { a };
                let pick = |x: f64| if dir == 0 { (x, b) } else { (b, x) };
                let (p, q) = (pick(a), pick(old.clamp(t0, t1)));
                let (p, q) = (point(&moved, p.0, p.1), point(s, q.0, q.1));
                assert!(
                    (0..3).all(|k| (p[k] - q[k]).abs() < 1e-12),
                    "{a},{b}: {p:?} vs {q:?}"
                );
            }
        }
        moved
    }

    #[test]
    fn a_clamped_rational_cylinder_keeps_its_shape_and_radius() {
        let s = cylinder();
        assert!(s.closed(0) && !s.closed(1));
        for t in [0.5, 1.0, 2.75, 3.999] {
            let m = same_shape(&s, 0, t);
            for i in 0..=40 {
                let (a, b) = m.domain(0);
                let p = point(&m, a + (b - a) * i as f64 / 40.0, 2.0);
                assert!((p[0].dhypot(p[1]) - 3.0).abs() < 1e-12, "{p:?}");
            }
        }
    }

    #[test]
    fn a_periodic_direction_stays_periodic() {
        let s = periodic_tube();
        assert!(s.closed(1) && !s.closed(0));
        let m = same_shape(&s, 1, 1.3);
        assert!(m.periodic(1));
        assert_eq!(m.count[1], s.count[1] + 1);
        same_shape(&s, 1, 2.0);
    }

    /// Boundaries at the same points whose weights do not differ by one factor are not
    /// the same curve.
    #[test]
    fn boundaries_with_unrelated_weights_are_not_closed() {
        let mut s = cylinder();
        let n = s.cvs.len();
        for v in &mut s.cvs[n - 4..] {
            *v *= 2.0;
        }
        assert!(!s.closed(0));
        // One common factor on the whole last row is the same boundary curve.
        for v in &mut s.cvs[n - 8..n - 4] {
            *v *= 2.0;
        }
        assert!(s.closed(0));
        same_shape(&s, 0, 1.5);
    }

    #[test]
    fn the_seam_already_there_or_outside_the_domain_is_reported() {
        let s = cylinder();
        assert_eq!(move_seam(&s, 0, 0.0), Ok(None));
        assert_eq!(move_seam(&s, 0, 4.0 - 1e-12), Ok(None));
        assert_eq!(move_seam(&s, 0, 4.5), Err(SeamError::OutOfDomain));
        assert_eq!(move_seam(&s, 2, 1.0), Err(SeamError::Invalid));
    }
}
