//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent golden and boundary tests for `native/pure_core/src/crv_deviation.rs`.
//! All expected values are derived analytically from exact circle, line, parabola,
//! and crossing geometry.

use narwhal_pure_core::crv_deviation::{
    compute_crv_deviation, narwhal_pure_core_crv_deviation_abi_version,
    narwhal_pure_core_crv_deviation_v1, CrvDeviationError, CRV_DEV_ERR_CAPACITY,
    CRV_DEV_ERR_DEGENERATE, CRV_DEV_ERR_INPUT, CRV_DEV_ERR_NULL, CRV_DEV_ERR_OVERLAP, CRV_DEV_OK,
    INTERVAL_STRIDE_F64, MAX_TOTAL_RECORDS,
};
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::nearest::Nurbs;
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::mem::MaybeUninit;
use std::ptr;

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt()
}

fn line_curve(a: [f64; 3], b: [f64; 3]) -> (Vec<f64>, Vec<f64>) {
    (
        vec![0.0, 1.0],
        vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
    )
}

fn circle_curve(center: [f64; 3], r: f64) -> (Vec<f64>, Vec<f64>) {
    let h = 0.5 * PI;
    let knots = vec![0.0, 0.0, h, h, PI, PI, 3.0 * h, 3.0 * h, 2.0 * PI, 2.0 * PI];
    let w = FRAC_1_SQRT_2;
    let pts = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, w),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, w),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, w),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, w),
        (1.0, 0.0, 1.0),
    ];
    let cvs = pts
        .iter()
        .flat_map(|&(x, y, wt)| {
            [
                (center[0] + r * x) * wt,
                (center[1] + r * y) * wt,
                center[2] * wt,
                wt,
            ]
        })
        .collect();
    (knots, cvs)
}

fn arc_curve(r: f64, sweep_start: f64, sweep_end: f64) -> (Vec<f64>, Vec<f64>) {
    // Single-span quadratic rational Bezier arc for |sweep| < pi.
    let mid = 0.5 * (sweep_start + sweep_end);
    let half = 0.5 * (sweep_end - sweep_start);
    let w = half.dcos();
    let p0 = [r * sweep_start.dcos(), r * sweep_start.dsin(), 0.0];
    let p2 = [r * sweep_end.dcos(), r * sweep_end.dsin(), 0.0];
    let pm = [r / w * mid.dcos(), r / w * mid.dsin(), 0.0];
    let knots = vec![0.0, 0.0, 1.0, 1.0];
    let cvs = vec![
        p0[0],
        p0[1],
        p0[2],
        1.0,
        pm[0] * w,
        pm[1] * w,
        pm[2] * w,
        w,
        p2[0],
        p2[1],
        p2[2],
        1.0,
    ];
    (knots, cvs)
}

#[test]
fn concentric_rational_circles_r10_vs_r10_5_exact() {
    let (ka, ca) = circle_curve([0.0, 0.0, 0.0], 10.0);
    let (kb, cb) = circle_curve([0.0, 0.0, 0.0], 10.5);
    let a = Nurbs::new(3, &ka, &ca, true).unwrap();
    let b = Nurbs::new(3, &kb, &cb, true).unwrap();

    let res = compute_crv_deviation(&a, true, &b, true).unwrap();
    assert_eq!(res.intervals.len(), 1);
    let iv = &res.intervals[0];
    assert!((iv.min_distance - 0.5).abs() < 1e-12, "{}", iv.min_distance);
    assert!((iv.max_distance - 0.5).abs() < 1e-12, "{}", iv.max_distance);
    assert!((dist3(iv.min_a, iv.min_b) - 0.5).abs() < 1e-12);
    assert!((dist3(iv.max_a, iv.max_b) - 0.5).abs() < 1e-12);
}

#[test]
fn eccentric_circles_analytic_min_and_max() {
    // Circle A at origin r=10, Circle B at (2, 0, 0) r=10.5:
    // At (-10, 0), closest point on B is (-8.5, 0) => d = 1.5? Wait:
    // Vector from B's center (2,0) to A(theta):
    //   (-10,0) - (2,0) = (-12,0), dist to B = |12 - 10.5| = 1.5!
    //   (10,0) - (2,0) = (8,0), dist to B = |8 - 10.5| = 2.5!
    // Wait: at x = 2 + 10.5*? No, for A(10, 0): dist to B_center = 8, closest on B is (12.5, 0), dist = 2.5!
    // For A(-10, 0): dist to B_center = 12, closest on B is (-8.5, 0), dist = 1.5!
    // And crossing where ||A(theta) - (2,0)|| = 10.5 => min = 0.0!
    // Wait: 8 < 10.5 < 12, so circles cross! Thus min = 0.0, max = 2.5 at (10, 0, 0)!
    let (ka, ca) = circle_curve([0.0, 0.0, 0.0], 10.0);
    let (kb, cb) = circle_curve([2.0, 0.0, 0.0], 10.5);
    let a = Nurbs::new(3, &ka, &ca, true).unwrap();
    let b = Nurbs::new(3, &kb, &cb, true).unwrap();

    let res = compute_crv_deviation(&a, true, &b, true).unwrap();
    assert_eq!(res.intervals.len(), 1);
    let iv = &res.intervals[0];
    assert!(iv.min_distance < 1e-12, "min={}", iv.min_distance);
    assert!(
        (iv.max_distance - 2.5).abs() < 1e-12,
        "max={}",
        iv.max_distance
    );
    assert!(dist3(iv.max_a, [10.0, 0.0, 0.0]) < 1e-10);
    assert!(dist3(iv.max_b, [12.5, 0.0, 0.0]) < 1e-10);
}

#[test]
fn line_vs_offset_line_by_two_everywhere() {
    // Diagonal 3-4-5 line offset by 2 along normal (-0.8, 0.6, 0).
    let (ka, ca) = line_curve([0.0, 0.0, 1.0], [6.0, 8.0, 1.0]);
    let (kb, cb) = line_curve([-1.6, 1.2, 1.0], [4.4, 9.2, 1.0]);
    let a = Nurbs::new(2, &ka, &ca, false).unwrap();
    let b = Nurbs::new(2, &kb, &cb, false).unwrap();

    let res = compute_crv_deviation(&a, false, &b, false).unwrap();
    assert_eq!(res.intervals.len(), 1);
    let iv = &res.intervals[0];
    assert!((iv.min_distance - 2.0).abs() < 1e-12);
    assert!((iv.max_distance - 2.0).abs() < 1e-12);
    assert!(dist3(iv.start_a, [0.0, 0.0, 1.0]) < 1e-12);
    assert!(dist3(iv.start_b, [-1.6, 1.2, 1.0]) < 1e-12);
    assert!(dist3(iv.end_a, [6.0, 8.0, 1.0]) < 1e-12);
    assert!(dist3(iv.end_b, [4.4, 9.2, 1.0]) < 1e-12);
}

#[test]
fn crossing_curves_lines_and_parabola_report_zero_min() {
    // Quadratic Bezier parabola y = 4*t*(1-t) - 0.5 on x in [0, 4]:
    // Crosses y = 0 twice at t = 0.5 +/- sqrt(0.125) and reaches max height 0.5 at t = 0.5.
    let knots_p = vec![0.0, 0.0, 1.0, 1.0];
    // Bezier quadratic control points for (4t, 4t(1-t) - 0.5, 0):
    // B0 = (0, -0.5, 0), B1 = (2, 1.5, 0), B2 = (4, -0.5, 0)
    // Check midpoint: 0.25*(-0.5) + 0.5*(1.5) + 0.25*(-0.5) = 0.5. Exact!
    let cvs_p = vec![0.0, -0.5, 0.0, 1.0, 2.0, 1.5, 0.0, 1.0, 4.0, -0.5, 0.0, 1.0];
    let (kb, cb) = line_curve([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    let a = Nurbs::new(3, &knots_p, &cvs_p, false).unwrap();
    let b = Nurbs::new(2, &kb, &cb, false).unwrap();

    let res = compute_crv_deviation(&a, false, &b, false).unwrap();
    assert_eq!(res.intervals.len(), 1);
    let iv = &res.intervals[0];
    assert!(iv.min_distance < 1e-12, "min={}", iv.min_distance);
    assert!(
        (iv.max_distance - 0.5).abs() < 1e-12,
        "max={}",
        iv.max_distance
    );

    // Perpendicular crossing lines
    let (ka2, ca2) = line_curve([-5.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
    let (kb2, cb2) = line_curve([0.0, -5.0, 0.0], [0.0, 5.0, 0.0]);
    let a2 = Nurbs::new(2, &ka2, &ca2, false).unwrap();
    let b2 = Nurbs::new(2, &kb2, &cb2, false).unwrap();
    let res2 = compute_crv_deviation(&a2, false, &b2, false).unwrap();
    assert_eq!(res2.intervals.len(), 1);
    assert!(res2.intervals[0].min_distance < 1e-12);
    assert!(dist3(res2.intervals[0].min_a, [0.0, 0.0, 0.0]) < 1e-12);
}

#[test]
fn partial_overlap_staggered_and_non_overlapping_lines() {
    // Staggered parallel lines: [0, 8] vs [3, 12] at offset 2 -> overlap [3, 8].
    let (ka, ca) = line_curve([0.0, 0.0, 0.0], [8.0, 0.0, 0.0]);
    let (kb, cb) = line_curve([3.0, 2.0, 0.0], [12.0, 2.0, 0.0]);
    let a = Nurbs::new(2, &ka, &ca, false).unwrap();
    let b = Nurbs::new(2, &kb, &cb, false).unwrap();

    let res = compute_crv_deviation(&a, false, &b, false).unwrap();
    assert_eq!(res.intervals.len(), 1);
    let iv = &res.intervals[0];
    assert!(
        dist3(iv.start_a, [3.0, 0.0, 0.0]) < 1e-11,
        "{:?}",
        iv.start_a
    );
    assert!(dist3(iv.end_a, [8.0, 0.0, 0.0]) < 1e-11, "{:?}", iv.end_a);
    assert!(dist3(iv.start_b, [3.0, 2.0, 0.0]) < 1e-11);
    assert!(dist3(iv.end_b, [8.0, 2.0, 0.0]) < 1e-11);
    assert!((iv.min_distance - 2.0).abs() < 1e-12);
    assert!((iv.max_distance - 2.0).abs() < 1e-12);

    // Disjoint non-overlapping lines: [0, 2] vs [5, 8] at offset 2.
    let (kc, cc) = line_curve([0.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    let (kd, cd) = line_curve([5.0, 2.0, 0.0], [8.0, 2.0, 0.0]);
    let c = Nurbs::new(2, &kc, &cc, false).unwrap();
    let d = Nurbs::new(2, &kd, &cd, false).unwrap();
    let none = compute_crv_deviation(&c, false, &d, false).unwrap();
    assert!(none.intervals.is_empty());
    assert!(none.min_distance.is_none());
    assert!(none.max_distance.is_none());
}

#[test]
fn closed_circle_seam_wrapped_overlap_with_arc() {
    // Full closed circle r=10 vs arc r=10.5 spanning [-pi/4, +pi/4] (crosses seam at theta=0).
    let (ka, ca) = circle_curve([0.0, 0.0, 0.0], 10.0);
    let (kb, cb) = arc_curve(10.5, -0.25 * PI, 0.25 * PI);
    let a = Nurbs::new(3, &ka, &ca, true).unwrap();
    let b = Nurbs::new(3, &kb, &cb, true).unwrap();

    let res = compute_crv_deviation(&a, true, &b, false).unwrap();
    assert_eq!(
        res.intervals.len(),
        1,
        "merged across seam: {:?}",
        res.intervals
    );
    let iv = &res.intervals[0];
    assert!((iv.min_distance - 0.5).abs() < 1e-12);
    assert!((iv.max_distance - 0.5).abs() < 1e-12);
    // Endpoints at -pi/4 and +pi/4 on radius 10:
    let s = 10.0 * FRAC_1_SQRT_2;
    assert!(dist3(iv.start_a, [s, -s, 0.0]) < 1e-9, "{:?}", iv.start_a);
    assert!(dist3(iv.end_a, [s, s, 0.0]) < 1e-9, "{:?}", iv.end_a);
}

#[test]
fn circle_against_chord_produces_two_overlap_intervals() {
    // Circle r=10 vs horizontal line segment x in [-5, 5], y = 0:
    // Upper arc x in [-5, 5] and lower arc x in [-5, 5] both overlap the segment.
    let (ka, ca) = circle_curve([0.0, 0.0, 0.0], 10.0);
    let (kb, cb) = line_curve([-5.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
    let a = Nurbs::new(3, &ka, &ca, true).unwrap();
    let b = Nurbs::new(2, &kb, &cb, false).unwrap();

    let res = compute_crv_deviation(&a, true, &b, false).unwrap();
    assert_eq!(res.intervals.len(), 2);
    let min_exp = (10.0_f64.dpowi(2) - 5.0_f64.dpowi(2)).sqrt(); // sqrt(75) at x = +/- 5
    for iv in &res.intervals {
        assert!(
            (iv.min_distance - min_exp).abs() < 1e-10,
            "min={}",
            iv.min_distance
        );
        assert!(
            (iv.max_distance - 10.0).abs() < 1e-12,
            "max={}",
            iv.max_distance
        );
    }
}

#[test]
fn rejects_degenerate_and_non_finite_and_ffi_contracts() {
    assert_eq!(narwhal_pure_core_crv_deviation_abi_version(), 1);
    let (ka, ca) = line_curve([0.0, 0.0, 0.0], [0.0, 0.0, 0.0]);
    let (kb, cb) = line_curve([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let deg = Nurbs::new(2, &ka, &ca, false).unwrap();
    let ok = Nurbs::new(2, &kb, &cb, false).unwrap();
    assert_eq!(
        compute_crv_deviation(&deg, false, &ok, false),
        Err(CrvDeviationError::DegenerateCurve)
    );

    let mut count = MaybeUninit::<usize>::uninit();
    // Null out_count -> ERR_NULL
    let rc_null = unsafe {
        narwhal_pure_core_crv_deviation_v1(
            2,
            kb.as_ptr(),
            kb.len(),
            cb.as_ptr(),
            2,
            0,
            0,
            2,
            kb.as_ptr(),
            kb.len(),
            cb.as_ptr(),
            2,
            0,
            0,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
        )
    };
    assert_eq!(rc_null, CRV_DEV_ERR_NULL);

    // Non-finite CV -> ERR_INPUT
    let mut bad_cb = cb.clone();
    bad_cb[0] = f64::NAN;
    let rc_nan = unsafe {
        narwhal_pure_core_crv_deviation_v1(
            2,
            kb.as_ptr(),
            kb.len(),
            bad_cb.as_ptr(),
            2,
            0,
            0,
            2,
            kb.as_ptr(),
            kb.len(),
            cb.as_ptr(),
            2,
            0,
            0,
            ptr::null_mut(),
            0,
            count.as_mut_ptr(),
        )
    };
    assert_eq!(rc_nan, CRV_DEV_ERR_INPUT);

    // Degenerate via FFI -> CRV_DEV_ERR_DEGENERATE
    let rc_deg = unsafe {
        narwhal_pure_core_crv_deviation_v1(
            2,
            ka.as_ptr(),
            ka.len(),
            ca.as_ptr(),
            2,
            0,
            0,
            2,
            kb.as_ptr(),
            kb.len(),
            cb.as_ptr(),
            2,
            0,
            0,
            ptr::null_mut(),
            0,
            count.as_mut_ptr(),
        )
    };
    assert_eq!(rc_deg, CRV_DEV_ERR_DEGENERATE);

    // Exceeds MAX_TOTAL_RECORDS -> CRV_DEV_ERR_INPUT
    let rc_max = unsafe {
        narwhal_pure_core_crv_deviation_v1(
            2,
            kb.as_ptr(),
            kb.len(),
            cb.as_ptr(),
            2,
            0,
            0,
            2,
            kb.as_ptr(),
            kb.len(),
            cb.as_ptr(),
            2,
            0,
            0,
            ptr::null_mut(),
            MAX_TOTAL_RECORDS + 1,
            count.as_mut_ptr(),
        )
    };
    assert_eq!(rc_max, CRV_DEV_ERR_INPUT);

    // Two-pass MaybeUninit CAPACITY -> OK
    let (kc, cc) = circle_curve([0.0, 0.0, 0.0], 10.0);
    let (kd, cd) = circle_curve([0.0, 0.0, 0.0], 10.5);
    let rc_cap = unsafe {
        narwhal_pure_core_crv_deviation_v1(
            3,
            kc.as_ptr(),
            kc.len(),
            cc.as_ptr(),
            cc.len() / 4,
            1,
            1,
            3,
            kd.as_ptr(),
            kd.len(),
            cd.as_ptr(),
            cd.len() / 4,
            1,
            1,
            ptr::null_mut(),
            0,
            count.as_mut_ptr(),
        )
    };
    assert_eq!(rc_cap, CRV_DEV_ERR_CAPACITY);
    let needed = unsafe { count.assume_init() };
    assert_eq!(needed, 1);

    let mut out = vec![MaybeUninit::<f64>::uninit(); needed * INTERVAL_STRIDE_F64];
    let rc_ok = unsafe {
        narwhal_pure_core_crv_deviation_v1(
            3,
            kc.as_ptr(),
            kc.len(),
            cc.as_ptr(),
            cc.len() / 4,
            1,
            1,
            3,
            kd.as_ptr(),
            kd.len(),
            cd.as_ptr(),
            cd.len() / 4,
            1,
            1,
            out.as_mut_ptr().cast::<f64>(),
            needed,
            count.as_mut_ptr(),
        )
    };
    assert_eq!(rc_ok, CRV_DEV_OK);
    assert_eq!(unsafe { count.assume_init() }, 1);
    let min_d = unsafe { out[2].assume_init() };
    let max_d = unsafe { out[3].assume_init() };
    assert!((min_d - 0.5).abs() < 1e-12);
    assert!((max_d - 0.5).abs() < 1e-12);

    // Overlap check between out and out_count
    let mut shared = [0usize; INTERVAL_STRIDE_F64 * 2];
    let rc_ov = unsafe {
        narwhal_pure_core_crv_deviation_v1(
            3,
            kc.as_ptr(),
            kc.len(),
            cc.as_ptr(),
            cc.len() / 4,
            1,
            1,
            3,
            kd.as_ptr(),
            kd.len(),
            cd.as_ptr(),
            cd.len() / 4,
            1,
            1,
            shared.as_mut_ptr().cast::<f64>(),
            1,
            shared.as_mut_ptr(),
        )
    };
    assert_eq!(rc_ov, CRV_DEV_ERR_OVERLAP);
}

#[test]
fn detects_narrow_subspan_short_knot_spike_tiny_domain_and_stationary_endpoints() {
    // 1. Long A [0, 64] vs narrow B [0.25, 0.75] offset by y = 1.0: overlap [0.25, 0.75] must not be missed.
    let (ka, ca) = line_curve([0.0, 0.0, 0.0], [64.0, 0.0, 0.0]);
    let (kb, cb) = line_curve([0.25, 1.0, 0.0], [0.75, 1.0, 0.0]);
    let na = Nurbs::new(2, &ka, &ca, false).unwrap();
    let nb = Nurbs::new(2, &kb, &cb, false).unwrap();
    let res = compute_crv_deviation(&na, false, &nb, false).unwrap();
    assert_eq!(res.intervals.len(), 1, "{:?}", res.intervals);
    assert!((res.intervals[0].start_a[0] - 0.25).abs() < 1e-12);
    assert!((res.intervals[0].end_a[0] - 0.75).abs() < 1e-12);
    assert!((res.min_distance.unwrap() - 1.0).abs() < 1e-12);
    assert!((res.max_distance.unwrap() - 1.0).abs() < 1e-12);

    // 2. Short knot span [0, 1 - 8e-13, 1 - 4e-13, 1] with spike y = 11 on degree-1 curve.
    let k_spike = [0.0, 1.0 - 8e-13, 1.0 - 4e-13, 1.0];
    let c_spike = [
        0.0, 1.0, 0.0, 1.0, //
        0.5, 1.0, 0.0, 1.0, //
        0.8, 11.0, 0.0, 1.0, //
        1.0, 1.0, 0.0, 1.0,
    ];
    let (kx, cx) = line_curve([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let n_spike = Nurbs::new(2, &k_spike, &c_spike, false).unwrap();
    let nx = Nurbs::new(2, &kx, &cx, false).unwrap();
    let res_spike = compute_crv_deviation(&n_spike, false, &nx, false).unwrap();
    assert_eq!(res_spike.intervals.len(), 1);
    assert!(
        (res_spike.max_distance.unwrap() - 11.0).abs() < 1e-12,
        "{:?}",
        res_spike.max_distance
    );

    // 3. Tiny knot domain [0, 1e-10] on B spanning x=[0,10], with disjoint A on x=[11,12].
    let k_tiny = [0.0, 1e-10];
    let (ka2, ca2) = line_curve([11.0, 1.0, 0.0], [12.0, 1.0, 0.0]);
    let (_, cb2) = line_curve([0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
    let na2 = Nurbs::new(2, &ka2, &ca2, false).unwrap();
    let nb2 = Nurbs::new(2, &k_tiny, &cb2, false).unwrap();
    let res_tiny = compute_crv_deviation(&na2, false, &nb2, false).unwrap();
    assert!(res_tiny.intervals.is_empty(), "{:?}", res_tiny.intervals);

    // 4. Stationary start endpoint B(t) = (t^2, 1, 0) on [0, 1], with disjoint A on x=[-2,-1], y=0.
    // Control points of t^2 on [0, 1]: x = [0, 0, 1] -> CVs at (0,1,0), (0,1,0), (1,1,0) give B'(0) = 0.
    let k_stat = [0.0, 0.0, 1.0, 1.0];
    let c_stat = [
        0.0, 1.0, 0.0, 1.0, //
        0.0, 1.0, 0.0, 1.0, //
        1.0, 1.0, 0.0, 1.0,
    ];
    let (ka3, ca3) = line_curve([-2.0, 0.0, 0.0], [-1.0, 0.0, 0.0]);
    let na3 = Nurbs::new(2, &ka3, &ca3, false).unwrap();
    let nb3 = Nurbs::new(3, &k_stat, &c_stat, false).unwrap();
    let res_stat = compute_crv_deviation(&na3, false, &nb3, false).unwrap();
    assert!(res_stat.intervals.is_empty(), "{:?}", res_stat.intervals);

    // 5. Geometric overlap across a tiny parameter span on A ([0.5, 0.5 + 2^-44] spanning x=[2, 4])
    // must be preserved rather than dropped by parameter-width filtering.
    let d_tiny = f64::from_bits(0x3D30_0000_0000_0000); // 2^-44
    let k_nonunif = [0.0, 0.5, 0.5 + d_tiny, 1.0];
    let c_nonunif = [
        0.0, 0.0, 0.0, 1.0, //
        2.0, 0.0, 0.0, 1.0, //
        4.0, 0.0, 0.0, 1.0, //
        6.0, 0.0, 0.0, 1.0,
    ];
    let (kb_sub, cb_sub) = line_curve([2.5, 1.0, 0.0], [3.5, 1.0, 0.0]);
    let na_nonunif = Nurbs::new(2, &k_nonunif, &c_nonunif, false).unwrap();
    let nb_sub = Nurbs::new(2, &kb_sub, &cb_sub, false).unwrap();
    let res_nonunif = compute_crv_deviation(&na_nonunif, false, &nb_sub, false).unwrap();
    assert_eq!(
        res_nonunif.intervals.len(),
        1,
        "{:?}",
        res_nonunif.intervals
    );
    assert!((res_nonunif.intervals[0].start_a[0] - 2.5).abs() < 1e-10);
    assert!((res_nonunif.intervals[0].end_a[0] - 3.5).abs() < 1e-10);
    assert!((res_nonunif.min_distance.unwrap() - 1.0).abs() < 1e-12);
    assert!((res_nonunif.max_distance.unwrap() - 1.0).abs() < 1e-12);

    // 6. Short span dip on B (y=10 baseline dipping to y=0 at 0.5 + 2*2^-44) vs horizontal A [0.6, 0.7] at y=0.
    let k_bdip = [0.0, 0.5, 0.5 + d_tiny, 0.5 + 3.0 * d_tiny, 1.0];
    let c_bdip = [
        0.0,
        10.0,
        0.0,
        1.0, //
        0.5,
        10.0,
        0.0,
        1.0, //
        0.5 + d_tiny,
        10.0,
        0.0,
        1.0, //
        0.5 + 2.0 * d_tiny,
        0.0,
        0.0,
        1.0, //
        1.0,
        10.0,
        0.0,
        1.0,
    ];
    let (ka_dip, ca_dip) = line_curve([0.6, 0.0, 0.0], [0.7, 0.0, 0.0]);
    let na_dip = Nurbs::new(2, &ka_dip, &ca_dip, false).unwrap();
    let nb_dip = Nurbs::new(2, &k_bdip, &c_bdip, false).unwrap();
    let res_bdip = compute_crv_deviation(&na_dip, false, &nb_dip, false).unwrap();
    let dx_seg = 1.0 - (0.5 + 2.0 * d_tiny);
    let expected_dip_dist = (0.6 - (0.5 + 2.0 * d_tiny)) * 10.0 / dx_seg.dhypot(10.0);
    assert_eq!(res_bdip.intervals.len(), 1);
    assert!(
        (res_bdip.min_distance.unwrap() - expected_dip_dist).abs() < 1e-12,
        "{:?} vs {expected_dip_dist}",
        res_bdip.min_distance
    );
}
