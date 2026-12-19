// SPDX-License-Identifier: GPL-3.0-or-later

//! Acceptance and unit tests for `narwhal_document_core::blocks` (#987).

use narwhal_document_core::blocks::{
    natural_cmp, wildcard_match_case_insensitive, AnalyticMaster, BlockActionOutcome,
    BlockDefinition, BlockDocument, BlockError, BlockInstance, BlockManagerAction,
    BlockManagerQuery, BlockMember, BlockMemberKind, DefinitionId, MemberGeometryKind, ObjectId,
    NIL_ID,
};
use std::collections::BTreeMap;

fn def_id(n: u8) -> DefinitionId {
    let mut id = [0u8; 16];
    id[0] = 0xD0;
    id[15] = n;
    id
}

fn obj_id(tag: u8, n: u8) -> ObjectId {
    let mut id = [0u8; 16];
    id[0] = tag;
    id[15] = n;
    id
}

fn identity_xform() -> [f64; 16] {
    [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ]
}

fn geom_member(id: ObjectId, kind: MemberGeometryKind, name: &str) -> BlockMember {
    BlockMember {
        object_id: id,
        kind: BlockMemberKind::Geometry(kind),
        layer: "Default".to_string(),
        name: name.to_string(),
    }
}

fn nested_member(id: ObjectId, child_def: DefinitionId, name: &str) -> BlockMember {
    BlockMember {
        object_id: id,
        kind: BlockMemberKind::NestedInstance {
            definition_id: child_def,
        },
        layer: "Default".to_string(),
        name: name.to_string(),
    }
}

fn instance(
    id: ObjectId,
    definition_id: DefinitionId,
    name: &str,
    visible: bool,
    locked: bool,
) -> BlockInstance {
    BlockInstance {
        id,
        definition_id,
        name: name.to_string(),
        layer: "Default".to_string(),
        visible,
        locked,
        transform: identity_xform(),
    }
}

fn sample_master() -> AnalyticMaster {
    AnalyticMaster {
        id: obj_id(0xAA, 1),
        kind: MemberGeometryKind::Solid,
        recipe_digest: [0x5Au8; 32],
    }
}

#[test]
fn two_level_and_three_level_nesting_counts_are_exact() {
    let mut doc = BlockDocument::new();
    let master = sample_master();
    doc.insert_analytic_master(master.clone())
        .expect("insert analytic master");

    let inner_id = def_id(1);
    let outer_id = def_id(2);
    let grand_id = def_id(3);

    doc.add_definition(BlockDefinition {
        id: inner_id,
        name: "Inner".to_string(),
        description: "Fastener".to_string(),
        url: "https://example.invalid/inner".to_string(),
        members: vec![
            geom_member(obj_id(0x01, 1), MemberGeometryKind::Solid, "BoltBody"),
            geom_member(obj_id(0x01, 2), MemberGeometryKind::Curve, "Axis"),
        ],
    })
    .expect("add Inner");

    // Outer contains 2 nested Inner instances + 1 solid member.
    doc.add_definition(BlockDefinition {
        id: outer_id,
        name: "Outer".to_string(),
        description: "Bracket".to_string(),
        url: String::new(),
        members: vec![
            geom_member(obj_id(0x02, 1), MemberGeometryKind::Polysurface, "Plate"),
            nested_member(obj_id(0x02, 2), inner_id, "Inner_A"),
            nested_member(obj_id(0x02, 3), inner_id, "Inner_B"),
        ],
    })
    .expect("add Outer");

    // Model has 3 Outer instances + 1 standalone Inner instance.
    for i in 1..=3 {
        doc.add_instance(instance(
            obj_id(0x10, i),
            outer_id,
            &format!("OuterInst{i}"),
            true,
            false,
        ))
        .expect("add Outer instance");
    }
    doc.add_instance(instance(
        obj_id(0x11, 1),
        inner_id,
        "InnerStandalone",
        true,
        false,
    ))
    .expect("add Inner instance");

    let rows = doc
        .query(&BlockManagerQuery::default())
        .expect("query 2-level nesting");
    let by_name: BTreeMap<&str, _> = rows.iter().map(|r| (r.name.as_str(), r)).collect();

    let inner_row = by_name.get("Inner").expect("Inner row");
    assert_eq!(inner_row.top_level_instances, 1);
    assert_eq!(inner_row.nested_instances, 6);
    assert_eq!(inner_row.total_instances, 7);
    assert_eq!(inner_row.member_count, 2);
    assert!(!inner_row.is_unused);
    assert!(inner_row.is_nested_in_other);

    let outer_row = by_name.get("Outer").expect("Outer row");
    assert_eq!(outer_row.top_level_instances, 3);
    assert_eq!(outer_row.nested_instances, 0);
    assert_eq!(outer_row.total_instances, 3);
    assert_eq!(outer_row.member_count, 3);
    assert!(!outer_row.is_unused);
    assert!(!outer_row.is_nested_in_other);

    // Extend to 3-level nesting: Grand contains 2 Outers; add 1 Grand instance.
    doc.add_definition(BlockDefinition {
        id: grand_id,
        name: "Grand".to_string(),
        description: String::new(),
        url: String::new(),
        members: vec![
            nested_member(obj_id(0x03, 1), outer_id, "Outer_1"),
            nested_member(obj_id(0x03, 2), outer_id, "Outer_2"),
        ],
    })
    .expect("add Grand");
    doc.add_instance(instance(
        obj_id(0x12, 1),
        grand_id,
        "GrandInst1",
        true,
        false,
    ))
    .expect("add Grand instance");

    let rows3 = doc
        .query(&BlockManagerQuery::default())
        .expect("query 3-level nesting");
    let by_name3: BTreeMap<&str, _> = rows3.iter().map(|r| (r.name.as_str(), r)).collect();
    // Grand: top=1, nested=0, total=1
    assert_eq!(by_name3["Grand"].total_instances, 1);
    // Outer: top=3, nested=1*2=2, total=5
    assert_eq!(by_name3["Outer"].top_level_instances, 3);
    assert_eq!(by_name3["Outer"].nested_instances, 2);
    assert_eq!(by_name3["Outer"].total_instances, 5);
    // Inner: top=1, nested=5*2=10, total=11
    assert_eq!(by_name3["Inner"].top_level_instances, 1);
    assert_eq!(by_name3["Inner"].nested_instances, 10);
    assert_eq!(by_name3["Inner"].total_instances, 11);

    assert_eq!(doc.analytic_masters().get(&master.id), Some(&master));
}

#[test]
fn natural_sort_order_orders_numeric_chunks_numerically() {
    let mut doc = BlockDocument::new();
    for (idx, name) in ["Block 10", "Block 2", "Block 1", "Block 3"]
        .iter()
        .enumerate()
    {
        doc.add_definition(BlockDefinition {
            id: def_id((idx + 1) as u8),
            name: (*name).to_string(),
            description: String::new(),
            url: String::new(),
            members: Vec::new(),
        })
        .expect("add block");
    }

    let rows = doc.query(&BlockManagerQuery::default()).expect("query");
    let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["Block 1", "Block 2", "Block 3", "Block 10"]);

    let mut mixed = vec!["item 20", "Item 3", "item 02", "item 2", "item 100"];
    mixed.sort_by(|a, b| natural_cmp(a, b));
    assert_eq!(
        mixed,
        vec!["item 2", "item 02", "Item 3", "item 20", "item 100"]
    );
}

#[test]
fn wildcard_search_is_case_insensitive_linear_dp_and_accurate() {
    assert!(wildcard_match_case_insensitive("Ch*r?", "Chair1"));
    assert!(wildcard_match_case_insensitive("Ch*r?", "ChalkrA"));
    assert!(wildcard_match_case_insensitive("ch*R?", "CHAIR9"));
    assert!(!wildcard_match_case_insensitive("Ch*r?", "Chair"));
    assert!(!wildcard_match_case_insensitive("Ch*r?", "Table"));

    // Pathological backtracking input for naive recursive globs must complete cleanly.
    let nasty_pat = "*a*a*a*a*a*a*a*a*a*a*a*a*b";
    let nasty_txt = "a".repeat(200);
    assert!(!wildcard_match_case_insensitive(nasty_pat, &nasty_txt));

    let mut doc = BlockDocument::new();
    for (idx, name) in ["Chair1", "ChalkrA", "Chair", "Table"].iter().enumerate() {
        doc.add_definition(BlockDefinition {
            id: def_id((idx + 1) as u8),
            name: (*name).to_string(),
            description: String::new(),
            url: String::new(),
            members: Vec::new(),
        })
        .expect("add block");
    }

    let rows = doc
        .query(&BlockManagerQuery {
            search: "Ch*r?".to_string(),
            show_unused: true,
            show_nested_members: true,
        })
        .expect("wildcard query");
    let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["Chair1", "ChalkrA"]);
}

#[test]
fn filters_show_unused_and_show_nested_members_work_cleanly() {
    let mut doc = BlockDocument::new();
    let nested_only_id = def_id(1);
    let parent_id = def_id(2);
    let unused_id = def_id(3);

    doc.add_definition(BlockDefinition {
        id: nested_only_id,
        name: "NestedOnly".to_string(),
        description: String::new(),
        url: String::new(),
        members: vec![geom_member(obj_id(1, 1), MemberGeometryKind::Curve, "Edge")],
    })
    .expect("add NestedOnly");
    doc.add_definition(BlockDefinition {
        id: parent_id,
        name: "Parent".to_string(),
        description: String::new(),
        url: String::new(),
        members: vec![nested_member(obj_id(2, 1), nested_only_id, "Child")],
    })
    .expect("add Parent");
    doc.add_definition(BlockDefinition {
        id: unused_id,
        name: "UnusedDef".to_string(),
        description: String::new(),
        url: String::new(),
        members: Vec::new(),
    })
    .expect("add UnusedDef");

    doc.add_instance(instance(obj_id(0x20, 1), parent_id, "P1", true, false))
        .expect("add Parent instance");

    // Default (both true): all 3 definitions, Parent includes nested_members breakdown.
    let all = doc.query(&BlockManagerQuery::default()).expect("all");
    assert_eq!(all.len(), 3);
    let parent_row = all
        .iter()
        .find(|r| r.definition_id == parent_id)
        .expect("Parent row");
    assert_eq!(parent_row.nested_members.len(), 1);
    assert_eq!(parent_row.nested_members[0].name, "NestedOnly");

    // show_unused = false hides UnusedDef.
    let used_only = doc
        .query(&BlockManagerQuery {
            search: String::new(),
            show_unused: false,
            show_nested_members: true,
        })
        .expect("used_only");
    let used_names: Vec<&str> = used_only.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(used_names, vec!["NestedOnly", "Parent"]);

    // show_nested_members = false hides NestedOnly and omits nested_members breakdown on Parent.
    let no_nested = doc
        .query(&BlockManagerQuery {
            search: String::new(),
            show_unused: false,
            show_nested_members: false,
        })
        .expect("no_nested");
    assert_eq!(no_nested.len(), 1);
    assert_eq!(no_nested[0].name, "Parent");
    assert!(no_nested[0].nested_members.is_empty());
}

#[test]
fn delete_nested_refuses_with_parent_name_and_delete_undo_restores_exact_ids() {
    let mut doc = BlockDocument::new();
    let master = sample_master();
    doc.insert_analytic_master(master.clone())
        .expect("insert analytic master");

    let inner_id = def_id(1);
    let outer_id = def_id(2);
    let standalone_id = def_id(3);

    doc.add_definition(BlockDefinition {
        id: inner_id,
        name: "InnerPin".to_string(),
        description: String::new(),
        url: String::new(),
        members: vec![geom_member(obj_id(1, 1), MemberGeometryKind::Solid, "Pin")],
    })
    .expect("add InnerPin");

    doc.add_definition(BlockDefinition {
        id: outer_id,
        name: "OuterAssembly".to_string(),
        description: String::new(),
        url: String::new(),
        members: vec![nested_member(obj_id(2, 1), inner_id, "PinRef")],
    })
    .expect("add OuterAssembly");

    doc.add_definition(BlockDefinition {
        id: standalone_id,
        name: "Chair".to_string(),
        description: "Office chair".to_string(),
        url: String::new(),
        members: vec![
            geom_member(obj_id(3, 1), MemberGeometryKind::Solid, "Seat"),
            geom_member(obj_id(3, 2), MemberGeometryKind::Curve, "Frame"),
        ],
    })
    .expect("add Chair");

    let inst_a = obj_id(0x30, 1);
    let inst_b = obj_id(0x30, 2);
    doc.add_instance(instance(inst_a, standalone_id, "Chair_A", true, false))
        .expect("add Chair_A");
    doc.add_instance(instance(inst_b, standalone_id, "Chair_B", true, false))
        .expect("add Chair_B");

    // 1. Delete of nested definition is refused and names containing definition.
    let err = doc
        .execute(BlockManagerAction::Delete {
            definition_id: inner_id,
        })
        .expect_err("nested delete must refuse");
    match &err {
        BlockError::DefinitionIsNested {
            target_name,
            containing_definitions,
            ..
        } => {
            assert_eq!(target_name, "InnerPin");
            assert_eq!(containing_definitions, &vec!["OuterAssembly".to_string()]);
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(err.to_string().contains("OuterAssembly"));
    assert_eq!(doc.undo_depth(), 0);
    assert!(doc.definitions().contains_key(&inner_id));

    // 2. Delete of unnested Chair removes definition + both instances in ONE Undo step.
    let outcome = doc
        .execute(BlockManagerAction::Delete {
            definition_id: standalone_id,
        })
        .expect("unnested delete succeeds");
    assert_eq!(
        outcome,
        BlockActionOutcome::Deleted {
            definition_id: standalone_id,
            definition_name: "Chair".to_string(),
            deleted_instance_ids: vec![inst_a, inst_b],
        }
    );
    assert_eq!(doc.undo_depth(), 1);
    assert!(!doc.definitions().contains_key(&standalone_id));
    assert!(!doc.top_level_instances().contains_key(&inst_a));
    assert!(!doc.top_level_instances().contains_key(&inst_b));

    // 3. Undo restores definition and all deleted instances with original IDs unchanged.
    doc.undo().expect("undo delete");
    assert_eq!(doc.undo_depth(), 0);
    assert_eq!(doc.redo_depth(), 1);
    let restored_def = doc
        .definitions()
        .get(&standalone_id)
        .expect("Chair definition restored with same ID");
    assert_eq!(restored_def.name, "Chair");
    assert_eq!(restored_def.members[0].object_id, obj_id(3, 1));
    assert_eq!(restored_def.members[1].object_id, obj_id(3, 2));
    assert!(doc.top_level_instances().contains_key(&inst_a));
    assert!(doc.top_level_instances().contains_key(&inst_b));
    assert_eq!(doc.analytic_masters().get(&master.id), Some(&master));
}

#[test]
fn rename_duplicate_info_select_insert_and_purge_unused_work_cleanly() {
    let mut doc = BlockDocument::new();
    let master = sample_master();
    doc.insert_analytic_master(master.clone())
        .expect("insert master");

    let chair_id = def_id(1);
    let table_id = def_id(2);
    let unused_inner_id = def_id(3);
    let unused_outer_id = def_id(4);

    doc.add_definition(BlockDefinition {
        id: chair_id,
        name: "Chair".to_string(),
        description: "Dining chair".to_string(),
        url: "https://example.invalid/chair".to_string(),
        members: vec![
            geom_member(obj_id(1, 1), MemberGeometryKind::Solid, "Seat"),
            geom_member(obj_id(1, 2), MemberGeometryKind::Curve, "Outline"),
        ],
    })
    .expect("add Chair");

    doc.add_definition(BlockDefinition {
        id: table_id,
        name: "Table".to_string(),
        description: String::new(),
        url: String::new(),
        members: vec![nested_member(obj_id(2, 1), chair_id, "ChairSlot")],
    })
    .expect("add Table");

    doc.add_definition(BlockDefinition {
        id: unused_inner_id,
        name: "UnusedInner".to_string(),
        description: String::new(),
        url: String::new(),
        members: Vec::new(),
    })
    .expect("add UnusedInner");

    doc.add_definition(BlockDefinition {
        id: unused_outer_id,
        name: "UnusedOuter".to_string(),
        description: String::new(),
        url: String::new(),
        members: vec![nested_member(obj_id(4, 1), unused_inner_id, "Sub")],
    })
    .expect("add UnusedOuter");

    let vis_unlocked = obj_id(0x40, 1);
    let hidden_inst = obj_id(0x40, 2);
    let locked_inst = obj_id(0x40, 3);
    doc.add_instance(instance(vis_unlocked, chair_id, "Chair_1", true, false))
        .expect("add visible unlocked Chair");
    doc.add_instance(instance(hidden_inst, chair_id, "Chair_2", false, false))
        .expect("add hidden Chair");
    doc.add_instance(instance(locked_inst, chair_id, "Chair_3", true, true))
        .expect("add locked Chair");
    doc.add_instance(instance(obj_id(0x41, 1), table_id, "Table_1", true, false))
        .expect("add Table_1");

    // SelectInstances selects only visible unlocked top-level instances (no Undo record).
    let sel = doc
        .execute(BlockManagerAction::SelectInstances {
            definition_id: chair_id,
        })
        .expect("SelectInstances");
    assert_eq!(
        sel,
        BlockActionOutcome::InstancesSelected {
            definition_id: chair_id,
            definition_name: "Chair".to_string(),
            selected_instance_ids: vec![vis_unlocked],
            skipped_hidden: 1,
            skipped_locked: 1,
        }
    );
    assert_eq!(doc.selected_ids().len(), 1);
    assert!(doc.selected_ids().contains(&vis_unlocked));
    assert_eq!(doc.undo_depth(), 0);

    // Insert emits InsertIntent without mutating document.
    let insert = doc
        .execute(BlockManagerAction::Insert {
            definition_id: chair_id,
        })
        .expect("Insert");
    assert_eq!(
        insert,
        BlockActionOutcome::InsertIntent {
            definition_id: chair_id,
            definition_name: "Chair".to_string(),
        }
    );
    assert_eq!(doc.undo_depth(), 0);

    // Info returns full breakdown + nested parents.
    let info_out = doc
        .execute(BlockManagerAction::Info {
            definition_id: chair_id,
        })
        .expect("Info");
    match info_out {
        BlockActionOutcome::Info(info) => {
            assert_eq!(info.name, "Chair");
            assert_eq!(info.description, "Dining chair");
            assert_eq!(info.url, "https://example.invalid/chair");
            assert_eq!(info.top_level_instances, 3);
            assert_eq!(info.nested_instances, 1);
            assert_eq!(info.total_instances, 4);
            assert_eq!(info.member_count, 2);
            assert_eq!(info.geometry_member_count, 2);
            assert_eq!(info.nested_member_count, 0);
            assert_eq!(info.member_breakdown.get("Solid"), Some(&1));
            assert_eq!(info.member_breakdown.get("Curve"), Some(&1));
            assert_eq!(info.nested_in_parents.len(), 1);
            assert_eq!(info.nested_in_parents[0].name, "Table");
            assert!(!info.is_unused);
        }
        other => panic!("unexpected Info outcome: {other:?}"),
    }

    // Rename refuses collision case-insensitively and refuses empty name.
    assert!(matches!(
        doc.execute(BlockManagerAction::Rename {
            definition_id: chair_id,
            new_name: "tAbLe".to_string(),
        }),
        Err(BlockError::DuplicateName { .. })
    ));
    assert!(matches!(
        doc.execute(BlockManagerAction::Rename {
            definition_id: chair_id,
            new_name: "   ".to_string(),
        }),
        Err(BlockError::EmptyName)
    ));
    assert_eq!(doc.undo_depth(), 0);

    // Valid rename works in 1 Undo step.
    let renamed = doc
        .execute(BlockManagerAction::Rename {
            definition_id: chair_id,
            new_name: "Armchair".to_string(),
        })
        .expect("valid rename");
    assert_eq!(
        renamed,
        BlockActionOutcome::Renamed {
            definition_id: chair_id,
            old_name: "Chair".to_string(),
            new_name: "Armchair".to_string(),
        }
    );
    assert_eq!(doc.undo_depth(), 1);

    // Duplicate clones with unique auto-name and explicit-name collision refusal.
    assert!(matches!(
        doc.execute(BlockManagerAction::Duplicate {
            definition_id: chair_id,
            new_name: Some("table".to_string()),
        }),
        Err(BlockError::DuplicateName { .. })
    ));
    let dup = doc
        .execute(BlockManagerAction::Duplicate {
            definition_id: chair_id,
            new_name: None,
        })
        .expect("auto duplicate");
    let dup_id = match dup {
        BlockActionOutcome::Duplicated {
            source_definition_id,
            new_definition_id,
            new_name,
        } => {
            assert_eq!(source_definition_id, chair_id);
            assert_ne!(new_definition_id, NIL_ID);
            assert_ne!(new_definition_id, chair_id);
            assert_eq!(new_name, "Armchair Copy");
            new_definition_id
        }
        other => panic!("unexpected Duplicate outcome: {other:?}"),
    };
    assert_eq!(doc.undo_depth(), 2);

    // PurgeUnused removes Armchair Copy, UnusedOuter, and UnusedInner in ONE Undo step.
    let purged = doc
        .execute(BlockManagerAction::PurgeUnused)
        .expect("PurgeUnused");
    match purged {
        BlockActionOutcome::PurgedUnused { purged_definitions } => {
            let names: Vec<String> = purged_definitions.into_iter().map(|(_, n)| n).collect();
            assert_eq!(names, vec!["Armchair Copy", "UnusedInner", "UnusedOuter"]);
        }
        other => panic!("unexpected PurgeUnused outcome: {other:?}"),
    }
    assert_eq!(doc.undo_depth(), 3);
    assert!(!doc.definitions().contains_key(&dup_id));
    assert!(!doc.definitions().contains_key(&unused_outer_id));
    assert!(!doc.definitions().contains_key(&unused_inner_id));
    assert!(doc.definitions().contains_key(&chair_id));
    assert!(doc.definitions().contains_key(&table_id));

    // Undo PurgeUnused restores all 3 purged definitions with their original IDs.
    doc.undo().expect("undo purge");
    assert!(doc.definitions().contains_key(&dup_id));
    assert!(doc.definitions().contains_key(&unused_outer_id));
    assert!(doc.definitions().contains_key(&unused_inner_id));
    assert_eq!(doc.analytic_masters().get(&master.id), Some(&master));
}
