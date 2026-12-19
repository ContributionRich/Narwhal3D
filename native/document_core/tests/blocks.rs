// SPDX-License-Identifier: GPL-3.0-or-later

//! Acceptance tests for deterministic block tables and exact `T * R * S`
//! decomposition and scale-reset behavior (#988).

use narwhal_document_core::blocks::{
    compose_trs, decompose_trs, reset_transform_scale, validate_affine_matrix, BlockDefinition,
    BlockDefinitionId, BlockError, BlockInstance, BlockTable, Matrix3, Matrix4, ObjectId, Point3,
    ResetScaleMode, SCALE_MATCH_TOLERANCE,
};

const DEF_A: BlockDefinitionId = [0x11; 16];
const MASTER_1: ObjectId = [0x21; 16];
const MASTER_2: ObjectId = [0x22; 16];
const INST_1: ObjectId = [0x31; 16];
const INST_2: ObjectId = [0x32; 16];
const CURVE_OBJ: ObjectId = [0x41; 16];
const SOLID_OBJ: ObjectId = [0x42; 16];

fn axis_angle_rotation(axis: [f64; 3], angle_rad: f64) -> Matrix3 {
    let norm = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    let [ux, uy, uz] = [axis[0] / norm, axis[1] / norm, axis[2] / norm];
    let c = angle_rad.cos();
    let s = angle_rad.sin();
    let t = 1.0 - c;
    [
        [t * ux * ux + c, t * ux * uy - uz * s, t * ux * uz + uy * s],
        [t * ux * uy + uz * s, t * uy * uy + c, t * uy * uz - ux * s],
        [t * ux * uz - uy * s, t * uy * uz + ux * s, t * uz * uz + c],
    ]
}

fn assert_vec3_close(actual: [f64; 3], expected: [f64; 3], tol: f64, label: &str) {
    for (i, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        assert!(
            (a - e).abs() <= tol,
            "{label}[{i}] mismatch: actual={a}, expected={e}, diff={}",
            (a - e).abs()
        );
    }
}

fn assert_mat3_close(actual: &Matrix3, expected: &Matrix3, tol: f64, label: &str) {
    for (r, (ra, re)) in actual.iter().zip(expected.iter()).enumerate() {
        for (c, (a, e)) in ra.iter().zip(re.iter()).enumerate() {
            assert!(
                (a - e).abs() <= tol,
                "{label}[{r}][{c}] mismatch: actual={a}, expected={e}, diff={}",
                (a - e).abs()
            );
        }
    }
}

#[test]
fn trs_auto_matches_two_equal_axes_in_every_permutation_and_averages_three_distinct() {
    let rot = axis_angle_rotation([1.0, -2.5, 0.75], 1.123456);
    let translation: Point3 = [12.5, -43.25, 9.875];

    let auto_cases = [
        ([2.0, 2.0, 5.0], [2.0, 2.0, 2.0]),
        ([2.0, 5.0, 2.0], [2.0, 2.0, 2.0]),
        ([5.0, 2.0, 2.0], [2.0, 2.0, 2.0]),
        ([1.0, 2.0, 3.0], [2.0, 2.0, 2.0]),
        ([2.0, 2.0, 2.0], [2.0, 2.0, 2.0]),
    ];

    for (input_scale, expected_scale) in auto_cases {
        let m = compose_trs(translation, &rot, input_scale).expect("compose valid TRS");
        let res = reset_transform_scale(&m, ResetScaleMode::Auto).expect("auto reset succeeds");
        assert_vec3_close(
            res.original_scale,
            input_scale,
            SCALE_MATCH_TOLERANCE,
            "orig",
        );
        assert_vec3_close(res.new_scale, expected_scale, SCALE_MATCH_TOLERANCE, "new");
        let after = decompose_trs(&res.matrix).expect("recomposed matrix decomposes");
        assert_vec3_close(after.translation, translation, SCALE_MATCH_TOLERANCE, "T");
        assert_mat3_close(&after.rotation, &rot, SCALE_MATCH_TOLERANCE, "R");
        assert_vec3_close(after.scale, expected_scale, SCALE_MATCH_TOLERANCE, "S");
    }
}

#[test]
fn trs_one_mode_resets_arbitrary_scale_to_unit_while_preserving_rotation_and_translation() {
    let rot = axis_angle_rotation([-0.4, 0.9, 1.3], -2.345);
    let translation: Point3 = [-100.25, 0.5, 42.125];

    for input_scale in [[2.0, 2.0, 5.0], [1.0, 2.0, 3.0], [0.25, 4.0, 9.5]] {
        let m = compose_trs(translation, &rot, input_scale).expect("compose valid TRS");
        let res = reset_transform_scale(&m, ResetScaleMode::One).expect("one reset succeeds");
        assert_vec3_close(res.new_scale, [1.0, 1.0, 1.0], SCALE_MATCH_TOLERANCE, "one");
        let after = decompose_trs(&res.matrix).expect("recomposed matrix decomposes");
        assert_vec3_close(after.translation, translation, SCALE_MATCH_TOLERANCE, "T");
        assert_mat3_close(&after.rotation, &rot, SCALE_MATCH_TOLERANCE, "R");
        assert_vec3_close(after.scale, [1.0, 1.0, 1.0], SCALE_MATCH_TOLERANCE, "S");
    }
}

#[test]
fn trs_preserves_reflection_orientation_and_handles_sheared_transforms() {
    let rot = axis_angle_rotation([0.0, 0.0, 1.0], 0.6);
    let translation = [3.0, 4.0, 5.0];
    let mirrored = compose_trs(translation, &rot, [-2.0, 2.0, 5.0]).expect("compose mirrored");
    let res = reset_transform_scale(&mirrored, ResetScaleMode::Auto).expect("reset mirrored");
    assert_vec3_close(
        res.new_scale,
        [2.0, 2.0, 2.0],
        SCALE_MATCH_TOLERANCE,
        "mirrored",
    );
    let after = decompose_trs(&res.matrix).expect("decompose mirrored");
    assert_eq!(after.det_sign, -1.0);
    assert_vec3_close(after.translation, translation, SCALE_MATCH_TOLERANCE, "T");
    // Expected reflected rotation keeps sign flip on local X axis.
    let expected_rot = [
        [-rot[0][0], rot[0][1], rot[0][2]],
        [-rot[1][0], rot[1][1], rot[1][2]],
        [-rot[2][0], rot[2][1], rot[2][2]],
    ];
    assert_mat3_close(
        &after.rotation,
        &expected_rot,
        SCALE_MATCH_TOLERANCE,
        "mirrored R",
    );

    // Sheared invertible matrix: polar factor removes shear and yields uniform scale.
    let sheared: Matrix4 = [
        [2.0, 0.6, 0.0, 7.0],
        [0.0, 3.0, 0.0, -8.0],
        [0.0, 0.0, 4.0, 9.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let shear_res = reset_transform_scale(&sheared, ResetScaleMode::One).expect("polar reset");
    let after_shear = decompose_trs(&shear_res.matrix).expect("decompose after shear reset");
    assert_vec3_close(
        after_shear.translation,
        [7.0, -8.0, 9.0],
        SCALE_MATCH_TOLERANCE,
        "T",
    );
    assert_vec3_close(
        after_shear.scale,
        [1.0, 1.0, 1.0],
        SCALE_MATCH_TOLERANCE,
        "S",
    );
}

#[test]
fn invalid_singular_nan_inf_and_non_affine_matrices_fail_cleanly() {
    let mut nan_m: Matrix4 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    nan_m[1][1] = f64::NAN;
    assert_eq!(
        validate_affine_matrix(&nan_m),
        Err(BlockError::NonFiniteMatrix)
    );
    assert_eq!(decompose_trs(&nan_m), Err(BlockError::NonFiniteMatrix));

    let mut inf_m = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    inf_m[0][3] = f64::INFINITY;
    assert_eq!(
        reset_transform_scale(&inf_m, ResetScaleMode::Auto),
        Err(BlockError::NonFiniteMatrix)
    );

    let bad_bottom: Matrix4 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.1, 1.0],
    ];
    assert_eq!(
        validate_affine_matrix(&bad_bottom),
        Err(BlockError::InvalidAffineBottomRow)
    );
    assert_eq!(
        decompose_trs(&bad_bottom),
        Err(BlockError::InvalidAffineBottomRow)
    );

    let zero_col: Matrix4 = [
        [2.0, 0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0, 2.0],
        [0.0, 0.0, 2.0, 3.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    assert_eq!(decompose_trs(&zero_col), Err(BlockError::SingularTransform));

    let linearly_dependent: Matrix4 = [
        [1.0, 2.0, 3.0, 0.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    assert_eq!(
        reset_transform_scale(&linearly_dependent, ResetScaleMode::One),
        Err(BlockError::SingularTransform)
    );
}

#[test]
fn block_table_resets_instances_deterministically_ignores_non_instances_and_keeps_masters_intact() {
    let mut table = BlockTable::new();
    let def = BlockDefinition {
        id: DEF_A,
        name: "Bolt_M6".to_string(),
        member_object_ids: vec![MASTER_1, MASTER_2],
    };
    table.insert_definition(def.clone()).expect("insert def");

    let rot1 = axis_angle_rotation([0.0, 1.0, 0.0], 0.5);
    let m1 = compose_trs([1.0, 2.0, 3.0], &rot1, [2.0, 2.0, 5.0]).expect("m1");
    let rot2 = axis_angle_rotation([1.0, 0.0, 0.0], 0.7);
    let m2 = compose_trs([-4.0, 5.0, 6.0], &rot2, [1.0, 2.0, 3.0]).expect("m2");

    table
        .insert_instance(BlockInstance {
            id: INST_2,
            definition_id: DEF_A,
            transform: m2,
        })
        .expect("insert inst 2");
    table
        .insert_instance(BlockInstance {
            id: INST_1,
            definition_id: DEF_A,
            transform: m1,
        })
        .expect("insert inst 1");

    // Deterministic ordering by ObjectId.
    let ordered_ids: Vec<ObjectId> = table.instances().map(|(&id, _)| id).collect();
    assert_eq!(ordered_ids, vec![INST_1, INST_2]);

    // Mix of instances, duplicate instance ID, and non-instance IDs.
    let outcome = table
        .reset_selection_scales(
            &[CURVE_OBJ, INST_1, SOLID_OBJ, INST_1, INST_2],
            ResetScaleMode::Auto,
        )
        .expect("batch reset succeeds");

    assert_eq!(outcome.mode, ResetScaleMode::Auto);
    assert_eq!(outcome.ignored_non_instance_count, 2);
    assert_eq!(outcome.unchanged_instance_count, 0);
    assert_eq!(outcome.applied.len(), 2);

    // Definition master list is completely untouched.
    assert_eq!(table.definition(&DEF_A), Some(&def));

    let after_1 = decompose_trs(&table.instance(&INST_1).expect("inst1").transform).expect("dec1");
    let after_2 = decompose_trs(&table.instance(&INST_2).expect("inst2").transform).expect("dec2");
    assert_vec3_close(
        after_1.scale,
        [2.0, 2.0, 2.0],
        SCALE_MATCH_TOLERANCE,
        "inst1",
    );
    assert_vec3_close(
        after_2.scale,
        [2.0, 2.0, 2.0],
        SCALE_MATCH_TOLERANCE,
        "inst2",
    );
    assert_mat3_close(&after_1.rotation, &rot1, SCALE_MATCH_TOLERANCE, "inst1 R");
    assert_mat3_close(&after_2.rotation, &rot2, SCALE_MATCH_TOLERANCE, "inst2 R");
}

#[test]
fn large_magnitude_norms_polar_seed_indeterminate_compose_and_near_orthogonal_shear() {
    // 1. Large orthogonal column norm (1e155) must not overflow when squared.
    let huge_diag: Matrix4 = [
        [1e155, 0.0, 0.0, 1.0],
        [0.0, 2.0, 0.0, 2.0],
        [0.0, 0.0, 3.0, 3.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let dec_huge = decompose_trs(&huge_diag).expect("1e155 norm must not overflow");
    assert!((dec_huge.scale[0] - 1e155).abs() <= 1e143);
    assert_vec3_close(
        [dec_huge.scale[1], dec_huge.scale[2], 0.0],
        [2.0, 3.0, 0.0],
        1e-12,
        "yz",
    );

    // 2. Large sheared matrix (scaled by 1e110) must not overflow polar seed.
    let huge_shear: Matrix4 = [
        [2.0e110, 0.6e110, 0.0, 7.0],
        [0.0, 3.0e110, 0.0, -8.0],
        [0.0, 0.0, 4.0e110, 9.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let res_huge_shear =
        reset_transform_scale(&huge_shear, ResetScaleMode::One).expect("polar 1e110");
    let dec_after = decompose_trs(&res_huge_shear.matrix).expect("decompose huge shear reset");
    assert_vec3_close(
        dec_after.scale,
        [1.0, 1.0, 1.0],
        SCALE_MATCH_TOLERANCE,
        "huge shear one",
    );

    // 3. Indeterminate determinant in compose_trs must be rejected cleanly.
    let bad_basis: Matrix3 = [[1e200, 1e200, 0.0], [1e200, 1e200, 0.0], [0.0, 0.0, 1.0]];
    assert_eq!(
        compose_trs([0.0, 0.0, 0.0], &bad_basis, [1.0, 1.0, 1.0]),
        Err(BlockError::SingularTransform)
    );

    // 4. Small shear (dot ~ 5e-10 > 1e-12) must be orthogonalized rather than retained.
    let small_shear: Matrix4 = [
        [2.0, 1.5e-9, 0.0, 0.0],
        [0.0, 3.0, 0.0, 0.0],
        [0.0, 0.0, 4.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let reset_small =
        reset_transform_scale(&small_shear, ResetScaleMode::One).expect("small shear");
    let dec_small = decompose_trs(&reset_small.matrix).expect("decompose small shear");
    let c0 = [
        dec_small.rotation[0][0],
        dec_small.rotation[1][0],
        dec_small.rotation[2][0],
    ];
    let c1 = [
        dec_small.rotation[0][1],
        dec_small.rotation[1][1],
        dec_small.rotation[2][1],
    ];
    let dot = c0[0] * c1[0] + c0[1] * c1[1] + c0[2] * c1[2];
    assert!(dot.abs() <= 1e-12, "shear was not removed: dot={dot}");

    // 5. Auto uses absolute 1e-12 tolerance: [1e12, 1e12 + 0.5, 2e12] does not match a pair.
    let large_distinct: Matrix4 = [
        [1e12, 0.0, 0.0, 0.0],
        [0.0, 1e12 + 0.5, 0.0, 0.0],
        [0.0, 0.0, 2e12, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let res_distinct =
        reset_transform_scale(&large_distinct, ResetScaleMode::Auto).expect("distinct");
    let expected_avg = (1e12 + (1e12 + 0.5) + 2e12) / 3.0;
    assert!((res_distinct.new_scale[0] - expected_avg).abs() <= 1e-3);

    // 6. Unchanged instance reports retained transform.
    let mut table = BlockTable::new();
    table
        .insert_definition(BlockDefinition {
            id: DEF_A,
            name: "Exact".to_string(),
            member_object_ids: vec![MASTER_1],
        })
        .expect("def");
    let near_uniform: Matrix4 = [
        [2.0, 0.0, 0.0, 0.0],
        [0.0, 2.0, 0.0, 0.0],
        [0.0, 0.0, 2.0 + 5e-13, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    table
        .insert_instance(BlockInstance {
            id: INST_1,
            definition_id: DEF_A,
            transform: near_uniform,
        })
        .expect("inst");
    let rec = table
        .reset_instance_scale(&INST_1, ResetScaleMode::Auto)
        .expect("reset");
    assert!(!rec.changed);
    assert_eq!(rec.new_transform, near_uniform);
}
