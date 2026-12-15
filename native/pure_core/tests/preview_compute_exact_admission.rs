//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal, boundary, and C ABI transactional tests
//! for exact admission rational NURBS face/edge payload arithmetic.

use std::mem::MaybeUninit;
use std::ptr;

use narwhal_pure_core::preview_compute_exact_admission::{
    narwhal_pure_core_exact_admission_curve_v1, narwhal_pure_core_exact_admission_face_v1,
    prepare_curve_payload, prepare_face_payload, AdmissionError, CurveAdmissionInput,
    CurveAdmissionMetadata, CurveAdmissionOutput, FaceAdmissionInput, FaceAdmissionMetadata,
    FaceAdmissionOutput, MAX_DEGREE, MAX_SURFACE_CVS, STATUS_CAPACITY, STATUS_INCONSISTENT_GRID,
    STATUS_INVALID_DEGREE, STATUS_INVALID_FLAG, STATUS_INVALID_KNOTS, STATUS_INVALID_POINTER,
    STATUS_INVALID_TRIM, STATUS_INVALID_WEIGHT, STATUS_NONFINITE_INPUT, STATUS_NONFINITE_OUTPUT,
    STATUS_OK,
};

#[test]
fn literal_control_rational_quarter_circle_curve() {
    let q = 0.5_f64.sqrt();
    let controls = [
        1.0, 0.0, 0.0, 1.0, // (1, 0, 0) w=1
        q, q, 0.0, q, // (1, 1, 0) w=sqrt(0.5)
        0.0, 1.0, 0.0, 1.0, // (0, 1, 0) w=1
    ];
    let knots = [0.0, 0.0, 1.0, 1.0]; // SDK-shortened (full: [0,0,0,1,1,1])

    let payload = prepare_curve_payload(2, true, false, &controls, &knots).unwrap();
    assert_eq!(payload.degree, 2);
    assert!(payload.rational);
    assert!(!payload.periodic);
    assert_eq!(payload.knots, knots);
    assert_eq!(payload.weights, vec![1.0, q, 1.0]);

    // Exact endpoints.
    assert_eq!(&payload.poles[0..3], &[1.0, 0.0, 0.0]);
    assert_eq!(&payload.poles[6..9], &[0.0, 1.0, 0.0]);
    // Dehomogenized middle pole (q/q, q/q, 0/q) == (1, 1, 0) within 1e-12.
    assert!((payload.poles[3] - 1.0).abs() <= 1e-12);
    assert!((payload.poles[4] - 1.0).abs() <= 1e-12);
    assert!((payload.poles[5] - 0.0).abs() <= 1e-12);

    // Full unshortened knots [0,0,0,1,1,1] must be rejected (SDK-shortened required).
    let full_knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    assert_eq!(
        prepare_curve_payload(2, true, false, &controls, &full_knots),
        Err(AdmissionError::InvalidKnots)
    );
}

#[test]
fn literal_control_degree11_surface_2x2_and_trims() {
    // Row-major U/V: [[(0,0,0,1),(0,4,0,2)], [(3,0,0,3),(4,4,4,4)]]
    let controls = [
        0.0, 0.0, 0.0, 1.0, // (u=0, v=0) -> (0,0,0), w=1
        0.0, 4.0, 0.0, 2.0, // (u=0, v=1) -> (0,2,0), w=2
        3.0, 0.0, 0.0, 3.0, // (u=1, v=0) -> (1,0,0), w=3
        4.0, 4.0, 4.0, 4.0, // (u=1, v=1) -> (1,1,1), w=4
    ];
    let knots_u = [0.0, 1.0];
    let knots_v = [0.0, 1.0];
    let loop_outer = [1u8];
    let loop_trim_counts = [2usize];
    let trim_edge_indices = [2i64, 0i64];
    let trim_reversed = [1u8, 0u8];

    let payload = prepare_face_payload(
        1,
        1,
        2,
        2,
        true,
        true,
        3,
        &controls,
        &knots_u,
        &knots_v,
        &loop_outer,
        &loop_trim_counts,
        &trim_edge_indices,
        &trim_reversed,
    )
    .unwrap();

    assert_eq!(payload.degree_u, 1);
    assert_eq!(payload.degree_v, 1);
    assert_eq!(payload.count_u, 2);
    assert_eq!(payload.count_v, 2);
    assert!(payload.rational);
    assert!(payload.face_reversed);
    assert_eq!(
        payload.poles,
        vec![
            0.0, 0.0, 0.0, // (0,0)
            0.0, 2.0, 0.0, // (0,1)
            1.0, 0.0, 0.0, // (1,0)
            1.0, 1.0, 1.0, // (1,1)
        ]
    );
    assert_eq!(payload.weights, vec![1.0, 2.0, 3.0, 4.0]);
    assert_eq!(payload.knots_u, vec![0.0, 1.0]);
    assert_eq!(payload.knots_v, vec![0.0, 1.0]);
    assert_eq!(payload.loop_offsets, vec![0, 2]);
    assert_eq!(payload.loop_outer, vec![1]);
    assert_eq!(payload.trim_edge_indices, vec![2, 0]);
    assert_eq!(payload.trim_reversed, vec![1, 0]);
}

#[test]
fn nonrational_periodic_singular_trims_and_empty_loops() {
    // Non-rational periodic curve preserves coordinates and sets all weights to 1.0.
    let curve_controls = [
        1.0, 2.0, 3.0, 9.0, // raw W ignored when rational=false
        4.0, 5.0, 6.0, 0.0, // raw W=0 allowed when rational=false
    ];
    let curve = prepare_curve_payload(1, false, true, &curve_controls, &[0.0, 1.0]).unwrap();
    assert!(!curve.rational);
    assert!(curve.periodic);
    assert_eq!(curve.poles, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    assert_eq!(curve.weights, vec![1.0, 1.0]);

    // Multi-loop surface with singular pole trim (-1) and inner hole loop.
    let surf_controls = [
        0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0,
    ];
    let multi = prepare_face_payload(
        1,
        1,
        2,
        2,
        false,
        false,
        4,
        &surf_controls,
        &[0.0, 1.0],
        &[0.0, 1.0],
        &[1, 0],
        &[3, 2],
        &[0, -1, 2, 3, 1],
        &[0, 0, 1, 1, 0],
    )
    .unwrap();
    assert_eq!(multi.loop_offsets, vec![0, 3, 5]);
    assert_eq!(multi.loop_outer, vec![1, 0]);
    assert_eq!(multi.trim_edge_indices, vec![0, -1, 2, 3, 1]);
    assert_eq!(multi.trim_reversed, vec![0, 0, 1, 1, 0]);

    // Empty loops/trims (untrimmed face stage).
    let empty_loops = prepare_face_payload(
        1,
        1,
        2,
        2,
        false,
        false,
        0,
        &surf_controls,
        &[0.0, 1.0],
        &[0.0, 1.0],
        &[],
        &[],
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(empty_loops.loop_offsets, vec![0]);
    assert!(empty_loops.loop_outer.is_empty());
    assert!(empty_loops.trim_edge_indices.is_empty());
}

#[test]
fn rejects_zero_negative_nonfinite_weights_and_overflow() {
    for bad_w in [0.0, -0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let controls = [1.0, 0.0, 0.0, 1.0, 2.0, 2.0, 0.0, bad_w];
        assert_eq!(
            prepare_curve_payload(1, true, false, &controls, &[0.0, 1.0]),
            Err(AdmissionError::InvalidWeight),
            "expected InvalidWeight for w={bad_w}"
        );
    }

    // Overflow during dehomogenization (huge numerator / tiny positive weight).
    let overflow_controls = [1.0, 0.0, 0.0, 1.0, 1e308, 0.0, 0.0, 1e-308];
    assert_eq!(
        prepare_curve_payload(1, true, false, &overflow_controls, &[0.0, 1.0]),
        Err(AdmissionError::NonFiniteOutput)
    );

    // Nonfinite coordinate.
    let nan_controls = [1.0, f64::NAN, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0];
    assert_eq!(
        prepare_curve_payload(1, true, false, &nan_controls, &[0.0, 1.0]),
        Err(AdmissionError::NonFiniteInput)
    );
}

#[test]
fn rejects_inconsistent_grids_degrees_knots_flags_and_trims() {
    let valid_surf = [
        0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0,
    ];

    // Degree out of range.
    assert_eq!(
        prepare_curve_payload(0, false, false, &valid_surf[..8], &[0.0]),
        Err(AdmissionError::InvalidDegree)
    );
    assert_eq!(
        prepare_curve_payload(MAX_DEGREE + 1, false, false, &valid_surf[..8], &[0.0]),
        Err(AdmissionError::InvalidDegree)
    );

    // Inconsistent grid (wrong control count for 2x2).
    assert_eq!(
        prepare_face_payload(
            1,
            1,
            2,
            2,
            true,
            false,
            1,
            &valid_surf[..12],
            &[0.0, 1.0],
            &[0.0, 1.0],
            &[],
            &[],
            &[],
            &[]
        ),
        Err(AdmissionError::InconsistentGrid)
    );

    // Decreasing knots.
    assert_eq!(
        prepare_face_payload(
            1,
            1,
            2,
            2,
            true,
            false,
            1,
            &valid_surf,
            &[1.0, 0.0],
            &[0.0, 1.0],
            &[],
            &[],
            &[],
            &[]
        ),
        Err(AdmissionError::InvalidKnots)
    );

    // Nonfinite knot.
    assert_eq!(
        prepare_face_payload(
            1,
            1,
            2,
            2,
            true,
            false,
            1,
            &valid_surf,
            &[0.0, f64::INFINITY],
            &[0.0, 1.0],
            &[],
            &[],
            &[],
            &[]
        ),
        Err(AdmissionError::NonFiniteInput)
    );

    // Invalid flags.
    assert_eq!(
        prepare_face_payload(
            1,
            1,
            2,
            2,
            false,
            false,
            2,
            &valid_surf,
            &[0.0, 1.0],
            &[0.0, 1.0],
            &[2],
            &[1],
            &[0],
            &[0]
        ),
        Err(AdmissionError::InvalidFlag)
    );
    assert_eq!(
        prepare_face_payload(
            1,
            1,
            2,
            2,
            false,
            false,
            2,
            &valid_surf,
            &[0.0, 1.0],
            &[0.0, 1.0],
            &[1],
            &[1],
            &[0],
            &[2]
        ),
        Err(AdmissionError::InvalidFlag)
    );

    // Out-of-range trim edge index (negative < -1 and >= edge_count).
    for bad_ei in [-2i64, 2i64, 99i64, i64::MAX] {
        assert_eq!(
            prepare_face_payload(
                1,
                1,
                2,
                2,
                false,
                false,
                2,
                &valid_surf,
                &[0.0, 1.0],
                &[0.0, 1.0],
                &[1],
                &[1],
                &[bad_ei],
                &[0]
            ),
            Err(AdmissionError::InvalidTrimReference),
            "expected InvalidTrimReference for edge_index={bad_ei}"
        );
    }

    // Sum of loop_trim_counts does not match trim_edge_indices.len().
    assert_eq!(
        prepare_face_payload(
            1,
            1,
            2,
            2,
            false,
            false,
            2,
            &valid_surf,
            &[0.0, 1.0],
            &[0.0, 1.0],
            &[1],
            &[2],
            &[0],
            &[0]
        ),
        Err(AdmissionError::InvalidTrimReference)
    );

    // Resource limit exceeded on grid product.
    assert_eq!(
        prepare_face_payload(
            1,
            1,
            MAX_SURFACE_CVS,
            2,
            false,
            false,
            0,
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[]
        ),
        Err(AdmissionError::ResourceLimitExceeded)
    );
}

#[test]
fn c_abi_curve_two_pass_transactional_and_pointer_safety() {
    let q = 0.5_f64.sqrt();
    let controls = [1.0, 0.0, 0.0, 1.0, q, q, 0.0, q, 0.0, 1.0, 0.0, 1.0];
    let knots = [0.0, 0.0, 1.0, 1.0];

    let inp = CurveAdmissionInput {
        degree: 2,
        rational: 1,
        periodic: 0,
        _reserved: [0; 2],
        controls: controls.as_ptr(),
        controls_len: controls.len(),
        knots: knots.as_ptr(),
        knots_len: knots.len(),
    };

    // Pass 1: zero-capacity query returns STATUS_CAPACITY and publishes metadata.
    let empty_out = CurveAdmissionOutput {
        poles: ptr::null_mut(),
        poles_cap: 0,
        weights: ptr::null_mut(),
        weights_cap: 0,
        knots: ptr::null_mut(),
        knots_cap: 0,
    };
    let mut meta = CurveAdmissionMetadata::default();
    let status = unsafe { narwhal_pure_core_exact_admission_curve_v1(&inp, &empty_out, &mut meta) };
    assert_eq!(status, STATUS_CAPACITY);
    assert_eq!(meta.pole_doubles, 9);
    assert_eq!(meta.weight_count, 3);
    assert_eq!(meta.knot_count, 4);
    assert_eq!(meta.degree, 2);
    assert_eq!(meta.rational, 1);
    assert_eq!(meta.periodic, 0);

    // Undersized output buffer: zero writes to sentinel buffers.
    let mut short_poles = [99.0_f64; 8];
    let mut weights = [88.0_f64; 3];
    let mut out_knots = [77.0_f64; 4];
    let short_out = CurveAdmissionOutput {
        poles: short_poles.as_mut_ptr(),
        poles_cap: short_poles.len(),
        weights: weights.as_mut_ptr(),
        weights_cap: weights.len(),
        knots: out_knots.as_mut_ptr(),
        knots_cap: out_knots.len(),
    };
    let status = unsafe { narwhal_pure_core_exact_admission_curve_v1(&inp, &short_out, &mut meta) };
    assert_eq!(status, STATUS_CAPACITY);
    assert_eq!(short_poles, [99.0; 8]);
    assert_eq!(weights, [88.0; 3]);
    assert_eq!(out_knots, [77.0; 4]);

    // Pass 2: exact capacities succeed and produce exact quarter-circle poles.
    let mut poles = [0.0_f64; 9];
    let full_out = CurveAdmissionOutput {
        poles: poles.as_mut_ptr(),
        poles_cap: poles.len(),
        weights: weights.as_mut_ptr(),
        weights_cap: weights.len(),
        knots: out_knots.as_mut_ptr(),
        knots_cap: out_knots.len(),
    };
    let status = unsafe { narwhal_pure_core_exact_admission_curve_v1(&inp, &full_out, &mut meta) };
    assert_eq!(status, STATUS_OK);
    assert_eq!(&poles[0..3], &[1.0, 0.0, 0.0]);
    assert!((poles[3] - 1.0).abs() <= 1e-12);
    assert!((poles[4] - 1.0).abs() <= 1e-12);
    assert!((poles[5] - 0.0).abs() <= 1e-12);
    assert_eq!(&poles[6..9], &[0.0, 1.0, 0.0]);
    assert_eq!(weights, [1.0, q, 1.0]);
    assert_eq!(out_knots, knots);

    // Transactional guarantee on error: neither outputs nor metadata are mutated.
    let bad_controls = [1.0, 0.0, 0.0, 1.0, q, q, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0];
    let bad_inp = CurveAdmissionInput {
        controls: bad_controls.as_ptr(),
        ..inp
    };
    poles.fill(-5.0);
    weights.fill(-6.0);
    out_knots.fill(-7.0);
    let sentinel_meta = CurveAdmissionMetadata {
        pole_doubles: 777,
        weight_count: 555,
        knot_count: 333,
        degree: 9,
        periodic: 1,
        rational: 0,
        _reserved: [0; 2],
    };
    let mut meta_copy = sentinel_meta;
    let status =
        unsafe { narwhal_pure_core_exact_admission_curve_v1(&bad_inp, &full_out, &mut meta_copy) };
    assert_eq!(status, STATUS_INVALID_WEIGHT);
    assert_eq!(meta_copy, sentinel_meta);
    assert_eq!(poles, [-5.0; 9]);
    assert_eq!(weights, [-6.0; 3]);
    assert_eq!(out_knots, [-7.0; 4]);

    // Null pointer & aliasing checks.
    assert_eq!(
        unsafe { narwhal_pure_core_exact_admission_curve_v1(ptr::null(), &full_out, &mut meta) },
        STATUS_INVALID_POINTER
    );
    assert_eq!(
        unsafe { narwhal_pure_core_exact_admission_curve_v1(&inp, ptr::null(), &mut meta) },
        STATUS_INVALID_POINTER
    );
    assert_eq!(
        unsafe { narwhal_pure_core_exact_admission_curve_v1(&inp, &full_out, ptr::null_mut()) },
        STATUS_INVALID_POINTER
    );

    // Output aliasing input controls.
    let mut aliased_controls = controls;
    let aliased_inp = CurveAdmissionInput {
        controls: aliased_controls.as_ptr(),
        ..inp
    };
    let aliased_out = CurveAdmissionOutput {
        poles: aliased_controls.as_mut_ptr(),
        poles_cap: 9,
        weights: weights.as_mut_ptr(),
        weights_cap: weights.len(),
        knots: out_knots.as_mut_ptr(),
        knots_cap: out_knots.len(),
    };
    assert_eq!(
        unsafe {
            narwhal_pure_core_exact_admission_curve_v1(&aliased_inp, &aliased_out, &mut meta)
        },
        STATUS_INVALID_POINTER
    );

    // Output aliasing output (poles and weights share the same buffer).
    let mut shared = [0.0_f64; 12];
    let self_aliased_out = CurveAdmissionOutput {
        poles: shared.as_mut_ptr(),
        poles_cap: 9,
        weights: shared.as_mut_ptr(),
        weights_cap: 3,
        knots: out_knots.as_mut_ptr(),
        knots_cap: out_knots.len(),
    };
    assert_eq!(
        unsafe { narwhal_pure_core_exact_admission_curve_v1(&inp, &self_aliased_out, &mut meta) },
        STATUS_INVALID_POINTER
    );

    // Invalid flag via C ABI.
    let bad_flag_inp = CurveAdmissionInput { periodic: 2, ..inp };
    assert_eq!(
        unsafe { narwhal_pure_core_exact_admission_curve_v1(&bad_flag_inp, &full_out, &mut meta) },
        STATUS_INVALID_FLAG
    );
}

#[test]
fn c_abi_face_two_pass_transactional_and_aliasing() {
    let controls = [
        0.0, 0.0, 0.0, 1.0, 0.0, 4.0, 0.0, 2.0, 3.0, 0.0, 0.0, 3.0, 4.0, 4.0, 4.0, 4.0,
    ];
    let knots_u = [0.0, 1.0];
    let knots_v = [0.0, 1.0];
    let loop_outer = [1u8];
    let loop_trim_counts = [2usize];
    let trim_edge_indices = [2i64, 0i64];
    let trim_reversed = [1u8, 0u8];

    let inp = FaceAdmissionInput {
        degree_u: 1,
        degree_v: 1,
        rational: 1,
        face_reversed: 1,
        _reserved: [0; 2],
        count_u: 2,
        count_v: 2,
        edge_count: 3,
        controls: controls.as_ptr(),
        controls_len: controls.len(),
        knots_u: knots_u.as_ptr(),
        knots_u_len: knots_u.len(),
        knots_v: knots_v.as_ptr(),
        knots_v_len: knots_v.len(),
        loop_outer: loop_outer.as_ptr(),
        loop_trim_counts: loop_trim_counts.as_ptr(),
        loop_count: loop_outer.len(),
        trim_edge_indices: trim_edge_indices.as_ptr(),
        trim_reversed: trim_reversed.as_ptr(),
        trim_count: trim_edge_indices.len(),
    };

    // Pass 1 size query.
    let empty_out = FaceAdmissionOutput {
        poles: ptr::null_mut(),
        poles_cap: 0,
        weights: ptr::null_mut(),
        weights_cap: 0,
        knots_u: ptr::null_mut(),
        knots_u_cap: 0,
        knots_v: ptr::null_mut(),
        knots_v_cap: 0,
        loop_offsets: ptr::null_mut(),
        loop_offsets_cap: 0,
        loop_outer: ptr::null_mut(),
        loop_outer_cap: 0,
        trim_edge_indices: ptr::null_mut(),
        trim_edge_indices_cap: 0,
        trim_reversed: ptr::null_mut(),
        trim_reversed_cap: 0,
    };
    let mut meta = FaceAdmissionMetadata::default();
    assert_eq!(
        unsafe { narwhal_pure_core_exact_admission_face_v1(&inp, &empty_out, &mut meta) },
        STATUS_CAPACITY
    );
    assert_eq!(meta.pole_doubles, 12);
    assert_eq!(meta.weight_count, 4);
    assert_eq!(meta.knots_u_count, 2);
    assert_eq!(meta.knots_v_count, 2);
    assert_eq!(meta.count_u, 2);
    assert_eq!(meta.count_v, 2);
    assert_eq!(meta.loop_count, 1);
    assert_eq!(meta.trim_count, 2);
    assert_eq!(meta.face_reversed, 1);

    // Pass 2 write.
    let mut out_poles = [0.0_f64; 12];
    let mut out_weights = [0.0_f64; 4];
    let mut out_ku = [0.0_f64; 2];
    let mut out_kv = [0.0_f64; 2];
    let mut out_offsets = [0usize; 2];
    let mut out_outer = [0u8; 1];
    let mut out_tr_idx = [0i64; 2];
    let mut out_tr_rev = [0u8; 2];

    let full_out = FaceAdmissionOutput {
        poles: out_poles.as_mut_ptr(),
        poles_cap: out_poles.len(),
        weights: out_weights.as_mut_ptr(),
        weights_cap: out_weights.len(),
        knots_u: out_ku.as_mut_ptr(),
        knots_u_cap: out_ku.len(),
        knots_v: out_kv.as_mut_ptr(),
        knots_v_cap: out_kv.len(),
        loop_offsets: out_offsets.as_mut_ptr(),
        loop_offsets_cap: out_offsets.len(),
        loop_outer: out_outer.as_mut_ptr(),
        loop_outer_cap: out_outer.len(),
        trim_edge_indices: out_tr_idx.as_mut_ptr(),
        trim_edge_indices_cap: out_tr_idx.len(),
        trim_reversed: out_tr_rev.as_mut_ptr(),
        trim_reversed_cap: out_tr_rev.len(),
    };
    assert_eq!(
        unsafe { narwhal_pure_core_exact_admission_face_v1(&inp, &full_out, &mut meta) },
        STATUS_OK
    );
    assert_eq!(
        out_poles,
        [0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0]
    );
    assert_eq!(out_weights, [1.0, 2.0, 3.0, 4.0]);
    assert_eq!(out_ku, [0.0, 1.0]);
    assert_eq!(out_kv, [0.0, 1.0]);
    assert_eq!(out_offsets, [0, 2]);
    assert_eq!(out_outer, [1]);
    assert_eq!(out_tr_idx, [2, 0]);
    assert_eq!(out_tr_rev, [1, 0]);

    // Transactional refusal on out-of-range trim leaves outputs & metadata untouched.
    let bad_trims = [3i64, 0i64]; // edge_count == 3 -> index 3 is out of range
    let bad_inp = FaceAdmissionInput {
        trim_edge_indices: bad_trims.as_ptr(),
        ..inp
    };
    out_poles.fill(-1.0);
    let sentinel_meta = FaceAdmissionMetadata {
        pole_doubles: 42,
        ..FaceAdmissionMetadata::default()
    };
    let mut meta_copy = sentinel_meta;
    assert_eq!(
        unsafe { narwhal_pure_core_exact_admission_face_v1(&bad_inp, &full_out, &mut meta_copy) },
        STATUS_INVALID_TRIM
    );
    assert_eq!(out_poles, [-1.0; 12]);
    assert_eq!(meta_copy, sentinel_meta);

    // Status code coverage check on C ABI.
    assert_eq!(
        AdmissionError::InvalidDegree.status_code(),
        STATUS_INVALID_DEGREE
    );
    assert_eq!(
        AdmissionError::InconsistentGrid.status_code(),
        STATUS_INCONSISTENT_GRID
    );
    assert_eq!(
        AdmissionError::InvalidKnots.status_code(),
        STATUS_INVALID_KNOTS
    );
    assert_eq!(
        AdmissionError::NonFiniteInput.status_code(),
        STATUS_NONFINITE_INPUT
    );
    assert_eq!(
        AdmissionError::NonFiniteOutput.status_code(),
        STATUS_NONFINITE_OUTPUT
    );
}

#[test]
fn c_abi_curve_uninitialized_maybeuninit_outputs() {
    let q = 0.5_f64.sqrt();
    let controls = [1.0, 0.0, 0.0, 1.0, q, q, 0.0, q, 0.0, 1.0, 0.0, 1.0];
    let knots = [0.0, 0.0, 1.0, 1.0];

    let inp = CurveAdmissionInput {
        degree: 2,
        rational: 1,
        periodic: 0,
        _reserved: [0; 2],
        controls: controls.as_ptr(),
        controls_len: controls.len(),
        knots: knots.as_ptr(),
        knots_len: knots.len(),
    };

    // Short uninitialized output buffers + uninitialized metadata -> STATUS_CAPACITY.
    let mut short_poles = [MaybeUninit::<f64>::uninit(); 8];
    let mut uninit_weights = [MaybeUninit::<f64>::uninit(); 3];
    let mut uninit_knots = [MaybeUninit::<f64>::uninit(); 4];
    let mut meta_short = MaybeUninit::<CurveAdmissionMetadata>::uninit();
    let short_out = CurveAdmissionOutput {
        poles: short_poles.as_mut_ptr().cast::<f64>(),
        poles_cap: short_poles.len(),
        weights: uninit_weights.as_mut_ptr().cast::<f64>(),
        weights_cap: uninit_weights.len(),
        knots: uninit_knots.as_mut_ptr().cast::<f64>(),
        knots_cap: uninit_knots.len(),
    };
    let status = unsafe {
        narwhal_pure_core_exact_admission_curve_v1(&inp, &short_out, meta_short.as_mut_ptr())
    };
    assert_eq!(status, STATUS_CAPACITY);
    let meta_short = unsafe { meta_short.assume_init() };
    assert_eq!(meta_short.pole_doubles, 9);
    assert_eq!(meta_short.weight_count, 3);
    assert_eq!(meta_short.knot_count, 4);
    assert_eq!(meta_short.degree, 2);
    assert_eq!(meta_short.rational, 1);
    assert_eq!(meta_short.periodic, 0);

    // Full uninitialized output buffers + uninitialized metadata -> STATUS_OK.
    let mut uninit_poles = [MaybeUninit::<f64>::uninit(); 9];
    let mut meta_ok = MaybeUninit::<CurveAdmissionMetadata>::uninit();
    let full_out = CurveAdmissionOutput {
        poles: uninit_poles.as_mut_ptr().cast::<f64>(),
        poles_cap: uninit_poles.len(),
        weights: uninit_weights.as_mut_ptr().cast::<f64>(),
        weights_cap: uninit_weights.len(),
        knots: uninit_knots.as_mut_ptr().cast::<f64>(),
        knots_cap: uninit_knots.len(),
    };
    let status = unsafe {
        narwhal_pure_core_exact_admission_curve_v1(&inp, &full_out, meta_ok.as_mut_ptr())
    };
    assert_eq!(status, STATUS_OK);
    let meta_ok = unsafe { meta_ok.assume_init() };
    assert_eq!(meta_ok, meta_short);

    let poles: [f64; 9] = uninit_poles.map(|v| unsafe { v.assume_init() });
    let weights_out: [f64; 3] = uninit_weights.map(|v| unsafe { v.assume_init() });
    let knots_out: [f64; 4] = uninit_knots.map(|v| unsafe { v.assume_init() });
    assert_eq!(&poles[0..3], &[1.0, 0.0, 0.0]);
    assert!((poles[3] - 1.0).abs() <= 1e-12);
    assert!((poles[4] - 1.0).abs() <= 1e-12);
    assert!((poles[5] - 0.0).abs() <= 1e-12);
    assert_eq!(&poles[6..9], &[0.0, 1.0, 0.0]);
    assert_eq!(weights_out, [1.0, q, 1.0]);
    assert_eq!(knots_out, knots);
}

#[test]
fn c_abi_face_uninitialized_maybeuninit_outputs() {
    let controls = [
        0.0, 0.0, 0.0, 1.0, 0.0, 4.0, 0.0, 2.0, 3.0, 0.0, 0.0, 3.0, 4.0, 4.0, 4.0, 4.0,
    ];
    let knots_u = [0.0, 1.0];
    let knots_v = [0.0, 1.0];
    let loop_outer = [1u8];
    let loop_trim_counts = [2usize];
    let trim_edge_indices = [2i64, 0i64];
    let trim_reversed = [1u8, 0u8];

    let inp = FaceAdmissionInput {
        degree_u: 1,
        degree_v: 1,
        rational: 1,
        face_reversed: 1,
        _reserved: [0; 2],
        count_u: 2,
        count_v: 2,
        edge_count: 3,
        controls: controls.as_ptr(),
        controls_len: controls.len(),
        knots_u: knots_u.as_ptr(),
        knots_u_len: knots_u.len(),
        knots_v: knots_v.as_ptr(),
        knots_v_len: knots_v.len(),
        loop_outer: loop_outer.as_ptr(),
        loop_trim_counts: loop_trim_counts.as_ptr(),
        loop_count: loop_outer.len(),
        trim_edge_indices: trim_edge_indices.as_ptr(),
        trim_reversed: trim_reversed.as_ptr(),
        trim_count: trim_edge_indices.len(),
    };

    // Short uninitialized output buffers + uninitialized metadata -> STATUS_CAPACITY.
    let mut short_poles = [MaybeUninit::<f64>::uninit(); 11];
    let mut out_weights = [MaybeUninit::<f64>::uninit(); 4];
    let mut out_ku = [MaybeUninit::<f64>::uninit(); 2];
    let mut out_kv = [MaybeUninit::<f64>::uninit(); 2];
    let mut out_offsets = [MaybeUninit::<usize>::uninit(); 2];
    let mut out_outer = [MaybeUninit::<u8>::uninit(); 1];
    let mut out_tr_idx = [MaybeUninit::<i64>::uninit(); 2];
    let mut out_tr_rev = [MaybeUninit::<u8>::uninit(); 2];
    let mut meta_short = MaybeUninit::<FaceAdmissionMetadata>::uninit();

    let short_out = FaceAdmissionOutput {
        poles: short_poles.as_mut_ptr().cast::<f64>(),
        poles_cap: short_poles.len(),
        weights: out_weights.as_mut_ptr().cast::<f64>(),
        weights_cap: out_weights.len(),
        knots_u: out_ku.as_mut_ptr().cast::<f64>(),
        knots_u_cap: out_ku.len(),
        knots_v: out_kv.as_mut_ptr().cast::<f64>(),
        knots_v_cap: out_kv.len(),
        loop_offsets: out_offsets.as_mut_ptr().cast::<usize>(),
        loop_offsets_cap: out_offsets.len(),
        loop_outer: out_outer.as_mut_ptr().cast::<u8>(),
        loop_outer_cap: out_outer.len(),
        trim_edge_indices: out_tr_idx.as_mut_ptr().cast::<i64>(),
        trim_edge_indices_cap: out_tr_idx.len(),
        trim_reversed: out_tr_rev.as_mut_ptr().cast::<u8>(),
        trim_reversed_cap: out_tr_rev.len(),
    };
    assert_eq!(
        unsafe {
            narwhal_pure_core_exact_admission_face_v1(&inp, &short_out, meta_short.as_mut_ptr())
        },
        STATUS_CAPACITY
    );
    let meta_short = unsafe { meta_short.assume_init() };
    assert_eq!(meta_short.pole_doubles, 12);
    assert_eq!(meta_short.weight_count, 4);
    assert_eq!(meta_short.knots_u_count, 2);
    assert_eq!(meta_short.knots_v_count, 2);
    assert_eq!(meta_short.loop_count, 1);
    assert_eq!(meta_short.trim_count, 2);

    // Full uninitialized output buffers + uninitialized metadata -> STATUS_OK.
    let mut out_poles = [MaybeUninit::<f64>::uninit(); 12];
    let mut meta_ok = MaybeUninit::<FaceAdmissionMetadata>::uninit();
    let full_out = FaceAdmissionOutput {
        poles: out_poles.as_mut_ptr().cast::<f64>(),
        poles_cap: out_poles.len(),
        ..short_out
    };
    assert_eq!(
        unsafe { narwhal_pure_core_exact_admission_face_v1(&inp, &full_out, meta_ok.as_mut_ptr()) },
        STATUS_OK
    );
    let meta_ok = unsafe { meta_ok.assume_init() };
    assert_eq!(meta_ok, meta_short);

    assert_eq!(
        out_poles.map(|v| unsafe { v.assume_init() }),
        [0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0]
    );
    assert_eq!(
        out_weights.map(|v| unsafe { v.assume_init() }),
        [1.0, 2.0, 3.0, 4.0]
    );
    assert_eq!(out_ku.map(|v| unsafe { v.assume_init() }), [0.0, 1.0]);
    assert_eq!(out_kv.map(|v| unsafe { v.assume_init() }), [0.0, 1.0]);
    assert_eq!(out_offsets.map(|v| unsafe { v.assume_init() }), [0, 2]);
    assert_eq!(out_outer.map(|v| unsafe { v.assume_init() }), [1]);
    assert_eq!(out_tr_idx.map(|v| unsafe { v.assume_init() }), [2, 0]);
    assert_eq!(out_tr_rev.map(|v| unsafe { v.assume_init() }), [1, 0]);
}
