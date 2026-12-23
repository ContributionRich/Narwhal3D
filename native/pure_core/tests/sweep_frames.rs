//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent mathematical and FFI soundness tests for `pure_core::sweep_frames`.
use narwhal_pure_core::detmath::DetMath;

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2};
use std::mem::MaybeUninit;
use std::ptr;

use narwhal_pure_core::nearest::Nurbs;
use narwhal_pure_core::sweep_frames::{
    compute_sweep1, compute_sweep2, narwhal_pure_core_sweep1_frames_v1,
    narwhal_pure_core_sweep2_frames_v1, narwhal_pure_core_sweep_rail_stations_v1, rail_up,
    ERR_COINCIDENT_SECTION, ERR_DEGENERATE_UP, ERR_NULL, ERR_PARALLEL_UP, ERR_RAILS_MEET,
    ERR_STYLE, FRAME_STRIDE, STATUS_OK, STATUS_SHORT, STYLE_FREEFORM, STYLE_ROADLIKE,
};

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm([a[0] - b[0], a[1] - b[1], a[2] - b[2]])
}

fn assert_orthonormal(x: [f64; 3], y: [f64; 3], z: [f64; 3], expected_det: f64, tol: f64) {
    assert!((norm(x) - 1.0).abs() < tol, "|x| != 1: {x:?}");
    assert!((norm(y) - 1.0).abs() < tol, "|y| != 1: {y:?}");
    assert!((norm(z) - 1.0).abs() < tol, "|z| != 1: {z:?}");
    assert!(dot(x, y).abs() < tol, "x.y != 0: {}", dot(x, y));
    assert!(dot(y, z).abs() < tol, "y.z != 0: {}", dot(y, z));
    assert!(dot(z, x).abs() < tol, "z.x != 0: {}", dot(z, x));
    let det = dot(cross(x, y), z);
    assert!(
        (det - expected_det).abs() < tol,
        "unexpected frame handedness: det={det}, expected={expected_det}"
    );
}

/// Exact degree-2 rational quarter circle of radius `r` in XY plane from (r,0,0) to (0,r,0).
fn quarter_circle_xy(r: f64) -> (usize, Vec<f64>, Vec<f64>, bool) {
    let w = FRAC_1_SQRT_2;
    let knots = vec![0.0, 0.0, 1.0, 1.0];
    let cvs = vec![r, 0.0, 0.0, 1.0, r * w, r * w, 0.0, w, 0.0, r, 0.0, 1.0];
    (3, knots, cvs, true)
}

/// Exact degree-2 rational quarter circle in a tilted plane with normal `(0, 0.6, 0.8)`.
fn quarter_circle_tilted(r: f64) -> (usize, Vec<f64>, Vec<f64>, bool) {
    // Basis in tilted plane: u = (1, 0, 0), v = (0, 0.8, -0.6), n = u x v = (0, 0.6, 0.8).
    let w = FRAC_1_SQRT_2;
    let p0 = [r, 0.0, 0.0];
    let p1 = [r, 0.8 * r, -0.6 * r];
    let p2 = [0.0, 0.8 * r, -0.6 * r];
    let knots = vec![0.0, 0.0, 1.0, 1.0];
    let cvs = vec![
        p0[0],
        p0[1],
        p0[2],
        1.0,
        p1[0] * w,
        p1[1] * w,
        p1[2] * w,
        w,
        p2[0],
        p2[1],
        p2[2],
        1.0,
    ];
    (3, knots, cvs, true)
}

/// 3D non-planar helical cubic B-spline rail with non-zero torsion and varying curvature.
fn helical_3d_rail() -> (usize, Vec<f64>, Vec<f64>, bool) {
    // Clamped cubic B-spline with 8 control points spiralling upward in Z.
    let pts = [
        [5.0, 0.0, 0.0],
        [5.0, 4.0, 1.0],
        [0.0, 6.0, 2.5],
        [-5.0, 4.0, 4.2],
        [-6.0, -1.0, 6.0],
        [-2.0, -6.0, 8.0],
        [4.0, -5.0, 10.2],
        [7.0, 0.0, 12.5],
    ];
    let cvs: Vec<f64> = pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
    // 8 CVs, order 4 -> 8 + 4 - 2 = 10 knots (clamped on [0, 5]).
    let knots = vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 5.0, 5.0];
    (4, knots, cvs, false)
}

fn line_nurbs(p0: [f64; 3], p1: [f64; 3]) -> (usize, Vec<f64>, Vec<f64>, bool) {
    let knots = vec![0.0, 1.0];
    let cvs = vec![p0[0], p0[1], p0[2], 1.0, p1[0], p1[1], p1[2], 1.0];
    (2, knots, cvs, false)
}

#[test]
fn quarter_circle_freeform_matches_analytic_arclength_and_zero_twist() {
    let r = 10.0;
    let (order, knots, cvs, rational) = quarter_circle_xy(r);
    let curve = Nurbs::new(order, &knots, &cvs, rational).unwrap();
    let n = 19;
    let (params, frames) = compute_sweep1(&curve, false, STYLE_FREEFORM, None, n, 1e-11).unwrap();
    assert_eq!(params.len(), n);
    assert_eq!(frames.len(), n);

    for (i, fr) in frames.iter().enumerate() {
        assert_orthonormal(fr.x, fr.y, fr.z, 1.0, 1e-12);
        let theta = FRAC_PI_2 * (i as f64) / ((n - 1) as f64);
        let expected_p = [r * theta.dcos(), r * theta.dsin(), 0.0];
        let expected_z = [-theta.dsin(), theta.dcos(), 0.0];
        let expected_x = [0.0, 0.0, -1.0];
        let expected_y = [-theta.dcos(), -theta.dsin(), 0.0];
        assert!(
            dist(fr.origin, expected_p) < 1e-9,
            "station {i}: origin {:?} != {:?}",
            fr.origin,
            expected_p
        );
        assert!(
            dist(fr.z, expected_z) < 1e-9,
            "station {i}: z {:?} != {:?}",
            fr.z,
            expected_z
        );
        assert!(
            dist(fr.x, expected_x) < 1e-11,
            "station {i}: x {:?} drifted from {:?}",
            fr.x,
            expected_x
        );
        assert!(
            dist(fr.y, expected_y) < 1e-9,
            "station {i}: y {:?} != {:?}",
            fr.y,
            expected_y
        );
    }
}

#[test]
fn helical_rail_freeform_is_rotation_minimising_and_differs_from_frenet() {
    let (order, knots, cvs, rational) = helical_3d_rail();
    let curve = Nurbs::new(order, &knots, &cvs, rational).unwrap();
    let (params, frames) = compute_sweep1(&curve, false, STYLE_FREEFORM, None, 41, 1e-10).unwrap();
    assert_eq!(frames.len(), 41);

    // 1. Every frame must be strictly orthonormal (single-reflection mutation fails |z.x| < 1e-11).
    for (i, fr) in frames.iter().enumerate() {
        assert_orthonormal(fr.x, fr.y, fr.z, 1.0, 1e-11);
        assert!(
            dot(fr.x, fr.z).abs() < 1e-12,
            "station {i}: x not orthogonal to z: {}",
            dot(fr.x, fr.z)
        );
    }

    // 2. Zero twist rate: discrete twist between adjacent stations must be tiny.
    let mut total_twist = 0.0;
    for w in frames.windows(2) {
        let a = w[0];
        let b = w[1];
        // Parallel-transport a.x into b's normal plane only to measure twist rate:
        let dx = [b.x[0] - a.x[0], b.x[1] - a.x[1], b.x[2] - a.x[2]];
        let mid_y = [
            0.5 * (a.y[0] + b.y[0]),
            0.5 * (a.y[1] + b.y[1]),
            0.5 * (a.y[2] + b.y[2]),
        ];
        let step_twist = dot(dx, mid_y);
        assert!(
            step_twist.abs() < 1e-3,
            "excessive twist step {step_twist} between frames"
        );
        total_twist += step_twist;
    }
    assert!(
        total_twist.abs() < 5e-3,
        "RMF accumulated nonzero twist: {total_twist}"
    );

    // 3. Differs from Frenet frame: angle between RMF x and Frenet normal changes significantly
    //    because the 3D helix has nonzero torsion.
    let frenet_angle = |idx: usize| -> f64 {
        let [_, _d1, d2] = curve.derivatives(params[idx]);
        let t = frames[idx].z;
        let proj = dot(d2, t);
        let n_raw = [
            d2[0] - proj * t[0],
            d2[1] - proj * t[1],
            d2[2] - proj * t[2],
        ];
        let n_len = norm(n_raw);
        assert!(n_len > 1e-6, "curvature vanished at {idx}");
        let n = [n_raw[0] / n_len, n_raw[1] / n_len, n_raw[2] / n_len];
        let c = dot(frames[idx].x, n);
        let s = dot(frames[idx].y, n);
        s.datan2(c)
    };
    let a0 = frenet_angle(0);
    let a_end = frenet_angle(frames.len() - 1);
    let mut diff = (a_end - a0).abs();
    if diff > std::f64::consts::PI {
        diff = 2.0 * std::f64::consts::PI - diff;
    }
    assert!(
        diff.to_degrees() > 20.0,
        "RMF failed to diverge from Frenet on 3D helix: delta={:.2} deg",
        diff.to_degrees()
    );
}

#[test]
fn roadlike_uses_plane_normal_for_planar_rail_and_world_z_for_nonplanar() {
    // 1. Planar rail in tilted plane with normal (0, 0.6, 0.8).
    let (order, knots, cvs, rational) = quarter_circle_tilted(10.0);
    let planar = Nurbs::new(order, &knots, &cvs, rational).unwrap();
    let (_, planar_frames) =
        compute_sweep1(&planar, false, STYLE_ROADLIKE, None, 11, 1e-10).unwrap();
    let pts: Vec<[f64; 3]> = planar_frames.iter().map(|f| f.origin).collect();
    let up = rail_up(&pts);
    let expected_normal = [0.0, 0.6, 0.8];
    assert!(
        (dot(up, expected_normal).abs() - 1.0).abs() < 1e-9,
        "planar rail_up {up:?} != +/-{expected_normal:?}"
    );
    for fr in &planar_frames {
        assert_orthonormal(fr.x, fr.y, fr.z, -1.0, 1e-11);
        // For a planar rail whose up is the plane normal, y = (z x n) x z = n (up to sign).
        assert!(
            (dot(fr.y, expected_normal).abs() - 1.0).abs() < 1e-9,
            "planar roadlike y {:?} not aligned with plane normal",
            fr.y
        );
    }

    // 2. Non-planar 3D helix: default Roadlike up must be world Z [0, 0, 1].
    let (ho, hk, hc, hr) = helical_3d_rail();
    let helix = Nurbs::new(ho, &hk, &hc, hr).unwrap();
    let (_, helix_frames) = compute_sweep1(&helix, false, STYLE_ROADLIKE, None, 21, 1e-10).unwrap();
    let hpts: Vec<[f64; 3]> = helix_frames.iter().map(|f| f.origin).collect();
    let hup = rail_up(&hpts);
    assert_eq!(
        hup,
        [0.0, 0.0, 1.0],
        "non-planar rail must default to world Z"
    );
    for fr in &helix_frames {
        assert_orthonormal(fr.x, fr.y, fr.z, -1.0, 1e-11);
        // x = unit(z x world_Z) => x.z_component == 0.
        assert!(
            fr.x[2].abs() < 1e-12,
            "non-planar roadlike x {:?} not horizontal (up != world Z)",
            fr.x
        );
    }
}

/// Worked out by hand, signs included: Roadlike x is `tangent x up`, y is `x x tangent`.
#[test]
fn straight_and_roadlike_frames_equal_the_hand_worked_axes() {
    let (o, k, c, r) = line_nurbs([1.0, 2.0, 3.0], [1.0, 2.0, 13.0]);
    let line = Nurbs::new(o, &k, &c, r).unwrap();
    let (o, k, c, r) = quarter_circle_xy(10.0);
    let arc = Nurbs::new(o, &k, &c, r).unwrap();
    let s = FRAC_1_SQRT_2;
    let along_z = [[1.0, 2.0, 3.0], [1.0, 2.0, 8.0], [1.0, 2.0, 13.0]];
    let round = [
        [10.0, 0.0, 0.0],
        [10.0 * s, 10.0 * s, 0.0],
        [0.0, 10.0, 0.0],
    ];
    let (px, py, pz) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
    let nx = [-1.0, 0.0, 0.0];
    let up = Some([0.0, 5.0, 0.0]);
    for (label, curve, linear, style, up, origins, axes) in [
        // Z x X = Y, then Z x Y = -X; a straight rail never turns the frame.
        (
            "straight Freeform",
            &line,
            true,
            STYLE_FREEFORM,
            None,
            along_z,
            [[py, nx, pz]; 3],
        ),
        // x = Z x Y = -X; y = -X x Z = Y.
        (
            "straight Roadlike",
            &line,
            true,
            STYLE_ROADLIKE,
            up,
            along_z,
            [[nx, py, pz]; 3],
        ),
        // The up defaults to the arc's plane normal +Z, so x points outward.
        (
            "arc Roadlike",
            &arc,
            false,
            STYLE_ROADLIKE,
            None,
            round,
            [[px, pz, py], [[s, s, 0.0], pz, [-s, s, 0.0]], [py, pz, nx]],
        ),
    ] {
        let (_, frames) = compute_sweep1(curve, linear, style, up, 3, 1e-10).unwrap();
        assert_eq!(frames.len(), 3, "{label}");
        for ((fr, origin), [x, y, z]) in frames.iter().zip(origins).zip(axes) {
            for (got, want) in [(fr.origin, origin), (fr.x, x), (fr.y, y), (fr.z, z)] {
                assert!(dist(got, want) < 1e-9, "{label}: {got:?} != {want:?}");
            }
        }
    }
}

#[test]
fn sweep2_scales_and_corresponds_by_normalised_arclength() {
    // Rail A: quarter circle of radius 10 in XY (length = 5*pi).
    // Rail B: quarter circle of radius 14 in XY shifted +2 in Z, then linearly varying
    // Actually use two curves with genuinely varying separation:
    // Rail A: quarter circle of radius 10 from (10,0,0) to (0,10,0).
    // Rail B: straight line from (12,0,0) to (0,16,0) (length = sqrt(144+256) = 20 != 5*pi).
    // Start separation = 2.0, end separation = 6.0 -> scales go from 1.0 to 3.0!
    let (oa, ka, ca, ra) = quarter_circle_xy(10.0);
    let (ob, kb, cb, rb) = line_nurbs([12.0, 0.0, 0.0], [0.0, 16.0, 0.0]);
    let rail_a = Nurbs::new(oa, &ka, &ca, ra).unwrap();
    let rail_b = Nurbs::new(ob, &kb, &cb, rb).unwrap();

    let sec_start = [10.0, 0.0, 0.0];
    let sec_end = [12.0, 0.0, 0.0]; // base_len = 2.0
    let n = 9;
    let res = compute_sweep2(&rail_a, false, &rail_b, true, sec_start, sec_end, n, 1e-10).unwrap();
    assert_eq!(res.frames.len(), n);
    assert_eq!(res.scales.len(), n);
    assert_orthonormal(
        res.base_frame.x,
        res.base_frame.y,
        res.base_frame.z,
        1.0,
        1e-12,
    );
    assert!((res.scales[0] - 1.0).abs() < 1e-12);
    assert!((res.scales[n - 1] - 3.0).abs() < 1e-12);

    for i in 0..n {
        let f = (i as f64) / ((n - 1) as f64);
        let theta = FRAC_PI_2 * f;
        let expected_a = [10.0 * theta.dcos(), 10.0 * theta.dsin(), 0.0];
        let expected_b = [12.0 * (1.0 - f), 16.0 * f, 0.0];
        let expected_len = dist(expected_a, expected_b);
        let expected_scale = expected_len / 2.0;

        let fr = res.frames[i];
        assert_orthonormal(fr.x, fr.y, fr.z, 1.0, 1e-12);
        assert!(dist(fr.origin, expected_a) < 1e-9);
        assert!(
            (res.scales[i] - expected_scale).abs() < 1e-9,
            "station {i}: scale {} != {expected_scale}",
            res.scales[i]
        );
        let mapped_end = [
            fr.origin[0] + fr.x[0] * (res.scales[i] * 2.0),
            fr.origin[1] + fr.x[1] * (res.scales[i] * 2.0),
            fr.origin[2] + fr.x[2] * (res.scales[i] * 2.0),
        ];
        assert!(
            dist(mapped_end, expected_b) < 1e-9,
            "station {i}: mapped end {mapped_end:?} != {expected_b:?}"
        );
    }
}

#[test]
fn error_refusals_return_exact_codes() {
    let (o, k, c, r) = quarter_circle_xy(10.0);
    let curve = Nurbs::new(o, &k, &c, r).unwrap();

    // Unknown style
    assert_eq!(
        compute_sweep1(&curve, false, 2, None, 5, 1e-9).unwrap_err(),
        ERR_STYLE
    );
    // Degenerate Roadlike up
    assert_eq!(
        compute_sweep1(
            &curve,
            false,
            STYLE_ROADLIKE,
            Some([0.0, 0.0, 0.0]),
            5,
            1e-9
        )
        .unwrap_err(),
        ERR_DEGENERATE_UP
    );
    // Parallel Roadlike up on vertical Z line
    let (lo, lk, lc, lr) = line_nurbs([0.0, 0.0, 0.0], [0.0, 0.0, 10.0]);
    let vline = Nurbs::new(lo, &lk, &lc, lr).unwrap();
    assert_eq!(
        compute_sweep1(&vline, true, STYLE_ROADLIKE, Some([0.0, 0.0, 1.0]), 3, 1e-9).unwrap_err(),
        ERR_PARALLEL_UP
    );
    // Sweep2 coincident section endpoints
    let (lo2, lk2, lc2, lr2) = line_nurbs([0.0, 5.0, 0.0], [0.0, 5.0, 10.0]);
    let vline2 = Nurbs::new(lo2, &lk2, &lc2, lr2).unwrap();
    assert_eq!(
        compute_sweep2(
            &vline,
            true,
            &vline2,
            true,
            [1.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
            3,
            1e-9
        )
        .unwrap_err(),
        ERR_COINCIDENT_SECTION
    );
    // Sweep2 rails meet
    assert_eq!(
        compute_sweep2(
            &vline,
            true,
            &vline,
            true,
            [0.0, 0.0, 0.0],
            [0.0, 5.0, 0.0],
            3,
            1e-9
        )
        .unwrap_err(),
        ERR_RAILS_MEET
    );
}

#[test]
fn ffi_maybe_uninit_all_three_exports_short_ok_and_overlap() {
    let (o, k, c, r) = quarter_circle_xy(10.0);
    let (ob, kb, cb, rb) = line_nurbs([12.0, 0.0, 0.0], [0.0, 16.0, 0.0]);
    let s0 = [10.0, 0.0, 0.0];
    let s1 = [12.0, 0.0, 0.0];

    // 1. sweep_rail_stations_v1: STATUS_SHORT -> STATUS_OK -> overlap ERR_NULL
    let mut n_out = MaybeUninit::<usize>::uninit();
    let rc_short = unsafe {
        narwhal_pure_core_sweep_rail_stations_v1(
            o,
            k.as_ptr(),
            k.len(),
            c.as_ptr(),
            c.len() / 4,
            u8::from(r),
            0,
            0,
            1e-9,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            n_out.as_mut_ptr(),
        )
    };
    assert_eq!(rc_short, STATUS_SHORT);
    let auto_n = unsafe { n_out.assume_init() };
    assert!((18..=96).contains(&auto_n));

    let mut params = vec![MaybeUninit::<f64>::uninit(); auto_n];
    let mut up = [MaybeUninit::<f64>::uninit(); 3];
    let rc_ok = unsafe {
        narwhal_pure_core_sweep_rail_stations_v1(
            o,
            k.as_ptr(),
            k.len(),
            c.as_ptr(),
            c.len() / 4,
            u8::from(r),
            0,
            0,
            1e-9,
            params.as_mut_ptr().cast(),
            params.len(),
            up.as_mut_ptr().cast(),
            up.len(),
            n_out.as_mut_ptr(),
        )
    };
    assert_eq!(rc_ok, STATUS_OK);
    let up_init = [
        unsafe { up[0].assume_init() },
        unsafe { up[1].assume_init() },
        unsafe { up[2].assume_init() },
    ];
    assert!((up_init[2].abs() - 1.0).abs() < 1e-12);

    // Overlap: out_rail_up aliases out_params; sentinels must stay untouched.
    let mut ov_params = vec![555.0_f64; auto_n];
    let mut ov_count: usize = 0xCAFE_BABE;
    let rc_ov = unsafe {
        narwhal_pure_core_sweep_rail_stations_v1(
            o,
            k.as_ptr(),
            k.len(),
            c.as_ptr(),
            c.len() / 4,
            u8::from(r),
            0,
            0,
            1e-9,
            ov_params.as_mut_ptr(),
            ov_params.len(),
            ov_params.as_mut_ptr(),
            3,
            &mut ov_count,
        )
    };
    assert_eq!(rc_ov, ERR_NULL);
    assert_eq!(ov_count, 0xCAFE_BABE);
    assert!(ov_params.iter().all(|&v| v == 555.0));

    // 2. sweep2_frames_v1: STATUS_SHORT -> STATUS_OK -> overlap ERR_NULL
    let mut n2 = MaybeUninit::<usize>::uninit();
    let rc2_short = unsafe {
        narwhal_pure_core_sweep2_frames_v1(
            o,
            k.as_ptr(),
            k.len(),
            c.as_ptr(),
            c.len() / 4,
            u8::from(r),
            0,
            ob,
            kb.as_ptr(),
            kb.len(),
            cb.as_ptr(),
            cb.len() / 4,
            u8::from(rb),
            1,
            s0.as_ptr(),
            s1.as_ptr(),
            7,
            1e-9,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            n2.as_mut_ptr(),
        )
    };
    assert_eq!(rc2_short, STATUS_SHORT);
    assert_eq!(unsafe { n2.assume_init() }, 7);

    let mut base_f = [MaybeUninit::<f64>::uninit(); FRAME_STRIDE];
    let mut frames2 = vec![MaybeUninit::<f64>::uninit(); 7 * FRAME_STRIDE];
    let mut scales2 = vec![MaybeUninit::<f64>::uninit(); 7];
    let rc2_ok = unsafe {
        narwhal_pure_core_sweep2_frames_v1(
            o,
            k.as_ptr(),
            k.len(),
            c.as_ptr(),
            c.len() / 4,
            u8::from(r),
            0,
            ob,
            kb.as_ptr(),
            kb.len(),
            cb.as_ptr(),
            cb.len() / 4,
            u8::from(rb),
            1,
            s0.as_ptr(),
            s1.as_ptr(),
            7,
            1e-9,
            base_f.as_mut_ptr().cast(),
            base_f.len(),
            frames2.as_mut_ptr().cast(),
            frames2.len(),
            scales2.as_mut_ptr().cast(),
            scales2.len(),
            n2.as_mut_ptr(),
        )
    };
    assert_eq!(rc2_ok, STATUS_OK);
    assert!((unsafe { scales2[0].assume_init() } - 1.0).abs() < 1e-12);
    assert!((unsafe { scales2[6].assume_init() } - 3.0).abs() < 1e-12);

    // Overlap: out_scales aliases out_frames; sentinels must stay untouched.
    let mut ov_base = [666.0_f64; FRAME_STRIDE];
    let mut ov_frames2 = vec![888.0_f64; 7 * FRAME_STRIDE];
    let mut ov_n2: usize = 0xBAD0_C0DE;
    let rc2_ov = unsafe {
        narwhal_pure_core_sweep2_frames_v1(
            o,
            k.as_ptr(),
            k.len(),
            c.as_ptr(),
            c.len() / 4,
            u8::from(r),
            0,
            ob,
            kb.as_ptr(),
            kb.len(),
            cb.as_ptr(),
            cb.len() / 4,
            u8::from(rb),
            1,
            s0.as_ptr(),
            s1.as_ptr(),
            7,
            1e-9,
            ov_base.as_mut_ptr(),
            ov_base.len(),
            ov_frames2.as_mut_ptr(),
            ov_frames2.len(),
            ov_frames2.as_mut_ptr(),
            7,
            &mut ov_n2,
        )
    };
    assert_eq!(rc2_ov, ERR_NULL);
    assert_eq!(ov_n2, 0xBAD0_C0DE);
    assert!(ov_base.iter().all(|&v| v == 666.0));
    assert!(ov_frames2.iter().all(|&v| v == 888.0));

    // 3. sweep1_frames_v1 null out_station_count rejected
    let rc1_null = unsafe {
        narwhal_pure_core_sweep1_frames_v1(
            o,
            k.as_ptr(),
            k.len(),
            c.as_ptr(),
            c.len() / 4,
            u8::from(r),
            0,
            STYLE_FREEFORM,
            0,
            ptr::null(),
            5,
            1e-9,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
        )
    };
    assert_eq!(rc1_null, ERR_NULL);
}

#[test]
fn edge_cases_short_rail_tiny_domain_two_station_planar_and_tiny_chord() {
    // 1. Short rail (length 0.01) vs long rail (length 1.0) with coarse tol=0.01:
    //    midpoint station must stay at fraction 0.5 on BOTH rails (never snap to start).
    let (oa, ka, ca, ra) = line_nurbs([0.0, 0.0, 0.0], [0.01, 0.0, 0.0]);
    let (ob, kb, cb, rb) = line_nurbs([0.0, 1.0, 0.0], [1.0, 1.0, 0.0]);
    let rail_a = Nurbs::new(oa, &ka, &ca, ra).unwrap();
    let rail_b = Nurbs::new(ob, &kb, &cb, rb).unwrap();
    let res = compute_sweep2(
        &rail_a,
        true,
        &rail_b,
        true,
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        3,
        0.01,
    )
    .unwrap();
    assert!(
        (res.frames[1].origin[0] - 0.005).abs() < 1e-12,
        "short rail midpoint snapped: {:?}",
        res.frames[1].origin
    );

    // 2. Unit-length line with tiny parameter domain [0, 1e-12]: midpoint must be 5e-13.
    let tiny_k = [0.0, 1e-12];
    let tiny_c = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0];
    let tiny_line = Nurbs::new(2, &tiny_k, &tiny_c, false).unwrap();
    let (t_params, t_frames) =
        compute_sweep1(&tiny_line, true, STYLE_FREEFORM, None, 3, 1e-9).unwrap();
    assert!(
        (t_params[1] - 5e-13).abs() < 1e-18,
        "tiny domain midpoint wrong: {t_params:?}"
    );
    assert!((t_frames[1].origin[0] - 0.5).abs() < 1e-12);

    // 3. Planar quadratic in YZ plane with stations=2 and Roadlike up=None:
    //    plane normal is (+/-1, 0, 0), NOT world Z (which would be parallel to start tangent!).
    let q_k = [0.0, 0.0, 1.0, 1.0];
    let q_c = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 1.0];
    let quad = Nurbs::new(3, &q_k, &q_c, false).unwrap();
    let (_, q_frames) = compute_sweep1(&quad, false, STYLE_ROADLIKE, None, 2, 1e-9).unwrap();
    assert_eq!(q_frames.len(), 2);
    for fr in &q_frames {
        assert_orthonormal(fr.x, fr.y, fr.z, -1.0, 1e-11);
    }

    // 4. Tiny chord (< 1e-9) with 90-degree tangent turn in Freeform:
    //    must reproject x_prev cleanly without failing degenerate tangent.
    let s_c = [
        0.0, 0.0, 0.0, 1.0, 5e-10, 0.0, 0.0, 1.0, 5e-10, 0.0, 5e-10, 1.0,
    ];
    let tiny_quad = Nurbs::new(3, &q_k, &s_c, false).unwrap();
    let (_, s_frames) = compute_sweep1(&tiny_quad, false, STYLE_FREEFORM, None, 2, 1e-12).unwrap();
    assert_eq!(s_frames.len(), 2);
    for fr in &s_frames {
        assert_orthonormal(fr.x, fr.y, fr.z, 1.0, 1e-11);
    }
}
