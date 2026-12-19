// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests for deterministic block definition/instance storage and name-based
//! top-level selection queries (`#1001`).

use narwhal_document_core::blocks::{
    BlockDefinition, BlockDefinitionId, BlockInstance, BlockTable, BlockTableError,
    DefinitionChoice, ObjectId,
};

fn id(tag: u8) -> [u8; 16] {
    [tag; 16]
}

fn def(tag: u8, name: &str) -> BlockDefinition {
    BlockDefinition {
        id: id(tag),
        name: name.to_owned(),
    }
}

fn inst(
    tag: u8,
    definition_id: BlockDefinitionId,
    visible: bool,
    locked: bool,
    parent_definition_id: Option<BlockDefinitionId>,
) -> BlockInstance {
    BlockInstance {
        id: id(tag),
        definition_id,
        visible,
        locked,
        parent_definition_id,
    }
}

#[test]
fn select_by_name_a_selects_only_visible_unlocked_top_level_a_instances() {
    let def_a = id(0xA0);
    let def_b = id(0xB0);

    let a_ok_1: ObjectId = id(0x11);
    let a_ok_2: ObjectId = id(0x12);
    let a_hidden: ObjectId = id(0x13);
    let a_locked: ObjectId = id(0x14);
    let a_nested_in_b: ObjectId = id(0x15);
    let b_ok: ObjectId = id(0x21);

    let table = BlockTable::new(
        vec![def(0xA0, "A"), def(0xB0, "B")],
        vec![
            inst(0x11, def_a, true, false, None),
            inst(0x13, def_a, false, false, None),
            inst(0x14, def_a, true, true, None),
            inst(0x15, def_a, true, false, Some(def_b)),
            inst(0x21, def_b, true, false, None),
            inst(0x12, def_a, true, false, None),
        ],
    )
    .expect("valid block table");

    let res = table.select_instances_by_names(&["A"]);
    assert_eq!(res.matched_definition_ids, vec![def_a]);
    assert_eq!(res.matched_definition_names, vec!["A"]);
    assert!(res.unknown_names.is_empty());
    assert_eq!(res.selected_instance_ids, vec![a_ok_1, a_ok_2]);
    assert_eq!(res.skipped_hidden, 1);
    assert_eq!(res.skipped_locked, 1);
    assert_eq!(res.skipped_nested, 1);
    assert!(!res.selected_instance_ids.contains(&a_hidden));
    assert!(!res.selected_instance_ids.contains(&a_locked));
    assert!(!res.selected_instance_ids.contains(&a_nested_in_b));
    assert!(!res.selected_instance_ids.contains(&b_ok));

    // Case-insensitive and whitespace-trimmed lookup matches the same set.
    let res_folded = table.select_instances_by_names(&["  a  "]);
    assert_eq!(res_folded.selected_instance_ids, vec![a_ok_1, a_ok_2]);

    // Unicode case folding matches equivalent forms like Σ / ς and ß / SS.
    let sigma_def = id(0xD0);
    let sharp_def = id(0xE0);
    let sigma_inst = id(0xD1);
    let sharp_inst = id(0xE1);
    let unicode_table = BlockTable::new(
        vec![def(0xD0, "Σ"), def(0xE0, "Maß")],
        vec![
            inst(0xD1, sigma_def, true, false, None),
            inst(0xE1, sharp_def, true, false, None),
        ],
    )
    .expect("valid unicode table");
    assert_eq!(
        unicode_table
            .select_instances_by_names(&["ς", "MASS"])
            .selected_instance_ids,
        vec![sigma_inst, sharp_inst]
    );
    assert_eq!(
        BlockTable::new(vec![def(0xD0, "Σ"), def(0xD2, "ς")], vec![]),
        Err(BlockTableError::DuplicateDefinitionName("ς".to_owned()))
    );
}

#[test]
fn multi_name_selection_and_preselected_pre_ticking() {
    let def_a = id(0xA0);
    let def_b = id(0xB0);
    let def_c = id(0xC0);

    let a_top = id(0x11);
    let b_top = id(0x21);
    let c_nested = id(0x31);

    let table = BlockTable::new(
        vec![def(0xC0, "Chair"), def(0xA0, "A"), def(0xB0, "B")],
        vec![
            inst(0x11, def_a, true, false, None),
            inst(0x12, def_a, false, false, None),
            inst(0x21, def_b, true, false, None),
            inst(0x31, def_c, true, false, Some(def_a)),
        ],
    )
    .expect("valid block table");

    // Preselecting an instance of A pre-ticks only A; nested C or unknown IDs do not pre-tick.
    let choices = table.definition_choices(&[a_top, c_nested, id(0xFF)]);
    assert_eq!(
        choices,
        vec![
            DefinitionChoice {
                id: def_a,
                name: "A".to_owned(),
                pre_ticked: true,
                selectable_instance_count: 1,
                total_top_level_instance_count: 2,
            },
            DefinitionChoice {
                id: def_b,
                name: "B".to_owned(),
                pre_ticked: false,
                selectable_instance_count: 1,
                total_top_level_instance_count: 1,
            },
            DefinitionChoice {
                id: def_c,
                name: "Chair".to_owned(),
                pre_ticked: false,
                selectable_instance_count: 0,
                total_top_level_instance_count: 0,
            },
        ]
    );

    // Multi-name query selects visible, unlocked top-level instances of both A and B.
    let multi = table.select_instances_by_names(&["A", "B", "a"]);
    assert!(multi.unknown_names.is_empty());
    assert_eq!(multi.matched_definition_ids, vec![def_a, def_b]);
    assert_eq!(multi.selected_instance_ids, vec![a_top, b_top]);
    assert_eq!(multi.skipped_hidden, 1);
    assert_eq!(multi.skipped_locked, 0);
    assert_eq!(multi.skipped_nested, 0);
}

#[test]
fn unknown_definition_name_reports_and_selects_nothing() {
    let table = BlockTable::new(
        vec![def(0xA0, "A")],
        vec![inst(0x11, id(0xA0), true, false, None)],
    )
    .expect("valid block table");

    let unknown = table.select_instances_by_names(&["Missing"]);
    assert_eq!(unknown.unknown_names, vec!["Missing"]);
    assert!(unknown.selected_instance_ids.is_empty());

    // Mixed valid + unknown fails closed with 0 selected so partial subsets are never selected.
    let mixed = table.select_instances_by_names(&["A", "Missing", "missing"]);
    assert_eq!(mixed.unknown_names, vec!["Missing"]);
    assert!(mixed.selected_instance_ids.is_empty());

    // Empty query selects nothing.
    let empty: [&str; 0] = [];
    let none = table.select_instances_by_names(&empty);
    assert!(none.selected_instance_ids.is_empty());
    assert!(none.unknown_names.is_empty());
}

#[test]
fn malformed_block_tables_return_structured_errors() {
    assert_eq!(
        BlockTable::new(vec![def(0x00, "Nil")], vec![]),
        Err(BlockTableError::NilDefinitionId)
    );
    assert_eq!(
        BlockTable::new(vec![def(0xA0, "A"), def(0xA0, "B")], vec![]),
        Err(BlockTableError::DuplicateDefinitionId(id(0xA0)))
    );
    assert_eq!(
        BlockTable::new(vec![def(0xA0, "   ")], vec![]),
        Err(BlockTableError::EmptyDefinitionName(id(0xA0)))
    );
    assert_eq!(
        BlockTable::new(vec![def(0xA0, "Door"), def(0xB0, " door ")], vec![]),
        Err(BlockTableError::DuplicateDefinitionName("door".to_owned()))
    );
    assert_eq!(
        BlockTable::new(
            vec![def(0xA0, "A")],
            vec![inst(0x00, id(0xA0), true, false, None)]
        ),
        Err(BlockTableError::NilInstanceId)
    );
    assert_eq!(
        BlockTable::new(
            vec![def(0xA0, "A")],
            vec![
                inst(0x11, id(0xA0), true, false, None),
                inst(0x11, id(0xA0), true, false, None)
            ]
        ),
        Err(BlockTableError::DuplicateInstanceId(id(0x11)))
    );
    assert_eq!(
        BlockTable::new(
            vec![def(0xA0, "A")],
            vec![inst(0x11, id(0xFF), true, false, None)]
        ),
        Err(BlockTableError::UnknownDefinitionForInstance {
            instance_id: id(0x11),
            definition_id: id(0xFF),
        })
    );
    assert_eq!(
        BlockTable::new(
            vec![def(0xA0, "A")],
            vec![inst(0x11, id(0xA0), true, false, Some(id(0xA0)))]
        ),
        Err(BlockTableError::SelfNestedInstance {
            instance_id: id(0x11),
            definition_id: id(0xA0),
        })
    );
    assert_eq!(
        BlockTable::new(
            vec![def(0xA0, "A")],
            vec![inst(0x11, id(0xA0), true, false, Some(id(0xFF)))]
        ),
        Err(BlockTableError::UnknownParentDefinitionForInstance {
            instance_id: id(0x11),
            parent_definition_id: id(0xFF),
        })
    );
}
