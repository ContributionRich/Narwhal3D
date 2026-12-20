// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for `other_commands::block_manager::v1` (#987) backed by `narwhal_document_core::blocks`.

use narwhal_command_core::other_commands::block_manager::v1::{
    descriptor, natural_cmp, wildcard_match_case_insensitive, AffineTransform4x4, AppliedPlanV1,
    BlockActionV1, BlockDefinition, BlockDefinitionId, BlockInstance, BlockLinkMode, BlockMember,
    BlockMemberKind, BlockPromptStageV1, BlockQueryV1, BlockTable, CPlaneFrameV1, CorrelationV1,
    ErrorCodeV1, EventV1, EventValueV1, FamilyInputV1, FamilyNoChangeV1, FamilyPlanV1,
    FamilyPromptV1, FamilyServiceKindV1, FamilyServiceRequestV1, FamilyServiceResultV1,
    HistoryIntentV1, InputV1, MemberGeometryKind, ObjectId, ObjectState, ParsedInputV1,
    ServiceActionKindV1, ServiceCorrelationV1, ServiceReplyV1, Session, StepOutcomeV1,
    COMMAND_NAME, MAX_BLOCK_NAME_BYTES, MAX_TEXT_FIELD_BYTES, SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [0x42; 16];
const DOC_OTHER: [u8; 16] = [0x99; 16];
const SESSION_1: u64 = 101;
const SESSION_2: u64 = 102;
const REV_1: u64 = 5;
const DEFAULT_LAYER: u64 = 1;

fn corr(session_id: u64, request_id: u64, document_id: [u8; 16], revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id,
        document_revision: revision,
    }
}

fn def_record(
    id: BlockDefinitionId,
    name: &str,
    description: &str,
    url: &str,
    members: Vec<BlockMember>,
) -> BlockDefinition {
    BlockDefinition {
        id,
        name: name.to_string(),
        description: description.to_string(),
        url: url.to_string(),
        url_description: String::new(),
        base_point: [0.0, 0.0, 0.0],
        link_mode: BlockLinkMode::Embedded,
        link_path: None,
        members,
    }
}

fn geom_member(id: ObjectId, kind: MemberGeometryKind) -> BlockMember {
    BlockMember {
        id,
        layer_id: DEFAULT_LAYER,
        kind: BlockMemberKind::Geometry {
            object_id: id,
            kind,
        },
    }
}

fn nested_member(id: ObjectId, definition_id: BlockDefinitionId) -> BlockMember {
    BlockMember {
        id,
        layer_id: DEFAULT_LAYER,
        kind: BlockMemberKind::NestedInstance {
            instance_id: id,
            definition_id,
            transform: AffineTransform4x4::IDENTITY,
        },
    }
}

fn inst_record(
    id: ObjectId,
    definition_id: BlockDefinitionId,
    state: ObjectState,
) -> BlockInstance {
    BlockInstance {
        id,
        definition_id,
        transform: AffineTransform4x4::IDENTITY,
        layer_id: DEFAULT_LAYER,
        state,
        group_ids: Vec::new(),
    }
}

fn make_input(session_id: u64, table: BlockTable, query: BlockQueryV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, 1, DOC_D, REV_1),
        operands: Vec::new(),
        frame: Some(CPlaneFrameV1::WORLD_TOP),
        family: FamilyInputV1 { table, query },
    }
}

fn parsed_event(session_id: u64, request_id: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, DOC_D, REV_1),
        value: EventValueV1::Parsed(parsed),
    }
}

fn service_reply(
    session_id: u64,
    request_id: u64,
    service_request_id: u64,
    kind: FamilyServiceKindV1,
    table: BlockTable,
) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, DOC_D, REV_1),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id,
                service_request_id,
                document_id: DOC_D,
                base_revision: REV_1,
                kind,
            },
            result: FamilyServiceResultV1::BlockStateVerified { table },
        }),
    }
}

fn two_level_table() -> BlockTable {
    let mut table = BlockTable::new();
    let inner_id: BlockDefinitionId = 1;
    let outer_id: BlockDefinitionId = 2;
    let unused_id: BlockDefinitionId = 3;

    table
        .add_definition(def_record(
            inner_id,
            "Inner",
            "Fastener sub-assembly",
            "https://example.invalid/inner",
            vec![
                geom_member(101, MemberGeometryKind::Solid),
                geom_member(102, MemberGeometryKind::Curve),
            ],
        ))
        .expect("add Inner");
    table
        .add_definition(def_record(
            outer_id,
            "Outer",
            "Main frame",
            "",
            vec![
                geom_member(201, MemberGeometryKind::Polysurface),
                nested_member(202, inner_id),
                nested_member(203, inner_id),
            ],
        ))
        .expect("add Outer");
    table
        .add_definition(def_record(unused_id, "UnusedBlock", "", "", Vec::new()))
        .expect("add UnusedBlock");

    table
        .add_instance(inst_record(1001, outer_id, ObjectState::Normal))
        .expect("inst outer 1");
    table
        .add_instance(inst_record(1002, outer_id, ObjectState::Normal))
        .expect("inst outer 2");
    table
        .add_instance(inst_record(1003, outer_id, ObjectState::Normal))
        .expect("inst outer 3");
    table
        .add_instance(inst_record(1101, inner_id, ObjectState::Normal))
        .expect("inst inner 1");

    table
}

#[test]
fn descriptor_validates_and_matches_command_name() {
    let desc = descriptor();
    assert!(desc.validate().is_ok());
    assert_eq!(desc.name, COMMAND_NAME);
    assert_eq!(desc.name, "BlockManager");
}

#[test]
fn begin_computes_shared_table_counts_natural_sort_wildcard_and_filters() {
    let table = two_level_table();
    let (_, step) =
        Session::begin(make_input(SESSION_1, table, BlockQueryV1::default())).expect("begin");

    let view = match step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 { view, stage, .. },
            ..
        } => {
            assert_eq!(stage, BlockPromptStageV1::Panel);
            view
        }
        other => panic!("expected Panel AwaitInput, got {other:?}"),
    };

    assert_eq!(view.total_definitions, 3);
    assert_eq!(view.rows.len(), 3);
    let inner = view
        .rows
        .iter()
        .find(|r| r.name == "Inner")
        .expect("Inner row");
    assert_eq!(inner.top_level_instances, 1);
    assert_eq!(inner.nested_instances, 2);
    assert_eq!(inner.total_instances, 3);
    assert_eq!(inner.member_count, 2);
    assert!(!inner.is_unused);

    // Natural sort order via shared `natural_cmp`: Block 1, Block 2, Block 3, Block 10.
    let mut numbered_table = BlockTable::new();
    for (i, name) in ["Block 10", "Block 2", "Block 1", "Block 3"]
        .iter()
        .enumerate()
    {
        numbered_table
            .add_definition(def_record((i + 1) as u64, name, "", "", Vec::new()))
            .expect("add numbered");
    }
    let (_, num_step) = Session::begin(make_input(
        SESSION_1,
        numbered_table,
        BlockQueryV1::default(),
    ))
    .expect("numbered begin");
    if let StepOutcomeV1::AwaitInput { prompt, .. } = num_step.outcome {
        let names: Vec<&str> = prompt.view.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["Block 1", "Block 2", "Block 3", "Block 10"]);
    } else {
        panic!("expected AwaitInput");
    }

    // Wildcard search via shared `wildcard_match_case_insensitive`.
    assert!(wildcard_match_case_insensitive("Ch*r?", "Chair1"));
    assert!(wildcard_match_case_insensitive("Ch*r?", "ChalkrA"));
    assert!(!wildcard_match_case_insensitive("Ch*r?", "Chair"));
    assert!(!wildcard_match_case_insensitive("Ch*r?", "Table"));
    assert!(natural_cmp("Block 2", "Block 10").is_lt());

    let mut search_table = BlockTable::new();
    for (i, name) in ["Chair1", "ChalkrA", "Chair", "Table"].iter().enumerate() {
        search_table
            .add_definition(def_record((i + 1) as u64, name, "", "", Vec::new()))
            .expect("add search def");
    }
    let (mut sess, _) =
        Session::begin(make_input(SESSION_1, search_table, BlockQueryV1::default()))
            .expect("search begin");
    let filtered = sess
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::SetSearch("Ch*r?".to_string()),
        ))
        .expect("set search");
    if let StepOutcomeV1::AwaitInput { prompt, .. } = filtered.outcome {
        let names: Vec<&str> = prompt.view.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["Chair1", "ChalkrA"]);
    } else {
        panic!("expected filtered AwaitInput");
    }
}

#[test]
fn filters_show_unused_and_show_nested_members_in_session() {
    let mut table = BlockTable::new();
    let nested_only = 1;
    let parent = 2;
    let unused = 3;
    table
        .add_definition(def_record(nested_only, "NestedOnly", "", "", Vec::new()))
        .expect("nested_only");
    table
        .add_definition(def_record(
            parent,
            "Parent",
            "",
            "",
            vec![nested_member(201, nested_only)],
        ))
        .expect("parent");
    table
        .add_definition(def_record(unused, "Unused", "", "", Vec::new()))
        .expect("unused");
    table
        .add_instance(inst_record(1001, parent, ObjectState::Normal))
        .expect("parent inst");

    let (mut sess, _) =
        Session::begin(make_input(SESSION_1, table, BlockQueryV1::default())).expect("begin");

    let s2 = sess
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::SetShowUnused(false),
        ))
        .expect("hide unused");
    if let StepOutcomeV1::AwaitInput { prompt, .. } = s2.outcome {
        let names: Vec<&str> = prompt.view.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["NestedOnly", "Parent"]);
    } else {
        panic!("expected AwaitInput");
    }

    let s3 = sess
        .feed(parsed_event(
            SESSION_1,
            3,
            ParsedInputV1::SetShowNestedMembers(false),
        ))
        .expect("hide nested members");
    if let StepOutcomeV1::AwaitInput { prompt, .. } = s3.outcome {
        assert_eq!(prompt.view.rows.len(), 1);
        assert_eq!(prompt.view.rows[0].name, "Parent");
        assert!(prompt.view.rows[0].nested_members.is_empty());
    } else {
        panic!("expected AwaitInput");
    }
}

#[test]
fn delete_nested_refuses_with_parent_name_and_unnested_delete_applies_to_shared_table() {
    let mut table = two_level_table();
    let inner_id = 1;
    let outer_id = 2;

    // 1. Delete nested Inner refuses and names "Outer".
    let (mut sess, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("begin");

    let refused = sess
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Action(BlockActionV1::Delete {
                definition_id: inner_id,
            }),
        ))
        .expect("nested delete step");
    match refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(!terminal);
            assert_eq!(error.code, ErrorCodeV1::DefinitionIsNested);
            assert!(error.diagnostic.contains("Outer"));
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert!(!sess.is_closed());

    // 2. Delete unnested Outer prompts confirmation, emits plan, and removes from BlockTable.
    let confirm_step = sess
        .feed(parsed_event(
            SESSION_1,
            3,
            ParsedInputV1::Action(BlockActionV1::Delete {
                definition_id: outer_id,
            }),
        ))
        .expect("delete prompt");
    assert!(matches!(
        confirm_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                stage: BlockPromptStageV1::AwaitDeleteConfirm,
                ..
            },
            ..
        }
    ));

    let svc_step = sess
        .feed(parsed_event(SESSION_1, 4, ParsedInputV1::Confirm(true)))
        .expect("confirm delete");
    let svc_req_id = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(
                request.request,
                FamilyServiceRequestV1::ResolveBlockAction {
                    action: ServiceActionKindV1::Delete,
                    target_definition_id: Some(outer_id),
                    target_instance_ids: vec![1001, 1002, 1003],
                    purged_definition_ids: Vec::new(),
                }
            );
            request.correlation.service_request_id
        }
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let ready = sess
        .feed(service_reply(
            SESSION_1,
            5,
            svc_req_id,
            FamilyServiceKindV1::ResolveBlockAction,
            table.clone(),
        ))
        .expect("service reply");
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert!(plan.validate().is_ok());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(plan.consume_ids, vec![1001, 1002, 1003]);
    assert!(matches!(
        plan.family,
        FamilyPlanV1::DeleteDefinition {
            definition_id,
            ref definition_name,
            ..
        } if definition_id == outer_id && definition_name == "Outer"
    ));
    assert!(plan.verify_preconditions(DOC_D, REV_1, &table).is_ok());

    let applied = plan.apply_to_table(&mut table).expect("apply delete");
    assert_eq!(
        applied,
        AppliedPlanV1::Deleted {
            definition_id: outer_id
        }
    );
    assert!(table.definition(outer_id).is_none());
    assert_eq!(table.instance_count(), 1);
    assert_eq!(table.nested_use_count(inner_id), 0);
}

#[test]
fn select_instances_insert_rename_duplicate_metadata_info_and_purge_unused_flows() {
    let mut table = two_level_table();
    let inner_id = 1;
    let outer_id = 2;
    table
        .add_instance(inst_record(1102, inner_id, ObjectState::Hidden))
        .expect("hidden inner");
    table
        .add_instance(inst_record(1103, inner_id, ObjectState::Locked))
        .expect("locked inner");

    // 1. SelectInstances selects only visible unlocked instance.
    let (mut s_sel, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("begin sel");
    let s_req = s_sel
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Action(BlockActionV1::SelectInstances {
                definition_id: inner_id,
            }),
        ))
        .expect("select action");
    let req_id = match s_req.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let s_ready = s_sel
        .feed(service_reply(
            SESSION_1,
            3,
            req_id,
            FamilyServiceKindV1::ResolveBlockAction,
            table.clone(),
        ))
        .expect("select ready");
    if let StepOutcomeV1::Ready { plan } = s_ready.outcome {
        assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
        assert!(plan.consume_ids.is_empty());
        assert_eq!(
            plan.family,
            FamilyPlanV1::SelectInstances {
                definition_id: inner_id,
                definition_name: "Inner".to_string(),
                instance_ids: vec![1101],
                skipped_hidden: 1,
                skipped_locked: 1,
            }
        );
        assert!(plan.verify_preconditions(DOC_D, REV_1, &table).is_ok());
    } else {
        panic!("expected Ready");
    }

    // 2. Info populates DefinitionInfoV1 and stays in Panel; Insert emits Insert intent.
    let (mut s_info, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("begin info");
    let info_step = s_info
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Action(BlockActionV1::Info {
                definition_id: inner_id,
            }),
        ))
        .expect("info step");
    if let StepOutcomeV1::AwaitInput { prompt, .. } = info_step.outcome {
        let info = prompt.last_info.expect("last_info populated");
        assert_eq!(info.name, "Inner");
        assert_eq!(info.description, "Fastener sub-assembly");
        assert_eq!(info.url, "https://example.invalid/inner");
        assert_eq!(info.top_level_instances, 3);
        assert_eq!(info.nested_instances, 2);
        assert_eq!(info.total_instances, 5);
        assert_eq!(info.nested_in_parents.len(), 1);
        assert_eq!(info.nested_in_parents[0].name, "Outer");
        assert_eq!(info.nested_in_parents[0].occurrences_in_parent, 2);
    } else {
        panic!("expected AwaitInput");
    }

    let ins_req = s_info
        .feed(parsed_event(
            SESSION_1,
            3,
            ParsedInputV1::Action(BlockActionV1::Insert {
                definition_id: outer_id,
            }),
        ))
        .expect("insert");
    let ins_req_id = match ins_req.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let ins_ready = s_info
        .feed(service_reply(
            SESSION_1,
            4,
            ins_req_id,
            FamilyServiceKindV1::ResolveBlockAction,
            table.clone(),
        ))
        .expect("insert ready");
    if let StepOutcomeV1::Ready { plan } = ins_ready.outcome {
        assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
        assert_eq!(
            plan.family,
            FamilyPlanV1::Insert {
                definition_id: outer_id,
                definition_name: "Outer".to_string(),
            }
        );
    } else {
        panic!("expected Insert Ready");
    }

    // 3. Rename refuses case-insensitive duplicate ("oUtEr") and renames in shared BlockTable.
    let (mut s_ren, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("begin rename");
    let ren_refused = s_ren
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Action(BlockActionV1::Rename {
                definition_id: inner_id,
                new_name: Some("oUtEr".to_string()),
            }),
        ))
        .expect("rename collision");
    assert!(matches!(
        ren_refused.outcome,
        StepOutcomeV1::Refused {
            error,
            terminal: false
        } if error.code == ErrorCodeV1::DuplicateDefinitionName
    ));

    let ren_prompt = s_ren
        .feed(parsed_event(
            SESSION_1,
            3,
            ParsedInputV1::Action(BlockActionV1::Rename {
                definition_id: inner_id,
                new_name: None,
            }),
        ))
        .expect("rename prompt");
    assert!(matches!(
        ren_prompt.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                stage: BlockPromptStageV1::AwaitRenameName,
                ..
            },
            ..
        }
    ));
    let ren_svc = s_ren
        .feed(parsed_event(
            SESSION_1,
            4,
            ParsedInputV1::SuppliedName("InnerBolt".to_string()),
        ))
        .expect("rename supplied");
    let ren_req_id = match ren_svc.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let ren_ready = s_ren
        .feed(service_reply(
            SESSION_1,
            5,
            ren_req_id,
            FamilyServiceKindV1::ResolveBlockAction,
            table.clone(),
        ))
        .expect("rename ready");
    if let StepOutcomeV1::Ready { plan } = ren_ready.outcome {
        assert_eq!(
            plan.history_intent,
            HistoryIntentV1::ExistingSingleRecordOnApply
        );
        assert!(matches!(
            plan.family,
            FamilyPlanV1::Rename {
                ref old_name,
                ref new_name,
                ..
            } if old_name == "Inner" && new_name == "InnerBolt"
        ));
        let mut renamed_table = table.clone();
        let applied = plan
            .apply_to_table(&mut renamed_table)
            .expect("apply rename");
        assert_eq!(
            applied,
            AppliedPlanV1::Renamed {
                definition_id: inner_id,
                new_name: "InnerBolt".to_string(),
            }
        );
        assert_eq!(
            renamed_table.definition(inner_id).map(|d| d.name.as_str()),
            Some("InnerBolt")
        );
    } else {
        panic!("expected Rename Ready");
    }

    // 4. Duplicate with Enter accepts auto-unique suggested name "Inner Copy" and clones via shared table.
    let (mut s_dup, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("begin dup");
    let dup_prompt = s_dup
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Action(BlockActionV1::Duplicate {
                definition_id: inner_id,
                new_name: None,
            }),
        ))
        .expect("dup prompt");
    assert!(matches!(
        dup_prompt.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                stage: BlockPromptStageV1::AwaitDuplicateName,
                suggested_name: Some(ref s),
                ..
            },
            ..
        } if s == "Inner Copy"
    ));
    let dup_svc = s_dup
        .feed(parsed_event(SESSION_1, 3, ParsedInputV1::Enter))
        .expect("accept suggested dup");
    let dup_req_id = match dup_svc.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let dup_ready = s_dup
        .feed(service_reply(
            SESSION_1,
            4,
            dup_req_id,
            FamilyServiceKindV1::ResolveBlockAction,
            table.clone(),
        ))
        .expect("dup ready");
    if let StepOutcomeV1::Ready { plan } = dup_ready.outcome {
        assert!(matches!(
            plan.family,
            FamilyPlanV1::Duplicate { ref new_name, .. } if new_name == "Inner Copy"
        ));
        let mut dup_table = table.clone();
        let applied = plan
            .apply_to_table(&mut dup_table)
            .expect("apply duplicate");
        match applied {
            AppliedPlanV1::Duplicated { new_definition_id } => {
                assert_eq!(
                    dup_table
                        .definition(new_definition_id)
                        .map(|d| d.name.as_str()),
                    Some("Inner Copy")
                );
            }
            other => panic!("expected Duplicated, got {other:?}"),
        }
    } else {
        panic!("expected Duplicate Ready");
    }

    // 5. UpdateMetadata validates, emits ExistingSingleRecordOnApply plan, and updates BlockTable.
    let (mut s_meta, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("begin meta");
    let meta_bad = s_meta
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Action(BlockActionV1::UpdateMetadata {
                definition_id: inner_id,
                description: "Updated".to_string(),
                url: "https://example.invalid/v2".to_string(),
                url_description: "Spec".to_string(),
                base_point: [f64::NAN, 0.0, 0.0],
                link_mode: BlockLinkMode::EmbeddedAndLinked,
                link_path: Some("parts/inner.3dm".to_string()),
            }),
        ))
        .expect_err("non-finite base_point rejected");
    assert_eq!(meta_bad.code, ErrorCodeV1::NonFinite);
    assert_eq!(s_meta.last_accepted_request_id(), 1);

    let meta_svc = s_meta
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Action(BlockActionV1::UpdateMetadata {
                definition_id: inner_id,
                description: "Updated fastener".to_string(),
                url: "https://example.invalid/v2".to_string(),
                url_description: "Spec v2".to_string(),
                base_point: [1.5, 2.5, 0.0],
                link_mode: BlockLinkMode::EmbeddedAndLinked,
                link_path: Some("parts/inner.3dm".to_string()),
            }),
        ))
        .expect("meta service");
    let meta_req_id = match meta_svc.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let meta_ready = s_meta
        .feed(service_reply(
            SESSION_1,
            3,
            meta_req_id,
            FamilyServiceKindV1::ResolveBlockAction,
            table.clone(),
        ))
        .expect("meta ready");
    if let StepOutcomeV1::Ready { plan } = meta_ready.outcome {
        let mut meta_table = table.clone();
        let applied = plan
            .apply_to_table(&mut meta_table)
            .expect("apply metadata");
        assert_eq!(
            applied,
            AppliedPlanV1::MetadataUpdated {
                definition_id: inner_id
            }
        );
        let updated = meta_table.definition(inner_id).expect("updated def");
        assert_eq!(updated.description, "Updated fastener");
        assert_eq!(updated.base_point, [1.5, 2.5, 0.0]);
        assert_eq!(updated.link_mode, BlockLinkMode::EmbeddedAndLinked);
        assert_eq!(updated.link_path.as_deref(), Some("parts/inner.3dm"));
    } else {
        panic!("expected UpdateMetadata Ready");
    }

    // 6. PurgeUnused fixed-point removes UnusedBlock + UnusedParent in dependency order.
    let unused_parent = 4;
    table
        .add_definition(def_record(
            unused_parent,
            "UnusedParent",
            "",
            "",
            vec![nested_member(401, 3)],
        ))
        .expect("add UnusedParent");
    let (mut s_purge, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("begin purge");
    let purge_prompt = s_purge
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Action(BlockActionV1::PurgeUnused),
        ))
        .expect("purge prompt");
    assert!(matches!(
        purge_prompt.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                stage: BlockPromptStageV1::AwaitPurgeConfirm,
                ..
            },
            ..
        }
    ));
    let purge_svc = s_purge
        .feed(parsed_event(
            SESSION_1,
            3,
            ParsedInputV1::Text("Yes".to_string()),
        ))
        .expect("confirm purge");
    let purge_req_id = match purge_svc.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let purge_ready = s_purge
        .feed(service_reply(
            SESSION_1,
            4,
            purge_req_id,
            FamilyServiceKindV1::ResolveBlockAction,
            table.clone(),
        ))
        .expect("purge ready");
    if let StepOutcomeV1::Ready { plan } = purge_ready.outcome {
        assert_eq!(
            plan.history_intent,
            HistoryIntentV1::ExistingSingleRecordOnApply
        );
        if let FamilyPlanV1::PurgeUnused {
            ref purged_definitions,
        } = plan.family
        {
            let names: Vec<&str> = purged_definitions.iter().map(|(_, n)| n.as_str()).collect();
            assert_eq!(names, vec!["UnusedBlock", "UnusedParent"]);
        } else {
            panic!("expected PurgeUnused plan");
        }
        assert!(plan.verify_preconditions(DOC_D, REV_1, &table).is_ok());
        plan.apply_to_table(&mut table).expect("apply purge");
        assert!(table.definition(3).is_none());
        assert!(table.definition(unused_parent).is_none());
        assert_eq!(table.definition_count(), 2);
    } else {
        panic!("expected Ready");
    }

    // When nothing is unused, PurgeUnused emits NoChange.
    let (mut s_none, _) = Session::begin(make_input(SESSION_1, table, BlockQueryV1::default()))
        .expect("begin no purge");
    let none_step = s_none
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Action(BlockActionV1::PurgeUnused),
        ))
        .expect("no purge");
    assert_eq!(
        none_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NothingToPurge
        }
    );
}

#[test]
fn cancel_at_every_prompt_emits_no_plan_and_v1_controls_reject_cleanly() {
    let table = two_level_table();
    let outer_id = 2;

    // Cancel at Panel prompt.
    let (mut s1, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("s1");
    let c1 = s1
        .feed(parsed_event(SESSION_1, 2, ParsedInputV1::Cancel))
        .expect("cancel panel");
    assert_eq!(c1.outcome, StepOutcomeV1::Cancelled);
    assert!(s1.is_closed());
    assert!(matches!(
        s1.feed(parsed_event(SESSION_1, 3, ParsedInputV1::Cancel))
            .expect_err("closed")
            .code,
        ErrorCodeV1::AlreadyComplete
    ));

    // Cancel at Rename prompt.
    let (mut s2, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("s2");
    s2.feed(parsed_event(
        SESSION_1,
        2,
        ParsedInputV1::Action(BlockActionV1::Rename {
            definition_id: outer_id,
            new_name: None,
        }),
    ))
    .expect("rename prompt");
    let c2 = s2
        .feed(parsed_event(SESSION_1, 3, ParsedInputV1::Cancel))
        .expect("cancel rename");
    assert_eq!(c2.outcome, StepOutcomeV1::Cancelled);

    // Cancel at Duplicate prompt.
    let (mut s3, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("s3");
    s3.feed(parsed_event(
        SESSION_1,
        2,
        ParsedInputV1::Action(BlockActionV1::Duplicate {
            definition_id: outer_id,
            new_name: None,
        }),
    ))
    .expect("dup prompt");
    let c3 = s3
        .feed(parsed_event(SESSION_1, 3, ParsedInputV1::Cancel))
        .expect("cancel dup");
    assert_eq!(c3.outcome, StepOutcomeV1::Cancelled);

    // Cancel at Delete confirm prompt.
    let (mut s4, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("s4");
    s4.feed(parsed_event(
        SESSION_1,
        2,
        ParsedInputV1::Action(BlockActionV1::Delete {
            definition_id: outer_id,
        }),
    ))
    .expect("delete prompt");
    let c4 = s4
        .feed(parsed_event(SESSION_1, 3, ParsedInputV1::Cancel))
        .expect("cancel delete");
    assert_eq!(c4.outcome, StepOutcomeV1::Cancelled);

    // Cancel at Purge confirm prompt.
    let (mut s5, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("s5");
    s5.feed(parsed_event(
        SESSION_1,
        2,
        ParsedInputV1::Action(BlockActionV1::PurgeUnused),
    ))
    .expect("purge prompt");
    let c5 = s5
        .feed(parsed_event(SESSION_1, 3, ParsedInputV1::Cancel))
        .expect("cancel purge");
    assert_eq!(c5.outcome, StepOutcomeV1::Cancelled);

    // Cancel at AwaitService + V1 correlation/bounds/non-finite controls.
    let (mut s6, _) = Session::begin(make_input(
        SESSION_1,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("s6");
    let unsol = s6
        .feed(service_reply(
            SESSION_1,
            2,
            1,
            FamilyServiceKindV1::ResolveBlockAction,
            table.clone(),
        ))
        .expect_err("unsolicited service");
    assert_eq!(unsol.code, ErrorCodeV1::UnexpectedService);
    assert_eq!(s6.last_accepted_request_id(), 1);

    let mut bad_doc = parsed_event(SESSION_1, 2, ParsedInputV1::Cancel);
    bad_doc.correlation.document_id = DOC_OTHER;
    assert_eq!(
        s6.feed(bad_doc).expect_err("wrong doc").code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut stale = parsed_event(SESSION_1, 2, ParsedInputV1::Cancel);
    stale.correlation.document_revision = REV_1 + 1;
    assert_eq!(
        s6.feed(stale).expect_err("stale rev").code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(
        s6.feed(parsed_event(SESSION_1, 1, ParsedInputV1::Cancel))
            .expect_err("dup req")
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        s6.feed(parsed_event(SESSION_1, 3, ParsedInputV1::Cancel))
            .expect_err("out of order")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(
        s6.feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Point([f64::NAN, 0.0, 0.0]),
        ))
        .expect_err("non-finite")
        .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        s6.feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::SetSearch("x".repeat(MAX_TEXT_FIELD_BYTES + 1)),
        ))
        .expect_err("oversized text")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    let (mut s_other, _) = Session::begin(make_input(
        SESSION_2,
        table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("s_other");

    s6.feed(parsed_event(
        SESSION_1,
        2,
        ParsedInputV1::Action(BlockActionV1::Insert {
            definition_id: outer_id,
        }),
    ))
    .expect("enter AwaitService");
    assert_eq!(
        s6.feed(service_reply(
            SESSION_1,
            3,
            1,
            FamilyServiceKindV1::UnexpectedKindControl,
            table,
        ))
        .expect_err("wrong service kind")
        .code,
        ErrorCodeV1::ReplyMismatch
    );
    let c6 = s6
        .feed(parsed_event(SESSION_1, 3, ParsedInputV1::Cancel))
        .expect("cancel at AwaitService");
    assert_eq!(c6.outcome, StepOutcomeV1::Cancelled);
    assert!(!s_other.is_closed());
    let s_other_step = s_other
        .feed(parsed_event(
            SESSION_2,
            2,
            ParsedInputV1::SetShowUnused(false),
        ))
        .expect("concurrent session continues independently");
    assert!(matches!(
        s_other_step.outcome,
        StepOutcomeV1::AwaitInput { .. }
    ));
}

#[test]
fn plan_validate_failure_leaves_session_open_and_duplicate_bounds_near_max_name() {
    // 1. Near-MAX_BLOCK_NAME_BYTES (256-byte) definition name with multi-byte UTF-8 produces a
    //    bounded auto-duplicate suggestion that validates cleanly and clones in BlockTable.
    let target_id = 10;
    let mut long_name = "ä".repeat((MAX_BLOCK_NAME_BYTES - 2) / 2);
    long_name.push('Z');
    assert!(long_name.len() <= MAX_BLOCK_NAME_BYTES);
    assert!(long_name.len() + " Copy".len() > MAX_BLOCK_NAME_BYTES);

    let mut long_table = BlockTable::new();
    long_table
        .add_definition(def_record(target_id, &long_name, "", "", Vec::new()))
        .expect("add long def");
    let (mut s_dup, _) = Session::begin(make_input(
        SESSION_1,
        long_table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("begin near-max duplicate");
    let dup_prompt = s_dup
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Action(BlockActionV1::Duplicate {
                definition_id: target_id,
                new_name: None,
            }),
        ))
        .expect("duplicate prompt");
    let suggested = match dup_prompt.outcome {
        StepOutcomeV1::AwaitInput {
            prompt:
                FamilyPromptV1 {
                    suggested_name: Some(name),
                    ..
                },
            ..
        } => {
            assert!(name.len() <= MAX_BLOCK_NAME_BYTES);
            assert!(name.ends_with(" Copy"));
            name
        }
        other => panic!("expected AwaitDuplicateName, got {other:?}"),
    };
    let svc_step = s_dup
        .feed(parsed_event(SESSION_1, 3, ParsedInputV1::Enter))
        .expect("accept bounded suggestion");
    let req_id = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let ready = s_dup
        .feed(service_reply(
            SESSION_1,
            4,
            req_id,
            FamilyServiceKindV1::ResolveBlockAction,
            long_table.clone(),
        ))
        .expect("bounded duplicate plan succeeds");
    if let StepOutcomeV1::Ready { plan } = ready.outcome {
        assert!(matches!(
            plan.family,
            FamilyPlanV1::Duplicate { ref new_name, .. } if *new_name == suggested
        ));
        plan.apply_to_table(&mut long_table)
            .expect("bounded duplicate applies to BlockTable");
        assert_eq!(long_table.definition_count(), 2);
    } else {
        panic!("expected Ready");
    }

    // 2. If PlanV1::validate() fails inside handle_service_reply (21_846 instances fits in
    //    BlockStateVerified < 65_536, while DeleteDefinition plan counts 3x + 1 > 65_536),
    //    feed() must return Err(LimitExceeded) without mutating watermark or closing the session.
    let mut small_table = BlockTable::new();
    small_table
        .add_definition(def_record(target_id, "HeavyBlock", "", "", Vec::new()))
        .expect("add heavy def");
    let (mut s_heavy, _) = Session::begin(make_input(
        SESSION_2,
        small_table.clone(),
        BlockQueryV1::default(),
    ))
    .expect("begin heavy delete");
    s_heavy
        .feed(parsed_event(
            SESSION_2,
            2,
            ParsedInputV1::Action(BlockActionV1::Delete {
                definition_id: target_id,
            }),
        ))
        .expect("delete confirm");
    let svc_heavy = s_heavy
        .feed(parsed_event(SESSION_2, 3, ParsedInputV1::Confirm(true)))
        .expect("confirm heavy delete");
    let heavy_req_id = match svc_heavy.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    for i in 1u64..=21_846 {
        small_table
            .add_instance(inst_record(i, target_id, ObjectState::Normal))
            .expect("add heavy inst");
    }
    let err = s_heavy
        .feed(service_reply(
            SESSION_2,
            4,
            heavy_req_id,
            FamilyServiceKindV1::ResolveBlockAction,
            small_table,
        ))
        .expect_err("oversized plan must fail validation");
    assert_eq!(err.code, ErrorCodeV1::LimitExceeded);
    assert!(!s_heavy.is_closed());
    assert_eq!(s_heavy.last_accepted_request_id(), 3);

    let cancel_step = s_heavy
        .feed(parsed_event(SESSION_2, 4, ParsedInputV1::Cancel))
        .expect("cancel after failed plan validation must succeed");
    assert_eq!(cancel_step.outcome, StepOutcomeV1::Cancelled);
    assert!(s_heavy.is_closed());
}
