// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for `other_commands::create_unique_block::v1` (#991)
//! ported onto the shared `narwhal_document_core::blocks` block table (#1270).

use narwhal_command_core::other_commands::create_unique_block::v1::{
    apply_plan_to_table, ActionV1, AffineTransform4x4, BlockDefIdV1, BlockDefinition,
    BlockDefinitionId, BlockError, BlockInstance, BlockLinkMode, BlockMember, BlockMemberKind,
    BlockOperationV1, BlockPromptStageV1, BlockTable, CorrelationV1, ErrorCodeV1, EventV1,
    EventValueV1, FamilyInputV1, FamilyPlanV1, FamilyServiceKindV1, FamilyServiceRequestV1,
    FamilyServiceResultV1, HistoryIntentV1, InputV1, InstanceRetargetV1, LayerId,
    MemberGeometryKind, NonInstanceObject, ObjectId, ObjectIdV1, ObjectState, OperandRefV1,
    ParsedInputV1, PlanV1, ServiceCorrelationV1, ServiceReplyV1, Session, StepOutcomeV1,
    MAX_BLOCK_NAME_BYTES, SCHEMA_VERSION_V1,
};
use std::collections::BTreeMap;

const DOC_D: [u8; 16] = [0x11; 16];
const DOC_OTHER: [u8; 16] = [0x99; 16];
const SESSION_S: u64 = 101;
const SESSION_S2: u64 = 102;
const REV_5: u64 = 5;

const LAYER_DEFAULT: LayerId = 1;
const LAYER_FURNITURE: LayerId = 2;

const DEF_LEG: BlockDefinitionId = 10;
const DEF_CHAIR: BlockDefinitionId = 11;
const DEF_TABLE: BlockDefinitionId = 12;
const DEF_CHAIR_1: BlockDefinitionId = 13;

const INST_1: ObjectId = 101;
const INST_2: ObjectId = 102;
const INST_3: ObjectId = 103;
const INST_TABLE: ObjectId = 104;
const OBJ_CURVE: ObjectId = 105;
const INST_LOCKED: ObjectId = 106;
const INST_HIDDEN: ObjectId = 107;
const OBJ_UNKNOWN: ObjectId = 999;

fn xf(tx: f64, ty: f64, tz: f64, scale: f64) -> AffineTransform4x4 {
    AffineTransform4x4::from_rows([
        [scale, 0.0, 0.0, tx],
        [0.0, scale, 0.0, ty],
        [0.0, 0.0, scale, tz],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .expect("valid test transform")
}

fn corr(session_id: u64, request_id: u64, doc_id: [u8; 16], rev: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: doc_id,
        document_revision: rev,
    }
}

fn op(id: ObjectIdV1) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id,
        revision: REV_5,
        component: None,
    }
}

fn make_def(id: BlockDefIdV1, name: &str, members: Vec<BlockMember>) -> BlockDefinition {
    BlockDefinition {
        id,
        name: name.to_owned(),
        description: format!("{name} description"),
        url: "https://example.invalid/block".to_owned(),
        url_description: "Block reference".to_owned(),
        base_point: [1.0, 2.0, 0.0],
        link_mode: BlockLinkMode::Embedded,
        link_path: None,
        members,
    }
}

fn make_instance(
    id: ObjectIdV1,
    definition_id: BlockDefIdV1,
    transform: AffineTransform4x4,
    layer_id: LayerId,
    state: ObjectState,
) -> BlockInstance {
    BlockInstance {
        id,
        definition_id,
        transform,
        layer_id,
        state,
        group_ids: vec![7],
    }
}

fn base_table() -> BlockTable {
    let mut table = BlockTable::new();
    table
        .add_definition(make_def(
            DEF_LEG,
            "Leg",
            vec![BlockMember {
                id: 5001,
                layer_id: LAYER_FURNITURE,
                kind: BlockMemberKind::Geometry {
                    object_id: 6001,
                    kind: MemberGeometryKind::Solid,
                },
            }],
        ))
        .expect("add Leg");
    table
        .add_definition(make_def(
            DEF_CHAIR,
            "Chair",
            vec![
                BlockMember {
                    id: 5002,
                    layer_id: LAYER_FURNITURE,
                    kind: BlockMemberKind::Geometry {
                        object_id: 6002,
                        kind: MemberGeometryKind::Polysurface,
                    },
                },
                BlockMember {
                    id: 5003,
                    layer_id: LAYER_FURNITURE,
                    kind: BlockMemberKind::NestedInstance {
                        instance_id: 7001,
                        definition_id: DEF_LEG,
                        transform: xf(0.0, 0.0, -1.0, 1.0),
                    },
                },
            ],
        ))
        .expect("add Chair");
    table
        .add_definition(make_def(
            DEF_TABLE,
            "Table",
            vec![BlockMember {
                id: 5004,
                layer_id: LAYER_DEFAULT,
                kind: BlockMemberKind::Geometry {
                    object_id: 6003,
                    kind: MemberGeometryKind::Solid,
                },
            }],
        ))
        .expect("add Table");

    table
        .add_instance(make_instance(
            INST_1,
            DEF_CHAIR,
            xf(1.0, 2.0, 3.0, 1.0),
            LAYER_FURNITURE,
            ObjectState::Normal,
        ))
        .expect("add INST_1");
    table
        .add_instance(make_instance(
            INST_2,
            DEF_CHAIR,
            xf(4.5, -1.0, 0.0, 2.0),
            LAYER_FURNITURE,
            ObjectState::Normal,
        ))
        .expect("add INST_2");
    table
        .add_instance(make_instance(
            INST_3,
            DEF_CHAIR,
            xf(-8.0, 0.0, 1.25, 0.5),
            LAYER_DEFAULT,
            ObjectState::Normal,
        ))
        .expect("add INST_3");
    table
        .add_instance(make_instance(
            INST_TABLE,
            DEF_TABLE,
            xf(0.0, 0.0, 0.0, 1.0),
            LAYER_DEFAULT,
            ObjectState::Normal,
        ))
        .expect("add INST_TABLE");
    table
        .add_non_instance(NonInstanceObject {
            id: OBJ_CURVE,
            layer_id: LAYER_DEFAULT,
            state: ObjectState::Normal,
            kind: MemberGeometryKind::Curve,
        })
        .expect("add OBJ_CURVE");
    table
        .add_instance(make_instance(
            INST_LOCKED,
            DEF_CHAIR,
            xf(9.0, 9.0, 0.0, 1.0),
            LAYER_FURNITURE,
            ObjectState::Locked,
        ))
        .expect("add INST_LOCKED");
    table
        .add_instance(make_instance(
            INST_HIDDEN,
            DEF_CHAIR,
            xf(3.0, 3.0, 3.0, 1.0),
            LAYER_FURNITURE,
            ObjectState::Hidden,
        ))
        .expect("add INST_HIDDEN");
    table
}

fn base_snapshot() -> FamilyInputV1 {
    FamilyInputV1 {
        operation: BlockOperationV1::CreateUniqueBlock,
        block_table: base_table(),
        object_revisions: BTreeMap::new(),
    }
}

fn begin_input(session_id: u64, preselected: Vec<OperandRefV1>, family: FamilyInputV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, 1, DOC_D, REV_5),
        operands: preselected,
        frame: None,
        family,
    }
}

fn parsed_event(session_id: u64, request_id: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, DOC_D, REV_5),
        value: EventValueV1::Parsed(parsed),
    }
}

fn resolve_from_snapshot(
    snapshot: &FamilyInputV1,
    req_corr: ServiceCorrelationV1,
    instance_ids: &[ObjectIdV1],
    source_def_id: BlockDefIdV1,
    target_name: &str,
) -> ServiceReplyV1 {
    let source_def_name = snapshot
        .block_table
        .definition(source_def_id)
        .map(|d| d.name.clone())
        .unwrap_or_default();
    let transforms = instance_ids
        .iter()
        .map(|id| {
            snapshot
                .block_table
                .instance(*id)
                .map(|inst| inst.transform)
                .unwrap_or(AffineTransform4x4::IDENTITY)
        })
        .collect();
    ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: req_corr,
        result: FamilyServiceResultV1::BlockTargetsResolved {
            instance_ids: instance_ids.to_vec(),
            source_definition_id: source_def_id,
            source_definition_name: source_def_name,
            resolved_unique_name: target_name.to_owned(),
            transforms,
        },
    }
}

#[test]
fn descriptor_validates_and_declares_prompts() {
    let desc = BlockOperationV1::CreateUniqueBlock.descriptor();
    assert!(desc.validate().is_ok());
    assert_eq!(desc.name, "CreateUniqueBlock");
    assert_eq!(desc.steps.len(), 2);
    assert!(desc.cancel_on_empty_set);
    assert_eq!(desc.preselect_names, 1);
}

#[test]
fn interactive_selection_and_auto_unique_name_produces_valid_plan_and_applies_to_shared_table() {
    let snapshot = base_snapshot();
    let mut live_table = snapshot.block_table.clone();

    let (mut session, begin_step) =
        Session::begin(begin_input(SESSION_S, Vec::new(), snapshot.clone()))
            .expect("begin should enter AwaitSelection");
    assert!(matches!(
        begin_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: ref p,
            diagnostic: None,
            ..
        } if p.stage == BlockPromptStageV1::SelectInstances
    ));

    // Stage INST_1, then INST_3 of the same definition.
    let s2 = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Select(vec![op(INST_1)]),
        ))
        .expect("stage INST_1");
    assert!(matches!(
        s2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: ref p,
            diagnostic: None,
            ..
        } if p.staged_ids == vec![INST_1]
    ));

    let s3 = session
        .feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::Select(vec![op(INST_3)]),
        ))
        .expect("stage INST_3");
    assert!(matches!(
        s3.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: ref p,
            diagnostic: None,
            ..
        } if p.staged_ids == vec![INST_1, INST_3]
    ));

    // Confirm selection -> EnterDefinitionName prompt with shared BlockTable default "Chair_1".
    let s4 = session
        .feed(parsed_event(SESSION_S, 4, ParsedInputV1::ConfirmSelection))
        .expect("confirm selection");
    match &s4.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: None,
            actions,
        } => {
            assert_eq!(prompt.stage, BlockPromptStageV1::EnterDefinitionName);
            assert_eq!(prompt.default_unique_name.as_deref(), Some("Chair_1"));
            assert_eq!(actions, &[ActionV1::AcceptDefaultName, ActionV1::Cancel]);
        }
        other => panic!("expected EnterDefinitionName prompt, got {other:?}"),
    }

    // Press Enter to accept auto unique name -> AwaitService.
    let s5 = session
        .feed(parsed_event(SESSION_S, 5, ParsedInputV1::Enter))
        .expect("accept auto name");
    let req = match s5.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        req.request,
        FamilyServiceRequestV1::ResolveUniqueBlock {
            instance_ids: vec![INST_1, INST_3],
            source_definition_id: DEF_CHAIR,
            target_definition_name: "Chair_1".to_owned(),
        }
    );

    let reply = resolve_from_snapshot(
        &snapshot,
        req.correlation,
        &[INST_1, INST_3],
        DEF_CHAIR,
        "Chair_1",
    );
    let s6 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 6, DOC_D, REV_5),
            value: EventValueV1::ServiceReply(reply),
        })
        .expect("service reply should produce Ready plan");

    let plan: PlanV1 = match s6.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("plan must validate");
    assert_eq!(plan.consume_ids, Vec::<ObjectIdV1>::new());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    match &plan.family {
        FamilyPlanV1::CreateUniqueBlock {
            source_definition_id,
            source_definition_name,
            new_definition_name,
            instance_retargets,
        } => {
            assert_eq!(*source_definition_id, DEF_CHAIR);
            assert_eq!(source_definition_name, "Chair");
            assert_eq!(new_definition_name, "Chair_1");
            assert_eq!(instance_retargets.len(), 2);
            assert_eq!(instance_retargets[0].instance_id, INST_1);
            assert!(instance_retargets[0]
                .preserved_transform
                .bit_eq(&xf(1.0, 2.0, 3.0, 1.0)));
            assert_eq!(instance_retargets[1].instance_id, INST_3);
            assert!(instance_retargets[1]
                .preserved_transform
                .bit_eq(&xf(-8.0, 0.0, 1.25, 0.5)));
        }
    }
    assert!(session.is_closed());

    // Apply the plan onto the shared BlockTable and verify definition cloning,
    // nested member preservation, and unselected instance isolation.
    let applied = apply_plan_to_table(&plan, &mut live_table).expect("apply plan to BlockTable");
    assert_eq!(applied.source_definition_id, DEF_CHAIR);
    assert_eq!(applied.new_definition_name, "Chair_1");
    assert_eq!(applied.retargeted_instance_ids, vec![INST_1, INST_3]);
    assert_ne!(applied.new_definition_id, DEF_CHAIR);

    let orig_def = live_table.definition(DEF_CHAIR).expect("Chair remains");
    let new_def = live_table
        .definition(applied.new_definition_id)
        .expect("Chair_1 exists");
    assert_eq!(new_def.name, "Chair_1");
    assert_eq!(new_def.description, orig_def.description);
    assert_eq!(new_def.base_point, orig_def.base_point);
    assert_eq!(new_def.members, orig_def.members);
    assert_eq!(live_table.total_use_count(applied.new_definition_id), 2);
    // Remaining Chair instances: INST_2, INST_LOCKED, INST_HIDDEN.
    assert_eq!(live_table.total_use_count(DEF_CHAIR), 3);

    // Selected instances retargeted with exact transform/layer/group preservation.
    let inst1 = live_table.instance(INST_1).expect("INST_1");
    assert_eq!(inst1.definition_id, applied.new_definition_id);
    assert!(inst1.transform.bit_eq(&xf(1.0, 2.0, 3.0, 1.0)));
    assert_eq!(inst1.layer_id, LAYER_FURNITURE);
    assert_eq!(inst1.group_ids, vec![7]);

    let inst3 = live_table.instance(INST_3).expect("INST_3");
    assert_eq!(inst3.definition_id, applied.new_definition_id);
    assert!(inst3.transform.bit_eq(&xf(-8.0, 0.0, 1.25, 0.5)));
    assert_eq!(inst3.layer_id, LAYER_DEFAULT);

    // Unselected instances stay on DEF_CHAIR.
    assert_eq!(
        live_table.instance(INST_2).expect("INST_2").definition_id,
        DEF_CHAIR
    );
    assert_eq!(
        live_table
            .instance(INST_LOCKED)
            .expect("INST_LOCKED")
            .definition_id,
        DEF_CHAIR
    );
}

#[test]
fn preselected_instances_skip_selection_and_avoid_existing_name_collision() {
    let mut snapshot = base_snapshot();
    snapshot
        .block_table
        .add_definition(make_def(DEF_CHAIR_1, "chair_1", Vec::new()))
        .expect("add colliding chair_1");

    let (mut session, begin_step) =
        Session::begin(begin_input(SESSION_S, vec![op(INST_2)], snapshot.clone()))
            .expect("begin with valid preselection");

    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.stage, BlockPromptStageV1::EnterDefinitionName);
            assert_eq!(prompt.default_unique_name.as_deref(), Some("Chair_2"));
        }
        other => panic!("expected EnterDefinitionName, got {other:?}"),
    }

    // Typing colliding custom name "CHAIR_1" returns retryable diagnostic.
    let retry_step = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::DefinitionName("CHAIR_1".to_owned()),
        ))
        .expect("collision should retry");
    assert!(matches!(
        retry_step.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ref err),
            ..
        } if err.code == ErrorCodeV1::DuplicateDefinitionName && err.retryable
    ));
    assert!(!session.is_closed());

    // Typing control characters or > MAX_BLOCK_NAME_BYTES returns retryable InvalidDefinitionName.
    let invalid_ctrl = session
        .feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::DefinitionName("Bad\x07Name".to_owned()),
        ))
        .expect("control char should retry");
    assert!(matches!(
        invalid_ctrl.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ref err),
            ..
        } if err.code == ErrorCodeV1::InvalidDefinitionName && err.retryable
    ));

    // Accept default "Chair_2".
    let svc_step = session
        .feed(parsed_event(SESSION_S, 4, ParsedInputV1::AcceptDefaultName))
        .expect("accept default");
    let req = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_from_snapshot(&snapshot, req.correlation, &[INST_2], DEF_CHAIR, "Chair_2");
    let ready_step = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 5, DOC_D, REV_5),
            value: EventValueV1::ServiceReply(reply),
        })
        .expect("service reply");
    assert!(matches!(
        ready_step.outcome,
        StepOutcomeV1::Ready {
            plan: PlanV1 {
                family: FamilyPlanV1::CreateUniqueBlock {
                    ref new_definition_name,
                    ..
                },
                ..
            }
        } if new_definition_name == "Chair_2"
    ));
}

#[test]
fn mixed_definitions_and_invalid_selections_are_refused_cleanly() {
    let snapshot = base_snapshot();

    // Preselection cases: mixed definitions, non-instance, locked, hidden, unknown object.
    for (operands, expected_code) in [
        (
            vec![op(INST_1), op(INST_TABLE)],
            ErrorCodeV1::MixedDefinitions,
        ),
        (vec![op(OBJ_CURVE)], ErrorCodeV1::NotABlockInstance),
        (
            vec![op(INST_1), op(OBJ_CURVE)],
            ErrorCodeV1::NotABlockInstance,
        ),
        (vec![op(INST_LOCKED)], ErrorCodeV1::LockedObject),
        (vec![op(INST_HIDDEN)], ErrorCodeV1::HiddenObject),
        (vec![op(OBJ_UNKNOWN)], ErrorCodeV1::MissingObject),
    ] {
        let (session, step) = Session::begin(begin_input(SESSION_S, operands, snapshot.clone()))
            .expect("refusal returns closed session with Refused step");
        assert!(session.is_closed());
        match step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.code, expected_code);
            }
            other => panic!("expected Refused({expected_code:?}), got {other:?}"),
        }
    }

    // Incremental interactive mixed-definition pick refuses cleanly.
    let (mut session, _) =
        Session::begin(begin_input(SESSION_S, Vec::new(), snapshot.clone())).unwrap();
    session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Select(vec![op(INST_1)]),
        ))
        .unwrap();
    let mixed = session
        .feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::Select(vec![op(INST_TABLE)]),
        ))
        .unwrap();
    assert!(session.is_closed());
    assert!(matches!(
        mixed.outcome,
        StepOutcomeV1::Refused {
            error: ref e,
            terminal: true
        } if e.code == ErrorCodeV1::MixedDefinitions
    ));

    // Empty selection confirmation refuses cleanly.
    let (mut empty_session, _) =
        Session::begin(begin_input(SESSION_S, Vec::new(), snapshot)).unwrap();
    let empty_refusal = empty_session
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(empty_session.is_closed());
    assert!(matches!(
        empty_refusal.outcome,
        StepOutcomeV1::Refused {
            error: ref e,
            terminal: true
        } if e.code == ErrorCodeV1::EmptySelection
    ));
}

#[test]
fn shared_block_table_cycle_check_blocks_cyclic_nesting() {
    let mut table = base_table();
    // Chair already nests Leg, so adding Chair inside Leg must be refused by the shared cycle check.
    assert_eq!(
        table.would_create_cycle(DEF_LEG, DEF_CHAIR),
        Ok(true),
        "Leg -> Chair would close a cycle through Chair -> Leg"
    );
    assert_eq!(table.would_create_cycle(DEF_CHAIR, DEF_CHAIR), Ok(true));
    assert_eq!(table.would_create_cycle(DEF_TABLE, DEF_LEG), Ok(false));

    let err = table
        .set_definition_members(
            DEF_LEG,
            vec![BlockMember {
                id: 5099,
                layer_id: LAYER_DEFAULT,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: 7099,
                    definition_id: DEF_CHAIR,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        )
        .expect_err("shared BlockTable must reject cyclic nested definition");
    assert_eq!(err, BlockError::CycleDetected);
}

#[test]
fn apply_plan_to_table_is_atomic_when_table_drifts() {
    let snapshot = base_snapshot();
    let (mut session, _) = Session::begin(begin_input(
        SESSION_S,
        vec![op(INST_1), op(INST_2)],
        snapshot.clone(),
    ))
    .unwrap();
    let svc_step = session
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Enter))
        .unwrap();
    let req = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_from_snapshot(
        &snapshot,
        req.correlation,
        &[INST_1, INST_2],
        DEF_CHAIR,
        "Chair_1",
    );
    let ready = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 3, DOC_D, REV_5),
            value: EventValueV1::ServiceReply(reply),
        })
        .unwrap();
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };

    // If INST_2 was locked after planning, apply must refuse and leave the table untouched.
    let mut drifted_table = snapshot.block_table.clone();
    drifted_table
        .set_instance_state(INST_2, ObjectState::Locked)
        .unwrap();
    let before_drift = drifted_table.clone();
    let err = apply_plan_to_table(&plan, &mut drifted_table).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::LockedObject);
    assert_eq!(drifted_table, before_drift);

    // If Chair_1 was already created concurrently, apply must refuse with DuplicateDefinitionName.
    let mut colliding_table = snapshot.block_table.clone();
    colliding_table
        .add_definition(make_def(DEF_CHAIR_1, "chair_1", Vec::new()))
        .unwrap();
    let before_collide = colliding_table.clone();
    let err = apply_plan_to_table(&plan, &mut colliding_table).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::DuplicateDefinitionName);
    assert_eq!(colliding_table, before_collide);
}

#[test]
fn cancel_at_every_prompt_leaves_no_plan_and_closes_session() {
    let snapshot = base_snapshot();

    // 1. Cancel at SelectInstances prompt (and Enter on empty selection).
    for parsed in [ParsedInputV1::Cancel, ParsedInputV1::Enter] {
        let (mut s, _) =
            Session::begin(begin_input(SESSION_S, Vec::new(), snapshot.clone())).unwrap();
        let step = s.feed(parsed_event(SESSION_S, 2, parsed)).unwrap();
        assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
        assert!(s.is_closed());
        assert!(s.pending_service_request().is_none());
    }

    // 2. Cancel at EnterDefinitionName prompt.
    let (mut s, _) =
        Session::begin(begin_input(SESSION_S, vec![op(INST_1)], snapshot.clone())).unwrap();
    let step = s
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Cancel))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert!(s.is_closed());

    // 3. Cancel while AwaitService is pending.
    let (mut s, _) = Session::begin(begin_input(SESSION_S, vec![op(INST_1)], snapshot)).unwrap();
    let svc = s
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Enter))
        .unwrap();
    assert!(matches!(svc.outcome, StepOutcomeV1::AwaitService { .. }));
    let cancelled = s
        .feed(parsed_event(SESSION_S, 3, ParsedInputV1::Cancel))
        .unwrap();
    assert!(matches!(cancelled.outcome, StepOutcomeV1::Cancelled));
    assert!(s.is_closed());
    let after = s
        .feed(parsed_event(SESSION_S, 4, ParsedInputV1::Enter))
        .expect_err("closed session must reject");
    assert_eq!(after.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn v1_correlation_bounds_and_concurrent_session_isolation() {
    let mut snapshot = base_snapshot();
    snapshot.object_revisions.insert(INST_1, REV_5);
    snapshot.object_revisions.insert(INST_2, REV_5);

    let (mut s1, _) =
        Session::begin(begin_input(SESSION_S, vec![op(INST_1)], snapshot.clone())).unwrap();
    let (s2, _) = Session::begin(begin_input(SESSION_S2, vec![op(INST_2)], snapshot)).unwrap();

    // Wrong document / stale revision / out-of-order request leave watermark untouched.
    let wrong_doc = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_OTHER, REV_5),
        value: EventValueV1::Parsed(ParsedInputV1::Enter),
    };
    assert_eq!(
        s1.feed(wrong_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(s1.last_accepted_request_id(), 1);

    let stale = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_5 - 1),
        value: EventValueV1::Parsed(ParsedInputV1::Enter),
    };
    assert_eq!(s1.feed(stale).unwrap_err().code, ErrorCodeV1::StaleRevision);
    assert_eq!(s1.last_accepted_request_id(), 1);

    let out_of_order = parsed_event(SESSION_S, 99, ParsedInputV1::Enter);
    assert_eq!(
        s1.feed(out_of_order).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(s1.last_accepted_request_id(), 1);

    // Wrong-kind service reply rejected without advancing watermark.
    let svc_step = s1
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Enter))
        .unwrap();
    let req = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let bad_kind_reply = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_5),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                kind: FamilyServiceKindV1::UnexpectedKindControl,
                ..req.correlation
            },
            result: FamilyServiceResultV1::BlockTargetsResolved {
                instance_ids: vec![INST_1],
                source_definition_id: DEF_CHAIR,
                source_definition_name: "Chair".to_owned(),
                resolved_unique_name: "Chair_1".to_owned(),
                transforms: vec![xf(1.0, 2.0, 3.0, 1.0)],
            },
        }),
    };
    assert_eq!(
        s1.feed(bad_kind_reply).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(s1.last_accepted_request_id(), 2);

    // s2 remains completely unaffected at request 1.
    assert_eq!(s2.last_accepted_request_id(), 1);
    assert!(!s2.is_closed());
}

#[test]
fn reply_with_modified_transform_or_name_is_rejected_without_closing_session() {
    let snapshot = base_snapshot();
    let (mut session, _) =
        Session::begin(begin_input(SESSION_S, vec![op(INST_1)], snapshot.clone())).unwrap();
    let svc_step = session
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Enter))
        .unwrap();
    let req = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    // 1. Reply changing transform is rejected with ReplyMismatch, leaving session open.
    let bad_transform_reply = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_5),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: req.correlation,
            result: FamilyServiceResultV1::BlockTargetsResolved {
                instance_ids: vec![INST_1],
                source_definition_id: DEF_CHAIR,
                source_definition_name: "Chair".to_owned(),
                resolved_unique_name: "Chair_1".to_owned(),
                transforms: vec![xf(99.0, 2.0, 3.0, 1.0)],
            },
        }),
    };
    assert_eq!(
        session.feed(bad_transform_reply).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert!(!session.is_closed());

    // 2. Reply changing target definition name is rejected with ReplyMismatch.
    let bad_target_name_reply = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_5),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: req.correlation,
            result: FamilyServiceResultV1::BlockTargetsResolved {
                instance_ids: vec![INST_1],
                source_definition_id: DEF_CHAIR,
                source_definition_name: "Chair".to_owned(),
                resolved_unique_name: "Other Chair".to_owned(),
                transforms: vec![xf(1.0, 2.0, 3.0, 1.0)],
            },
        }),
    };
    assert_eq!(
        session.feed(bad_target_name_reply).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert!(!session.is_closed());

    // 3. Reply changing source definition name is rejected with ReplyMismatch.
    let bad_source_name_reply = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_5),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: req.correlation,
            result: FamilyServiceResultV1::BlockTargetsResolved {
                instance_ids: vec![INST_1],
                source_definition_id: DEF_CHAIR,
                source_definition_name: "Table".to_owned(),
                resolved_unique_name: "Chair_1".to_owned(),
                transforms: vec![xf(1.0, 2.0, 3.0, 1.0)],
            },
        }),
    };
    assert_eq!(
        session.feed(bad_source_name_reply).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert!(!session.is_closed());

    // 4. Exact matching reply completes cleanly.
    let good_reply =
        resolve_from_snapshot(&snapshot, req.correlation, &[INST_1], DEF_CHAIR, "Chair_1");
    let ready = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 3, DOC_D, REV_5),
            value: EventValueV1::ServiceReply(good_reply),
        })
        .unwrap();
    assert!(matches!(ready.outcome, StepOutcomeV1::Ready { .. }));
    assert!(session.is_closed());
}

#[test]
fn plan_validate_rejects_duplicate_names_and_non_affine_transforms() {
    let dup_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 4, DOC_D, REV_5),
        expected_operands: vec![op(INST_1)],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::CreateUniqueBlock {
            source_definition_id: DEF_CHAIR,
            source_definition_name: "Chair".to_owned(),
            new_definition_name: " chair ".to_owned(),
            instance_retargets: vec![InstanceRetargetV1 {
                instance_id: INST_1,
                expected_source_definition_id: DEF_CHAIR,
                preserved_transform: xf(1.0, 2.0, 3.0, 1.0),
            }],
        },
    };
    assert_eq!(
        dup_plan.validate().unwrap_err().code,
        ErrorCodeV1::DuplicateDefinitionName
    );

    let bad_affine = AffineTransform4x4 {
        rows: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 2.0],
        ],
    };
    let bad_xf_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 4, DOC_D, REV_5),
        expected_operands: vec![op(INST_1)],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::CreateUniqueBlock {
            source_definition_id: DEF_CHAIR,
            source_definition_name: "Chair".to_owned(),
            new_definition_name: "Chair_1".to_owned(),
            instance_retargets: vec![InstanceRetargetV1 {
                instance_id: INST_1,
                expected_source_definition_id: DEF_CHAIR,
                preserved_transform: bad_affine,
            }],
        },
    };
    assert_eq!(
        bad_xf_plan.validate().unwrap_err().code,
        ErrorCodeV1::InvalidTransform
    );
}

#[test]
fn max_length_source_name_truncates_cleanly_and_overlong_custom_name_retries() {
    let max_name = "C".repeat(MAX_BLOCK_NAME_BYTES);
    let mut table = BlockTable::new();
    table
        .add_definition(make_def(DEF_CHAIR, &max_name, Vec::new()))
        .expect("max-byte name allowed");
    table
        .add_instance(make_instance(
            INST_1,
            DEF_CHAIR,
            xf(1.0, 2.0, 3.0, 1.0),
            LAYER_DEFAULT,
            ObjectState::Normal,
        ))
        .expect("add INST_1");

    let snapshot = FamilyInputV1 {
        operation: BlockOperationV1::CreateUniqueBlock,
        block_table: table,
        object_revisions: BTreeMap::new(),
    };

    let (mut session, begin_step) =
        Session::begin(begin_input(SESSION_S, vec![op(INST_1)], snapshot.clone())).unwrap();
    let expected_default = format!("{}_1", "C".repeat(MAX_BLOCK_NAME_BYTES - 2));
    assert_eq!(expected_default.len(), MAX_BLOCK_NAME_BYTES);
    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: None,
            actions,
        } => {
            assert_eq!(prompt.stage, BlockPromptStageV1::EnterDefinitionName);
            assert_eq!(
                prompt.default_unique_name.as_deref(),
                Some(expected_default.as_str())
            );
            assert_eq!(actions, &[ActionV1::AcceptDefaultName, ActionV1::Cancel]);
        }
        other => panic!("expected EnterDefinitionName with truncated default, got {other:?}"),
    }

    // Overlong custom name (> MAX_BLOCK_NAME_BYTES) returns retryable InvalidDefinitionName.
    let overlong = "X".repeat(MAX_BLOCK_NAME_BYTES + 1);
    let retry = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::DefinitionName(overlong),
        ))
        .unwrap();
    assert!(matches!(
        retry.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ref err),
            ..
        } if err.code == ErrorCodeV1::InvalidDefinitionName && err.retryable
    ));

    // Entering a valid short custom name succeeds.
    let svc_step = session
        .feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::DefinitionName("Short".to_owned()),
        ))
        .unwrap();
    let req = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_from_snapshot(&snapshot, req.correlation, &[INST_1], DEF_CHAIR, "Short");
    let ready = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 4, DOC_D, REV_5),
            value: EventValueV1::ServiceReply(reply),
        })
        .unwrap();
    assert!(matches!(
        ready.outcome,
        StepOutcomeV1::Ready {
            plan: PlanV1 {
                family: FamilyPlanV1::CreateUniqueBlock {
                    ref new_definition_name,
                    ..
                },
                ..
            }
        } if new_definition_name == "Short"
    ));
}
