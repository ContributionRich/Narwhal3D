use narwhal_command_core::other_commands::selected_modes::v1::{
    ActionV1, CPlaneFrameV1, CorrelationV1, DocumentObjectModeFactV1, ErrorCodeV1, ErrorV1,
    EventV1, EventValueV1, FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1, FamilyOptionActionV1,
    FamilyPlanV1, FamilyPromptV1, FamilyServiceKindV1, FamilyServiceRequestV1,
    FamilyServiceResultV1, HistoryIntentV1, InputV1, ModePatchV1, ObjectIdV1, ObjectModeV1,
    OperandRefV1, ParsedInputV1, PlanV1, SelectedModeOperationV1, ServiceCorrelationV1,
    ServiceReplyV1, ServiceRequestV1, Session, StepOutcomeV1, MAX_RECORDS_V1,
    MAX_SELECTED_TARGETS_V1, MAX_TEXT_BYTES_V1, SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [17; 16];
const SESSION_S: u64 = 41;
const REV_7: u64 = 7;

const ID_A: ObjectIdV1 = [0xA1; 16];
const ID_B: ObjectIdV1 = [0xB2; 16];
const ID_C: ObjectIdV1 = [0xC3; 16];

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

fn make_input(
    operation: SelectedModeOperationV1,
    document_objects: Vec<(ObjectIdV1, ObjectModeV1)>,
    preselected_ids: Vec<ObjectIdV1>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation,
            document_objects: document_objects
                .into_iter()
                .map(|(id, mode)| DocumentObjectModeFactV1 { id, mode })
                .collect(),
            preselected_ids,
        },
    }
}

fn parsed_event(request_id: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, request_id, DOC_D, REV_7),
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
        correlation: corr(SESSION_S, request_id, DOC_D, REV_7),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id,
                document_id: DOC_D,
                base_revision: REV_7,
                kind: FamilyServiceKindV1::ResolveStateSelection,
            },
            result,
        }),
    }
}

#[test]
fn visible_preselection_does_not_answer_hidden_prompt_and_answering_b_patches_b_only() {
    // Witness 1: A Normal selected, B Hidden unselected.
    // ShowSelected must remain at the prompt rather than show B (or A) automatically.
    let input = make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_A, ObjectModeV1::Normal), (ID_B, ObjectModeV1::Hidden)],
        vec![ID_A],
    );

    let (mut session, step1) = Session::begin(input).expect("begin should succeed");
    assert_eq!(step1.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(step1.correlation, corr(SESSION_S, 1, DOC_D, REV_7));
    assert_eq!(
        step1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                operation: SelectedModeOperationV1::ShowSelected,
                required_mode: ObjectModeV1::Hidden,
                prompt: "Select objects to show:".to_string(),
                staged_ids: Vec::new(),
            },
            diagnostic: None,
            actions: vec![ActionV1::ConfirmSelection, ActionV1::Cancel],
        }
    );
    assert!(!session.is_closed());

    // Answer B at the prompt.
    let step2 = session
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::TargetSelection(vec![ID_B])),
        ))
        .expect("selecting hidden object B should succeed");
    assert_eq!(step2.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(
        step2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                operation: SelectedModeOperationV1::ShowSelected,
                required_mode: ObjectModeV1::Hidden,
                prompt: "Select objects to show:".to_string(),
                staged_ids: vec![ID_B],
            },
            diagnostic: None,
            actions: vec![ActionV1::ConfirmSelection, ActionV1::Cancel],
        }
    );

    // Confirm selection -> emits ResolveStateSelection service request.
    let step3 = session
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection),
        ))
        .expect("confirming selection should request resolution");
    assert_eq!(step3.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(
        step3.outcome,
        StepOutcomeV1::AwaitService {
            request: ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_S,
                    service_request_id: 1,
                    document_id: DOC_D,
                    base_revision: REV_7,
                    kind: FamilyServiceKindV1::ResolveStateSelection,
                },
                request: FamilyServiceRequestV1::ResolveStateSelection {
                    selected_ids: vec![ID_B],
                    required_mode: ObjectModeV1::Hidden,
                },
            },
        }
    );

    // Service confirms B is Hidden -> Ready plan patching exactly B -> Normal.
    let step4 = session
        .feed(service_reply_event(
            4,
            1,
            FamilyServiceResultV1::StateSelectionResolved {
                ordered_ids: vec![ID_B],
                observed_modes: vec![ObjectModeV1::Hidden],
            },
        ))
        .expect("valid service reply should produce Ready plan");
    assert_eq!(step4.schema_version, SCHEMA_VERSION_V1);
    let expected_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 4, DOC_D, REV_7),
        expected_operands: vec![OperandRefV1 {
            object_id: ID_B,
            revision: REV_7,
            component: None,
        }],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::SelectedModes {
            patches: vec![ModePatchV1 {
                id: ID_B,
                expected_old_mode: ObjectModeV1::Hidden,
                new_mode: ObjectModeV1::Normal,
            }],
        },
    };
    assert_eq!(
        step4.outcome,
        StepOutcomeV1::Ready {
            plan: expected_plan.clone()
        }
    );
    assert!(expected_plan.validate().is_ok());
    assert!(session.is_closed());
}

#[test]
fn ours_hidden_preselection_accommodation_filters_out_non_hidden_ids() {
    // OURS: preselection holding a Hidden object runs immediately via ResolveStateSelection,
    // while filtering out co-selected Normal/Locked IDs.
    let input = make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![
            (ID_A, ObjectModeV1::Normal),
            (ID_B, ObjectModeV1::Hidden),
            (ID_C, ObjectModeV1::Locked),
        ],
        vec![ID_A, ID_B, ID_C, ID_B],
    );
    let (mut session, step1) = Session::begin(input).expect("begin should succeed");
    assert_eq!(
        step1.outcome,
        StepOutcomeV1::AwaitService {
            request: ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_S,
                    service_request_id: 1,
                    document_id: DOC_D,
                    base_revision: REV_7,
                    kind: FamilyServiceKindV1::ResolveStateSelection,
                },
                request: FamilyServiceRequestV1::ResolveStateSelection {
                    selected_ids: vec![ID_B],
                    required_mode: ObjectModeV1::Hidden,
                },
            },
        }
    );

    let step2 = session
        .feed(service_reply_event(
            2,
            1,
            FamilyServiceResultV1::StateSelectionResolved {
                ordered_ids: vec![ID_B],
                observed_modes: vec![ObjectModeV1::Hidden],
            },
        ))
        .expect("service reply should produce Ready");
    match step2.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::SelectedModes {
                    patches: vec![ModePatchV1 {
                        id: ID_B,
                        expected_old_mode: ObjectModeV1::Hidden,
                        new_mode: ObjectModeV1::Normal,
                    }],
                }
            );
            assert!(plan.consume_ids.is_empty());
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn no_hidden_objects_early_exit_and_unlock_selected_does_not_fabricate_message() {
    // Witness 2: ShowSelected with no hidden objects ends with exact message and zero patch.
    let show_input = make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_A, ObjectModeV1::Normal), (ID_B, ObjectModeV1::Locked)],
        Vec::new(),
    );
    let (mut show_session, show_step) = Session::begin(show_input).expect("begin should succeed");
    assert_eq!(show_step.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(
        show_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoHiddenObjects {
                message: "No objects are hidden.".to_string(),
            },
        }
    );
    assert!(show_session.is_closed());
    let after_close = show_session
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect_err("closed session must reject further feed");
    assert_eq!(after_close.code, ErrorCodeV1::AlreadyComplete);

    // UnlockSelected with no locked objects must NOT fabricate a "No objects are hidden/locked." message.
    let unlock_input = make_input(
        SelectedModeOperationV1::UnlockSelected,
        vec![(ID_A, ObjectModeV1::Normal), (ID_B, ObjectModeV1::Hidden)],
        Vec::new(),
    );
    let (mut unlock_session, unlock_step) =
        Session::begin(unlock_input).expect("begin should succeed");
    assert_eq!(
        unlock_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1 {
                operation: SelectedModeOperationV1::UnlockSelected,
                required_mode: ObjectModeV1::Locked,
                prompt: "Select objects to unlock:".to_string(),
                staged_ids: Vec::new(),
            },
            diagnostic: None,
            actions: vec![ActionV1::ConfirmSelection, ActionV1::Cancel],
        }
    );
    assert!(!unlock_session.is_closed());

    // Pressing Enter with nothing eligible ends silently with EmptyEligibleSelection (no patch).
    let enter_step = unlock_session
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("empty Enter should end with NoChange");
    assert_eq!(
        enter_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::EmptyEligibleSelection,
        }
    );
    assert!(unlock_session.is_closed());
}

#[test]
fn hidden_and_locked_scoping_wrong_mode_empty_confirm_and_stale_mode_invalidation() {
    // Witness 3: A Hidden and B Locked.
    // ShowSelected may patch only A; UnlockSelected may patch only B.
    let docs = vec![(ID_A, ObjectModeV1::Hidden), (ID_B, ObjectModeV1::Locked)];

    // ShowSelected selecting [A, B] -> only A is requested and patched.
    let (mut show_s, _) = Session::begin(make_input(
        SelectedModeOperationV1::ShowSelected,
        docs.clone(),
        Vec::new(),
    ))
    .unwrap();
    let stage = show_s
        .feed(parsed_event(
            2,
            ParsedInputV1::Select(vec![
                OperandRefV1 {
                    object_id: ID_A,
                    revision: 5,
                    component: None,
                },
                OperandRefV1 {
                    object_id: ID_B,
                    revision: 6,
                    component: None,
                },
            ]),
        ))
        .unwrap();
    match stage.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert_eq!(prompt.staged_ids, vec![ID_A]);
            assert!(diagnostic.is_none());
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }
    let req = show_s.feed(parsed_event(3, ParsedInputV1::Enter)).unwrap();
    assert!(matches!(
        req.outcome,
        StepOutcomeV1::AwaitService {
            request: ServiceRequestV1 {
                request: FamilyServiceRequestV1::ResolveStateSelection {
                    ref selected_ids,
                    required_mode: ObjectModeV1::Hidden,
                },
                ..
            }
        } if selected_ids == &vec![ID_A]
    ));
    let done = show_s
        .feed(service_reply_event(
            4,
            1,
            FamilyServiceResultV1::StateSelectionResolved {
                ordered_ids: vec![ID_A],
                observed_modes: vec![ObjectModeV1::Hidden],
            },
        ))
        .unwrap();
    match done.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::SelectedModes {
                    patches: vec![ModePatchV1 {
                        id: ID_A,
                        expected_old_mode: ObjectModeV1::Hidden,
                        new_mode: ObjectModeV1::Normal,
                    }],
                }
            );
            assert_eq!(plan.expected_operands[0].revision, 5);
            assert!(plan.consume_ids.is_empty());
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // UnlockSelected selecting [A, B] -> only B is requested and patched.
    let (mut unlock_s, _) = Session::begin(make_input(
        SelectedModeOperationV1::UnlockSelected,
        docs.clone(),
        Vec::new(),
    ))
    .unwrap();
    let _ = unlock_s
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::TargetSelection(vec![ID_A, ID_B])),
        ))
        .unwrap();
    let req = unlock_s
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection),
        ))
        .unwrap();
    assert!(matches!(
        req.outcome,
        StepOutcomeV1::AwaitService {
            request: ServiceRequestV1 {
                request: FamilyServiceRequestV1::ResolveStateSelection {
                    ref selected_ids,
                    required_mode: ObjectModeV1::Locked,
                },
                ..
            }
        } if selected_ids == &vec![ID_B]
    ));
    let done = unlock_s
        .feed(service_reply_event(
            4,
            1,
            FamilyServiceResultV1::StateSelectionResolved {
                ordered_ids: vec![ID_B],
                observed_modes: vec![ObjectModeV1::Locked],
            },
        ))
        .unwrap();
    match done.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::SelectedModes {
                    patches: vec![ModePatchV1 {
                        id: ID_B,
                        expected_old_mode: ObjectModeV1::Locked,
                        new_mode: ObjectModeV1::Normal,
                    }],
                }
            );
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // Wrong-mode selection followed by empty confirmation adds no history (NoChange).
    let (mut wrong_s, _) = Session::begin(make_input(
        SelectedModeOperationV1::ShowSelected,
        docs.clone(),
        Vec::new(),
    ))
    .unwrap();
    let diag_step = wrong_s
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::TargetSelection(vec![ID_B])),
        ))
        .unwrap();
    match diag_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert!(prompt.staged_ids.is_empty());
            assert_eq!(err.code, ErrorCodeV1::WrongSourceMode);
            assert!(err.retryable);
        }
        other => panic!("expected AwaitInput with WrongSourceMode, got {other:?}"),
    }
    let confirm_step = wrong_s
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection),
        ))
        .unwrap();
    assert_eq!(
        confirm_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::EmptyEligibleSelection,
        }
    );
    assert!(wrong_s.is_closed());

    // Stale mode facts invalidate the patch (service reports A is now Normal, not Hidden).
    let (mut stale_s, _) = Session::begin(make_input(
        SelectedModeOperationV1::ShowSelected,
        docs,
        vec![ID_A],
    ))
    .unwrap();
    let refused = stale_s
        .feed(service_reply_event(
            2,
            1,
            FamilyServiceResultV1::StateSelectionResolved {
                ordered_ids: vec![ID_A],
                observed_modes: vec![ObjectModeV1::Normal],
            },
        ))
        .unwrap();
    match refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::StaleRevision);
        }
        other => panic!("expected terminal Refused on stale mode facts, got {other:?}"),
    }
    assert!(stale_s.is_closed());
}

#[test]
fn two_independent_sessions_cancellation_and_invalid_input_retry() {
    // Witness 4: two independent sessions never share state or watermarks.
    let mut input_a = make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_A, ObjectModeV1::Hidden)],
        Vec::new(),
    );
    input_a.correlation = corr(41, 1, DOC_D, REV_7);

    let mut input_b = make_input(
        SelectedModeOperationV1::UnlockSelected,
        vec![(ID_B, ObjectModeV1::Locked)],
        Vec::new(),
    );
    input_b.correlation = corr(42, 1, DOC_D, REV_7);

    let (mut s1, _) = Session::begin(input_a).unwrap();
    let (mut s2, _) = Session::begin(input_b).unwrap();

    // Invalid inputs on s1 leave s1 at prompt and allow retry.
    let p_step = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(41, 2, DOC_D, REV_7),
            value: EventValueV1::Parsed(ParsedInputV1::Point([1.0, 2.0, 3.0])),
        })
        .unwrap();
    assert!(matches!(
        p_step.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                retryable: true,
                ..
            }),
            ..
        }
    ));

    let t_step = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(41, 3, DOC_D, REV_7),
            value: EventValueV1::Parsed(ParsedInputV1::Text("bogus".to_string())),
        })
        .unwrap();
    assert!(matches!(
        t_step.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                retryable: true,
                ..
            }),
            ..
        }
    ));

    // Meanwhile s2 is still at watermark 1 and cancels independently.
    assert_eq!(s2.last_request_id(), 1);
    let s2_cancel = s2
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(42, 2, DOC_D, REV_7),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .unwrap();
    assert_eq!(s2_cancel.outcome, StepOutcomeV1::Cancelled);
    assert!(s2.is_closed());
    assert!(!s1.is_closed());

    // s1 recovers after invalid inputs and completes normally.
    let _ = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(41, 4, DOC_D, REV_7),
            value: EventValueV1::Parsed(ParsedInputV1::Family(
                FamilyOptionActionV1::TargetSelection(vec![ID_A]),
            )),
        })
        .unwrap();
    let _ = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(41, 5, DOC_D, REV_7),
            value: EventValueV1::Parsed(ParsedInputV1::Enter),
        })
        .unwrap();
    let s1_done = s1
        .feed(service_reply_event(
            6,
            1,
            FamilyServiceResultV1::StateSelectionResolved {
                ordered_ids: vec![ID_A],
                observed_modes: vec![ObjectModeV1::Hidden],
            },
        ))
        .unwrap();
    assert!(matches!(s1_done.outcome, StepOutcomeV1::Ready { .. }));
    assert!(s1.is_closed());

    // Cancellation while awaiting service also closes cleanly.
    let (mut s3, step_srv) = Session::begin(make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_A, ObjectModeV1::Hidden)],
        vec![ID_A],
    ))
    .unwrap();
    assert!(matches!(
        step_srv.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let cancel_srv = s3
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::Cancel),
        ))
        .unwrap();
    assert_eq!(cancel_srv.outcome, StepOutcomeV1::Cancelled);
    assert!(s3.is_closed());
}

#[test]
fn v1_contract_controls_versions_identity_revisions_unsolicited_and_service_replies() {
    // 1. begin with schema_version=2 returns UnsupportedVersion and no Session.
    let mut bad_begin = make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_B, ObjectModeV1::Hidden)],
        Vec::new(),
    );
    bad_begin.schema_version = 2;
    let err = Session::begin(bad_begin).expect_err("version 2 begin must fail");
    assert_eq!(err.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);

    // Non-finite frame rejected at begin.
    let mut nan_frame = make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_B, ObjectModeV1::Hidden)],
        Vec::new(),
    );
    nan_frame.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(nan_frame)
            .expect_err("NaN frame must fail")
            .code,
        ErrorCodeV1::NonFinite
    );

    // 2. Admitted live session S=41, D=[17;16], rev=7, begin req=1.
    let (mut session, step1) = Session::begin(make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_A, ObjectModeV1::Normal), (ID_B, ObjectModeV1::Hidden)],
        vec![ID_A],
    ))
    .unwrap();
    assert_eq!(step1.schema_version, SCHEMA_VERSION_V1);
    let snapshot_before_rejections = session.clone();

    // Version 2 event leaves state & watermark unchanged.
    let mut v2_event = parsed_event(2, ParsedInputV1::Enter);
    v2_event.schema_version = 2;
    assert_eq!(
        session.feed(v2_event).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_before_rejections);

    // Wrong document ID leaves state & watermark unchanged.
    let mut wrong_doc = parsed_event(2, ParsedInputV1::Enter);
    wrong_doc.correlation.document_id = [99; 16];
    assert_eq!(
        session.feed(wrong_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before_rejections);

    // Wrong session ID leaves state & watermark unchanged.
    let mut wrong_sess = parsed_event(2, ParsedInputV1::Enter);
    wrong_sess.correlation.session_id = 999;
    assert_eq!(
        session.feed(wrong_sess).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before_rejections);

    // Stale revision leaves state & watermark unchanged.
    let mut wrong_rev = parsed_event(2, ParsedInputV1::Enter);
    wrong_rev.correlation.document_revision = REV_7 + 1;
    assert_eq!(
        session.feed(wrong_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_before_rejections);

    // Duplicate and out-of-order request IDs leave state & watermark unchanged.
    assert_eq!(
        session
            .feed(parsed_event(1, ParsedInputV1::Enter))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        session
            .feed(parsed_event(3, ParsedInputV1::Enter))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, snapshot_before_rejections);

    // Non-finite point/scalar and oversized text (> MAX_TEXT_BYTES_V1) leave state unchanged.
    assert_eq!(
        session
            .feed(parsed_event(
                2,
                ParsedInputV1::Point([0.0, f64::INFINITY, 0.0])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        session
            .feed(parsed_event(2, ParsedInputV1::Scalar(f64::NAN)))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        session
            .feed(parsed_event(
                2,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1 + 1)),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session, snapshot_before_rejections);

    // Unsolicited service reply during live no-service phase returns UnexpectedService without advancement.
    let unsolicited = service_reply_event(
        2,
        1,
        FamilyServiceResultV1::NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION_V1,
                code: ErrorCodeV1::UnsupportedRoute,
                correlation: None,
                field: FamilyFieldV1::ServiceReply,
                diagnostic: "unsolicited refusal".to_string(),
                retryable: false,
            },
        },
    );
    assert_eq!(
        session.feed(unsolicited).unwrap_err().code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session, snapshot_before_rejections);

    // Exact text bound MAX_TEXT_BYTES_V1 is admitted (produces retryable diagnostic).
    let exact_text_step = session
        .feed(parsed_event(
            2,
            ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1)),
        ))
        .expect("exact MAX_TEXT_BYTES_V1 text should be admitted");
    assert_eq!(exact_text_step.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(session.last_request_id(), 2);

    // Corrected version-1 event at next request ID (3) still works!
    let _ = session
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::TargetSelection(vec![ID_B])),
        ))
        .unwrap();
    let srv_step = session
        .feed(parsed_event(
            4,
            ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection),
        ))
        .unwrap();
    assert!(matches!(
        srv_step.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let snapshot_awaiting_service = session.clone();

    // 3. Pending service request Q=1 refusal controls:
    // Version 2 reply refused before use.
    let mut v2_reply = service_reply_event(
        5,
        1,
        FamilyServiceResultV1::StateSelectionResolved {
            ordered_ids: vec![ID_B],
            observed_modes: vec![ObjectModeV1::Hidden],
        },
    );
    if let EventValueV1::ServiceReply(ref mut r) = v2_reply.value {
        r.schema_version = 2;
    }
    assert_eq!(
        session.feed(v2_reply).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_awaiting_service);

    // Wrong Q (service_request_id = 2) refused before use.
    assert_eq!(
        session
            .feed(service_reply_event(
                5,
                2,
                FamilyServiceResultV1::StateSelectionResolved {
                    ordered_ids: vec![ID_B],
                    observed_modes: vec![ObjectModeV1::Hidden],
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting_service);

    // Wrong session in service reply correlation refused before use.
    let mut wrong_srv_sess = service_reply_event(
        5,
        1,
        FamilyServiceResultV1::StateSelectionResolved {
            ordered_ids: vec![ID_B],
            observed_modes: vec![ObjectModeV1::Hidden],
        },
    );
    if let EventValueV1::ServiceReply(ref mut r) = wrong_srv_sess.value {
        r.correlation.session_id = 77;
    }
    assert_eq!(
        session.feed(wrong_srv_sess).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting_service);

    // Wrong base_revision in service reply refused before use.
    let mut wrong_srv_rev = service_reply_event(
        5,
        1,
        FamilyServiceResultV1::StateSelectionResolved {
            ordered_ids: vec![ID_B],
            observed_modes: vec![ObjectModeV1::Hidden],
        },
    );
    if let EventValueV1::ServiceReply(ref mut r) = wrong_srv_rev.value {
        r.correlation.base_revision = REV_7 - 1;
    }
    assert_eq!(
        session.feed(wrong_srv_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_awaiting_service);

    // Non-cancel parsed input while awaiting service refused before use.
    assert_eq!(
        session
            .feed(parsed_event(5, ParsedInputV1::Enter))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, snapshot_awaiting_service);

    // Corrected version-1 reply succeeds once.
    let ready_step = session
        .feed(service_reply_event(
            5,
            1,
            FamilyServiceResultV1::StateSelectionResolved {
                ordered_ids: vec![ID_B],
                observed_modes: vec![ObjectModeV1::Hidden],
            },
        ))
        .expect("corrected reply must succeed");
    assert_eq!(ready_step.schema_version, SCHEMA_VERSION_V1);
    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert!(plan.validate().is_ok());

    // Changing cloned plan schema_version to 2 makes PlanV1::validate return UnsupportedVersion.
    let mut bad_plan = plan.clone();
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Duplicate reply after close returns AlreadyComplete and never emits a second plan.
    assert_eq!(
        session
            .feed(service_reply_event(
                6,
                1,
                FamilyServiceResultV1::StateSelectionResolved {
                    ordered_ids: vec![ID_B],
                    observed_modes: vec![ObjectModeV1::Hidden],
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn service_named_refusal_closes_session_terminally() {
    let (mut session, _) = Session::begin(make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_B, ObjectModeV1::Hidden)],
        vec![ID_B],
    ))
    .unwrap();

    let refusal = ErrorV1 {
        schema_version: SCHEMA_VERSION_V1,
        code: ErrorCodeV1::UnsupportedRoute,
        correlation: None,
        field: FamilyFieldV1::ServiceReply,
        diagnostic: "host resolver unavailable".to_string(),
        retryable: false,
    };
    let step = session
        .feed(service_reply_event(
            2,
            1,
            FamilyServiceResultV1::NamedRefusal {
                error: refusal.clone(),
            },
        ))
        .unwrap();
    assert_eq!(
        step.outcome,
        StepOutcomeV1::Refused {
            error: refusal,
            terminal: true,
        }
    );
    assert!(session.is_closed());
    assert_eq!(
        session
            .feed(parsed_event(3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn exact_record_and_output_instance_bounds_admit_limit_and_reject_limit_plus_one() {
    // Exact MAX_RECORDS_V1 (65,536) document_objects in Session::begin is admitted.
    let exact_docs: Vec<(ObjectIdV1, ObjectModeV1)> = (1..=(MAX_RECORDS_V1 as u32))
        .map(|i| (id_from_u32(i), ObjectModeV1::Hidden))
        .collect();
    let (session, step) = Session::begin(make_input(
        SelectedModeOperationV1::ShowSelected,
        exact_docs,
        Vec::new(),
    ))
    .expect("exact MAX_RECORDS_V1 document_objects should be admitted");
    assert!(!session.is_closed());
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitInput { .. }));

    // MAX_RECORDS_V1 + 1 (65,537) document_objects is rejected with LimitExceeded.
    let too_many_docs: Vec<(ObjectIdV1, ObjectModeV1)> = (1..=((MAX_RECORDS_V1 + 1) as u32))
        .map(|i| (id_from_u32(i), ObjectModeV1::Hidden))
        .collect();
    let err = Session::begin(make_input(
        SelectedModeOperationV1::ShowSelected,
        too_many_docs,
        Vec::new(),
    ))
    .expect_err("MAX_RECORDS_V1 + 1 must be rejected");
    assert_eq!(err.code, ErrorCodeV1::LimitExceeded);

    // PlanV1::validate exact MAX_SELECTED_TARGETS_V1 (32,768 targets = 65,536 total records)
    // admitted vs 32,769 targets (65,538 records) rejected with LimitExceeded.
    let exact_operands: Vec<OperandRefV1> = (1..=(MAX_SELECTED_TARGETS_V1 as u32))
        .map(|i| OperandRefV1 {
            object_id: id_from_u32(i),
            revision: REV_7,
            component: None,
        })
        .collect();
    let exact_patches: Vec<ModePatchV1> = (1..=(MAX_SELECTED_TARGETS_V1 as u32))
        .map(|i| ModePatchV1 {
            id: id_from_u32(i),
            expected_old_mode: ObjectModeV1::Hidden,
            new_mode: ObjectModeV1::Normal,
        })
        .collect();
    let valid_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_7),
        expected_operands: exact_operands,
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::SelectedModes {
            patches: exact_patches,
        },
    };
    assert!(valid_plan.validate().is_ok());

    let mut over_plan = valid_plan;
    let extra_id = id_from_u32((MAX_SELECTED_TARGETS_V1 + 1) as u32);
    over_plan.expected_operands.push(OperandRefV1 {
        object_id: extra_id,
        revision: REV_7,
        component: None,
    });
    let FamilyPlanV1::SelectedModes { ref mut patches } = over_plan.family;
    patches.push(ModePatchV1 {
        id: extra_id,
        expected_old_mode: ObjectModeV1::Hidden,
        new_mode: ObjectModeV1::Normal,
    });
    assert_eq!(
        over_plan.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Staging MAX_SELECTED_TARGETS_V1 + 1 (32,769) hidden targets is rejected before dispatch,
    // leaving the session at the prompt so a smaller selection can still succeed.
    let mut session = session;
    let before_oversized_stage = session.clone();
    let too_many_targets: Vec<ObjectIdV1> = (1..=((MAX_SELECTED_TARGETS_V1 + 1) as u32))
        .map(id_from_u32)
        .collect();
    assert_eq!(
        session
            .feed(parsed_event(
                2,
                ParsedInputV1::Family(FamilyOptionActionV1::TargetSelection(too_many_targets)),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session, before_oversized_stage);

    // Exact MAX_SELECTED_TARGETS_V1 (32,768) targets succeeds at the same request ID 2.
    let exact_targets: Vec<ObjectIdV1> = (1..=(MAX_SELECTED_TARGETS_V1 as u32))
        .map(id_from_u32)
        .collect();
    let staged_ok = session
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::TargetSelection(exact_targets)),
        ))
        .expect("exact MAX_SELECTED_TARGETS_V1 should be staged");
    assert!(matches!(
        staged_ok.outcome,
        StepOutcomeV1::AwaitInput { .. }
    ));
}

#[test]
fn plan_validation_and_malformed_service_replies_are_rejected_without_advancement() {
    let base_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_7),
        expected_operands: vec![OperandRefV1 {
            object_id: ID_A,
            revision: REV_7,
            component: None,
        }],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::SelectedModes {
            patches: vec![ModePatchV1 {
                id: ID_A,
                expected_old_mode: ObjectModeV1::Hidden,
                new_mode: ObjectModeV1::Normal,
            }],
        },
    };
    assert!(base_plan.validate().is_ok());

    let mut non_empty_consume = base_plan.clone();
    non_empty_consume.consume_ids.push(ID_A);
    assert_eq!(
        non_empty_consume.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut no_history = base_plan.clone();
    no_history.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        no_history.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut empty_patches = base_plan.clone();
    empty_patches.family = FamilyPlanV1::SelectedModes {
        patches: Vec::new(),
    };
    assert_eq!(
        empty_patches.validate().unwrap_err().code,
        ErrorCodeV1::EmptyEligibleSelection
    );

    let mut wrong_source = base_plan.clone();
    wrong_source.family = FamilyPlanV1::SelectedModes {
        patches: vec![ModePatchV1 {
            id: ID_A,
            expected_old_mode: ObjectModeV1::Normal,
            new_mode: ObjectModeV1::Normal,
        }],
    };
    assert_eq!(
        wrong_source.validate().unwrap_err().code,
        ErrorCodeV1::WrongSourceMode
    );

    let mut wrong_target = base_plan.clone();
    wrong_target.family = FamilyPlanV1::SelectedModes {
        patches: vec![ModePatchV1 {
            id: ID_A,
            expected_old_mode: ObjectModeV1::Hidden,
            new_mode: ObjectModeV1::Locked,
        }],
    };
    assert_eq!(
        wrong_target.validate().unwrap_err().code,
        ErrorCodeV1::WrongSourceMode
    );

    let mut mixed_sources = base_plan.clone();
    mixed_sources.family = FamilyPlanV1::SelectedModes {
        patches: vec![
            ModePatchV1 {
                id: ID_A,
                expected_old_mode: ObjectModeV1::Hidden,
                new_mode: ObjectModeV1::Normal,
            },
            ModePatchV1 {
                id: ID_B,
                expected_old_mode: ObjectModeV1::Locked,
                new_mode: ObjectModeV1::Normal,
            },
        ],
    };
    assert_eq!(
        mixed_sources.validate().unwrap_err().code,
        ErrorCodeV1::WrongSourceMode
    );

    // Mismatched expected_operands vs patched IDs (patch B while expected_operands only lists A).
    let mut mismatched_operands = base_plan.clone();
    mismatched_operands.family = FamilyPlanV1::SelectedModes {
        patches: vec![ModePatchV1 {
            id: ID_B,
            expected_old_mode: ObjectModeV1::Hidden,
            new_mode: ObjectModeV1::Normal,
        }],
    };
    assert_eq!(
        mismatched_operands.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Conflicting operand revisions in begin and Select are rejected without mutating state.
    let mut conflicting_begin = make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_A, ObjectModeV1::Hidden)],
        Vec::new(),
    );
    conflicting_begin.operands = vec![
        OperandRefV1 {
            object_id: ID_A,
            revision: 5,
            component: None,
        },
        OperandRefV1 {
            object_id: ID_A,
            revision: 6,
            component: None,
        },
    ];
    assert_eq!(
        Session::begin(conflicting_begin).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    let (mut rev_session, _) = Session::begin(make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_A, ObjectModeV1::Hidden)],
        Vec::new(),
    ))
    .unwrap();
    let before_conflict = rev_session.clone();
    assert_eq!(
        rev_session
            .feed(parsed_event(
                2,
                ParsedInputV1::Select(vec![
                    OperandRefV1 {
                        object_id: ID_A,
                        revision: 5,
                        component: None,
                    },
                    OperandRefV1 {
                        object_id: ID_A,
                        revision: 6,
                        component: None,
                    },
                ]),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(rev_session, before_conflict);

    // Service reply structural mismatches leave pending state intact.
    let (mut session, _) = Session::begin(make_input(
        SelectedModeOperationV1::ShowSelected,
        vec![(ID_A, ObjectModeV1::Hidden)],
        vec![ID_A],
    ))
    .unwrap();
    let before = session.clone();

    assert_eq!(
        session
            .feed(service_reply_event(
                2,
                1,
                FamilyServiceResultV1::StateSelectionResolved {
                    ordered_ids: vec![ID_A],
                    observed_modes: Vec::new(),
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, before);

    assert_eq!(
        session
            .feed(service_reply_event(
                2,
                1,
                FamilyServiceResultV1::StateSelectionResolved {
                    ordered_ids: vec![ID_B],
                    observed_modes: vec![ObjectModeV1::Hidden],
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, before);

    // Empty resolved list closes with terminal Refused (EmptyEligibleSelection).
    let empty_res = session
        .feed(service_reply_event(
            2,
            1,
            FamilyServiceResultV1::StateSelectionResolved {
                ordered_ids: Vec::new(),
                observed_modes: Vec::new(),
            },
        ))
        .unwrap();
    assert!(matches!(
        empty_res.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::EmptyEligibleSelection,
                ..
            },
            terminal: true,
        }
    ));
    assert!(session.is_closed());
}
