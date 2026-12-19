// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for `other_commands::create_unique_block::v1` (#991).

use narwhal_command_core::other_commands::create_unique_block::v1::{
    ActionV1, BlockDefIdV1, BlockDefinitionFactV1, BlockObjectFactV1, BlockObjectKindV1,
    BlockOperationV1, BlockPromptStageV1, CorrelationV1, ErrorCodeV1, EventV1, EventValueV1,
    FamilyInputV1, FamilyPlanV1, FamilyServiceKindV1, FamilyServiceRequestV1,
    FamilyServiceResultV1, HistoryIntentV1, InputV1, InstanceRetargetV1, ObjectIdV1, OperandRefV1,
    ParsedInputV1, PlanV1, ServiceCorrelationV1, ServiceReplyV1, Session, StepOutcomeV1,
    MAX_TEXT_FIELD_BYTES, SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [0x11; 16];
const DOC_OTHER: [u8; 16] = [0x99; 16];
const SESSION_S: u64 = 101;
const SESSION_S2: u64 = 102;
const REV_5: u64 = 5;

const DEF_CHAIR: BlockDefIdV1 = [0xA0; 16];
const DEF_TABLE: BlockDefIdV1 = [0xB0; 16];
const DEF_CHAIR_01: BlockDefIdV1 = [0xA1; 16];
const DEF_UNKNOWN: BlockDefIdV1 = [0xFF; 16];

const INST_1: ObjectIdV1 = [0x01; 16];
const INST_2: ObjectIdV1 = [0x02; 16];
const INST_3: ObjectIdV1 = [0x03; 16];
const INST_TABLE: ObjectIdV1 = [0x04; 16];
const OBJ_CURVE: ObjectIdV1 = [0x05; 16];
const INST_LOCKED: ObjectIdV1 = [0x06; 16];
const INST_ORPHAN: ObjectIdV1 = [0x07; 16];
const OBJ_UNKNOWN: ObjectIdV1 = [0xEE; 16];

fn xf(tx: f64, ty: f64, tz: f64, scale: f64) -> [f64; 16] {
    [
        scale, 0.0, 0.0, tx, //
        0.0, scale, 0.0, ty, //
        0.0, 0.0, scale, tz, //
        0.0, 0.0, 0.0, 1.0, //
    ]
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

fn def_fact(id: BlockDefIdV1, name: &str, use_count: usize) -> BlockDefinitionFactV1 {
    BlockDefinitionFactV1 {
        id,
        name: name.to_owned(),
        use_count,
    }
}

fn inst_fact(
    id: ObjectIdV1,
    def_id: Option<BlockDefIdV1>,
    transform: [f64; 16],
    locked: bool,
) -> BlockObjectFactV1 {
    BlockObjectFactV1 {
        operand: op(id),
        kind: BlockObjectKindV1::BlockInstance,
        locked,
        definition_id: def_id,
        transform: Some(transform),
    }
}

fn base_snapshot() -> FamilyInputV1 {
    FamilyInputV1 {
        operation: BlockOperationV1::CreateUniqueBlock,
        definitions: vec![
            def_fact(DEF_CHAIR, "Chair", 4),
            def_fact(DEF_TABLE, "Table", 1),
        ],
        objects: vec![
            inst_fact(INST_1, Some(DEF_CHAIR), xf(1.0, 2.0, 3.0, 1.0), false),
            inst_fact(INST_2, Some(DEF_CHAIR), xf(4.5, -1.0, 0.0, 2.0), false),
            inst_fact(INST_3, Some(DEF_CHAIR), xf(-8.0, 0.0, 1.25, 0.5), false),
            inst_fact(INST_TABLE, Some(DEF_TABLE), xf(0.0, 0.0, 0.0, 1.0), false),
            BlockObjectFactV1 {
                operand: op(OBJ_CURVE),
                kind: BlockObjectKindV1::NonInstance,
                locked: false,
                definition_id: None,
                transform: None,
            },
            inst_fact(INST_LOCKED, Some(DEF_CHAIR), xf(9.0, 9.0, 0.0, 1.0), true),
            inst_fact(
                INST_ORPHAN,
                Some(DEF_UNKNOWN),
                xf(3.0, 3.0, 3.0, 1.0),
                false,
            ),
        ],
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
        .definitions
        .iter()
        .find(|d| d.id == source_def_id)
        .map(|d| d.name.clone())
        .unwrap_or_default();
    let transforms = instance_ids
        .iter()
        .map(|id| {
            snapshot
                .objects
                .iter()
                .find(|o| o.operand.object_id == *id)
                .and_then(|o| o.transform)
                .unwrap_or([0.0; 16])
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
fn interactive_selection_and_auto_unique_name_produces_valid_plan() {
    let snapshot = base_snapshot();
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

    // Confirm selection -> EnterDefinitionName prompt with default "Chair 01".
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
            assert_eq!(prompt.default_unique_name.as_deref(), Some("Chair 01"));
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
            target_definition_name: "Chair 01".to_owned(),
        }
    );

    let reply = resolve_from_snapshot(
        &snapshot,
        req.correlation,
        &[INST_1, INST_3],
        DEF_CHAIR,
        "Chair 01",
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
            assert_eq!(new_definition_name, "Chair 01");
            assert_eq!(instance_retargets.len(), 2);
            assert_eq!(instance_retargets[0].instance_id, INST_1);
            assert_eq!(
                instance_retargets[0].preserved_transform.map(f64::to_bits),
                xf(1.0, 2.0, 3.0, 1.0).map(f64::to_bits)
            );
            assert_eq!(instance_retargets[1].instance_id, INST_3);
            assert_eq!(
                instance_retargets[1].preserved_transform.map(f64::to_bits),
                xf(-8.0, 0.0, 1.25, 0.5).map(f64::to_bits)
            );
        }
    }
    assert!(session.is_closed());
}

#[test]
fn preselected_instances_skip_selection_and_avoid_existing_name_collision() {
    let mut snapshot = base_snapshot();
    snapshot
        .definitions
        .push(def_fact(DEF_CHAIR_01, "chair 01", 1));

    let (mut session, begin_step) =
        Session::begin(begin_input(SESSION_S, vec![op(INST_2)], snapshot.clone()))
            .expect("begin with valid preselection");

    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.stage, BlockPromptStageV1::EnterDefinitionName);
            assert_eq!(prompt.default_unique_name.as_deref(), Some("Chair 02"));
        }
        other => panic!("expected EnterDefinitionName, got {other:?}"),
    }

    // Typing colliding custom name "CHAIR 01" returns retryable diagnostic.
    let retry_step = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::DefinitionName("CHAIR 01".to_owned()),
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

    // Accept default "Chair 02".
    let svc_step = session
        .feed(parsed_event(SESSION_S, 3, ParsedInputV1::AcceptDefaultName))
        .expect("accept default");
    let req = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_from_snapshot(&snapshot, req.correlation, &[INST_2], DEF_CHAIR, "Chair 02");
    let ready_step = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 4, DOC_D, REV_5),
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
        } if new_definition_name == "Chair 02"
    ));
}

#[test]
fn mixed_definitions_and_invalid_selections_are_refused_cleanly() {
    let snapshot = base_snapshot();

    // Preselection cases: mixed definitions, non-instance, locked, unknown object, unknown def.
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
        (vec![op(OBJ_UNKNOWN)], ErrorCodeV1::MissingObject),
        (vec![op(INST_ORPHAN)], ErrorCodeV1::UnknownDefinition),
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
    let snapshot = base_snapshot();
    let (mut s1, _) =
        Session::begin(begin_input(SESSION_S, vec![op(INST_1)], snapshot.clone())).unwrap();
    let (s2, _) = Session::begin(begin_input(SESSION_S2, vec![op(INST_2)], snapshot)).unwrap();

    // Wrong document / session / stale revision / duplicate / out-of-order request leave watermark untouched.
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
                resolved_unique_name: "Chair 01".to_owned(),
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
                resolved_unique_name: "Chair 01".to_owned(),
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
                resolved_unique_name: "Chair 01".to_owned(),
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
        resolve_from_snapshot(&snapshot, req.correlation, &[INST_1], DEF_CHAIR, "Chair 01");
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
fn plan_validate_rejects_trimmed_case_insensitive_duplicate_target_name() {
    let plan = PlanV1 {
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
        plan.validate().unwrap_err().code,
        ErrorCodeV1::DuplicateDefinitionName
    );
}

#[test]
fn oversized_source_name_opens_name_prompt_without_default_and_allows_custom_name() {
    let long_name = "C".repeat(MAX_TEXT_FIELD_BYTES);
    let mut snapshot = base_snapshot();
    snapshot.definitions[0].name = long_name.clone();

    let (mut session, begin_step) =
        Session::begin(begin_input(SESSION_S, vec![op(INST_1)], snapshot.clone())).unwrap();
    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: None,
            actions,
        } => {
            assert_eq!(prompt.stage, BlockPromptStageV1::EnterDefinitionName);
            assert_eq!(prompt.default_unique_name, None);
            assert_eq!(actions, &[ActionV1::Cancel]);
        }
        other => panic!("expected EnterDefinitionName without default, got {other:?}"),
    }

    // Pressing Enter retries with diagnostic rather than accepting a missing default.
    let retry = session
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Enter))
        .unwrap();
    assert!(matches!(
        retry.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ref err),
            ..
        } if err.code == ErrorCodeV1::InvalidDefinitionName && err.retryable
    ));

    // Entering a short custom name succeeds.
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
