//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `LineThroughPt` line fit: expected values derived by hand.

use narwhal_detmath::DetMath;
use narwhal_pure_core::line_fit::*;

fn near(a: [f64; 3], b: [f64; 3], tol: f64) {
    let d = (0..3)
        .map(|i| (a[i] - b[i]) * (a[i] - b[i]))
        .sum::<f64>()
        .sqrt();
    assert!(d <= tol, "{a:?} vs {b:?}: {d}");
}

#[test]
fn collinear_points_give_exactly_their_extreme_segment() {
    let pts = [
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [2.0, 2.0, 0.0],
        [3.0, 3.0, 0.0],
    ];
    let Fit {
        start: a, end: b, ..
    } = fit_line(&pts).unwrap();
    near(a, [0.0, 0.0, 0.0], 1e-12);
    near(b, [3.0, 3.0, 0.0], 1e-12);
    // Order and orientation follow the input: reversed input reverses the segment.
    let rev: Vec<[f64; 3]> = pts.iter().rev().copied().collect();
    let Fit {
        start: a, end: b, ..
    } = fit_line(&rev).unwrap();
    near(a, [3.0, 3.0, 0.0], 1e-12);
    near(b, [0.0, 0.0, 0.0], 1e-12);
}

#[test]
fn noisy_points_fit_along_the_principal_axis_not_first_to_last() {
    // Hand-derived: x = 0..3, y = (0, .1, -.1, 0). Centroid (1.5, 0, 0); Sxx = 5,
    // Sxy = (-1.5)(0) + (-.5)(.1) + (.5)(-.1) + (1.5)(0) = -0.1, Syy = 0.02. The axis tilts by
    // theta = 0.5 atan(2 Sxy / (Sxx - Syy)) = 0.5 atan(-0.2 / 4.98) below the x axis.
    let pts = [
        [0.0, 0.0, 0.0],
        [1.0, 0.1, 0.0],
        [2.0, -0.1, 0.0],
        [3.0, 0.0, 0.0],
    ];
    let Fit {
        start: a, end: b, ..
    } = fit_line(&pts).unwrap();
    let theta = 0.5 * (-0.2f64 / 4.98).datan();
    let dir = [theta.dcos(), theta.dsin(), 0.0];
    let span = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let len = (span[0] * span[0] + span[1] * span[1]).sqrt();
    near([span[0] / len, span[1] / len, 0.0], dir, 1e-12);
    // Both ends are the extreme projections: x runs from about 0 to about 3, and the
    // segment is NOT the chord from the first to the last point (which is exactly flat).
    assert!(a[0] < 0.05 && b[0] > 2.95 && a[0] > -0.05 && b[0] < 3.05);
    assert!(
        span[1].abs() > 1e-3,
        "tilted, not the flat first-to-last chord: {span:?}"
    );
    near(
        [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0, 0.0],
        [1.5, 0.0, 0.0],
        0.05,
    );
}

/// The line passes through (1.5, 0, 0) at `theta` (above), so the distance of (x, y) from it
/// is `|y cos(theta) - (x - 1.5) sin(theta)|`. It is largest for (1, 0.1) and (2, -0.1).
#[test]
fn the_largest_distance_from_the_line_is_reported() {
    let pts = [
        [0.0, 0.0, 0.0],
        [1.0, 0.1, 0.0],
        [2.0, -0.1, 0.0],
        [3.0, 0.0, 0.0],
    ];
    let theta = 0.5 * (-0.2f64 / 4.98).datan();
    let want = 0.1 * theta.dcos() + 0.5 * theta.dsin();
    let got = fit_line(&pts).unwrap().max_deviation;
    assert!((got - want).abs() <= 1e-12, "{got} vs {want}");
    let collinear = [[0.1, 0.2, 0.3], [0.2, 0.4, 0.6], [0.7, 1.4, 2.1]];
    assert_eq!(fit_line(&collinear).unwrap().max_deviation, 0.0);
}

#[test]
fn works_in_three_dimensions() {
    let pts = [[1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [4.0, 8.0, 12.0]];
    let Fit {
        start: a, end: b, ..
    } = fit_line(&pts).unwrap();
    near(a, [1.0, 2.0, 3.0], 1e-12);
    near(b, [4.0, 8.0, 12.0], 1e-12);
}

#[test]
fn duplicates_count_once_and_degenerate_inputs_are_refused() {
    let p = [1.0, 2.0, 3.0];
    assert_eq!(fit_line(&[]), Err(ERR_TOO_FEW));
    assert_eq!(fit_line(&[p, p, p]), Err(ERR_TOO_FEW));
    assert_eq!(
        fit_line(&[p, [1.0 + 1e-14, 2.0, 3.0], p]),
        Err(ERR_COINCIDENT)
    );
    // Repeating a point does not move the fit: weights are not hidden in duplicates.
    let with_repeats = [
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        [4.0, 1.0, 0.0],
        [8.0, 0.0, 0.0],
    ];
    let without = [[0.0, 0.0, 0.0], [4.0, 1.0, 0.0], [8.0, 0.0, 0.0]];
    assert_eq!(fit_line(&with_repeats), fit_line(&without));
    // The corners of a square have no dominant direction.
    let square = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    assert_eq!(fit_line(&square), Err(ERR_NO_DIRECTION));
    assert_eq!(fit_line(&[p, [f64::NAN, 0.0, 0.0]]), Err(ERR_INVALID));
}

#[test]
fn ffi_writes_the_segment_only_on_success() {
    let pts = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 2.0, 2.0, 0.0, 3.0, 3.0, 0.0];
    let mut out = [9.0; 7];
    let rc = unsafe { narwhal_pure_core_fit_line_v1(pts.as_ptr(), 4, out.as_mut_ptr()) };
    assert_eq!(rc, OK);
    near([out[0], out[1], out[2]], [0.0, 0.0, 0.0], 1e-12);
    near([out[3], out[4], out[5]], [3.0, 3.0, 0.0], 1e-12);
    assert_eq!(out[6], 0.0);
    let one = [1.0, 1.0, 1.0];
    let mut untouched = [9.0; 7];
    let rc = unsafe { narwhal_pure_core_fit_line_v1(one.as_ptr(), 1, untouched.as_mut_ptr()) };
    assert_eq!((rc, untouched), (ERR_TOO_FEW, [9.0; 7]));
    let rc = unsafe { narwhal_pure_core_fit_line_v1(pts.as_ptr(), 4, std::ptr::null_mut()) };
    assert_eq!(rc, ERR_INVALID);
}

#[test]
fn coordinates_whose_sums_overflow_are_refused() {
    let big = [[1e200, 0.0, 0.0], [-1e200, 1.0, 0.0]];
    assert_eq!(fit_line(&big), Err(ERR_INVALID));
}
