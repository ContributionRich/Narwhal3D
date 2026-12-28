// SPDX-License-Identifier: GPL-3.0-or-later
//! FitCrv's math: tolerance, end points and refusals.
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::fit_crv::{fit_crv, fit_crv_keeping_kinks, kinks, FitError};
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

/// A degree-1 polyline through `points` (homogeneous CVs, openNURBS knots).
fn polyline(points: &[[f64; 3]]) -> (usize, Vec<f64>, Vec<f64>) {
    let knots = (0..points.len()).map(|i| i as f64).collect();
    let cvs = points
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 1.0])
        .collect();
    (2, knots, cvs)
}

/// The turn (degrees) of a fitted curve's control polygon at CV `k` (k = 0: a closed
/// curve's seam).
fn turn_deg(cvs: &[f64], k: usize) -> f64 {
    let p = |i: usize| [cvs[i * 4], cvs[i * 4 + 1], cvs[i * 4 + 2]];
    // At the start of a closed curve the leg in is the last one.
    let before = if k == 0 { cvs.len() / 4 - 2 } else { k - 1 };
    let (a, b, c) = (p(before), p(k), p(k + 1));
    let l = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let m = [c[0] - b[0], c[1] - b[1], c[2] - b[2]];
    let dot = l[0] * m[0] + l[1] * m[1] + l[2] * m[2];
    let n = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (dot / (n(l) * n(m))).clamp(-1.0, 1.0).dacos().to_degrees()
}

/// The index of the CV at `point` (exactly), if any.
fn cv_at(cvs: &[f64], point: [f64; 3]) -> Option<usize> {
    (0..cvs.len() / 4).find(|&i| cvs[i * 4..i * 4 + 3] == point)
}

#[test]
fn kinks_are_found_only_where_the_curve_turns_past_the_angle() {
    let (o, k, c) = polyline(&[[0., 0., 0.], [10., 0., 0.], [10., 5., 0.], [20., 5.5, 0.]]);
    let deg = |a: f64| a.to_radians();
    assert_eq!(kinks(o, &k, &c, deg(10.0)), vec![1, 2]);
    // The second corner turns about 87 degrees: kept at 80, smoothed at 89.
    assert_eq!(kinks(o, &k, &c, deg(89.0)), vec![1]);
    assert_eq!(kinks(o, &k, &c, deg(180.0)), Vec::<usize>::new());
    // A circle is tangent-continuous at its double knots: no kinks.
    let (o, k, c) = circle(3.0);
    assert!(kinks(o, &k, &c, 1e-6).is_empty());
}

#[test]
fn angle_tolerance_keeps_a_sharp_corner_exactly() {
    let (o, k, c) = polyline(&[[0., 0., 0.], [10., 0., 0.], [10., 5., 0.]]);
    let f = fit_crv_keeping_kinks(o, &k, &c, false, 3, 0.01, 10f64.to_radians()).unwrap();
    assert_eq!(f.order, 4);
    let corner = cv_at(&f.cvs, [10., 0., 0.]).expect("the corner is a control point");
    assert!(
        (turn_deg(&f.cvs, corner) - 90.0).abs() < 1e-9,
        "the kink stays a kink"
    );
    // The knot at the corner has full multiplicity (the degree).
    let t = f.knots[corner];
    assert_eq!(f.knots.iter().filter(|&&u| u == t).count(), 3);
    assert!(f.deviation <= 0.01);
    assert_eq!(&f.cvs[..3], &[0., 0., 0.]);
    assert_eq!(&f.cvs[f.cvs.len() - 4..f.cvs.len() - 1], &[10., 5., 0.]);
    // Within the angle the corner is refit smoothly: the plain fit, no kink.
    let smooth = fit_crv_keeping_kinks(o, &k, &c, false, 3, 0.01, 179f64.to_radians());
    assert_eq!(smooth, fit_crv(o, &k, &c, false, 3, 0.01));
    let s = smooth.unwrap();
    assert!(kinks(s.order, &s.knots, &s.cvs, 10f64.to_radians()).is_empty());
}

#[test]
fn a_closed_square_keeps_all_four_corners_seam_included() {
    let (o, k, c) = polyline(&[
        [0., 0., 0.],
        [4., 0., 0.],
        [4., 4., 0.],
        [0., 4., 0.],
        [0., 0., 0.],
    ]);
    let f = fit_crv_keeping_kinks(o, &k, &c, false, 3, 0.001, 5f64.to_radians()).unwrap();
    for p in [[4., 0., 0.], [4., 4., 0.], [0., 4., 0.]] {
        let i = cv_at(&f.cvs, p).expect("corner kept");
        assert!((turn_deg(&f.cvs, i) - 90.0).abs() < 1e-9);
    }
    assert_eq!(
        &f.cvs[..3],
        &[0., 0., 0.],
        "the seam corner stays the end point"
    );
    assert_eq!(&f.cvs[f.cvs.len() - 4..f.cvs.len() - 1], &[0., 0., 0.]);
    assert!(f.deviation <= 0.001);
}

#[test]
fn a_loop_with_one_kink_and_a_smooth_seam_is_refused_by_name() {
    // A closed polyline whose seam is straight (start mid-edge) and one corner sharp.
    let (o, k, c) = polyline(&[
        [2., 0., 0.],
        [4., 0., 0.],
        [1., 3., 0.],
        [0., 0., 0.],
        [2., 0., 0.],
    ]);
    // Turns: 135 degrees at (4,0), about 117 at (1,3) and 108 at (0,0); only the first
    // passes 125, so the loop has one kink and a straight seam.
    let a = 125f64.to_radians();
    assert_eq!(kinks(o, &k, &c, a), vec![1]);
    assert_eq!(
        fit_crv_keeping_kinks(o, &k, &c, false, 3, 0.5, a),
        Err(FitError::LoneKink)
    );
    // At 110 degrees the (4,0) and (1,3) corners are both kept.
    // Each stays a kink (a corner of the control polygon at a full-multiplicity knot or the
    // closed curve's seam); the fitted legs leave it within the tolerance, so the angle
    // is close to, not exactly, the source's.
    let f = fit_crv_keeping_kinks(o, &k, &c, false, 3, 0.05, 110f64.to_radians()).unwrap();
    assert!(f.deviation <= 0.05);
    for (p, angle) in [([4., 0., 0.], 135.0), ([1., 3., 0.], 116.57)] {
        let i = cv_at(&f.cvs, p).expect("kept");
        assert!(
            (turn_deg(&f.cvs, i) - angle).abs() < 5.0,
            "{}",
            turn_deg(&f.cvs, i)
        );
        assert!(i == 0 || f.knots[i..i + 3].iter().all(|&u| u == f.knots[i]));
    }
}
