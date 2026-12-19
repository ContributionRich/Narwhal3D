// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_document_core::blocks::{
    AffineTransform4x4, BlockDefId, BlockError, BlockTable, MirroredBlockMatch, ObjectId,
    ObjectMode,
};

fn id(tag: u8) -> [u8; 16] {
    [tag; 16]
}

const DEF_A: BlockDefId = [0xA0; 16];
const DEF_B: BlockDefId = [0xB0; 16];

#[test]
fn det_sign_cases_match_mirrored_semantics() {
    let mut table = BlockTable::new();
    table.insert_definition(DEF_A, "Widget").unwrap();

    // One mirror across YZ plane: det = -1 < 0 -> selected.
    let one_mirror = AffineTransform4x4::mirror_yz();
    assert_eq!(one_mirror.det3x3().unwrap(), -1.0);
    assert!(one_mirror.is_mirrored().unwrap());
    table
        .insert_instance(id(1), DEF_A, ObjectMode::Normal, one_mirror)
        .unwrap();

    // Two mirrors (YZ then XZ): det = +1 > 0 -> NOT selected.
    let two_mirrors = AffineTransform4x4::mirror_xz()
        .compose(&AffineTransform4x4::mirror_yz())
        .unwrap();
    assert_eq!(two_mirrors.det3x3().unwrap(), 1.0);
    assert!(!two_mirrors.is_mirrored().unwrap());
    table
        .insert_instance(id(2), DEF_A, ObjectMode::Normal, two_mirrors)
        .unwrap();

    // Scale (-1, -1, 1): det = +1 > 0 -> NOT selected.
    let scale_two_neg = AffineTransform4x4::scale(-1.0, -1.0, 1.0).unwrap();
    assert_eq!(scale_two_neg.det3x3().unwrap(), 1.0);
    assert!(!scale_two_neg.is_mirrored().unwrap());
    table
        .insert_instance(id(3), DEF_A, ObjectMode::Normal, scale_two_neg)
        .unwrap();

    // Scale (-1, 1, 1): det = -1 < 0 -> selected.
    let scale_one_neg = AffineTransform4x4::scale(-1.0, 1.0, 1.0).unwrap();
    assert_eq!(scale_one_neg.det3x3().unwrap(), -1.0);
    assert!(scale_one_neg.is_mirrored().unwrap());
    table
        .insert_instance(id(4), DEF_A, ObjectMode::Normal, scale_one_neg)
        .unwrap();

    // Scale (-1, -1, -1): det = -1 < 0 -> selected.
    let scale_three_neg = AffineTransform4x4::scale(-1.0, -1.0, -1.0).unwrap();
    assert_eq!(scale_three_neg.det3x3().unwrap(), -1.0);
    assert!(scale_three_neg.is_mirrored().unwrap());
    table
        .insert_instance(id(5), DEF_A, ObjectMode::Normal, scale_three_neg)
        .unwrap();

    // Singular matrix (det == 0.0): NOT selected.
    let singular_zero_row = AffineTransform4x4::scale(-1.0, 0.0, 1.0).unwrap();
    assert_eq!(singular_zero_row.det3x3().unwrap(), 0.0);
    assert!(!singular_zero_row.is_mirrored().unwrap());
    table
        .insert_instance(id(6), DEF_A, ObjectMode::Normal, singular_zero_row)
        .unwrap();

    let singular_rank_deficient = AffineTransform4x4::from_rows([
        [1.0, 2.0, 3.0, 10.0],
        [2.0, 4.0, 6.0, -5.0],
        [0.0, 0.0, 1.0, 3.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .unwrap();
    assert_eq!(singular_rank_deficient.det3x3().unwrap(), 0.0);
    assert!(!singular_rank_deficient.is_mirrored().unwrap());
    table
        .insert_instance(id(7), DEF_A, ObjectMode::Normal, singular_rank_deficient)
        .unwrap();

    // Arbitrary diagonal-plane mirror with translation: det = -1 < 0 -> selected.
    let oblique_mirror = AffineTransform4x4::translation(4.0, -2.0, 7.0)
        .unwrap()
        .compose(&AffineTransform4x4::mirror_plane_through_origin([1.0, 1.0, 0.0]).unwrap())
        .unwrap();
    assert!((oblique_mirror.det3x3().unwrap() + 1.0).abs() < 1e-12);
    assert!(oblique_mirror.is_mirrored().unwrap());
    table
        .insert_instance(id(8), DEF_A, ObjectMode::Normal, oblique_mirror)
        .unwrap();

    let matched = table.query_mirrored_instances().unwrap();
    let matched_ids: Vec<ObjectId> = matched.iter().map(|m| m.object_id).collect();
    assert_eq!(matched_ids, vec![id(1), id(4), id(5), id(8)]);
    assert_eq!(
        matched[0],
        MirroredBlockMatch {
            object_id: id(1),
            definition_id: DEF_A,
            determinant: -1.0,
        }
    );
}

#[test]
fn preserves_determinant_sign_under_product_cancellation() {
    // e = 2^-27: (1)(1 + 2e) - (1 + e)^2 = -2^-54 < 0, while naive f64 rounds (1 + e)^2 to 1 + 2e.
    let e = 2.0_f64.powi(-27);
    let near_cancellation = AffineTransform4x4::from_rows([
        [1.0, 1.0 + e, 0.0, 0.0],
        [1.0 + e, 1.0 + 2.0 * e, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .unwrap();
    let det = near_cancellation.det3x3().unwrap();
    assert_eq!(det, -(2.0_f64.powi(-54)));
    assert!(near_cancellation.is_mirrored().unwrap());

    // Truly singular matrix remains exact zero and is NOT mirrored.
    let singular = AffineTransform4x4::from_rows([
        [1.0, 1.0 + e, 0.0, 0.0],
        [2.0, 2.0 * (1.0 + e), 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .unwrap();
    assert_eq!(singular.det3x3().unwrap(), 0.0);
    assert!(!singular.is_mirrored().unwrap());

    let mut table = BlockTable::new();
    table.insert_definition(DEF_A, "Precision").unwrap();
    table
        .insert_instance(id(20), DEF_A, ObjectMode::Normal, near_cancellation)
        .unwrap();
    table
        .insert_instance(id(21), DEF_A, ObjectMode::Normal, singular)
        .unwrap();
    let matched = table.query_mirrored_instances().unwrap();
    assert_eq!(
        matched.iter().map(|m| m.object_id).collect::<Vec<_>>(),
        vec![id(20)]
    );
}

#[test]
fn hidden_locked_and_non_instance_objects_are_skipped() {
    let mut table = BlockTable::new();
    table.insert_definition(DEF_A, "Primary").unwrap();
    table.insert_definition(DEF_B, "Secondary").unwrap();

    let mirror = AffineTransform4x4::mirror_yz();
    table
        .insert_instance(id(10), DEF_A, ObjectMode::Normal, mirror)
        .unwrap();
    table
        .insert_instance(id(11), DEF_A, ObjectMode::Hidden, mirror)
        .unwrap();
    table
        .insert_instance(id(12), DEF_B, ObjectMode::Locked, mirror)
        .unwrap();
    table
        .insert_non_instance(id(13), ObjectMode::Normal)
        .unwrap();
    table
        .insert_instance(
            id(14),
            DEF_B,
            ObjectMode::Normal,
            AffineTransform4x4::IDENTITY,
        )
        .unwrap();
    table
        .insert_instance(
            id(15),
            DEF_B,
            ObjectMode::Normal,
            AffineTransform4x4::mirror_xy(),
        )
        .unwrap();

    assert_eq!(table.definition_count(), 2);
    assert_eq!(table.object_count(), 6);
    assert_eq!(table.instance_count(), 5);
    assert_eq!(table.referenced_definition_ids().len(), 2);

    let matched = table.query_mirrored_instances().unwrap();
    let ids: Vec<ObjectId> = matched.iter().map(|m| m.object_id).collect();
    assert_eq!(ids, vec![id(10), id(15)]);
}

#[test]
fn invalid_transforms_and_table_invariants_return_structured_errors() {
    assert_eq!(
        AffineTransform4x4::from_rows([
            [f64::NAN, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]),
        Err(BlockError::NonFiniteTransform)
    );
    assert_eq!(
        AffineTransform4x4::from_rows([
            [1.0, 0.0, 0.0, f64::INFINITY],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]),
        Err(BlockError::NonFiniteTransform)
    );
    assert_eq!(
        AffineTransform4x4::from_rows([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 1e-12, 1.0],
        ]),
        Err(BlockError::NonAffineBottomRow)
    );
    assert_eq!(
        AffineTransform4x4::from_rows([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 2.0],
        ]),
        Err(BlockError::NonAffineBottomRow)
    );
    assert_eq!(
        AffineTransform4x4::from_row_major_slice(&[1.0; 15]),
        Err(BlockError::NonAffineBottomRow)
    );

    let overflow = AffineTransform4x4::scale(1e200, 1e200, -1.0).unwrap();
    assert_eq!(overflow.det3x3(), Err(BlockError::DeterminantOverflow));
    assert_eq!(overflow.is_mirrored(), Err(BlockError::DeterminantOverflow));

    let mut table = BlockTable::new();
    assert_eq!(
        table.insert_definition([0u8; 16], "Nil"),
        Err(BlockError::NilIdentity)
    );
    assert_eq!(
        table.insert_definition(DEF_A, "   "),
        Err(BlockError::InvalidName)
    );
    table.insert_definition(DEF_A, "Valid").unwrap();
    assert_eq!(
        table.insert_definition(DEF_A, "Duplicate"),
        Err(BlockError::DuplicateDefinition(DEF_A))
    );
    assert_eq!(
        table.insert_instance(
            id(1),
            DEF_B,
            ObjectMode::Normal,
            AffineTransform4x4::IDENTITY
        ),
        Err(BlockError::MissingDefinition(DEF_B))
    );
    assert_eq!(
        table.insert_instance(id(1), DEF_A, ObjectMode::Normal, overflow),
        Err(BlockError::DeterminantOverflow)
    );
    assert_eq!(table.object_count(), 0);
}
