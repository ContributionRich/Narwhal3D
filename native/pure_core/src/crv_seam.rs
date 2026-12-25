//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The seam of a closed NURBS curve moved to another parameter (`CrvSeam`, #91).
//!
//! Moving a seam is an exact reparameterisation: nothing is fitted or sampled, and the
//! curve keeps its shape, degree and weights.
//!
//! * A periodic curve stays periodic. When the new seam is not a knot, one knot is
//!   inserted there in every period of the curve's endless knot sequence (Boehm), which
//!   adds one control point; the knot and control point lists are then read from the new
//!   seam round one period. A seam already on a knot is a pure rotation of the lists.
//! * Any other closed curve is cut at the new seam into the part from it to the end and the
//!   part from the start to it (`nurbs_trim::trimmed`), and the two are joined in that
//!   order. The new seam becomes a knot of full multiplicity and the old one stays as a
//!   knot, so the curve is clamped at its new ends.
//!
//! The new domain starts at the new seam's parameter and is as long as the old one.

use crate::single_span::insert_knot_once;
use crate::surface_offset::curve_is_periodic;

/// One NURBS curve's `(knots, homogeneous cvs)` on openNURBS conventions.
pub type CurveData = (Vec<f64>, Vec<f64>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeamError {
    /// The degree, knots or control points are inconsistent.
    Invalid,
    /// The parameter is not finite or lies outside the curve's domain.
    OutOfDomain,
    /// The curve could not be cut at the parameter.
    Cut,
}

/// Is the curve periodic in the openNURBS sense (and of degree 2 or more)?
pub fn is_periodic(order: usize, rational: bool, knots: &[f64], cvs: &[f64]) -> bool {
    let dim = 3 + usize::from(rational);
    let rows: Vec<f64> = cvs
        .chunks_exact(4)
        .flat_map(|p| p[..dim].to_vec())
        .collect();
    order > 2 && curve_is_periodic(order, dim, rational, knots, &rows)
}

/// The closed curve with its seam at `t`, or `Ok(None)` when the seam is already there
/// (`t` is either end of the domain). The caller decides that the curve is closed.
pub fn move_seam(
    order: usize,
    rational: bool,
    knots: &[f64],
    cvs: &[f64],
    t: f64,
) -> Result<Option<CurveData>, SeamError> {
    let count = cvs.len() / 4;
    if order < 2
        || count < order
        || !cvs.len().is_multiple_of(4)
        || knots.len() != order + count - 2
    {
        return Err(SeamError::Invalid);
    }
    let (t0, t1) = (knots[order - 2], knots[count - 1]);
    if !t.is_finite() || t < t0 || t > t1 {
        return Err(SeamError::OutOfDomain);
    }
    if t == t0 || t == t1 {
        return Ok(None);
    }
    if is_periodic(order, rational, knots, cvs) {
        return Ok(Some(periodic(order, knots, cvs, t)));
    }
    let cut = |a: f64, b: f64| {
        crate::nurbs_trim::trimmed(order, rational, knots, cvs, a, b).ok_or(SeamError::Cut)
    };
    let (mut k, mut c) = cut(t, t1)?;
    let (head_knots, head) = cut(t0, t)?;
    // Scaling every homogeneous coordinate keeps the shape and makes the weights meet.
    let scale = c[c.len() - 1] / head[3];
    if !scale.is_finite() || scale <= 0.0 {
        return Err(SeamError::Cut);
    }
    let shift = t1 - t0;
    k.extend(head_knots[order - 1..].iter().map(|v| v + shift));
    c.extend(head[4..].iter().map(|v| v * scale));
    Ok(Some((k, c)))
}

/// A periodic curve with its seam at `t` (strictly inside the domain).
fn periodic(order: usize, knots: &[f64], cvs: &[f64], t: f64) -> CurveData {
    let d = order - 1;
    let count = cvs.len() / 4;
    let unique = count - d;
    let period = knots[count - 1] - knots[d - 1];
    // The endless knot sequence (openNURBS index) and control points.
    let knot = |i: i64| {
        let (q, r) = (i.div_euclid(unique as i64), i.rem_euclid(unique as i64));
        knots[r as usize] + q as f64 * period
    };
    let cv = |i: i64| {
        let r = i.rem_euclid(unique as i64) as usize;
        [cvs[4 * r], cvs[4 * r + 1], cvs[4 * r + 2], cvs[4 * r + 3]]
    };
    // A window of the endless curve that covers two periods either side of the domain;
    // full knot vector `full[i]` is openNURBS knot `lo + i - 1`.
    let lo = -2 * (unique + d) as i64;
    let hi = 3 * (unique + d) as i64;
    let mut points: Vec<[f64; 4]> = (lo..hi).map(cv).collect();
    let mut full: Vec<f64> = (lo - 1..hi + d as i64).map(knot).collect();
    // The new seam: an existing knot within rounding of `t` is used as it is.
    let near = 1e-12 * period.abs().max(1.0);
    let existing = (d as i64 - 1..count as i64)
        .map(knot)
        .find(|k| (k - t).abs() <= near);
    let seam = match existing {
        Some(k) => k,
        None => {
            for q in -1..=2 {
                insert_knot_once(d, &mut full, &mut points, t + q as f64 * period);
            }
            t
        }
    };
    let new_unique = unique + usize::from(existing.is_none());
    let new_count = new_unique + d;
    // The last full index whose knot is the seam starts the new domain (openNURBS index
    // d - 1 of the result).
    let first = full
        .iter()
        .position(|k| *k > seam)
        .expect("knots past the seam")
        - 1;
    let s = first - d;
    let new_knots: Vec<f64> = full[s + 1..s + new_count + d].to_vec();
    let mut new_cvs: Vec<[f64; 4]> = points[s..s + new_count].to_vec();
    // The last `d` control points repeat the first ones exactly, as a periodic curve's do.
    for j in 0..d {
        new_cvs[new_unique + j] = new_cvs[j];
    }
    (new_knots, new_cvs.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearest::Nurbs;

    fn eval(order: usize, rational: bool, k: &[f64], c: &[f64], t: f64) -> [f64; 3] {
        Nurbs::new(order, k, c, rational).expect("valid").point(t)
    }

    fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
        let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    }

    /// Every point of the new curve is the old curve's point a parameter shift away, and
    /// the new curve starts at the old curve's point at the seam.
    fn same_shape(order: usize, rational: bool, k: &[f64], c: &[f64], t: f64) -> CurveData {
        let (nk, nc) = move_seam(order, rational, k, c, t)
            .expect("moved")
            .expect("not already there");
        let count = c.len() / 4;
        let (t0, t1) = (k[order - 2], k[count - 1]);
        let ncount = nc.len() / 4;
        let (s0, s1) = (nk[order - 2], nk[ncount - 1]);
        assert!((s0 - t).abs() < 1e-12, "starts at the seam: {s0} vs {t}");
        assert!(((s1 - s0) - (t1 - t0)).abs() < 1e-12, "same domain length");
        for i in 0..=400 {
            let u = s0 + (s1 - s0) * i as f64 / 400.0;
            let mut v = u;
            if v > t1 {
                v -= t1 - t0;
            }
            let (p, q) = (
                eval(order, rational, &nk, &nc, u),
                eval(order, rational, k, c, v.clamp(t0, t1)),
            );
            assert!(dist(p, q) < 1e-12, "u={u}: {p:?} vs {q:?}");
        }
        (nk, nc)
    }

    /// A uniform periodic cubic through a square's corners (repeated first 3).
    fn periodic_cubic(weights: [f64; 4]) -> CurveData {
        let pts = [[0.0, 0.0], [6.0, 0.0], [6.0, 6.0], [0.0, 6.0]];
        let n = 4 + 3;
        let knots: Vec<f64> = (0..n + 2).map(|i| i as f64 - 2.0).collect();
        let cvs = (0..n)
            .flat_map(|i| {
                let (p, w) = (pts[i % 4], weights[i % 4]);
                [p[0] * w, p[1] * w, 0.5 * w, w]
            })
            .collect();
        (knots, cvs)
    }

    /// The exact rational unit circle, clamped, 9 control points, degree 2.
    fn circle() -> CurveData {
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
        let knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        let cvs = pts
            .iter()
            .flat_map(|p| [p[0] * p[2], p[1] * p[2], 0.0, p[2]])
            .collect();
        (knots, cvs)
    }

    #[test]
    fn a_periodic_curve_stays_periodic_with_one_more_control_point() {
        let (k, c) = periodic_cubic([1.0; 4]);
        assert!(is_periodic(4, false, &k, &c));
        let (nk, nc) = same_shape(4, false, &k, &c, 1.37);
        assert_eq!(nc.len() / 4, c.len() / 4 + 1, "one control point added");
        assert!(is_periodic(4, false, &nk, &nc), "still periodic: {nk:?}");
    }

    #[test]
    fn a_rational_periodic_curve_keeps_its_shape() {
        let (k, c) = periodic_cubic([1.0, 2.5, 0.5, 1.5]);
        let (nk, nc) = same_shape(4, true, &k, &c, 3.9);
        assert!(is_periodic(4, true, &nk, &nc));
    }

    #[test]
    fn a_seam_on_a_knot_of_a_periodic_curve_only_rotates_it() {
        let (k, c) = periodic_cubic([1.0; 4]);
        let (nk, nc) = same_shape(4, false, &k, &c, 2.0);
        assert_eq!(nc.len(), c.len(), "no control point added");
        assert!(is_periodic(4, false, &nk, &nc));
        // The control points are the old ones in a rotated order.
        let rows: Vec<&[f64]> = c.chunks(4).collect();
        assert!(nc.chunks(4).all(|p| rows.contains(&p)));
    }

    #[test]
    fn a_clamped_circle_is_cut_and_joined_at_the_new_seam() {
        let (k, c) = circle();
        assert!(!is_periodic(3, true, &k, &c));
        for t in [0.5, 1.0, 2.75, 3.999] {
            let (nk, nc) = same_shape(3, true, &k, &c, t);
            // Clamped at the new ends: the new seam is the first control point.
            let w = nc[3];
            let start = [nc[0] / w, nc[1] / w, nc[2] / w];
            assert!(dist(start, eval(3, true, &k, &c, t)) < 1e-12);
            assert_eq!(nk[0], nk[1], "full multiplicity at the start");
        }
    }

    /// The ends of a closed rational curve may carry different weights; the two parts are
    /// joined with their weights scaled to meet.
    #[test]
    fn different_end_weights_are_scaled_to_meet() {
        let (k, mut c) = circle();
        let n = c.len();
        c[n - 4..].copy_from_slice(&[2.5, 0.0, 0.0, 2.5]);
        same_shape(3, true, &k, &c, 0.5);
        same_shape(3, true, &k, &c, 3.5);
    }

    #[test]
    fn the_seam_already_there_or_outside_the_domain_is_reported() {
        let (k, c) = circle();
        assert_eq!(move_seam(3, true, &k, &c, 0.0), Ok(None));
        assert_eq!(move_seam(3, true, &k, &c, 4.0), Ok(None));
        assert_eq!(move_seam(3, true, &k, &c, 4.5), Err(SeamError::OutOfDomain));
        assert_eq!(
            move_seam(3, true, &k, &c, f64::NAN),
            Err(SeamError::OutOfDomain)
        );
        assert_eq!(
            move_seam(3, true, &k[1..], &c, 1.0),
            Err(SeamError::Invalid)
        );
    }
}
