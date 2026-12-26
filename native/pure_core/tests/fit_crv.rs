// SPDX-License-Identifier: GPL-3.0-or-later
//! FitCrv's math: tolerance, end points and refusals.
use narwhal_pure_core::fit_crv::{fit_crv, FitError};
use narwhal_pure_core::nearest::Nurbs;

/// The exact rational circle of radius `r` about the origin.
fn circle(r: f64) -> (usize, Vec<f64>, Vec<f64>) {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let p = [
        (1., 0.),
        (1., 1.),
        (0., 1.),
        (-1., 1.),
        (-1., 0.),
        (-1., -1.),
        (0., -1.),
        (1., -1.),
        (1., 0.),
    ];
    let cvs = p
        .iter()
        .enumerate()
        .flat_map(|(i, &(x, y))| {
            let k = if i % 2 == 1 { w } else { 1.0 };
            [x * r * k, y * r * k, 0.0, k]
        })
        .collect();
    (3, vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], cvs)
}

/// The largest radius error of a fitted curve at `n` uniform parameters.
fn radius_error(order: usize, knots: &[f64], cvs: &[f64], r: f64, n: usize) -> f64 {
    let c = Nurbs::new(order, knots, cvs, false).unwrap();
    let (t0, t1) = c.domain();
    (0..n)
        .map(|i| {
            let p = c.point(t0 + (t1 - t0) * i as f64 / n as f64);
            ((p[0] * p[0] + p[1] * p[1]).sqrt() - r)
                .abs()
                .max(p[2].abs())
        })
        .fold(0.0, f64::max)
}

#[test]
fn a_refit_circle_stays_within_tolerance_of_the_true_radius() {
    let (order, knots, cvs) = circle(10.0);
    for (degree, tol) in [(3, 0.001), (3, 0.05), (5, 0.001), (2, 0.01)] {
        let f = fit_crv(order, &knots, &cvs, true, degree, tol).unwrap();
        assert_eq!(f.degree, degree);
        assert!(f.deviation <= tol, "{}", f.deviation);
        let e = radius_error(f.order, &f.knots, &f.cvs, 10.0, 1000);
        assert!(e <= tol, "degree {degree} tol {tol}: {e}");
        // The reported value is the radius error itself, to the sampling.
        assert!(f.deviation >= e - 1e-12, "{} < {e}", f.deviation);
    }
}

#[test]
fn a_wider_tolerance_needs_fewer_points() {
    let (order, knots, cvs) = circle(10.0);
    let n = |tol| {
        fit_crv(order, &knots, &cvs, true, 3, tol)
            .unwrap()
            .point_count
    };
    assert!(n(0.1) < n(0.001), "{} {}", n(0.1), n(0.001));
}

#[test]
fn a_tolerance_that_cannot_be_met_gives_no_curve() {
    let (order, knots, cvs) = circle(10.0);
    let Err(FitError::Unreachable { best }) = fit_crv(order, &knots, &cvs, true, 3, 1e-13) else {
        panic!("a circle is not a polynomial curve");
    };
    assert!(best > 1e-13 && best < 1e-3, "{best}");
}

#[test]
fn an_open_curve_keeps_its_end_points_exactly() {
    let knots = [0., 0., 0., 1., 2., 2., 2.];
    let cvs = [
        0.1, 0.2, 0.3, 1., 1.7, 5.1, 0., 1., 4.2, -3.3, 1., 1., 7., 2., 2., 1., 9.3, 0.7, 0.1, 1.,
    ];
    let f = fit_crv(4, &knots, &cvs, false, 5, 0.01).unwrap();
    assert_eq!(f.cvs[..3], cvs[..3]);
    assert_eq!(f.cvs[f.cvs.len() - 4..f.cvs.len() - 1], cvs[16..19]);
    assert!(!f.closed);
}

#[test]
fn a_corner_is_refused_and_bad_options_are_refused() {
    let knots = [0., 1., 2.];
    let cvs = [0., 0., 0., 1., 5., 0., 0., 1., 5., 5., 0., 1.];
    assert!(matches!(
        fit_crv(2, &knots, &cvs, false, 3, 1e-4),
        Err(FitError::Unreachable { .. })
    ));
    // Degree 1 with a point on the corner is the polyline itself.
    let f = fit_crv(2, &knots, &cvs, false, 1, 1e-6).unwrap();
    assert_eq!(f.point_count, 3);
    for (degree, tol) in [(0, 0.1), (12, 0.1), (3, 0.0), (3, -1.0), (3, f64::NAN)] {
        assert_eq!(
            fit_crv(2, &knots, &cvs, false, degree, tol),
            Err(FitError::BadOption)
        );
    }
}
