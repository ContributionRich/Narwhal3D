// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_document_core::blocks::{
    transforms_bit_equal, BlockError, BlockTable, ObjectMode, ReplaceOutcome, ReplacementTarget,
    Transform4x4, IDENTITY_TRANSFORM,
};
use std::collections::BTreeSet;

const fn id(tag: u8) -> [u8; 16] {
    [0xB1, 0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, tag]
}

const fn sample_transform(tx: f64, ty: f64, tz: f64, scale: f64) -> Transform4x4 {
    [
        scale, -0.0, 0.0, tx, //
        0.0, scale, 0.0, ty, //
        0.0, 0.0, scale, tz, //
        0.0, 0.0, 0.0, 1.0,
    ]
}

#[test]
fn replace_block_keeps_instance_ids_and_transforms_bit_for_bit() {
    let mut table = BlockTable::new();
    let def_a = id(1);
    let def_b = id(2);
    let geo_1 = id(10);
    let inst_1 = id(20);
    let inst_2 = id(21);

    table.add_non_instance(geo_1).unwrap();
    table
        .add_definition(def_a, "BracketA", vec![geo_1])
        .unwrap();
    table.add_definition(def_b, "BracketB", vec![]).unwrap();

    let xform_1 = sample_transform(12.5, -3.25, 7.125, 1.5);
    let xform_2 = sample_transform(-4.0, 0.0, 9.75, 2.25);

    table
        .add_instance(inst_1, def_a, xform_1, ObjectMode::Normal, None)
        .unwrap();
    table
        .add_instance(inst_2, def_b, xform_2, ObjectMode::Normal, None)
        .unwrap();

    let outcome = table
        .replace_block(&[inst_1], false, ReplacementTarget::PickedInstance(inst_2))
        .unwrap();

    let ReplaceOutcome::Replaced { changed, undo } = outcome else {
        panic!("expected Replaced outcome, got {outcome:?}");
    };
    assert_eq!(changed.len(), 1);
    assert_eq!(undo.changes.len(), 1);
    assert_eq!(changed[0].instance_id, inst_1);
    assert_eq!(changed[0].previous_definition_id, def_a);
    assert_eq!(changed[0].new_definition_id, def_b);
    assert!(transforms_bit_equal(&changed[0].transform, &xform_1));

    let updated = table.instance(&inst_1).unwrap();
    assert_eq!(updated.id, inst_1);
    assert_eq!(updated.definition_id, def_b);
    assert!(transforms_bit_equal(&updated.transform, &xform_1));
    assert_eq!(updated.mode, ObjectMode::Normal);
    assert!(table.is_non_instance(&geo_1));

    // Single Undo step restores previous definition_id while preserving transform bits.
    table.undo_replace(&undo).unwrap();
    let reverted = table.instance(&inst_1).unwrap();
    assert_eq!(reverted.definition_id, def_a);
    assert!(transforms_bit_equal(&reverted.transform, &xform_1));

    // Redo re-applies the replacement cleanly.
    table.redo_replace(&undo).unwrap();
    assert_eq!(table.instance(&inst_1).unwrap().definition_id, def_b);
    assert!(transforms_bit_equal(
        &table.instance(&inst_1).unwrap().transform,
        &xform_1
    ));
}

#[test]
fn all_yes_includes_hidden_and_locked_instances_while_all_no_updates_selection_only() {
    let mut table = BlockTable::new();
    let def_a = id(1);
    let def_b = id(2);
    let inst_normal = id(10);
    let inst_hidden = id(11);
    let inst_locked = id(12);
    let inst_other = id(13);

    table.add_definition(def_a, "FastenerM6", vec![]).unwrap();
    table.add_definition(def_b, "FastenerM8", vec![]).unwrap();

    let xf_n = sample_transform(1.0, 2.0, 3.0, 1.0);
    let xf_h = sample_transform(4.0, 5.0, 6.0, 1.0);
    let xf_l = sample_transform(7.0, 8.0, 9.0, 1.0);

    table
        .add_instance(inst_normal, def_a, xf_n, ObjectMode::Normal, None)
        .unwrap();
    table
        .add_instance(inst_hidden, def_a, xf_h, ObjectMode::Hidden, None)
        .unwrap();
    table
        .add_instance(inst_locked, def_a, xf_l, ObjectMode::Locked, None)
        .unwrap();
    table
        .add_instance(
            inst_other,
            def_b,
            IDENTITY_TRANSFORM,
            ObjectMode::Normal,
            None,
        )
        .unwrap();

    assert!(table
        .has_other_instances_of_selected_definitions(&[inst_normal])
        .unwrap());

    // All=No changes only the selected instance.
    let mut table_no = table.clone();
    let outcome_no = table_no
        .replace_block(
            &[inst_normal],
            false,
            ReplacementTarget::DefinitionName("fastenerm8"),
        )
        .unwrap();
    let ReplaceOutcome::Replaced { changed, .. } = outcome_no else {
        panic!("expected Replaced outcome");
    };
    assert_eq!(changed.len(), 1);
    assert_eq!(
        table_no.instance(&inst_normal).unwrap().definition_id,
        def_b
    );
    assert_eq!(
        table_no.instance(&inst_hidden).unwrap().definition_id,
        def_a
    );
    assert_eq!(
        table_no.instance(&inst_locked).unwrap().definition_id,
        def_a
    );

    // All=Yes includes hidden and locked instances in a single Undo record.
    let outcome_yes = table
        .replace_block(
            &[inst_normal],
            true,
            ReplacementTarget::DefinitionName("FastenerM8"),
        )
        .unwrap();
    let ReplaceOutcome::Replaced { changed, undo } = outcome_yes else {
        panic!("expected Replaced outcome");
    };
    assert_eq!(changed.len(), 3);
    assert_eq!(undo.changes.len(), 3);
    assert_eq!(table.instance(&inst_normal).unwrap().definition_id, def_b);
    assert_eq!(table.instance(&inst_hidden).unwrap().definition_id, def_b);
    assert_eq!(table.instance(&inst_locked).unwrap().definition_id, def_b);
    assert!(transforms_bit_equal(
        &table.instance(&inst_hidden).unwrap().transform,
        &xf_h
    ));
    assert!(transforms_bit_equal(
        &table.instance(&inst_locked).unwrap().transform,
        &xf_l
    ));
}

#[test]
fn direct_and_transitive_nesting_cycles_are_refused_without_mutating_table() {
    let mut table = BlockTable::new();
    let def_a = id(1);
    let def_d = id(2);
    let def_e = id(3);
    let def_r = id(4);

    table.add_definition(def_a, "Leaf", vec![]).unwrap();
    table.add_definition(def_d, "ContainerD", vec![]).unwrap();
    table.add_definition(def_e, "ContainerE", vec![]).unwrap();
    table.add_definition(def_r, "RootR", vec![]).unwrap();

    let inst_in_d = id(10);
    let inst_in_e = id(11);
    let inst_in_r = id(12);
    let inst_top_a = id(13);

    // Graph: R -> E -> D -> A, plus top-level instance of A.
    table
        .add_instance(
            inst_in_d,
            def_a,
            IDENTITY_TRANSFORM,
            ObjectMode::Normal,
            Some(def_d),
        )
        .unwrap();
    table
        .add_instance(
            inst_in_e,
            def_d,
            IDENTITY_TRANSFORM,
            ObjectMode::Normal,
            Some(def_e),
        )
        .unwrap();
    table
        .add_instance(
            inst_in_r,
            def_e,
            IDENTITY_TRANSFORM,
            ObjectMode::Normal,
            Some(def_r),
        )
        .unwrap();
    table
        .add_instance(
            inst_top_a,
            def_a,
            IDENTITY_TRANSFORM,
            ObjectMode::Normal,
            None,
        )
        .unwrap();

    let snapshot = table.clone();

    // Direct self-cycle: replacing inst_in_d (inside D) with D.
    let direct = table.replace_block(&[inst_in_d], false, ReplacementTarget::DefinitionId(def_d));
    assert!(matches!(direct, Err(BlockError::NestingCycle { .. })));
    assert_eq!(table, snapshot);

    // Transitive cycle: replacing inst_in_d (inside D) with R (R -> E -> D).
    let transitive =
        table.replace_block(&[inst_in_d], false, ReplacementTarget::DefinitionId(def_r));
    assert!(matches!(transitive, Err(BlockError::NestingCycle { .. })));
    assert_eq!(table, snapshot);

    // Transitive cycle triggered via All=Yes from top-level inst_top_a:
    // inst_top_a shares def_a with inst_in_d inside D, so replacing all with R must refuse atomically.
    let all_cycle = table.replace_block(
        &[inst_top_a],
        true,
        ReplacementTarget::DefinitionName("RootR"),
    );
    assert!(matches!(all_cycle, Err(BlockError::NestingCycle { .. })));
    assert_eq!(table, snapshot);

    // Replacing top-level inst_top_a alone (All=No) with R does NOT create a cycle and succeeds.
    let top_only = table
        .replace_block(&[inst_top_a], false, ReplacementTarget::DefinitionId(def_r))
        .unwrap();
    assert!(matches!(top_only, ReplaceOutcome::Replaced { .. }));
    assert_eq!(table.instance(&inst_top_a).unwrap().definition_id, def_r);
}

#[test]
fn replacement_equal_to_current_definition_returns_no_change() {
    let mut table = BlockTable::new();
    let def_a = id(1);
    let inst_1 = id(10);
    table.add_definition(def_a, "SameBlock", vec![]).unwrap();
    table
        .add_instance(inst_1, def_a, IDENTITY_TRANSFORM, ObjectMode::Normal, None)
        .unwrap();

    let before = table.clone();
    let outcome = table
        .replace_block(
            &[inst_1],
            false,
            ReplacementTarget::DefinitionName("SameBlock"),
        )
        .unwrap();
    assert_eq!(outcome, ReplaceOutcome::NoChange);
    assert_eq!(table, before);
}

#[test]
fn refuses_non_instances_unknown_names_and_invalid_inputs_cleanly() {
    let mut table = BlockTable::new();
    let def_a = id(1);
    let geo = id(10);
    let inst_1 = id(11);
    let missing = id(99);

    table.add_non_instance(geo).unwrap();
    table.add_definition(def_a, "BlockA", vec![geo]).unwrap();
    table
        .add_instance(inst_1, def_a, IDENTITY_TRANSFORM, ObjectMode::Normal, None)
        .unwrap();

    let before = table.clone();

    assert_eq!(
        table.replace_block(&[geo], false, ReplacementTarget::DefinitionId(def_a)),
        Err(BlockError::NotABlockInstance(geo))
    );
    assert_eq!(
        table.replace_block(&[missing], false, ReplacementTarget::DefinitionId(def_a)),
        Err(BlockError::UnknownObject(missing))
    );
    assert_eq!(
        table.replace_block(&[inst_1], false, ReplacementTarget::PickedInstance(geo)),
        Err(BlockError::NotABlockInstance(geo))
    );
    assert_eq!(
        table.replace_block(
            &[inst_1],
            false,
            ReplacementTarget::DefinitionName("Missing")
        ),
        Err(BlockError::UnknownDefinitionName("Missing".to_string()))
    );
    assert_eq!(
        table.replace_block(&[], false, ReplacementTarget::DefinitionId(def_a)),
        Err(BlockError::EmptySelection)
    );
    assert!(!table.would_create_cycle(&BTreeSet::from([inst_1]), def_a));
    assert_eq!(table, before);
}

#[test]
fn undo_checks_live_graph_and_redo_and_membership_enforce_consistency() {
    let mut table = BlockTable::new();
    let def_a = id(1);
    let def_b = id(2);
    let def_c = id(3);
    let def_d = id(4);
    let inst_d = id(10);
    let inst_c = id(11);
    let inst_a = id(12);

    // Forward member declaration with matching owner works; conflicting owner fails.
    table.add_definition(def_a, "A", vec![]).unwrap();
    table.add_definition(def_b, "B", vec![]).unwrap();
    table.add_definition(def_c, "C", vec![inst_c]).unwrap();
    table.add_definition(def_d, "D", vec![inst_d]).unwrap();

    assert_eq!(
        table.add_instance(inst_c, def_a, IDENTITY_TRANSFORM, ObjectMode::Normal, None),
        Err(BlockError::ConflictingMemberOwner(inst_c))
    );
    table
        .add_instance(
            inst_c,
            def_a,
            IDENTITY_TRANSFORM,
            ObjectMode::Normal,
            Some(def_c),
        )
        .unwrap();
    table
        .add_instance(
            inst_d,
            def_a,
            IDENTITY_TRANSFORM,
            ObjectMode::Normal,
            Some(def_d),
        )
        .unwrap();

    // Replacing C->A and D->A with D reports D (the cycle participant), not C.
    let err = table
        .replace_block(
            &[inst_c, inst_d],
            false,
            ReplacementTarget::DefinitionId(def_d),
        )
        .unwrap_err();
    assert_eq!(
        err,
        BlockError::NestingCycle {
            owner_definition_id: Some(def_d),
            target_definition_id: def_d,
        }
    );

    // Replace D->A with B, then insert A->D: Undo must refuse without mutating D->B.
    let ReplaceOutcome::Replaced { undo, .. } = table
        .replace_block(&[inst_d], false, ReplacementTarget::DefinitionId(def_b))
        .unwrap()
    else {
        panic!("expected Replaced outcome");
    };
    table
        .add_instance(
            inst_a,
            def_d,
            IDENTITY_TRANSFORM,
            ObjectMode::Normal,
            Some(def_a),
        )
        .unwrap();

    let snapshot_before_undo = table.clone();
    assert!(matches!(
        table.undo_replace(&undo),
        Err(BlockError::NestingCycle {
            owner_definition_id: Some(owner),
            ..
        }) if owner == def_d
    ));
    assert_eq!(table, snapshot_before_undo);
}
