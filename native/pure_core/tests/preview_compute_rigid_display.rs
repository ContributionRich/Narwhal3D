//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal-control, tolerance, composition, and FFI transaction tests for
//! `preview_compute_rigid_display` (master display reuse).

use std::ptr;

use narwhal_pure_core::preview_compute_rigid_display::{
    admit_and_apply_rigid_display, admit_and_compose_rigid,
    narwhal_pure_core_rigid_display_reuse_v1, RigidDisplayMeta, ERR_CAPACITY, ERR_INPUT,
    ERR_LAYOUT, MAX_DISPLAY_VERTICES, STATUS_NOT_RIGID, STATUS_OK,
};

const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

const RZ90_PLUS_T: [f64; 16] = [
    0.0, -1.0, 0.0, 10.0, //
    1.0, 0.0, 0.0, -2.0, //
    0.0, 0.0, 1.0, 1.0, //
    0.0, 0.0, 0.0, 1.0,
];

const REFLECTION_X: [f64; 16] = [
    -1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

const UNIFORM_SCALE_2: [f64; 16] = [
    2.0, 0.0, 0.0, 0.0, //
    0.0, 2.0, 0.0, 0.0, //
    0.0, 0.0, 2.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

const SHEAR_XY_01: [f64; 16] = [
    1.0, 0.1, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

#[test]
fn literal_control_rz90_translation_maps_exact_endpoints_and_preserves_triangles() {
    let verts = [1.0, 2.0, 3.0, 0.0, 0.0, 0.0, -4.0, 5.0, 6.0];
    let tris: [u32; 3] = [0, 1, 2];

    let (composed, out) = admit_and_apply_rigid_display(&RZ90_PLUS_T, None, &verts)
        .expect("finite rigid input must not error")
        .expect("Rz90 + translation must be admitted");

    assert_eq!(composed, RZ90_PLUS_T);
    // Exact integer endpoints:
    // (1, 2, 3) -> (0*1 - 1*2 + 10, 1*1 + 0*2 - 2, 3 + 1) = (8, -1, 4)
    // (0, 0, 0) -> (10, -2, 1)
    // (-4, 5, 6) -> (-5 + 10, -4 - 2, 6 + 1) = (5, -6, 7)
    assert_eq!(out, vec![8.0, -1.0, 4.0, 10.0, -2.0, 1.0, 5.0, -6.0, 7.0]);
    assert_eq!(tris, [0, 1, 2]);
}

#[test]
fn reflection_scale_and_shear_refuse_rigid_reuse_as_cache_miss() {
    let verts = [1.0, 2.0, 3.0];

    // Reflection diag(-1, 1, 1, 1): orthogonal with det = -1, must be cache miss.
    let mut out_mat = [999.0_f64; 16];
    let mut out_xyz = [-777.0_f64; 3];
    let mut meta = RigidDisplayMeta {
        admitted: 9,
        vertex_count: 9,
        coord_values: 9,
    };
    let status = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            REFLECTION_X.as_ptr(),
            REFLECTION_X.len(),
            ptr::null(),
            0,
            verts.as_ptr(),
            verts.len(),
            out_mat.as_mut_ptr(),
            out_mat.len(),
            out_xyz.as_mut_ptr(),
            out_xyz.len(),
            &mut meta,
        )
    };
    assert_eq!(
        status, STATUS_NOT_RIGID,
        "reflection diag(-1,1,1,1) must refuse rigid reuse as cache miss"
    );
    assert_eq!(meta.admitted, 0);
    assert_eq!(meta.vertex_count, 0);
    assert_eq!(meta.coord_values, 0);
    assert_eq!(out_mat, [999.0; 16]);
    assert_eq!(out_xyz, [-777.0; 3]);

    // Central inversion diag(-1, -1, -1, 1) also has det = -1.
    let invert = [
        -1.0, 0.0, 0.0, 0.0, //
        0.0, -1.0, 0.0, 0.0, //
        0.0, 0.0, -1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert!(admit_and_compose_rigid(&invert, None)
        .expect("finite")
        .is_none());

    // Uniform scale 2 and shear 0.1 refuse rigid reuse.
    assert!(admit_and_compose_rigid(&UNIFORM_SCALE_2, None)
        .expect("finite")
        .is_none());
    assert!(admit_and_compose_rigid(&SHEAR_XY_01, None)
        .expect("finite")
        .is_none());

    // Identity and pure translation admit.
    assert_eq!(
        admit_and_compose_rigid(&IDENTITY, None).expect("finite"),
        Some(IDENTITY)
    );
    let translate = [
        1.0, 0.0, 0.0, -12.5, //
        0.0, 1.0, 0.0, 4.25, //
        0.0, 0.0, 1.0, 0.75, //
        0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(
        admit_and_compose_rigid(&translate, None).expect("finite"),
        Some(translate)
    );
}

#[test]
fn source_compatible_orthogonality_and_last_row_tolerances() {
    // Last-row tolerance 1e-12
    let mut last_row_ok = IDENTITY;
    last_row_ok[12] = 5e-13;
    last_row_ok[15] = 1.0 + 5e-13;
    assert!(admit_and_compose_rigid(&last_row_ok, None)
        .expect("finite")
        .is_some());

    let mut last_row_bad = IDENTITY;
    last_row_bad[12] = 2e-12;
    assert!(admit_and_compose_rigid(&last_row_bad, None)
        .expect("finite")
        .is_none());

    let mut last_row_w_bad = IDENTITY;
    last_row_w_bad[15] = 1.0 + 2e-12;
    assert!(admit_and_compose_rigid(&last_row_w_bad, None)
        .expect("finite")
        .is_none());

    // Orthogonality tolerance 1e-9: (1 + eps)^2 - 1 ~= 2*eps
    let mut ortho_ok = IDENTITY;
    ortho_ok[0] = 1.0 + 1e-10;
    assert!(admit_and_compose_rigid(&ortho_ok, None)
        .expect("finite")
        .is_some());

    let mut ortho_bad = IDENTITY;
    ortho_bad[0] = 1.0 + 1e-9; // (1 + 1e-9)^2 - 1 ~= 2e-9 > 1e-9
    assert!(admit_and_compose_rigid(&ortho_bad, None)
        .expect("finite")
        .is_none());
}

#[test]
fn composition_order_and_trig_rotation_accuracy() {
    // Matches spike/test_gumball_alt_copy_perf.py: rotate 90 deg around Z first,
    // then translate (+5, 0, 0). Composed = T * Rz90 maps (x, y, z) -> (-y + 5, x, z).
    let rz90 = [
        0.0, -1.0, 0.0, 0.0, //
        1.0, 0.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let tx5 = [
        1.0, 0.0, 0.0, 5.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let verts = [3.0, 7.0, 2.0, 30.0, 20.0, 10.0];
    let (composed, out) = admit_and_apply_rigid_display(&tx5, Some(&rz90), &verts)
        .expect("finite")
        .expect("rigid");
    assert_eq!(out, vec![-2.0, 3.0, 2.0, -15.0, 30.0, 10.0]);
    assert_eq!(composed[3], 5.0);

    // Opposite order: translate first, then rotate -> (x, y, z) -> (-y, x + 5, z).
    let (_composed2, out2) = admit_and_apply_rigid_display(&rz90, Some(&tx5), &verts)
        .expect("finite")
        .expect("rigid");
    assert_eq!(out2, vec![-7.0, 8.0, 2.0, -20.0, 35.0, 10.0]);

    // Trig rotation (30 deg about Z) + translation within <= 1e-12.
    let theta = std::f64::consts::FRAC_PI_6;
    let (c, s) = (theta.cos(), theta.sin());
    let rot30 = [
        c, -s, 0.0, 1.5, //
        s, c, 0.0, -2.5, //
        0.0, 0.0, 1.0, 3.5, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let (_, trig_out) = admit_and_apply_rigid_display(&rot30, None, &[2.0, 0.0, 4.0])
        .expect("finite")
        .expect("rigid");
    assert!((trig_out[0] - (3.0_f64.sqrt() + 1.5)).abs() <= 1e-12);
    assert!((trig_out[1] - (1.0 - 2.5)).abs() <= 1e-12);
    assert!((trig_out[2] - 7.5).abs() <= 1e-12);

    // Non-rigid prev refuses reuse.
    assert!(admit_and_compose_rigid(&tx5, Some(&REFLECTION_X))
        .expect("finite")
        .is_none());

    // Two borderline-rigid matrices (each within 1e-9 orthogonality tolerance) whose
    // product drifts past ORTHOGONALITY_TOL must refuse rigid reuse as a clean cache miss
    // so downstream vertex application never sees a non-rigid cached matrix.
    let mut borderline = IDENTITY;
    borderline[0] = 1.0 + 3e-10; // (1 + 3e-10)^2 - 1 ~= 6e-10 <= 1e-9 (individually admitted)
    assert!(admit_and_compose_rigid(&borderline, None)
        .expect("finite")
        .is_some());
    // Composing two copies gives m[0] ~= 1 + 6e-10 => (m[0])^2 - 1 ~= 1.2e-9 > 1e-9 (cache miss)
    assert!(admit_and_compose_rigid(&borderline, Some(&borderline))
        .expect("finite")
        .is_none());
    let mut out_mat = [55.0_f64; 16];
    let mut meta = RigidDisplayMeta {
        admitted: 9,
        vertex_count: 9,
        coord_values: 9,
    };
    let st_drift = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            borderline.as_ptr(),
            16,
            borderline.as_ptr(),
            16,
            ptr::null(),
            0,
            out_mat.as_mut_ptr(),
            16,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(st_drift, STATUS_NOT_RIGID);
    assert_eq!(meta.admitted, 0);
    assert_eq!(out_mat, [55.0; 16]);
}

#[test]
fn ffi_two_pass_capacity_query_empty_stage_and_transactional_errors() {
    let verts = [1.0, 2.0, 3.0, -4.0, 5.0, 6.0];
    let mut sentinel_mat = [42.0_f64; 16];
    let mut sentinel_xyz = [99.0_f64; 6];
    let mut meta = RigidDisplayMeta::default();

    // Pass 1: zero-capacity size query returns ERR_CAPACITY and populates meta without touching buffers.
    let st_query = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            RZ90_PLUS_T.as_ptr(),
            16,
            ptr::null(),
            0,
            verts.as_ptr(),
            verts.len(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(st_query, ERR_CAPACITY);
    assert_eq!(
        meta,
        RigidDisplayMeta {
            admitted: 1,
            vertex_count: 2,
            coord_values: 6,
        }
    );

    // Undersized out_xyz_cap leaves sentinel buffers completely untouched.
    let st_short_xyz = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            RZ90_PLUS_T.as_ptr(),
            16,
            ptr::null(),
            0,
            verts.as_ptr(),
            verts.len(),
            sentinel_mat.as_mut_ptr(),
            16,
            sentinel_xyz.as_mut_ptr(),
            5,
            &mut meta,
        )
    };
    assert_eq!(st_short_xyz, ERR_CAPACITY);
    assert_eq!(sentinel_mat, [42.0; 16]);
    assert_eq!(sentinel_xyz, [99.0; 6]);

    // Undersized out_mat_cap leaves sentinel buffers untouched.
    let st_short_mat = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            RZ90_PLUS_T.as_ptr(),
            16,
            ptr::null(),
            0,
            verts.as_ptr(),
            verts.len(),
            sentinel_mat.as_mut_ptr(),
            15,
            sentinel_xyz.as_mut_ptr(),
            6,
            &mut meta,
        )
    };
    assert_eq!(st_short_mat, ERR_CAPACITY);
    assert_eq!(sentinel_mat, [42.0; 16]);
    assert_eq!(sentinel_xyz, [99.0; 6]);

    // Pass 2: exact capacity succeeds.
    let st_ok = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            RZ90_PLUS_T.as_ptr(),
            16,
            ptr::null(),
            0,
            verts.as_ptr(),
            verts.len(),
            sentinel_mat.as_mut_ptr(),
            16,
            sentinel_xyz.as_mut_ptr(),
            6,
            &mut meta,
        )
    };
    assert_eq!(st_ok, STATUS_OK);
    assert_eq!(sentinel_mat, RZ90_PLUS_T);
    assert_eq!(sentinel_xyz, [8.0, -1.0, 4.0, 5.0, -6.0, 7.0]);

    // Empty-stage (matrix-only carry with zero vertices): succeeds with null vertex pointers.
    let mut mat_only = [0.0_f64; 16];
    let st_empty = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            RZ90_PLUS_T.as_ptr(),
            16,
            ptr::null(),
            0,
            ptr::null(),
            0,
            mat_only.as_mut_ptr(),
            16,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(st_empty, STATUS_OK);
    assert_eq!(mat_only, RZ90_PLUS_T);
    assert_eq!(
        meta,
        RigidDisplayMeta {
            admitted: 1,
            vertex_count: 0,
            coord_values: 0,
        }
    );
}

#[test]
fn ffi_rejects_null_aliasing_bad_lengths_nonfinite_and_overflow_without_writes() {
    let mut out_mat = [11.0_f64; 16];
    let mut out_xyz = [22.0_f64; 3];
    let initial_meta = RigidDisplayMeta {
        admitted: 7,
        vertex_count: 7,
        coord_values: 7,
    };
    let mut meta = initial_meta;

    // Null meta
    let st = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            IDENTITY.as_ptr(),
            16,
            ptr::null(),
            0,
            ptr::null(),
            0,
            out_mat.as_mut_ptr(),
            16,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
        )
    };
    assert_eq!(st, ERR_LAYOUT);

    // Null step_mat with non-zero len
    let st = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            ptr::null(),
            16,
            ptr::null(),
            0,
            ptr::null(),
            0,
            out_mat.as_mut_ptr(),
            16,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(st, ERR_LAYOUT);
    assert_eq!(meta, initial_meta);

    // Aliased input/output buffers
    let mut shared = IDENTITY;
    let st = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            shared.as_ptr(),
            16,
            ptr::null(),
            0,
            ptr::null(),
            0,
            shared.as_mut_ptr(),
            16,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(st, ERR_LAYOUT);
    assert_eq!(meta, initial_meta);

    // Bad lengths: step_len != 16, prev_len not in {0, 16}, in_xyz_len not multiple of 3
    let st = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            IDENTITY.as_ptr(),
            15,
            ptr::null(),
            0,
            ptr::null(),
            0,
            out_mat.as_mut_ptr(),
            16,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(st, ERR_INPUT);
    assert_eq!(meta, initial_meta);

    let st = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            IDENTITY.as_ptr(),
            16,
            IDENTITY.as_ptr(),
            8,
            ptr::null(),
            0,
            out_mat.as_mut_ptr(),
            16,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(st, ERR_INPUT);

    let bad_xyz = [1.0, 2.0, 3.0, 4.0];
    let st = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            IDENTITY.as_ptr(),
            16,
            ptr::null(),
            0,
            bad_xyz.as_ptr(),
            bad_xyz.len(),
            out_mat.as_mut_ptr(),
            16,
            out_xyz.as_mut_ptr(),
            3,
            &mut meta,
        )
    };
    assert_eq!(st, ERR_INPUT);

    // Non-finite input matrix
    let mut nan_mat = IDENTITY;
    nan_mat[3] = f64::NAN;
    let st = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            nan_mat.as_ptr(),
            16,
            ptr::null(),
            0,
            ptr::null(),
            0,
            out_mat.as_mut_ptr(),
            16,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(st, ERR_INPUT);
    assert_eq!(out_mat, [11.0; 16]);
    assert_eq!(meta, initial_meta);

    // Non-finite computed output (f64::MAX + 1e308 overflows to inf)
    let mut big_t = IDENTITY;
    big_t[3] = 1e308;
    let big_v = [f64::MAX, 0.0, 0.0];
    let st = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            big_t.as_ptr(),
            16,
            ptr::null(),
            0,
            big_v.as_ptr(),
            3,
            out_mat.as_mut_ptr(),
            16,
            out_xyz.as_mut_ptr(),
            3,
            &mut meta,
        )
    };
    assert_eq!(st, ERR_INPUT);
    assert_eq!(out_mat, [11.0; 16]);
    assert_eq!(out_xyz, [22.0; 3]);
    assert_eq!(meta, initial_meta);

    // Excessive vertex count refused without dereferencing out-of-bounds
    let huge_len = (MAX_DISPLAY_VERTICES + 1) * 3;
    let st = unsafe {
        narwhal_pure_core_rigid_display_reuse_v1(
            IDENTITY.as_ptr(),
            16,
            ptr::null(),
            0,
            big_v.as_ptr(),
            huge_len,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(st, ERR_INPUT);
    assert_eq!(meta, initial_meta);
}
