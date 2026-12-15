//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, downstream ear-clip orientation checks,
//! refusal/empty-stage cases, and transactional C ABI safety tests for
//! `preview_compute_plane_loop_projection`.

use std::mem::MaybeUninit;

use narwhal_pure_core::earclip::ear_clip;
use narwhal_pure_core::preview_compute_plane_loop_projection::{
    narwhal_pure_core_display_plane_basis_v1, narwhal_pure_core_display_project_to_plane_v1,
    plane_basis, project_to_plane, PlaneLoopError, ERR_INPUT, ERR_NULL, ERR_SIZE, MAX_POINTS,
};

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

#[test]
fn independent_literal_controls_normal_basis_and_projection() {
    // DERIVED control: normal=(0,0,2) -> u=(0,-1,0), v=(1,0,0) by ref-cross-normal.
    let (u, v) = plane_basis([0.0, 0.0, 2.0]).expect("valid normal");
    assert_eq!(u, [0.0, -1.0, 0.0]);
    assert_eq!(v, [1.0, 0.0, 0.0]);

    // DERIVED control: origin=(10,20,30), points [(11,22,30),(9,20,34)] -> [(-2,1),(0,-1)].
    let pts = [[11.0, 22.0, 30.0], [9.0, 20.0, 34.0]];
    let projected = project_to_plane(&pts, [10.0, 20.0, 30.0], u, v).expect("valid projection");
    assert_eq!(projected, vec![[-2.0, 1.0], [0.0, -1.0]]);
}

#[test]
fn zero_and_tiny_normals_retain_ours_compatibility_basis() {
    for normal in [
        [0.0, 0.0, 0.0],
        [-0.0, 0.0, -0.0],
        [1e-16, 0.0, 0.0],
        [0.0, 5e-16, -5e-16],
    ] {
        let (u, v) = plane_basis(normal).expect("zero-normal compatibility basis");
        assert_eq!(u, [1.0, 0.0, 0.0]);
        assert_eq!(v, [0.0, 1.0, 0.0]);
    }
}

#[test]
fn reference_axis_switch_and_orthonormality_across_orientations() {
    // Exact axis-aligned controls covering both |nx| < 0.9 and |nx| >= 0.9.
    let (ux, vx) = plane_basis([1.0, 0.0, 0.0]).expect("+X normal");
    assert_eq!(ux, [0.0, 0.0, -1.0]);
    assert_eq!(vx, [0.0, 1.0, 0.0]);

    let (unx, vnx) = plane_basis([-5.0, 0.0, 0.0]).expect("-X normal");
    assert_eq!(unx, [0.0, 0.0, 1.0]);
    assert_eq!(vnx, [0.0, 1.0, 0.0]);

    let (uy, vy) = plane_basis([0.0, 3.0, 0.0]).expect("+Y normal");
    assert_eq!(uy, [0.0, 0.0, 1.0]);
    assert_eq!(vy, [1.0, 0.0, 0.0]);

    let origin = [10.0, -20.0, 30.0];
    for normal in [
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
        [1.0, 0.0, 0.0],
        [1.0, 2.0, 3.0],
        [-3.0, 4.0, -5.0],
        [0.95, 0.2, 0.2],
        [0.85, 0.4, 0.3],
    ] {
        let (u, v) = plane_basis(normal).expect("orthonormal basis");
        let n_len = norm3(normal);
        let n_hat = [normal[0] / n_len, normal[1] / n_len, normal[2] / n_len];
        assert!((norm3(u) - 1.0).abs() <= 1e-12);
        assert!((norm3(v) - 1.0).abs() <= 1e-12);
        assert!(dot3(u, v).abs() <= 1e-12);
        assert!(dot3(u, n_hat).abs() <= 1e-12);
        assert!(dot3(v, n_hat).abs() <= 1e-12);
        // Right-handed: (u x v) . n_hat == +1
        assert!((dot3(cross3(u, v), n_hat) - 1.0).abs() <= 1e-12);

        // Round-trip projection of origin + 2*u + 3*v + 7*n_hat -> (2, 3)
        let p = [
            origin[0] + 2.0 * u[0] + 3.0 * v[0] + 7.0 * n_hat[0],
            origin[1] + 2.0 * u[1] + 3.0 * v[1] + 7.0 * n_hat[1],
            origin[2] + 2.0 * u[2] + 3.0 * v[2] + 7.0 * n_hat[2],
        ];
        let uv = project_to_plane(&[p], origin, u, v).expect("round-trip projection");
        assert_eq!(uv.len(), 1);
        assert!((uv[0][0] - 2.0).abs() <= 1e-12);
        assert!((uv[0][1] - 3.0).abs() <= 1e-12);
    }
}

#[test]
fn downstream_oriented_earclip_indices_unchanged() {
    // 3-D CCW square in XY plane at z=5: (0,0,5), (1,0,5), (1,1,5), (0,1,5).
    // With normal=(0,0,2), u=(0,-1,0), v=(1,0,0), origin=(0,0,5):
    // projected 2D = [(0,0), (0,1), (-1,1), (-1,0)], which is CCW -> fan [[0,1,2], [0,2,3]].
    let (u, v) = plane_basis([0.0, 0.0, 2.0]).expect("basis");
    let quad3d = [
        [0.0, 0.0, 5.0],
        [1.0, 0.0, 5.0],
        [1.0, 1.0, 5.0],
        [0.0, 1.0, 5.0],
    ];
    let poly2d = project_to_plane(&quad3d, quad3d[0], u, v).expect("project quad");
    assert_eq!(
        poly2d,
        vec![[0.0, 0.0], [0.0, 1.0], [-1.0, 1.0], [-1.0, 0.0]]
    );
    assert_eq!(ear_clip(&poly2d), vec![[0, 1, 2], [0, 2, 3]]);

    // Concave L-shape in an oblique plane normal=(1,2,3) built from known (u, v) coords.
    let (ou, ov) = plane_basis([1.0, 2.0, 3.0]).expect("oblique basis");
    let origin = [4.0, -2.0, 9.0];
    let l_2d = [
        [0.0, 0.0],
        [4.0, 0.0],
        [4.0, 1.0],
        [1.0, 1.0],
        [1.0, 4.0],
        [0.0, 4.0],
    ];
    let l_3d: Vec<[f64; 3]> = l_2d
        .iter()
        .map(|&[a, b]| {
            [
                origin[0] + a * ou[0] + b * ov[0],
                origin[1] + a * ou[1] + b * ov[1],
                origin[2] + a * ou[2] + b * ov[2],
            ]
        })
        .collect();
    let projected = project_to_plane(&l_3d, origin, ou, ov).expect("project L-shape");
    assert_eq!(ear_clip(&projected), ear_clip(&l_2d));
}

#[test]
fn empty_stage_and_nonfinite_refusals() {
    let origin = [1.0, 2.0, 3.0];
    let u = [1.0, 0.0, 0.0];
    let v = [0.0, 1.0, 0.0];

    // Empty stage succeeds cleanly.
    assert_eq!(project_to_plane(&[], origin, u, v), Ok(Vec::new()));

    // Non-finite normals refused.
    for bad in [
        [f64::NAN, 0.0, 1.0],
        [0.0, f64::INFINITY, 0.0],
        [0.0, 0.0, f64::NEG_INFINITY],
    ] {
        assert_eq!(plane_basis(bad), Err(PlaneLoopError::NonFiniteInput));
    }
    // Overflowing normal norm refused.
    assert_eq!(
        plane_basis([1e308, 1e308, 0.0]),
        Err(PlaneLoopError::NonFiniteResult)
    );

    // Non-finite origin / axes / points refused.
    assert_eq!(
        project_to_plane(&[], [f64::NAN, 0.0, 0.0], u, v),
        Err(PlaneLoopError::NonFiniteInput)
    );
    assert_eq!(
        project_to_plane(&[[0.0, 0.0, 0.0]], origin, [f64::INFINITY, 0.0, 0.0], v),
        Err(PlaneLoopError::NonFiniteInput)
    );
    assert_eq!(
        project_to_plane(&[[0.0, f64::NAN, 0.0]], origin, u, v),
        Err(PlaneLoopError::NonFiniteInput)
    );
    // Overflowing projection refused.
    assert_eq!(
        project_to_plane(&[[1e308, 0.0, 0.0]], [-1e308, 0.0, 0.0], u, v),
        Err(PlaneLoopError::NonFiniteResult)
    );
}

#[test]
fn c_abi_basis_literal_control_and_safety_contracts() {
    let normal = [0.0_f64, 0.0, 2.0];
    let mut out = [-999.0_f64; 6];
    let mut count = 99_u64;
    let rc = unsafe {
        narwhal_pure_core_display_plane_basis_v1(normal.as_ptr(), out.as_mut_ptr(), &mut count)
    };
    assert_eq!(rc, 0);
    assert_eq!(count, 6);
    assert_eq!(out, [0.0, -1.0, 0.0, 1.0, 0.0, 0.0]);

    // Non-finite normal leaves out untouched and sets count = 0.
    let bad = [f64::NAN, 0.0, 1.0];
    let mut sentinel = [-777.0_f64; 6];
    count = 99;
    let rc = unsafe {
        narwhal_pure_core_display_plane_basis_v1(bad.as_ptr(), sentinel.as_mut_ptr(), &mut count)
    };
    assert_eq!(rc, ERR_INPUT);
    assert_eq!(count, 0);
    assert_eq!(sentinel, [-777.0_f64; 6]);

    // Null pointers refused.
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_plane_basis_v1(
                std::ptr::null(),
                sentinel.as_mut_ptr(),
                &mut count,
            )
        },
        ERR_NULL
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_plane_basis_v1(
                normal.as_ptr(),
                std::ptr::null_mut(),
                &mut count,
            )
        },
        ERR_NULL
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_plane_basis_v1(
                normal.as_ptr(),
                sentinel.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        },
        ERR_NULL
    );

    // Overlapping normal and out_basis refused without mutating buffer.
    let mut shared = [0.0_f64, 0.0, 2.0, -5.0, -6.0, -7.0];
    let before = shared;
    count = 42;
    let rc = unsafe {
        narwhal_pure_core_display_plane_basis_v1(shared.as_ptr(), shared.as_mut_ptr(), &mut count)
    };
    assert_eq!(rc, ERR_NULL);
    assert_eq!(shared, before);

    // Misaligned pointer refused.
    let raw_bytes = [0_u8; 64];
    let misaligned = unsafe { raw_bytes.as_ptr().add(1) as *const f64 };
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_plane_basis_v1(misaligned, sentinel.as_mut_ptr(), &mut count)
        },
        ERR_NULL
    );
}

#[test]
fn c_abi_project_transactional_capacity_overlap_and_bounds() {
    let origin = [10.0_f64, 20.0, 30.0];
    let u = [0.0_f64, -1.0, 0.0];
    let v = [1.0_f64, 0.0, 0.0];
    let pts = [11.0_f64, 22.0, 30.0, 9.0, 20.0, 34.0];
    let mut out = [-999.0_f64; 4];
    let mut count = 99_u64;

    // Happy path.
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            pts.as_ptr(),
            2,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            out.as_mut_ptr(),
            out.len(),
            &mut count,
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(count, 2);
    assert_eq!(out, [-2.0, 1.0, 0.0, -1.0]);

    // Empty stage with null points/output succeeds with count = 0.
    count = 99;
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            std::ptr::null(),
            0,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut count,
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(count, 0);

    // Undersized output capacity returns ERR_SIZE without writing output.
    let mut sentinel = [-888.0_f64; 4];
    count = 99;
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            pts.as_ptr(),
            2,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            sentinel.as_mut_ptr(),
            3, // needs 4
            &mut count,
        )
    };
    assert_eq!(rc, ERR_SIZE);
    assert_eq!(count, 0);
    assert_eq!(sentinel, [-888.0_f64; 4]);

    // Transactional refusal: second point is NaN -> first point MUST NOT be written.
    let bad_pts = [11.0_f64, 22.0, 30.0, f64::NAN, 20.0, 34.0];
    count = 99;
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            bad_pts.as_ptr(),
            2,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            sentinel.as_mut_ptr(),
            sentinel.len(),
            &mut count,
        )
    };
    assert_eq!(rc, ERR_INPUT);
    assert_eq!(count, 0);
    assert_eq!(sentinel, [-888.0_f64; 4]);

    // Point count above MAX_POINTS returns ERR_INPUT without dereferencing points3d.
    count = 99;
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            pts.as_ptr(),
            MAX_POINTS + 1,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            sentinel.as_mut_ptr(),
            sentinel.len(),
            &mut count,
        )
    };
    assert_eq!(rc, ERR_INPUT);
    assert_eq!(count, 0);
    assert_eq!(sentinel, [-888.0_f64; 4]);

    // Overlapping points3d and output returns ERR_NULL without mutating buffer.
    let mut shared = [11.0_f64, 22.0, 30.0, 9.0, 20.0, 34.0];
    let before = shared;
    count = 99;
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            shared.as_ptr(),
            2,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            shared.as_mut_ptr(),
            4,
            &mut count,
        )
    };
    assert_eq!(rc, ERR_NULL);
    assert_eq!(count, 0);
    assert_eq!(shared, before);

    // Null out_points returns ERR_NULL.
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_project_to_plane_v1(
                pts.as_ptr(),
                2,
                origin.as_ptr(),
                u.as_ptr(),
                v.as_ptr(),
                sentinel.as_mut_ptr(),
                sentinel.len(),
                std::ptr::null_mut(),
            )
        },
        ERR_NULL
    );
}

#[test]
fn c_abi_maybe_uninit_outputs_and_short_or_error_sentinel_controls() {
    // 1. plane_basis: uninitialized MaybeUninit<f64> and MaybeUninit<u64> succeed (OK).
    let normal = [0.0_f64, 0.0, 2.0];
    let mut uninit_basis = [MaybeUninit::<f64>::uninit(); 6];
    let mut uninit_basis_count = MaybeUninit::<u64>::uninit();
    let rc = unsafe {
        narwhal_pure_core_display_plane_basis_v1(
            normal.as_ptr(),
            uninit_basis.as_mut_ptr().cast::<f64>(),
            uninit_basis_count.as_mut_ptr(),
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(unsafe { uninit_basis_count.assume_init() }, 6);
    let got_basis: Vec<f64> = uninit_basis
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(got_basis, vec![0.0, -1.0, 0.0, 1.0, 0.0, 0.0]);

    // plane_basis error control: MaybeUninit count receives 0 and sentinel basis stays untouched.
    let bad_normal = [f64::NAN, 0.0, 1.0];
    let mut sentinel_basis = [-777.0_f64; 6];
    let mut err_basis_count = MaybeUninit::<u64>::uninit();
    let rc = unsafe {
        narwhal_pure_core_display_plane_basis_v1(
            bad_normal.as_ptr(),
            sentinel_basis.as_mut_ptr(),
            err_basis_count.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_INPUT);
    assert_eq!(unsafe { err_basis_count.assume_init() }, 0);
    assert_eq!(sentinel_basis, [-777.0_f64; 6]);

    // 2. project_to_plane: uninitialized MaybeUninit<f64> (with excess capacity) and MaybeUninit<u64> succeed (OK).
    let origin = [10.0_f64, 20.0, 30.0];
    let u = [0.0_f64, -1.0, 0.0];
    let v = [1.0_f64, 0.0, 0.0];
    let pts = [11.0_f64, 22.0, 30.0, 9.0, 20.0, 34.0];
    let mut uninit_coords = [
        MaybeUninit::<f64>::uninit(),
        MaybeUninit::<f64>::uninit(),
        MaybeUninit::<f64>::uninit(),
        MaybeUninit::<f64>::uninit(),
        MaybeUninit::new(-555.0_f64),
        MaybeUninit::new(-555.0_f64),
    ];
    let mut uninit_pts_count = MaybeUninit::<u64>::uninit();
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            pts.as_ptr(),
            2,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            uninit_coords.as_mut_ptr().cast::<f64>(),
            uninit_coords.len(),
            uninit_pts_count.as_mut_ptr(),
        )
    };
    assert_eq!(rc, 0);
    let written_pts = unsafe { uninit_pts_count.assume_init() };
    assert_eq!(written_pts, 2);
    let got_coords: Vec<f64> = uninit_coords[..4]
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(got_coords, vec![-2.0, 1.0, 0.0, -1.0]);
    // Excess slots beyond needed=4 remain untouched.
    assert_eq!(unsafe { uninit_coords[4].assume_init() }, -555.0);
    assert_eq!(unsafe { uninit_coords[5].assume_init() }, -555.0);

    // Empty stage with MaybeUninit out_points and null output succeeds with 0.
    let mut empty_count = MaybeUninit::<u64>::uninit();
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            std::ptr::null(),
            0,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            std::ptr::null_mut(),
            0,
            empty_count.as_mut_ptr(),
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(unsafe { empty_count.assume_init() }, 0);

    // Short buffer (ERR_SIZE) with MaybeUninit out_points and sentinel output leaves sentinel untouched.
    let mut sentinel_coords = [-888.0_f64; 4];
    let mut short_count = MaybeUninit::<u64>::uninit();
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            pts.as_ptr(),
            2,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            sentinel_coords.as_mut_ptr(),
            3,
            short_count.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_SIZE);
    assert_eq!(unsafe { short_count.assume_init() }, 0);
    assert_eq!(sentinel_coords, [-888.0_f64; 4]);

    // Null/zero-capacity query control (ERR_SIZE) with MaybeUninit out_points sets 0.
    let mut query_count = MaybeUninit::<u64>::uninit();
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            pts.as_ptr(),
            2,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            std::ptr::null_mut(),
            0,
            query_count.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_SIZE);
    assert_eq!(unsafe { query_count.assume_init() }, 0);

    // Non-finite input error control (ERR_INPUT) with MaybeUninit out_points leaves sentinel untouched.
    let bad_pts = [11.0_f64, 22.0, 30.0, f64::INFINITY, 20.0, 34.0];
    let mut err_pts_count = MaybeUninit::<u64>::uninit();
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            bad_pts.as_ptr(),
            2,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            sentinel_coords.as_mut_ptr(),
            sentinel_coords.len(),
            err_pts_count.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_INPUT);
    assert_eq!(unsafe { err_pts_count.assume_init() }, 0);
    assert_eq!(sentinel_coords, [-888.0_f64; 4]);

    // MAX_POINTS + 1 error control (ERR_INPUT) with MaybeUninit out_points leaves sentinel untouched.
    let mut max_pts_count = MaybeUninit::<u64>::uninit();
    let rc = unsafe {
        narwhal_pure_core_display_project_to_plane_v1(
            pts.as_ptr(),
            MAX_POINTS + 1,
            origin.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            sentinel_coords.as_mut_ptr(),
            sentinel_coords.len(),
            max_pts_count.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_INPUT);
    assert_eq!(unsafe { max_pts_count.assume_init() }, 0);
    assert_eq!(sentinel_coords, [-888.0_f64; 4]);
}
