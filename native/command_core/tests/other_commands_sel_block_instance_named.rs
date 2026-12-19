// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for `other_commands::sel_block_instance_named::v1` (`#1001`).

use narwhal_command_core::other_commands::sel_block_instance_named::v1::{
    ActionV1, BlockDefinitionFactV1, BlockDefinitionIdV1, BlockInstanceFactV1, CPlaneFrameV1,
    ComponentKindV1, ComponentRefV1, CorrelationV1, DefinitionChoiceV1, ErrorCodeV1, ErrorV1,
    EventV1, EventValueV1, FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1, FamilyPlanV1,
    FamilyServiceKindV1, FamilyServiceResultV1, HistoryIntentV1, InputV1, ObjectIdV1, OperandRefV1,
    ParsedInputV1, PlanV1, SelBlockInstanceNamedOperationV1, ServiceCorrelationV1, ServiceReplyV1,
    Session, StepOutcomeV1, COMMAND_NAME, MAX_TEXT_FIELD_BYTES, MAX_TOTAL_RECORDS,
    SCHEMA_VERSION_V1, SELECT_BLOCK_NAME_PROMPT,
};

const DOC_D: [u8; 16] = [0x11; 16];
const DOC_OTHER: [u8; 16] = [0x22; 16];
const SESSION_1: u64 = 101;
const SESSION_2: u64 = 202;
const REV_5: u64 = 5;

fn id(tag: u8) -> [u8; 16] {
    [tag; 16]
}

const DEF_A: BlockDefinitionIdV1 = [0xA0; 16];
const DEF_B: BlockDefinitionIdV1 = [0xB0; 16];
const DEF_C: BlockDefinitionIdV1 = [0xC0; 16];

fn corr(
    session_id: u64,
    request_id: u64,
    document_id: [u8; 16],
    document_revision: u64,
) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id,
        document_revision,
    }
}

fn op(object_id: ObjectIdV1, revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id,
        revision,
        component: None,
    }
}

fn def(definition_id: BlockDefinitionIdV1, name: &str) -> BlockDefinitionFactV1 {
    BlockDefinitionFactV1 {
        id: definition_id,
        name: name.to_owned(),
    }
}

fn inst(
    object_id: ObjectIdV1,
    revision: u64,
    definition_id: BlockDefinitionIdV1,
    visible: bool,
    locked: bool,
    parent_definition_id: Option<BlockDefinitionIdV1>,
) -> BlockInstanceFactV1 {
    BlockInstanceFactV1 {
        operand: op(object_id, revision),
        definition_id,
        visible,
        locked,
        parent_definition_id,
    }
}

fn make_input(
    session_id: u64,
    definitions: Vec<BlockDefinitionFactV1>,
    instances: Vec<BlockInstanceFactV1>,
    operands: Vec<OperandRefV1>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, 1, DOC_D, REV_5),
        operands,
        frame: None,
        family: FamilyInputV1 {
            definitions,
            instances,
        },
    }
}

fn parsed_event(session_id: u64, request_id: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, DOC_D, REV_5),
        value: EventValueV1::Parsed(parsed),
    }
}

#[test]
fn descriptor_matches_command_name_and_prompt() {
    let desc = SelBlockInstanceNamedOperationV1.descriptor();
    assert!(desc.validate().is_ok());
    assert_eq!(desc.name, COMMAND_NAME);
    assert_eq!(desc.steps.len(), 1);
    assert_eq!(desc.steps[0].0, SELECT_BLOCK_NAME_PROMPT);
    assert!(desc.cancel_on_empty_set);
}

#[test]
fn select_by_name_a_selects_only_visible_unlocked_top_level_a_instances() {
    let a_ok_1 = id(0x01);
    let a_hidden = id(0x02);
    let a_locked = id(0x03);
    let a_nested = id(0x04);
    let b_ok = id(0x05);
    let a_ok_2 = id(0x06);

    let definitions = vec![def(DEF_A, "A"), def(DEF_B, "B")];
    let instances = vec![
        inst(a_ok_1, 1, DEF_A, true, false, None),
        inst(a_hidden, 1, DEF_A, false, false, None),
        inst(a_locked, 1, DEF_A, true, true, None),
        inst(a_nested, 1, DEF_A, true, false, Some(DEF_B)),
        inst(b_ok, 1, DEF_B, true, false, None),
        inst(a_ok_2, 2, DEF_A, true, false, None),
    ];

    for input_event in [
        ParsedInputV1::Text("A".to_owned()),
        ParsedInputV1::Text("  a  ".to_owned()),
        ParsedInputV1::ChooseNames(vec!["A".to_owned()]),
    ] {
        let (mut session, begin_step) = Session::begin(make_input(
            SESSION_1,
            definitions.clone(),
            instances.clone(),
            Vec::new(),
        ))
        .expect("begin should succeed");
        assert!(matches!(
            begin_step.outcome,
            StepOutcomeV1::AwaitInput { ref actions, .. }
                if actions == &[
                    ActionV1::ChooseNames,
                    ActionV1::ToggleDefinition,
                    ActionV1::ConfirmSelection,
                    ActionV1::Cancel,
                ]
        ));

        let step = session
            .feed(parsed_event(SESSION_1, 2, input_event))
            .expect("selecting A should succeed");
        assert!(session.is_closed());
        match step.outcome {
            StepOutcomeV1::Ready { plan } => {
                assert!(plan.validate().is_ok());
                assert!(plan.consume_ids.is_empty());
                assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
                assert_eq!(plan.expected_operands, vec![op(a_ok_1, 1), op(a_ok_2, 2)]);
                assert_eq!(
                    plan.family,
                    FamilyPlanV1::SelectBlockInstances {
                        definition_ids: vec![DEF_A],
                        definition_names: vec!["A".to_owned()],
                        selected_instance_ids: vec![a_ok_1, a_ok_2],
                        skipped_hidden: 1,
                        skipped_locked: 1,
                        skipped_nested: 1,
                    }
                );
                assert!(plan.verify_preconditions(DOC_D, REV_5, &instances).is_ok());
            }
            other => panic!("expected Ready plan, got {other:?}"),
        }
    }
}

#[test]
fn multi_name_selection_and_preselected_pre_ticking() {
    let a_1 = id(0x01);
    let a_hidden = id(0x02);
    let b_1 = id(0x03);
    let c_nested = id(0x04);

    let definitions = vec![def(DEF_B, "B"), def(DEF_A, "A"), def(DEF_C, "C")];
    let instances = vec![
        inst(a_1, 3, DEF_A, true, false, None),
        inst(a_hidden, 3, DEF_A, false, false, None),
        inst(b_1, 4, DEF_B, true, false, None),
        inst(c_nested, 5, DEF_C, true, false, Some(DEF_A)),
    ];

    // Preselecting top-level instance a_1 pre-ticks A (and nested c_nested or non-block id does not).
    let (mut session, begin_step) = Session::begin(make_input(
        SESSION_1,
        definitions.clone(),
        instances.clone(),
        vec![op(a_1, 3), op(c_nested, 5), op(id(0xEE), 1)],
    ))
    .expect("begin should succeed");

    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.ticked_definition_ids, vec![DEF_A]);
            assert_eq!(
                prompt.choices,
                vec![
                    DefinitionChoiceV1 {
                        id: DEF_A,
                        name: "A".to_owned(),
                        pre_ticked: true,
                        selectable_instance_count: 1,
                        total_top_level_instance_count: 2,
                    },
                    DefinitionChoiceV1 {
                        id: DEF_B,
                        name: "B".to_owned(),
                        pre_ticked: false,
                        selectable_instance_count: 1,
                        total_top_level_instance_count: 1,
                    },
                    DefinitionChoiceV1 {
                        id: DEF_C,
                        name: "C".to_owned(),
                        pre_ticked: false,
                        selectable_instance_count: 0,
                        total_top_level_instance_count: 0,
                    },
                ]
            );
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }

    // Toggle B on and confirm -> selects both A and B top-level visible unlocked instances.
    let toggled = session
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::ToggleDefinition("B".to_owned()),
        ))
        .expect("toggle B should succeed");
    match toggled.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.ticked_definition_ids, vec![DEF_A, DEF_B]);
        }
        other => panic!("expected AwaitInput after toggle, got {other:?}"),
    }

    let confirmed = session
        .feed(parsed_event(SESSION_1, 3, ParsedInputV1::ConfirmSelection))
        .expect("confirm should emit plan");
    assert!(session.is_closed());
    match confirmed.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::SelectBlockInstances {
                    definition_ids: vec![DEF_A, DEF_B],
                    definition_names: vec!["A".to_owned(), "B".to_owned()],
                    selected_instance_ids: vec![a_1, b_1],
                    skipped_hidden: 1,
                    skipped_locked: 0,
                    skipped_nested: 0,
                }
            );
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }

    // Direct multi-name ChooseNames(["A", "B"]) also selects both.
    let (mut session2, _) = Session::begin(make_input(
        SESSION_2,
        definitions.clone(),
        instances.clone(),
        Vec::new(),
    ))
    .expect("begin should succeed");
    let multi = session2
        .feed(parsed_event(
            SESSION_2,
            2,
            ParsedInputV1::ChooseNames(vec!["A".to_owned(), "B".to_owned()]),
        ))
        .expect("ChooseNames should emit plan");
    match multi.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::SelectBlockInstances {
                    definition_ids: vec![DEF_A, DEF_B],
                    definition_names: vec!["A".to_owned(), "B".to_owned()],
                    selected_instance_ids: vec![a_1, b_1],
                    skipped_hidden: 1,
                    skipped_locked: 0,
                    skipped_nested: 0,
                }
            );
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }

    // Enter with pre-ticked definition confirms without extra steps.
    let (mut session3, _) = Session::begin(make_input(
        SESSION_1,
        definitions,
        instances,
        vec![op(a_1, 3)],
    ))
    .expect("begin should succeed");
    let enter_step = session3
        .feed(parsed_event(SESSION_1, 2, ParsedInputV1::Enter))
        .expect("Enter with pre-ticked definition should select A");
    match enter_step.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::SelectBlockInstances {
                    definition_ids: vec![DEF_A],
                    definition_names: vec!["A".to_owned()],
                    selected_instance_ids: vec![a_1],
                    skipped_hidden: 1,
                    skipped_locked: 0,
                    skipped_nested: 0,
                }
            );
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }
}

#[test]
fn unknown_definition_name_is_reported_and_selects_nothing() {
    let a_1 = id(0x01);
    let definitions = vec![def(DEF_A, "A")];
    let instances = vec![inst(a_1, 1, DEF_A, true, false, None)];

    let (mut session, _) =
        Session::begin(make_input(SESSION_1, definitions, instances, Vec::new()))
            .expect("begin should succeed");

    // Unknown single typed name -> clearly reported, 0 selected (stays at prompt).
    let unknown = session
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Text("Missing".to_owned()),
        ))
        .expect("unknown name returns retryable diagnostic");
    assert!(!session.is_closed());
    match unknown.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::UnknownDefinition);
            assert!(err.retryable);
            assert!(err.diagnostic.contains("Missing"));
        }
        other => panic!("expected UnknownDefinition diagnostic, got {other:?}"),
    }

    // Mixed known + unknown ChooseNames -> clearly reported, 0 selected (no partial subset).
    let mixed = session
        .feed(parsed_event(
            SESSION_1,
            3,
            ParsedInputV1::ChooseNames(vec!["A".to_owned(), "Ghost".to_owned()]),
        ))
        .expect("mixed unknown name returns retryable diagnostic");
    match mixed.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::UnknownDefinition);
            assert!(err.diagnostic.contains("Ghost"));
        }
        other => panic!("expected UnknownDefinition diagnostic, got {other:?}"),
    }

    // Recovery after unknown-name diagnostic still works cleanly.
    let ok = session
        .feed(parsed_event(
            SESSION_1,
            4,
            ParsedInputV1::Text("A".to_owned()),
        ))
        .expect("valid retry should succeed");
    assert!(matches!(ok.outcome, StepOutcomeV1::Ready { .. }));

    // 400 distinct 64-byte unknown names stay strictly within MAX_TEXT_FIELD_BYTES.
    let (mut bounded_session, _) = Session::begin(make_input(
        SESSION_2,
        vec![def(DEF_A, "A")],
        vec![inst(a_1, 1, DEF_A, true, false, None)],
        Vec::new(),
    ))
    .expect("begin should succeed");
    let many_unknown: Vec<String> = (0..400).map(|i| format!("Missing_{i:056}")).collect();
    let bounded_step = bounded_session
        .feed(parsed_event(
            SESSION_2,
            2,
            ParsedInputV1::ChooseNames(many_unknown),
        ))
        .expect("many unknown names should return bounded diagnostic");
    match bounded_step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::UnknownDefinition);
            assert!(err.diagnostic.len() <= MAX_TEXT_FIELD_BYTES);
            assert!(err.diagnostic.contains(" more)"));
        }
        other => panic!("expected bounded UnknownDefinition diagnostic, got {other:?}"),
    }

    // Unicode case folding matches Σ / ς across duplicate detection and queries.
    assert_eq!(
        Session::begin(make_input(
            SESSION_2,
            vec![def(DEF_A, "Σ"), def(DEF_B, "ς")],
            vec![],
            vec![],
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::DuplicateDefinition
    );
    let (mut sigma_session, _) = Session::begin(make_input(
        SESSION_2,
        vec![def(DEF_A, "Σ")],
        vec![inst(a_1, 1, DEF_A, true, false, None)],
        vec![],
    ))
    .expect("begin should succeed");
    let sigma_ok = sigma_session
        .feed(parsed_event(
            SESSION_2,
            2,
            ParsedInputV1::Text("ς".to_owned()),
        ))
        .expect("final sigma should match capital sigma");
    assert!(matches!(sigma_ok.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn non_selectable_only_definition_finishes_with_no_change_and_no_undo() {
    let definitions = vec![def(DEF_A, "A"), def(DEF_B, "B")];
    let instances = vec![
        inst(id(0x01), 1, DEF_A, false, false, None),
        inst(id(0x02), 1, DEF_A, true, true, None),
        inst(id(0x03), 1, DEF_A, true, false, Some(DEF_B)),
    ];

    let (mut session, _) =
        Session::begin(make_input(SESSION_1, definitions, instances, Vec::new()))
            .expect("begin should succeed");

    let step = session
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Text("A".to_owned()),
        ))
        .expect("valid name with no selectable instances returns NoChange");
    assert!(session.is_closed());
    match step.outcome {
        StepOutcomeV1::NoChange {
            reason:
                FamilyNoChangeV1::NoSelectableInstances {
                    definition_ids,
                    definition_names,
                    skipped_hidden,
                    skipped_locked,
                    skipped_nested,
                    message,
                },
        } => {
            assert_eq!(definition_ids, vec![DEF_A]);
            assert_eq!(definition_names, vec!["A"]);
            assert_eq!(skipped_hidden, 1);
            assert_eq!(skipped_locked, 1);
            assert_eq!(skipped_nested, 1);
            assert!(message.contains("A"));
        }
        other => panic!("expected NoChange, got {other:?}"),
    }
}

#[test]
fn cancel_at_every_prompt_produces_cancelled_and_no_undo_record() {
    let definitions = vec![def(DEF_A, "A")];
    let instances = vec![inst(id(0x01), 1, DEF_A, true, false, None)];

    // 1. Cancel immediately at initial prompt.
    let (mut s1, _) = Session::begin(make_input(
        SESSION_1,
        definitions.clone(),
        instances.clone(),
        Vec::new(),
    ))
    .expect("begin should succeed");
    let step = s1
        .feed(parsed_event(SESSION_1, 2, ParsedInputV1::Cancel))
        .expect("cancel should succeed");
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s1.is_closed());

    // 2. Empty Enter with nothing ticked cancels.
    let (mut s2, _) = Session::begin(make_input(
        SESSION_1,
        definitions.clone(),
        instances.clone(),
        Vec::new(),
    ))
    .expect("begin should succeed");
    let step = s2
        .feed(parsed_event(SESSION_1, 2, ParsedInputV1::Enter))
        .expect("empty Enter should cancel");
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s2.is_closed());

    // 3. Cancel after unknown-name retryable diagnostic.
    let (mut s3, _) = Session::begin(make_input(
        SESSION_1,
        definitions.clone(),
        instances.clone(),
        Vec::new(),
    ))
    .expect("begin should succeed");
    let _ = s3
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Text("Missing".to_owned()),
        ))
        .expect("unknown name stays open");
    let step = s3
        .feed(parsed_event(SESSION_1, 3, ParsedInputV1::Cancel))
        .expect("cancel after diagnostic should succeed");
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s3.is_closed());

    // 4. Cancel after preselected pre-ticking / toggling.
    let (mut s4, _) = Session::begin(make_input(
        SESSION_1,
        definitions,
        instances,
        vec![op(id(0x01), 1)],
    ))
    .expect("begin should succeed");
    let step = s4
        .feed(parsed_event(SESSION_1, 2, ParsedInputV1::Cancel))
        .expect("cancel with preselection should succeed");
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s4.is_closed());
}

#[test]
fn invalid_and_malformed_inputs_return_structured_errors_without_panicking() {
    // Begin rejections.
    let mut bad_ver = make_input(SESSION_1, vec![], vec![], vec![]);
    bad_ver.schema_version = 99;
    assert_eq!(
        Session::begin(bad_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut bad_corr = make_input(0, vec![], vec![], vec![]);
    bad_corr.correlation.session_id = 0;
    assert_eq!(
        Session::begin(bad_corr).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_req = make_input(SESSION_1, vec![], vec![], vec![]);
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let mut bad_frame = make_input(SESSION_1, vec![], vec![], vec![]);
    bad_frame.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(bad_frame).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let dup_def = make_input(
        SESSION_1,
        vec![def(DEF_A, "Door"), def(DEF_B, " door ")],
        vec![],
        vec![],
    );
    assert_eq!(
        Session::begin(dup_def).unwrap_err().code,
        ErrorCodeV1::DuplicateDefinition
    );

    let self_nested = make_input(
        SESSION_1,
        vec![def(DEF_A, "A")],
        vec![inst(id(0x01), 1, DEF_A, true, false, Some(DEF_A))],
        vec![],
    );
    assert_eq!(
        Session::begin(self_nested).unwrap_err().code,
        ErrorCodeV1::SelfNestedInstance
    );

    let comp_inst = make_input(
        SESSION_1,
        vec![def(DEF_A, "A")],
        vec![BlockInstanceFactV1 {
            operand: OperandRefV1 {
                object_id: id(0x01),
                revision: 1,
                component: Some(ComponentRefV1 {
                    owner_id: id(0x01),
                    kind: ComponentKindV1::Face,
                    occurrence: 0,
                    revision: 1,
                }),
            },
            definition_id: DEF_A,
            visible: true,
            locked: false,
            parent_definition_id: None,
        }],
        vec![],
    );
    assert_eq!(
        Session::begin(comp_inst).unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let too_many = make_input(
        SESSION_1,
        vec![],
        vec![],
        vec![op(id(0x01), 1); MAX_TOTAL_RECORDS + 1],
    );
    assert_eq!(
        Session::begin(too_many).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Feed rejections leave session & watermark unchanged.
    let (mut session, _) = Session::begin(make_input(
        SESSION_1,
        vec![def(DEF_A, "A")],
        vec![inst(id(0x01), 1, DEF_A, true, false, None)],
        Vec::new(),
    ))
    .expect("begin should succeed");

    let mut bad_evt_ver = parsed_event(SESSION_1, 2, ParsedInputV1::Cancel);
    bad_evt_ver.schema_version = 2;
    assert_eq!(
        session.feed(bad_evt_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session.last_accepted_request_id(), 1);

    assert_eq!(
        session
            .feed(parsed_event(
                SESSION_1,
                2,
                ParsedInputV1::Point([f64::INFINITY, 0.0, 0.0]),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        session
            .feed(parsed_event(
                SESSION_1,
                2,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_FIELD_BYTES + 1)),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(
        session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_1, 2, DOC_OTHER, REV_5),
                value: EventValueV1::Parsed(ParsedInputV1::Cancel),
            })
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(
        session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_1, 2, DOC_D, REV_5 + 1),
                value: EventValueV1::Parsed(ParsedInputV1::Cancel),
            })
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(
        session
            .feed(parsed_event(SESSION_1, 1, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        session
            .feed(parsed_event(SESSION_1, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(
        session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_1, 2, DOC_D, REV_5),
                value: EventValueV1::ServiceReply(ServiceReplyV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: ServiceCorrelationV1 {
                        session_id: SESSION_1,
                        service_request_id: 1,
                        document_id: DOC_D,
                        base_revision: REV_5,
                        kind: FamilyServiceKindV1::UnexpectedKindControl,
                    },
                    result: FamilyServiceResultV1::NamedRefusal {
                        error: ErrorV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            code: ErrorCodeV1::UnsupportedRoute,
                            correlation: None,
                            field: FamilyFieldV1::ServiceReply,
                            diagnostic: "unexpected".to_owned(),
                            retryable: false,
                        },
                    },
                }),
            })
            .unwrap_err()
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session.last_accepted_request_id(), 1);

    // Valid event at request_id 2 still works after rejections.
    let done = session
        .feed(parsed_event(
            SESSION_1,
            2,
            ParsedInputV1::Text("A".to_owned()),
        ))
        .expect("valid request 2 succeeds");
    assert!(matches!(done.outcome, StepOutcomeV1::Ready { .. }));
    assert!(session.is_closed());
    assert_eq!(
        session
            .feed(parsed_event(SESSION_1, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn plan_validation_and_preconditions_reject_stale_or_invalid_plans() {
    let valid_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 2, DOC_D, REV_5),
        expected_operands: vec![op(id(0x01), 1)],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::NoNewRecord,
        family: FamilyPlanV1::SelectBlockInstances {
            definition_ids: vec![DEF_A],
            definition_names: vec!["A".to_owned()],
            selected_instance_ids: vec![id(0x01)],
            skipped_hidden: 0,
            skipped_locked: 0,
            skipped_nested: 0,
        },
    };
    assert!(valid_plan.validate().is_ok());

    let mut with_consume = valid_plan.clone();
    with_consume.consume_ids.push(id(0x01));
    assert_eq!(
        with_consume.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut with_undo = valid_plan.clone();
    with_undo.history_intent = HistoryIntentV1::ExistingSingleRecordOnApply;
    assert_eq!(
        with_undo.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    // Live preconditions fail if instance became hidden or locked or nested.
    let hidden_live = vec![inst(id(0x01), 1, DEF_A, false, false, None)];
    assert_eq!(
        valid_plan
            .verify_preconditions(DOC_D, REV_5, &hidden_live)
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    // Component operands are rejected in both PlanV1::validate and verify_preconditions.
    let mut with_component = valid_plan.clone();
    with_component.expected_operands[0].component = Some(ComponentRefV1 {
        owner_id: id(0x01),
        kind: ComponentKindV1::Face,
        occurrence: 0,
        revision: 1,
    });
    assert_eq!(
        with_component.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );
    let mut live_with_component = vec![inst(id(0x01), 1, DEF_A, true, false, None)];
    live_with_component[0].operand.component = with_component.expected_operands[0].component;
    assert_eq!(
        valid_plan
            .verify_preconditions(DOC_D, REV_5, &live_with_component)
            .unwrap_err()
            .code,
        ErrorCodeV1::UnsupportedRoute
    );
}
