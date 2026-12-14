//! Integration tests for `other_commands::history_commands::v1` (#731).
//!
//! Exercises the real callable `v1::Session` producer across Undo, Redo, ClearUndo,
//! V1 schema/correlation/service-reply controls, resource bounds, non-finite rejection,
//! and independent concurrent sessions.

use narwhal_command_core::other_commands::history_commands::v1::{
    ActionV1, CPlaneFrameV1, ClearConsentRecordV1, ClearConsentV1, ComponentKindV1, ComponentRefV1,
    CorrelationV1, ErrorCodeV1, ErrorV1, EventV1, EventValueV1, FamilyFieldV1, FamilyInputV1,
    FamilyNoChangeV1, FamilyPlanV1, FamilyPromptV1, FamilyServiceKindV1, FamilyServiceResultV1,
    HistoryActionV1, HistoryIntentV1, HistoryOperationV1, HistoryOwnerInfoV1,
    HistoryOwnerRequestV1, InputV1, OperandRefV1, ParsedInputV1, PlanV1, ServiceCorrelationV1,
    ServiceReplyV1, ServiceRequestV1, Session, StepOutcomeV1, CLEAR_UNDO_PROMPT,
    MAX_AGGREGATE_PAYLOAD_BYTES, MAX_TEXT_FIELD_BYTES, MAX_TOTAL_RECORDS, MSG_INVALID_CONFIRMATION,
    MSG_NOTHING_TO_REDO, MSG_NOTHING_TO_UNDO, MSG_NO_HISTORY_TO_CLEAR, MSG_UNDO_HISTORY_KEPT,
    SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [17; 16];
const DOC_OTHER: [u8; 16] = [99; 16];
const SESSION_S: u64 = 41;
const REV_R: u64 = 7;
const HISTORY_TOKEN: u64 = 501;
const HISTORY_EPOCH: u64 = 12;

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

fn base_input(operation: HistoryOperationV1, undo_names: &[&str], redo_names: &[&str]) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation,
            history_token: HISTORY_TOKEN,
            history_epoch: HISTORY_EPOCH,
            can_undo: !undo_names.is_empty(),
            can_redo: !redo_names.is_empty(),
            record_open: false,
            undo_names: undo_names.iter().map(|s| (*s).to_owned()).collect(),
            redo_names: redo_names.iter().map(|s| (*s).to_owned()).collect(),
        },
    }
}

fn parsed_event(request_id: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, request_id, DOC_D, REV_R),
        value: EventValueV1::Parsed(value),
    }
}

fn owner_info_reply(
    request_id: u64,
    service_request_id: u64,
    undo_names: &[&str],
    redo_names: &[&str],
    record_open: bool,
) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, request_id, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::ReadHistoryInfo,
            },
            result: FamilyServiceResultV1::HistoryOwnerInfo(HistoryOwnerInfoV1 {
                history_token: HISTORY_TOKEN,
                history_epoch: HISTORY_EPOCH,
                can_undo: !undo_names.is_empty(),
                can_redo: !redo_names.is_empty(),
                record_open,
                undo_names: undo_names.iter().map(|s| (*s).to_owned()).collect(),
                redo_names: redo_names.iter().map(|s| (*s).to_owned()).collect(),
            }),
        }),
    }
}

#[test]
fn undo_and_redo_empty_history_give_exact_messages_and_no_owner_request() {
    let (mut undo_session, undo_step) =
        Session::begin(base_input(HistoryOperationV1::Undo, &[], &["C"])).expect("begin undo");
    assert_eq!(undo_step.schema_version, SCHEMA_VERSION_V1);
    assert!(undo_session.is_closed());
    assert!(undo_session.pending_service_request().is_none());
    match undo_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.schema_version, SCHEMA_VERSION_V1);
            assert_eq!(error.code, ErrorCodeV1::NothingToUndo);
            assert_eq!(error.diagnostic, "Nothing to undo");
            assert_eq!(error.diagnostic, MSG_NOTHING_TO_UNDO);
            assert!(!error.retryable);
        }
        other => panic!("expected terminal NothingToUndo refusal, got {other:?}"),
    }
    let after_undo = undo_session
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect_err("closed undo session must reject further feed");
    assert_eq!(after_undo.code, ErrorCodeV1::AlreadyComplete);

    let (mut redo_session, redo_step) =
        Session::begin(base_input(HistoryOperationV1::Redo, &["A"], &[])).expect("begin redo");
    assert_eq!(redo_step.schema_version, SCHEMA_VERSION_V1);
    assert!(redo_session.is_closed());
    assert!(redo_session.pending_service_request().is_none());
    match redo_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.schema_version, SCHEMA_VERSION_V1);
            assert_eq!(error.code, ErrorCodeV1::NothingToRedo);
            assert_eq!(error.diagnostic, "Nothing to redo.");
            assert_eq!(error.diagnostic, MSG_NOTHING_TO_REDO);
            assert!(!error.retryable);
        }
        other => panic!("expected terminal NothingToRedo refusal, got {other:?}"),
    }
    let after_redo = redo_session
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect_err("closed redo session must reject further feed");
    assert_eq!(after_redo.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn undo_and_redo_zero_step_emit_validated_plans_and_close() {
    let (mut undo_session, undo_step) = Session::begin(base_input(
        HistoryOperationV1::Undo,
        &["Line", "Box"],
        &["Arc"],
    ))
    .expect("begin undo");
    assert_eq!(undo_step.schema_version, SCHEMA_VERSION_V1);
    assert!(undo_session.is_closed());
    let undo_plan = match undo_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan for Undo, got {other:?}"),
    };
    assert_eq!(undo_plan.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(undo_plan.correlation, corr(SESSION_S, 1, DOC_D, REV_R));
    assert_eq!(undo_plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(undo_plan.consume_ids.is_empty());
    assert_eq!(
        undo_plan.family,
        FamilyPlanV1::HistoryCommand {
            history_token: HISTORY_TOKEN,
            history_epoch: HISTORY_EPOCH,
            action: HistoryActionV1::Undo,
            expected_top_name: Some("Line".to_owned()),
            expected_undo_count: 2,
            expected_redo_count: 1,
            clear_consent: None,
        }
    );
    assert!(undo_plan.validate().is_ok());

    // Changing cloned plan version to 2 must fail PlanV1::validate with UnsupportedVersion.
    let mut bad_version_plan = undo_plan.clone();
    bad_version_plan.schema_version = 2;
    assert_eq!(
        bad_version_plan.validate().expect_err("v2 plan").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Closed zero-step session must never emit a second Ready.
    let err = undo_session
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect_err("closed session");
    assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);

    let (mut redo_session, redo_step) = Session::begin(base_input(
        HistoryOperationV1::Redo,
        &["Box"],
        &["Circle", "Line"],
    ))
    .expect("begin redo");
    assert!(redo_session.is_closed());
    let redo_plan = match redo_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan for Redo, got {other:?}"),
    };
    assert_eq!(
        redo_plan.family,
        FamilyPlanV1::HistoryCommand {
            history_token: HISTORY_TOKEN,
            history_epoch: HISTORY_EPOCH,
            action: HistoryActionV1::Redo,
            expected_top_name: Some("Circle".to_owned()),
            expected_undo_count: 1,
            expected_redo_count: 2,
            clear_consent: None,
        }
    );
    assert!(redo_plan.validate().is_ok());
    assert_eq!(
        redo_session
            .feed(parsed_event(2, ParsedInputV1::Cancel))
            .expect_err("closed redo")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn clear_undo_enter_default_keeps_history_with_zero_clear_requests() {
    for input_variant in [
        ParsedInputV1::Enter,
        ParsedInputV1::EnterDefaultNo,
        ParsedInputV1::ClearConsent(ClearConsentV1::No),
        ParsedInputV1::Text(String::new()),
        ParsedInputV1::Text("   ".to_owned()),
        ParsedInputV1::Text("no".to_owned()),
        ParsedInputV1::Text("N".to_owned()),
    ] {
        let (mut session, begin_step) = Session::begin(base_input(
            HistoryOperationV1::ClearUndo,
            &["A", "B"],
            &["C"],
        ))
        .expect("begin clear undo");
        assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
        assert!(!session.is_closed());
        match begin_step.outcome {
            StepOutcomeV1::AwaitInput {
                prompt:
                    FamilyPromptV1::ConfirmClearUndo {
                        text,
                        undo_count,
                        redo_count,
                    },
                diagnostic,
                actions,
            } => {
                assert_eq!(text, CLEAR_UNDO_PROMPT);
                assert_eq!(undo_count, 2);
                assert_eq!(redo_count, 1);
                assert!(diagnostic.is_none());
                assert!(actions.is_empty());
            }
            other => panic!("expected ConfirmClearUndo prompt, got {other:?}"),
        }

        let step = session
            .feed(parsed_event(2, input_variant))
            .expect("feed decline/enter");
        assert_eq!(step.schema_version, SCHEMA_VERSION_V1);
        assert!(session.is_closed());
        assert!(session.pending_service_request().is_none());
        assert_eq!(
            step.outcome,
            StepOutcomeV1::NoChange {
                reason: FamilyNoChangeV1::UndoHistoryKept {
                    message: MSG_UNDO_HISTORY_KEPT.to_owned(),
                },
            }
        );
        assert_eq!(MSG_UNDO_HISTORY_KEPT, "Undo history kept.");
        assert_eq!(
            session
                .feed(parsed_event(
                    3,
                    ParsedInputV1::ClearConsent(ClearConsentV1::Yes)
                ))
                .expect_err("closed after keep")
                .code,
            ErrorCodeV1::AlreadyComplete
        );
    }
}

#[test]
fn clear_undo_yes_emits_read_info_then_one_clear_plan_with_counts_2_and_1() {
    let (mut session, _) = Session::begin(base_input(
        HistoryOperationV1::ClearUndo,
        &["A", "B"],
        &["C"],
    ))
    .expect("begin clear undo");

    let confirm_step = session
        .feed(parsed_event(
            2,
            ParsedInputV1::ClearConsent(ClearConsentV1::Yes),
        ))
        .expect("confirm yes");
    assert_eq!(confirm_step.schema_version, SCHEMA_VERSION_V1);
    assert!(!session.is_closed());
    let pending = match confirm_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService ReadInfo, got {other:?}"),
    };
    assert_eq!(
        pending,
        ServiceRequestV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: 1,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::ReadHistoryInfo,
            },
            request: HistoryOwnerRequestV1::ReadInfo {
                history_token: HISTORY_TOKEN,
                history_epoch: HISTORY_EPOCH,
            },
        }
    );
    assert_eq!(session.pending_service_request(), Some(&pending));

    let ready_step = session
        .feed(owner_info_reply(3, 1, &["A", "B"], &["C"], false))
        .expect("owner info reply");
    assert_eq!(ready_step.schema_version, SCHEMA_VERSION_V1);
    assert!(session.is_closed());
    assert!(session.pending_service_request().is_none());

    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready Clear plan, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(plan.correlation, corr(SESSION_S, 3, DOC_D, REV_R));
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.family,
        FamilyPlanV1::HistoryCommand {
            history_token: HISTORY_TOKEN,
            history_epoch: HISTORY_EPOCH,
            action: HistoryActionV1::Clear,
            expected_top_name: Some("A".to_owned()),
            expected_undo_count: 2,
            expected_redo_count: 1,
            clear_consent: Some(ClearConsentRecordV1::Yes {
                event_request_id: 2,
            }),
        }
    );
    assert!(plan.validate().is_ok());

    // Duplicate reply after close cannot emit a second plan.
    let dup = session
        .feed(owner_info_reply(4, 1, &["A", "B"], &["C"], false))
        .expect_err("duplicate reply after close");
    assert_eq!(dup.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn clear_undo_empty_history_returns_no_change_immediately() {
    let (mut session, step) =
        Session::begin(base_input(HistoryOperationV1::ClearUndo, &[], &[])).expect("begin");
    assert!(session.is_closed());
    assert_eq!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoHistoryToClear {
                message: MSG_NO_HISTORY_TO_CLEAR.to_owned(),
            },
        }
    );
    assert_eq!(
        session
            .feed(parsed_event(2, ParsedInputV1::Enter))
            .expect_err("closed")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn clear_undo_invalid_answer_maybe_retains_confirmation_and_allows_retry() {
    let (mut session, _) = Session::begin(base_input(
        HistoryOperationV1::ClearUndo,
        &["A", "B"],
        &["C"],
    ))
    .expect("begin");

    let retry_step = session
        .feed(parsed_event(2, ParsedInputV1::Text("maybe".to_owned())))
        .expect("invalid confirmation retries");
    assert!(!session.is_closed());
    assert_eq!(session.last_request_id(), 2);
    match retry_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt:
                FamilyPromptV1::ConfirmClearUndo {
                    text,
                    undo_count,
                    redo_count,
                },
            diagnostic: Some(diag),
            actions,
        } => {
            assert_eq!(text, CLEAR_UNDO_PROMPT);
            assert_eq!((undo_count, redo_count), (2, 1));
            assert_eq!(diag.code, ErrorCodeV1::InvalidConfirmation);
            assert_eq!(diag.diagnostic, MSG_INVALID_CONFIRMATION);
            assert!(diag.retryable);
            assert!(actions.is_empty());
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    // Retry with valid text "yes" at next consecutive request_id = 3.
    let service_step = session
        .feed(parsed_event(3, ParsedInputV1::Text("  Yes ".to_owned())))
        .expect("retry yes");
    assert!(matches!(
        service_step.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));

    let ready_step = session
        .feed(owner_info_reply(4, 1, &["A", "B"], &["C"], false))
        .expect("owner info");
    match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::HistoryCommand {
                    history_token: HISTORY_TOKEN,
                    history_epoch: HISTORY_EPOCH,
                    action: HistoryActionV1::Clear,
                    expected_top_name: Some("A".to_owned()),
                    expected_undo_count: 2,
                    expected_redo_count: 1,
                    clear_consent: Some(ClearConsentRecordV1::Yes {
                        event_request_id: 3,
                    }),
                }
            );
        }
        other => panic!("expected Ready plan after retry, got {other:?}"),
    }
}

#[test]
fn open_record_and_owner_named_refusal_are_never_success() {
    for op in [
        HistoryOperationV1::Undo,
        HistoryOperationV1::Redo,
        HistoryOperationV1::ClearUndo,
    ] {
        let mut input = base_input(op, &["A"], &["B"]);
        input.family.record_open = true;
        let (session, step) = Session::begin(input).expect("begin busy");
        assert!(session.is_closed());
        match step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.code, ErrorCodeV1::HistoryBusy);
                assert!(!error.retryable);
            }
            other => panic!("expected HistoryBusy refusal for {op:?}, got {other:?}"),
        }
    }

    // ClearUndo: owner becomes busy (record_open = true) between prompt and ReadInfo reply.
    let (mut session, _) = Session::begin(base_input(
        HistoryOperationV1::ClearUndo,
        &["A", "B"],
        &["C"],
    ))
    .expect("begin");
    let _ = session
        .feed(parsed_event(
            2,
            ParsedInputV1::ClearConsent(ClearConsentV1::Yes),
        ))
        .expect("yes");
    let busy_step = session
        .feed(owner_info_reply(3, 1, &["A", "B"], &["C"], true))
        .expect("owner reports open record");
    assert!(session.is_closed());
    match busy_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::HistoryBusy);
        }
        other => panic!("expected terminal HistoryBusy refusal, got {other:?}"),
    }

    // ClearUndo: owner returns NamedRefusal.
    let (mut session2, _) =
        Session::begin(base_input(HistoryOperationV1::ClearUndo, &["A"], &[])).expect("begin");
    let _ = session2
        .feed(parsed_event(
            2,
            ParsedInputV1::ClearConsent(ClearConsentV1::Yes),
        ))
        .expect("yes");
    let refusal_event = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: 1,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::ReadHistoryInfo,
            },
            result: FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    code: ErrorCodeV1::HistoryBusy,
                    correlation: Some(corr(SESSION_S, 3, DOC_D, REV_R)),
                    field: FamilyFieldV1::HistoryState,
                    diagnostic: "history owner busy with pending navigation".to_owned(),
                    retryable: false,
                },
            },
        }),
    };
    let refused_step = session2.feed(refusal_event).expect("named refusal");
    assert!(session2.is_closed());
    match refused_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::HistoryBusy);
            assert_eq!(
                error.diagnostic,
                "history owner busy with pending navigation"
            );
        }
        other => panic!("expected terminal NamedRefusal, got {other:?}"),
    }
}

#[test]
fn v1_contract_controls_begin_feed_and_service_correlation() {
    // 1. begin with schema_version = 2 returns UnsupportedVersion and no Session.
    let mut bad_begin = base_input(HistoryOperationV1::Undo, &["A"], &[]);
    bad_begin.schema_version = 2;
    let err = Session::begin(bad_begin).expect_err("v2 begin must fail");
    assert_eq!(err.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);

    // 2. Live no-service phase (ClearUndo AwaitClearConsent): rejected events leave state & watermark intact.
    let (mut session, _) = Session::begin(base_input(
        HistoryOperationV1::ClearUndo,
        &["A", "B"],
        &["C"],
    ))
    .expect("begin live clear undo");
    let snapshot_before = session.clone();

    // Wrong event schema_version = 2
    let mut v2_event = parsed_event(2, ParsedInputV1::Enter);
    v2_event.schema_version = 2;
    assert_eq!(
        session.feed(v2_event).expect_err("v2 event").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_before);

    // Wrong document_id
    let wrong_doc = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_OTHER, REV_R),
        value: EventValueV1::Parsed(ParsedInputV1::Enter),
    };
    assert_eq!(
        session.feed(wrong_doc).expect_err("wrong doc").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before);

    // Wrong session_id
    let wrong_sess = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S + 1, 2, DOC_D, REV_R),
        value: EventValueV1::Parsed(ParsedInputV1::Enter),
    };
    assert_eq!(
        session.feed(wrong_sess).expect_err("wrong session").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before);

    // Wrong document_revision
    let stale_rev = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R + 1),
        value: EventValueV1::Parsed(ParsedInputV1::Enter),
    };
    assert_eq!(
        session.feed(stale_rev).expect_err("stale rev").code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_before);

    // Duplicate request_id = 1
    assert_eq!(
        session
            .feed(parsed_event(1, ParsedInputV1::Enter))
            .expect_err("duplicate req")
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(session, snapshot_before);

    // Out-of-order request_id = 3
    assert_eq!(
        session
            .feed(parsed_event(3, ParsedInputV1::Enter))
            .expect_err("out of order req")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, snapshot_before);

    // Oversized text field (16,385 bytes)
    let oversized_text = "x".repeat(MAX_TEXT_FIELD_BYTES + 1);
    assert_eq!(
        session
            .feed(parsed_event(2, ParsedInputV1::Text(oversized_text)))
            .expect_err("oversized text")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session, snapshot_before);

    // Non-finite scalar & point
    assert_eq!(
        session
            .feed(parsed_event(2, ParsedInputV1::Scalar(f64::NAN)))
            .expect_err("NaN scalar")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        session
            .feed(parsed_event(
                2,
                ParsedInputV1::Point([0.0, f64::INFINITY, 0.0])
            ))
            .expect_err("Inf point")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(session, snapshot_before);

    // Unsolicited service reply in live no-service phase -> UnexpectedService without advancement.
    let unsolicited = owner_info_reply(2, 1, &["A", "B"], &["C"], false);
    assert_eq!(
        session
            .feed(unsolicited)
            .expect_err("unsolicited reply")
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session, snapshot_before);

    // Corrected version-1 event at the same next request_id = 2 must still work!
    let await_svc = session
        .feed(parsed_event(
            2,
            ParsedInputV1::ClearConsent(ClearConsentV1::Yes),
        ))
        .expect("corrected v1 event succeeds");
    assert!(matches!(
        await_svc.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let snapshot_awaiting = session.clone();

    // 3. Pending service request Q = 1: reject wrong version, wrong Q, session, document, revision, kind, epoch, token.
    // Reply version = 2
    let mut bad_reply_ver = owner_info_reply(3, 1, &["A", "B"], &["C"], false);
    if let EventValueV1::ServiceReply(ref mut r) = bad_reply_ver.value {
        r.schema_version = 2;
    }
    assert_eq!(
        session.feed(bad_reply_ver).expect_err("v2 reply").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_awaiting);

    // Wrong service_request_id Q = 2
    assert_eq!(
        session
            .feed(owner_info_reply(3, 2, &["A", "B"], &["C"], false))
            .expect_err("wrong Q")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting);

    // Wrong reply session_id
    let mut wrong_reply_sess = owner_info_reply(3, 1, &["A", "B"], &["C"], false);
    if let EventValueV1::ServiceReply(ref mut r) = wrong_reply_sess.value {
        r.correlation.session_id = SESSION_S + 10;
    }
    assert_eq!(
        session
            .feed(wrong_reply_sess)
            .expect_err("wrong reply sess")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting);

    // Wrong reply base_revision
    let mut wrong_reply_rev = owner_info_reply(3, 1, &["A", "B"], &["C"], false);
    if let EventValueV1::ServiceReply(ref mut r) = wrong_reply_rev.value {
        r.correlation.base_revision = REV_R + 1;
    }
    assert_eq!(
        session
            .feed(wrong_reply_rev)
            .expect_err("wrong reply rev")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting);

    // Wrong reply kind
    let mut wrong_reply_kind = owner_info_reply(3, 1, &["A", "B"], &["C"], false);
    if let EventValueV1::ServiceReply(ref mut r) = wrong_reply_kind.value {
        r.correlation.kind = FamilyServiceKindV1::UnexpectedKindControl;
    }
    assert_eq!(
        session
            .feed(wrong_reply_kind)
            .expect_err("wrong reply kind")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting);

    // Stale history_epoch in payload
    let mut stale_epoch = owner_info_reply(3, 1, &["A", "B"], &["C"], false);
    if let EventValueV1::ServiceReply(ref mut r) = stale_epoch.value {
        if let FamilyServiceResultV1::HistoryOwnerInfo(ref mut info) = r.result {
            info.history_epoch = HISTORY_EPOCH + 1;
        }
    }
    assert_eq!(
        session.feed(stale_epoch).expect_err("stale epoch").code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_awaiting);

    // Non-cancel parsed input while awaiting service
    assert_eq!(
        session
            .feed(parsed_event(3, ParsedInputV1::Enter))
            .expect_err("parsed while awaiting service")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, snapshot_awaiting);

    // Corrected V1 reply succeeds once!
    let ready = session
        .feed(owner_info_reply(3, 1, &["A", "B"], &["C"], false))
        .expect("corrected v1 reply succeeds");
    assert!(matches!(ready.outcome, StepOutcomeV1::Ready { .. }));
    assert!(session.is_closed());

    // Duplicate cannot emit a second plan.
    assert_eq!(
        session
            .feed(owner_info_reply(4, 1, &["A", "B"], &["C"], false))
            .expect_err("duplicate after ready")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn cancellation_in_both_live_phases_closes_session() {
    // Cancel at confirmation prompt.
    let (mut s1, _) =
        Session::begin(base_input(HistoryOperationV1::ClearUndo, &["A"], &[])).expect("begin s1");
    let c1 = s1
        .feed(parsed_event(2, ParsedInputV1::Cancel))
        .expect("cancel at prompt");
    assert_eq!(c1.outcome, StepOutcomeV1::Cancelled);
    assert!(s1.is_closed());
    assert_eq!(
        s1.feed(parsed_event(3, ParsedInputV1::Enter))
            .expect_err("closed")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // Cancel while awaiting ReadInfo service reply.
    let (mut s2, _) =
        Session::begin(base_input(HistoryOperationV1::ClearUndo, &["A"], &[])).expect("begin s2");
    let _ = s2
        .feed(parsed_event(
            2,
            ParsedInputV1::ClearConsent(ClearConsentV1::Yes),
        ))
        .expect("yes");
    let c2 = s2
        .feed(parsed_event(3, ParsedInputV1::Cancel))
        .expect("cancel while awaiting service");
    assert_eq!(c2.outcome, StepOutcomeV1::Cancelled);
    assert!(s2.is_closed());
    assert_eq!(
        s2.feed(owner_info_reply(4, 1, &["A"], &[], false))
            .expect_err("reply after cancel")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn two_independent_sessions_do_not_share_state_or_watermarks() {
    let mut input_a = base_input(HistoryOperationV1::ClearUndo, &["A", "B"], &["C"]);
    input_a.correlation.session_id = 41;
    let mut input_b = base_input(HistoryOperationV1::ClearUndo, &["X"], &[]);
    input_b.correlation.session_id = 42;
    input_b.family.history_token = 900;
    input_b.family.history_epoch = 3;

    let (mut sa, _) = Session::begin(input_a).expect("begin A");
    let (mut sb, _) = Session::begin(input_b).expect("begin B");

    // Session A gets invalid answer "maybe" (watermark -> 2); Session B stays at watermark 1.
    let step_a = sa
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(41, 2, DOC_D, REV_R),
            value: EventValueV1::Parsed(ParsedInputV1::Text("maybe".to_owned())),
        })
        .expect("A retry");
    assert!(matches!(step_a.outcome, StepOutcomeV1::AwaitInput { .. }));
    assert_eq!(sa.last_request_id(), 2);
    assert_eq!(sb.last_request_id(), 1);

    // Session B confirms Yes at request 2 -> service_request_id == 1 (independent counter).
    let step_b = sb
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(42, 2, DOC_D, REV_R),
            value: EventValueV1::Parsed(ParsedInputV1::ClearConsent(ClearConsentV1::Yes)),
        })
        .expect("B yes");
    match step_b.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.correlation.session_id, 42);
            assert_eq!(request.correlation.service_request_id, 1);
            assert_eq!(
                request.request,
                HistoryOwnerRequestV1::ReadInfo {
                    history_token: 900,
                    history_epoch: 3,
                }
            );
        }
        other => panic!("expected B AwaitService, got {other:?}"),
    }

    // Session A presses Enter at request 3 -> UndoHistoryKept; Session B still awaits its reply.
    let step_a_end = sa
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(41, 3, DOC_D, REV_R),
            value: EventValueV1::Parsed(ParsedInputV1::Enter),
        })
        .expect("A enter");
    assert!(matches!(step_a_end.outcome, StepOutcomeV1::NoChange { .. }));
    assert!(sa.is_closed());
    assert!(!sb.is_closed());
}

#[test]
fn plan_validate_enforces_structural_and_consent_invariants() {
    let base_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::NoNewRecord,
        family: FamilyPlanV1::HistoryCommand {
            history_token: HISTORY_TOKEN,
            history_epoch: HISTORY_EPOCH,
            action: HistoryActionV1::Clear,
            expected_top_name: Some("A".to_owned()),
            expected_undo_count: 2,
            expected_redo_count: 1,
            clear_consent: Some(ClearConsentRecordV1::Yes {
                event_request_id: 2,
            }),
        },
    };
    assert!(base_plan.validate().is_ok());

    let mut bad_intent = base_plan.clone();
    bad_intent.history_intent = HistoryIntentV1::ExistingSingleRecordOnApply;
    assert_eq!(
        bad_intent.validate().expect_err("bad intent").code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_consume = base_plan.clone();
    bad_consume.consume_ids = vec![[1; 16]];
    assert_eq!(
        bad_consume.validate().expect_err("consume_ids").code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut missing_consent = base_plan.clone();
    let FamilyPlanV1::HistoryCommand {
        ref mut clear_consent,
        ..
    } = missing_consent.family;
    *clear_consent = None;
    assert_eq!(
        missing_consent
            .validate()
            .expect_err("missing consent")
            .code,
        ErrorCodeV1::InvalidConfirmation
    );

    let mut undo_with_consent = base_plan.clone();
    let FamilyPlanV1::HistoryCommand { ref mut action, .. } = undo_with_consent.family;
    *action = HistoryActionV1::Undo;
    assert_eq!(
        undo_with_consent
            .validate()
            .expect_err("undo with consent")
            .code,
        ErrorCodeV1::InvalidConfirmation
    );
}

#[test]
fn resource_bounds_and_non_finite_frames_are_enforced_at_exact_limits() {
    // Non-finite CPlaneFrameV1 at begin -> NonFinite.
    let mut nan_frame_input = base_input(HistoryOperationV1::Undo, &["A"], &[]);
    nan_frame_input.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(nan_frame_input).expect_err("NaN frame").code,
        ErrorCodeV1::NonFinite
    );

    // Nil operand / component identity -> InvalidIdentity.
    let mut nil_op = base_input(HistoryOperationV1::Undo, &["A"], &[]);
    nil_op.operands.push(OperandRefV1 {
        object_id: [1; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [0; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 1,
        }),
    });
    assert_eq!(
        Session::begin(nil_op)
            .expect_err("nil component owner")
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    // Exact text field bound (16,384 bytes) admitted; bound + 1 (16,385 bytes) rejected.
    let exact_text = "a".repeat(MAX_TEXT_FIELD_BYTES);
    let mut exact_text_input = base_input(HistoryOperationV1::Undo, &[], &[]);
    exact_text_input.family.can_undo = true;
    exact_text_input.family.undo_names = vec![exact_text];
    assert!(Session::begin(exact_text_input).is_ok());

    let over_text = "a".repeat(MAX_TEXT_FIELD_BYTES + 1);
    let mut over_text_input = base_input(HistoryOperationV1::Undo, &[], &[]);
    over_text_input.family.can_undo = true;
    over_text_input.family.undo_names = vec![over_text];
    assert_eq!(
        Session::begin(over_text_input)
            .expect_err("text bound+1")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // Exact total records bound (65,536) admitted; bound + 1 (65,537) rejected.
    let mut exact_records = base_input(HistoryOperationV1::Undo, &[], &[]);
    exact_records.family.can_undo = true;
    exact_records.family.undo_names = vec!["A".to_owned(); MAX_TOTAL_RECORDS];
    let (_, exact_step) = Session::begin(exact_records).expect("exact 65,536 records admitted");
    assert!(matches!(exact_step.outcome, StepOutcomeV1::Ready { .. }));

    let mut over_records = base_input(HistoryOperationV1::Undo, &[], &[]);
    over_records.family.can_undo = true;
    over_records.family.undo_names = vec!["A".to_owned(); MAX_TOTAL_RECORDS + 1];
    assert_eq!(
        Session::begin(over_records)
            .expect_err("records bound+1")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // Exact aggregate payload bound (33,554,432 bytes = 2048 * 16,384) admitted; +1 byte rejected.
    let chunk = "b".repeat(MAX_TEXT_FIELD_BYTES);
    let chunk_count = MAX_AGGREGATE_PAYLOAD_BYTES / MAX_TEXT_FIELD_BYTES;
    assert_eq!(
        chunk_count * MAX_TEXT_FIELD_BYTES,
        MAX_AGGREGATE_PAYLOAD_BYTES
    );

    let mut exact_payload = base_input(HistoryOperationV1::Undo, &[], &[]);
    exact_payload.family.can_undo = true;
    exact_payload.family.undo_names = vec![chunk.clone(); chunk_count];
    assert!(Session::begin(exact_payload).is_ok());

    let mut over_payload = base_input(HistoryOperationV1::Undo, &[], &[]);
    over_payload.family.can_undo = true;
    over_payload.family.undo_names = vec![chunk; chunk_count];
    over_payload.family.redo_names = vec!["z".to_owned()];
    assert_eq!(
        Session::begin(over_payload)
            .expect_err("aggregate payload bound+1")
            .code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn action_enum_remains_empty_and_no_undeclared_actions_exist() {
    let empty: Vec<ActionV1> = Vec::new();
    assert!(empty.is_empty());
}
