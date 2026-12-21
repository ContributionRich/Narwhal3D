//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Closed-form mathematical and C ABI soundness tests for `narwhal_pure_core_conic_net_v1`.

use narwhal_pure_core::conic_modes::{
    conic_from_rho, conic_from_weight, conic_rho_from_point, eval_rational_quadratic,
    hyperbola_from_center_net, narwhal_pure_core_conic_net_v1, parabola_from_focus_net,
    parabola_from_three_net, parabola_from_vertex_net, parabola_through_direction_net,
    ConicNetError, CONIC_FLAG_HALF, CONIC_KIND_CONIC, CONIC_KIND_HYPERBOLA_CENTER,
    CONIC_KIND_PARABOLA_FOCUS, CONIC_KIND_PARABOLA_THREE, CONIC_KIND_PARABOLA_THROUGH_DIR,
    CONIC_KIND_PARABOLA_VERTEX, CONIC_KIND_RHO_FROM_POINT, CONIC_KIND_WEIGHTED,
    CONIC_NET_HOMOGENEOUS_LEN, CONIC_NET_KNOTS_LEN, CONIC_NET_META_LEN, ERR_HYPERBOLA_END_ON_AXIS,
    ERR_INVALID, ERR_INVALID_THROUGH_POINT, ERR_SHORT, OK,
};
use std::mem::MaybeUninit;
use std::ptr;

fn eval_homog(h: &[f64; 12], t: f64) -> [f64; 3] {
    let p0 = [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
    let p1 = [h[4] / h[7], h[5] / h[7], h[6] / h[7]];
    let p2 = [h[8] / h[11], h[9] / h[11], h[10] / h[11]];
    eval_rational_quadratic(p0, p1, p2, h[7], t)
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[test]
fn conic_from_rho_exact_weights_and_boundary_refusals() {
    let start = [-1.0, 0.0, 0.0];
    let end = [1.0, 0.0, 0.0];
    let apex = [0.0, 1.0, 0.0];

    for (rho, expected_w) in [
        (0.25, 1.0 / 3.0),
        (0.5, 1.0),
        (0.75, 3.0),
        (
            std::f64::consts::FRAC_1_SQRT_2 / (1.0 + std::f64::consts::FRAC_1_SQRT_2),
            std::f64::consts::FRAC_1_SQRT_2,
        ),
    ] {
        let sol = conic_from_rho(start, end, apex, rho).expect("valid rho must solve");
        assert!(sol.is_rational);
        assert_eq!(sol.knots, [0.0, 0.0, 1.0, 1.0]);
        assert!((sol.homogeneous[3] - 1.0).abs() < 1e-15);
        assert!((sol.homogeneous[7] - expected_w).abs() < 1e-14);
        assert!((sol.homogeneous[11] - 1.0).abs() < 1e-15);
        assert!((sol.meta[6] - rho).abs() < 1e-15);

        let mid = eval_homog(&sol.homogeneous, 0.5);
        assert!(mid[0].abs() < 1e-12);
        assert!((mid[1] - rho).abs() < 1e-12);
        assert!(mid[2].abs() < 1e-12);
    }

    // Boundary and degenerate refusals
    for bad_rho in [
        0.0,
        1.0,
        -0.1,
        1.1,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert_eq!(
            conic_from_rho(start, end, apex, bad_rho),
            Err(ConicNetError::InvalidInput)
        );
    }
    assert_eq!(
        conic_from_rho([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], apex, 0.5),
        Err(ConicNetError::CoincidentEnds)
    );
}

#[test]
fn conic_rho_from_point_3d_tilted_plane_and_refusals() {
    // Non-axis-aligned 3D triangle with known rho = 0.4 -> midpoint at 0.6*M + 0.4*apex
    let start = [1.0, 2.0, 3.0];
    let end = [5.0, 4.0, 1.0];
    let apex = [2.0, 7.0, 6.0];
    let mid_chord = [3.0, 3.0, 2.0];
    let rho_target = 0.4;
    let through = [
        (1.0 - rho_target) * mid_chord[0] + rho_target * apex[0],
        (1.0 - rho_target) * mid_chord[1] + rho_target * apex[1],
        (1.0 - rho_target) * mid_chord[2] + rho_target * apex[2],
    ];

    let sol = conic_rho_from_point(start, end, apex, through).expect("interior point solves");
    assert!(sol.is_rational);
    assert!((sol.meta[6] - rho_target).abs() < 1e-12);
    let expected_w = rho_target / (1.0 - rho_target);
    assert!((sol.homogeneous[7] - expected_w).abs() < 1e-12);
    assert!(dist3(eval_homog(&sol.homogeneous, 0.5), through) < 1e-12);

    // Off-plane point refused
    assert_eq!(
        conic_rho_from_point(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.5, 0.25]
        ),
        Err(ConicNetError::InvalidThroughPoint)
    );
    // Outside triangle refused
    assert_eq!(
        conic_rho_from_point(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, -0.2, 0.0]
        ),
        Err(ConicNetError::InvalidThroughPoint)
    );
    // Collinear triangle refused
    assert_eq!(
        conic_rho_from_point(
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.5, 0.0, 0.0]
        ),
        Err(ConicNetError::InvalidThroughPoint)
    );
}

#[test]
fn parabola_constructions_have_exact_unit_weight_and_focus() {
    // y^2 = 4x: vertex (0,0,0), focus (1,0,0), end (1,2,0)
    let full = parabola_from_vertex_net([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 2.0, 0.0], false)
        .expect("full parabola");
    assert!(!full.is_rational);
    assert_eq!(full.knots, [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(full.homogeneous[3], 1.0);
    assert_eq!(full.homogeneous[7], 1.0);
    assert_eq!(full.homogeneous[11], 1.0);
    assert!(dist3(eval_homog(&full.homogeneous, 0.0), [1.0, -2.0, 0.0]) < 1e-12);
    assert!(dist3(eval_homog(&full.homogeneous, 0.5), [0.0, 0.0, 0.0]) < 1e-12);
    assert!(dist3(eval_homog(&full.homogeneous, 1.0), [1.0, 2.0, 0.0]) < 1e-12);
    assert_eq!(&full.meta[0..3], &[0.0, 0.0, 0.0]);
    assert_eq!(&full.meta[3..6], &[1.0, 0.0, 0.0]);

    // Half parabola runs vertex -> end
    let half = parabola_from_vertex_net([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 2.0, 0.0], true)
        .expect("half parabola");
    assert!(!half.is_rational);
    assert_eq!(half.homogeneous[7], 1.0);
    assert!(dist3(eval_homog(&half.homogeneous, 0.0), [0.0, 0.0, 0.0]) < 1e-12);
    assert!(dist3(eval_homog(&half.homogeneous, 1.0), [1.0, 2.0, 0.0]) < 1e-12);

    // Focus construction matches vertex construction
    let by_focus =
        parabola_from_focus_net([1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [1.0, 2.0, 0.0], false)
            .expect("focus parabola");
    assert!(!by_focus.is_rational);
    assert_eq!(by_focus.homogeneous[7], 1.0);
    assert!(dist3(eval_homog(&by_focus.homogeneous, 0.5), [0.0, 0.0, 0.0]) < 1e-12);
    assert!(
        dist3(
            [by_focus.meta[0], by_focus.meta[1], by_focus.meta[2]],
            [0.0, 0.0, 0.0]
        ) < 1e-12
    );

    // Three-point symmetric parabola preserves reversed start->end orientation
    let three = parabola_from_three_net([1.0, 2.0, 0.0], [1.0, -2.0, 0.0], [0.0, 0.0, 0.0])
        .expect("three-point parabola");
    assert!(!three.is_rational);
    assert_eq!(three.homogeneous[7], 1.0);
    assert!(dist3(eval_homog(&three.homogeneous, 0.0), [1.0, 2.0, 0.0]) < 1e-12);
    assert!(dist3(eval_homog(&three.homogeneous, 1.0), [1.0, -2.0, 0.0]) < 1e-12);
    assert!(
        dist3(
            [three.meta[3], three.meta[4], three.meta[5]],
            [1.0, 0.0, 0.0]
        ) < 1e-12
    );

    // Asymmetric through-direction parabola passes through all 3 points
    let p0 = [1.0, -2.0, 0.0];
    let pt = [0.0, 0.0, 0.0];
    let p2 = [1.0, 2.0, 0.0];
    let dir = [8.0, -6.0, 0.0];
    let asym = parabola_through_direction_net(p0, pt, p2, dir).expect("asymmetric parabola");
    assert!(!asym.is_rational);
    assert_eq!(asym.homogeneous[7], 1.0);
    assert!(dist3(eval_homog(&asym.homogeneous, 0.0), p0) < 1e-12);
    assert!(dist3(eval_homog(&asym.homogeneous, 1.0), p2) < 1e-12);
    // Direction parallel to chord refused
    assert_eq!(
        parabola_through_direction_net(p0, pt, p2, [1.0, 5.0, 0.0]),
        Err(ConicNetError::InvalidInput)
    );
}

#[test]
fn hyperbola_exact_equation_weight_gt_one_and_typed_axis_refusal() {
    // A = 3, B = 4, C = 5; endpoint (3.75, 3, 0) satisfies x^2/9 - y^2/16 = 1
    let sol = hyperbola_from_center_net([0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [3.75, 3.0, 0.0])
        .expect("hyperbola");
    assert!(sol.is_rational);
    assert_eq!(sol.knots, [0.0, 0.0, 1.0, 1.0]);
    let w = sol.homogeneous[7];
    assert!(w > 1.0, "hyperbola middle weight must exceed 1, got {w}");
    assert!((w - 1.25).abs() < 1e-12);
    assert!((sol.meta[7] - 3.0).abs() < 1e-12);
    assert!((sol.meta[8] - 4.0).abs() < 1e-12);
    assert!(dist3(eval_homog(&sol.homogeneous, 0.0), [3.75, -3.0, 0.0]) < 1e-12);
    assert!(dist3(eval_homog(&sol.homogeneous, 0.5), [3.0, 0.0, 0.0]) < 1e-12);
    assert!(dist3(eval_homog(&sol.homogeneous, 1.0), [3.75, 3.0, 0.0]) < 1e-12);

    for i in 0..=100 {
        let t = i as f64 / 100.0;
        let pt = eval_homog(&sol.homogeneous, t);
        let err = (pt[0] * pt[0] / 9.0 - pt[1] * pt[1] / 16.0 - 1.0).abs();
        assert!(err < 1e-12, "t={t}: hyperbola residual={err}");
    }

    // Typed refusal when end lies on the center-focus axis (including large distant collinear end)
    assert_eq!(
        hyperbola_from_center_net([0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [6.0, 0.0, 0.0]),
        Err(ConicNetError::HyperbolaEndOnAxis)
    );
    assert_eq!(
        hyperbola_from_center_net([0.0, 0.0, 0.0], [49.0, 0.0, 0.0], [-100_000.0, 0.0, 0.0]),
        Err(ConicNetError::HyperbolaEndOnAxis)
    );
    // Negative branch x <= 0 is InvalidInput (not HyperbolaEndOnAxis)
    assert_eq!(
        hyperbola_from_center_net([0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [-3.75, 3.0, 0.0]),
        Err(ConicNetError::InvalidInput)
    );
}

#[test]
fn ffi_conic_net_maybe_uninit_ok_short_and_overlap_sentinels() {
    let p0 = [0.0, 0.0, 0.0];
    let p1 = [5.0, 0.0, 0.0];
    let p2 = [3.75, 3.0, 0.0];

    // 1. STATUS_OK into MaybeUninit buffers
    let mut out_h = MaybeUninit::<[f64; CONIC_NET_HOMOGENEOUS_LEN]>::uninit();
    let mut out_k = MaybeUninit::<[f64; CONIC_NET_KNOTS_LEN]>::uninit();
    let mut out_m = MaybeUninit::<[f64; CONIC_NET_META_LEN]>::uninit();
    let mut out_r = MaybeUninit::<u32>::uninit();

    let status = unsafe {
        narwhal_pure_core_conic_net_v1(
            CONIC_KIND_HYPERBOLA_CENTER,
            0,
            p0.as_ptr(),
            p1.as_ptr(),
            p2.as_ptr(),
            ptr::null(),
            0.0,
            out_h.as_mut_ptr().cast::<f64>(),
            CONIC_NET_HOMOGENEOUS_LEN,
            out_k.as_mut_ptr().cast::<f64>(),
            CONIC_NET_KNOTS_LEN,
            out_m.as_mut_ptr().cast::<f64>(),
            CONIC_NET_META_LEN,
            out_r.as_mut_ptr(),
        )
    };
    assert_eq!(status, OK);
    let h = unsafe { out_h.assume_init() };
    let k = unsafe { out_k.assume_init() };
    let m = unsafe { out_m.assume_init() };
    let r = unsafe { out_r.assume_init() };
    assert_eq!(r, 1);
    assert_eq!(k, [0.0, 0.0, 1.0, 1.0]);
    assert!((h[7] - 1.25).abs() < 1e-12);
    assert!((m[7] - 3.0).abs() < 1e-12);
    assert!((m[8] - 4.0).abs() < 1e-12);

    // 2. STATUS_SHORT: short capacity must not mutate any sentinel buffer
    let sentinel_h = [42.25_f64; CONIC_NET_HOMOGENEOUS_LEN];
    let sentinel_k = [13.5_f64; CONIC_NET_KNOTS_LEN];
    let sentinel_m = [-99.0_f64; CONIC_NET_META_LEN];
    let sentinel_r = 0xDEAD_BEEF_u32;

    for (cap_h, cap_k, cap_m) in [(11, 4, 9), (12, 3, 9), (12, 4, 8), (0, 0, 0)] {
        let mut buf_h = sentinel_h;
        let mut buf_k = sentinel_k;
        let mut buf_m = sentinel_m;
        let mut buf_r = sentinel_r;
        let st = unsafe {
            narwhal_pure_core_conic_net_v1(
                CONIC_KIND_CONIC,
                0,
                [-1.0, 0.0, 0.0].as_ptr(),
                [1.0, 0.0, 0.0].as_ptr(),
                [0.0, 1.0, 0.0].as_ptr(),
                ptr::null(),
                0.5,
                buf_h.as_mut_ptr(),
                cap_h,
                buf_k.as_mut_ptr(),
                cap_k,
                buf_m.as_mut_ptr(),
                cap_m,
                &mut buf_r,
            )
        };
        assert_eq!(st, ERR_SHORT);
        assert_eq!(buf_h, sentinel_h);
        assert_eq!(buf_k, sentinel_k);
        assert_eq!(buf_m, sentinel_m);
        assert_eq!(buf_r, sentinel_r);
    }

    // 3. Overlap rejection must not mutate sentinels
    let mut shared = [7.5_f64; 16];
    let mut buf_k = sentinel_k;
    let mut buf_m = sentinel_m;
    let mut buf_r = sentinel_r;
    // Input p0 overlaps out_homogeneous
    let st_in_out = unsafe {
        narwhal_pure_core_conic_net_v1(
            CONIC_KIND_CONIC,
            0,
            shared.as_ptr(),
            [1.0, 0.0, 0.0].as_ptr(),
            [0.0, 1.0, 0.0].as_ptr(),
            ptr::null(),
            0.5,
            shared.as_mut_ptr(),
            12,
            buf_k.as_mut_ptr(),
            4,
            buf_m.as_mut_ptr(),
            9,
            &mut buf_r,
        )
    };
    assert_eq!(st_in_out, ERR_INVALID);
    assert_eq!(shared, [7.5_f64; 16]);
    assert_eq!(buf_k, sentinel_k);
    assert_eq!(buf_m, sentinel_m);
    assert_eq!(buf_r, sentinel_r);

    // Output out_homogeneous overlaps out_knots
    let st_out_out = unsafe {
        narwhal_pure_core_conic_net_v1(
            CONIC_KIND_CONIC,
            0,
            [-1.0, 0.0, 0.0].as_ptr(),
            [1.0, 0.0, 0.0].as_ptr(),
            [0.0, 1.0, 0.0].as_ptr(),
            ptr::null(),
            0.5,
            shared.as_mut_ptr(),
            12,
            shared.as_mut_ptr().wrapping_add(10),
            4,
            buf_m.as_mut_ptr(),
            9,
            &mut buf_r,
        )
    };
    assert_eq!(st_out_out, ERR_INVALID);
    assert_eq!(shared, [7.5_f64; 16]);
    assert_eq!(buf_m, sentinel_m);
    assert_eq!(buf_r, sentinel_r);

    // 4. Typed error codes across FFI without mutating outputs
    let mut buf_h = sentinel_h;
    let mut buf_k = sentinel_k;
    let mut buf_m = sentinel_m;
    let mut buf_r = sentinel_r;
    let st_axis = unsafe {
        narwhal_pure_core_conic_net_v1(
            CONIC_KIND_HYPERBOLA_CENTER,
            0,
            [0.0, 0.0, 0.0].as_ptr(),
            [5.0, 0.0, 0.0].as_ptr(),
            [6.0, 0.0, 0.0].as_ptr(),
            ptr::null(),
            0.0,
            buf_h.as_mut_ptr(),
            12,
            buf_k.as_mut_ptr(),
            4,
            buf_m.as_mut_ptr(),
            9,
            &mut buf_r,
        )
    };
    assert_eq!(st_axis, ERR_HYPERBOLA_END_ON_AXIS);
    assert_eq!(buf_h, sentinel_h);
    assert_eq!(buf_r, sentinel_r);

    let st_tp = unsafe {
        narwhal_pure_core_conic_net_v1(
            CONIC_KIND_RHO_FROM_POINT,
            0,
            [-1.0, 0.0, 0.0].as_ptr(),
            [1.0, 0.0, 0.0].as_ptr(),
            [0.0, 1.0, 0.0].as_ptr(),
            [0.0, -1.0, 0.0].as_ptr(),
            0.0,
            buf_h.as_mut_ptr(),
            12,
            buf_k.as_mut_ptr(),
            4,
            buf_m.as_mut_ptr(),
            9,
            &mut buf_r,
        )
    };
    assert_eq!(st_tp, ERR_INVALID_THROUGH_POINT);
    assert_eq!(buf_h, sentinel_h);

    // Invalid flag for non-half kind and valid half flag for vertex/focus kinds
    let st_flag = unsafe {
        narwhal_pure_core_conic_net_v1(
            CONIC_KIND_CONIC,
            CONIC_FLAG_HALF,
            [-1.0, 0.0, 0.0].as_ptr(),
            [1.0, 0.0, 0.0].as_ptr(),
            [0.0, 1.0, 0.0].as_ptr(),
            ptr::null(),
            0.5,
            buf_h.as_mut_ptr(),
            12,
            buf_k.as_mut_ptr(),
            4,
            buf_m.as_mut_ptr(),
            9,
            &mut buf_r,
        )
    };
    assert_eq!(st_flag, ERR_INVALID);

    let st_half = unsafe {
        narwhal_pure_core_conic_net_v1(
            CONIC_KIND_PARABOLA_VERTEX,
            CONIC_FLAG_HALF,
            [0.0, 0.0, 0.0].as_ptr(),
            [1.0, 0.0, 0.0].as_ptr(),
            [1.0, 2.0, 0.0].as_ptr(),
            ptr::null(),
            0.0,
            buf_h.as_mut_ptr(),
            12,
            buf_k.as_mut_ptr(),
            4,
            buf_m.as_mut_ptr(),
            9,
            &mut buf_r,
        )
    };
    assert_eq!(st_half, OK);
    assert_eq!(buf_r, 0);

    // Null output pointer rejected
    let st_null = unsafe {
        narwhal_pure_core_conic_net_v1(
            CONIC_KIND_PARABOLA_FOCUS,
            0,
            [1.0, 0.0, 0.0].as_ptr(),
            [2.0, 0.0, 0.0].as_ptr(),
            [1.0, 2.0, 0.0].as_ptr(),
            ptr::null(),
            0.0,
            ptr::null_mut(),
            12,
            buf_k.as_mut_ptr(),
            4,
            buf_m.as_mut_ptr(),
            9,
            &mut buf_r,
        )
    };
    assert_eq!(st_null, ERR_INVALID);

    // Parabola three-point and through-direction via FFI
    let st_three = unsafe {
        narwhal_pure_core_conic_net_v1(
            CONIC_KIND_PARABOLA_THREE,
            0,
            [1.0, -2.0, 0.0].as_ptr(),
            [1.0, 2.0, 0.0].as_ptr(),
            [0.0, 0.0, 0.0].as_ptr(),
            ptr::null(),
            0.0,
            buf_h.as_mut_ptr(),
            12,
            buf_k.as_mut_ptr(),
            4,
            buf_m.as_mut_ptr(),
            9,
            &mut buf_r,
        )
    };
    assert_eq!(st_three, OK);
    assert_eq!(buf_r, 0);

    let st_tdir = unsafe {
        narwhal_pure_core_conic_net_v1(
            CONIC_KIND_PARABOLA_THROUGH_DIR,
            0,
            [1.0, -2.0, 0.0].as_ptr(),
            [0.0, 0.0, 0.0].as_ptr(),
            [1.0, 2.0, 0.0].as_ptr(),
            [5.0, 2.0, 0.0].as_ptr(),
            0.0,
            buf_h.as_mut_ptr(),
            12,
            buf_k.as_mut_ptr(),
            4,
            buf_m.as_mut_ptr(),
            9,
            &mut buf_r,
        )
    };
    assert_eq!(st_tdir, OK);
    assert_eq!(buf_r, 0);
}

/// `narwhal_pure_core_conic_net_v1` as the app calls it: the homogeneous control points.
fn exported(
    kind: u32,
    flags: u32,
    p: [[f64; 3]; 3],
    p3: Option<[f64; 3]>,
    scalar: f64,
) -> Result<([f64; 12], [f64; 9]), i32> {
    let (mut h, mut k, mut m, mut rational) = ([9.0; 12], [9.0; 4], [9.0; 9], 9);
    let code = unsafe {
        narwhal_pure_core_conic_net_v1(
            kind,
            flags,
            p[0].as_ptr(),
            p[1].as_ptr(),
            p[2].as_ptr(),
            p3.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
            scalar,
            h.as_mut_ptr(),
            h.len(),
            k.as_mut_ptr(),
            k.len(),
            m.as_mut_ptr(),
            m.len(),
            &mut rational,
        )
    };
    if code != OK {
        assert_eq!((h, k, m, rational), ([9.0; 12], [9.0; 4], [9.0; 9], 9));
        return Err(code);
    }
    assert_eq!(k, [0.0, 0.0, 1.0, 1.0]);
    Ok((h, m))
}

/// y^2 = 8x has vertex (0,0) and focus (2,0). At (8,8) the tangent is 8y = 4(x + 8), which
/// crosses the axis at x = -8 and the vertex tangent x = 0 at y = 4. So the middle control
/// point is (-8,0) from (8,-8) to (8,8), and (0,4) from the vertex to (8,8); weights are 1.
#[test]
fn parabola_control_points_from_vertex_and_focus_worked_out_by_hand() {
    let (vertex, focus, end) = ([0.0; 3], [2.0, 0.0, 0.0], [8.0, 8.0, 0.0]);
    let whole = [8., -8., 0., 1., -8., 0., 0., 1., 8., 8., 0., 1.];
    let half = [0., 0., 0., 1., 0., 4., 0., 1., 8., 8., 0., 1.];
    let opens_to = [5.0, 0.0, 0.0];
    for (kind, picks) in [
        (CONIC_KIND_PARABOLA_VERTEX, [vertex, focus, end]),
        (CONIC_KIND_PARABOLA_FOCUS, [focus, opens_to, end]),
    ] {
        for (flags, want) in [(0, whole), (CONIC_FLAG_HALF, half)] {
            let (got, meta) = exported(kind, flags, picks, None, 0.0).expect("a parabola");
            for i in 0..12 {
                assert!((got[i] - want[i]).abs() < 1e-12, "{kind} {flags}: {got:?}");
            }
            assert!(dist3([meta[0], meta[1], meta[2]], vertex) < 1e-12);
            assert!(dist3([meta[3], meta[4], meta[5]], focus) < 1e-12);
        }
    }
}

/// x^2/9 - y^2/16 = 1 (vertex (3,0), focus (5,0)) through (3.75, +-3): the tangents there meet
/// at x = 9 / 3.75 = 2.4, and the middle weight is 3.75 / 3 = 1.25. Its other branch is the
/// same net turned half round about the centre.
#[test]
fn hyperbola_branches_from_vertex_and_focus_worked_out_by_hand() {
    let (start, apex, end) = ([3.75, -3.0, 0.0], [2.4, 0.0, 0.0], [3.75, 3.0, 0.0]);
    let near = [3.75, -3., 0., 1., 3., 0., 0., 1.25, 3.75, 3., 0., 1.];
    let far = [-3.75, 3., 0., 1., -3., 0., 0., 1.25, -3.75, -3., 0., 1.];
    let moved = [1.0, 2.0, 3.0];
    // The branch about (1,2,3): every point is 2 * centre - p.
    let about_moved = [-1.75, 7., 6., 1., -0.5, 5., 7.5, 1.25, -1.75, 1., 6., 1.];
    let same = |got: [f64; 12], want: [f64; 12]| {
        for i in 0..12 {
            assert!((got[i] - want[i]).abs() < 1e-12, "{got:?}, not {want:?}");
        }
    };
    let picks = [start, end, apex];
    for (centre, want) in [
        (None, near),
        (Some([0.0; 3]), far),
        (Some(moved), about_moved),
    ] {
        let (got, meta) = exported(CONIC_KIND_WEIGHTED, 0, picks, centre, 1.25).unwrap();
        same(got, want);
        // rho = w / (1 + w) = 1.25 / 2.25 = 5 / 9.
        assert!((meta[6] - 5.0 / 9.0).abs() < 1e-15);
    }
    let from_centre = [[0.0; 3], [5.0, 0.0, 0.0], end];
    same(
        exported(CONIC_KIND_HYPERBOLA_CENTER, 0, from_centre, None, 0.0)
            .unwrap()
            .0,
        near,
    );

    for weight in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            exported(CONIC_KIND_WEIGHTED, 0, picks, None, weight),
            Err(ERR_INVALID)
        );
    }
    let bad = Some([f64::NAN, 0.0, 0.0]);
    assert_eq!(
        exported(CONIC_KIND_WEIGHTED, 0, picks, bad, 1.25),
        Err(ERR_INVALID)
    );
    assert_eq!(
        conic_from_weight(start, end, [f64::MAX, 0.0, 0.0], 1.25, None),
        Err(ConicNetError::InvalidInput)
    );
}
