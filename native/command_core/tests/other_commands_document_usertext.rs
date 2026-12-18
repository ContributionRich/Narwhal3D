//! Integration tests for `other_commands::document_usertext::v1` (#724).
//!
//! Exercises the real callable `v1::Session` producer across Set, Remove (`""`),
//! unchanged no-ops, period-prefixed keys, empty set-key refusal, Get named vs all-keys
//! query, V1 schema/correlation/service-reply controls, resource bounds, non-finite
//! rejection, and independent concurrent sessions.

use narwhal_command_core::other_commands::document_usertext::v1::{
    ActionV1, CPlaneFrameV1, ComponentKindV1, ComponentRefV1, CorrelationV1, DocumentTextActionV1,
    DocumentTextOperationV1, ErrorCodeV1, ErrorV1, EventV1, EventValueV1, FamilyEventV1,
    FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1, FamilyPlanV1, FamilyPromptV1,
    FamilyServiceKindV1, FamilyServiceRequestV1, FamilyServiceResultV1, HistoryIntentV1, InputV1,
    OperandRefV1, ParsedInputV1, PlanV1, ServiceCorrelationV1, ServiceReplyV1, Session,
    StepOutcomeV1, TextEntryV1, GET_KEY_PROMPT, MAX_AGGREGATE_PAYLOAD_BYTES, MAX_TEXT_FIELD_BYTES,
    MAX_TOTAL_RECORDS, MSG_GET_EMPTY_TABLE, MSG_SET_KEY_REQUIRED, REMOVE_VALUE_MARKER,
    SCHEMA_VERSION_V1, SET_KEY_PROMPT, SET_VALUE_PROMPT,
};

const DOC_D: [u8; 16] = [17; 16];
const DOC_OTHER: [u8; 16] = [99; 16];
const SESSION_S: u64 = 41;
const SESSION_OTHER: u64 = 42;
const REV_R: u64 = 7;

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

fn entry(key: &str, value: &str) -> TextEntryV1 {
    TextEntryV1 {
        key: key.to_owned(),
        value: value.to_owned(),
    }
}

fn base_input(operation: DocumentTextOperationV1, existing_entries: Vec<TextEntryV1>) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation,
            existing_entries,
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

fn query_reply(request_id: u64, service_request_id: u64, entries: Vec<TextEntryV1>) -> EventV1 {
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
                kind: FamilyServiceKindV1::QueryDocumentText,
            },
            result: FamilyServiceResultV1::DocumentTextRows { entries },
        }),
    }
}

#[test]
fn set_period_prefixed_key_and_same_value_noop() {
    let (mut session, begin_step) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin set");
    assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
    assert!(!session.is_closed());
    assert!(session.pending_service_request().is_none());
    match begin_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DocumentTextKey { text },
            diagnostic,
            actions,
        } => {
            assert_eq!(text, SET_KEY_PROMPT);
            assert!(diagnostic.is_none());
            assert_eq!(actions, vec![ActionV1::EnterKey, ActionV1::Cancel]);
        }
        other => panic!("expected SetDocumentUserText key prompt, got {other:?}"),
    }

    let step2 = session
        .feed(parsed_event(2, ParsedInputV1::Text(".hidden".to_owned())))
        .expect("feed key");
    assert_eq!(step2.schema_version, SCHEMA_VERSION_V1);
    match step2.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DocumentTextValue { key, text },
            diagnostic,
            actions,
        } => {
            assert_eq!(key, ".hidden");
            assert_eq!(text, SET_VALUE_PROMPT);
            assert!(diagnostic.is_none());
            assert_eq!(actions, vec![ActionV1::EnterValue, ActionV1::Cancel]);
        }
        other => panic!("expected SetDocumentUserText value prompt, got {other:?}"),
    }

    let step3 = session
        .feed(parsed_event(3, ParsedInputV1::Text("v".to_owned())))
        .expect("feed value");
    assert!(session.is_closed());
    let plan = match step3.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(plan.correlation, corr(SESSION_S, 3, DOC_D, REV_R));
    assert!(plan.expected_operands.is_empty());
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        plan.family,
        FamilyPlanV1::DocumentText {
            action: DocumentTextActionV1::Set {
                key: ".hidden".to_owned(),
                value: "v".to_owned(),
            },
            expected_old: None,
        }
    );
    assert!(plan.validate().is_ok());
    assert_eq!(
        session
            .feed(parsed_event(4, ParsedInputV1::Enter))
            .expect_err("closed session must reject further feed")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // Setting the exact same existing value produces NoChange.
    let (mut noop_session, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        vec![entry(".hidden", "v"), entry("Project", "alpha")],
    ))
    .expect("begin noop set");
    noop_session
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyEventV1::Key(".hidden".to_owned())),
        ))
        .expect("feed key");
    let noop_step = noop_session
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyEventV1::Value("v".to_owned())),
        ))
        .expect("feed same value");
    assert!(noop_session.is_closed());
    match noop_step.outcome {
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::UnchangedKey { key, message },
        } => {
            assert_eq!(key, ".hidden");
            assert_eq!(message, "SetDocumentUserText: \".hidden\" is unchanged");
        }
        other => panic!("expected NoChange for identical value, got {other:?}"),
    }

    // ASCII case-variant no-op against snapshot keeps existing table semantics.
    let (mut case_noop, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        vec![entry("Project", "alpha")],
    ))
    .expect("begin case noop");
    case_noop
        .feed(parsed_event(2, ParsedInputV1::Text("project".to_owned())))
        .expect("feed case key");
    let case_step = case_noop
        .feed(parsed_event(3, ParsedInputV1::Text("alpha".to_owned())))
        .expect("feed same value");
    assert!(matches!(
        case_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::UnchangedKey { .. }
        }
    ));

    // Updating an existing key records expected_old.
    let (mut update_session, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        vec![entry(".hidden", "v")],
    ))
    .expect("begin update");
    update_session
        .feed(parsed_event(2, ParsedInputV1::Text(".hidden".to_owned())))
        .expect("feed key");
    let update_step = update_session
        .feed(parsed_event(3, ParsedInputV1::Text("v2".to_owned())))
        .expect("feed new value");
    match update_step.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::DocumentText {
                    action: DocumentTextActionV1::Set {
                        key: ".hidden".to_owned(),
                        value: "v2".to_owned(),
                    },
                    expected_old: Some("v".to_owned()),
                }
            );
            assert!(plan.validate().is_ok());
        }
        other => panic!("expected Ready plan on update, got {other:?}"),
    }
}

#[test]
fn set_literal_two_quotes_requests_remove_not_set_empty() {
    // Literal "" via Text requests Remove, never Set(empty).
    let (mut session, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        vec![entry(".hidden", "v"), entry("Keep", "1")],
    ))
    .expect("begin remove");
    session
        .feed(parsed_event(2, ParsedInputV1::Text(".hidden".to_owned())))
        .expect("feed key");
    let step = session
        .feed(parsed_event(
            3,
            ParsedInputV1::Text(REMOVE_VALUE_MARKER.to_owned()),
        ))
        .expect("feed literal two quotes");
    assert!(session.is_closed());
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Remove plan, got {other:?}"),
    };
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.family,
        FamilyPlanV1::DocumentText {
            action: DocumentTextActionV1::Remove {
                key: ".hidden".to_owned(),
            },
            expected_old: Some("v".to_owned()),
        }
    );
    assert!(plan.validate().is_ok());

    // Padded literal "" via both Text and FamilyEventV1::Value requests Remove.
    for padded_remove in [
        ParsedInputV1::Text("  \"\"  ".to_owned()),
        ParsedInputV1::Family(FamilyEventV1::Value("  \"\"  ".to_owned())),
    ] {
        let (mut padded_sess, _) = Session::begin(base_input(
            DocumentTextOperationV1::SetDocumentUserText,
            vec![entry(".hidden", "v")],
        ))
        .expect("begin padded remove");
        padded_sess
            .feed(parsed_event(2, ParsedInputV1::Text(".hidden".to_owned())))
            .expect("feed key");
        let padded_step = padded_sess
            .feed(parsed_event(3, padded_remove))
            .expect("feed padded remove");
        assert!(matches!(
            padded_step.outcome,
            StepOutcomeV1::Ready {
                plan: PlanV1 {
                    family: FamilyPlanV1::DocumentText {
                        action: DocumentTextActionV1::Remove { .. },
                        ..
                    },
                    ..
                }
            }
        ));
    }

    // Literal "" via FamilyEventV1::Value also requests Remove.
    let (mut family_remove, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        vec![entry("Keep", "1")],
    ))
    .expect("begin family remove");
    family_remove
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyEventV1::Key("keep".to_owned())),
        ))
        .expect("feed key");
    let family_step = family_remove
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyEventV1::Value("\"\"".to_owned())),
        ))
        .expect("feed two quotes");
    match family_step.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::DocumentText {
                    action: DocumentTextActionV1::Remove {
                        key: "keep".to_owned(),
                    },
                    expected_old: Some("1".to_owned()),
                }
            );
        }
        other => panic!("expected Remove plan via FamilyEventV1::Value, got {other:?}"),
    }

    // Removing a missing key produces NoChange without a plan.
    let (mut missing_remove, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        vec![entry("Keep", "1")],
    ))
    .expect("begin missing remove");
    missing_remove
        .feed(parsed_event(2, ParsedInputV1::Text("Missing".to_owned())))
        .expect("feed key");
    let missing_step = missing_remove
        .feed(parsed_event(3, ParsedInputV1::Text("\"\"".to_owned())))
        .expect("feed two quotes");
    assert!(missing_remove.is_closed());
    assert!(matches!(
        missing_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::MissingRemoveKey { .. }
        }
    ));

    // Empty command input at key or value step cancels (distinct from literal two quotes).
    for empty_value in [
        ParsedInputV1::Enter,
        ParsedInputV1::Text(String::new()),
        ParsedInputV1::Text("   ".to_owned()),
        ParsedInputV1::Family(FamilyEventV1::Value(String::new())),
    ] {
        let (mut cancel_val, _) = Session::begin(base_input(
            DocumentTextOperationV1::SetDocumentUserText,
            Vec::new(),
        ))
        .expect("begin");
        cancel_val
            .feed(parsed_event(2, ParsedInputV1::Text("K".to_owned())))
            .expect("feed key");
        let res = cancel_val
            .feed(parsed_event(3, empty_value))
            .expect("empty value");
        assert!(cancel_val.is_closed());
        assert_eq!(res.outcome, StepOutcomeV1::Cancelled);
    }
}

#[test]
fn empty_set_key_refuses_with_empty_set_key_error() {
    for raw_key in ["", "   \t "] {
        let (mut session, _) = Session::begin(base_input(
            DocumentTextOperationV1::SetDocumentUserText,
            Vec::new(),
        ))
        .expect("begin set");
        let step = session
            .feed(parsed_event(
                2,
                ParsedInputV1::Family(FamilyEventV1::Key(raw_key.to_owned())),
            ))
            .expect("empty key refusal");
        assert!(session.is_closed());
        match step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.schema_version, SCHEMA_VERSION_V1);
                assert_eq!(error.code, ErrorCodeV1::EmptySetKey);
                assert_eq!(error.field, FamilyFieldV1::Key);
                assert_eq!(error.diagnostic, MSG_SET_KEY_REQUIRED);
                assert!(!error.retryable);
            }
            other => panic!("expected terminal EmptySetKey refusal, got {other:?}"),
        }
        assert_eq!(
            session
                .feed(parsed_event(3, ParsedInputV1::Text("v".to_owned())))
                .expect_err("closed after EmptySetKey")
                .code,
            ErrorCodeV1::AlreadyComplete
        );
    }
}

#[test]
fn get_enter_and_empty_key_query_all_including_hidden_and_named_query_exact() {
    // Enter, EnterQueryAll, Text(""), and Key("") all request QueryDocumentText { key: None }.
    for trigger in [
        ParsedInputV1::Enter,
        ParsedInputV1::Family(FamilyEventV1::EnterQueryAll),
        ParsedInputV1::Text(String::new()),
        ParsedInputV1::Text("   ".to_owned()),
        ParsedInputV1::Family(FamilyEventV1::Key(String::new())),
    ] {
        let (mut session, begin_step) = Session::begin(base_input(
            DocumentTextOperationV1::GetDocumentUserText,
            Vec::new(),
        ))
        .expect("begin get");
        match begin_step.outcome {
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::QueryDocumentTextKey { text },
                diagnostic,
                actions,
            } => {
                assert_eq!(text, GET_KEY_PROMPT);
                assert!(diagnostic.is_none());
                assert_eq!(
                    actions,
                    vec![
                        ActionV1::EnterKey,
                        ActionV1::EnterQueryAll,
                        ActionV1::Cancel
                    ]
                );
            }
            other => panic!("expected GetDocumentUserText prompt, got {other:?}"),
        }

        let step2 = session
            .feed(parsed_event(2, trigger))
            .expect("trigger query all");
        assert!(!session.is_closed());
        let pending = match step2.outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService, got {other:?}"),
        };
        assert_eq!(pending.schema_version, SCHEMA_VERSION_V1);
        assert_eq!(pending.correlation.session_id, SESSION_S);
        assert_eq!(pending.correlation.service_request_id, 1);
        assert_eq!(pending.correlation.document_id, DOC_D);
        assert_eq!(pending.correlation.base_revision, REV_R);
        assert_eq!(
            pending.correlation.kind,
            FamilyServiceKindV1::QueryDocumentText
        );
        assert_eq!(
            pending.request,
            FamilyServiceRequestV1::QueryDocumentText { key: None }
        );
        assert_eq!(session.pending_service_request(), Some(&pending));

        let step3 = session
            .feed(query_reply(
                3,
                1,
                vec![entry(".hidden", "v"), entry("Project", "alpha")],
            ))
            .expect("deliver all-keys rows");
        assert!(session.is_closed());
        assert!(session.pending_service_request().is_none());
        let plan = match step3.outcome {
            StepOutcomeV1::Ready { plan } => plan,
            other => panic!("expected Ready QueryAll plan, got {other:?}"),
        };
        assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
        assert!(plan.consume_ids.is_empty());
        assert_eq!(
            plan.family,
            FamilyPlanV1::DocumentText {
                action: DocumentTextActionV1::QueryAll,
                expected_old: None,
            }
        );
        assert!(plan.validate().is_ok());
    }

    // Empty table on QueryAll yields NoChange with exact message and no plan.
    let (mut empty_get, _) = Session::begin(base_input(
        DocumentTextOperationV1::GetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin empty get");
    empty_get
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("enter query all");
    let empty_reply = empty_get
        .feed(query_reply(3, 1, Vec::new()))
        .expect("empty rows");
    assert!(empty_get.is_closed());
    match empty_reply.outcome {
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoUserText { message },
        } => {
            assert_eq!(message, MSG_GET_EMPTY_TABLE);
        }
        other => panic!("expected NoChange NoUserText, got {other:?}"),
    }

    // Named query "k" requests only "k" and requires exact key match.
    let (mut named_get, _) = Session::begin(base_input(
        DocumentTextOperationV1::GetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin named get");
    let req_step = named_get
        .feed(parsed_event(2, ParsedInputV1::Text("k".to_owned())))
        .expect("feed named key");
    match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(
                request.request,
                FamilyServiceRequestV1::QueryDocumentText {
                    key: Some("k".to_owned())
                }
            );
        }
        other => panic!("expected QueryDocumentText for k, got {other:?}"),
    }
    let found_step = named_get
        .feed(query_reply(3, 1, vec![entry("k", "val")]))
        .expect("named key reply");
    assert!(named_get.is_closed());
    match found_step.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
            assert_eq!(
                plan.family,
                FamilyPlanV1::DocumentText {
                    action: DocumentTextActionV1::QueryOne {
                        key: "k".to_owned()
                    },
                    expected_old: Some("val".to_owned()),
                }
            );
            assert!(plan.validate().is_ok());
        }
        other => panic!("expected Ready QueryOne plan, got {other:?}"),
    }

    // Case-mismatched reply for named Get refuses with MissingTextKey (exact lookup).
    let (mut exact_miss, _) = Session::begin(base_input(
        DocumentTextOperationV1::GetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin exact miss");
    exact_miss
        .feed(parsed_event(2, ParsedInputV1::Text("k".to_owned())))
        .expect("feed k");
    let miss_step = exact_miss
        .feed(query_reply(3, 1, vec![entry("K", "val")]))
        .expect("miss reply");
    assert!(exact_miss.is_closed());
    match miss_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::MissingTextKey);
            assert_eq!(error.diagnostic, "GetDocumentUserText: k not found");
        }
        other => panic!("expected MissingTextKey refusal, got {other:?}"),
    }
}

#[test]
fn two_independent_sessions_cancellation_and_invalid_input_retry() {
    let (mut s1, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        vec![entry("A", "1")],
    ))
    .expect("begin s1");
    let (mut s2, _) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_OTHER, 1, DOC_OTHER, 9),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: DocumentTextOperationV1::GetDocumentUserText,
            existing_entries: Vec::new(),
        },
    })
    .expect("begin s2");

    // Invalid input at SetKey keeps s1 at SetKey prompt and increments watermark; s2 unaffected.
    let retry1 = s1
        .feed(parsed_event(2, ParsedInputV1::Point([1.0, 2.0, 3.0])))
        .expect("invalid point at SetKey");
    assert_eq!(s1.last_request_id(), 2);
    assert_eq!(s2.last_request_id(), 1);
    match retry1.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DocumentTextKey { text },
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(text, SET_KEY_PROMPT);
            assert_eq!(diag.code, ErrorCodeV1::UnsupportedRoute);
            assert!(diag.retryable);
        }
        other => panic!("expected retryable SetKey diagnostic, got {other:?}"),
    }

    // Invalid input at GetKey (Value) keeps s2 at GetKey prompt.
    let retry2 = s2
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_OTHER, 2, DOC_OTHER, 9),
            value: EventValueV1::Parsed(ParsedInputV1::Family(FamilyEventV1::Value(
                "v".to_owned(),
            ))),
        })
        .expect("invalid value at GetKey");
    assert!(matches!(
        retry2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::QueryDocumentTextKey { .. },
            diagnostic: Some(ErrorV1 {
                retryable: true,
                ..
            }),
            ..
        }
    ));

    // Advance s1 to SetValue, then retry an invalid input (Key) at SetValue.
    s1.feed(parsed_event(3, ParsedInputV1::Text("B".to_owned())))
        .expect("valid key B");
    let retry3 = s1
        .feed(parsed_event(
            4,
            ParsedInputV1::Family(FamilyEventV1::Key("ignored".to_owned())),
        ))
        .expect("invalid Key event at SetValue");
    match retry3.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DocumentTextValue { key, text },
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(key, "B");
            assert_eq!(text, SET_VALUE_PROMPT);
            assert!(diag.retryable);
        }
        other => panic!("expected retryable SetValue diagnostic, got {other:?}"),
    }

    // Complete s1 after retry.
    let done1 = s1
        .feed(parsed_event(5, ParsedInputV1::Text("two".to_owned())))
        .expect("valid value after retry");
    assert!(s1.is_closed());
    assert!(matches!(done1.outcome, StepOutcomeV1::Ready { .. }));

    // Complete s2 via named query independently.
    let req2 = s2
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_OTHER, 3, DOC_OTHER, 9),
            value: EventValueV1::Parsed(ParsedInputV1::Text(".hidden".to_owned())),
        })
        .expect("s2 key");
    assert!(matches!(req2.outcome, StepOutcomeV1::AwaitService { .. }));
    let done2 = s2
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_OTHER, 4, DOC_OTHER, 9),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_OTHER,
                    service_request_id: 1,
                    document_id: DOC_OTHER,
                    base_revision: 9,
                    kind: FamilyServiceKindV1::QueryDocumentText,
                },
                result: FamilyServiceResultV1::DocumentTextRows {
                    entries: vec![entry(".hidden", "secret")],
                },
            }),
        })
        .expect("s2 reply");
    assert!(s2.is_closed());
    match done2.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::DocumentText {
                    action: DocumentTextActionV1::QueryOne {
                        key: ".hidden".to_owned()
                    },
                    expected_old: Some("secret".to_owned()),
                }
            );
        }
        other => panic!("expected s2 Ready plan, got {other:?}"),
    }

    // Cancel in all 4 live phases and verify NamedRefusal closes Get cleanly.
    let (mut c_set_key, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin");
    assert_eq!(
        c_set_key
            .feed(parsed_event(2, ParsedInputV1::Cancel))
            .expect("cancel SetKey")
            .outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(c_set_key.is_closed());

    let (mut c_set_val, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin");
    c_set_val
        .feed(parsed_event(2, ParsedInputV1::Text("k".to_owned())))
        .expect("key");
    assert_eq!(
        c_set_val
            .feed(parsed_event(3, ParsedInputV1::Cancel))
            .expect("cancel SetValue")
            .outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(c_set_val.is_closed());

    let (mut c_get_key, _) = Session::begin(base_input(
        DocumentTextOperationV1::GetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin");
    assert_eq!(
        c_get_key
            .feed(parsed_event(2, ParsedInputV1::Cancel))
            .expect("cancel GetKey")
            .outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(c_get_key.is_closed());

    let (mut c_get_svc, _) = Session::begin(base_input(
        DocumentTextOperationV1::GetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin");
    c_get_svc
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("enter");
    assert_eq!(
        c_get_svc
            .feed(parsed_event(3, ParsedInputV1::Cancel))
            .expect("cancel AwaitQueryService")
            .outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(c_get_svc.is_closed());

    // Service NamedRefusal ends session terminally with no Plan.
    let (mut refused_get, _) = Session::begin(base_input(
        DocumentTextOperationV1::GetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin");
    refused_get
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("enter");
    let refusal = refused_get
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 3, DOC_D, REV_R),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_S,
                    service_request_id: 1,
                    document_id: DOC_D,
                    base_revision: REV_R,
                    kind: FamilyServiceKindV1::QueryDocumentText,
                },
                result: FamilyServiceResultV1::NamedRefusal {
                    error: ErrorV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        code: ErrorCodeV1::UnsupportedRoute,
                        correlation: Some(corr(SESSION_S, 3, DOC_D, REV_R)),
                        field: FamilyFieldV1::ServiceReply,
                        diagnostic: "metadata owner unavailable".to_owned(),
                        retryable: false,
                    },
                },
            }),
        })
        .expect("named refusal");
    assert!(refused_get.is_closed());
    match refusal.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.diagnostic, "metadata owner unavailable");
        }
        other => panic!("expected terminal Refused, got {other:?}"),
    }
}

#[test]
fn v1_contract_controls_begin_feed_service_correlation_and_plan_validate() {
    // begin with schema_version=2 returns UnsupportedVersion and no Session.
    let mut bad_begin = base_input(DocumentTextOperationV1::SetDocumentUserText, Vec::new());
    bad_begin.schema_version = 2;
    assert_eq!(
        Session::begin(bad_begin)
            .expect_err("schema_version=2")
            .code,
        ErrorCodeV1::UnsupportedVersion
    );

    // begin identity, request_id=2, and non-empty operands rejections.
    let mut zero_sid = base_input(DocumentTextOperationV1::SetDocumentUserText, Vec::new());
    zero_sid.correlation.session_id = 0;
    assert_eq!(
        Session::begin(zero_sid).expect_err("zero session").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nil_doc = base_input(DocumentTextOperationV1::SetDocumentUserText, Vec::new());
    nil_doc.correlation.document_id = [0u8; 16];
    assert_eq!(
        Session::begin(nil_doc).expect_err("nil doc").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut req2 = base_input(DocumentTextOperationV1::SetDocumentUserText, Vec::new());
    req2.correlation.request_id = 2;
    assert_eq!(
        Session::begin(req2).expect_err("begin request != 1").code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let mut with_operands = base_input(DocumentTextOperationV1::SetDocumentUserText, Vec::new());
    with_operands.operands.push(OperandRefV1 {
        object_id: [1u8; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [2u8; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 1,
        }),
    });
    assert_eq!(
        Session::begin(with_operands)
            .expect_err("no object selection")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    // Live no-service phase controls (SetKey): rejected events preserve watermark & state.
    let (mut set_session, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin set");

    let mut ev_v2 = parsed_event(2, ParsedInputV1::Text("k".to_owned()));
    ev_v2.schema_version = 2;
    assert_eq!(
        set_session.feed(ev_v2).expect_err("event v2").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(set_session.last_request_id(), 1);

    let mut ev_wrong_session = parsed_event(2, ParsedInputV1::Text("k".to_owned()));
    ev_wrong_session.correlation.session_id = 999;
    assert_eq!(
        set_session
            .feed(ev_wrong_session)
            .expect_err("wrong session")
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut ev_wrong_doc = parsed_event(2, ParsedInputV1::Text("k".to_owned()));
    ev_wrong_doc.correlation.document_id = DOC_OTHER;
    assert_eq!(
        set_session.feed(ev_wrong_doc).expect_err("wrong doc").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut ev_stale_rev = parsed_event(2, ParsedInputV1::Text("k".to_owned()));
    ev_stale_rev.correlation.document_revision = REV_R + 1;
    assert_eq!(
        set_session.feed(ev_stale_rev).expect_err("stale rev").code,
        ErrorCodeV1::StaleRevision
    );

    assert_eq!(
        set_session
            .feed(parsed_event(1, ParsedInputV1::Text("k".to_owned())))
            .expect_err("duplicate req 1")
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        set_session
            .feed(parsed_event(3, ParsedInputV1::Text("k".to_owned())))
            .expect_err("out-of-order req 3")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );

    // Unsolicited service reply during live no-service phase returns UnexpectedService.
    assert_eq!(
        set_session
            .feed(query_reply(2, 1, Vec::new()))
            .expect_err("unsolicited service in SetKey")
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(set_session.last_request_id(), 1);

    // Corrected version-1 event at request_id=2 still succeeds.
    assert!(set_session
        .feed(parsed_event(2, ParsedInputV1::Text("k".to_owned())))
        .is_ok());
    assert_eq!(set_session.last_request_id(), 2);

    // Unsolicited service reply during SetValue also returns UnexpectedService.
    assert_eq!(
        set_session
            .feed(query_reply(3, 1, Vec::new()))
            .expect_err("unsolicited service in SetValue")
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(set_session.last_request_id(), 2);

    // Pending service request controls in GetDocumentUserText.
    let (mut get_session, _) = Session::begin(base_input(
        DocumentTextOperationV1::GetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin get");

    // Unsolicited service reply in GetKey (before service request) -> UnexpectedService.
    assert_eq!(
        get_session
            .feed(query_reply(2, 1, Vec::new()))
            .expect_err("unsolicited service in GetKey")
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(get_session.last_request_id(), 1);

    // Enter query all -> pending Q=1.
    let req_step = get_session
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("issue service request");
    assert!(matches!(
        req_step.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));

    // Non-cancel parsed event while awaiting service -> OutOfOrderRequest.
    assert_eq!(
        get_session
            .feed(parsed_event(3, ParsedInputV1::Text("late".to_owned())))
            .expect_err("parsed while awaiting service")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );

    // Service reply version 2 -> UnsupportedVersion.
    let mut r_v2 = query_reply(3, 1, vec![entry("a", "b")]);
    if let EventValueV1::ServiceReply(ref mut sr) = r_v2.value {
        sr.schema_version = 2;
    }
    assert_eq!(
        get_session.feed(r_v2).expect_err("reply v2").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Nested refusal error schema_version 2 -> UnsupportedVersion.
    let r_refusal_v2 = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: 1,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::QueryDocumentText,
            },
            result: FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: 2,
                    code: ErrorCodeV1::UnsupportedRoute,
                    correlation: None,
                    field: FamilyFieldV1::ServiceReply,
                    diagnostic: "bad nested version".to_owned(),
                    retryable: false,
                },
            },
        }),
    };
    assert_eq!(
        get_session
            .feed(r_refusal_v2)
            .expect_err("refusal error v2")
            .code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Nested refusal error correlation for another session -> ReplyMismatch before closing.
    let r_refusal_other_sess = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: 1,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::QueryDocumentText,
            },
            result: FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    code: ErrorCodeV1::UnsupportedRoute,
                    correlation: Some(corr(SESSION_OTHER, 3, DOC_D, REV_R)),
                    field: FamilyFieldV1::ServiceReply,
                    diagnostic: "other session correlation".to_owned(),
                    retryable: false,
                },
            },
        }),
    };
    assert_eq!(
        get_session
            .feed(r_refusal_other_sess)
            .expect_err("nested refusal wrong session")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert!(!get_session.is_closed());

    // Wrong Q, wrong session, wrong doc, wrong revision, wrong kind all refused before use.
    assert_eq!(
        get_session
            .feed(query_reply(3, 2, vec![entry("a", "b")]))
            .expect_err("wrong Q")
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut r_wrong_sess = query_reply(3, 1, vec![entry("a", "b")]);
    if let EventValueV1::ServiceReply(ref mut sr) = r_wrong_sess.value {
        sr.correlation.session_id = SESSION_OTHER;
    }
    assert_eq!(
        get_session
            .feed(r_wrong_sess)
            .expect_err("wrong reply session")
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut r_wrong_doc = query_reply(3, 1, vec![entry("a", "b")]);
    if let EventValueV1::ServiceReply(ref mut sr) = r_wrong_doc.value {
        sr.correlation.document_id = DOC_OTHER;
    }
    assert_eq!(
        get_session
            .feed(r_wrong_doc)
            .expect_err("wrong reply doc")
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut r_wrong_rev = query_reply(3, 1, vec![entry("a", "b")]);
    if let EventValueV1::ServiceReply(ref mut sr) = r_wrong_rev.value {
        sr.correlation.base_revision = REV_R - 1;
    }
    assert_eq!(
        get_session
            .feed(r_wrong_rev)
            .expect_err("wrong reply base_revision")
            .code,
        ErrorCodeV1::StaleRevision
    );

    let mut r_wrong_kind = query_reply(3, 1, vec![entry("a", "b")]);
    if let EventValueV1::ServiceReply(ref mut sr) = r_wrong_kind.value {
        sr.correlation.kind = FamilyServiceKindV1::UnexpectedKindControl;
    }
    assert_eq!(
        get_session
            .feed(r_wrong_kind)
            .expect_err("wrong reply kind")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(get_session.last_request_id(), 2);
    assert!(get_session.pending_service_request().is_some());

    // Corrected V1 reply at request_id=3 succeeds once.
    let ok_step = get_session
        .feed(query_reply(3, 1, vec![entry("a", "b")]))
        .expect("corrected reply");
    assert!(get_session.is_closed());
    let plan = match ok_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);

    // Duplicate reply cannot emit a second plan; closed session always returns AlreadyComplete.
    assert_eq!(
        get_session
            .feed(query_reply(4, 1, vec![entry("a", "b")]))
            .expect_err("duplicate after close")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
    let mut closed_v2 = query_reply(4, 1, Vec::new());
    closed_v2.schema_version = 2;
    assert_eq!(
        get_session
            .feed(closed_v2)
            .expect_err("closed checked before version")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // PlanV1::validate checks schema_version=2 and family invariants.
    let mut bad_plan = plan.clone();
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().expect_err("plan v2").code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut bad_query_history = plan.clone();
    bad_query_history.history_intent = HistoryIntentV1::ExistingSingleRecordOnApply;
    assert_eq!(
        bad_query_history
            .validate()
            .expect_err("query cannot create history")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_set_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::DocumentText {
            action: DocumentTextActionV1::Set {
                key: "k".to_owned(),
                value: "\"\"".to_owned(),
            },
            expected_old: None,
        },
    };
    assert_eq!(
        bad_set_plan
            .validate()
            .expect_err("Set cannot hold removal marker")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );
    bad_set_plan.family = FamilyPlanV1::DocumentText {
        action: DocumentTextActionV1::Remove {
            key: "k".to_owned(),
        },
        expected_old: None,
    };
    assert_eq!(
        bad_set_plan
            .validate()
            .expect_err("Remove requires expected_old")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );
}

#[test]
fn resource_bounds_exact_admission_and_bound_plus_one_rejection_and_non_finite() {
    // 1. Exact MAX_TOTAL_RECORDS (65,536) admitted, bound+1 (65,537) rejected.
    let exact_records: Vec<TextEntryV1> = (0..MAX_TOTAL_RECORDS)
        .map(|i| entry(&format!("k{i}"), "v"))
        .collect();
    let (session_max, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        exact_records.clone(),
    ))
    .expect("exact MAX_TOTAL_RECORDS admitted");
    assert!(!session_max.is_closed());

    let mut over_records = exact_records;
    over_records.push(entry("extra", "v"));
    assert_eq!(
        Session::begin(base_input(
            DocumentTextOperationV1::SetDocumentUserText,
            over_records
        ))
        .expect_err("MAX_TOTAL_RECORDS + 1 rejected")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // 2. Exact MAX_TEXT_FIELD_BYTES (16,384) admitted, 16,385 rejected.
    let exact_text = "x".repeat(MAX_TEXT_FIELD_BYTES);
    let over_text = "x".repeat(MAX_TEXT_FIELD_BYTES + 1);
    let (mut text_session, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        vec![entry(&exact_text, &exact_text)],
    ))
    .expect("exact text field bytes admitted");
    assert_eq!(
        text_session
            .feed(parsed_event(2, ParsedInputV1::Text(over_text)))
            .expect_err("MAX_TEXT_FIELD_BYTES + 1 rejected")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(text_session.last_request_id(), 1);
    assert!(text_session
        .feed(parsed_event(2, ParsedInputV1::Text(exact_text.clone())))
        .is_ok());
    // 16,384-byte key NoChange message stays within MAX_TEXT_FIELD_BYTES while keeping full key.
    let long_noop = text_session
        .feed(parsed_event(3, ParsedInputV1::Text(exact_text.clone())))
        .expect("long key noop");
    match long_noop.outcome {
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::UnchangedKey { key, message },
        } => {
            assert_eq!(key.len(), MAX_TEXT_FIELD_BYTES);
            assert!(message.len() <= MAX_TEXT_FIELD_BYTES);
        }
        other => panic!("expected NoChange for max-length unchanged key, got {other:?}"),
    }

    // 16,384-byte missing key diagnostic stays within MAX_TEXT_FIELD_BYTES.
    let (mut long_get, _) = Session::begin(base_input(
        DocumentTextOperationV1::GetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin long get");
    long_get
        .feed(parsed_event(2, ParsedInputV1::Text(exact_text)))
        .expect("feed long key");
    let long_miss = long_get
        .feed(query_reply(3, 1, Vec::new()))
        .expect("long miss");
    match long_miss.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::MissingTextKey);
            assert!(error.diagnostic.len() <= MAX_TEXT_FIELD_BYTES);
        }
        other => panic!("expected MissingTextKey refusal, got {other:?}"),
    }

    // 3. Exact MAX_AGGREGATE_PAYLOAD_BYTES (33,554,432) admitted, +1 byte rejected.
    // 1,024 entries * (16,384 key + 16,384 value) = 33,554,432 bytes exact.
    let row_key = "k".repeat(MAX_TEXT_FIELD_BYTES);
    let row_val = "v".repeat(MAX_TEXT_FIELD_BYTES);
    let exact_payload: Vec<TextEntryV1> = (0..1024).map(|_| entry(&row_key, &row_val)).collect();
    assert_eq!(
        exact_payload
            .iter()
            .map(|e| e.key.len() + e.value.len())
            .sum::<usize>(),
        MAX_AGGREGATE_PAYLOAD_BYTES
    );

    let (mut get_payload, _) = Session::begin(base_input(
        DocumentTextOperationV1::GetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin get");
    get_payload
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("enter");

    let mut over_payload = exact_payload.clone();
    over_payload.push(entry("a", ""));
    assert_eq!(
        get_payload
            .feed(query_reply(3, 1, over_payload))
            .expect_err("MAX_AGGREGATE_PAYLOAD_BYTES + 1 rejected")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(get_payload.last_request_id(), 2);

    let exact_reply_step = get_payload
        .feed(query_reply(3, 1, exact_payload))
        .expect("exact MAX_AGGREGATE_PAYLOAD_BYTES admitted");
    assert!(matches!(
        exact_reply_step.outcome,
        StepOutcomeV1::Ready { .. }
    ));

    // 4. Non-finite CPlaneFrameV1 and Point/Scalar rejection.
    let mut nan_frame_input = base_input(DocumentTextOperationV1::SetDocumentUserText, Vec::new());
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

    let (mut nonfinite_sess, _) = Session::begin(base_input(
        DocumentTextOperationV1::SetDocumentUserText,
        Vec::new(),
    ))
    .expect("begin");
    assert_eq!(
        nonfinite_sess
            .feed(parsed_event(
                2,
                ParsedInputV1::Point([0.0, f64::INFINITY, 0.0])
            ))
            .expect_err("inf point")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        nonfinite_sess
            .feed(parsed_event(2, ParsedInputV1::Scalar(f64::NAN)))
            .expect_err("NaN scalar")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(nonfinite_sess.last_request_id(), 1);
}
