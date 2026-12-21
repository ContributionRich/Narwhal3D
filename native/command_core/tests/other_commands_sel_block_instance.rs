// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_command_core::other_commands::sel_block_instance::v1::{
    facts_from_block_table, is_selectable_block_instance, ActionV1, CPlaneFrameV1, CorrelationV1,
    ErrorCodeV1, ErrorV1, EventV1, EventValueV1, ExecutionModeV1, FamilyActionInputV1,
    FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1, FamilyPlanV1, FamilyPromptV1,
    FamilyServiceKindV1, FamilyServiceRequestV1, FamilyServiceResultV1, HistoryIntentV1, InputV1,
    ModelObjectFactV1, ObjectKindV1, OperandRefV1, ParsedInputV1, PlanV1, SelBlockOperationV1,
    ServiceCorrelationV1, ServiceReplyV1, Session, StepOutcomeV1, COMMAND_NAME,
    CONFIRM_PROMPT_TEXT, MAX_RECORDS_V1, MAX_SELECTABLE_INSTANCES_V1, MAX_TEXT_BYTES_V1,
    MSG_NO_BLOCK_INSTANCES_ADDED, SCHEMA_VERSION_V1,
};
use narwhal_document_core::blocks::{
    AffineTransform4x4, BlockDefinition, BlockDefinitionId, BlockInstance, BlockLinkMode,
    BlockTable, LayerId, MemberGeometryKind, NonInstanceObject, ObjectId, ObjectState, NIL_ID,
};

const DOC_ID: [u8; 16] = [0xD1; 16];
const BLOCK_DEF_A: BlockDefinitionId = 0xB1;
const BLOCK_DEF_B: BlockDefinitionId = 0xB2;
const BLOCK_DEF_C: BlockDefinitionId = 0xB3;
const LAYER_ID: LayerId = 0xE1;
const SESSION_ID: u64 = 42;
const REVISION: u64 = 7;

fn id(tag: u8) -> ObjectId {
    u64::from(tag)
}

fn id_from_u32(n: u32) -> ObjectId {
    u64::from(n)
}

fn corr(request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: SESSION_ID,
        request_id,
        document_id: DOC_ID,
        document_revision: REVISION,
    }
}

fn block_instance(
    tag: u8,
    def_id: BlockDefinitionId,
    visible: bool,
    locked: bool,
) -> ModelObjectFactV1 {
    ModelObjectFactV1 {
        id: id(tag),
        kind: ObjectKindV1::BlockInstance,
        visible,
        locked,
        block_definition_id: Some(def_id),
        layer_id: Some(LAYER_ID),
        owner_id: None,
        transform: Some(AffineTransform4x4::IDENTITY),
        revision: 1,
        display_name: format!("BlockInstance-{tag}"),
    }
}

fn other_object(tag: u8, kind: ObjectKindV1, visible: bool, locked: bool) -> ModelObjectFactV1 {
    ModelObjectFactV1 {
        id: id(tag),
        kind,
        visible,
        locked,
        block_definition_id: None,
        layer_id: Some(LAYER_ID),
        owner_id: None,
        transform: None,
        revision: 1,
        display_name: format!("Other-{tag}"),
    }
}

fn make_input(
    execution_mode: ExecutionModeV1,
    objects: Vec<ModelObjectFactV1>,
    existing_selection: Vec<ObjectId>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(1),
        operands: Vec::new(),
        frame: Some(CPlaneFrameV1::WORLD_TOP),
        family: FamilyInputV1 {
            operation: SelBlockOperationV1::SelBlockInstance,
            execution_mode,
            objects,
            existing_selection,
        },
    }
}

fn parsed_event(request_id: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(request_id),
        value: EventValueV1::Parsed(parsed),
    }
}

fn service_reply_event(
    request_id: u64,
    service_request_id: u64,
    result: FamilyServiceResultV1,
) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(request_id),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_ID,
                service_request_id,
                document_id: DOC_ID,
                base_revision: REVISION,
                kind: FamilyServiceKindV1::ResolveBlockInstances,
            },
            result,
        }),
    }
}

/// Core acceptance test fixture: 2 visible unlocked block instances, hidden/locked
/// instances, and 3 other non-instance objects -> 2 selected; hidden/locked skipped;
/// non-instances skipped; reported count matches; no geometry modified; no Undo record.
#[test]
fn fixture_two_visible_unlocked_instances_and_three_other_objects_selects_exactly_two() {
    let objects = vec![
        other_object(0x10, ObjectKindV1::Curve, true, false),
        block_instance(0x20, BLOCK_DEF_A, true, false), // selectable #1
        block_instance(0x21, BLOCK_DEF_A, false, false), // hidden -> skipped
        other_object(0x11, ObjectKindV1::Surface, true, false),
        block_instance(0x22, BLOCK_DEF_B, true, true), // locked -> skipped
        block_instance(0x23, BLOCK_DEF_B, false, true), // hidden + locked -> skipped
        block_instance(0x24, BLOCK_DEF_B, true, false), // selectable #2
        other_object(0x12, ObjectKindV1::Polysurface, true, false),
    ];

    assert!(!is_selectable_block_instance(&objects[0]));
    assert!(is_selectable_block_instance(&objects[1]));
    assert!(!is_selectable_block_instance(&objects[2]));
    assert!(!is_selectable_block_instance(&objects[4]));
    assert!(is_selectable_block_instance(&objects[6]));

    let (session, step) =
        Session::begin(make_input(ExecutionModeV1::Immediate, objects, Vec::new()))
            .expect("begin should succeed");
    assert!(session.is_closed());
    assert_eq!(step.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(step.correlation, corr(1));

    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    plan.validate().expect("emitted plan must be valid");
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.expected_operands,
        vec![
            OperandRefV1 {
                object_id: id(0x20),
                revision: 1,
                component: None,
            },
            OperandRefV1 {
                object_id: id(0x24),
                revision: 1,
                component: None,
            },
        ]
    );
    assert_eq!(
        plan.family,
        FamilyPlanV1::SelectBlockInstances {
            added_ids: vec![id(0x20), id(0x24)],
            resulting_selection_ids: vec![id(0x20), id(0x24)],
            added_count: 2,
            matching_instance_count: 2,
            total_selection_count: 2,
            report: "2 block instances added to selection.".to_owned(),
        }
    );
}

#[test]
fn additive_selection_preserves_existing_selection_and_avoids_duplicates() {
    let existing = vec![id(0x10), id(0x20)]; // 0x10 is a curve, 0x20 is already selected instance
    let objects = vec![
        other_object(0x10, ObjectKindV1::Curve, true, false),
        block_instance(0x20, BLOCK_DEF_A, true, false),
        block_instance(0x24, BLOCK_DEF_B, true, false),
    ];

    let (_, step) = Session::begin(make_input(ExecutionModeV1::Immediate, objects, existing))
        .expect("begin should succeed");

    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(
        plan.family,
        FamilyPlanV1::SelectBlockInstances {
            added_ids: vec![id(0x24)],
            resulting_selection_ids: vec![id(0x10), id(0x20), id(0x24)],
            added_count: 1,
            matching_instance_count: 2,
            total_selection_count: 3,
            report: "1 block instance added to selection.".to_owned(),
        }
    );
}

#[test]
fn empty_model_and_no_selectable_block_instances_produce_zero_selected_clean_report() {
    // 1. Completely empty model
    let (session, step) = Session::begin(make_input(
        ExecutionModeV1::Immediate,
        Vec::new(),
        Vec::new(),
    ))
    .expect("empty model begin should succeed");
    assert!(session.is_closed());
    assert_eq!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoBlockInstancesSelected {
                selected_count: 0,
                message: MSG_NO_BLOCK_INSTANCES_ADDED.to_owned(),
            }
        }
    );

    // 2. Non-empty model with only non-instances and hidden/locked block instances
    let objects = vec![
        other_object(0x10, ObjectKindV1::Curve, true, false),
        other_object(0x11, ObjectKindV1::Mesh, true, false),
        block_instance(0x21, BLOCK_DEF_A, false, false),
        block_instance(0x22, BLOCK_DEF_A, true, true),
    ];
    let (session, step) =
        Session::begin(make_input(ExecutionModeV1::Immediate, objects, Vec::new()))
            .expect("no-selectable begin should succeed");
    assert!(session.is_closed());
    assert_eq!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoBlockInstancesSelected {
                selected_count: 0,
                message: MSG_NO_BLOCK_INSTANCES_ADDED.to_owned(),
            }
        }
    );

    // 3. All matching block instances already in existing_selection
    let objects = vec![block_instance(0x20, BLOCK_DEF_A, true, false)];
    let (session, step) = Session::begin(make_input(
        ExecutionModeV1::Immediate,
        objects,
        vec![id(0x20)],
    ))
    .expect("already-selected begin should succeed");
    assert!(session.is_closed());
    assert_eq!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::AllBlockInstancesAlreadySelected {
                matching_count: 1,
                selected_count: 0,
                message: MSG_NO_BLOCK_INSTANCES_ADDED.to_owned(),
            }
        }
    );
}

#[test]
fn cancel_at_any_prompt_or_service_wait_leaves_document_unchanged_and_no_undo() {
    // 1. Cancel at AwaitInput prompt via Cancel / FamilyActionInputV1::Cancel / Text("cancel")
    for cancel_input in [
        ParsedInputV1::Cancel,
        ParsedInputV1::Family(FamilyActionInputV1::Cancel),
        ParsedInputV1::Text("cancel".to_owned()),
    ] {
        let objects = vec![block_instance(0x20, BLOCK_DEF_A, true, false)];
        let (mut session, step1) = Session::begin(make_input(
            ExecutionModeV1::ConfirmPrompt,
            objects,
            Vec::new(),
        ))
        .expect("begin should enter prompt");
        assert!(!session.is_closed());
        assert_eq!(
            step1.outcome,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1 {
                    operation: SelBlockOperationV1::SelBlockInstance,
                    text: CONFIRM_PROMPT_TEXT.to_owned(),
                },
                diagnostic: None,
                actions: vec![ActionV1::Confirm, ActionV1::Cancel],
            }
        );

        let step2 = session
            .feed(parsed_event(2, cancel_input))
            .expect("cancel should succeed");
        assert!(session.is_closed());
        assert_eq!(step2.outcome, StepOutcomeV1::Cancelled);

        // Subsequent events on closed session must return AlreadyComplete without changing state
        let err = session
            .feed(parsed_event(3, ParsedInputV1::Enter))
            .expect_err("closed session must reject further events");
        assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
    }

    // 2. Retryable unknown input at prompt, then confirm succeeds
    let objects = vec![block_instance(0x20, BLOCK_DEF_A, true, false)];
    let (mut session, _) = Session::begin(make_input(
        ExecutionModeV1::ConfirmPrompt,
        objects,
        Vec::new(),
    ))
    .unwrap();
    let retry = session
        .feed(parsed_event(2, ParsedInputV1::Text("bogus".to_owned())))
        .expect("unknown text returns retryable diagnostic");
    match retry.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(diag),
            ..
        } => {
            assert!(diag.retryable);
            assert_eq!(diag.code, ErrorCodeV1::UnsupportedRoute);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }
    let confirmed = session
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyActionInputV1::Confirm),
        ))
        .expect("confirm after retry should succeed");
    assert!(session.is_closed());
    assert!(matches!(confirmed.outcome, StepOutcomeV1::Ready { .. }));

    // 3. Cancel while awaiting service reply in PromptThenService mode
    let (mut session, _) = Session::begin(make_input(
        ExecutionModeV1::PromptThenService,
        Vec::new(),
        Vec::new(),
    ))
    .unwrap();
    let step2 = session
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("confirm should request service");
    assert_eq!(
        step2.outcome,
        StepOutcomeV1::AwaitService {
            request:
                narwhal_command_core::other_commands::sel_block_instance::v1::ServiceRequestV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: ServiceCorrelationV1 {
                        session_id: SESSION_ID,
                        service_request_id: 1,
                        document_id: DOC_ID,
                        base_revision: REVISION,
                        kind: FamilyServiceKindV1::ResolveBlockInstances,
                    },
                    request: FamilyServiceRequestV1::ResolveBlockInstances {
                        existing_selection: Vec::new(),
                    },
                }
        }
    );
    let step3 = session
        .feed(parsed_event(3, ParsedInputV1::Cancel))
        .expect("cancel while awaiting service should succeed");
    assert!(session.is_closed());
    assert_eq!(step3.outcome, StepOutcomeV1::Cancelled);
}

#[test]
fn prompt_then_service_roundtrip_and_refusal_handling() {
    let (mut session, _) = Session::begin(make_input(
        ExecutionModeV1::PromptThenService,
        Vec::new(),
        vec![id(0x10)],
    ))
    .unwrap();
    let step2 = session
        .feed(parsed_event(2, ParsedInputV1::Text("confirm".to_owned())))
        .unwrap();
    let service_request_id = match step2.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let resolved_objects = vec![
        other_object(0x10, ObjectKindV1::Curve, true, false),
        block_instance(0x20, BLOCK_DEF_A, true, false),
        block_instance(0x21, BLOCK_DEF_A, false, false),
        block_instance(0x22, BLOCK_DEF_B, true, true),
        block_instance(0x24, BLOCK_DEF_B, true, false),
    ];
    let step3 = session
        .feed(service_reply_event(
            3,
            service_request_id,
            FamilyServiceResultV1::BlockInstancesResolved {
                objects: resolved_objects,
            },
        ))
        .expect("service reply should produce Ready plan");
    assert!(session.is_closed());
    match step3.outcome {
        StepOutcomeV1::Ready { plan } => {
            plan.validate().unwrap();
            assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
            assert_eq!(
                plan.family,
                FamilyPlanV1::SelectBlockInstances {
                    added_ids: vec![id(0x20), id(0x24)],
                    resulting_selection_ids: vec![id(0x10), id(0x20), id(0x24)],
                    added_count: 2,
                    matching_instance_count: 2,
                    total_selection_count: 3,
                    report: "2 block instances added to selection.".to_owned(),
                }
            );
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // NamedRefusal from service closes session terminally
    let (mut session, _) = Session::begin(make_input(
        ExecutionModeV1::PromptThenService,
        Vec::new(),
        Vec::new(),
    ))
    .unwrap();
    session.feed(parsed_event(2, ParsedInputV1::Enter)).unwrap();
    let refusal = session
        .feed(service_reply_event(
            3,
            1,
            FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    code: ErrorCodeV1::InvalidObjectFact,
                    correlation: Some(corr(3)),
                    field: FamilyFieldV1::ServiceReply,
                    diagnostic: "document block table busy".to_owned(),
                    retryable: false,
                },
            },
        ))
        .unwrap();
    assert!(session.is_closed());
    assert!(matches!(
        refusal.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));
}

#[test]
fn invalid_and_malformed_inputs_return_structured_errors_without_panicking() {
    // 1. Unsupported schema version
    let mut bad_ver = make_input(ExecutionModeV1::Immediate, Vec::new(), Vec::new());
    bad_ver.schema_version = 99;
    assert_eq!(
        Session::begin(bad_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // 2. Nil session / document / non-1 begin request_id
    let mut bad_id = make_input(ExecutionModeV1::Immediate, Vec::new(), Vec::new());
    bad_id.correlation.session_id = 0;
    assert_eq!(
        Session::begin(bad_id).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_doc = make_input(ExecutionModeV1::Immediate, Vec::new(), Vec::new());
    bad_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(bad_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_req = make_input(ExecutionModeV1::Immediate, Vec::new(), Vec::new());
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    // 3. Non-finite CPlane
    let mut bad_frame = make_input(ExecutionModeV1::Immediate, Vec::new(), Vec::new());
    bad_frame.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        ..CPlaneFrameV1::WORLD_TOP
    });
    assert_eq!(
        Session::begin(bad_frame).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    // 4. Malformed object facts: missing block_definition_id, non-instance with def_id, non-finite & singular transform, duplicate id
    let mut missing_def = block_instance(0x20, BLOCK_DEF_A, true, false);
    missing_def.block_definition_id = None;
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![missing_def],
            Vec::new()
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidObjectFact
    );

    let mut extra_def = other_object(0x10, ObjectKindV1::Curve, true, false);
    extra_def.block_definition_id = Some(BLOCK_DEF_A);
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![extra_def],
            Vec::new()
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidObjectFact
    );

    let mut nan_xform = block_instance(0x20, BLOCK_DEF_A, true, false);
    nan_xform.transform = Some(AffineTransform4x4 {
        rows: [[f64::INFINITY; 4]; 4],
    });
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![nan_xform],
            Vec::new()
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::NonFinite
    );

    let mut zero_xform = block_instance(0x20, BLOCK_DEF_A, true, false);
    zero_xform.transform = Some(AffineTransform4x4 {
        rows: [
            [0.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    });
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![zero_xform],
            Vec::new()
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidObjectFact
    );

    let mut bad_row_xform = block_instance(0x20, BLOCK_DEF_A, true, false);
    let mut bad_row = AffineTransform4x4::IDENTITY;
    bad_row.rows[3][3] = 0.0;
    bad_row_xform.transform = Some(bad_row);
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![bad_row_xform],
            Vec::new()
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidObjectFact
    );

    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![
                block_instance(0x20, BLOCK_DEF_A, true, false),
                block_instance(0x20, BLOCK_DEF_B, true, false),
            ],
            Vec::new()
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidIdentity
    );

    // 5. Bounds checks: exceeding MAX_TEXT_BYTES_V1 and MAX_RECORDS_V1
    let mut long_name = block_instance(0x20, BLOCK_DEF_A, true, false);
    long_name.display_name = "x".repeat(MAX_TEXT_BYTES_V1 + 1);
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![long_name],
            Vec::new()
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::LimitExceeded
    );

    let too_many: Vec<ModelObjectFactV1> = (1..=(MAX_RECORDS_V1 as u32 + 1))
        .map(|i| ModelObjectFactV1 {
            id: id_from_u32(i),
            kind: ObjectKindV1::Curve,
            visible: true,
            locked: false,
            block_definition_id: None,
            layer_id: None,
            owner_id: None,
            transform: None,
            revision: 1,
            display_name: String::new(),
        })
        .collect();
    assert_eq!(
        Session::begin(make_input(ExecutionModeV1::Immediate, too_many, Vec::new()))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // Effective plan capacity (MAX_SELECTABLE_INSTANCES_V1 = 21,845) is checked before offering confirmation
    let over_plan_cap: Vec<ModelObjectFactV1> = (1..=(MAX_SELECTABLE_INSTANCES_V1 as u32 + 1))
        .map(|i| ModelObjectFactV1 {
            id: id_from_u32(i),
            kind: ObjectKindV1::BlockInstance,
            visible: true,
            locked: false,
            block_definition_id: Some(BLOCK_DEF_A),
            layer_id: Some(LAYER_ID),
            owner_id: None,
            transform: Some(AffineTransform4x4::IDENTITY),
            revision: 1,
            display_name: String::new(),
        })
        .collect();
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::ConfirmPrompt,
            over_plan_cap,
            Vec::new()
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // 6. Rejected feed events leave session state and watermark untouched
    let (mut session, _) = Session::begin(make_input(
        ExecutionModeV1::PromptThenService,
        Vec::new(),
        Vec::new(),
    ))
    .unwrap();
    // Duplicate request_id 1
    assert_eq!(
        session
            .feed(parsed_event(1, ParsedInputV1::Enter))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    // Out-of-order request_id 3
    assert_eq!(
        session
            .feed(parsed_event(3, ParsedInputV1::Enter))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    // Non-finite point
    assert_eq!(
        session
            .feed(parsed_event(2, ParsedInputV1::Point([f64::NAN, 0.0, 0.0])))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    // Unsolicited service reply at AwaitConfirm
    assert_eq!(
        session
            .feed(service_reply_event(
                2,
                1,
                FamilyServiceResultV1::BlockInstancesResolved {
                    objects: Vec::new()
                }
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::UnexpectedService
    );
    // Advancing document_revision on non-cancel Confirm must return StaleRevision without mutating watermark
    let mut rev8_confirm = parsed_event(2, ParsedInputV1::Enter);
    rev8_confirm.correlation.document_revision = REVISION + 1;
    assert_eq!(
        session.feed(rev8_confirm).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session.last_request_id(), 1);

    // Cancel remains accepted even if document_revision advanced
    let (mut cancel_session, _) = Session::begin(make_input(
        ExecutionModeV1::ConfirmPrompt,
        vec![block_instance(0x20, BLOCK_DEF_A, true, false)],
        Vec::new(),
    ))
    .unwrap();
    let mut rev8_cancel = parsed_event(2, ParsedInputV1::Cancel);
    rev8_cancel.correlation.document_revision = REVISION + 1;
    assert_eq!(
        cancel_session.feed(rev8_cancel).unwrap().outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(cancel_session.is_closed());
    assert_eq!(session.last_request_id(), 1);

    // Consecutive request_id 2 still works after rejections
    session.feed(parsed_event(2, ParsedInputV1::Enter)).unwrap();
    assert_eq!(session.last_request_id(), 2);

    // Wrong service kind control is rejected without advancing watermark
    let wrong_kind = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(3),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_ID,
                service_request_id: 1,
                document_id: DOC_ID,
                base_revision: REVISION,
                kind: FamilyServiceKindV1::UnexpectedKindControl,
            },
            result: FamilyServiceResultV1::BlockInstancesResolved {
                objects: Vec::new(),
            },
        }),
    };
    assert_eq!(
        session.feed(wrong_kind).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session.last_request_id(), 2);

    // 7. Descriptor check & PlanV1::validate negative checks
    assert!(SelBlockOperationV1::SelBlockInstance
        .descriptor(ExecutionModeV1::Immediate)
        .validate()
        .is_ok());
    assert!(SelBlockOperationV1::SelBlockInstance
        .descriptor(ExecutionModeV1::ConfirmPrompt)
        .validate()
        .is_ok());
    assert_eq!(COMMAND_NAME, "SelBlockInstance");

    let mut bad_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(1),
        expected_operands: vec![OperandRefV1 {
            object_id: id(0x20),
            revision: 1,
            component: None,
        }],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::SelectBlockInstances {
            added_ids: vec![id(0x20)],
            resulting_selection_ids: vec![id(0x20)],
            added_count: 1,
            matching_instance_count: 1,
            total_selection_count: 1,
            report: "1 block instance added to selection.".to_owned(),
        },
    };
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );
    bad_plan.history_intent = HistoryIntentV1::NoNewRecord;
    bad_plan.consume_ids.push(id(0x20));
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    // matching_instance_count > total_selection_count rejected
    let inconsistent_counts = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(1),
        expected_operands: vec![OperandRefV1 {
            object_id: id(0x20),
            revision: 1,
            component: None,
        }],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::NoNewRecord,
        family: FamilyPlanV1::SelectBlockInstances {
            added_ids: vec![id(0x20)],
            resulting_selection_ids: vec![id(0x20)],
            added_count: 1,
            matching_instance_count: 2,
            total_selection_count: 1,
            report: "1 block instance added to selection.".to_owned(),
        },
    };
    assert_eq!(
        inconsistent_counts.validate().unwrap_err().code,
        ErrorCodeV1::InvalidSelectionPlan
    );

    // added_ids not forming ordered suffix of resulting_selection_ids rejected
    let bad_order = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(1),
        expected_operands: vec![OperandRefV1 {
            object_id: id(0x20),
            revision: 1,
            component: None,
        }],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::NoNewRecord,
        family: FamilyPlanV1::SelectBlockInstances {
            added_ids: vec![id(0x20)],
            resulting_selection_ids: vec![id(0x20), id(0x10)],
            added_count: 1,
            matching_instance_count: 1,
            total_selection_count: 2,
            report: "1 block instance added to selection.".to_owned(),
        },
    };
    assert_eq!(
        bad_order.validate().unwrap_err().code,
        ErrorCodeV1::InvalidSelectionPlan
    );
}

#[test]
fn shared_block_table_and_affine_transforms_drive_selection() {
    let mut table = BlockTable::new();
    table
        .add_definition(BlockDefinition {
            id: BLOCK_DEF_A,
            name: "Bracket".to_owned(),
            description: String::new(),
            url: String::new(),
            url_description: String::new(),
            base_point: [0.0; 3],
            link_mode: BlockLinkMode::Embedded,
            link_path: None,
            members: Vec::new(),
        })
        .unwrap();
    table
        .add_definition(BlockDefinition {
            id: BLOCK_DEF_B,
            name: "Bolt".to_owned(),
            description: String::new(),
            url: String::new(),
            url_description: String::new(),
            base_point: [0.0; 3],
            link_mode: BlockLinkMode::Embedded,
            link_path: None,
            members: Vec::new(),
        })
        .unwrap();

    let translated = AffineTransform4x4::translation(10.0, -4.0, 2.5).unwrap();
    let mirrored = AffineTransform4x4::mirror_plane_through_origin([1.0, 0.0, 0.0]).unwrap();
    let rotated = AffineTransform4x4::rotation_z(std::f64::consts::FRAC_PI_4).unwrap();

    table
        .add_instance(BlockInstance {
            id: 101,
            definition_id: BLOCK_DEF_A,
            transform: translated,
            layer_id: LAYER_ID,
            state: ObjectState::Normal,
            group_ids: Vec::new(),
        })
        .unwrap();
    table
        .add_instance(BlockInstance {
            id: 102,
            definition_id: BLOCK_DEF_A,
            transform: mirrored,
            layer_id: LAYER_ID,
            state: ObjectState::Hidden,
            group_ids: Vec::new(),
        })
        .unwrap();
    table
        .add_instance(BlockInstance {
            id: 103,
            definition_id: BLOCK_DEF_B,
            transform: rotated,
            layer_id: LAYER_ID,
            state: ObjectState::Locked,
            group_ids: Vec::new(),
        })
        .unwrap();
    table
        .add_instance(BlockInstance {
            id: 104,
            definition_id: BLOCK_DEF_B,
            transform: mirrored,
            layer_id: LAYER_ID,
            state: ObjectState::Normal,
            group_ids: Vec::new(),
        })
        .unwrap();

    let non_inst = NonInstanceObject {
        id: 201,
        layer_id: LAYER_ID,
        state: ObjectState::Normal,
        kind: MemberGeometryKind::Curve,
    };
    table.add_non_instance(non_inst).unwrap();

    let mut objects = facts_from_block_table(&table, 3);
    objects.push(ModelObjectFactV1::from_non_instance(
        &non_inst,
        3,
        "GuideCurve",
    ));

    let (_, step) = Session::begin(make_input(ExecutionModeV1::Immediate, objects, Vec::new()))
        .expect("BlockTable projection should succeed");
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(
        plan.family,
        FamilyPlanV1::SelectBlockInstances {
            added_ids: vec![101, 104],
            resulting_selection_ids: vec![101, 104],
            added_count: 2,
            matching_instance_count: 2,
            total_selection_count: 2,
            report: "2 block instances added to selection.".to_owned(),
        }
    );
}

#[test]
fn nested_block_cycle_check_rejects_cycles_and_skips_nested_members() {
    // 1. Acyclic nesting (BLOCK_DEF_A contains nested instance of BLOCK_DEF_B):
    //    nested member is NOT selected as a top-level instance, only top-level instance is selected.
    let mut nested_ok = block_instance(0x30, BLOCK_DEF_B, true, false);
    nested_ok.owner_id = Some(BLOCK_DEF_A);
    let top_level = block_instance(0x31, BLOCK_DEF_A, true, false);
    assert!(!is_selectable_block_instance(&nested_ok));
    assert!(is_selectable_block_instance(&top_level));

    let (_, step) = Session::begin(make_input(
        ExecutionModeV1::Immediate,
        vec![nested_ok, top_level],
        Vec::new(),
    ))
    .expect("acyclic nested block definition should succeed");
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(
        plan.family,
        FamilyPlanV1::SelectBlockInstances {
            added_ids: vec![id(0x31)],
            resulting_selection_ids: vec![id(0x31)],
            added_count: 1,
            matching_instance_count: 1,
            total_selection_count: 1,
            report: "1 block instance added to selection.".to_owned(),
        }
    );

    // 2. Direct self-cycle (A -> A) rejected via shared would_create_cycle
    let mut self_cycle = block_instance(0x40, BLOCK_DEF_A, true, false);
    self_cycle.owner_id = Some(BLOCK_DEF_A);
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![self_cycle],
            Vec::new(),
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidObjectFact
    );

    // 3. Transitive 3-node cycle (A -> B -> C -> A) rejected via shared would_create_cycle
    let mut edge_ab = block_instance(0x41, BLOCK_DEF_B, true, false);
    edge_ab.owner_id = Some(BLOCK_DEF_A);
    let mut edge_bc = block_instance(0x42, BLOCK_DEF_C, true, false);
    edge_bc.owner_id = Some(BLOCK_DEF_B);
    let mut edge_ca = block_instance(0x43, BLOCK_DEF_A, true, false);
    edge_ca.owner_id = Some(BLOCK_DEF_C);
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![edge_ab.clone(), edge_bc.clone(), edge_ca.clone()],
            Vec::new(),
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidObjectFact
    );

    // 4. Transitive cycle returned from service reply is also rejected without closing/corrupting state
    let (mut session, _) = Session::begin(make_input(
        ExecutionModeV1::PromptThenService,
        Vec::new(),
        Vec::new(),
    ))
    .unwrap();
    session.feed(parsed_event(2, ParsedInputV1::Enter)).unwrap();
    let err = session
        .feed(service_reply_event(
            3,
            1,
            FamilyServiceResultV1::BlockInstancesResolved {
                objects: vec![edge_ab, edge_bc, edge_ca],
            },
        ))
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::InvalidObjectFact);
    assert_eq!(session.last_request_id(), 2);

    // 5. u64 NIL_ID (0) rejections on object id, definition id, layer id, owner id
    let mut nil_obj = block_instance(0x50, BLOCK_DEF_A, true, false);
    nil_obj.id = NIL_ID;
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![nil_obj],
            Vec::new(),
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nil_def = block_instance(0x51, BLOCK_DEF_A, true, false);
    nil_def.block_definition_id = Some(NIL_ID);
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![nil_def],
            Vec::new(),
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nil_layer = block_instance(0x52, BLOCK_DEF_A, true, false);
    nil_layer.layer_id = Some(NIL_ID);
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![nil_layer],
            Vec::new(),
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nil_owner = block_instance(0x53, BLOCK_DEF_A, true, false);
    nil_owner.owner_id = Some(NIL_ID);
    assert_eq!(
        Session::begin(make_input(
            ExecutionModeV1::Immediate,
            vec![nil_owner],
            Vec::new(),
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidIdentity
    );
}
