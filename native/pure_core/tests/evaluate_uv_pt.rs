//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for exact surface `(u, v)` inverse evaluation (`evaluate_uv_pt`).

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};
use std::mem::MaybeUninit;
use std::ptr;

use narwhal_pure_core::evaluate_uv_pt::{
    evaluate_nurbs_uv_pt, evaluate_record_uv_pt, format_uv_report,
    narwhal_pure_core_evaluate_uv_pt_v1, normalize_parameter, EvaluateUvPtError, MAX_TOTAL_RECORDS,
    RESULT_VALUE_LEN,
};
use narwhal_pure_core::nurbs_record::{surface_record, SurfaceRecord};

fn plane_0_10_x_0_20() -> SurfaceRecord {
    SurfaceRecord {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots: [vec![0.0, 10.0], vec![0.0, 20.0]],
        cvs: vec![
            0.0, 0.0, 0.0, // u=0, v=0
            0.0, 20.0, 0.0, // u=0, v=20
            10.0, 0.0, 0.0, // u=10, v=0
            10.0, 20.0, 0.0, // u=10, v=20
        ],
    }
}

fn tilted_plane_shifted_domain() -> SurfaceRecord {
    // Domain u in [-3, 7], v in [10, 30]; z = 0.25*(u+3) + 0.1*(v-10) + 2.0
    let pt = |u: f64, v: f64| [u, v, 0.25 * (u + 3.0) + 0.1 * (v - 10.0) + 2.0];
    let mut cvs = Vec::new();
    for &u in &[-3.0, 7.0] {
        for &v in &[10.0, 30.0] {
            cvs.extend(pt(u, v));
        }
    }
    SurfaceRecord {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots: [vec![-3.0, 7.0], vec![10.0, 30.0]],
        cvs,
    }
}

/// Exact non-planar quadratic saddle: S(u, v) = (u, v, 0.25 * (u^2 - v^2)), u,v in [-2, 2].
fn saddle_surface() -> SurfaceRecord {
    let u_vals = [-2.0, 0.0, 2.0];
    let v_vals = [-2.0, 0.0, 2.0];
    let zu = [1.0, -1.0, 1.0];
    let zv = [-1.0, 1.0, -1.0];
    let mut cvs = Vec::with_capacity(3 * 3 * 3);
    for i in 0..3 {
        for j in 0..3 {
            cvs.extend([u_vals[i], v_vals[j], zu[i] + zv[j]]);
        }
    }
    SurfaceRecord {
        rational: false,
        order: [3, 3],
        count: [3, 3],
        knots: [vec![-2.0, -2.0, 2.0, 2.0], vec![-2.0, -2.0, 2.0, 2.0]],
        cvs,
    }
}

/// Exact rational NURBS cylinder of radius `r`, z in `[0, height]`, closed in u in `[0, 2*pi]`.
fn nurbs_cylinder(radius: f64, height: f64) -> SurfaceRecord {
    let s = FRAC_1_SQRT_2;
    let ring = [
        (radius, 0.0, 1.0),
        (radius * s, radius * s, s),
        (0.0, radius, 1.0),
        (-radius * s, radius * s, s),
        (-radius, 0.0, 1.0),
        (-radius * s, -radius * s, s),
        (0.0, -radius, 1.0),
        (radius * s, -radius * s, s),
        (radius, 0.0, 1.0),
    ];
    let knots_u = vec![
        0.0,
        0.0,
        FRAC_PI_2,
        FRAC_PI_2,
        PI,
        PI,
        3.0 * FRAC_PI_2,
        3.0 * FRAC_PI_2,
        TAU,
        TAU,
    ];
    let mut cvs = Vec::with_capacity(9 * 2 * 4);
    for &(xw, yw, w) in &ring {
        for &z in &[0.0, height] {
            cvs.extend([xw, yw, z * w, w]);
        }
    }
    SurfaceRecord {
        rational: true,
        order: [3, 2],
        count: [9, 2],
        knots: [knots_u, vec![0.0, height]],
        cvs,
    }
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let [dx, dy, dz] = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn decode_hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn acceptance_plane_0_10_by_0_20_raw_and_normalized() {
    let srf = plane_0_10_x_0_20();

    // Acceptance case: point (5, 5, 0) -> (5, 5) raw, (0.5, 0.25) normalized.
    let res = evaluate_nurbs_uv_pt(&srf, false, false, [5.0, 5.0, 0.0], 1e-6).unwrap();
    assert!((res.u - 5.0).abs() < 1e-12, "raw u={}", res.u);
    assert!((res.v - 5.0).abs() < 1e-12, "raw v={}", res.v);
    assert!((res.u_norm - 0.5).abs() < 1e-12, "norm u={}", res.u_norm);
    assert!((res.v_norm - 0.25).abs() < 1e-12, "norm v={}", res.v_norm);
    assert_eq!(res.u_domain, [0.0, 10.0]);
    assert_eq!(res.v_domain, [0.0, 20.0]);
    assert!(dist3(res.point, [5.0, 5.0, 0.0]) < 1e-12);
    assert!(res.distance < 1e-12);
    assert!(!res.on_edge);

    // Non-symmetric (u, v) location on the same 0..10 x 0..20 plane to catch u/v swaps in raw too.
    let asym = evaluate_nurbs_uv_pt(&srf, false, false, [2.0, 16.0, 4.0], 1e-6).unwrap();
    assert!((asym.u - 2.0).abs() < 1e-12, "raw u={}", asym.u);
    assert!((asym.v - 16.0).abs() < 1e-12, "raw v={}", asym.v);
    assert!((asym.u_norm - 0.2).abs() < 1e-12, "norm u={}", asym.u_norm);
    assert!((asym.v_norm - 0.8).abs() < 1e-12, "norm v={}", asym.v_norm);
    assert!(dist3(asym.point, [2.0, 16.0, 0.0]) < 1e-12);
    assert!((asym.distance - 4.0).abs() < 1e-12);
    assert!(!asym.on_edge);

    let raw_msg = format_uv_report(&res, false);
    assert!(raw_msg.contains("u = 5.000000, v = 5.000000"), "{raw_msg}");
    let norm_msg = format_uv_report(&res, true);
    assert!(
        norm_msg.contains("normalized parameters: u = 0.500000, v = 0.250000"),
        "{norm_msg}"
    );
}

#[test]
fn non_planar_nurbs_saddle_and_rational_cylinder_exact_inverse_eval() {
    // 1. Curved saddle surface z = 0.25 * (u^2 - v^2) on [-2, 2] x [-2, 2].
    let saddle = saddle_surface();
    let (u_true, v_true) = (0.8, -1.2);
    let on_saddle = [u_true, v_true, 0.25 * (u_true * u_true - v_true * v_true)];
    let res = evaluate_nurbs_uv_pt(&saddle, false, false, on_saddle, 1e-6).unwrap();
    assert!((res.u - u_true).abs() < 1e-8, "u={}", res.u);
    assert!((res.v - v_true).abs() < 1e-8, "v={}", res.v);
    assert!((res.u_norm - 0.7).abs() < 1e-8, "u_norm={}", res.u_norm);
    assert!((res.v_norm - 0.2).abs() < 1e-8, "v_norm={}", res.v_norm);
    assert!(dist3(res.point, on_saddle) < 1e-8);
    assert!(res.distance < 1e-8);

    // 2. Exact rational NURBS cylinder (r = 3.0, z in [0, 10], closed in u).
    let cyl = nurbs_cylinder(3.0, 10.0);
    let target = [0.0, 6.0, 4.0]; // closest point is (0, 3, 4) at u = pi/2 (norm 0.25), v = 4 (norm 0.4).
    let cyl_res = evaluate_nurbs_uv_pt(&cyl, true, false, target, 1e-6).unwrap();
    assert!((cyl_res.u - FRAC_PI_2).abs() < 1e-7, "u={}", cyl_res.u);
    assert!((cyl_res.v - 4.0).abs() < 1e-7, "v={}", cyl_res.v);
    assert!(
        (cyl_res.u_norm - 0.25).abs() < 1e-7,
        "u_norm={}",
        cyl_res.u_norm
    );
    assert!(
        (cyl_res.v_norm - 0.4).abs() < 1e-7,
        "v_norm={}",
        cyl_res.v_norm
    );
    assert!(dist3(cyl_res.point, [0.0, 3.0, 4.0]) < 1e-7);
    assert!((cyl_res.distance - 3.0).abs() < 1e-7);
    assert!(!cyl_res.on_edge);
}

#[test]
fn boundary_clamping_and_shifted_domain_normalization() {
    let srf = tilted_plane_shifted_domain();
    // Target past u=7 edge, v=25 (which is 75% across [10, 30])
    let edge_z = 0.25 * (7.0 + 3.0) + 0.1 * (25.0 - 10.0) + 2.0;
    let res = evaluate_nurbs_uv_pt(&srf, false, false, [20.0, 25.0, edge_z], 1e-6).unwrap();
    assert!((res.u - 7.0).abs() < 1e-8, "u={}", res.u);
    assert!((res.u_norm - 1.0).abs() < 1e-8, "u_norm={}", res.u_norm);
    assert!((0.0..=1.0).contains(&res.u_norm));
    assert!((0.0..=1.0).contains(&res.v_norm));
    assert!(res.on_edge);

    // Corner past u=-3, v=10
    let corner = evaluate_nurbs_uv_pt(&srf, false, false, [-50.0, -50.0, 0.0], 1e-6).unwrap();
    assert!((corner.u - (-3.0)).abs() < 1e-8);
    assert!((corner.v - 10.0).abs() < 1e-8);
    assert!((corner.u_norm - 0.0).abs() < 1e-8);
    assert!((corner.v_norm - 0.0).abs() < 1e-8);
    assert!(corner.on_edge);
}

#[test]
fn analytic_plane_surface_record_evaluates_without_nurbs_conversion() {
    let fixtures = include_str!("fixtures/surface_records_frozen_linux.txt");
    let row = fixtures
        .lines()
        .find(|l| l.starts_with("plane\t"))
        .expect("frozen plane fixture present");
    let rec = decode_hex(row.split('\t').nth(1).unwrap());
    let res = evaluate_record_uv_pt(&rec, None, None, [0.0, 0.0, 0.0], 1e-6).unwrap();
    assert!((0.0..=1.0).contains(&res.u_norm));
    assert!((0.0..=1.0).contains(&res.v_norm));
    assert!(res.point.iter().all(|c| c.is_finite()));
}

#[test]
fn multi_span_extruded_polyline_finds_distant_span_exact_minimum() {
    // Multi-span degree-1 surface with one long span (-1, 0) -> (99, 0) and a
    // short nearby span (0, 0.1) -> (0.001, 0.1) extruded from z=0 to z=0.01.
    // The exact closest point to [0, 0, 0.005] lies on the first span at u=0.01, v=0.5.
    let srf = SurfaceRecord {
        rational: false,
        order: [2, 2],
        count: [4, 2],
        knots: [vec![0.0, 1.0, 2.0, 3.0], vec![0.0, 1.0]],
        cvs: vec![
            -1.0, 0.0, 0.0, // u=0, v=0
            -1.0, 0.0, 0.01, // u=0, v=1
            99.0, 0.0, 0.0, // u=1, v=0
            99.0, 0.0, 0.01, // u=1, v=1
            0.0, 0.1, 0.0, // u=2, v=0
            0.0, 0.1, 0.01, // u=2, v=1
            0.001, 0.1, 0.0, // u=3, v=0
            0.001, 0.1, 0.01, // u=3, v=1
        ],
    };
    let res = evaluate_nurbs_uv_pt(&srf, false, false, [0.0, 0.0, 0.005], 1e-6).unwrap();
    assert!((res.u - 0.01).abs() < 1e-9, "u={}", res.u);
    assert!((res.v - 0.5).abs() < 1e-9, "v={}", res.v);
    assert!(
        (res.u_norm - 0.01 / 3.0).abs() < 1e-9,
        "u_norm={}",
        res.u_norm
    );
    assert!((res.v_norm - 0.5).abs() < 1e-9, "v_norm={}", res.v_norm);
    assert!(dist3(res.point, [0.0, 0.0, 0.005]) < 1e-9);
    assert!(res.distance < 1e-9, "dist={}", res.distance);
}

#[test]
fn many_span_surface_above_256_cells_processes_every_cell() {
    // 301 u-spans: first 300 spans oscillate around x=1 with stationary midpoint
    // seeds at distance 1 from [0, 0, 0.5]; the final span runs from (1, +1, z)
    // to (-100, -100, z) and passes straight through [0, 0, 0.5] at distance 0,
    // even though its sampled seeds have larger initial distance sqrt(2).
    let count_u = 302usize;
    let u_knots: Vec<f64> = (0..count_u).map(|i| i as f64).collect();
    let mut cvs = Vec::with_capacity(count_u * 2 * 3);
    for i in 0..301 {
        let y = if i % 2 == 0 { 1.0 } else { -1.0 };
        cvs.extend_from_slice(&[1.0, y, 0.0, 1.0, y, 1.0]);
    }
    cvs.extend_from_slice(&[-100.0, -100.0, 0.0, -100.0, -100.0, 1.0]);

    let srf = SurfaceRecord {
        rational: false,
        order: [2, 2],
        count: [count_u, 2],
        knots: [u_knots, vec![0.0, 1.0]],
        cvs,
    };
    let res = evaluate_nurbs_uv_pt(&srf, false, false, [0.0, 0.0, 0.5], 1e-6).unwrap();
    let expected_u = 300.0 + 1.0 / 101.0;
    assert!((res.u - expected_u).abs() < 1e-9, "u={}", res.u);
    assert!((res.v - 0.5).abs() < 1e-9, "v={}", res.v);
    assert!(dist3(res.point, [0.0, 0.0, 0.5]) < 1e-9);
    assert!(res.distance < 1e-9, "dist={}", res.distance);
}

#[test]
fn rejects_non_finite_degenerate_and_over_limit_surfaces() {
    let srf = plane_0_10_x_0_20();

    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            evaluate_nurbs_uv_pt(&srf, false, false, [bad, 5.0, 0.0], 1e-6),
            Err(EvaluateUvPtError::InvalidInput)
        );
        assert_eq!(
            evaluate_nurbs_uv_pt(&srf, false, false, [5.0, 5.0, 0.0], bad),
            Err(EvaluateUvPtError::InvalidInput)
        );
        assert_eq!(normalize_parameter(bad, 0.0, 10.0), None);
    }

    assert_eq!(
        evaluate_nurbs_uv_pt(&srf, false, false, [5.0, 5.0, 0.0], -1e-6),
        Err(EvaluateUvPtError::InvalidInput)
    );

    // Degenerate knot domain
    let mut deg = srf.clone();
    deg.knots[1] = vec![4.0, 4.0];
    assert_eq!(
        evaluate_nurbs_uv_pt(&deg, false, false, [5.0, 5.0, 0.0], 1e-6),
        Err(EvaluateUvPtError::InvalidInput)
    );

    // Zero rational weight rejected cleanly
    let mut rat = nurbs_cylinder(3.0, 10.0);
    rat.cvs[3] = 0.0;
    assert_eq!(
        evaluate_nurbs_uv_pt(&rat, true, false, [0.0, 3.0, 5.0], 1e-6),
        Err(EvaluateUvPtError::InvalidInput)
    );

    // Over MAX_TOTAL_RECORDS control points rejected cleanly (valid in every other respect)
    let cu = MAX_TOTAL_RECORDS / 2 + 1;
    let mut huge_cvs = Vec::with_capacity(cu * 2 * 3);
    for i in 0..cu {
        huge_cvs.extend_from_slice(&[i as f64, 0.0, 0.0, i as f64, 1.0, 0.0]);
    }
    let huge = SurfaceRecord {
        rational: false,
        order: [2, 2],
        count: [cu, 2],
        knots: [(0..cu).map(|i| i as f64).collect(), vec![0.0, 1.0]],
        cvs: huge_cvs,
    };
    assert_eq!(
        evaluate_nurbs_uv_pt(&huge, false, false, [0.0, 0.0, 0.0], 1e-6),
        Err(EvaluateUvPtError::InvalidInput)
    );
}

#[test]
fn c_abi_maybe_uninit_and_safety_boundaries() {
    let srf = plane_0_10_x_0_20();
    let rec = surface_record(&srf);
    let target = [5.0_f64, 5.0, 0.0];

    let mut out_values = MaybeUninit::<[f64; RESULT_VALUE_LEN]>::uninit();
    let mut out_flags = MaybeUninit::<[u8; 1]>::uninit();
    let status = unsafe {
        narwhal_pure_core_evaluate_uv_pt_v1(
            rec.as_ptr(),
            rec.len(),
            2,
            2,
            target.as_ptr(),
            1e-6,
            out_values.as_mut_ptr().cast::<f64>(),
            out_flags.as_mut_ptr().cast::<u8>(),
        )
    };
    assert_eq!(status, 0);
    let values = unsafe { out_values.assume_init() };
    let flags = unsafe { out_flags.assume_init() };
    assert!((values[0] - 5.0).abs() < 1e-12); // u
    assert!((values[1] - 5.0).abs() < 1e-12); // v
    assert!((values[2] - 0.5).abs() < 1e-12); // u_norm
    assert!((values[3] - 0.25).abs() < 1e-12); // v_norm
    assert_eq!(values[4..8], [0.0, 10.0, 0.0, 20.0]);
    assert!(dist3([values[8], values[9], values[10]], [5.0, 5.0, 0.0]) < 1e-12);
    assert!(values[11] < 1e-12);
    assert_eq!(flags, [0]);

    // Unrecognised record -> status 1, outputs untouched
    let junk = [1u8, 2, 3, 4];
    let mut sentinel = [-99.0_f64; RESULT_VALUE_LEN];
    let mut flag_sentinel = [9u8; 1];
    assert_eq!(
        unsafe {
            narwhal_pure_core_evaluate_uv_pt_v1(
                junk.as_ptr(),
                junk.len(),
                0,
                0,
                target.as_ptr(),
                1e-6,
                sentinel.as_mut_ptr(),
                flag_sentinel.as_mut_ptr(),
            )
        },
        1
    );
    assert!(sentinel.iter().all(|&v| v == -99.0));
    assert_eq!(flag_sentinel, [9]);

    // Null output / bad closure flag / overlapping buffers rejected before reads/writes
    assert_eq!(
        unsafe {
            narwhal_pure_core_evaluate_uv_pt_v1(
                rec.as_ptr(),
                rec.len(),
                0,
                0,
                target.as_ptr(),
                1e-6,
                ptr::null_mut(),
                flag_sentinel.as_mut_ptr(),
            )
        },
        -1
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_evaluate_uv_pt_v1(
                rec.as_ptr(),
                rec.len(),
                3,
                0,
                target.as_ptr(),
                1e-6,
                sentinel.as_mut_ptr(),
                flag_sentinel.as_mut_ptr(),
            )
        },
        -2
    );

    let mut shared = [0.0_f64; RESULT_VALUE_LEN];
    shared[0] = 5.0;
    shared[1] = 5.0;
    shared[2] = 0.0;
    assert_eq!(
        unsafe {
            narwhal_pure_core_evaluate_uv_pt_v1(
                rec.as_ptr(),
                rec.len(),
                0,
                0,
                shared.as_ptr(),
                1e-6,
                shared.as_mut_ptr(),
                flag_sentinel.as_mut_ptr(),
            )
        },
        -1
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_evaluate_uv_pt_v1(
                rec.as_ptr(),
                rec.len(),
                0,
                0,
                target.as_ptr(),
                1e-6,
                shared.as_mut_ptr(),
                shared.as_mut_ptr().cast::<u8>(),
            )
        },
        -1
    );
}
