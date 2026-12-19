// SPDX-License-Identifier: GPL-3.0-or-later

//! Acceptance and refusal tests for `narwhal_document_core::blocks` (#991).

use narwhal_document_core::blocks::{
    BlockDefId, BlockDefinition, BlockErrorCode, BlockTable, DocumentObject,
    MemberGeometryDescriptor, MemberGeometryKind, NonInstanceKind, ObjectId, ObjectPayload,
    ObjectState, IDENTITY_TRANSFORM, NIL_ID,
};

fn id(tag: u8) -> [u8; 16] {
    [tag; 16]
}

fn transform_with_translation(tx: f64, ty: f64, tz: f64, scale: f64) -> [f64; 16] {
    [
        scale, 0.0, 0.0, tx, //
        0.0, scale, 0.0, ty, //
        0.0, 0.0, scale, tz, //
        0.0, 0.0, 0.0, 1.0, //
    ]
}

fn assert_transform_bits_eq(actual: &[f64; 16], expected: &[f64; 16]) {
    let actual_bits: Vec<u64> = actual.iter().map(|v| v.to_bits()).collect();
    let expected_bits: Vec<u64> = expected.iter().map(|v| v.to_bits()).collect();
    assert_eq!(actual_bits, expected_bits);
}

fn sample_members() -> Vec<MemberGeometryDescriptor> {
    vec![
        MemberGeometryDescriptor {
            member_id: id(0x51),
            kind: MemberGeometryKind::Solid,
            master_id: Some(id(0x81)),
            layer_index: 2,
            name: "Seat".into(),
            local_transform: transform_with_translation(0.0, 0.0, 0.45, 1.0),
        },
        MemberGeometryDescriptor {
            member_id: id(0x52),
            kind: MemberGeometryKind::Curve,
            master_id: Some(id(0x82)),
            layer_index: 3,
            name: "BackRail".into(),
            local_transform: IDENTITY_TRANSFORM,
        },
    ]
}

fn chair_def(def_id: BlockDefId, name: &str) -> BlockDefinition {
    BlockDefinition {
        id: def_id,
        name: name.into(),
        description: "Standard chair assembly".into(),
        base_point: [0.0, 0.0, 0.0],
        member_descriptors: sample_members(),
    }
}

fn instance_obj(
    obj_id: ObjectId,
    name: &str,
    def_id: BlockDefId,
    transform: [f64; 16],
    state: ObjectState,
) -> DocumentObject {
    DocumentObject {
        id: obj_id,
        name: name.into(),
        state,
        payload: ObjectPayload::BlockInstance {
            definition_id: def_id,
            transform,
        },
    }
}

fn seeded_chair_table() -> BlockTable {
    let mut table = BlockTable::new();
    table
        .insert_definition(chair_def(id(0x10), "Chair"))
        .unwrap();
    table
        .insert_object(instance_obj(
            id(0x01),
            "chair_a",
            id(0x10),
            transform_with_translation(10.0, 0.0, 0.0, 1.0),
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .insert_object(instance_obj(
            id(0x02),
            "chair_b",
            id(0x10),
            transform_with_translation(20.0, 5.0, -1.25, 2.0),
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .insert_object(instance_obj(
            id(0x03),
            "chair_c",
            id(0x10),
            transform_with_translation(-3.5, 4.0, 0.0, 0.5),
            ObjectState::Normal,
        ))
        .unwrap();
    table
}

#[test]
fn create_unique_block_splits_selected_instances_and_preserves_descriptors_and_transforms() {
    let mut table = seeded_chair_table();
    assert_eq!(table.definition_use_count(id(0x10)), 3);
    let rev_before = table.revision();

    let t_a = transform_with_translation(10.0, 0.0, 0.0, 1.0);
    let t_c = transform_with_translation(-3.5, 4.0, 0.0, 0.5);

    let result = table
        .create_unique_block(&[id(0x01), id(0x03)], id(0x11), None)
        .expect("create_unique_block should succeed");

    assert_eq!(result.source_definition_id, id(0x10));
    assert_eq!(result.new_definition_id, id(0x11));
    assert_eq!(result.new_definition_name, "Chair 01");
    assert_eq!(result.retargeted_instance_ids, vec![id(0x01), id(0x03)]);
    assert_eq!(result.source_remaining_use_count, 1);
    assert_eq!(result.new_use_count, 2);

    // Original use count dropped by N = 2; new copy use count equals N = 2.
    assert_eq!(table.definition_use_count(id(0x10)), 1);
    assert_eq!(table.definition_use_count(id(0x11)), 2);

    // Member geometry descriptors and analytic master references are identical.
    let orig_def = table.definition(id(0x10)).unwrap();
    let copy_def = table.definition(id(0x11)).unwrap();
    assert_eq!(copy_def.description, orig_def.description);
    assert_eq!(copy_def.base_point, orig_def.base_point);
    assert_eq!(copy_def.member_descriptors, orig_def.member_descriptors);

    // Instance IDs and transforms remain bit-for-bit unchanged; unselected instance untouched.
    for (inst_id, expected_def, expected_transform) in [
        (id(0x01), id(0x11), t_a),
        (
            id(0x02),
            id(0x10),
            transform_with_translation(20.0, 5.0, -1.25, 2.0),
        ),
        (id(0x03), id(0x11), t_c),
    ] {
        let obj = table.object(inst_id).unwrap();
        assert_eq!(obj.id, inst_id);
        match &obj.payload {
            ObjectPayload::BlockInstance {
                definition_id,
                transform,
            } => {
                assert_eq!(*definition_id, expected_def);
                assert_transform_bits_eq(transform, &expected_transform);
            }
            other => panic!("expected BlockInstance, got {other:?}"),
        }
    }

    // One Undo step recorded; revision advanced by 1.
    assert_eq!(table.undo_len(), 1);
    assert_eq!(table.redo_len(), 0);
    assert_eq!(table.revision(), rev_before + 1);

    // Single Undo restores everything cleanly.
    table.undo().expect("undo should succeed");
    assert_eq!(table.definition_use_count(id(0x10)), 3);
    assert_eq!(table.definition_use_count(id(0x11)), 0);
    assert!(table.definition(id(0x11)).is_none());
    assert_eq!(table.undo_len(), 0);
    assert_eq!(table.redo_len(), 1);

    // Redo reapplies in one step.
    table.redo().expect("redo should succeed");
    assert_eq!(table.definition_use_count(id(0x10)), 1);
    assert_eq!(table.definition_use_count(id(0x11)), 2);
    assert_eq!(table.definition(id(0x11)).unwrap().name, "Chair 01");
}

#[test]
fn unique_name_avoids_collisions_case_insensitively() {
    let mut table = seeded_chair_table();
    // Insert "chair 01" (different case) and "Chair 02" beforehand.
    table
        .insert_definition(chair_def(id(0x12), "chair 01"))
        .unwrap();
    table
        .insert_definition(chair_def(id(0x13), "CHAIR 02"))
        .unwrap();

    let result = table
        .create_unique_block(&[id(0x01)], id(0x14), None)
        .expect("should skip Chair 01 and Chair 02");
    assert_eq!(result.new_definition_name, "Chair 03");
    assert_eq!(table.definition(id(0x14)).unwrap().name, "Chair 03");

    // A fresh table with only "Chair 01" existing yields "Chair 02".
    let mut table2 = seeded_chair_table();
    table2
        .insert_definition(chair_def(id(0x15), "Chair 01"))
        .unwrap();
    let result2 = table2
        .create_unique_block(&[id(0x02)], id(0x16), None)
        .expect("should produce Chair 02");
    assert_eq!(result2.new_definition_name, "Chair 02");
}

#[test]
fn mixed_definitions_selection_is_refused_without_mutation() {
    let mut table = seeded_chair_table();
    table
        .insert_definition(chair_def(id(0x20), "Table"))
        .unwrap();
    table
        .insert_object(instance_obj(
            id(0x04),
            "table_a",
            id(0x20),
            IDENTITY_TRANSFORM,
            ObjectState::Normal,
        ))
        .unwrap();

    let snapshot = table.clone();
    let err = table
        .create_unique_block(&[id(0x01), id(0x04)], id(0x21), None)
        .expect_err("mixed definitions must be refused");

    assert_eq!(err.code, BlockErrorCode::MixedDefinitions);
    assert_eq!(table, snapshot);
    assert_eq!(table.undo_len(), 0);
}

#[test]
fn non_instance_empty_locked_and_unknown_definition_are_refused_cleanly() {
    let mut table = seeded_chair_table();
    // Non-instance object.
    table
        .insert_object(DocumentObject {
            id: id(0x05),
            name: "curve_a".into(),
            state: ObjectState::Normal,
            payload: ObjectPayload::NonInstance {
                kind: NonInstanceKind::Curve,
            },
        })
        .unwrap();
    // Locked block instance.
    table
        .insert_object(instance_obj(
            id(0x06),
            "locked_chair",
            id(0x10),
            IDENTITY_TRANSFORM,
            ObjectState::Locked,
        ))
        .unwrap();
    // Instance pointing to unknown definition.
    table
        .insert_object(instance_obj(
            id(0x07),
            "orphan_inst",
            id(0x99),
            IDENTITY_TRANSFORM,
            ObjectState::Normal,
        ))
        .unwrap();

    let snapshot = table.clone();

    // 1. Empty selection
    let err = table
        .create_unique_block(&[], id(0x30), None)
        .expect_err("empty selection must be refused");
    assert_eq!(err.code, BlockErrorCode::EmptySelection);
    assert_eq!(table, snapshot);

    // 2. Non-instance selection (alone and mixed with valid instance)
    for sel in [&[id(0x05)][..], &[id(0x01), id(0x05)][..]] {
        let err = table
            .create_unique_block(sel, id(0x31), None)
            .expect_err("non-instance must be refused");
        assert_eq!(err.code, BlockErrorCode::NotABlockInstance);
        assert_eq!(table, snapshot);
    }

    // 3. Locked instance selection
    let err = table
        .create_unique_block(&[id(0x01), id(0x06)], id(0x32), None)
        .expect_err("locked instance must be refused");
    assert_eq!(err.code, BlockErrorCode::LockedObject);
    assert_eq!(table, snapshot);

    // 4. Unknown object selection
    let err = table
        .create_unique_block(&[id(0xEE)], id(0x33), None)
        .expect_err("unknown object must be refused");
    assert_eq!(err.code, BlockErrorCode::UnknownObject);
    assert_eq!(table, snapshot);

    // 5. Unknown definition selection
    let err = table
        .create_unique_block(&[id(0x07)], id(0x34), None)
        .expect_err("unknown definition must be refused");
    assert_eq!(err.code, BlockErrorCode::UnknownDefinition);
    assert_eq!(table, snapshot);

    // 6. Nil new definition ID and colliding requested name
    let err = table
        .create_unique_block(&[id(0x01)], NIL_ID, None)
        .expect_err("nil new_def_id must be refused");
    assert_eq!(err.code, BlockErrorCode::InvalidId);
    assert_eq!(table, snapshot);

    let err = table
        .create_unique_block(&[id(0x01)], id(0x35), Some("chair"))
        .expect_err("colliding requested name must be refused");
    assert_eq!(err.code, BlockErrorCode::DuplicateDefinitionName);
    assert_eq!(table, snapshot);
}

#[test]
fn duplicate_selected_ids_are_deduplicated_and_counted_once() {
    let mut table = seeded_chair_table();
    let result = table
        .create_unique_block(&[id(0x01), id(0x01), id(0x02)], id(0x40), None)
        .expect("duplicate ids should deduplicate");
    assert_eq!(result.retargeted_instance_ids, vec![id(0x01), id(0x02)]);
    assert_eq!(result.source_remaining_use_count, 1);
    assert_eq!(result.new_use_count, 2);
    assert_eq!(table.definition_use_count(id(0x10)), 1);
    assert_eq!(table.definition_use_count(id(0x40)), 2);
}

#[test]
fn undo_refuses_when_later_instance_references_created_definition() {
    let mut table = seeded_chair_table();
    table
        .create_unique_block(&[id(0x01)], id(0x41), None)
        .unwrap();
    table
        .insert_object(instance_obj(
            id(0x08),
            "chair_extra",
            id(0x41),
            IDENTITY_TRANSFORM,
            ObjectState::Normal,
        ))
        .unwrap();
    let snapshot = table.clone();
    let err = table
        .undo()
        .expect_err("undo must refuse while later instance references created definition");
    assert_eq!(err.code, BlockErrorCode::DefinitionInUse);
    assert_eq!(table, snapshot);
}

#[test]
fn create_unique_block_refuses_reusing_definition_id_referenced_by_orphan_instance() {
    let mut table = seeded_chair_table();
    table
        .insert_object(instance_obj(
            id(0x09),
            "orphan",
            id(0x42),
            IDENTITY_TRANSFORM,
            ObjectState::Normal,
        ))
        .unwrap();
    let snapshot = table.clone();
    let err = table
        .create_unique_block(&[id(0x01)], id(0x42), None)
        .expect_err("must refuse new_def_id already referenced by an existing instance");
    assert_eq!(err.code, BlockErrorCode::DuplicateDefinitionId);
    assert_eq!(table, snapshot);
}

#[test]
fn redo_refuses_if_id_or_name_was_reused_after_undo() {
    let mut table_id = seeded_chair_table();
    table_id
        .create_unique_block(&[id(0x01)], id(0x43), None)
        .unwrap();
    table_id.undo().unwrap();
    table_id
        .insert_definition(chair_def(id(0x43), "Desk"))
        .unwrap();
    let snap_id = table_id.clone();
    assert_eq!(
        table_id.redo().unwrap_err().code,
        BlockErrorCode::DuplicateDefinitionId
    );
    assert_eq!(table_id, snap_id);

    let mut table_name = seeded_chair_table();
    table_name
        .create_unique_block(&[id(0x01)], id(0x44), None)
        .unwrap();
    table_name.undo().unwrap();
    table_name
        .insert_definition(chair_def(id(0x45), "chair 01"))
        .unwrap();
    let snap_name = table_name.clone();
    assert_eq!(
        table_name.redo().unwrap_err().code,
        BlockErrorCode::DuplicateDefinitionName
    );
    assert_eq!(table_name, snap_name);
}
