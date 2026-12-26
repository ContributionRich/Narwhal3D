//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! A NURBS curve with a uniform knot vector and the same control points (`MakeUniform`).
//!
//! Only the knot vector changes: every span gets the same parameter length over the
//! curve's own domain, so every control point influences the curve in the same way. The
//! control points, weights, degree and domain stay, so the shape changes slightly whenever
//! the knots were not uniform already. The result is an exact NURBS curve; nothing is fitted
//! or sampled.
//!
//! OURS (design decision): a clamped curve stays clamped (full end multiplicity, uniform
//! interior knots) and a periodic curve stays periodic (all knots evenly spaced, so the
//! repeated control points still close it smoothly). A curve that is neither has no knot
//! structure this command can keep, and is refused as not supported yet.

use crate::nearest::Nurbs;
use crate::surface_offset::curve_is_periodic;

/// What happens to one curve.
#[derive(Debug, Clone, PartialEq)]
pub enum Uniform {
    /// The new knot vector (openNURBS form); the control points are the input's.
    Knots(Vec<f64>),
    /// The knots are uniform already.
    Unchanged,
    /// Neither clamped nor periodic: not supported yet.
    Unsupported,
}

/// The curve could not be read: its degree, knots or control points are inconsistent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidCurve;

/// The uniform knot vector for a curve of `degree` with `knots` (openNURBS form) and `cvs`
/// (four doubles per control point, homogeneous when `rational`).
pub fn make_uniform(
    degree: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<Uniform, InvalidCurve> {
    let order = degree + 1;
    Nurbs::new(order, knots, cvs, rational).ok_or(InvalidCurve)?;
    let cv_count = cvs.len() / 4;
    let n = knots.len();
    let (a, b) = (knots[degree - 1], knots[n - degree]);
    let spans = cv_count - degree;
    let step = |i: f64| a + (b - a) * i / spans as f64;
    let dim = 3 + usize::from(rational);
    let rows: Vec<f64> = cvs
        .chunks_exact(4)
        .flat_map(|p| p[..dim].to_vec())
        .collect();
    let want: Vec<f64> = if degree >= 2 && curve_is_periodic(order, dim, rational, knots, &rows) {
        (0..n)
            .map(|i| match i as isize - (degree as isize - 1) {
                0 => a,
                k if k == spans as isize => b,
                k => step(k as f64),
            })
            .collect()
    } else if knots[0] == a && knots[n - 1] == b {
        (0..n)
            .map(|i| {
                if i < degree {
                    a
                } else if i >= n - degree {
                    b
                } else {
                    step((i + 1 - degree) as f64)
                }
            })
            .collect()
    } else {
        return Ok(Uniform::Unsupported);
    };
    if want == knots {
        return Ok(Uniform::Unchanged);
    }
    Ok(Uniform::Knots(want))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cvs(count: usize) -> Vec<f64> {
        (0..count)
            .flat_map(|i| [i as f64, (i * i % 5) as f64, 0.0, 1.0])
            .collect()
    }

    #[test]
    fn a_clamped_cubic_gets_even_interior_knots_on_its_own_domain() {
        // 6 control points, 3 spans on [2, 8]; the uneven interior 3, 7 becomes 4, 6.
        let knots = [2.0, 2.0, 2.0, 3.0, 7.0, 8.0, 8.0, 8.0];
        let got = make_uniform(3, &knots, &cvs(6), false).unwrap();
        assert_eq!(
            got,
            Uniform::Knots(vec![2.0, 2.0, 2.0, 4.0, 6.0, 8.0, 8.0, 8.0])
        );
        // Uniform already: nothing changes.
        let again = [2.0, 2.0, 2.0, 4.0, 6.0, 8.0, 8.0, 8.0];
        assert_eq!(
            make_uniform(3, &again, &cvs(6), false),
            Ok(Uniform::Unchanged)
        );
    }

    #[test]
    fn a_multiple_interior_knot_is_spread_out() {
        let knots = [0.0, 0.0, 1.0, 1.0, 4.0, 4.0];
        assert_eq!(
            make_uniform(2, &knots, &cvs(5), false),
            Ok(Uniform::Knots(vec![
                0.0,
                0.0,
                4.0 / 3.0,
                8.0 / 3.0,
                4.0,
                4.0
            ]))
        );
    }

    #[test]
    fn a_degree_one_polyline_gets_even_parameters() {
        let knots = [0.0, 1.0, 5.0, 6.0];
        assert_eq!(
            make_uniform(1, &knots, &cvs(4), false),
            Ok(Uniform::Knots(vec![0.0, 2.0, 4.0, 6.0]))
        );
    }

    #[test]
    fn a_periodic_curve_stays_periodic_and_closed() {
        // A periodic quadratic through 4 points: 6 control points, the first two repeated.
        let square = [[0.0, 0.0], [6.0, 0.0], [6.0, 6.0], [0.0, 6.0]];
        let cvs: Vec<f64> = (0..6)
            .flat_map(|i| [square[i % 4][0], square[i % 4][1], 0.0, 1.0])
            .collect();
        // Spacing 1, 3, 1, 3 repeats, as a periodic knot vector must; domain [0, 8].
        let knots = [-3.0, 0.0, 1.0, 4.0, 5.0, 8.0, 9.0];
        let Uniform::Knots(got) = make_uniform(2, &knots, &cvs, false).unwrap() else {
            panic!("not changed");
        };
        assert_eq!(got, [-2.0, 0.0, 2.0, 4.0, 6.0, 8.0, 10.0]);
        let dim = 3;
        let rows: Vec<f64> = cvs
            .chunks_exact(4)
            .flat_map(|p| p[..dim].to_vec())
            .collect();
        assert!(curve_is_periodic(3, dim, false, &got, &rows));
        let c = Nurbs::new(3, &got, &cvs, false).unwrap();
        let (p, q) = (c.point(0.0), c.point(8.0));
        assert!((0..3).all(|k| (p[k] - q[k]).abs() < 1e-12), "{p:?} {q:?}");
    }

    #[test]
    fn a_rational_curve_keeps_its_weights_and_only_its_knots_change() {
        let mut points = cvs(4);
        points[7] = 2.0;
        points[4] *= 2.0;
        let knots = [0.0, 0.0, 0.5, 3.0, 3.0];
        assert_eq!(
            make_uniform(2, &knots, &points, true),
            Ok(Uniform::Knots(vec![0.0, 0.0, 1.5, 3.0, 3.0]))
        );
    }

    #[test]
    fn an_unclamped_open_curve_is_not_supported_and_bad_data_is_refused() {
        let knots = [-1.0, 0.0, 1.0, 2.0, 3.0, 4.5, 6.0];
        assert_eq!(
            make_uniform(2, &knots, &cvs(6), false),
            Ok(Uniform::Unsupported)
        );
        let knots = [0.0, 0.0, 1.0, 2.0, 2.0];
        assert_eq!(
            make_uniform(2, &knots[1..], &cvs(4), false),
            Err(InvalidCurve)
        );
        assert_eq!(make_uniform(0, &knots, &cvs(4), false), Err(InvalidCurve));
    }
}
