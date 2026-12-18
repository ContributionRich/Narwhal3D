//! Integration tests for `other_commands::object_names::v1` (#722).
//!
//! Exercises the real callable `v1::Session` producer and `PlanV1::validate`
//! across `SetObjectName` and `Rename`, literal acceptance witnesses, V1
//! schema/correlation/service-reply controls, resource bounds, non-finite
//! rejections, and independent concurrent sessions.

use narwhal_command_core::other_commands::object_names::v1::{
    ActionV1, CPlaneFrameV1, ComponentKindV1, ComponentRefV1, CorrelationV1, ErrorCodeV1, ErrorV1,
    EventV1, EventValueV1, ExactAuthorityV1, ExactRefV1, FamilyFieldV1, FamilyInputV1,
    FamilyNoChangeV1, FamilyPlanV1, FamilyPromptV1, FamilyServiceKindV1, FamilyServiceRequestV1,
    FamilyServiceResultV1, GeometryKindV1, HistoryIntentV1, InputV1, NamePatchV1, ObjectIdV1,
    ObjectNameFactV1, ObjectNameOperationV1, ObjectNameOptionsV1, ObjectNamePromptStageV1,
    ObjectSelectionV1, OperandRefV1, ParsedInputV1, PlanV1, ServiceCorrelationV1, ServiceReplyV1,
    Session, StepOutcomeV1, MAX_AGGREGATE_PAYLOAD_BYTES, MAX_SELECTED_TARGETS,
    MAX_TEXT_FIELD_BYTES, MAX_TOTAL_RECORDS, RENAME_NAME_PROMPT, RENAME_SELECT_PROMPT,
    SCHEMA_VERSION_V1, SET_OBJECT_NAME_NAME_PROMPT, SET_OBJECT_NAME_SELECT_PROMPT,
};

const DOC_D: [u8; 16] = [17; 16];
const DOC_OTHER: [u8; 16] = [99; 16];
const SESSION_S: u64 = 41;
const SESSION_S2: u64 = 42;
const REV_7: u64 = 7;

const ID_A: ObjectIdV1 = [0xA1; 16];
const ID_B: ObjectIdV1 = [0xB2; 16];
const ID_C: ObjectIdV1 = [0xC3; 16];
const ID_UNKNOWN: ObjectIdV1 = [0xEF; 16];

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

fn id_from_u32(n: u32) -> ObjectIdV1 {
    let mut out = [0u8; 16];
    let bytes = n.to_be_bytes();
    out[12] = bytes[0];
    out[13] = bytes[1];
    out[14] = bytes[2];
    out[15] = bytes[3];
    out
}

fn op(id: ObjectIdV1, revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id,
        revision,
        component: None,
    }
}

fn fact(id: ObjectIdV1, revision: u64, name: &str) -> ObjectNameFactV1 {
    ObjectNameFactV1 {
        operand: op(id, revision),
        current_name: name.to_string(),
    }
}

fn make_input(
    session_id: u64,
    operation: ObjectNameOperationV1,
    object_facts: Vec<ObjectNameFactV1>,
    operands: Vec<OperandRefV1>,
    append_counter: bool,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, 1, DOC_D, REV_7),
        operands,
        frame: None,
        family: FamilyInputV1 {
            operation,
            object_facts,
            options: ObjectNameOptionsV1 { append_counter },
        },
    }
}

fn parsed_event(session_id: u64, request_id: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, DOC_D, REV_7),
        value: EventValueV1::Parsed(parsed),
    }
}

fn service_reply_event(
    session_id: u64,
    request_id: u64,
    service_request_id: u64,
    result: FamilyServiceResultV1,
) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, DOC_D, REV_7),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id,
                service_request_id,
                document_id: DOC_D,
                base_revision: REV_7,
                kind: FamilyServiceKindV1::ResolveNameTargets,
            },
            result,
        }),
    }
}

#[test]
fn descriptors_match_measured_prompts_and_option_declarations() {
    let set_desc = ObjectNameOperationV1::SetObjectName.descriptor();
    assert!(set_desc.validate().is_ok());
    assert_eq!(set_desc.name, "SetObjectName");
    assert_eq!(set_desc.steps.len(), 2);
    assert_eq!(set_desc.steps[0].0, SET_OBJECT_NAME_SELECT_PROMPT);
    assert_eq!(set_desc.steps[1].0, SET_OBJECT_NAME_NAME_PROMPT);
    assert_eq!(set_desc.options.len(), 1);
    assert_eq!(set_desc.options[0].name, "AppendCounter");
    assert!(set_desc.cancel_on_empty_set);

    let rename_desc = ObjectNameOperationV1::Rename.descriptor();
    assert!(rename_desc.validate().is_ok());
    assert_eq!(rename_desc.name, "Rename");
    assert_eq!(rename_desc.steps.len(), 2);
    assert_eq!(rename_desc.steps[0].0, RENAME_SELECT_PROMPT);
    assert_eq!(rename_desc.steps[1].0, RENAME_NAME_PROMPT);
    assert!(rename_desc.options.is_empty());
    assert!(!rename_desc.cancel_on_empty_set);
}

#[test]
fn witness_1_rename_collision_refuses_and_unique_rename_targets_a_when_b_is_first_row() {
    // Document puts unrelated B ("Beta") first and target A ("Alpha") second.
    // This directly witnesses the required mutant ("Use the first document row ID
    // rather than the resolved target ID when emitting the name patch").
    let rows = vec![fact(ID_B, 10, "Beta"), fact(ID_A, 11, "Alpha")];

    // 1. Rename A to Beta (and case-insensitive "beta") refuses with DuplicateRenameTarget and no patch.
    for colliding_name in ["Beta", "beta"] {
        let (mut session, begin_step) = Session::begin(make_input(
            SESSION_S,
            ObjectNameOperationV1::Rename,
            rows.clone(),
            vec![op(ID_A, 11)],
            false,
        ))
        .expect("begin should succeed");
        assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
        assert!(matches!(
            begin_step.outcome,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1 {
                    operation: ObjectNameOperationV1::Rename,
                    stage: ObjectNamePromptStageV1::EnterName,
                    ..
                },
                ref actions,
                ..
            } if actions == &[ActionV1::Cancel]
        ));

        let req_step = session
            .feed(parsed_event(
                SESSION_S,
                2,
                ParsedInputV1::SuppliedName(colliding_name.to_string()),
            ))
            .expect("supplying name should request target resolution");
        let service_req_id = match req_step.outcome {
            StepOutcomeV1::AwaitService { request } => {
                assert_eq!(request.schema_version, SCHEMA_VERSION_V1);
                assert_eq!(
                    request.request,
                    FamilyServiceRequestV1::ResolveNameTargets {
                        selected_ids: vec![ID_A],
                        names: Vec::new(),
                    }
                );
                request.correlation.service_request_id
            }
            other => panic!("expected AwaitService, got {other:?}"),
        };

        let refused_step = session
            .feed(service_reply_event(
                SESSION_S,
                3,
                service_req_id,
                FamilyServiceResultV1::NameTargetsResolved {
                    ordered_ids: vec![ID_A],
                    current_names: vec!["Alpha".to_string()],
                },
            ))
            .expect("collision check produces terminal Refused step");
        assert_eq!(refused_step.schema_version, SCHEMA_VERSION_V1);
        match refused_step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.schema_version, SCHEMA_VERSION_V1);
                assert_eq!(error.code, ErrorCodeV1::DuplicateRenameTarget);
                assert!(error.diagnostic.contains("already named"));
            }
            other => panic!("expected terminal DuplicateRenameTarget refusal, got {other:?}"),
        }
        assert!(session.is_closed());
        let closed_err = session
            .feed(parsed_event(SESSION_S, 4, ParsedInputV1::Enter))
            .expect_err("closed session must reject further feeds");
        assert_eq!(closed_err.code, ErrorCodeV1::AlreadyComplete);
    }

    // 2. Rename A to Gamma yields exactly {id: A, expected_old_name: "Alpha", new_name: "Gamma"}.
    let (mut session, begin_step) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::Rename,
        rows.clone(),
        vec![op(ID_A, 11)],
        false,
    ))
    .expect("begin should succeed");
    assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);

    let req_step = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("Gamma".to_string()),
        ))
        .expect("supplying Gamma should emit ResolveNameTargets");
    let service_req_id = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let ready_step = session
        .feed(service_reply_event(
            SESSION_S,
            3,
            service_req_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: vec![ID_A],
                current_names: vec!["Alpha".to_string()],
            },
        ))
        .expect("Gamma rename should produce Ready plan");
    assert_eq!(ready_step.schema_version, SCHEMA_VERSION_V1);
    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(plan.correlation, corr(SESSION_S, 3, DOC_D, REV_7));
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(plan.expected_operands, vec![op(ID_A, 11)]);
    assert_eq!(
        plan.family,
        FamilyPlanV1::ObjectNames {
            operation: ObjectNameOperationV1::Rename,
            patches: vec![NamePatchV1 {
                id: ID_A,
                expected_old_name: "Alpha".to_string(),
                new_name: "Gamma".to_string(),
            }],
            append_counter: false,
        }
    );
    assert!(plan.validate().is_ok());
    assert!(plan.verify_preconditions(DOC_D, REV_7, &rows).is_ok());
    let wrong_doc_ack = plan
        .verify_preconditions(DOC_OTHER, REV_7, &rows)
        .expect_err("different document_id at ack must fail");
    assert_eq!(wrong_doc_ack.code, ErrorCodeV1::InvalidIdentity);
    assert!(session.is_closed());
}

#[test]
fn witness_2_set_object_name_noop_stale_rejection_and_no_invented_rename_noop() {
    let rows = vec![fact(ID_B, 5, "Beta"), fact(ID_A, 6, "Alpha")];

    // 1. SetObjectName with exact current assigned name produces NoChange and no Plan/history.
    let (mut session, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        rows.clone(),
        vec![op(ID_A, 6)],
        false,
    ))
    .expect("begin SetObjectName");
    let step2 = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("Alpha".to_string()),
        ))
        .expect("supplying identical name");
    let req_id = match step2.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step3 = session
        .feed(service_reply_event(
            SESSION_S,
            3,
            req_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: vec![ID_A],
                current_names: vec!["Alpha".to_string()],
            },
        ))
        .expect("exact current name produces NoChange");
    assert_eq!(
        step3.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NamesUnchanged
        }
    );
    assert_eq!(
        FamilyNoChangeV1::NamesUnchanged.message(),
        "SetObjectName: names are unchanged"
    );
    assert!(session.is_closed());

    // 2. A name change between snapshot and service resolution rejects the stale patch.
    let (mut stale_res_session, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        rows.clone(),
        vec![op(ID_A, 6)],
        false,
    ))
    .expect("begin stale resolution session");
    let req_step = stale_res_session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("Gamma".to_string()),
        ))
        .expect("supply Gamma");
    let req_id = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let stale_step = stale_res_session
        .feed(service_reply_event(
            SESSION_S,
            3,
            req_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: vec![ID_A],
                current_names: vec!["MutatedExternally".to_string()],
            },
        ))
        .expect("changed name during service resolution produces terminal Refused");
    match stale_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::StaleRevision);
        }
        other => panic!("expected StaleRevision Refused, got {other:?}"),
    }
    assert!(stale_res_session.is_closed());

    // 3. A name change (or revision bump) between planning and acknowledgement rejects the stale patch.
    let (mut ack_session, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        rows.clone(),
        vec![op(ID_A, 6)],
        false,
    ))
    .expect("begin ack session");
    let req_step = ack_session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("Gamma".to_string()),
        ))
        .expect("supply Gamma");
    let req_id = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let ready_step = ack_session
        .feed(service_reply_event(
            SESSION_S,
            3,
            req_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: vec![ID_A],
                current_names: vec!["Alpha".to_string()],
            },
        ))
        .expect("ready plan");
    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    let changed_name_rows = vec![fact(ID_B, 5, "Beta"), fact(ID_A, 6, "AlphaChanged")];
    let stale_ack = plan
        .verify_preconditions(DOC_D, REV_7, &changed_name_rows)
        .expect_err("name change between planning and ack must fail");
    assert_eq!(stale_ack.code, ErrorCodeV1::StaleRevision);

    let bumped_rev_err = plan
        .verify_preconditions(DOC_D, REV_7 + 1, &rows)
        .expect_err("revision change between planning and ack must fail");
    assert_eq!(bumped_rev_err.code, ErrorCodeV1::StaleRevision);

    // 4. Do not invent a new Rename same-name NoChange behavior:
    // Rename A ("Alpha") to "Alpha" still emits the Ready plan with {id:A, old:Alpha, new:Alpha}.
    let (mut rename_same, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::Rename,
        rows,
        vec![op(ID_A, 6)],
        false,
    ))
    .expect("begin Rename same-name");
    let req_step = rename_same
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("Alpha".to_string()),
        ))
        .expect("supply Alpha");
    let req_id = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let rename_ready = rename_same
        .feed(service_reply_event(
            SESSION_S,
            3,
            req_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: vec![ID_A],
                current_names: vec!["Alpha".to_string()],
            },
        ))
        .expect("Rename same-name follows RenameCmd execute path");
    match rename_ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::ObjectNames {
                    operation: ObjectNameOperationV1::Rename,
                    patches: vec![NamePatchV1 {
                        id: ID_A,
                        expected_old_name: "Alpha".to_string(),
                        new_name: "Alpha".to_string(),
                    }],
                    append_counter: false,
                }
            );
        }
        other => panic!("expected Ready plan for Rename same-name, got {other:?}"),
    }
}

#[test]
fn witness_3_set_object_name_append_counter_duplicates_and_two_quote_clear_marker() {
    let rows = vec![fact(ID_A, 1, "ObjA"), fact(ID_B, 2, "ObjB")];

    // 1. AppendCounter=Yes yields ["Part 1", "Part 2"].
    let (mut s_yes, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        rows.clone(),
        Vec::new(),
        false,
    ))
    .expect("begin interactive SetObjectName");
    let step2 = s_yes
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::ObjectSelection(ObjectSelectionV1::Ids(vec![ID_A, ID_B])),
        ))
        .expect("stage IDs [A, B]");
    assert!(matches!(
        step2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                stage: ObjectNamePromptStageV1::SelectObjects,
                ..
            },
            diagnostic: None,
            ..
        }
    ));
    let step3 = s_yes
        .feed(parsed_event(SESSION_S, 3, ParsedInputV1::ConfirmSelection))
        .expect("confirm selection");
    assert!(matches!(
        step3.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                stage: ObjectNamePromptStageV1::EnterName,
                ..
            },
            ..
        }
    ));
    let step4 = s_yes
        .feed(parsed_event(
            SESSION_S,
            4,
            ParsedInputV1::AppendCounter(true),
        ))
        .expect("toggle AppendCounter=true at EnterName");
    assert!(matches!(
        step4.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                stage: ObjectNamePromptStageV1::EnterName,
                append_counter: true,
                ..
            },
            ..
        }
    ));
    let step5 = s_yes
        .feed(parsed_event(
            SESSION_S,
            5,
            ParsedInputV1::SuppliedName("Part".to_string()),
        ))
        .expect("supply Part");
    let req_id = match step5.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step6 = s_yes
        .feed(service_reply_event(
            SESSION_S,
            6,
            req_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: vec![ID_A, ID_B],
                current_names: vec!["ObjA".to_string(), "ObjB".to_string()],
            },
        ))
        .expect("emit AppendCounter=Yes plan");
    match step6.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::ObjectNames {
                    operation: ObjectNameOperationV1::SetObjectName,
                    patches: vec![
                        NamePatchV1 {
                            id: ID_A,
                            expected_old_name: "ObjA".to_string(),
                            new_name: "Part 1".to_string(),
                        },
                        NamePatchV1 {
                            id: ID_B,
                            expected_old_name: "ObjB".to_string(),
                            new_name: "Part 2".to_string(),
                        },
                    ],
                    append_counter: true,
                }
            );
            assert!(plan.validate().is_ok());
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }

    // 2. AppendCounter=No allows ["Part", "Part"].
    let (mut s_no, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        rows.clone(),
        vec![op(ID_A, 1), op(ID_B, 2)],
        false,
    ))
    .expect("begin SetObjectName AppendCounter=No");
    let step2 = s_no
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("Part".to_string()),
        ))
        .expect("supply Part");
    let req_id = match step2.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step3 = s_no
        .feed(service_reply_event(
            SESSION_S,
            3,
            req_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: vec![ID_A, ID_B],
                current_names: vec!["ObjA".to_string(), "ObjB".to_string()],
            },
        ))
        .expect("emit AppendCounter=No plan");
    match step3.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::ObjectNames {
                    operation: ObjectNameOperationV1::SetObjectName,
                    patches: vec![
                        NamePatchV1 {
                            id: ID_A,
                            expected_old_name: "ObjA".to_string(),
                            new_name: "Part".to_string(),
                        },
                        NamePatchV1 {
                            id: ID_B,
                            expected_old_name: "ObjB".to_string(),
                            new_name: "Part".to_string(),
                        },
                    ],
                    append_counter: false,
                }
            );
            assert!(plan.validate().is_ok());
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }

    // 3. Two-quote marker `""` yields ["", ""] without suffixes even when AppendCounter=Yes.
    let (mut s_clear, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        rows,
        vec![op(ID_A, 1), op(ID_B, 2)],
        true,
    ))
    .expect("begin SetObjectName clear marker");
    let step2 = s_clear
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("\"\"".to_string()),
        ))
        .expect("supply two-quote clear marker");
    let req_id = match step2.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step3 = s_clear
        .feed(service_reply_event(
            SESSION_S,
            3,
            req_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: vec![ID_A, ID_B],
                current_names: vec!["ObjA".to_string(), "ObjB".to_string()],
            },
        ))
        .expect("emit clear-name plan");
    match step3.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::ObjectNames {
                    operation: ObjectNameOperationV1::SetObjectName,
                    patches: vec![
                        NamePatchV1 {
                            id: ID_A,
                            expected_old_name: "ObjA".to_string(),
                            new_name: String::new(),
                        },
                        NamePatchV1 {
                            id: ID_B,
                            expected_old_name: "ObjB".to_string(),
                            new_name: String::new(),
                        },
                    ],
                    append_counter: true,
                }
            );
            assert!(plan.validate().is_ok());
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }
}

#[test]
fn witness_4_concurrent_sessions_cancellation_invalid_input_retry_and_unsupported_option() {
    let rows = vec![
        fact(ID_B, 1, "Beta"),
        fact(ID_A, 2, "Alpha"),
        fact(ID_C, 3, "Part"),
    ];

    // Concurrent Session 1 (SetObjectName) and Session 2 (Rename).
    let (mut s1, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        rows.clone(),
        Vec::new(),
        false,
    ))
    .expect("begin s1");
    let (mut s2, _) = Session::begin(make_input(
        SESSION_S2,
        ObjectNameOperationV1::Rename,
        rows.clone(),
        Vec::new(),
        false,
    ))
    .expect("begin s2");

    // Rename rejects AppendCounter option at begin and non-terminally during feed.
    let bad_rename_begin = Session::begin(make_input(
        99,
        ObjectNameOperationV1::Rename,
        rows.clone(),
        Vec::new(),
        true,
    ))
    .expect_err("Rename cannot begin with AppendCounter=true");
    assert_eq!(bad_rename_begin.code, ErrorCodeV1::UnsupportedRoute);
    assert!(bad_rename_begin.diagnostic.contains("AppendCounter"));

    let s2_opt_refusal = s2
        .feed(parsed_event(
            SESSION_S2,
            2,
            ParsedInputV1::AppendCounter(true),
        ))
        .expect("non-terminal refusal keeps Rename alive");
    match s2_opt_refusal.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(!terminal);
            assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
            assert!(error.diagnostic.contains("AppendCounter"));
        }
        other => panic!("expected non-terminal Refused, got {other:?}"),
    }
    assert!(!s2.is_closed());
    assert!(!s2.append_counter());

    // Invalid-input retry on s2: empty Enter at Rename selection stays at prompt,
    // unknown name stays with MissingObject, then valid name advances.
    let s2_empty_enter = s2
        .feed(parsed_event(SESSION_S2, 3, ParsedInputV1::Enter))
        .expect("empty Enter on Rename stays at selection");
    match s2_empty_enter.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::MissingObject);
            assert!(err.retryable);
        }
        other => panic!("expected retryable Nothing selected diagnostic, got {other:?}"),
    }

    let s2_missing_name = s2
        .feed(parsed_event(
            SESSION_S2,
            4,
            ParsedInputV1::ObjectSelection(ObjectSelectionV1::Names(vec!["Ghost".to_string()])),
        ))
        .expect("unknown object name stays at selection");
    match s2_missing_name.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::MissingObject);
            assert!(err.retryable);
        }
        other => panic!("expected retryable MissingObject diagnostic, got {other:?}"),
    }

    // s1 meanwhile selects by typed name "Alpha" and toggles AppendCounter=true; s2 stays unaffected.
    let s1_step2 = s1
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::AppendCounter(true),
        ))
        .expect("s1 toggle AppendCounter");
    assert!(matches!(s1_step2.outcome, StepOutcomeV1::AwaitInput { .. }));
    assert!(s1.append_counter());
    assert!(!s2.append_counter());
    assert_eq!(s1.last_accepted_request_id(), 2);
    assert_eq!(s2.last_accepted_request_id(), 4);

    // s2 selects "Alpha" -> advances to EnterName; empty SuppliedName("") -> retryable EmptyRename;
    // then valid "Delta" -> AwaitService -> Ready.
    let s2_sel = s2
        .feed(parsed_event(
            SESSION_S2,
            5,
            ParsedInputV1::Text("Alpha".to_string()),
        ))
        .expect("s2 select Alpha by name");
    assert!(matches!(
        s2_sel.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                stage: ObjectNamePromptStageV1::EnterName,
                ..
            },
            ..
        }
    ));

    let s2_empty_rename = s2
        .feed(parsed_event(
            SESSION_S2,
            6,
            ParsedInputV1::SuppliedName("   ".to_string()),
        ))
        .expect("s2 empty rename retries");
    match s2_empty_rename.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::EmptyRename);
            assert!(err.retryable);
        }
        other => panic!("expected retryable EmptyRename diagnostic, got {other:?}"),
    }

    let s2_req = s2
        .feed(parsed_event(
            SESSION_S2,
            7,
            ParsedInputV1::SuppliedName("Delta".to_string()),
        ))
        .expect("s2 supply Delta");
    let req2_id = match s2_req.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(
                request.request,
                FamilyServiceRequestV1::ResolveNameTargets {
                    selected_ids: vec![ID_A],
                    names: vec!["Alpha".to_string()],
                }
            );
            request.correlation.service_request_id
        }
        other => panic!("expected AwaitService on s2, got {other:?}"),
    };

    let s2_ready = s2
        .feed(service_reply_event(
            SESSION_S2,
            8,
            req2_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: vec![ID_A],
                current_names: vec!["Alpha".to_string()],
            },
        ))
        .expect("s2 completes");
    assert!(matches!(s2_ready.outcome, StepOutcomeV1::Ready { .. }));
    assert!(s2.is_closed());
    assert!(!s1.is_closed());

    // s1 cancels cleanly after staging.
    let s1_sel = s1
        .feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::ObjectSelection(ObjectSelectionV1::Ids(vec![ID_B])),
        ))
        .expect("s1 select B");
    assert!(matches!(s1_sel.outcome, StepOutcomeV1::AwaitInput { .. }));
    let s1_confirm = s1
        .feed(parsed_event(SESSION_S, 4, ParsedInputV1::ConfirmSelection))
        .expect("s1 confirm");
    assert!(matches!(
        s1_confirm.outcome,
        StepOutcomeV1::AwaitInput { .. }
    ));
    let s1_cancel = s1
        .feed(parsed_event(SESSION_S, 5, ParsedInputV1::Enter))
        .expect("empty Enter at EnterName cancels");
    assert_eq!(s1_cancel.outcome, StepOutcomeV1::Cancelled);
    assert!(s1.is_closed());

    // Also verify SetObjectName empty Enter at selection cancels, and Cancel during AwaitService cancels.
    let (mut s3, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        rows.clone(),
        Vec::new(),
        false,
    ))
    .expect("begin s3");
    let s3_cancel = s3
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Enter))
        .expect("empty Enter at SetObjectName selection cancels");
    assert_eq!(s3_cancel.outcome, StepOutcomeV1::Cancelled);
    assert!(s3.is_closed());

    let (mut s4, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        rows,
        vec![op(ID_A, 2)],
        false,
    ))
    .expect("begin s4");
    let s4_req = s4
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("Zeta".to_string()),
        ))
        .expect("s4 await service");
    assert!(matches!(s4_req.outcome, StepOutcomeV1::AwaitService { .. }));
    let s4_cancel = s4
        .feed(parsed_event(SESSION_S, 3, ParsedInputV1::Cancel))
        .expect("Cancel while AwaitService cancels");
    assert_eq!(s4_cancel.outcome, StepOutcomeV1::Cancelled);
    assert!(s4.is_closed());
}

#[test]
fn v1_contract_controls_versions_correlation_unsolicited_and_pending_service_replies() {
    let rows = vec![fact(ID_B, 1, "Beta"), fact(ID_A, 2, "Alpha")];

    // 1. begin with schema_version = 2 returns UnsupportedVersion and no Session.
    let mut bad_begin = make_input(
        SESSION_S,
        ObjectNameOperationV1::Rename,
        rows.clone(),
        vec![op(ID_A, 2)],
        false,
    );
    bad_begin.schema_version = 2;
    let err = Session::begin(bad_begin).expect_err("schema_version 2 must fail");
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);

    // Also reject request_id != 1, zero session_id, nil document_id.
    let mut req0 = make_input(
        SESSION_S,
        ObjectNameOperationV1::Rename,
        rows.clone(),
        Vec::new(),
        false,
    );
    req0.correlation.request_id = 0;
    assert_eq!(
        Session::begin(req0).expect_err("request_id 0").code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut req2 = make_input(
        SESSION_S,
        ObjectNameOperationV1::Rename,
        rows.clone(),
        Vec::new(),
        false,
    );
    req2.correlation.request_id = 2;
    assert_eq!(
        Session::begin(req2).expect_err("request_id 2").code,
        ErrorCodeV1::OutOfOrderRequest
    );
    let mut zero_sess = make_input(
        0,
        ObjectNameOperationV1::Rename,
        rows.clone(),
        Vec::new(),
        false,
    );
    assert_eq!(
        Session::begin(zero_sess.clone())
            .expect_err("zero session_id")
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    zero_sess.correlation.session_id = SESSION_S;
    zero_sess.correlation.document_id = [0u8; 16];
    assert_eq!(
        Session::begin(zero_sess).expect_err("nil document_id").code,
        ErrorCodeV1::InvalidIdentity
    );

    // 2. Admitted session S=41, D=[17;16], rev=7, begin req=1.
    let (mut session, begin_step) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::Rename,
        rows,
        vec![op(ID_A, 2)],
        false,
    ))
    .expect("valid begin");
    assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(begin_step.correlation, corr(SESSION_S, 1, DOC_D, REV_7));
    assert_eq!(session.last_accepted_request_id(), 1);
    let snapshot_before = session.clone();

    // While in live no-service phase, structurally valid bad events leave prior state & watermark untouched:
    // - version 2 event
    let mut ev_v2 = parsed_event(SESSION_S, 2, ParsedInputV1::SuppliedName("Gamma".into()));
    ev_v2.schema_version = 2;
    assert_eq!(
        session.feed(ev_v2).expect_err("event v2").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_before);

    // - wrong session_id
    let ev_bad_sess = parsed_event(
        SESSION_S + 1,
        2,
        ParsedInputV1::SuppliedName("Gamma".into()),
    );
    assert_eq!(
        session.feed(ev_bad_sess).expect_err("wrong session").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before);

    // - wrong document_id
    let mut ev_bad_doc = parsed_event(SESSION_S, 2, ParsedInputV1::SuppliedName("Gamma".into()));
    ev_bad_doc.correlation.document_id = DOC_OTHER;
    assert_eq!(
        session.feed(ev_bad_doc).expect_err("wrong doc").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before);

    // - wrong revision
    let mut ev_bad_rev = parsed_event(SESSION_S, 2, ParsedInputV1::SuppliedName("Gamma".into()));
    ev_bad_rev.correlation.document_revision = REV_7 + 1;
    assert_eq!(
        session.feed(ev_bad_rev).expect_err("wrong rev").code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_before);

    // - duplicate request_id (1) and out-of-order request_id (3)
    assert_eq!(
        session
            .feed(parsed_event(
                SESSION_S,
                1,
                ParsedInputV1::SuppliedName("Gamma".into()),
            ))
            .expect_err("duplicate req")
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        session
            .feed(parsed_event(
                SESSION_S,
                3,
                ParsedInputV1::SuppliedName("Gamma".into()),
            ))
            .expect_err("out-of-order req")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, snapshot_before);

    // - oversized field
    assert_eq!(
        session
            .feed(parsed_event(
                SESSION_S,
                2,
                ParsedInputV1::SuppliedName("x".repeat(MAX_TEXT_FIELD_BYTES + 1)),
            ))
            .expect_err("oversized text")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session, snapshot_before);

    // - unsolicited service reply during live no-service phase -> UnexpectedService
    let unsolicited = service_reply_event(
        SESSION_S,
        2,
        1,
        FamilyServiceResultV1::NameTargetsResolved {
            ordered_ids: vec![ID_A],
            current_names: vec!["Alpha".into()],
        },
    );
    assert_eq!(
        session.feed(unsolicited).expect_err("unsolicited").code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session, snapshot_before);

    // Corrected version-1 event at the SAME next request_id=2 succeeds!
    let step2 = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("Gamma".into()),
        ))
        .expect("corrected v1 event at req 2 succeeds");
    assert_eq!(step2.schema_version, SCHEMA_VERSION_V1);
    let pending_req_id = match step2.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let pending_snapshot = session.clone();

    // 3. Pending service request Q: reject bad replies before use without advancing state.
    // - reply schema_version = 2
    let mut rep_v2 = service_reply_event(
        SESSION_S,
        3,
        pending_req_id,
        FamilyServiceResultV1::NameTargetsResolved {
            ordered_ids: vec![ID_A],
            current_names: vec!["Alpha".into()],
        },
    );
    if let EventValueV1::ServiceReply(ref mut r) = rep_v2.value {
        r.schema_version = 2;
    }
    assert_eq!(
        session.feed(rep_v2).expect_err("reply v2").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, pending_snapshot);

    // - wrong service_request_id
    let rep_wrong_q = service_reply_event(
        SESSION_S,
        3,
        pending_req_id + 1,
        FamilyServiceResultV1::NameTargetsResolved {
            ordered_ids: vec![ID_A],
            current_names: vec!["Alpha".into()],
        },
    );
    assert_eq!(
        session.feed(rep_wrong_q).expect_err("wrong Q").code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, pending_snapshot);

    // - wrong service session_id
    let mut rep_wrong_sess = service_reply_event(
        SESSION_S,
        3,
        pending_req_id,
        FamilyServiceResultV1::NameTargetsResolved {
            ordered_ids: vec![ID_A],
            current_names: vec!["Alpha".into()],
        },
    );
    if let EventValueV1::ServiceReply(ref mut r) = rep_wrong_sess.value {
        r.correlation.session_id = SESSION_S + 1;
    }
    assert_eq!(
        session
            .feed(rep_wrong_sess)
            .expect_err("wrong reply session")
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, pending_snapshot);

    // - wrong base_revision
    let mut rep_wrong_rev = service_reply_event(
        SESSION_S,
        3,
        pending_req_id,
        FamilyServiceResultV1::NameTargetsResolved {
            ordered_ids: vec![ID_A],
            current_names: vec!["Alpha".into()],
        },
    );
    if let EventValueV1::ServiceReply(ref mut r) = rep_wrong_rev.value {
        r.correlation.base_revision = REV_7 + 1;
    }
    assert_eq!(
        session
            .feed(rep_wrong_rev)
            .expect_err("wrong reply base_revision")
            .code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, pending_snapshot);

    // - wrong kind (UnexpectedKindControl)
    let mut rep_wrong_kind = service_reply_event(
        SESSION_S,
        3,
        pending_req_id,
        FamilyServiceResultV1::NameTargetsResolved {
            ordered_ids: vec![ID_A],
            current_names: vec!["Alpha".into()],
        },
    );
    if let EventValueV1::ServiceReply(ref mut r) = rep_wrong_kind.value {
        r.correlation.kind = FamilyServiceKindV1::UnexpectedKindControl;
    }
    assert_eq!(
        session
            .feed(rep_wrong_kind)
            .expect_err("wrong reply kind")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, pending_snapshot);

    // - non-Cancel parsed input while AwaitService pending
    assert_eq!(
        session
            .feed(parsed_event(SESSION_S, 3, ParsedInputV1::Enter))
            .expect_err("parsed input while AwaitService")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, pending_snapshot);

    // - NamedRefusal with nested error.schema_version = 2
    let bad_refusal = service_reply_event(
        SESSION_S,
        3,
        pending_req_id,
        FamilyServiceResultV1::NamedRefusal {
            error: ErrorV1 {
                schema_version: 2,
                code: ErrorCodeV1::MissingObject,
                correlation: None,
                field: FamilyFieldV1::ServiceReply,
                diagnostic: "bad".into(),
                retryable: false,
            },
        },
    );
    assert_eq!(
        session.feed(bad_refusal).expect_err("nested error v2").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, pending_snapshot);

    // Corrected version-1 reply at request_id=3 succeeds ONCE.
    let valid_reply = service_reply_event(
        SESSION_S,
        3,
        pending_req_id,
        FamilyServiceResultV1::NameTargetsResolved {
            ordered_ids: vec![ID_A],
            current_names: vec!["Alpha".into()],
        },
    );
    let step3 = session
        .feed(valid_reply.clone())
        .expect("corrected v1 reply succeeds");
    assert_eq!(step3.schema_version, SCHEMA_VERSION_V1);
    let plan = match step3.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert!(plan.validate().is_ok());

    // Mutating cloned plan schema_version to 2 makes PlanV1::validate return UnsupportedVersion.
    let mut bad_plan = plan.clone();
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().expect_err("plan v2").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Duplicate reply (even at request_id=4) cannot emit a second plan; closed session returns AlreadyComplete.
    let mut dup_reply = valid_reply;
    dup_reply.correlation.request_id = 4;
    assert_eq!(
        session.feed(dup_reply).expect_err("closed session").code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn plan_validate_enforces_structural_invariants_and_non_deletion() {
    let valid_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_7),
        expected_operands: vec![op(ID_A, 1)],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::ObjectNames {
            operation: ObjectNameOperationV1::Rename,
            patches: vec![NamePatchV1 {
                id: ID_A,
                expected_old_name: "Alpha".to_string(),
                new_name: "Gamma".to_string(),
            }],
            append_counter: false,
        },
    };
    assert!(valid_plan.validate().is_ok());

    let mut with_consume = valid_plan.clone();
    with_consume.consume_ids.push(ID_A);
    assert_eq!(
        with_consume.validate().expect_err("consume_ids").code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut wrong_history = valid_plan.clone();
    wrong_history.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        wrong_history.validate().expect_err("history_intent").code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut mismatch_op = valid_plan.clone();
    mismatch_op.expected_operands = vec![op(ID_B, 1)];
    assert_eq!(
        mismatch_op.validate().expect_err("mismatched operand").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut rename_counter = valid_plan.clone();
    let FamilyPlanV1::ObjectNames {
        ref mut append_counter,
        ..
    } = rename_counter.family;
    *append_counter = true;
    assert_eq!(
        rename_counter
            .validate()
            .expect_err("Rename append_counter")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut rename_empty = valid_plan;
    let FamilyPlanV1::ObjectNames {
        ref mut patches, ..
    } = rename_empty.family;
    patches[0].new_name = "   ".to_string();
    assert_eq!(
        rename_empty.validate().expect_err("empty Rename").code,
        ErrorCodeV1::EmptyRename
    );
}

#[test]
fn reachable_resource_limits_and_non_finite_rejections() {
    // 1. Non-finite CPlaneFrameV1 at begin -> NonFinite.
    let mut nonfinite_input = make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        vec![fact(ID_A, 1, "A")],
        Vec::new(),
        false,
    );
    nonfinite_input.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(nonfinite_input).expect_err("NaN frame").code,
        ErrorCodeV1::NonFinite
    );

    // 2. Non-finite Point / Scalar events leave prior state intact.
    let (mut s, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        vec![fact(ID_A, 1, "A")],
        Vec::new(),
        false,
    ))
    .expect("begin");
    let s_snapshot = s.clone();
    assert_eq!(
        s.feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Point([0.0, f64::INFINITY, 0.0]),
        ))
        .expect_err("Inf point")
        .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(s, s_snapshot);
    assert_eq!(
        s.feed(parsed_event(SESSION_S, 2, ParsedInputV1::Scalar(f64::NAN),))
            .expect_err("NaN scalar")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(s, s_snapshot);
    assert_eq!(s.last_accepted_request_id(), 1);

    // 3. Exact MAX_TOTAL_RECORDS (65,536) admitted at begin; 65,537 rejected with LimitExceeded.
    let max_facts: Vec<ObjectNameFactV1> = (1..=MAX_TOTAL_RECORDS as u32)
        .map(|i| fact(id_from_u32(i), 1, ""))
        .collect();
    let (s_max, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        max_facts.clone(),
        Vec::new(),
        false,
    ))
    .expect("exact MAX_TOTAL_RECORDS must be admitted");
    assert!(!s_max.is_closed());

    let mut over_facts = max_facts;
    over_facts.push(fact(id_from_u32((MAX_TOTAL_RECORDS + 1) as u32), 1, ""));
    assert_eq!(
        Session::begin(make_input(
            SESSION_S,
            ObjectNameOperationV1::SetObjectName,
            over_facts,
            Vec::new(),
            false,
        ))
        .expect_err("MAX_TOTAL_RECORDS + 1 must fail")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // 4. Exact MAX_SELECTED_TARGETS (32,768) admitted through NameTargetsResolved and PlanV1;
    //    32,769 rejected with LimitExceeded.
    let exact_targets: Vec<ObjectNameFactV1> = (1..=MAX_SELECTED_TARGETS as u32)
        .map(|i| fact(id_from_u32(i), 1, "Old"))
        .collect();
    let exact_ops: Vec<OperandRefV1> = exact_targets.iter().map(|f| f.operand).collect();
    let exact_ids: Vec<ObjectIdV1> = exact_targets.iter().map(|f| f.operand.object_id).collect();
    let (mut s_targets, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        exact_targets,
        exact_ops,
        false,
    ))
    .expect("begin with MAX_SELECTED_TARGETS");
    let step_req = s_targets
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("New".to_string()),
        ))
        .expect("supply name for MAX_SELECTED_TARGETS");
    let req_id = match step_req.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step_ready = s_targets
        .feed(service_reply_event(
            SESSION_S,
            3,
            req_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: exact_ids.clone(),
                current_names: vec!["Old".to_string(); MAX_SELECTED_TARGETS],
            },
        ))
        .expect("MAX_SELECTED_TARGETS reply succeeds");
    assert!(matches!(step_ready.outcome, StepOutcomeV1::Ready { .. }));

    // 32,769 preselected targets rejected at begin (combined limit).
    let over_target_facts: Vec<ObjectNameFactV1> = (1..=(MAX_SELECTED_TARGETS + 1) as u32)
        .map(|i| fact(id_from_u32(i), 1, "Old"))
        .collect();
    let over_ops: Vec<OperandRefV1> = over_target_facts.iter().map(|f| f.operand).collect();
    assert_eq!(
        Session::begin(make_input(
            SESSION_S,
            ObjectNameOperationV1::SetObjectName,
            over_target_facts.clone(),
            over_ops,
            false,
        ))
        .expect_err("MAX_SELECTED_TARGETS + 1 must fail")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // Isolated selected-target cap check via selection event (32,768 accepted vs 32,769 rejected).
    let (mut s_sel_ok, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        over_target_facts.clone(),
        Vec::new(),
        false,
    ))
    .expect("begin isolated target cap ok");
    assert!(s_sel_ok
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::ObjectSelection(ObjectSelectionV1::Ids(exact_ids)),
        ))
        .is_ok());

    let over_ids: Vec<ObjectIdV1> = over_target_facts
        .iter()
        .map(|f| f.operand.object_id)
        .collect();
    let (mut s_sel_over, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        over_target_facts,
        Vec::new(),
        false,
    ))
    .expect("begin isolated target cap over");
    assert_eq!(
        s_sel_over
            .feed(parsed_event(
                SESSION_S,
                2,
                ParsedInputV1::ObjectSelection(ObjectSelectionV1::Ids(over_ids)),
            ))
            .expect_err("32,769 selected IDs must fail MAX_SELECTED_TARGETS")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 5. Text field bound: 16,384 bytes admitted; 16,385 bytes rejected.
    let exact_text = "a".repeat(MAX_TEXT_FIELD_BYTES);
    let over_text = "a".repeat(MAX_TEXT_FIELD_BYTES + 1);
    assert!(Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        vec![fact(ID_A, 1, &exact_text)],
        Vec::new(),
        false,
    ))
    .is_ok());
    assert_eq!(
        Session::begin(make_input(
            SESSION_S,
            ObjectNameOperationV1::SetObjectName,
            vec![fact(ID_A, 1, &over_text)],
            Vec::new(),
            false,
        ))
        .expect_err("text field limit + 1")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // AppendCounter pushing a 16,383-byte name over 16,384 bytes (" 1" = +2 bytes) is rejected;
    // 16,382-byte base name (" 1" = 16,384 bytes) fits.
    let (mut s_suffix, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        vec![fact(ID_A, 1, "Old")],
        vec![op(ID_A, 1)],
        true,
    ))
    .expect("begin suffix bound");
    assert_eq!(
        s_suffix
            .feed(parsed_event(
                SESSION_S,
                2,
                ParsedInputV1::SuppliedName("b".repeat(MAX_TEXT_FIELD_BYTES - 1)),
            ))
            .expect_err("AppendCounter suffix exceeding MAX_TEXT_FIELD_BYTES must fail")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    let step_fit = s_suffix
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("b".repeat(MAX_TEXT_FIELD_BYTES - 2)),
        ))
        .expect("16,382 + ' 1' = 16,384 fits");
    assert!(matches!(
        step_fit.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));

    // 6. Aggregate payload bound: 2048 * 16384 = 33,554,432 bytes admitted; +1 byte rejected.
    let chunk_count = MAX_AGGREGATE_PAYLOAD_BYTES / MAX_TEXT_FIELD_BYTES;
    let mut payload_facts: Vec<ObjectNameFactV1> = (1..=chunk_count as u32)
        .map(|i| fact(id_from_u32(i), 1, &exact_text))
        .collect();
    assert!(Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        payload_facts.clone(),
        Vec::new(),
        false,
    ))
    .is_ok());
    payload_facts.push(fact(id_from_u32((chunk_count + 1) as u32), 1, "z"));
    assert_eq!(
        Session::begin(make_input(
            SESSION_S,
            ObjectNameOperationV1::SetObjectName,
            payload_facts,
            Vec::new(),
            false,
        ))
        .expect_err("aggregate payload + 1 byte must fail")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // 7. Sub-object components and unknown/missing preselection checks.
    let mut sub_obj_input = make_input(
        SESSION_S,
        ObjectNameOperationV1::Rename,
        vec![fact(ID_A, 1, "Alpha")],
        vec![OperandRefV1 {
            object_id: ID_A,
            revision: 1,
            component: Some(ComponentRefV1 {
                owner_id: ID_A,
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: 1,
            }),
        }],
        false,
    );
    assert_eq!(
        Session::begin(sub_obj_input.clone())
            .expect_err("sub-object component")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );
    sub_obj_input.operands = vec![op(ID_UNKNOWN, 1)];
    let (_, missing_step) = Session::begin(sub_obj_input).expect("unknown preselected ID");
    assert!(matches!(
        missing_step.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::MissingObject,
                ..
            },
            terminal: true,
        }
    ));

    // ExactRefV1 validation sanity.
    let exact = ExactRefV1 {
        token: vec![1, 2, 3],
        geometry_kind: GeometryKindV1::Solid,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    };
    assert!(exact.validate().is_ok());
}

#[test]
fn typed_set_object_name_unknown_entry_clears_pending_and_diagnostics_stay_bounded() {
    let long_name = "x".repeat(MAX_TEXT_FIELD_BYTES);
    let rows = vec![fact(ID_A, 1, "Alpha"), fact(ID_B, 2, &long_name)];

    // 1. Typing Alpha then Ghost clears pending typed selection so ConfirmSelection cancels
    //    instead of silently proceeding with Alpha alone.
    let (mut s, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        rows.clone(),
        Vec::new(),
        false,
    ))
    .expect("begin");
    let step2 = s
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("Alpha".to_string()),
        ))
        .expect("stage Alpha");
    match step2.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.staged_ids, vec![ID_A]);
            assert_eq!(prompt.staged_names, vec!["Alpha".to_string()]);
        }
        other => panic!("expected AwaitInput staging Alpha, got {other:?}"),
    }

    let step3 = s
        .feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::Text("Ghost".to_string()),
        ))
        .expect("unknown Ghost clears staged set");
    match step3.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::MissingObject);
            assert!(prompt.staged_ids.is_empty());
            assert!(prompt.staged_names.is_empty());
        }
        other => panic!("expected cleared AwaitInput diagnostic, got {other:?}"),
    }

    let step4 = s
        .feed(parsed_event(SESSION_S, 4, ParsedInputV1::ConfirmSelection))
        .expect("confirm after cleared set cancels");
    assert_eq!(step4.outcome, StepOutcomeV1::Cancelled);
    assert!(s.is_closed());

    // 2. Bounded diagnostic length when a 16,384-byte name triggers MissingObject or Rename collision.
    let (mut s_diag, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::Rename,
        rows,
        Vec::new(),
        false,
    ))
    .expect("begin diag");
    let missing_long = s_diag
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text(long_name.clone()),
        ))
        .expect("stage long_name");
    assert!(matches!(
        missing_long.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: None,
            ..
        }
    ));

    // Retry with an unknown 16,384-byte name in a fresh session and check diagnostic length <= MAX_TEXT_FIELD_BYTES.
    let (mut s_unknown_long, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::Rename,
        vec![fact(ID_A, 1, "Alpha")],
        Vec::new(),
        false,
    ))
    .expect("begin unknown long");
    let unknown_long_step = s_unknown_long
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("y".repeat(MAX_TEXT_FIELD_BYTES)),
        ))
        .expect("unknown long name diagnostic");
    match unknown_long_step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::MissingObject);
            assert!(err.diagnostic.len() <= MAX_TEXT_FIELD_BYTES);
        }
        other => panic!("expected bounded diagnostic, got {other:?}"),
    }

    // Rename collision against 16,384-byte name keeps diagnostic <= MAX_TEXT_FIELD_BYTES.
    let (mut s_col, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::Rename,
        vec![fact(ID_B, 2, &long_name), fact(ID_A, 1, "Alpha")],
        vec![op(ID_A, 1)],
        false,
    ))
    .expect("begin collision long");
    let req_step = s_col
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName(long_name),
        ))
        .expect("supply long_name");
    let req_id = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let col_step = s_col
        .feed(service_reply_event(
            SESSION_S,
            3,
            req_id,
            FamilyServiceResultV1::NameTargetsResolved {
                ordered_ids: vec![ID_A],
                current_names: vec!["Alpha".to_string()],
            },
        ))
        .expect("collision refusal");
    match col_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::DuplicateRenameTarget);
            assert!(error.diagnostic.len() <= MAX_TEXT_FIELD_BYTES);
        }
        other => panic!("expected Refused, got {other:?}"),
    }
}

#[test]
fn staged_names_envelope_limits_and_combined_plan_payload_precheck() {
    // 1. Combined plan payload precheck before AwaitService:
    //    2048 selected objects each with 16,383-byte old name = 33,552,384 bytes.
    //    Supplying "YY" (2 * 2048 = 4,096 -> 33,556,480 > 33,554,432) fails with LimitExceeded
    //    at EnterName without entering AwaitService, so retrying with "Y" (2,048 -> 33,554,432) succeeds!
    let chunk_count = MAX_AGGREGATE_PAYLOAD_BYTES / MAX_TEXT_FIELD_BYTES; // 2048
    let old_name = "o".repeat(MAX_TEXT_FIELD_BYTES - 1);
    let facts: Vec<ObjectNameFactV1> = (1..=chunk_count as u32)
        .map(|i| fact(id_from_u32(i), 1, &old_name))
        .collect();
    let ops: Vec<OperandRefV1> = facts.iter().map(|f| f.operand).collect();
    let (mut s_plan, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        facts,
        ops,
        false,
    ))
    .expect("begin combined payload test");

    assert_eq!(
        s_plan
            .feed(parsed_event(
                SESSION_S,
                2,
                ParsedInputV1::SuppliedName("YY".to_string()),
            ))
            .expect_err("combined old+new payload exceeding 32 MiB must fail before AwaitService")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert!(s_plan.pending_service_request().is_none());
    assert_eq!(s_plan.last_accepted_request_id(), 1);

    let ok_step = s_plan
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::SuppliedName("Y".to_string()),
        ))
        .expect("exact 32 MiB combined payload succeeds");
    assert!(matches!(
        ok_step.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));

    // 2. Staged names envelope limit preserves prior staged selection on LimitExceeded.
    let big_name = "n".repeat(MAX_TEXT_FIELD_BYTES);
    let (mut s_stage, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        vec![fact(ID_A, 1, &big_name)],
        Vec::new(),
        false,
    ))
    .expect("begin staged names limit test");
    // Stage 1025 copies in batch 1 (16,793,600 bytes) -> ok.
    let batch1 = vec![big_name.clone(); 1025];
    let step_batch1 = s_stage
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::ObjectSelection(ObjectSelectionV1::Names(batch1.clone())),
        ))
        .expect("batch1 should stage");
    match step_batch1.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.staged_names.len(), batch1.len());
            assert_eq!(prompt.staged_ids, vec![ID_A]);
        }
        other => panic!("expected AwaitInput after batch1, got {other:?}"),
    }
    let stage_snapshot = s_stage.clone();
    // Stage another 1024 copies in batch 2 (total 2049 * 16384 > 32 MiB) -> LimitExceeded, state & watermark preserved!
    let batch2 = vec![big_name; 1024];
    assert_eq!(
        s_stage
            .feed(parsed_event(
                SESSION_S,
                3,
                ParsedInputV1::ObjectSelection(ObjectSelectionV1::Names(batch2)),
            ))
            .expect_err("staged names exceeding 32 MiB must fail")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s_stage, stage_snapshot);
    assert_eq!(s_stage.last_accepted_request_id(), 2);

    // 3. Staging Ids after Names at the 65,536-record envelope boundary returns LimitExceeded
    //    and preserves prior state and request watermark.
    let (mut s_env, _) = Session::begin(make_input(
        SESSION_S,
        ObjectNameOperationV1::SetObjectName,
        vec![fact(ID_A, 1, "Alpha"), fact(ID_B, 2, "Beta")],
        Vec::new(),
        false,
    ))
    .expect("begin envelope boundary test");
    // 1 resolved ID + 65,532 names + 3 actions = 65,536 (exact MAX_TOTAL_RECORDS).
    let names_at_boundary = vec!["Alpha".to_string(); MAX_TOTAL_RECORDS - 4];
    assert!(s_env
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::ObjectSelection(ObjectSelectionV1::Names(names_at_boundary)),
        ))
        .is_ok());
    let snapshot_before_ids = s_env.clone();
    assert_eq!(
        s_env
            .feed(parsed_event(
                SESSION_S,
                3,
                ParsedInputV1::ObjectSelection(ObjectSelectionV1::Ids(vec![ID_B])),
            ))
            .expect_err("staging Ids past 65,536 envelope records must fail")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s_env, snapshot_before_ids);
    assert_eq!(s_env.last_accepted_request_id(), 2);
}
