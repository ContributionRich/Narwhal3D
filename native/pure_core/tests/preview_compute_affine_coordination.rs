//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal/malformed cases, and transactional
//! C ABI checks for `preview_compute_affine_coordination`.
use narwhal_pure_core::detmath::DetMath;

use narwhal_pure_core::pointdisplay::apply_ride;
use narwhal_pure_core::preview_compute_affine_coordination::{
    compose_affine16, invert_affine16, is_similarity_affine16, narwhal_pure_core_affine_compose_v1,
    narwhal_pure_core_affine_invert_v1, narwhal_pure_core_affine_is_similarity_v1,
    STATUS_INVALID_INPUT, STATUS_INVALID_POINTER, STATUS_OK, STATUS_SINGULAR,
};

const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

fn assert_mat_close(actual: &[f64; 16], expected: &[f64; 16], tol: f64) {
    for i in 0..16 {
        let diff = (actual[i] - expected[i]).abs();
        assert!(
            diff <= tol,
            "entry {i}: actual={} expected={} diff={diff} > tol={tol}",
            actual[i],
            expected[i]
        );
    }
}

#[test]
fn literal_diagonal_translation_inverse_and_point_roundtrip() {
    // Independent literal control from issue #758:
    // M = [2,0,0,10, 0,3,0,-6, 0,0,4,8, 0,0,0,1]
    // M^-1 = [0.5,0,0,-5, 0,1/3,0,2, 0,0,0.25,-2, 0,0,0,1]
    let m: [f64; 16] = [
        2.0, 0.0, 0.0, 10.0, //
        0.0, 3.0, 0.0, -6.0, //
        0.0, 0.0, 4.0, 8.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let expected_inv: [f64; 16] = [
        0.5,
        0.0,
        0.0,
        -5.0,
        0.0,
        1.0 / 3.0,
        0.0,
        2.0,
        0.0,
        0.0,
        0.25,
        -2.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ];

    let inv = invert_affine16(&m)
        .expect("finite invertible affine matrix must succeed")
        .expect("non-singular matrix must have an inverse");

    // Exact literal translation entries (-5, 2, -2) must hold tightly (catches -t mutant).
    assert_eq!(inv[3], -5.0);
    assert_eq!(inv[7], 2.0);
    assert_eq!(inv[11], -2.0);
    assert_mat_close(&inv, &expected_inv, 1e-15);

    // M maps (1, 2, 3) -> (12, 0, 20); inverse recovers (1, 2, 3) via pointdisplay::apply_ride.
    let mapped = apply_ride(&[1.0, 2.0, 3.0], &[1], &m).expect("apply_ride forward");
    assert_eq!(mapped, vec![12.0, 0.0, 20.0]);

    let recovered = apply_ride(&mapped, &[1], &inv).expect("apply_ride inverse");
    for (a, b) in recovered.iter().zip([1.0, 2.0, 3.0].iter()) {
        assert!((a - b).abs() <= 1e-15, "recovered={recovered:?}");
    }

    // M @ M^-1 == I and M^-1 @ M == I.
    let left = compose_affine16(&m, &inv).expect("compose M @ inv");
    let right = compose_affine16(&inv, &m).expect("compose inv @ M");
    assert_mat_close(&left, &IDENTITY, 1e-15);
    assert_mat_close(&right, &IDENTITY, 1e-15);
}

#[test]
fn similarity_classification_controls() {
    // Uniform scale 2 with translation: similarity.
    let uniform2: [f64; 16] = [
        2.0, 0.0, 0.0, 5.0, //
        0.0, 2.0, 0.0, -3.0, //
        0.0, 0.0, 2.0, 7.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(is_similarity_affine16(&uniform2), Ok(true));

    // diag(2, 3, 4): non-uniform scale, NOT similarity.
    let non_uniform: [f64; 16] = [
        2.0, 0.0, 0.0, 10.0, //
        0.0, 3.0, 0.0, -6.0, //
        0.0, 0.0, 4.0, 8.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(is_similarity_affine16(&non_uniform), Ok(false));

    // Reflection with uniform scale (det = -8 < 0): IS similarity (proper-rigid is separate).
    let reflection_uniform: [f64; 16] = [
        -2.0, 0.0, 0.0, 1.0, //
        0.0, 2.0, 0.0, 2.0, //
        0.0, 0.0, 2.0, 3.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(is_similarity_affine16(&reflection_uniform), Ok(true));

    // Rotation around Z by 37 degrees with uniform scale 2.5 and translation: similarity.
    let theta = 37.0_f64.to_radians();
    let (s, c) = (theta.dsin(), theta.dcos());
    let rot_scaled: [f64; 16] = [
        2.5 * c,
        -2.5 * s,
        0.0,
        4.0,
        2.5 * s,
        2.5 * c,
        0.0,
        -9.0,
        0.0,
        0.0,
        2.5,
        1.5,
        0.0,
        0.0,
        0.0,
        1.0,
    ];
    assert_eq!(is_similarity_affine16(&rot_scaled), Ok(true));

    // Shear: NOT similarity.
    let shear: [f64; 16] = [
        1.0, 1e-6, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(is_similarity_affine16(&shear), Ok(false));

    // Zero linear block (s2 == 0): NOT similarity.
    let zero_linear: [f64; 16] = [
        0.0, 0.0, 0.0, 1.0, //
        0.0, 0.0, 0.0, 2.0, //
        0.0, 0.0, 0.0, 3.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(is_similarity_affine16(&zero_linear), Ok(false));

    // Relative tolerance boundary around 1e-12 * s2.
    let within_tol: [f64; 16] = [
        1.0, 1e-13, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(is_similarity_affine16(&within_tol), Ok(true));

    let outside_tol: [f64; 16] = [
        1.0, 1e-11, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(is_similarity_affine16(&outside_tol), Ok(false));
}

#[test]
fn singular_matrices_return_explicit_no_inverse() {
    let zero_linear: [f64; 16] = [
        0.0, 0.0, 0.0, 5.0, //
        0.0, 0.0, 0.0, 6.0, //
        0.0, 0.0, 0.0, 7.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(invert_affine16(&zero_linear), Ok(None));

    // Rank-2 projection onto XY plane (det == 0).
    let planar_proj: [f64; 16] = [
        1.0, 0.0, 0.0, 2.0, //
        0.0, 1.0, 0.0, 3.0, //
        0.0, 0.0, 0.0, 4.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(invert_affine16(&planar_proj), Ok(None));

    // Sub-threshold determinant: (1e-101)^3 = 1e-303 < 1e-300.
    let tiny_det: [f64; 16] = [
        1e-101, 0.0, 0.0, 0.0, //
        0.0, 1e-101, 0.0, 0.0, //
        0.0, 0.0, 1e-101, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(invert_affine16(&tiny_det), Ok(None));
}

#[test]
fn replay_delta_composition_and_non_commutativity() {
    // Mirrors bridge.subobject_parts_moved: delta = new_x @ invert(old_x).
    let a = 30.0_f64.to_radians();
    let old_x: [f64; 16] = [
        a.dcos(),
        -a.dsin(),
        0.0,
        10.0,
        a.dsin(),
        a.dcos(),
        0.0,
        -4.0,
        0.0,
        0.0,
        1.0,
        2.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ];
    let b = 75.0_f64.to_radians();
    let new_x: [f64; 16] = [
        2.0 * b.dcos(),
        -2.0 * b.dsin(),
        0.0,
        -3.0,
        2.0 * b.dsin(),
        2.0 * b.dcos(),
        0.0,
        12.0,
        0.0,
        0.0,
        2.0,
        5.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ];

    let inv_old = invert_affine16(&old_x).unwrap().unwrap();
    let delta = compose_affine16(&new_x, &inv_old).unwrap();
    assert_eq!(is_similarity_affine16(&delta), Ok(true));

    let recomposed = compose_affine16(&delta, &old_x).unwrap();
    assert_mat_close(&recomposed, &new_x, 1e-12);

    // Non-commutativity: T @ S != S @ T.
    let trans: [f64; 16] = [
        1.0, 0.0, 0.0, 5.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let scale: [f64; 16] = [
        3.0, 0.0, 0.0, 0.0, //
        0.0, 3.0, 0.0, 0.0, //
        0.0, 0.0, 3.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let ts = compose_affine16(&trans, &scale).unwrap();
    let st = compose_affine16(&scale, &trans).unwrap();
    assert_eq!(ts[3], 5.0);
    assert_eq!(st[3], 15.0);
}

#[test]
fn refuses_nonfinite_nonaffine_and_overflow_inputs() {
    // Non-finite inputs (NaN, +Inf, -Inf).
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut m = IDENTITY;
        m[3] = bad;
        assert_eq!(invert_affine16(&m), Err(STATUS_INVALID_INPUT));
        assert_eq!(compose_affine16(&m, &IDENTITY), Err(STATUS_INVALID_INPUT));
        assert_eq!(compose_affine16(&IDENTITY, &m), Err(STATUS_INVALID_INPUT));
        assert_eq!(is_similarity_affine16(&m), Err(STATUS_INVALID_INPUT));
    }

    // Non-affine bottom rows (projective or zero w).
    let bad_bottoms = [
        [1.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
        [0.0, 0.0, 0.0, 2.0],
        [0.0, 0.0, 0.0, 0.0],
    ];
    for row in bad_bottoms {
        let mut m = IDENTITY;
        m[12..16].copy_from_slice(&row);
        assert_eq!(invert_affine16(&m), Err(STATUS_INVALID_INPUT));
        assert_eq!(compose_affine16(&m, &IDENTITY), Err(STATUS_INVALID_INPUT));
        assert_eq!(compose_affine16(&IDENTITY, &m), Err(STATUS_INVALID_INPUT));
        assert_eq!(is_similarity_affine16(&m), Err(STATUS_INVALID_INPUT));
    }

    // Overflow in determinant / composition / Gram product.
    let huge: [f64; 16] = [
        1e200, 0.0, 0.0, 0.0, //
        0.0, 1e200, 0.0, 0.0, //
        0.0, 0.0, 1e200, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(invert_affine16(&huge), Err(STATUS_INVALID_INPUT));
    assert_eq!(compose_affine16(&huge, &huge), Err(STATUS_INVALID_INPUT));
    assert_eq!(is_similarity_affine16(&huge), Err(STATUS_INVALID_INPUT));
}

#[test]
fn c_abi_pointer_validation_aliasing_and_transactional_outputs() {
    let m: [f64; 16] = [
        2.0, 0.0, 0.0, 10.0, //
        0.0, 3.0, 0.0, -6.0, //
        0.0, 0.0, 4.0, 8.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let sentinel = [-999.0_f64; 16];
    let mut out = sentinel;

    // Success path for invert.
    let rc = unsafe { narwhal_pure_core_affine_invert_v1(m.as_ptr(), out.as_mut_ptr()) };
    assert_eq!(rc, STATUS_OK);
    assert_eq!(out[3], -5.0);
    assert_eq!(out[7], 2.0);
    assert_eq!(out[11], -2.0);

    // Singular matrix leaves out buffer untouched.
    let singular: [f64; 16] = [
        0.0, 0.0, 0.0, 1.0, //
        0.0, 0.0, 0.0, 2.0, //
        0.0, 0.0, 0.0, 3.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let mut out_sing = sentinel;
    let rc =
        unsafe { narwhal_pure_core_affine_invert_v1(singular.as_ptr(), out_sing.as_mut_ptr()) };
    assert_eq!(rc, STATUS_SINGULAR);
    assert_eq!(out_sing, sentinel);

    // Null pointers rejected without touching output.
    let mut out_null = sentinel;
    assert_eq!(
        unsafe { narwhal_pure_core_affine_invert_v1(std::ptr::null(), out_null.as_mut_ptr()) },
        STATUS_INVALID_POINTER
    );
    assert_eq!(out_null, sentinel);
    assert_eq!(
        unsafe { narwhal_pure_core_affine_invert_v1(m.as_ptr(), std::ptr::null_mut()) },
        STATUS_INVALID_POINTER
    );

    // Overlapping input/output rejected without modifying buffer.
    let mut aliased = m;
    assert_eq!(
        unsafe { narwhal_pure_core_affine_invert_v1(aliased.as_ptr(), aliased.as_mut_ptr()) },
        STATUS_INVALID_POINTER
    );
    assert_eq!(aliased, m);

    // Misaligned pointer rejected without touching output.
    let raw_bytes = [0_u8; 256];
    let misaligned = unsafe { raw_bytes.as_ptr().add(1) as *const f64 };
    let mut out_mis = sentinel;
    assert_eq!(
        unsafe { narwhal_pure_core_affine_invert_v1(misaligned, out_mis.as_mut_ptr()) },
        STATUS_INVALID_POINTER
    );
    assert_eq!(out_mis, sentinel);

    // Compose: lhs == rhs read-only aliasing is allowed; overlapping out is rejected.
    let mut out_sq = sentinel;
    let rc =
        unsafe { narwhal_pure_core_affine_compose_v1(m.as_ptr(), m.as_ptr(), out_sq.as_mut_ptr()) };
    assert_eq!(rc, STATUS_OK);
    assert_eq!(out_sq[0], 4.0);
    assert_eq!(out_sq[3], 30.0);
    assert_eq!(out_sq[5], 9.0);
    assert_eq!(out_sq[7], -24.0);
    assert_eq!(out_sq[10], 16.0);
    assert_eq!(out_sq[11], 40.0);

    let mut aliased_mul = m;
    assert_eq!(
        unsafe {
            narwhal_pure_core_affine_compose_v1(
                aliased_mul.as_ptr(),
                IDENTITY.as_ptr(),
                aliased_mul.as_mut_ptr(),
            )
        },
        STATUS_INVALID_POINTER
    );
    assert_eq!(aliased_mul, m);

    // Compose: null and non-finite leave output untouched.
    let mut out_bad = sentinel;
    let mut bad = IDENTITY;
    bad[0] = f64::NAN;
    assert_eq!(
        unsafe {
            narwhal_pure_core_affine_compose_v1(
                bad.as_ptr(),
                IDENTITY.as_ptr(),
                out_bad.as_mut_ptr(),
            )
        },
        STATUS_INVALID_INPUT
    );
    assert_eq!(out_bad, sentinel);

    // Similarity: success, invalid input, null, and overlapping pointer leave out untouched.
    let mut flag = 77_u8;
    assert_eq!(
        unsafe { narwhal_pure_core_affine_is_similarity_v1(IDENTITY.as_ptr(), &mut flag) },
        STATUS_OK
    );
    assert_eq!(flag, 1);

    assert_eq!(
        unsafe { narwhal_pure_core_affine_is_similarity_v1(m.as_ptr(), &mut flag) },
        STATUS_OK
    );
    assert_eq!(flag, 0);

    let mut sentinel_flag = 99_u8;
    assert_eq!(
        unsafe { narwhal_pure_core_affine_is_similarity_v1(bad.as_ptr(), &mut sentinel_flag) },
        STATUS_INVALID_INPUT
    );
    assert_eq!(sentinel_flag, 99);

    assert_eq!(
        unsafe { narwhal_pure_core_affine_is_similarity_v1(std::ptr::null(), &mut sentinel_flag) },
        STATUS_INVALID_POINTER
    );
    assert_eq!(sentinel_flag, 99);

    assert_eq!(
        unsafe {
            narwhal_pure_core_affine_is_similarity_v1(IDENTITY.as_ptr(), std::ptr::null_mut())
        },
        STATUS_INVALID_POINTER
    );

    let mut overlap_buf = IDENTITY;
    assert_eq!(
        unsafe {
            narwhal_pure_core_affine_is_similarity_v1(
                overlap_buf.as_ptr(),
                overlap_buf.as_mut_ptr().cast::<u8>(),
            )
        },
        STATUS_INVALID_POINTER
    );
    assert_eq!(overlap_buf, IDENTITY);
}
