// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for `narwhal_document_core::blocks`.

use narwhal_document_core::blocks::{
    fold_definition_name, is_mirrored_determinant, natural_cmp, normalize_definition_name,
    wildcard_match_case_insensitive, AffineTransform4x4, BlockDefinition, BlockDefinitionId,
    BlockError, BlockInstance, BlockLinkMode, BlockMember, BlockMemberKind, BlockTable, LayerId,
    MemberGeometryKind, NonInstanceObject, ObjectId, ObjectState, ResetScaleMode, TrsDecomposition,
    MAX_BLOCK_DESCRIPTION_BYTES, MAX_BLOCK_MEMBERS, MAX_BLOCK_NAME_BYTES, MAX_NESTING_DEPTH,
    NIL_ID, SCALE_MATCH_TOLERANCE, SINGULAR_TOLERANCE,
};
use std::cmp::Ordering;

fn make_def(id: BlockDefinitionId, name: &str) -> BlockDefinition {
    BlockDefinition {
        id,
        name: name.to_string(),
        description: String::new(),
        url: String::new(),
        url_description: String::new(),
        base_point: [0.0, 0.0, 0.0],
        link_mode: BlockLinkMode::Embedded,
        link_path: None,
        members: vec![BlockMember {
            id: id * 1000 + 1,
            layer_id: 1,
            kind: BlockMemberKind::Geometry {
                object_id: id * 1000 + 1,
                kind: MemberGeometryKind::Solid,
            },
        }],
    }
}

fn make_instance(
    id: ObjectId,
    definition_id: BlockDefinitionId,
    layer_id: LayerId,
    state: ObjectState,
    transform: AffineTransform4x4,
) -> BlockInstance {
    BlockInstance {
        id,
        definition_id,
        transform,
        layer_id,
        state,
        group_ids: Vec::new(),
    }
}

#[test]
fn hand_computed_affine_determinant_inverse_and_point_vector_transform() {
    // Upper-left 3x3:
    // [ 2  1  0 ]
    // [ 0  3 -1 ]   det = 2*(3*4 - (-1)*0) - 1*(0*4 - (-1)*1) + 0 = 24 - 1 = 23
    // [ 1  0  4 ]
    // Translation t = [5, -2, 7]
    let m = AffineTransform4x4::from_rows([
        [2.0, 1.0, 0.0, 5.0],
        [0.0, 3.0, -1.0, -2.0],
        [1.0, 0.0, 4.0, 7.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .unwrap();

    assert!((m.det3x3() - 23.0).abs() < 1e-12);
    assert!(!m.is_mirrored());
    assert!(!m.is_singular(SINGULAR_TOLERANCE));

    // Hand-computed inverse linear part = (1/23) * [[12, -4, -1], [-1, 8, 2], [-3, 1, 6]]
    // -L_inv * [5, -2, 7] = (-1/23) * [60 + 8 - 7, -5 - 16 + 14, -15 - 2 + 42]
    //                     = (-1/23) * [61, -7, 25]
    let expected_inv = AffineTransform4x4::from_rows([
        [12.0 / 23.0, -4.0 / 23.0, -1.0 / 23.0, -61.0 / 23.0],
        [-1.0 / 23.0, 8.0 / 23.0, 2.0 / 23.0, 7.0 / 23.0],
        [-3.0 / 23.0, 1.0 / 23.0, 6.0 / 23.0, -25.0 / 23.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .unwrap();

    let inv = m.inverse().unwrap();
    assert!(inv.approx_eq(&expected_inv, 1e-12));
    assert!(m
        .compose(&inv)
        .unwrap()
        .approx_eq(&AffineTransform4x4::IDENTITY, 1e-12));
    assert!(inv
        .compose(&m)
        .unwrap()
        .approx_eq(&AffineTransform4x4::IDENTITY, 1e-12));

    let p = [1.5, -2.5, 4.0];
    let mp = m.transform_point(p).unwrap();
    // [2*1.5 + (-2.5) + 5, 3*(-2.5) - 4 - 2, 1.5 + 16 + 7] = [5.5, -13.5, 24.5]
    assert!((mp[0] - 5.5).abs() < 1e-12);
    assert!((mp[1] - (-13.5)).abs() < 1e-12);
    assert!((mp[2] - 24.5).abs() < 1e-12);
    let round_trip = inv.transform_point(mp).unwrap();
    for i in 0..3 {
        assert!((round_trip[i] - p[i]).abs() < 1e-12);
    }

    let mv = m.transform_vector(p).unwrap();
    // Linear part only (no [5, -2, 7] translation): [0.5, -11.5, 17.5]
    assert!((mv[0] - 0.5).abs() < 1e-12);
    assert!((mv[1] - (-11.5)).abs() < 1e-12);
    assert!((mv[2] - 17.5).abs() < 1e-12);

    let flat = m.to_row_major();
    let rebuilt = AffineTransform4x4::from_row_major_slice(&flat).unwrap();
    assert!(rebuilt.bit_eq(&m));
    assert!(!rebuilt.bit_eq(&inv));
}

#[test]
fn transform_validation_rejects_bad_matrices_and_singular_inverses() {
    assert_eq!(
        AffineTransform4x4::from_rows([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 2.0],
        ]),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::from_rows([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 1e-6, 0.0, 1.0],
        ]),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::translation(f64::NAN, 0.0, 0.0),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::scale(1.0, f64::INFINITY, 1.0),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::rotation_x(f64::NAN),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::rotation_y(f64::INFINITY),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::rotation_z(f64::NEG_INFINITY),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::from_row_major_slice(&[1.0; 15]),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::IDENTITY.transform_point([f64::NAN, 0.0, 0.0]),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::IDENTITY.transform_vector([0.0, f64::INFINITY, 0.0]),
        Err(BlockError::InvalidTransform)
    );

    let singular = AffineTransform4x4::scale(2.0, 0.0, 3.0).unwrap();
    assert!(singular.is_singular(SINGULAR_TOLERANCE));
    assert_eq!(singular.inverse(), Err(BlockError::SingularTransform));

    let dependent = AffineTransform4x4::from_rows([
        [1.0, 2.0, 3.0, 0.0],
        [2.0, 4.0, 6.0, 0.0],
        [0.0, 1.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .unwrap();
    assert!(dependent.is_singular(SINGULAR_TOLERANCE));
    assert_eq!(dependent.inverse(), Err(BlockError::SingularTransform));
}

#[test]
fn householder_mirror_plane_and_determinant_sign_rules() {
    // Non-axis-aligned mirror plane normal [1, -2, 3], ||n||^2 = 14.
    let mirror = AffineTransform4x4::mirror_plane_through_origin([1.0, -2.0, 3.0]).unwrap();
    assert!((mirror.det3x3() - (-1.0)).abs() < 1e-12);
    assert!(mirror.is_mirrored());
    assert!(mirror
        .compose(&mirror)
        .unwrap()
        .approx_eq(&AffineTransform4x4::IDENTITY, 1e-12));

    // Normal vector is flipped; orthogonal vectors in the mirror plane are invariant.
    let flipped = mirror.transform_vector([1.0, -2.0, 3.0]).unwrap();
    assert!((flipped[0] + 1.0).abs() < 1e-12);
    assert!((flipped[1] - 2.0).abs() < 1e-12);
    assert!((flipped[2] + 3.0).abs() < 1e-12);

    let in_plane = [2.0, 1.0, 0.0]; // dot([1, -2, 3], [2, 1, 0]) == 0
    let kept = mirror.transform_vector(in_plane).unwrap();
    for i in 0..3 {
        assert!((kept[i] - in_plane[i]).abs() < 1e-12);
    }

    // Two reflections compose to a proper rotation (det = +1, not mirrored).
    let mirror2 = AffineTransform4x4::mirror_plane_through_origin([0.0, 3.0, 4.0]).unwrap();
    let double_mirror = mirror.compose(&mirror2).unwrap();
    assert!((double_mirror.det3x3() - 1.0).abs() < 1e-12);
    assert!(!double_mirror.is_mirrored());

    assert_eq!(
        AffineTransform4x4::mirror_plane_through_origin([0.0, 0.0, 0.0]),
        Err(BlockError::InvalidMirrorNormal)
    );
    assert_eq!(
        AffineTransform4x4::mirror_plane_through_origin([1e-14, 0.0, 0.0]),
        Err(BlockError::InvalidMirrorNormal)
    );
    assert_eq!(
        AffineTransform4x4::mirror_plane_through_origin([f64::NAN, 1.0, 0.0]),
        Err(BlockError::InvalidMirrorNormal)
    );

    assert!(is_mirrored_determinant(-1.0));
    assert!(is_mirrored_determinant(-1e-9));
    assert!(!is_mirrored_determinant(0.0));
    assert!(!is_mirrored_determinant(-0.0));
    assert!(!is_mirrored_determinant(1e-9));
    assert!(!is_mirrored_determinant(f64::NAN));
    assert!(!is_mirrored_determinant(f64::NEG_INFINITY));
}

#[test]
fn trs_decomposition_and_reset_scale_preserve_orientation_and_reflection_sign() {
    let t = AffineTransform4x4::translation(12.5, -7.0, 3.25).unwrap();
    let rx = AffineTransform4x4::rotation_x(0.8).unwrap();
    let ry = AffineTransform4x4::rotation_y(-0.35).unwrap();
    let rz = AffineTransform4x4::rotation_z(0.6).unwrap();
    let rot = rz.compose(&ry).unwrap().compose(&rx).unwrap();

    // Case 1: Uniformly scaled rotated + translated transform.
    let s_uni = AffineTransform4x4::scale(2.5, 2.5, 2.5).unwrap();
    let m_uni = t.compose(&rot).unwrap().compose(&s_uni).unwrap();
    let trs_uni = m_uni.decompose_trs().unwrap();
    assert!((trs_uni.translation[0] - 12.5).abs() < 1e-12);
    assert!((trs_uni.translation[1] - (-7.0)).abs() < 1e-12);
    assert!((trs_uni.translation[2] - 3.25).abs() < 1e-12);
    assert!(trs_uni.is_uniform_scale(SCALE_MATCH_TOLERANCE));
    assert!(!trs_uni.is_unit_scale(SINGULAR_TOLERANCE));
    assert!(!trs_uni.is_mirrored());
    assert!((trs_uni.det3x3 - 15.625).abs() < 1e-10);
    assert!(AffineTransform4x4::compose_trs(&trs_uni)
        .unwrap()
        .approx_eq(&m_uni, 1e-12));

    // NonUniform filter leaves uniform untouched; Uniform/All reset to unit scale.
    let uni_ignored = m_uni.reset_scale(ResetScaleMode::NonUniform).unwrap();
    assert!(uni_ignored.bit_eq(&m_uni));
    let expected_reset = t.compose(&rot).unwrap();
    let uni_reset = m_uni.reset_scale(ResetScaleMode::Uniform).unwrap();
    assert!(uni_reset.approx_eq(&expected_reset, 1e-12));
    assert!(m_uni
        .reset_scale(ResetScaleMode::All)
        .unwrap()
        .approx_eq(&expected_reset, 1e-12));

    // Case 2: Non-uniformly scaled transform.
    let s_nonuni = AffineTransform4x4::scale(2.0, 4.5, 0.5).unwrap();
    let m_nonuni = t.compose(&rot).unwrap().compose(&s_nonuni).unwrap();
    let trs_nonuni = m_nonuni.decompose_trs().unwrap();
    assert!(!trs_nonuni.is_uniform_scale(SCALE_MATCH_TOLERANCE));
    assert!(m_nonuni
        .reset_scale(ResetScaleMode::Uniform)
        .unwrap()
        .bit_eq(&m_nonuni));
    assert!(m_nonuni
        .reset_scale(ResetScaleMode::NonUniform)
        .unwrap()
        .approx_eq(&expected_reset, 1e-12));

    // Case 3: Mirrored + rotated + translated + uniformly scaled transform.
    let mirror = AffineTransform4x4::mirror_plane_through_origin([1.0, 2.0, -1.0]).unwrap();
    let m_mirrored = t
        .compose(&rot)
        .unwrap()
        .compose(&mirror)
        .unwrap()
        .compose(&AffineTransform4x4::scale(3.0, 3.0, 3.0).unwrap())
        .unwrap();
    assert!(m_mirrored.is_mirrored());
    assert!((m_mirrored.det3x3() - (-27.0)).abs() < 1e-10);
    let m_mirrored_reset = m_mirrored.reset_scale(ResetScaleMode::All).unwrap();
    let expected_mirrored_reset = t.compose(&rot).unwrap().compose(&mirror).unwrap();
    assert!(m_mirrored_reset.approx_eq(&expected_mirrored_reset, 1e-12));
    assert!(m_mirrored_reset.is_mirrored());
    assert!((m_mirrored_reset.det3x3() - (-1.0)).abs() < 1e-12);
    assert!(m_mirrored_reset
        .decompose_trs()
        .unwrap()
        .is_unit_scale(SINGULAR_TOLERANCE));

    // Case 4: Shear / non-orthogonal refusal and singular refusal.
    let sheared = AffineTransform4x4::from_rows([
        [1.0, 0.35, 0.0, 1.0],
        [0.0, 1.0, 0.0, 2.0],
        [0.0, 0.0, 1.0, 3.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .unwrap();
    assert_eq!(
        sheared.decompose_trs(),
        Err(BlockError::NonOrthogonalTransform)
    );
    assert_eq!(
        sheared.reset_scale(ResetScaleMode::All),
        Err(BlockError::NonOrthogonalTransform)
    );

    let zero_scale = AffineTransform4x4::scale(1.0, 0.0, 1.0).unwrap();
    assert_eq!(
        zero_scale.decompose_trs(),
        Err(BlockError::SingularTransform)
    );

    let bad_trs = TrsDecomposition {
        translation: [0.0, 0.0, 0.0],
        rotation: [[1.0, 0.5, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        scale: [1.0, 1.0, 1.0],
        det3x3: 1.0,
    };
    assert_eq!(
        AffineTransform4x4::compose_trs(&bad_trs),
        Err(BlockError::NonOrthogonalTransform)
    );
}

#[test]
fn names_folding_wildcards_and_natural_sort() {
    assert_eq!(
        normalize_definition_name("  Chair 01  "),
        Ok("Chair 01".to_string())
    );
    assert_eq!(normalize_definition_name(""), Err(BlockError::InvalidName));
    assert_eq!(
        normalize_definition_name("   \t\n "),
        Err(BlockError::InvalidName)
    );
    assert_eq!(
        normalize_definition_name("Chair\n01"),
        Err(BlockError::InvalidName)
    );
    assert_eq!(
        normalize_definition_name("Chair\0"),
        Err(BlockError::InvalidName)
    );
    let too_long = "a".repeat(MAX_BLOCK_NAME_BYTES + 1);
    assert_eq!(
        normalize_definition_name(&too_long),
        Err(BlockError::InvalidName)
    );
    let exact_max = "a".repeat(MAX_BLOCK_NAME_BYTES);
    assert!(normalize_definition_name(&exact_max).is_ok());

    assert_eq!(fold_definition_name("  Chair_A "), "chair_a");

    assert!(wildcard_match_case_insensitive("chair*", "Chair_01"));
    assert!(wildcard_match_case_insensitive("*CHAIR_?", "my_chair_A"));
    assert!(!wildcard_match_case_insensitive("*CHAIR_?", "my_chair_AB"));
    assert!(wildcard_match_case_insensitive("a*b*c", "AxxBcccC"));
    assert!(wildcard_match_case_insensitive("***", ""));
    // A literal `*` in the name must not swallow the pattern's wildcard.
    assert!(wildcard_match_case_insensitive("*b", "*xb"));
    assert!(wildcard_match_case_insensitive("*?", "*"));
    assert!(wildcard_match_case_insensitive("a*", "a*"));
    assert!(!wildcard_match_case_insensitive("?", ""));
    assert!(!wildcard_match_case_insensitive(
        "a*a*a*a*a*a*a*a*a*b",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaac"
    ));

    let mut names = vec![
        "Block 10", "Block 2", "Block 1", "block 02", "Block A", "Block-1",
    ];
    names.sort_by(|a, b| natural_cmp(a, b));
    assert_eq!(
        names,
        vec!["Block 1", "Block 2", "block 02", "Block 10", "Block A", "Block-1",]
    );
    assert_eq!(natural_cmp("A01", "A1"), Ordering::Less);
    assert_eq!(natural_cmp("A10", "a2"), Ordering::Greater);
    assert_eq!(natural_cmp("a2", "A10"), Ordering::Less);
    assert_eq!(natural_cmp("Chair", "Chair"), Ordering::Equal);
}

#[test]
fn table_definition_crud_case_folded_uniqueness_and_unique_cloning() {
    let mut table = BlockTable::new();
    table.add_definition(make_def(1, "  Chair  ")).unwrap();
    assert_eq!(table.definition_count(), 1);
    assert_eq!(table.definition(1).unwrap().name, "Chair");
    assert_eq!(table.definition_by_name("CHAIR").unwrap().id, 1);

    // Duplicate ID and case-folded duplicate name are refused.
    assert_eq!(
        table.add_definition(make_def(1, "Table")),
        Err(BlockError::DuplicateId)
    );
    assert_eq!(
        table.add_definition(make_def(2, "chair")),
        Err(BlockError::DuplicateName)
    );
    assert_eq!(
        table.add_definition(make_def(0, "Table")),
        Err(BlockError::NilId)
    );

    // Case-only rename on same definition succeeds; collision with another definition fails.
    table.add_definition(make_def(2, "Table")).unwrap();
    assert_eq!(table.rename_definition(1, "CHAIR").unwrap(), "CHAIR");
    assert_eq!(table.definition_by_name("chair").unwrap().id, 1);
    assert_eq!(
        table.rename_definition(2, "chair"),
        Err(BlockError::DuplicateName)
    );

    // Update metadata and check base_point/text bounds.
    table
        .update_definition_metadata(
            1,
            "Armchair".to_string(),
            "https://example.invalid/chair".to_string(),
            "Spec".to_string(),
            [1.0, 2.0, 3.0],
            BlockLinkMode::EmbeddedAndLinked,
            Some("parts/chair.3dm".to_string()),
        )
        .unwrap();
    let d1 = table.definition(1).unwrap();
    assert_eq!(d1.description, "Armchair");
    assert_eq!(d1.link_mode, BlockLinkMode::EmbeddedAndLinked);
    assert_eq!(d1.base_point, [1.0, 2.0, 3.0]);

    let oversized_desc = "x".repeat(MAX_BLOCK_DESCRIPTION_BYTES + 1);
    assert_eq!(
        table.update_definition_metadata(
            1,
            oversized_desc,
            String::new(),
            String::new(),
            [0.0, 0.0, 0.0],
            BlockLinkMode::Embedded,
            None,
        ),
        Err(BlockError::CapacityExceeded)
    );

    // Unique name generation and cloning.
    assert_eq!(table.next_unique_definition_name("Sofa").unwrap(), "Sofa");
    assert_eq!(
        table.next_unique_definition_name("chair").unwrap(),
        "chair_1"
    );
    let clone1 = table.clone_definition_unique(1, None).unwrap();
    assert_eq!(table.definition(clone1).unwrap().name, "CHAIR_1");
    let clone2 = table.clone_definition_unique(1, Some("CHAIR")).unwrap();
    assert_eq!(table.definition(clone2).unwrap().name, "CHAIR_2");
    let clone3 = table
        .clone_definition_unique(1, Some("CustomClone"))
        .unwrap();
    assert_eq!(table.definition(clone3).unwrap().name, "CustomClone");

    // UTF-8 max-byte name cloning truncates cleanly on char boundaries.
    let utf8_max = "é".repeat(MAX_BLOCK_NAME_BYTES / 2); // 256 bytes
    assert_eq!(utf8_max.len(), MAX_BLOCK_NAME_BYTES);
    table.add_definition(make_def(50, &utf8_max)).unwrap();
    let utf8_clone = table.clone_definition_unique(50, None).unwrap();
    let cloned_name = &table.definition(utf8_clone).unwrap().name;
    assert!(cloned_name.len() <= MAX_BLOCK_NAME_BYTES);
    assert!(cloned_name.ends_with("_1"));
}

#[test]
fn cycles_nesting_depth_diamond_dags_and_in_use_removal() {
    let mut table = BlockTable::new();
    table.add_definition(make_def(1, "Bolt")).unwrap();
    table.add_definition(make_def(2, "Bracket")).unwrap();
    table.add_definition(make_def(3, "Assembly")).unwrap();

    // Self-cycle refused on add and on member update.
    let mut self_nested = make_def(99, "SelfRef");
    self_nested.members.push(BlockMember {
        id: 9902,
        layer_id: 1,
        kind: BlockMemberKind::NestedInstance {
            instance_id: 9902,
            definition_id: 99,
            transform: AffineTransform4x4::IDENTITY,
        },
    });
    assert_eq!(
        table.add_definition(self_nested),
        Err(BlockError::CycleDetected)
    );
    assert_eq!(table.would_create_cycle(1, 1), Ok(true));

    // Build Assembly (3) -> Bracket (2) -> Bolt (1).
    let bracket_members = vec![BlockMember {
        id: 201,
        layer_id: 1,
        kind: BlockMemberKind::NestedInstance {
            instance_id: 201,
            definition_id: 1,
            transform: AffineTransform4x4::translation(1.0, 0.0, 0.0).unwrap(),
        },
    }];
    table
        .set_definition_members(2, bracket_members.clone())
        .unwrap();

    let assembly_members = vec![
        BlockMember {
            id: 301,
            layer_id: 1,
            kind: BlockMemberKind::NestedInstance {
                instance_id: 301,
                definition_id: 2,
                transform: AffineTransform4x4::IDENTITY,
            },
        },
        BlockMember {
            id: 302,
            layer_id: 1,
            kind: BlockMemberKind::NestedInstance {
                instance_id: 302,
                definition_id: 1,
                transform: AffineTransform4x4::translation(0.0, 5.0, 0.0).unwrap(),
            },
        },
    ];
    table.set_definition_members(3, assembly_members).unwrap();

    // Transitive cycle Bolt (1) -> Assembly (3) -> Bracket (2) -> Bolt (1) must be detected.
    assert_eq!(table.would_create_cycle(1, 3), Ok(true));
    assert_eq!(table.would_create_cycle(3, 1), Ok(false));
    let original_bolt_members = table.definition(1).unwrap().members.clone();
    assert_eq!(
        table.set_definition_members(
            1,
            vec![BlockMember {
                id: 109,
                layer_id: 1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: 109,
                    definition_id: 3,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        ),
        Err(BlockError::CycleDetected)
    );
    // Atomic refusal: Bolt's members were not modified.
    assert_eq!(table.definition(1).unwrap().members, original_bolt_members);

    // Diamond parent/child queries and use counts.
    assert_eq!(table.nested_parent_definitions(1), vec![2, 3]);
    assert_eq!(table.nested_child_definitions(3), vec![1, 2]);
    assert_eq!(table.nested_use_count(1), 2);
    assert_eq!(table.top_level_use_count(1), 0);
    assert_eq!(table.total_use_count(1), 2);

    // Bolt (1) cannot be removed while Bracket/Assembly nest it.
    assert_eq!(table.remove_definition(1), Err(BlockError::DefinitionInUse));

    // Top-level instance blocks removing Assembly (3) until removed.
    table
        .add_instance(make_instance(
            500,
            3,
            1,
            ObjectState::Normal,
            AffineTransform4x4::IDENTITY,
        ))
        .unwrap();
    assert_eq!(table.top_level_use_count(3), 1);
    assert_eq!(table.remove_definition(3), Err(BlockError::DefinitionInUse));
    table.remove_instance(500).unwrap();
    table.remove_definition(3).unwrap();
    assert_eq!(table.nested_use_count(1), 1);
    table.set_definition_members(2, vec![]).unwrap();
    assert_eq!(table.total_use_count(1), 0);
    table.remove_definition(1).unwrap();
    table.remove_definition(2).unwrap();
    assert_eq!(table.definition_count(), 0);

    // Nesting depth cap: MAX_NESTING_DEPTH edges (64 edges = 65 definitions) allowed; 65th refused.
    let mut depth_table = BlockTable::new();
    depth_table.add_definition(make_def(1, "D0")).unwrap();
    for step in 1..=MAX_NESTING_DEPTH {
        let id = (step as u64) + 1;
        let mut def = make_def(id, &format!("D{step}"));
        def.members = vec![BlockMember {
            id: id * 10,
            layer_id: 1,
            kind: BlockMemberKind::NestedInstance {
                instance_id: id * 10,
                definition_id: id - 1,
                transform: AffineTransform4x4::IDENTITY,
            },
        }];
        depth_table.add_definition(def).unwrap();
    }

    // Adding one more at the top (depth 65) fails.
    let too_deep_id = (MAX_NESTING_DEPTH as u64) + 2;
    let mut too_deep = make_def(too_deep_id, "TooDeep");
    too_deep.members = vec![BlockMember {
        id: 999_001,
        layer_id: 1,
        kind: BlockMemberKind::NestedInstance {
            instance_id: 999_001,
            definition_id: too_deep_id - 1,
            transform: AffineTransform4x4::IDENTITY,
        },
    }];
    assert_eq!(
        depth_table.add_definition(too_deep),
        Err(BlockError::NestingDepthExceeded)
    );

    // Extending the leaf (D0) at the bottom also triggers NestingDepthExceeded.
    depth_table.add_definition(make_def(500, "Leaf")).unwrap();
    assert_eq!(
        depth_table.set_definition_members(
            1,
            vec![BlockMember {
                id: 999_002,
                layer_id: 1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: 999_002,
                    definition_id: 500,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        ),
        Err(BlockError::NestingDepthExceeded)
    );
}

#[test]
fn selection_queries_instance_mutations_non_instances_and_member_guards() {
    let mut table = BlockTable::new();
    table.add_definition(make_def(1, "Bolt_Hex")).unwrap();
    table.add_definition(make_def(2, "Bolt_Cap")).unwrap();
    table.add_definition(make_def(3, "Nut_Hex")).unwrap();

    let mirror = AffineTransform4x4::mirror_plane_through_origin([1.0, 1.0, 0.0]).unwrap();
    let scaled_uni = AffineTransform4x4::scale(2.0, 2.0, 2.0).unwrap();
    let scaled_nonuni = AffineTransform4x4::scale(2.0, 3.0, 1.0).unwrap();

    table
        .add_instance(make_instance(10, 1, 100, ObjectState::Normal, mirror))
        .unwrap();
    table
        .add_instance(make_instance(11, 2, 100, ObjectState::Hidden, mirror))
        .unwrap();
    table
        .add_instance(make_instance(12, 3, 200, ObjectState::Locked, mirror))
        .unwrap();
    table
        .add_instance(make_instance(13, 1, 200, ObjectState::Normal, scaled_uni))
        .unwrap();
    table
        .add_instance(make_instance(
            14,
            2,
            100,
            ObjectState::Normal,
            scaled_nonuni,
        ))
        .unwrap();

    table
        .add_non_instance(NonInstanceObject {
            id: 20,
            layer_id: 100,
            state: ObjectState::Normal,
            kind: MemberGeometryKind::Curve,
        })
        .unwrap();
    assert!(table.is_non_instance(20));
    assert_eq!(
        table.non_instance(20).unwrap().kind,
        MemberGeometryKind::Curve
    );
    assert_eq!(table.instance_count(), 5);
    assert_eq!(table.object_count(), 6);

    // Duplicate ID across instance and non-instance spaces is refused.
    assert_eq!(
        table.add_instance(make_instance(
            20,
            1,
            100,
            ObjectState::Normal,
            AffineTransform4x4::IDENTITY
        )),
        Err(BlockError::DuplicateId)
    );
    assert_eq!(
        table.add_non_instance(NonInstanceObject {
            id: 10,
            layer_id: 100,
            state: ObjectState::Normal,
            kind: MemberGeometryKind::Point,
        }),
        Err(BlockError::DuplicateId)
    );

    // Selectable queries exclude Hidden (11) and Locked (12).
    assert_eq!(table.selectable_instance_ids(), vec![10, 13, 14]);
    assert_eq!(
        table
            .selectable_instances()
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![10, 13, 14]
    );
    assert_eq!(
        table
            .selectable_instances_on_layer(100)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![10, 14]
    );
    assert_eq!(
        table
            .instances_for_definition(2)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![11, 14]
    );
    assert_eq!(
        table
            .selectable_instances_for_definition(2)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![14]
    );

    // Mirrored queries: 10, 11, 12 are mirrored, but only 10 is selectable.
    assert_eq!(
        table
            .mirrored_instances()
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![10, 11, 12]
    );
    assert_eq!(
        table
            .selectable_mirrored_instances()
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![10]
    );

    // Wildcard name selection is case-insensitive, selectable-only, and deduplicates overlapping patterns.
    assert_eq!(
        table
            .select_instances_by_names(&["bolt_*", "*_hex"])
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![10, 13, 14]
    );
    assert!(table.select_instances_by_names(&["", "   "]).is_empty());

    // Instance state, definition, transform, and scale reset mutations.
    table.set_instance_state(11, ObjectState::Normal).unwrap();
    assert_eq!(table.selectable_instance_ids(), vec![10, 11, 13, 14]);
    table.set_instance_definition(14, 3).unwrap();
    assert_eq!(table.instance(14).unwrap().definition_id, 3);
    table
        .set_instance_transform(14, AffineTransform4x4::scale(2.0, 3.0, 4.0).unwrap())
        .unwrap();
    assert_eq!(
        table.reset_instance_scale(14, ResetScaleMode::Uniform),
        Ok(false)
    );
    assert_eq!(
        table.reset_instance_scale(14, ResetScaleMode::NonUniform),
        Ok(true)
    );
    assert_eq!(
        table.reset_instance_scale(14, ResetScaleMode::All),
        Ok(false)
    );
    assert_eq!(
        table.reset_instance_scale(13, ResetScaleMode::Uniform),
        Ok(true)
    );
    assert!(table
        .instance(13)
        .unwrap()
        .transform
        .approx_eq(&AffineTransform4x4::IDENTITY, 1e-12));

    table.remove_non_instance(20).unwrap();
    assert!(!table.is_non_instance(20));

    // Member & ID guards.
    let mut dup_member_def = make_def(70, "DupMembers");
    dup_member_def.members.push(dup_member_def.members[0]);
    assert_eq!(
        table.add_definition(dup_member_def),
        Err(BlockError::DuplicateId)
    );

    let too_many_members: Vec<BlockMember> = (1..=(MAX_BLOCK_MEMBERS as u64 + 1))
        .map(|i| BlockMember {
            id: i,
            layer_id: 1,
            kind: BlockMemberKind::Geometry {
                object_id: i,
                kind: MemberGeometryKind::Point,
            },
        })
        .collect();
    let mut over_cap_def = make_def(71, "OverCap");
    over_cap_def.members = too_many_members;
    assert_eq!(
        table.add_definition(over_cap_def),
        Err(BlockError::CapacityExceeded)
    );
}

#[test]
fn nil_ids_missing_entities_error_display_and_metadata_guards() {
    let mut table = BlockTable::new();
    table.add_definition(make_def(1, "Base")).unwrap();
    table
        .add_instance(make_instance(
            10,
            1,
            1,
            ObjectState::Normal,
            AffineTransform4x4::IDENTITY,
        ))
        .unwrap();

    // Nil IDs are rejected everywhere.
    assert_eq!(table.rename_definition(NIL_ID, "X"), Err(BlockError::NilId));
    assert_eq!(
        table.set_definition_members(NIL_ID, vec![]),
        Err(BlockError::NilId)
    );
    assert_eq!(table.remove_definition(NIL_ID), Err(BlockError::NilId));
    assert_eq!(table.remove_instance(NIL_ID), Err(BlockError::NilId));
    assert_eq!(table.remove_non_instance(NIL_ID), Err(BlockError::NilId));
    assert_eq!(
        table.set_instance_transform(NIL_ID, AffineTransform4x4::IDENTITY),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.set_instance_definition(NIL_ID, 1),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.set_instance_definition(10, NIL_ID),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.set_instance_state(NIL_ID, ObjectState::Hidden),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.clone_definition_unique(NIL_ID, None),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.reset_instance_scale(NIL_ID, ResetScaleMode::All),
        Err(BlockError::NilId)
    );
    assert_eq!(table.would_create_cycle(NIL_ID, 1), Err(BlockError::NilId));
    assert_eq!(table.would_create_cycle(1, NIL_ID), Err(BlockError::NilId));

    let mut bad_inst = make_instance(0, 1, 1, ObjectState::Normal, AffineTransform4x4::IDENTITY);
    assert_eq!(table.add_instance(bad_inst.clone()), Err(BlockError::NilId));
    bad_inst.id = 11;
    bad_inst.layer_id = NIL_ID;
    assert_eq!(table.add_instance(bad_inst.clone()), Err(BlockError::NilId));
    bad_inst.layer_id = 1;
    bad_inst.group_ids = vec![NIL_ID];
    assert_eq!(table.add_instance(bad_inst), Err(BlockError::NilId));

    assert_eq!(
        table.add_non_instance(NonInstanceObject {
            id: NIL_ID,
            layer_id: 1,
            state: ObjectState::Normal,
            kind: MemberGeometryKind::Mesh,
        }),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.add_non_instance(NonInstanceObject {
            id: 99,
            layer_id: NIL_ID,
            state: ObjectState::Normal,
            kind: MemberGeometryKind::SubD,
        }),
        Err(BlockError::NilId)
    );

    // Nil member IDs & missing target definitions.
    assert_eq!(
        table.set_definition_members(
            1,
            vec![BlockMember {
                id: NIL_ID,
                layer_id: 1,
                kind: BlockMemberKind::Geometry {
                    object_id: 5,
                    kind: MemberGeometryKind::Annotation,
                },
            }],
        ),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.set_definition_members(
            1,
            vec![BlockMember {
                id: 5,
                layer_id: 1,
                kind: BlockMemberKind::Geometry {
                    object_id: NIL_ID,
                    kind: MemberGeometryKind::Surface,
                },
            }],
        ),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.set_definition_members(
            1,
            vec![BlockMember {
                id: 5,
                layer_id: 1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: 6,
                    definition_id: 999,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        ),
        Err(BlockError::DefinitionNotFound)
    );

    // Missing entity lookups & updates.
    assert_eq!(
        table.rename_definition(999, "Y"),
        Err(BlockError::DefinitionNotFound)
    );
    assert_eq!(
        table.remove_definition(999),
        Err(BlockError::DefinitionNotFound)
    );
    assert_eq!(
        table.clone_definition_unique(999, None),
        Err(BlockError::DefinitionNotFound)
    );
    assert_eq!(
        table.set_instance_definition(10, 999),
        Err(BlockError::DefinitionNotFound)
    );
    assert_eq!(
        table.set_instance_definition(999, 1),
        Err(BlockError::InstanceNotFound)
    );
    assert_eq!(
        table.set_instance_transform(999, AffineTransform4x4::IDENTITY),
        Err(BlockError::InstanceNotFound)
    );
    assert_eq!(
        table.set_instance_state(999, ObjectState::Locked),
        Err(BlockError::InstanceNotFound)
    );
    assert_eq!(
        table.remove_instance(999),
        Err(BlockError::InstanceNotFound)
    );
    assert_eq!(
        table.remove_non_instance(999),
        Err(BlockError::InstanceNotFound)
    );
    assert_eq!(
        table.reset_instance_scale(999, ResetScaleMode::All),
        Err(BlockError::InstanceNotFound)
    );

    // Invalid base_point and NUL in metadata.
    assert_eq!(
        table.update_definition_metadata(
            1,
            "ok".to_string(),
            String::new(),
            String::new(),
            [f64::NAN, 0.0, 0.0],
            BlockLinkMode::Linked,
            Some("part.3dm".to_string()),
        ),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        table.update_definition_metadata(
            1,
            "bad\0desc".to_string(),
            String::new(),
            String::new(),
            [0.0, 0.0, 0.0],
            BlockLinkMode::Linked,
            None,
        ),
        Err(BlockError::InvalidName)
    );

    // Display formatting for all BlockError variants is non-empty.
    let all_errors = [
        BlockError::NilId,
        BlockError::InvalidName,
        BlockError::DuplicateName,
        BlockError::DuplicateId,
        BlockError::DefinitionNotFound,
        BlockError::InstanceNotFound,
        BlockError::DefinitionInUse,
        BlockError::CycleDetected,
        BlockError::NestingDepthExceeded,
        BlockError::CapacityExceeded,
        BlockError::InvalidTransform,
        BlockError::SingularTransform,
        BlockError::NonOrthogonalTransform,
        BlockError::InvalidMirrorNormal,
    ];
    for err in all_errors {
        assert!(!err.to_string().is_empty());
    }
}

#[test]
fn adversarial_guard_coverage() {
    let mut table = BlockTable::new();
    table.add_definition(make_def(1, "Alpha")).unwrap();
    table
        .add_instance(make_instance(
            10,
            1,
            1,
            ObjectState::Normal,
            AffineTransform4x4::IDENTITY,
        ))
        .unwrap();

    // 1. update_definition_metadata: NIL_ID, missing definition, oversized & NUL url / url_description / link_path.
    assert_eq!(
        table.update_definition_metadata(
            NIL_ID,
            String::new(),
            String::new(),
            String::new(),
            [0.0, 0.0, 0.0],
            BlockLinkMode::Embedded,
            None,
        ),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.update_definition_metadata(
            999,
            String::new(),
            String::new(),
            String::new(),
            [0.0, 0.0, 0.0],
            BlockLinkMode::Embedded,
            None,
        ),
        Err(BlockError::DefinitionNotFound)
    );
    let oversized = "x".repeat(MAX_BLOCK_DESCRIPTION_BYTES + 1);
    assert_eq!(
        table.update_definition_metadata(
            1,
            String::new(),
            oversized.clone(),
            String::new(),
            [0.0, 0.0, 0.0],
            BlockLinkMode::Embedded,
            None,
        ),
        Err(BlockError::CapacityExceeded)
    );
    assert_eq!(
        table.update_definition_metadata(
            1,
            String::new(),
            "https://bad\0url".to_string(),
            String::new(),
            [0.0, 0.0, 0.0],
            BlockLinkMode::Embedded,
            None,
        ),
        Err(BlockError::InvalidName)
    );
    assert_eq!(
        table.update_definition_metadata(
            1,
            String::new(),
            String::new(),
            oversized.clone(),
            [0.0, 0.0, 0.0],
            BlockLinkMode::Embedded,
            None,
        ),
        Err(BlockError::CapacityExceeded)
    );
    assert_eq!(
        table.update_definition_metadata(
            1,
            String::new(),
            String::new(),
            "bad\0urldesc".to_string(),
            [0.0, 0.0, 0.0],
            BlockLinkMode::Embedded,
            None,
        ),
        Err(BlockError::InvalidName)
    );
    assert_eq!(
        table.update_definition_metadata(
            1,
            String::new(),
            String::new(),
            String::new(),
            [0.0, 0.0, 0.0],
            BlockLinkMode::Linked,
            Some(oversized),
        ),
        Err(BlockError::CapacityExceeded)
    );
    assert_eq!(
        table.update_definition_metadata(
            1,
            String::new(),
            String::new(),
            String::new(),
            [0.0, 0.0, 0.0],
            BlockLinkMode::Linked,
            Some("bad\0path.3dm".to_string()),
        ),
        Err(BlockError::InvalidName)
    );

    // 2. set_definition_members: missing definition ID.
    assert_eq!(
        table.set_definition_members(999, vec![]),
        Err(BlockError::DefinitionNotFound)
    );

    // 3. add_instance: NIL_ID definition_id, missing definition_id, invalid transform, oversized group_ids.
    let bad_matrix = AffineTransform4x4 {
        rows: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 2.0],
        ],
    };
    let nan_matrix = AffineTransform4x4 {
        rows: [
            [f64::NAN, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };
    assert_eq!(
        table.add_instance(make_instance(
            11,
            NIL_ID,
            1,
            ObjectState::Normal,
            AffineTransform4x4::IDENTITY
        )),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.add_instance(make_instance(
            11,
            999,
            1,
            ObjectState::Normal,
            AffineTransform4x4::IDENTITY
        )),
        Err(BlockError::DefinitionNotFound)
    );
    assert_eq!(
        table.add_instance(make_instance(11, 1, 1, ObjectState::Normal, bad_matrix)),
        Err(BlockError::InvalidTransform)
    );
    let mut too_many_groups =
        make_instance(11, 1, 1, ObjectState::Normal, AffineTransform4x4::IDENTITY);
    too_many_groups.group_ids = vec![1; MAX_BLOCK_MEMBERS + 1];
    assert_eq!(
        table.add_instance(too_many_groups),
        Err(BlockError::CapacityExceeded)
    );

    // 4. set_instance_transform: invalid transforms (NaN and non-affine bottom row).
    assert_eq!(
        table.set_instance_transform(10, bad_matrix),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        table.set_instance_transform(10, nan_matrix),
        Err(BlockError::InvalidTransform)
    );

    // 5. validate_members_for_definition: member.layer_id == NIL_ID, nested instance_id == NIL_ID,
    //    nested definition_id == NIL_ID, nested invalid transform.
    table.add_definition(make_def(2, "Beta")).unwrap();
    assert_eq!(
        table.set_definition_members(
            2,
            vec![BlockMember {
                id: 201,
                layer_id: NIL_ID,
                kind: BlockMemberKind::Geometry {
                    object_id: 201,
                    kind: MemberGeometryKind::Curve,
                },
            }],
        ),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.set_definition_members(
            2,
            vec![BlockMember {
                id: 202,
                layer_id: 1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: NIL_ID,
                    definition_id: 1,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        ),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.set_definition_members(
            2,
            vec![BlockMember {
                id: 203,
                layer_id: 1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: 203,
                    definition_id: NIL_ID,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        ),
        Err(BlockError::NilId)
    );
    assert_eq!(
        table.set_definition_members(
            2,
            vec![BlockMember {
                id: 204,
                layer_id: 1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: 204,
                    definition_id: 1,
                    transform: bad_matrix,
                },
            }],
        ),
        Err(BlockError::InvalidTransform)
    );

    // 6. decompose_trs determinant guard: column norms 1e-5 > SINGULAR_TOLERANCE (1e-12),
    //    while det3x3 = 1e-15 <= SINGULAR_TOLERANCE.
    let tiny_uniform = AffineTransform4x4::scale(1e-5, 1e-5, 1e-5).unwrap();
    assert_eq!(
        tiny_uniform.decompose_trs(),
        Err(BlockError::SingularTransform)
    );

    // 7. compose_trs: non-finite translation/scale/rotation and near-zero scale.
    let identity_rot = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    assert_eq!(
        AffineTransform4x4::compose_trs(&TrsDecomposition {
            translation: [f64::NAN, 0.0, 0.0],
            rotation: identity_rot,
            scale: [1.0, 1.0, 1.0],
            det3x3: 1.0,
        }),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::compose_trs(&TrsDecomposition {
            translation: [0.0, f64::INFINITY, 0.0],
            rotation: identity_rot,
            scale: [1.0, 1.0, 1.0],
            det3x3: 1.0,
        }),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::compose_trs(&TrsDecomposition {
            translation: [0.0, 0.0, 0.0],
            rotation: identity_rot,
            scale: [1.0, f64::NEG_INFINITY, 1.0],
            det3x3: 1.0,
        }),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::compose_trs(&TrsDecomposition {
            translation: [0.0, 0.0, 0.0],
            rotation: [[1.0, 0.0, 0.0], [0.0, f64::NAN, 0.0], [0.0, 0.0, 1.0]],
            scale: [1.0, 1.0, 1.0],
            det3x3: 1.0,
        }),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        AffineTransform4x4::compose_trs(&TrsDecomposition {
            translation: [0.0, 0.0, 0.0],
            rotation: identity_rot,
            scale: [1e-13, 1.0, 1.0],
            det3x3: 1e-13,
        }),
        Err(BlockError::SingularTransform)
    );
    assert_eq!(
        AffineTransform4x4::compose_trs(&TrsDecomposition {
            translation: [0.0, 0.0, 0.0],
            rotation: identity_rot,
            scale: [1.0, -1e-13, 1.0],
            det3x3: -1e-13,
        }),
        Err(BlockError::SingularTransform)
    );

    // 8. Non-blocking guards: negative/NaN tolerances, overflow in transform_point/vector,
    //    direct add_definition/rename_definition invalid name & non-finite base_point.
    let unit_trs = AffineTransform4x4::IDENTITY.decompose_trs().unwrap();
    assert!(!unit_trs.is_uniform_scale(-1.0));
    assert!(!unit_trs.is_uniform_scale(f64::NAN));
    assert!(!unit_trs.is_unit_scale(-1.0));
    assert!(!unit_trs.is_unit_scale(f64::NAN));

    assert!(AffineTransform4x4::IDENTITY.is_singular(-1.0));
    assert!(AffineTransform4x4::IDENTITY.is_singular(f64::NAN));
    assert!(bad_matrix.is_singular(1e-6));
    assert!(!AffineTransform4x4::IDENTITY.approx_eq(&AffineTransform4x4::IDENTITY, -1.0));
    assert!(!AffineTransform4x4::IDENTITY.approx_eq(&AffineTransform4x4::IDENTITY, f64::NAN));
    assert!(!nan_matrix.approx_eq(&nan_matrix, 1e-6));

    let overflow_scale = AffineTransform4x4::scale(f64::MAX, 1.0, 1.0).unwrap();
    assert_eq!(
        overflow_scale.transform_point([2.0, 0.0, 0.0]),
        Err(BlockError::InvalidTransform)
    );
    assert_eq!(
        overflow_scale.transform_vector([2.0, 0.0, 0.0]),
        Err(BlockError::InvalidTransform)
    );

    assert_eq!(
        table.add_definition(make_def(3, "   ")),
        Err(BlockError::InvalidName)
    );
    assert_eq!(
        table.rename_definition(1, "bad\nname"),
        Err(BlockError::InvalidName)
    );
    let mut bad_bp = make_def(4, "BadBasePoint");
    bad_bp.base_point = [0.0, f64::INFINITY, 0.0];
    assert_eq!(
        table.add_definition(bad_bp),
        Err(BlockError::InvalidTransform)
    );
}
