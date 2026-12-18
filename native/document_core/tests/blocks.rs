// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_document_core::blocks::{
    select_block_instances, BlockDefinition, BlockError, BlockId, BlockInstance, BlockTable,
    LayerId, ModelEntry, NonInstanceObject, ObjectId, ObjectKind, OwnerId, IDENTITY_TRANSFORM,
    MAX_BLOCK_TEXT_BYTES,
};

fn id(tag: u8) -> [u8; 16] {
    [tag; 16]
}

fn def(tag: u8, name: &str) -> BlockDefinition {
    BlockDefinition {
        id: id(tag),
        name: name.to_owned(),
        base_point: [0.0, 0.0, 0.0],
        description: String::new(),
        member_ids: vec![id(tag.saturating_add(100))],
        layer_id: Some(id(0xF1)),
        owner_id: None,
        revision: 1,
    }
}

fn inst(tag: u8, def_id: BlockId, visible: bool, locked: bool) -> BlockInstance {
    BlockInstance {
        id: id(tag),
        definition_id: def_id,
        name: Some(format!("inst-{tag}")),
        visible,
        locked,
        transform: IDENTITY_TRANSFORM,
        layer_id: Some(id(0xF1)),
        owner_id: None,
        revision: 1,
    }
}

fn other(tag: u8, kind: ObjectKind, visible: bool, locked: bool) -> NonInstanceObject {
    NonInstanceObject {
        id: id(tag),
        kind,
        visible,
        locked,
        layer_id: Some(id(0xF1)),
        owner_id: None,
        revision: 1,
    }
}

#[test]
fn empty_table_returns_zero_selectable_instances() {
    let table = BlockTable::new();
    assert_eq!(table.definition_count(), 0);
    assert_eq!(table.instance_count(), 0);
    assert_eq!(table.object_count(), 0);
    assert!(table.all_instances().is_empty());
    assert!(table.selectable_block_instances().is_empty());
    assert!(table.selectable_block_instance_ids().is_empty());
}

#[test]
fn selectable_query_picks_only_visible_unlocked_instances_in_order() {
    let mut table = BlockTable::new();
    let def_a = id(0x01);
    let def_b = id(0x02);
    table.add_definition(def(0x01, "Bolt")).unwrap();
    table.add_definition(def(0x02, "Nut")).unwrap();

    // 2 visible unlocked instances + hidden + locked + 3 non-instance objects
    table
        .add_other_object(other(0x10, ObjectKind::Curve, true, false))
        .unwrap();
    table.add_instance(inst(0x20, def_a, true, false)).unwrap();
    table.add_instance(inst(0x21, def_a, false, false)).unwrap(); // hidden
    table
        .add_other_object(other(0x11, ObjectKind::Surface, true, false))
        .unwrap();
    table.add_instance(inst(0x22, def_b, true, true)).unwrap(); // locked
    table.add_instance(inst(0x23, def_b, false, true)).unwrap(); // hidden + locked
    table.add_instance(inst(0x24, def_b, true, false)).unwrap();
    table
        .add_other_object(other(0x12, ObjectKind::Polysurface, true, false))
        .unwrap();

    assert_eq!(table.definition_count(), 2);
    assert_eq!(table.instance_count(), 5);
    assert_eq!(table.object_count(), 8);

    let selected = table.selectable_block_instance_ids();
    assert_eq!(selected, vec![id(0x20), id(0x24)]);

    let via_slice: Vec<ObjectId> = select_block_instances(table.entries())
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(via_slice, vec![id(0x20), id(0x24)]);

    assert_eq!(table.instances_for_definition(&def_a).len(), 2);
    assert_eq!(table.selectable_instances_for_definition(&def_a).len(), 1);
    assert_eq!(table.selectable_instances_for_definition(&def_b).len(), 1);
}

#[test]
fn visibility_and_lock_mutations_update_query_deterministically() {
    let mut table = BlockTable::new();
    let def_id = id(0x01);
    table.add_definition(def(0x01, "Bracket")).unwrap();
    table.add_instance(inst(0x30, def_id, true, false)).unwrap();
    table
        .add_instance(inst(0x31, def_id, false, false))
        .unwrap();

    assert_eq!(table.selectable_block_instance_ids(), vec![id(0x30)]);
    assert_eq!(table.get_instance(&id(0x30)).unwrap().revision, 1);

    table.set_instance_visibility(&id(0x30), false).unwrap();
    assert_eq!(table.get_instance(&id(0x30)).unwrap().revision, 2);
    table.set_instance_visibility(&id(0x31), true).unwrap();
    assert_eq!(table.get_instance(&id(0x31)).unwrap().revision, 2);
    assert_eq!(table.selectable_block_instance_ids(), vec![id(0x31)]);

    table.set_instance_locked(&id(0x31), true).unwrap();
    assert_eq!(table.get_instance(&id(0x31)).unwrap().revision, 3);
    assert!(table.selectable_block_instance_ids().is_empty());

    table.set_instance_locked(&id(0x31), false).unwrap();
    assert_eq!(table.selectable_block_instance_ids(), vec![id(0x31)]);
}

#[test]
fn metadata_queries_and_case_insensitive_definition_lookup() {
    let mut table = BlockTable::new();
    let def_id = id(0x05);
    table.add_definition(def(0x05, "  DoorFrame  ")).unwrap();

    let found = table
        .get_definition_by_name("doorframe")
        .expect("case-insensitive name lookup");
    assert_eq!(found.id, def_id);

    let layer_a: LayerId = id(0xA1);
    let layer_b: LayerId = id(0xA2);
    let owner_x: OwnerId = id(0xB1);

    let mut inst_a = inst(0x40, def_id, true, false);
    inst_a.layer_id = Some(layer_a);
    inst_a.owner_id = Some(owner_x);
    inst_a.transform = [
        1.0, 0.0, 0.0, 10.0, //
        0.0, 1.0, 0.0, 20.0, //
        0.0, 0.0, 1.0, 30.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let mut inst_b = inst(0x41, def_id, true, false);
    inst_b.layer_id = Some(layer_b);

    table.add_instance(inst_a.clone()).unwrap();
    table.add_instance(inst_b).unwrap();

    let on_a = table.selectable_instances_on_layer(&layer_a);
    assert_eq!(on_a.len(), 1);
    assert_eq!(on_a[0].id, inst_a.id);
    assert_eq!(on_a[0].owner_id, Some(owner_x));
    assert_eq!(on_a[0].transform[3], 10.0);
}

#[test]
fn rejects_invalid_inputs_and_cycles_without_panicking() {
    let mut table = BlockTable::new();

    // Nil definition id
    let mut bad_def = def(0x01, "Valid");
    bad_def.id = [0; 16];
    assert_eq!(
        table.add_definition(bad_def),
        Err(BlockError::NilId("definition id"))
    );

    // Empty name
    assert_eq!(
        table.add_definition(def(0x01, "   ")),
        Err(BlockError::EmptyName)
    );

    // Padded name exceeding byte limit before trimming
    let padded_long = format!("{}A", " ".repeat(MAX_BLOCK_TEXT_BYTES));
    assert_eq!(
        table.add_definition(def(0x01, &padded_long)),
        Err(BlockError::TextTooLong("definition name"))
    );

    // Non-finite base point
    let mut nan_def = def(0x01, "BadPt");
    nan_def.base_point = [f64::NAN, 0.0, 0.0];
    assert_eq!(
        table.add_definition(nan_def),
        Err(BlockError::NonFinitePoint)
    );

    // Register two valid definitions for cycle and duplicate tests
    table.add_definition(def(0x01, "Outer")).unwrap();
    table.add_definition(def(0x02, "Inner")).unwrap();

    // Duplicate name (case-insensitive)
    assert!(matches!(
        table.add_definition(def(0x03, "outer")),
        Err(BlockError::DuplicateDefinitionName(_))
    ));

    // Unknown definition
    assert_eq!(
        table.add_instance(inst(0x50, id(0x99), true, false)),
        Err(BlockError::UnknownDefinition(id(0x99)))
    );

    // Non-finite transform
    let mut nan_inst = inst(0x50, id(0x01), true, false);
    nan_inst.transform[0] = f64::INFINITY;
    assert_eq!(
        table.add_instance(nan_inst),
        Err(BlockError::NonFiniteTransform)
    );

    // Singular transform (zeros and non-affine last row diag(1,1,1,0))
    let mut zero_inst = inst(0x50, id(0x01), true, false);
    zero_inst.transform = [0.0; 16];
    assert_eq!(
        table.add_instance(zero_inst),
        Err(BlockError::SingularTransform)
    );

    let mut bad_row_inst = inst(0x50, id(0x01), true, false);
    bad_row_inst.transform[15] = 0.0;
    assert_eq!(
        table.add_instance(bad_row_inst),
        Err(BlockError::SingularTransform)
    );

    // Direct self-cycle via member_ids even with owner_id: None
    let mut def_cycle = def(0x09, "SelfListed");
    def_cycle.member_ids = vec![id(0x59)];
    table.add_definition(def_cycle).unwrap();
    assert!(matches!(
        table.add_instance(inst(0x59, id(0x09), true, false)),
        Err(BlockError::CyclicDefinition { .. })
    ));

    // Direct self-cycle: Outer owns an instance of Outer
    let mut self_cycle = inst(0x51, id(0x01), true, false);
    self_cycle.owner_id = Some(id(0x01));
    assert!(matches!(
        table.add_instance(self_cycle),
        Err(BlockError::CyclicDefinition { .. })
    ));

    // Indirect cycle: Outer owns Inner, then Inner tries to own Outer
    let mut outer_owns_inner = inst(0x52, id(0x02), true, false);
    outer_owns_inner.owner_id = Some(id(0x01));
    table.add_instance(outer_owns_inner).unwrap();

    let mut inner_owns_outer = inst(0x53, id(0x01), true, false);
    inner_owns_outer.owner_id = Some(id(0x02));
    assert!(matches!(
        table.add_instance(inner_owns_outer),
        Err(BlockError::CyclicDefinition { .. })
    ));

    // Non-instance cannot accept BlockInstance kind
    assert!(matches!(
        table.add_other_object(other(0x60, ObjectKind::BlockInstance, true, false)),
        Err(BlockError::InvalidObjectKind(_))
    ));

    // Also test ModelEntry::kind()
    let entry = ModelEntry::OtherObject(other(0x61, ObjectKind::Mesh, true, false));
    assert_eq!(entry.kind(), ObjectKind::Mesh);
    assert!(entry.as_selectable_block_instance().is_none());
}
