// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_document_core::blocks::{
    compose_affine, invert_affine, transform_point, validate_affine, AffineMatrix, AnalyticKind,
    AnalyticMaster, BlockDocument, BlockError, BlockLinkKind, EvaluatedMember, ObjectGeometry,
    ObjectPlacement, Point3, IDENTITY_MATRIX,
};

fn id(tag: u8) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0] = tag;
    out[15] = 1;
    out
}

fn assert_point_close(actual: Point3, expected: Point3, tol: f64) {
    for (axis, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        let diff = (a - e).abs();
        assert!(
            diff <= tol,
            "axis {axis}: actual={a} expected={e} diff={diff} > tol={tol}"
        );
    }
}

fn assert_matrix_close(actual: &AffineMatrix, expected: &AffineMatrix, tol: f64) {
    for (idx, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        let diff = (a - e).abs();
        assert!(
            diff <= tol,
            "entry {idx}: actual={a} expected={e} diff={diff} > tol={tol}"
        );
    }
}

/// Builds T(t) * Rz(theta) * S(s).
fn trs_z(t: Point3, angle_rad: f64, s_xyz: [f64; 3]) -> AffineMatrix {
    let [tx, ty, tz] = t;
    let [sx, sy, sz] = s_xyz;
    let (s, c) = angle_rad.sin_cos();
    [
        c * sx,
        -s * sy,
        0.0,
        tx,
        s * sx,
        c * sy,
        0.0,
        ty,
        0.0,
        0.0,
        sz,
        tz,
        0.0,
        0.0,
        0.0,
        1.0,
    ]
}

/// Independent analytical inverse of T(t) * Rz(theta) * S(s):
/// S(1/sx, 1/sy, 1/sz) * Rz(-theta) * T(-tx, -ty, -tz).
fn apply_analytical_trs_z_inverse(t: Point3, angle_rad: f64, s_xyz: [f64; 3], p: Point3) -> Point3 {
    let [tx, ty, tz] = t;
    let [sx, sy, sz] = s_xyz;
    let (s, c) = angle_rad.sin_cos();
    let dx = p[0] - tx;
    let dy = p[1] - ty;
    let dz = p[2] - tz;
    let rx = c * dx + s * dy;
    let ry = -s * dx + c * dy;
    [rx / sx, ry / sy, dz / sz]
}

#[test]
fn add_point_through_rotated_non_uniform_scaled_translated_instance() {
    let mut doc = BlockDocument::new();
    let def_id = id(10);
    let inst1_id = id(11);
    let inst2_id = id(12);
    let existing_pt_id = id(13);
    let added_pt_id = id(14);

    doc.insert_definition(def_id, "Widget", BlockLinkKind::Embedded, [0.0, 0.0, 0.0])
        .unwrap();
    doc.insert_definition_member(
        def_id,
        existing_pt_id,
        ObjectGeometry::Point([1.0, 0.0, 0.0]),
    )
    .unwrap();

    // Rotation by 37 deg, non-uniform scale (2.5, 0.5, 4.0), translation (10, -4, 3).
    let angle1 = 37.0_f64.to_radians();
    let xform1 = trs_z([10.0, -4.0, 3.0], angle1, [2.5, 0.5, 4.0]);
    // Second instance with its own distinct rotation, non-uniform scale, and translation.
    let angle2 = -62.0_f64.to_radians();
    let xform2 = trs_z([-5.0, 12.0, 7.5], angle2, [0.75, 3.0, 0.25]);

    doc.insert_model_object(
        inst1_id,
        ObjectGeometry::BlockInstance {
            definition_id: def_id,
            transform: xform1,
        },
    )
    .unwrap();
    doc.insert_model_object(
        inst2_id,
        ObjectGeometry::BlockInstance {
            definition_id: def_id,
            transform: xform2,
        },
    )
    .unwrap();

    let world_p = [14.25, 1.75, 11.0];
    doc.insert_model_object(added_pt_id, ObjectGeometry::Point(world_p))
        .unwrap();

    let result = doc
        .add_objects_to_block(inst1_id, &[added_pt_id])
        .expect("embedded block add should succeed");

    // Verify stored definition-space point equals inverse(xform1) * p to 1e-12
    // against an independent analytical inverse (not just the module's own inverter).
    let expected_def_point =
        apply_analytical_trs_z_inverse([10.0, -4.0, 3.0], angle1, [2.5, 0.5, 4.0], world_p);
    let stored = doc.object(&added_pt_id).unwrap();
    assert_eq!(stored.placement, ObjectPlacement::DefinitionMember(def_id));
    let ObjectGeometry::Point(stored_pt) = stored.geometry else {
        panic!("expected Point geometry");
    };
    assert_point_close(stored_pt, expected_def_point, 1e-12);

    // Also verify inverse_transform * picked_transform == I to 1e-12.
    let roundtrip = compose_affine(&result.inverse_transform, &xform1).unwrap();
    assert_matrix_close(&roundtrip, &IDENTITY_MATRIX, 1e-12);

    // Picked instance evaluates added point back to original world_p to 1e-12.
    let inst1_pts = doc.evaluate_instance_points(inst1_id).unwrap();
    let (_, eval1) = inst1_pts
        .iter()
        .find(|(oid, _)| *oid == added_pt_id)
        .expect("added point evaluated on instance 1");
    assert_point_close(*eval1, world_p, 1e-12);

    // Second instance evaluates added point to xform2 * inverse(xform1) * p to 1e-12.
    let expected_on_inst2 = transform_point(&xform2, expected_def_point).unwrap();
    let inst2_pts = doc.evaluate_instance_points(inst2_id).unwrap();
    let (_, eval2) = inst2_pts
        .iter()
        .find(|(oid, _)| *oid == added_pt_id)
        .expect("added point evaluated on instance 2");
    assert_point_close(*eval2, expected_on_inst2, 1e-12);

    // Definition now lists both existing and added members, and one Undo record exists.
    assert_eq!(
        doc.definition(&def_id).unwrap().member_ids,
        vec![existing_pt_id, added_pt_id]
    );
    assert_eq!(doc.undo_depth(), 1);
}

#[test]
fn linked_and_linked_embedded_definitions_are_refused_without_modifying_document() {
    for link_kind in [BlockLinkKind::Linked, BlockLinkKind::LinkedAndEmbedded] {
        let mut doc = BlockDocument::new();
        let def_id = id(20);
        let inst_id = id(21);
        let pt_id = id(22);

        doc.insert_definition(def_id, "ExternalPart", link_kind, [0.0; 3])
            .unwrap();
        doc.insert_model_object(
            inst_id,
            ObjectGeometry::BlockInstance {
                definition_id: def_id,
                transform: IDENTITY_MATRIX,
            },
        )
        .unwrap();
        doc.insert_model_object(pt_id, ObjectGeometry::Point([1.0, 2.0, 3.0]))
            .unwrap();

        let snapshot_before = doc.clone();
        let err = doc
            .add_objects_to_block(inst_id, &[pt_id])
            .expect_err("linked definition must be refused");
        assert_eq!(
            err,
            BlockError::LinkedDefinitionRefused {
                definition_id: def_id,
                link_kind,
            }
        );
        assert_eq!(doc, snapshot_before);
        assert_eq!(doc.undo_depth(), 0);
    }
}

#[test]
fn direct_and_transitive_nesting_cycles_are_refused_atomically() {
    // Build chain: C contains B, B contains D.
    // Trying to add an instance of D into D (direct) or C into D (transitive) must be refused.
    let mut doc = BlockDocument::new();
    let def_d = id(30);
    let def_b = id(31);
    let def_c = id(32);

    let inst_d_in_model = id(40);
    let inst_d_other = id(41);
    let inst_d_in_b = id(42);
    let inst_b_in_c = id(43);
    let inst_c_in_model = id(44);
    let valid_pt = id(45);

    for (def_id, name) in [(def_d, "D"), (def_b, "B"), (def_c, "C")] {
        doc.insert_definition(def_id, name, BlockLinkKind::Embedded, [0.0; 3])
            .unwrap();
    }

    doc.insert_definition_member(
        def_b,
        inst_d_in_b,
        ObjectGeometry::BlockInstance {
            definition_id: def_d,
            transform: IDENTITY_MATRIX,
        },
    )
    .unwrap();
    doc.insert_definition_member(
        def_c,
        inst_b_in_c,
        ObjectGeometry::BlockInstance {
            definition_id: def_b,
            transform: IDENTITY_MATRIX,
        },
    )
    .unwrap();

    doc.insert_model_object(
        inst_d_in_model,
        ObjectGeometry::BlockInstance {
            definition_id: def_d,
            transform: IDENTITY_MATRIX,
        },
    )
    .unwrap();
    doc.insert_model_object(
        inst_d_other,
        ObjectGeometry::BlockInstance {
            definition_id: def_d,
            transform: IDENTITY_MATRIX,
        },
    )
    .unwrap();
    doc.insert_model_object(
        inst_c_in_model,
        ObjectGeometry::BlockInstance {
            definition_id: def_c,
            transform: IDENTITY_MATRIX,
        },
    )
    .unwrap();
    doc.insert_model_object(valid_pt, ObjectGeometry::Point([5.0, 6.0, 7.0]))
        .unwrap();

    let snapshot_before = doc.clone();

    // 1. Picked instance itself cannot be added.
    let err_self = doc
        .add_objects_to_block(inst_d_in_model, &[valid_pt, inst_d_in_model])
        .expect_err("cannot add picked instance to its own block");
    assert_eq!(
        err_self,
        BlockError::CannotAddPickedInstanceToOwnBlock(inst_d_in_model)
    );
    assert_eq!(doc, snapshot_before);
    assert_eq!(doc.undo_depth(), 0);

    // 2. Another instance of D cannot be added into D (direct cycle).
    let err_direct = doc
        .add_objects_to_block(inst_d_in_model, &[valid_pt, inst_d_other])
        .expect_err("direct cycle must be refused");
    assert_eq!(
        err_direct,
        BlockError::CyclicBlockNesting {
            target_definition: def_d,
            offending_object: inst_d_other,
            offending_definition: def_d,
        }
    );
    assert_eq!(doc, snapshot_before);
    assert_eq!(doc.undo_depth(), 0);

    // 3. Instance of C (which transitively contains B -> D) cannot be added into D.
    let err_transitive = doc
        .add_objects_to_block(inst_d_in_model, &[valid_pt, inst_c_in_model])
        .expect_err("transitive cycle must be refused");
    assert_eq!(
        err_transitive,
        BlockError::CyclicBlockNesting {
            target_definition: def_d,
            offending_object: inst_c_in_model,
            offending_definition: def_c,
        }
    );
    assert_eq!(doc, snapshot_before);
    assert_eq!(doc.undo_depth(), 0);
}

#[test]
fn non_cyclic_nested_block_addition_and_evaluation_work_accurately() {
    let mut doc = BlockDocument::new();
    let def_outer = id(50);
    let def_inner = id(51);

    let inner_pt = id(52);
    let inst_outer1 = id(53);
    let inst_outer2 = id(54);
    let inst_inner_model = id(55);

    doc.insert_definition(def_outer, "Outer", BlockLinkKind::Embedded, [0.0; 3])
        .unwrap();
    doc.insert_definition(def_inner, "Inner", BlockLinkKind::Embedded, [0.0; 3])
        .unwrap();
    doc.insert_definition_member(def_inner, inner_pt, ObjectGeometry::Point([1.0, 2.0, 0.0]))
        .unwrap();

    let outer1_xf = trs_z([10.0, 0.0, 0.0], 90.0_f64.to_radians(), [2.0, 2.0, 1.0]);
    let outer2_xf = trs_z([0.0, 20.0, 5.0], 0.0, [1.0, 1.0, 1.0]);
    let inner_model_xf = trs_z([4.0, 6.0, 1.0], 0.0, [1.0, 3.0, 1.0]);

    doc.insert_model_object(
        inst_outer1,
        ObjectGeometry::BlockInstance {
            definition_id: def_outer,
            transform: outer1_xf,
        },
    )
    .unwrap();
    doc.insert_model_object(
        inst_outer2,
        ObjectGeometry::BlockInstance {
            definition_id: def_outer,
            transform: outer2_xf,
        },
    )
    .unwrap();
    doc.insert_model_object(
        inst_inner_model,
        ObjectGeometry::BlockInstance {
            definition_id: def_inner,
            transform: inner_model_xf,
        },
    )
    .unwrap();

    doc.add_objects_to_block(inst_outer1, &[inst_inner_model])
        .expect("acyclic nested instance should succeed");

    // In world space before adding, inner_pt was at inner_model_xf * [1, 2, 0] = [5, 12, 1].
    let pts1 = doc.evaluate_instance_points(inst_outer1).unwrap();
    assert_eq!(pts1.len(), 1);
    assert_point_close(pts1[0].1, [5.0, 12.0, 1.0], 1e-12);

    // On outer2: outer2_xf * inv(outer1_xf) * [5, 12, 1].
    let inv_outer1 = invert_affine(&outer1_xf).unwrap();
    let expected2 = transform_point(
        &compose_affine(&outer2_xf, &inv_outer1).unwrap(),
        [5.0, 12.0, 1.0],
    )
    .unwrap();
    let pts2 = doc.evaluate_instance_points(inst_outer2).unwrap();
    assert_eq!(pts2.len(), 1);
    assert_point_close(pts2[0].1, expected2, 1e-12);
}

#[test]
fn singular_non_finite_and_non_affine_transforms_are_refused_without_panicking() {
    let singular_zero_z: AffineMatrix = [
        1.0, 0.0, 0.0, 2.0, //
        0.0, 1.0, 0.0, 3.0, //
        0.0, 0.0, 0.0, 4.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let singular_dep_rows: AffineMatrix = [
        1.0, 2.0, 3.0, 0.0, //
        2.0, 4.0, 6.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let nan_matrix: AffineMatrix = [
        f64::NAN,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ];
    let inf_matrix: AffineMatrix = [
        1.0,
        0.0,
        0.0,
        f64::INFINITY,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ];
    let non_affine_bottom: AffineMatrix = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.1, 1.0,
    ];

    assert_eq!(
        invert_affine(&singular_zero_z),
        Err(BlockError::SingularTransform)
    );
    assert_eq!(
        invert_affine(&singular_dep_rows),
        Err(BlockError::SingularTransform)
    );
    assert_eq!(
        invert_affine(&nan_matrix),
        Err(BlockError::NonFiniteTransform)
    );
    assert_eq!(
        invert_affine(&inf_matrix),
        Err(BlockError::NonFiniteTransform)
    );
    assert_eq!(
        validate_affine(&non_affine_bottom),
        Err(BlockError::NonAffineTransform)
    );

    // Singular transform inside BlockDocument::add_objects_to_block refuses cleanly.
    for bad_xf in [singular_zero_z, singular_dep_rows] {
        let mut doc = BlockDocument::new();
        let def_id = id(60);
        let inst_id = id(61);
        let pt_id = id(62);
        doc.insert_definition(def_id, "Sing", BlockLinkKind::Embedded, [0.0; 3])
            .unwrap();
        doc.insert_model_object(
            inst_id,
            ObjectGeometry::BlockInstance {
                definition_id: def_id,
                transform: bad_xf,
            },
        )
        .unwrap();
        doc.insert_model_object(pt_id, ObjectGeometry::Point([1.0, 2.0, 3.0]))
            .unwrap();

        let before = doc.clone();
        assert_eq!(
            doc.add_objects_to_block(inst_id, &[pt_id]),
            Err(BlockError::SingularTransform)
        );
        assert_eq!(doc, before);
        assert_eq!(doc.undo_depth(), 0);
    }
}

#[test]
fn analytic_masters_are_preserved_and_undo_redo_is_single_step() {
    let mut doc = BlockDocument::new();
    let def_id = id(70);
    let inst1_id = id(71);
    let inst2_id = id(72);
    let existing_cyl_id = id(73);
    let added_sphere_id = id(74);
    let added_pt_id = id(75);

    let existing_master = AnalyticMaster {
        kind: AnalyticKind::Cylinder,
        recipe_id: 101,
        recipe_valid: true,
        parameters: [5.0, 12.0, 0.0, 0.0],
        transform: IDENTITY_MATRIX,
    };
    let sphere_world_xf = trs_z([2.0, 3.0, 4.0], 0.0, [1.0, 1.0, 1.0]);
    let added_master = AnalyticMaster {
        kind: AnalyticKind::Sphere,
        recipe_id: 202,
        recipe_valid: true,
        parameters: [3.5, 0.0, 0.0, 0.0],
        transform: sphere_world_xf,
    };

    doc.insert_definition(def_id, "Assembly", BlockLinkKind::Embedded, [0.0; 3])
        .unwrap();
    doc.insert_definition_member(
        def_id,
        existing_cyl_id,
        ObjectGeometry::Analytic(existing_master),
    )
    .unwrap();

    let inst1_xf = trs_z([10.0, 0.0, 0.0], 90.0_f64.to_radians(), [2.0, 2.0, 2.0]);
    let inst2_xf = trs_z([-10.0, 5.0, 1.0], 0.0, [1.0, 1.0, 1.0]);
    doc.insert_model_object(
        inst1_id,
        ObjectGeometry::BlockInstance {
            definition_id: def_id,
            transform: inst1_xf,
        },
    )
    .unwrap();
    doc.insert_model_object(
        inst2_id,
        ObjectGeometry::BlockInstance {
            definition_id: def_id,
            transform: inst2_xf,
        },
    )
    .unwrap();
    doc.insert_model_object(added_sphere_id, ObjectGeometry::Analytic(added_master))
        .unwrap();
    doc.insert_model_object(added_pt_id, ObjectGeometry::Point([10.0, 2.0, 0.0]))
        .unwrap();

    let pre_commit = doc.clone();

    // Commit adds both objects (plus a duplicate ID which must be deduplicated) in one Undo step.
    let res = doc
        .add_objects_to_block(inst1_id, &[added_sphere_id, added_pt_id, added_pt_id])
        .unwrap();
    assert_eq!(res.added_object_ids, vec![added_sphere_id, added_pt_id]);
    assert_eq!(doc.undo_depth(), 1);
    assert_eq!(doc.revision(), 2);

    // Existing analytic master inside definition is untouched.
    assert_eq!(
        doc.object(&existing_cyl_id).unwrap().geometry,
        ObjectGeometry::Analytic(existing_master)
    );

    // Added analytic master kept exact kind, recipe_id, recipe_valid, parameters, and transformed its frame.
    let expected_def_sphere_xf = compose_affine(&res.inverse_transform, &sphere_world_xf).unwrap();
    match &doc.object(&added_sphere_id).unwrap().geometry {
        ObjectGeometry::Analytic(m) => {
            assert_eq!(m.kind, AnalyticKind::Sphere);
            assert_eq!(m.recipe_id, 202);
            assert!(m.recipe_valid);
            assert_eq!(m.parameters, [3.5, 0.0, 0.0, 0.0]);
            assert_matrix_close(&m.transform, &expected_def_sphere_xf, 1e-12);
        }
        other => panic!("expected Analytic master, got {other:?}"),
    }

    // Evaluated on inst2, analytic master's world transform equals inst2_xf * inv(inst1_xf) * sphere_world_xf.
    let eval2 = doc.evaluate_instance_geometry(inst2_id).unwrap();
    let expected_inst2_sphere_xf = compose_affine(&inst2_xf, &expected_def_sphere_xf).unwrap();
    let found_sphere = eval2.iter().find_map(|m| match m {
        EvaluatedMember::Analytic {
            object_id,
            master,
            world_transform,
        } if *object_id == added_sphere_id => Some((**master, *world_transform)),
        _ => None,
    });
    let (eval_master, eval_world_xf) = found_sphere.expect("evaluated sphere master on inst2");
    assert_eq!(eval_master.kind, AnalyticKind::Sphere);
    assert_eq!(eval_master.recipe_id, 202);
    assert!(eval_master.recipe_valid);
    assert_eq!(eval_master.parameters, [3.5, 0.0, 0.0, 0.0]);
    assert_matrix_close(&eval_world_xf, &expected_inst2_sphere_xf, 1e-12);

    // Single Undo step restores exact pre-commit state.
    assert!(doc.undo());
    assert_eq!(doc.revision(), pre_commit.revision());
    assert_eq!(doc.definitions(), pre_commit.definitions());
    assert_eq!(doc.objects(), pre_commit.objects());
    assert_eq!(doc.undo_depth(), 0);
    assert_eq!(doc.redo_depth(), 1);
    assert!(!doc.undo());

    // Redo re-applies cleanly.
    assert!(doc.redo());
    assert_eq!(doc.revision(), 2);
    assert_eq!(
        doc.definition(&def_id).unwrap().member_ids,
        vec![existing_cyl_id, added_sphere_id, added_pt_id]
    );
    assert_eq!(doc.undo_depth(), 1);
    assert_eq!(doc.redo_depth(), 0);
}
