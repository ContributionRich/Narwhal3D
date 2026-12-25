//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! A periodic NURBS curve as a clamped one of the same shape (`MakeNonPeriodic`, #1207).
//!
//! A periodic curve's knots run past both ends of its domain, so it starts and ends at no
//! control point. Raising each end knot to full multiplicity (openNURBS `ClampEnd(2)`, the
//! exact arithmetic already ported in `curvex`) makes the first and last control points the
//! curve's own ends. Only the `degree - 1` control points at each end move; the degree, the
//! domain, the parameterisation, the weights' meaning and the number of control points stay.
//! Nothing is fitted or sampled.

use crate::curvex::Curve;
use crate::nearest::Nurbs;
use crate::surface_offset::curve_is_periodic;

/// The clamped curve's knots and control points; the degree is the input's.
#[derive(Debug, Clone, PartialEq)]
pub struct Clamped {
    pub knots: Vec<f64>,
    /// Four doubles per control point, homogeneous when the input is rational.
    pub cvs: Vec<f64>,
}

/// The curve could not be read: its degree, knots or control points are inconsistent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidCurve;

/// Clamp both ends of a periodic curve, or `None` when the curve is not periodic (openNURBS
/// `ON_NurbsCurve::IsPeriodic`: periodic knots, and the last `degree` control points repeat
/// the first). `knots` are in openNURBS form and `cvs` hold four doubles per control point.
pub fn make_nonperiodic(
    degree: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<Option<Clamped>, InvalidCurve> {
    let order = degree + 1;
    Nurbs::new(order, knots, cvs, rational).ok_or(InvalidCurve)?;
    // `curve_is_periodic` reads only the doubles a control point really has.
    let dim = 3 + usize::from(rational);
    let rows: Vec<f64> = cvs
        .chunks_exact(4)
        .flat_map(|p| p[..dim].to_vec())
        .collect();
    if !curve_is_periodic(order, dim, rational, knots, &rows) {
        return Ok(None);
    }
    let mut curve = Curve {
        order,
        cv_count: cvs.len() / 4,
        rational,
        cvs: cvs.to_vec(),
        knots: knots.to_vec(),
    };
    curve.clamp_ends();
    Ok(Some(Clamped {
        knots: curve.knots,
        cvs: curve.cvs,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A uniform periodic curve on `0..points.len()` through the given homogeneous points,
    /// the first `degree` repeated at the end.
    fn periodic(degree: usize, points: &[[f64; 4]]) -> (Vec<f64>, Vec<f64>) {
        let n = points.len() + degree;
        let knots = (0..n + degree - 1).map(|i| i as f64 - (degree as f64 - 1.0));
        let cvs = points.iter().cycle().take(n).flatten().copied();
        (knots.collect(), cvs.collect())
    }

    const SQUARE: [[f64; 4]; 4] = [
        [0.0, 0.0, 0.0, 1.0],
        [6.0, 0.0, 0.0, 1.0],
        [6.0, 6.0, 0.0, 1.0],
        [0.0, 6.0, 0.0, 1.0],
    ];

    fn assert_near(got: &[f64], want: &[f64]) {
        assert_eq!(got.len(), want.len());
        for (i, (g, w)) in got.iter().zip(want).enumerate() {
            assert!((g - w).abs() < 1e-12, "value {i}: {g} is not {w}");
        }
    }

    /// Both curves give the same point at 101 parameters across the one shared domain.
    fn assert_same_shape(degree: usize, rational: bool, before: (&[f64], &[f64]), after: &Clamped) {
        let a = Nurbs::new(degree + 1, before.0, before.1, rational).unwrap();
        let b = Nurbs::new(degree + 1, &after.knots, &after.cvs, rational).unwrap();
        assert_eq!(a.domain(), b.domain());
        let (t0, t1) = a.domain();
        for i in 0..=100 {
            let t = t0 + (t1 - t0) * i as f64 / 100.0;
            let (p, q) = (a.point(t), b.point(t));
            assert!(
                (0..3).all(|k| (p[k] - q[k]).abs() < 1e-9),
                "{t}: {p:?} {q:?}"
            );
        }
    }

    // Expected control points are worked out by hand from the B-spline's knot averages. With
    // unit knots a cubic's end point is (P0 + 4 P1 + P2) / 6 and the control points next to
    // it are (2 P1 + P2) / 3 after the start and (P4 + 2 P5) / 3 before the end.
    #[test]
    fn a_periodic_cubic_gets_hand_derived_clamped_ends() {
        let (knots, cvs) = periodic(3, &SQUARE);
        assert_eq!(knots, [-2.0, -1.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        let got = make_nonperiodic(3, &knots, &cvs, false).unwrap().unwrap();
        assert_eq!(got.knots, [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0]);
        let want = [
            [5.0, 1.0, 0.0, 1.0],
            [6.0, 2.0, 0.0, 1.0],
            [6.0, 6.0, 0.0, 1.0],
            [0.0, 6.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            [4.0, 0.0, 0.0, 1.0],
            [5.0, 1.0, 0.0, 1.0],
        ];
        assert_near(&got.cvs, &want.concat());
        assert_same_shape(3, false, (&knots, &cvs), &got);
    }

    // A quadratic with unit knots starts halfway between its first two control points.
    #[test]
    fn a_periodic_quadratic_starts_halfway_along_its_first_leg() {
        let (knots, cvs) = periodic(2, &SQUARE);
        let got = make_nonperiodic(2, &knots, &cvs, false).unwrap().unwrap();
        assert_eq!(got.knots, [0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0]);
        assert_near(&got.cvs[..4], &[3.0, 0.0, 0.0, 1.0]);
        assert_near(
            &got.cvs[4..20],
            &SQUARE[1..]
                .iter()
                .chain(&SQUARE[..1])
                .copied()
                .collect::<Vec<_>>()
                .concat(),
        );
        assert_near(&got.cvs[20..], &[3.0, 0.0, 0.0, 1.0]);
        assert_same_shape(2, false, (&knots, &cvs), &got);
    }

    // The averages act on x*w, y*w, z*w and w alike: with weights 1, 4, 1 at the start the
    // end weight is (1 + 16 + 1) / 6 = 3, and x*w is (0 + 4 * 24 + 6) / 6 = 17.
    #[test]
    fn a_rational_curve_averages_its_weights_too() {
        let points = [SQUARE[0], [24.0, 0.0, 0.0, 4.0], SQUARE[2], SQUARE[3]];
        let (knots, cvs) = periodic(3, &points);
        let got = make_nonperiodic(3, &knots, &cvs, true).unwrap().unwrap();
        assert_near(&got.cvs[..4], &[17.0, 1.0, 0.0, 3.0]);
        assert_same_shape(3, true, (&knots, &cvs), &got);
    }

    #[test]
    fn uneven_knots_and_a_high_degree_keep_the_shape() {
        // The knot steps 1, 2, 0.5, 3 repeat, as a periodic knot vector must.
        let (_, cvs) = periodic(3, &SQUARE);
        let knots = [-3.5, -3.0, 0.0, 1.0, 3.0, 3.5, 6.5, 7.5, 9.5];
        let got = make_nonperiodic(3, &knots, &cvs, false).unwrap().unwrap();
        assert_eq!(got.knots, [0.0, 0.0, 0.0, 1.0, 3.0, 3.5, 6.5, 6.5, 6.5]);
        assert_same_shape(3, false, (&knots, &cvs), &got);
        let ring: Vec<[f64; 4]> = (0..7)
            .map(|i| {
                [
                    f64::from(i * i % 7),
                    f64::from(i % 3),
                    f64::from(i % 2),
                    1.0,
                ]
            })
            .collect();
        let (knots, cvs) = periodic(5, &ring);
        let got = make_nonperiodic(5, &knots, &cvs, false).unwrap().unwrap();
        assert_eq!(got.knots[..5], [0.0; 5]);
        assert_eq!(got.knots[got.knots.len() - 5..], [7.0; 5]);
        assert_same_shape(5, false, (&knots, &cvs), &got);
    }

    #[test]
    fn a_curve_that_is_not_periodic_is_left_alone() {
        let (knots, mut cvs) = periodic(3, &SQUARE);
        let clamped = make_nonperiodic(3, &knots, &cvs, false).unwrap().unwrap();
        let again = make_nonperiodic(3, &clamped.knots, &clamped.cvs, false);
        assert_eq!(again, Ok(None), "clamping twice changes nothing");
        // Periodic knots alone do not make a curve periodic: its ends must repeat too.
        let last = cvs.len() - 4;
        cvs[last] += 1.0;
        assert_eq!(make_nonperiodic(3, &knots, &cvs, false), Ok(None));
        // A rational curve's weights must repeat as well.
        let (knots, mut cvs) = periodic(3, &SQUARE);
        cvs[last + 3] = 2.0;
        assert_eq!(make_nonperiodic(3, &knots, &cvs, true), Ok(None));
    }

    #[test]
    fn inconsistent_curve_data_is_refused() {
        let (knots, cvs) = periodic(3, &SQUARE);
        for (degree, knots, cvs) in [
            (0, &knots[..], &cvs[..]),
            (3, &knots[1..], &cvs[..]),
            (3, &knots[..], &cvs[4..]),
        ] {
            assert_eq!(
                make_nonperiodic(degree, knots, cvs, false),
                Err(InvalidCurve)
            );
        }
    }
}
