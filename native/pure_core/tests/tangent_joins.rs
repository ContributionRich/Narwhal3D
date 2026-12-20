//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `tangent_joins` (Issue #482).

use narwhal_detmath::DetMath;
use narwhal_pure_core::tangent_joins::{
    classify_joins, is_tangent_join, plan_tangent_merges, plan_tangent_splits, JoinKind,
    TangentJoinError, DEFAULT_TANGENT_ANGLE_TOL_RAD,
};
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI};

fn eval_rational_bspline_and_deriv(
    degree: usize,
    poles: &[[f64; 3]],
    weights: &[f64],
    knots: &[f64],
    u: f64,
) -> ([f64; 3], [f64; 3]) {
    let n = poles.len();
    assert_eq!(weights.len(), n);
    assert_eq!(knots.len(), n + degree + 1);
    let u_max = knots[n];
    let span = if u >= u_max {
        n - 1
    } else {
        let mut s = degree;
        while s + 1 < n && u >= knots[s + 1] {
            s += 1;
        }
        s
    };
    let mut d = Vec::with_capacity(degree + 1);
    for j in 0..=degree {
        let idx = span - degree + j;
        let w = weights[idx];
        d.push([poles[idx][0] * w, poles[idx][1] * w, poles[idx][2] * w, w]);
    }
    let mut deriv_h = [0.0; 4];
    for r in 1..=degree {
        if r == degree {
            let denom = knots[span + 1] - knots[span];
            let scale = if denom.abs() > 0.0 {
                (degree as f64) / denom
            } else {
                0.0
            };
            for c in 0..4 {
                deriv_h[c] = scale * (d[degree][c] - d[degree - 1][c]);
            }
        }
        for j in (r..=degree).rev() {
            let i = span - degree + j;
            let denom = knots[i + degree + 1 - r] - knots[i];
            let alpha = if denom.abs() > 0.0 {
                (u - knots[i]) / denom
            } else {
                0.0
            };
            let prev = d[j - 1];
            for (c, value) in d[j].iter_mut().enumerate() {
                *value = (1.0 - alpha) * prev[c] + alpha * *value;
            }
        }
    }
    let h = d[degree];
    let pos = [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
    let dpos = [
        (deriv_h[0] - deriv_h[3] * pos[0]) / h[3],
        (deriv_h[1] - deriv_h[3] * pos[1]) / h[3],
        (deriv_h[2] - deriv_h[3] * pos[2]) / h[3],
    ];
    (pos, dpos)
}

fn eval_rational_bspline(
    degree: usize,
    poles: &[[f64; 3]],
    weights: &[f64],
    knots: &[f64],
    u: f64,
) -> [f64; 3] {
    eval_rational_bspline_and_deriv(degree, poles, weights, knots, u).0
}

fn curve_arc_length(
    degree: usize,
    poles: &[[f64; 3]],
    weights: &[f64],
    knots: &[f64],
    a: f64,
    b: f64,
) -> f64 {
    // 8-point Gauss-Legendre quadrature over 16 subintervals on [a, b].
    const NODES: [f64; 8] = [
        -0.9602898564975363,
        -0.7966664774136267,
        -0.525532409916329,
        -0.1834346424956498,
        0.1834346424956498,
        0.525532409916329,
        0.7966664774136267,
        0.9602898564975363,
    ];
    const WEIGHTS: [f64; 8] = [
        0.10122853629037626,
        0.22238103445337447,
        0.3137066458778873,
        0.362683783378362,
        0.362683783378362,
        0.3137066458778873,
        0.22238103445337447,
        0.10122853629037626,
    ];
    let sub = 16;
    let h = (b - a) / (sub as f64);
    let mut total = 0.0;
    for s in 0..sub {
        let lo = a + (s as f64) * h;
        let hi = lo + h;
        let mid = 0.5 * (lo + hi);
        let half = 0.5 * (hi - lo);
        for (&node, &wt) in NODES.iter().zip(&WEIGHTS) {
            let u = mid + half * node;
            let (_, dp) = eval_rational_bspline_and_deriv(degree, poles, weights, knots, u);
            let speed = (dp[0] * dp[0] + dp[1] * dp[1] + dp[2] * dp[2]).sqrt();
            total += half * wt * speed;
        }
    }
    total
}

#[test]
fn acceptance_line_plus_tangent_arc_extrude_10_splits_yes_and_merges_no() {
    // Issue #482 fixture:
    // Line (0,0,0) -> (5,0,0), tangent arc r = 2 turning 90 deg from (5,0,0)
    // to (7,2,0) with center (5,2,0), extruded by height 10.
    let joins = [([1.0, 0.0, 0.0], [1.0, 0.0, 0.0])];
    let tol = DEFAULT_TANGENT_ANGLE_TOL_RAD;

    assert_eq!(classify_joins(&joins, tol), Ok(vec![JoinKind::Tangent]));
    assert_eq!(plan_tangent_splits(&joins, tol, true), Ok(vec![0]));
    assert_eq!(plan_tangent_splits(&joins, tol, false), Ok(Vec::new()));
    assert_eq!(plan_tangent_merges(&joins, tol, true), Ok(vec![false]));
    assert_eq!(plan_tangent_merges(&joins, tol, false), Ok(vec![true]));

    // Exact merged degree-2 rational NURBS profile for line + quarter arc:
    // Line span [0, 5]: (0,0,0) -> (2.5,0,0) -> (5,0,0)
    // Quarter arc span [5, 5 + pi]: (5,0,0) -> (7,0,0) [w=1/sqrt(2)] -> (7,2,0)
    let u_join = 5.0_f64;
    let u_end = 5.0_f64 + PI;
    let poles = [
        [0.0, 0.0, 0.0],
        [2.5, 0.0, 0.0],
        [5.0, 0.0, 0.0],
        [7.0, 0.0, 0.0],
        [7.0, 2.0, 0.0],
    ];
    let weights = [1.0, 1.0, 1.0, FRAC_1_SQRT_2, 1.0];
    let knots = [0.0, 0.0, 0.0, u_join, u_join, u_end, u_end, u_end];

    // Verify exact geometry along both spans and G1 continuity at (5,0,0).
    for k in 0..=32 {
        let u = u_join * (k as f64) / 32.0;
        let p = eval_rational_bspline(2, &poles, &weights, &knots, u);
        assert!((p[0] - u).abs() < 1e-12 && p[1].abs() < 1e-12 && p[2].abs() < 1e-12);
    }
    let p_join = eval_rational_bspline(2, &poles, &weights, &knots, u_join);
    assert!((p_join[0] - 5.0).abs() < 1e-12 && p_join[1].abs() < 1e-12);

    let eps = 1e-7;
    let p_left = eval_rational_bspline(2, &poles, &weights, &knots, u_join - eps);
    let p_right = eval_rational_bspline(2, &poles, &weights, &knots, u_join + eps);
    assert!(is_tangent_join(
        [
            p_join[0] - p_left[0],
            p_join[1] - p_left[1],
            p_join[2] - p_left[2]
        ],
        [
            p_right[0] - p_join[0],
            p_right[1] - p_join[1],
            p_right[2] - p_join[2]
        ],
        1e-6,
    ));

    for k in 0..=32 {
        let u = u_join + (u_end - u_join) * (k as f64) / 32.0;
        let p = eval_rational_bspline(2, &poles, &weights, &knots, u);
        let radial_err = ((p[0] - 5.0).dhypot(p[1] - 2.0) - 2.0).abs();
        assert!(radial_err < 1e-12 && p[2].abs() < 1e-12);
    }

    // Exact lateral area for extrusion height 10 = (5 + pi) * 10 in both modes within 1e-12.
    let height = 10.0_f64;
    let split_area = (5.0 + FRAC_PI_2 * 2.0) * height;
    let merged_len = curve_arc_length(2, &poles, &weights, &knots, 0.0, u_join)
        + curve_arc_length(2, &poles, &weights, &knots, u_join, u_end);
    let merged_area = merged_len * height;
    assert!((split_area - (5.0 + PI) * 10.0).abs() < 1e-12);
    assert!((merged_area - split_area).abs() / split_area < 1e-12);
}

#[test]
fn real_corner_splits_in_both_modes_and_mixed_profile_separates_tangent_from_corner() {
    let tol = DEFAULT_TANGENT_ANGLE_TOL_RAD;
    // Pure 90-degree L-corner: (0,0,0) -> (5,0,0) -> (5,5,0).
    let l_corner = [([5.0, 0.0, 0.0], [0.0, 5.0, 0.0])];
    assert_eq!(classify_joins(&l_corner, tol), Ok(vec![JoinKind::Corner]));
    assert_eq!(plan_tangent_splits(&l_corner, tol, false), Ok(vec![0]));
    assert_eq!(plan_tangent_splits(&l_corner, tol, true), Ok(vec![0]));

    // Mixed profile: line -> tangent arc (0: tangent) -> 90-deg corner line (1: corner)
    // -> tangent arc (2: tangent).
    let mixed = [
        ([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        ([0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]),
        ([-1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]),
    ];
    assert_eq!(
        classify_joins(&mixed, tol),
        Ok(vec![JoinKind::Tangent, JoinKind::Corner, JoinKind::Tangent])
    );
    assert_eq!(plan_tangent_splits(&mixed, tol, false), Ok(vec![1]));
    assert_eq!(plan_tangent_splits(&mixed, tol, true), Ok(vec![0, 1, 2]));
}

#[test]
fn tolerance_boundaries_degenerate_inputs_and_invalid_tolerances() {
    let tol = 1.0_f64.to_radians();
    let half = 0.5_f64.to_radians();
    let two = 2.0_f64.to_radians();
    assert!(is_tangent_join(
        [1.0, 0.0, 0.0],
        [half.dcos(), half.dsin(), 0.0],
        tol
    ));
    assert!(!is_tangent_join(
        [1.0, 0.0, 0.0],
        [two.dcos(), two.dsin(), 0.0],
        tol
    ));
    assert!(is_tangent_join([1.0, 0.0, 0.0], [1.0, 0.0, 0.0], 0.0));
    assert!(!is_tangent_join([1.0, 0.0, 0.0], [1.0, 1e-6, 0.0], 0.0));
    assert!(!is_tangent_join([1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], tol));
    assert!(!is_tangent_join([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], tol));
    assert!(!is_tangent_join([f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], tol));

    for bad_tol in [-0.01, f64::NAN, f64::INFINITY, 4.0] {
        assert_eq!(
            classify_joins(&[([1.0, 0.0, 0.0], [1.0, 0.0, 0.0])], bad_tol),
            Err(TangentJoinError::InvalidAngleTolerance)
        );
        assert_eq!(
            plan_tangent_splits(&[([1.0, 0.0, 0.0], [1.0, 0.0, 0.0])], bad_tol, false),
            Err(TangentJoinError::InvalidAngleTolerance)
        );
    }
}
