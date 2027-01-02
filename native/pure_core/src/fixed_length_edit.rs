//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! A point of a NURBS curve dragged to a new place while the curve keeps its length
//! (`FixedLengthCrvEdit`, #1861).
//!
//! MEASURED (reference help, FixedLengthCrvEdit): "allows dragging points on a curve to
//! change its shape without changing the curve's length"; steps "Select a curve. Pick a
//! point on the curve. Pick a point to move to."
//!
//! OURS (flagged), the shape chosen:
//! 1. The picked curve point moves onto the target by the smallest change of the control
//!    points that does it: every control point `i` moves by `delta * N_i(t) / sum N_j(t)^2`
//!    (`N` the B-spline basis at the picked parameter `t`), so the curve passes through the
//!    target at `t` and keeps its degree and knots.
//! 2. That curve is scaled about the target by `L / length`: a uniform scale keeps the
//!    target on the curve and multiplies the length exactly, so the result has the original
//!    length `L`.
//!
//! The result is measured (length and the point at `t`) and refused when either is off by
//! more than the tolerance; rational and periodic curves are refused as not implemented yet.

use crate::detmath::DetMath;
use crate::arclength::nurbs_curve_length;
use crate::nearest::Nurbs;

type P3 = [f64; 3];

/// Why a drag is refused.
#[derive(Clone, Debug, PartialEq)]
pub enum DragRefusal {
    Invalid,
    Rational,
    Periodic,
    /// The dragged curve has no length to scale.
    Degenerate,
    /// The measured result is not within the tolerance (the amount it is off).
    Missed(f64),
}

impl DragRefusal {
    pub fn message(&self) -> String {
        match self {
            Self::Invalid => "the curve data is not valid".into(),
            Self::Rational => {
                "rational curves (arcs, circles, conics) are not implemented yet".into()
            }
            Self::Periodic => "periodic curves are not implemented yet".into(),
            Self::Degenerate => "the curve would have no length; nothing changed".into(),
            Self::Missed(d) => {
                format!("no curve of the same length through that point was found (off by {d:e})")
            }
        }
    }
}

fn length(order: usize, knots: &[f64], cvs: &[f64]) -> Result<f64, DragRefusal> {
    nurbs_curve_length(order, knots, cvs, false).map_err(|_| DragRefusal::Invalid)
}

/// The basis functions of the curve at `t`, one per control point.
fn basis(order: usize, knots: &[f64], count: usize, t: f64) -> Result<Vec<f64>, DragRefusal> {
    let mut unit = vec![0.0; count * 4];
    (0..count).for_each(|i| unit[i * 4 + 3] = 1.0);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        unit[i * 4] = 1.0;
        let n = Nurbs::new(order, knots, &unit, false).ok_or(DragRefusal::Invalid)?;
        out.push(n.point(t)[0]);
        unit[i * 4] = 0.0;
    }
    Ok(out)
}

/// The control points (homogeneous, weight 1) of the curve with its point at `t` moved to
/// `target` and its length kept, within `tol`; with the measured length.
pub fn drag(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    t: f64,
    target: P3,
    tol: f64,
) -> Result<(Vec<f64>, f64), DragRefusal> {
    let curve = Nurbs::new(order, knots, cvs, rational).ok_or(DragRefusal::Invalid)?;
    if rational && cvs.chunks_exact(4).any(|c| c[3] != 1.0) {
        return Err(DragRefusal::Rational);
    }
    // openNURBS clamped ends have `order - 1` equal knots; a periodic curve does not.
    let clamped = |k: &[f64]| k.windows(2).all(|w| w[0] == w[1]);
    if !clamped(&knots[..order - 1]) || !clamped(&knots[knots.len() + 1 - order..]) {
        return Err(DragRefusal::Periodic);
    }
    let (t0, t1) = curve.domain();
    if !(t0..=t1).contains(&t) || !target.iter().all(|x| x.is_finite()) {
        return Err(DragRefusal::Invalid);
    }
    let count = cvs.len() / 4;
    let want = length(order, knots, cvs)?;
    let at = curve.point(t);
    let delta: P3 = std::array::from_fn(|k| target[k] - at[k]);
    let n = basis(order, knots, count, t)?;
    let sum: f64 = n.iter().map(|x| x * x).sum();
    if sum <= 0.0 {
        return Err(DragRefusal::Invalid);
    }
    let mut moved: Vec<f64> = cvs.to_vec();
    for (i, w) in n.iter().enumerate() {
        (0..3).for_each(|k| moved[i * 4 + k] += delta[k] * w / sum);
        moved[i * 4 + 3] = 1.0;
    }
    let have = length(order, knots, &moved)?;
    if have.is_nan() || have <= tol.max(f64::MIN_POSITIVE) {
        return Err(DragRefusal::Degenerate);
    }
    let s = want / have;
    for c in moved.chunks_exact_mut(4) {
        (0..3).for_each(|k| c[k] = target[k] + s * (c[k] - target[k]));
    }
    // Measured, not assumed.
    let got = length(order, knots, &moved)?;
    let made = Nurbs::new(order, knots, &moved, false).ok_or(DragRefusal::Invalid)?;
    let p = made.point(t);
    let off = (0..3)
        .map(|k| (p[k] - target[k]).dpowi(2))
        .sum::<f64>()
        .sqrt();
    let worst = off.max((got - want).abs());
    if worst > tol {
        return Err(DragRefusal::Missed(worst));
    }
    Ok((moved, got))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A degree-3 open curve with five control points.
    fn curve() -> (usize, Vec<f64>, Vec<f64>) {
        let pts = [[0.0, 0.0], [2.0, 1.0], [4.0, -1.0], [7.0, 0.5], [10.0, 0.0]];
        let cvs = pts.iter().flat_map(|p| [p[0], p[1], 0.0, 1.0]).collect();
        (4, vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0], cvs)
    }

    #[test]
    fn the_dragged_curve_keeps_its_length_and_meets_the_target() {
        let (order, knots, cvs) = curve();
        let want = length(order, &knots, &cvs).unwrap();
        let target = [5.0, 3.0, 1.0];
        let (moved, got) = drag(order, &knots, &cvs, false, 0.4, target, 1e-6).unwrap();
        assert!((got - want).abs() < 1e-9, "{got} {want}");
        let m = Nurbs::new(order, &knots, &moved, false).unwrap();
        let p = m.point(0.4);
        assert!((0..3).all(|k| (p[k] - target[k]).abs() < 1e-9), "{p:?}");
        assert_eq!(moved.len(), cvs.len(), "same degree, knots and count");
        assert_ne!(moved, cvs);
    }

    #[test]
    fn rational_and_periodic_curves_are_refused() {
        let (order, knots, mut cvs) = curve();
        cvs[7] = 2.0;
        assert_eq!(
            drag(order, &knots, &cvs, true, 0.4, [1.0; 3], 1e-6).err(),
            Some(DragRefusal::Rational)
        );
        let (order, _, cvs) = curve();
        let knots = vec![-1.0, -0.5, 0.0, 0.5, 1.0, 1.5, 2.0];
        assert_eq!(
            drag(order, &knots, &cvs, false, 0.4, [1.0; 3], 1e-6).err(),
            Some(DragRefusal::Periodic)
        );
    }
}
