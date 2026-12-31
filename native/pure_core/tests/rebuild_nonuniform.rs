// SPDX-License-Identifier: GPL-3.0-or-later
//! RebuildCrvNonUniform's math: tolerance, limit, end points, corners and the seam.
use narwhal_pure_core::fit_crv::{measured_deviation, FitError};
use narwhal_pure_core::nearest::Nurbs;
use narwhal_pure_core::rebuild_curve::rebuild_curve;
use narwhal_pure_core::rebuild_nonuniform::{least_points, rebuild_nonuniform, NonUniform};

type Crv = (usize, Vec<f64>, Vec<f64>, bool);
const ANGLE: f64 = 0.017;

fn rebuild(c: &Crv, degree: usize, tol: f64, max: usize) -> Result<NonUniform, FitError> {
    rebuild_nonuniform(c.0, &c.1, &c.2, c.3, degree, tol, max, ANGLE)
}
fn nurbs(c: &Crv) -> Nurbs<'_> {
    Nurbs::new(c.0, &c.1, &c.2, c.3).unwrap()
}
/// The first `quarters` quarters of the exact circle of radius `r` about the origin.
fn arc(r: f64, quarters: usize) -> Crv {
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
    let cvs = p[..2 * quarters + 1]
        .iter()
        .enumerate()
        .flat_map(|(i, &(x, y))| {
            let k = if i % 2 == 1 { w } else { 1.0 };
            [x * r * k, y * r * k, 0.0, k]
        })
        .collect();
    let knots = (0..=quarters).flat_map(|k| [k as f64; 2]).collect();
    (3, knots, cvs, true)
}
fn polyline(points: &[[f64; 3]]) -> Crv {
    let cvs = points
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 1.0])
        .collect();
    (2, (0..points.len()).map(|i| i as f64).collect(), cvs, false)
}
/// The largest radius error at 5000 parameters, by evaluation alone.
fn radius_error(f: &NonUniform, r: f64) -> f64 {
    let c = Nurbs::new(f.curve.order, &f.curve.knots, &f.curve.cvs, false).unwrap();
    let (a, b) = c.domain();
    (0..=5000)
        .map(|i| {
            let p = c.point(a + (b - a) * f64::from(i) / 5000.0);
            let d = (p[0] * p[0] + p[1] * p[1]).sqrt() - r;
            d.abs().max(p[2].abs())
        })
        .fold(0.0, f64::max)
}
fn ends(f: &NonUniform) -> [[f64; 3]; 2] {
    let c = &f.curve.cvs;
    let n = c.len();
    [[c[0], c[1], c[2]], [c[n - 4], c[n - 3], c[n - 2]]]
}

#[test]
fn an_arc_is_within_the_tolerance_and_keeps_its_end_points() {
    for (degree, tol) in [(3, 1e-4), (2, 1e-3), (5, 1e-6), (1, 0.01)] {
        let src = arc(10.0, 3);
        let f = rebuild(&src, degree, tol, 300).unwrap();
        assert!(
            f.reached && f.curve.deviation <= tol,
            "{degree}: {}",
            f.curve.deviation
        );
        assert_eq!((f.curve.order, f.curve.degree), (degree + 1, degree));
        let e = radius_error(&f, 10.0);
        assert!(e <= tol && f.curve.deviation >= e - 1e-9, "{degree}: {e}");
        let c = nurbs(&src);
        let (a, b) = c.domain();
        assert_eq!(ends(&f), [c.point(a), c.point(b)]);
    }
}

#[test]
fn a_limit_that_is_too_small_gives_the_best_curve_and_says_so() {
    let src = arc(10.0, 3);
    let few = rebuild(&src, 3, 1e-8, 6).unwrap();
    assert!(!few.reached);
    assert_eq!(few.curve.point_count, 6);
    assert_eq!(few.curve.cvs.len(), 24);
    let e = radius_error(&few, 10.0);
    assert!(few.curve.deviation > 1e-8 && few.curve.deviation >= e - 1e-9);
    let more = rebuild(&src, 3, 1e-8, 12).unwrap();
    assert!(!more.reached && more.curve.deviation < 0.2 * few.curve.deviation);
}

/// Two long lines with a small exact arc between them: the knots go to the arc, so far
/// closer than as many points with equal spans.
#[test]
fn the_knots_go_where_the_curve_bends() {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let cvs = vec![
        0.,
        0.,
        0.,
        1.,
        30.,
        0.,
        0.,
        1.,
        60.,
        0.,
        0.,
        1.,
        61. * w,
        0.,
        0.,
        w,
        61.,
        1.,
        0.,
        1.,
        61.,
        31.,
        0.,
        1.,
        61.,
        61.,
        0.,
        1.,
    ];
    let src: Crv = (3, vec![0., 0., 1., 1., 2., 2., 3., 3.], cvs, true);
    let f = rebuild(&src, 3, 1e-3, 100).unwrap();
    assert!(f.reached);
    // As many points with equal spans are far off.
    let n = f.curve.point_count;
    let uniform = rebuild_curve(src.0, &src.1, &src.2, true, n, 3, false, 1e-6).unwrap();
    assert!(uniform.deviation > 0.02, "{n}: {}", uniform.deviation);
    let spans = f.curve.knots.windows(2).map(|w| w[1] - w[0]);
    let (lo, hi) = spans
        .filter(|d| *d > 0.0)
        .fold((f64::MAX, 0.0f64), |m, d| (m.0.min(d), m.1.max(d)));
    assert!(hi >= 8.0 * lo, "{lo} {hi}");
}

/// A curve that has the asked form already comes back with its own knots and points.
#[test]
fn a_curve_of_that_form_already_keeps_its_points() {
    let cvs = vec![
        0., 0., 0., 1., 30., 0., 0., 1., 60., 0., 2., 1., 61., 0., 0., 1., 61., 1., 0., 1., 61.,
        30., 0., 1., 61., 60., 0., 1.,
    ];
    let src: Crv = (4, vec![0., 0., 0., 1., 1.5, 4., 5., 5., 5.], cvs, false);
    let f = rebuild(&src, 3, 1e-6, 100).unwrap();
    assert!(f.reached);
    assert_eq!(f.curve.knots, src.1);
    for (a, b) in f.curve.cvs.iter().zip(&src.2) {
        assert!((a - b).abs() < 1e-8, "{a} {b}");
    }
}

/// An uneven parameter does no harm: a line that runs ten times faster at its end is one
/// span.
#[test]
fn an_uneven_parameter_costs_no_points() {
    let src: Crv = (
        3,
        vec![0., 0., 1., 1., 2., 2.],
        vec![
            0., 0., 0., 1., 0.5, 0., 0., 1., 1., 0., 0., 1., 9., 0., 0., 1., 20., 0., 0., 1.,
        ],
        false,
    );
    let f = rebuild(&src, 3, 1e-6, 100).unwrap();
    assert!(f.reached && f.curve.point_count == 4, "{:?}", f.curve);
}

#[test]
fn a_sharp_corner_is_kept_exactly() {
    let src = polyline(&[[0., 0., 0.], [5., 0., 0.], [5., 5., 1.]]);
    let f = rebuild(&src, 3, 1e-6, 100).unwrap();
    assert!(f.reached);
    assert_eq!(f.curve.point_count, 7, "one span on each side");
    assert_eq!(f.curve.cvs[12..15], [5.0, 0.0, 0.0]);
    // No room for the corner: a smooth curve that says how far off it is.
    let f = rebuild(&src, 3, 1e-6, 6).unwrap();
    assert!(!f.reached && f.curve.point_count == 6);
    assert!(f.curve.deviation > 0.01);
}

/// A closed smooth curve stays closed, with one tangent at its seam; a closed one with a
/// corner at the seam keeps the corner.
#[test]
fn a_closed_curve_has_no_new_corner_at_its_seam() {
    let f = rebuild(&arc(5.0, 4), 3, 1e-4, 100).unwrap();
    assert!(f.reached && f.curve.closed);
    assert!(radius_error(&f, 5.0) <= 1e-4);
    let [a, b] = ends(&f);
    assert_eq!(a, b);
    let c = Nurbs::new(4, &f.curve.knots, &f.curve.cvs, false).unwrap();
    let (t0, t1) = c.domain();
    let (d0, d1) = (c.point_and_tangent(t0)[1], c.point_and_tangent(t1)[1]);
    let turn = d0[0] * d1[1] - d0[1] * d1[0];
    assert!(turn.abs() < 1e-12 && d0[1] * d1[1] > 0.0, "{d0:?} {d1:?}");

    let square = polyline(&[
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 2., 0.],
        [0., 2., 0.],
        [0., 0., 0.],
    ]);
    let f = rebuild(&square, 3, 1e-6, 100).unwrap();
    assert!(f.reached && f.curve.point_count == 13);
}

/// The given deviation is the one between the two curves, measured another way.
#[test]
fn the_deviation_is_the_measured_one() {
    let bend: Crv = (
        4,
        vec![0., 0., 0., 1., 2., 2., 2.],
        vec![
            0., 0., 0., 1., 1., 6., 0., 1., 5., -4., 1., 1., 7., 2., 2., 1., 9., 0., 0., 1.,
        ],
        false,
    );
    for (src, degree, tol, max) in [
        (arc(10.0, 2), 3, 1e-3, 100),
        (arc(10.0, 3), 2, 1e-9, 9),
        (bend, 2, 1e-2, 100),
    ] {
        let f = rebuild(&src, degree, tol, max).unwrap();
        let fit = Nurbs::new(degree + 1, &f.curve.knots, &f.curve.cvs, false).unwrap();
        let (got, want) = (f.curve.deviation, measured_deviation(&nurbs(&src), &fit));
        assert!((got - want).abs() <= 1e-3 * want, "{got} {want}");
    }
}

#[test]
fn bad_options_and_curves_are_refused() {
    let src = arc(1.0, 1);
    for (degree, tol, max) in [
        (0, 0.1, 100),
        (12, 0.1, 100),
        (3, 0.0, 100),
        (3, f64::NAN, 100),
        (3, 0.1, 3),
        (3, 0.1, 501),
    ] {
        assert_eq!(rebuild(&src, degree, tol, max), Err(FitError::BadOption));
    }
    let circle = arc(1.0, 4);
    assert_eq!(least_points(3, true), 6);
    assert_eq!(rebuild(&circle, 3, 0.1, 5), Err(FitError::BadOption));
    assert!(rebuild(&circle, 3, 1e-9, 6).is_ok_and(|f| !f.reached));
    let dot = polyline(&[[1., 1., 1.], [1., 1., 1.]]);
    assert_eq!(rebuild(&dot, 1, 0.1, 9), Err(FitError::BadCurve));
}
