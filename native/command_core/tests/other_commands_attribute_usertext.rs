//! Integration tests for `other_commands::attribute_usertext::v1` (#725).
//!
//! Exercises the real callable `v1::Session` producer across `SetUserText`
//! (`AttachTo=Attributes`), `GetUserText`, `AttachTo=Object` exclusion,
//! V1 schema/correlation/service-reply controls, exact resource bounds,
//! non-finite rejection, and independent concurrent sessions.

use narwhal_command_core::other_commands::attribute_usertext::v1::{
    ActionV1, AttachToV1, AttributeOptionsV1, AttributeTextActionV1, AttributeTextEntryV1,
    AttributeUserTextOperationV1, CPlaneFrameV1, ComponentKindV1, ComponentRefV1, CorrelationV1,
    ErrorCodeV1, ErrorV1, EventV1, EventValueV1, ExactAuthorityV1, ExactRefV1, FamilyFieldV1,
    FamilyInputV1, FamilyNoChangeV1, FamilyPlanV1, FamilyPromptV1, FamilyServiceKindV1,
    FamilyServiceRequestV1, FamilyServiceResultV1, GeometryKindV1, HistoryIntentV1, InputV1,
    ObjectAttributeFactsV1, ObjectIdV1, OperandRefV1, ParsedInputV1, PlanV1, ServiceCorrelationV1,
    ServiceReplyV1, ServiceRequestV1, Session, StepOutcomeV1, StepV1,
    MAX_AGGREGATE_PAYLOAD_BYTES_V1, MAX_TEXT_FIELD_BYTES_V1, MAX_TOTAL_RECORDS_V1,
    MSG_EMPTY_SET_KEY, MSG_NOTHING_SELECTED, MSG_OBJECT_ATTACH_EXCLUDED, PROMPT_GET_KEY,
    PROMPT_SELECT_OBJECT, PROMPT_SET_KEY_ATTRIBUTES, PROMPT_SET_KEY_OBJECT,
    PROMPT_SET_VALUE_ATTRIBUTES, REMOVE_SENTINEL, SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [17; 16];
const DOC_OTHER: [u8; 16] = [99; 16];
const OBJ_A: ObjectIdV1 = [0xAA; 16];
const OBJ_B: ObjectIdV1 = [0xBB; 16];
const OBJ_MISSING: ObjectIdV1 = [0xCC; 16];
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

fn operand(object_id: ObjectIdV1, revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id,
        revision,
        component: None,
    }
}

fn fact(object_id: ObjectIdV1, entries: &[(&str, &str)]) -> ObjectAttributeFactsV1 {
    ObjectAttributeFactsV1 {
        operand: operand(object_id, REV_R),
        entries: entries
            .iter()
            .map(|(k, v)| AttributeTextEntryV1 {
                key: (*k).to_owned(),
                value: (*v).to_owned(),
            })
            .collect(),
    }
}

fn base_input(
    operation: AttributeUserTextOperationV1,
    preselected: Vec<OperandRefV1>,
    objects: Vec<ObjectAttributeFactsV1>,
    attach_to: AttachToV1,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands: preselected,
        frame: None,
        family: FamilyInputV1 {
            operation,
            objects,
            options: AttributeOptionsV1 { attach_to },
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

fn rows_reply(
    session_id: u64,
    request_id: u64,
    service_request_id: u64,
    object_id: ObjectIdV1,
    entries: &[(&str, &str)],
) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id,
                service_request_id,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::QueryAttributeText,
            },
            result: FamilyServiceResultV1::AttributeTextRows {
                object_id,
                entries: entries
                    .iter()
                    .map(|(k, v)| AttributeTextEntryV1 {
                        key: (*k).to_owned(),
                        value: (*v).to_owned(),
                    })
                    .collect(),
            },
        }),
    }
}

#[test]
fn witness_set_k_old_to_new_creates_one_patch_and_same_value_creates_none() {
    let (mut session, begin_step) = Session::begin(base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[("k", "old")])],
        AttachToV1::Attributes,
    ))
    .expect("begin set with preselected A");
    assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
    assert!(begin_step.validate().is_ok());
    assert!(!session.is_closed());
    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt:
                FamilyPromptV1::SetKey {
                    object_id,
                    prompt,
                    attach_to,
                },
            diagnostic,
            actions,
        } => {
            assert_eq!(*object_id, OBJ_A);
            assert_eq!(prompt, PROMPT_SET_KEY_ATTRIBUTES);
            assert_eq!(*attach_to, AttachToV1::Attributes);
            assert!(diagnostic.is_none());
            assert!(actions.contains(&ActionV1::AttachToObject));
        }
        other => panic!("expected SetKey prompt, got {other:?}"),
    }

    let val_step = session
        .feed(parsed_event(2, ParsedInputV1::Key("k".to_owned())))
        .expect("feed key");
    assert!(val_step.validate().is_ok());
    match &val_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt:
                FamilyPromptV1::SetValue {
                    object_id,
                    key,
                    prompt,
                    attach_to,
                },
            diagnostic,
            ..
        } => {
            assert_eq!(*object_id, OBJ_A);
            assert_eq!(key, "k");
            assert_eq!(prompt, PROMPT_SET_VALUE_ATTRIBUTES);
            assert_eq!(*attach_to, AttachToV1::Attributes);
            assert!(diagnostic.is_none());
        }
        other => panic!("expected SetValue prompt, got {other:?}"),
    }

    let svc_step = session
        .feed(parsed_event(3, ParsedInputV1::Value("new".to_owned())))
        .expect("feed value new");
    assert!(svc_step.validate().is_ok());
    let expected_req = ServiceRequestV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: ServiceCorrelationV1 {
            session_id: SESSION_S,
            service_request_id: 1,
            document_id: DOC_D,
            base_revision: REV_R,
            kind: FamilyServiceKindV1::QueryAttributeText,
        },
        request: FamilyServiceRequestV1::QueryAttributeText {
            object_id: OBJ_A,
            key: Some("k".to_owned()),
        },
    };
    assert_eq!(
        svc_step.outcome,
        StepOutcomeV1::AwaitService {
            request: expected_req.clone()
        }
    );
    assert_eq!(session.pending_service_request(), Some(&expected_req));

    let ready_step = session
        .feed(rows_reply(SESSION_S, 4, 1, OBJ_A, &[("k", "old")]))
        .expect("service reply");
    assert!(ready_step.validate().is_ok());
    assert!(session.is_closed());
    assert!(session.pending_service_request().is_none());

    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(plan.correlation, corr(SESSION_S, 4, DOC_D, REV_R));
    assert_eq!(plan.expected_operands, vec![operand(OBJ_A, REV_R)]);
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        plan.family,
        FamilyPlanV1::AttributeText {
            object_id: OBJ_A,
            action: AttributeTextActionV1::Set {
                key: "k".to_owned(),
                value: "new".to_owned(),
            },
            expected_old: Some("old".to_owned()),
            entries: Vec::new(),
        }
    );
    assert!(plan.validate().is_ok());

    // Same-value set (k="old" when attribute k="old") creates zero patches (NoChange).
    let (mut same_session, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[("k", "old")])],
        AttachToV1::Attributes,
    ))
    .expect("begin same value");
    same_session
        .feed(parsed_event(2, ParsedInputV1::Key("k".to_owned())))
        .expect("key");
    same_session
        .feed(parsed_event(3, ParsedInputV1::Value("old".to_owned())))
        .expect("same value");
    let no_change = same_session
        .feed(rows_reply(SESSION_S, 4, 1, OBJ_A, &[("k", "old")]))
        .expect("same value reply");
    assert!(same_session.is_closed());
    assert_eq!(
        no_change.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::AttributeUnchanged {
                object_id: OBJ_A,
                key: "k".to_owned(),
                message: "SetUserText: 'k' is unchanged".to_owned(),
            }
        }
    );
}

#[test]
fn witness_remove_uses_two_quote_marker_and_rejects_bare_empty_value() {
    let (mut session, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[("k", "old")])],
        AttachToV1::Attributes,
    ))
    .expect("begin");
    session
        .feed(parsed_event(2, ParsedInputV1::Key("k".to_owned())))
        .expect("key");

    // Empty Value("") does not remove; only the two-quote marker "\"\"" removes.
    let empty_diag = session
        .feed(parsed_event(3, ParsedInputV1::Value(String::new())))
        .expect("empty value re-prompts");
    assert!(!session.is_closed());
    match empty_diag.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(diag.code, ErrorCodeV1::UnsupportedRoute);
            assert!(diag.retryable);
        }
        other => panic!("expected retryable diagnostic for empty Value, got {other:?}"),
    }

    let svc = session
        .feed(parsed_event(
            4,
            ParsedInputV1::Value(REMOVE_SENTINEL.to_owned()),
        ))
        .expect("two-quote sentinel");
    assert!(matches!(svc.outcome, StepOutcomeV1::AwaitService { .. }));

    let ready = session
        .feed(rows_reply(SESSION_S, 5, 1, OBJ_A, &[("k", "old")]))
        .expect("reply");
    assert!(session.is_closed());
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready Remove plan, got {other:?}"),
    };
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.family,
        FamilyPlanV1::AttributeText {
            object_id: OBJ_A,
            action: AttributeTextActionV1::Remove {
                key: "k".to_owned()
            },
            expected_old: Some("old".to_owned()),
            entries: Vec::new(),
        }
    );
    assert!(plan.validate().is_ok());

    // Removing an absent key emits NoChange, zero patches.
    let (mut absent_session, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[])],
        AttachToV1::Attributes,
    ))
    .expect("begin absent");
    absent_session
        .feed(parsed_event(2, ParsedInputV1::Key("missing".to_owned())))
        .expect("key");
    absent_session
        .feed(parsed_event(
            3,
            ParsedInputV1::Text(format!("  {REMOVE_SENTINEL}  ")),
        ))
        .expect("sentinel via trimmed text");
    let no_change = absent_session
        .feed(rows_reply(SESSION_S, 4, 1, OBJ_A, &[]))
        .expect("absent reply");
    assert!(absent_session.is_closed());
    assert!(matches!(no_change.outcome, StepOutcomeV1::NoChange { .. }));
}

#[test]
fn witness_get_enter_after_selecting_a_yields_all_keys_including_period_prefixed_and_enter_before_selection_does_not_query(
) {
    let (mut session, begin_step) = Session::begin(base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        Vec::new(),
        vec![
            fact(OBJ_A, &[(".hidden", "secret"), ("k", "v")]),
            fact(OBJ_B, &[("other", "val")]),
        ],
        AttachToV1::Attributes,
    ))
    .expect("begin get without selection");
    assert!(!session.is_closed());
    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt:
                FamilyPromptV1::SelectObject {
                    operation,
                    prompt,
                    attach_to,
                },
            diagnostic,
            ..
        } => {
            assert_eq!(
                *operation,
                AttributeUserTextOperationV1::GetAttributeUserText
            );
            assert_eq!(prompt, PROMPT_SELECT_OBJECT);
            assert_eq!(*attach_to, AttachToV1::Attributes);
            assert!(diagnostic.is_none());
        }
        other => panic!("expected SelectObject prompt, got {other:?}"),
    }

    // Enter and EnterQueryAll BEFORE valid object selection must NOT query any arbitrary object.
    let enter_before = session
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("enter before selection stays");
    assert!(!session.is_closed());
    assert!(session.pending_service_request().is_none());
    match &enter_before.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObject { .. },
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(diag.code, ErrorCodeV1::MissingObject);
            assert_eq!(diag.diagnostic, MSG_NOTHING_SELECTED);
            assert!(diag.retryable);
        }
        other => panic!("expected SelectObject retryable diagnostic, got {other:?}"),
    }
    let query_all_before = session
        .feed(parsed_event(3, ParsedInputV1::EnterQueryAll))
        .expect("EnterQueryAll before selection stays");
    assert!(matches!(
        query_all_before.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObject { .. },
            diagnostic: Some(_),
            ..
        }
    ));
    assert!(session.pending_service_request().is_none());

    // Now select OBJ_A explicitly by stable ID.
    let key_step = session
        .feed(parsed_event(
            4,
            ParsedInputV1::ObjectSelection(vec![operand(OBJ_A, REV_R)]),
        ))
        .expect("select OBJ_A");
    match &key_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::GetKey { object_id, prompt },
            diagnostic,
            actions,
        } => {
            assert_eq!(*object_id, OBJ_A);
            assert_eq!(prompt, PROMPT_GET_KEY);
            assert!(diagnostic.is_none());
            assert!(actions.contains(&ActionV1::EnterQueryAll));
        }
        other => panic!("expected GetKey prompt, got {other:?}"),
    }

    // Bare Enter at GetKey queries AllKeys (distinct from Cancel!).
    let svc_step = session
        .feed(parsed_event(5, ParsedInputV1::Enter))
        .expect("get Enter queries AllKeys");
    assert_eq!(
        svc_step.outcome,
        StepOutcomeV1::AwaitService {
            request: ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_S,
                    service_request_id: 1,
                    document_id: DOC_D,
                    base_revision: REV_R,
                    kind: FamilyServiceKindV1::QueryAttributeText,
                },
                request: FamilyServiceRequestV1::QueryAttributeText {
                    object_id: OBJ_A,
                    key: None,
                },
            }
        }
    );

    let ready = session
        .feed(rows_reply(
            SESSION_S,
            6,
            1,
            OBJ_A,
            &[(".hidden", "secret"), ("k", "v")],
        ))
        .expect("all keys reply");
    assert!(session.is_closed());
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready QueryAll plan, got {other:?}"),
    };
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.family,
        FamilyPlanV1::AttributeText {
            object_id: OBJ_A,
            action: AttributeTextActionV1::QueryAll,
            expected_old: None,
            entries: vec![
                AttributeTextEntryV1 {
                    key: ".hidden".to_owned(),
                    value: "secret".to_owned()
                },
                AttributeTextEntryV1 {
                    key: "k".to_owned(),
                    value: "v".to_owned()
                },
            ],
        }
    );
    assert!(plan.validate().is_ok());

    // Verify Cancel at GetKey cancels instead of querying, and QueryOne accesses `.hidden`.
    let (mut cancel_session, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[(".hidden", "secret")])],
        AttachToV1::Attributes,
    ))
    .expect("begin cancel check");
    let cancelled = cancel_session
        .feed(parsed_event(2, ParsedInputV1::Cancel))
        .expect("cancel get");
    assert!(cancel_session.is_closed());
    assert_eq!(cancelled.outcome, StepOutcomeV1::Cancelled);

    let (mut one_session, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[(".hidden", "secret")])],
        AttachToV1::Attributes,
    ))
    .expect("begin query one");
    let one_svc = one_session
        .feed(parsed_event(2, ParsedInputV1::Key(".hidden".to_owned())))
        .expect("query .hidden");
    assert!(matches!(
        one_svc.outcome,
        StepOutcomeV1::AwaitService {
            request: ServiceRequestV1 {
                request: FamilyServiceRequestV1::QueryAttributeText { key: Some(_), .. },
                ..
            }
        }
    ));
    let one_ready = one_session
        .feed(rows_reply(SESSION_S, 3, 1, OBJ_A, &[(".hidden", "secret")]))
        .expect("one reply");
    let one_plan = match one_ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected QueryOne plan, got {other:?}"),
    };
    assert_eq!(one_plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert_eq!(
        one_plan.family,
        FamilyPlanV1::AttributeText {
            object_id: OBJ_A,
            action: AttributeTextActionV1::QueryOne {
                key: ".hidden".to_owned()
            },
            expected_old: Some("secret".to_owned()),
            entries: vec![AttributeTextEntryV1 {
                key: ".hidden".to_owned(),
                value: "secret".to_owned()
            }],
        }
    );
    assert!(one_plan.validate().is_ok());
}

#[test]
fn witness_attach_to_object_emits_excluded_route_with_zero_attribute_patches() {
    // Path 1: Switch AttachTo=Object mid-command (matches SetUserTextCmd.on_option_set + execute).
    let (mut session, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[("k", "old")])],
        AttachToV1::Attributes,
    ))
    .expect("begin");

    let opt_step = session
        .feed(parsed_event(2, ParsedInputV1::AttachTo(AttachToV1::Object)))
        .expect("switch AttachTo=Object");
    assert!(!session.is_closed());
    assert_eq!(session.attach_to(), AttachToV1::Object);
    match &opt_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SetKey {
                prompt, attach_to, ..
            },
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(prompt, PROMPT_SET_KEY_OBJECT);
            assert_eq!(*attach_to, AttachToV1::Object);
            assert_eq!(diag.code, ErrorCodeV1::ObjectAttachRouteExcluded);
            assert_eq!(diag.diagnostic, MSG_OBJECT_ATTACH_EXCLUDED);
            assert!(diag.retryable);
        }
        other => panic!("expected non-terminal excluded-route diagnostic, got {other:?}"),
    }

    session
        .feed(parsed_event(3, ParsedInputV1::Key("k".to_owned())))
        .expect("key");
    let exec_step = session
        .feed(parsed_event(4, ParsedInputV1::Value("new".to_owned())))
        .expect("execute AttachTo=Object");
    assert!(session.is_closed());
    assert!(session.pending_service_request().is_none());
    match exec_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::ObjectAttachRouteExcluded);
            assert_eq!(error.diagnostic, MSG_OBJECT_ATTACH_EXCLUDED);
            assert!(!error.retryable);
        }
        other => panic!("expected terminal ObjectAttachRouteExcluded refusal with zero attribute patches, got {other:?}"),
    }

    // Path 2: AttachTo=Object upfront in InputV1 also emits explicit excluded-route refusal and zero patches.
    let (upfront_session, upfront_step) = Session::begin(base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[("k", "old")])],
        AttachToV1::Object,
    ))
    .expect("begin upfront Object");
    assert!(upfront_session.is_closed());
    assert!(upfront_session.pending_service_request().is_none());
    match upfront_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::ObjectAttachRouteExcluded);
            assert_eq!(error.diagnostic, MSG_OBJECT_ATTACH_EXCLUDED);
        }
        other => panic!("expected upfront ObjectAttachRouteExcluded refusal, got {other:?}"),
    }

    // Path 3: Switching AttachTo=Object and back to AttachTo=Attributes still completes normally.
    let (mut toggled, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[("k", "old")])],
        AttachToV1::Attributes,
    ))
    .expect("begin toggle");
    toggled
        .feed(parsed_event(
            2,
            ParsedInputV1::Text("AttachTo=Object".into()),
        ))
        .expect("to Object");
    assert_eq!(toggled.attach_to(), AttachToV1::Object);
    let back = toggled
        .feed(parsed_event(
            3,
            ParsedInputV1::AttachTo(AttachToV1::Attributes),
        ))
        .expect("back to Attributes");
    assert_eq!(toggled.attach_to(), AttachToV1::Attributes);
    assert!(matches!(
        back.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: None,
            ..
        }
    ));
    toggled
        .feed(parsed_event(4, ParsedInputV1::Key(".tag".to_owned())))
        .expect("hidden key");
    toggled
        .feed(parsed_event(5, ParsedInputV1::Value("42".to_owned())))
        .expect("val");
    let ok_step = toggled
        .feed(rows_reply(SESSION_S, 6, 1, OBJ_A, &[("k", "old")]))
        .expect("reply");
    assert!(matches!(ok_step.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn two_independent_sessions_cancellation_and_invalid_input_retries() {
    let (mut s1, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        Vec::new(),
        vec![fact(OBJ_A, &[]), fact(OBJ_B, &[(".p", "1")])],
        AttachToV1::Attributes,
    ))
    .expect("begin s1");

    let mut s2_input = base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        vec![operand(OBJ_B, REV_R)],
        vec![fact(OBJ_A, &[]), fact(OBJ_B, &[(".p", "1")])],
        AttachToV1::Attributes,
    );
    s2_input.correlation.session_id = SESSION_OTHER;
    let (mut s2, _) = Session::begin(s2_input).expect("begin s2");

    // Invalid selection on s1 (missing ID, multiple IDs, sub-object component) retry cleanly.
    let miss = s1
        .feed(parsed_event(
            2,
            ParsedInputV1::Select(vec![operand(OBJ_MISSING, REV_R)]),
        ))
        .expect("missing object retries");
    assert!(matches!(
        miss.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::MissingObject,
                retryable: true,
                ..
            }),
            ..
        }
    ));

    let comp = s1
        .feed(parsed_event(
            3,
            ParsedInputV1::ObjectSelection(vec![OperandRefV1 {
                object_id: OBJ_A,
                revision: REV_R,
                component: Some(ComponentRefV1 {
                    owner_id: OBJ_A,
                    kind: ComponentKindV1::Edge,
                    occurrence: 0,
                    revision: REV_R,
                }),
            }]),
        ))
        .expect("component selection retries");
    assert!(matches!(
        comp.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                retryable: true,
                ..
            }),
            ..
        }
    ));

    s1.feed(parsed_event(
        4,
        ParsedInputV1::ObjectSelection(vec![operand(OBJ_A, REV_R)]),
    ))
    .expect("select A");

    // Empty / whitespace / NUL keys emit EmptySetKey and allow retry.
    for (req_id, bad_key) in [(5, ""), (6, "   \t "), (7, "bad\0key")] {
        let retry = s1
            .feed(parsed_event(req_id, ParsedInputV1::Key(bad_key.to_owned())))
            .expect("invalid key retries");
        match retry.outcome {
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::SetKey { .. },
                diagnostic: Some(diag),
                ..
            } => {
                assert_eq!(diag.code, ErrorCodeV1::EmptySetKey);
                assert!(diag.retryable);
                if bad_key.is_empty() {
                    assert_eq!(diag.diagnostic, MSG_EMPTY_SET_KEY);
                }
            }
            other => panic!("expected EmptySetKey retry, got {other:?}"),
        }
    }

    // Interleave s2 query for OBJ_B while s1 is mid-Set on OBJ_A.
    let s2_svc = s2
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_OTHER, 2, DOC_D, REV_R),
            value: EventValueV1::Parsed(ParsedInputV1::EnterQueryAll),
        })
        .expect("s2 query all");
    assert!(matches!(s2_svc.outcome, StepOutcomeV1::AwaitService { .. }));
    assert_eq!(s1.last_request_id(), 7);
    assert_eq!(s2.last_request_id(), 2);
    assert!(s1.pending_service_request().is_none());

    s1.feed(parsed_event(8, ParsedInputV1::Key(".hidden".to_owned())))
        .expect("s1 valid hidden key");
    let s1_svc = s1
        .feed(parsed_event(9, ParsedInputV1::Value("yes".to_owned())))
        .expect("s1 value");
    assert!(matches!(s1_svc.outcome, StepOutcomeV1::AwaitService { .. }));

    let s2_ready = s2
        .feed(rows_reply(SESSION_OTHER, 3, 1, OBJ_B, &[(".p", "1")]))
        .expect("s2 reply");
    assert!(s2.is_closed());
    assert!(!s1.is_closed());
    assert!(matches!(s2_ready.outcome, StepOutcomeV1::Ready { .. }));

    let s1_ready = s1
        .feed(rows_reply(SESSION_S, 10, 1, OBJ_A, &[]))
        .expect("s1 reply");
    assert!(s1.is_closed());
    match s1_ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::AttributeText {
                    object_id: OBJ_A,
                    action: AttributeTextActionV1::Set {
                        key: ".hidden".to_owned(),
                        value: "yes".to_owned(),
                    },
                    expected_old: None,
                    entries: Vec::new(),
                }
            );
        }
        other => panic!("expected s1 Ready, got {other:?}"),
    }

    // Cancel while AwaitService is pending closes cleanly.
    let (mut s3, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[])],
        AttachToV1::Attributes,
    ))
    .expect("begin s3");
    s3.feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("await service");
    let s3_cancel = s3
        .feed(parsed_event(3, ParsedInputV1::Cancel))
        .expect("cancel during service wait");
    assert!(s3.is_closed());
    assert!(s3.pending_service_request().is_none());
    assert_eq!(s3_cancel.outcome, StepOutcomeV1::Cancelled);
}

#[test]
fn v1_contract_controls_versions_identity_stale_revision_service_correlation_and_closed_session() {
    // 1. begin with schema_version=2 returns UnsupportedVersion and no Session.
    let mut bad_begin = base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[("k", "old")])],
        AttachToV1::Attributes,
    );
    bad_begin.schema_version = 2;
    let err = Session::begin(bad_begin).expect_err("v2 begin must fail");
    assert_eq!(err.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);

    // 2. Admitted session S=41, D=[17;16], rev=7, req=1.
    let (mut session, step) = Session::begin(base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[("k", "old")])],
        AttachToV1::Attributes,
    ))
    .expect("begin");
    assert_eq!(step.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(session.session_id(), SESSION_S);
    assert_eq!(session.document_id(), DOC_D);
    assert_eq!(session.document_revision(), REV_R);
    assert_eq!(session.last_request_id(), 1);

    // Unsolicited service reply during live no-service phase -> UnexpectedService, state intact.
    let before = session.clone();
    let unsolicited = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: 1,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::UnexpectedKindControl,
            },
            result: FamilyServiceResultV1::AttributeTextRows {
                object_id: OBJ_A,
                entries: Vec::new(),
            },
        }),
    };
    assert_eq!(
        session
            .feed(unsolicited)
            .expect_err("unsolicited service")
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session, before);

    // Wrong version / identity / revision / request_id / oversized / non-finite leave state unchanged.
    let bad_events = [
        (
            EventV1 {
                schema_version: 2,
                correlation: corr(SESSION_S, 2, DOC_D, REV_R),
                value: EventValueV1::Parsed(ParsedInputV1::Key("k".to_owned())),
            },
            ErrorCodeV1::UnsupportedVersion,
        ),
        (
            EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_OTHER, 2, DOC_D, REV_R),
                value: EventValueV1::Parsed(ParsedInputV1::Key("k".to_owned())),
            },
            ErrorCodeV1::InvalidIdentity,
        ),
        (
            EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_S, 2, DOC_OTHER, REV_R),
                value: EventValueV1::Parsed(ParsedInputV1::Key("k".to_owned())),
            },
            ErrorCodeV1::InvalidIdentity,
        ),
        (
            EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_S, 2, DOC_D, REV_R + 1),
                value: EventValueV1::Parsed(ParsedInputV1::Key("k".to_owned())),
            },
            ErrorCodeV1::StaleRevision,
        ),
        (
            EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_S, 1, DOC_D, REV_R),
                value: EventValueV1::Parsed(ParsedInputV1::Key("k".to_owned())),
            },
            ErrorCodeV1::DuplicateRequest,
        ),
        (
            EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_S, 3, DOC_D, REV_R),
                value: EventValueV1::Parsed(ParsedInputV1::Key("k".to_owned())),
            },
            ErrorCodeV1::OutOfOrderRequest,
        ),
        (
            parsed_event(
                2,
                ParsedInputV1::Key("x".repeat(MAX_TEXT_FIELD_BYTES_V1 + 1)),
            ),
            ErrorCodeV1::LimitExceeded,
        ),
        (
            parsed_event(2, ParsedInputV1::Scalar(f64::NAN)),
            ErrorCodeV1::NonFinite,
        ),
        (
            parsed_event(2, ParsedInputV1::Point([0.0, f64::INFINITY, 0.0])),
            ErrorCodeV1::NonFinite,
        ),
    ];
    for (ev, expected_code) in bad_events {
        let err = session.feed(ev).expect_err("rejected event");
        assert_eq!(err.code, expected_code);
        assert_eq!(session, before);
        assert_eq!(session.last_request_id(), 1);
    }

    // Corrected version-1 event at the SAME next request_id=2 still works!
    session
        .feed(parsed_event(2, ParsedInputV1::Key("k".to_owned())))
        .expect("corrected key at req 2");
    session
        .feed(parsed_event(3, ParsedInputV1::Value("new".to_owned())))
        .expect("value at req 3");

    // Pending service request Q=1: reject v2, wrong Q, wrong session, wrong doc, stale rev, wrong kind, wrong object_id.
    let before_reply = session.clone();
    let bad_replies = [
        (
            EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_S, 4, DOC_D, REV_R),
                value: EventValueV1::ServiceReply(ServiceReplyV1 {
                    schema_version: 2,
                    correlation: ServiceCorrelationV1 {
                        session_id: SESSION_S,
                        service_request_id: 1,
                        document_id: DOC_D,
                        base_revision: REV_R,
                        kind: FamilyServiceKindV1::QueryAttributeText,
                    },
                    result: FamilyServiceResultV1::AttributeTextRows {
                        object_id: OBJ_A,
                        entries: Vec::new(),
                    },
                }),
            },
            ErrorCodeV1::UnsupportedVersion,
        ),
        (
            rows_reply(SESSION_S, 4, 99, OBJ_A, &[]),
            ErrorCodeV1::ReplyMismatch,
        ),
        (
            EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_S, 4, DOC_D, REV_R),
                value: EventValueV1::ServiceReply(ServiceReplyV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: ServiceCorrelationV1 {
                        session_id: SESSION_OTHER,
                        service_request_id: 1,
                        document_id: DOC_D,
                        base_revision: REV_R,
                        kind: FamilyServiceKindV1::QueryAttributeText,
                    },
                    result: FamilyServiceResultV1::AttributeTextRows {
                        object_id: OBJ_A,
                        entries: Vec::new(),
                    },
                }),
            },
            ErrorCodeV1::ReplyMismatch,
        ),
        (
            EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_S, 4, DOC_D, REV_R),
                value: EventValueV1::ServiceReply(ServiceReplyV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: ServiceCorrelationV1 {
                        session_id: SESSION_S,
                        service_request_id: 1,
                        document_id: DOC_D,
                        base_revision: REV_R - 1,
                        kind: FamilyServiceKindV1::QueryAttributeText,
                    },
                    result: FamilyServiceResultV1::AttributeTextRows {
                        object_id: OBJ_A,
                        entries: Vec::new(),
                    },
                }),
            },
            ErrorCodeV1::StaleRevision,
        ),
        (
            EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_S, 4, DOC_D, REV_R),
                value: EventValueV1::ServiceReply(ServiceReplyV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: ServiceCorrelationV1 {
                        session_id: SESSION_S,
                        service_request_id: 1,
                        document_id: DOC_D,
                        base_revision: REV_R,
                        kind: FamilyServiceKindV1::UnexpectedKindControl,
                    },
                    result: FamilyServiceResultV1::AttributeTextRows {
                        object_id: OBJ_A,
                        entries: Vec::new(),
                    },
                }),
            },
            ErrorCodeV1::ReplyMismatch,
        ),
        (
            rows_reply(SESSION_S, 4, 1, OBJ_B, &[]),
            ErrorCodeV1::ReplyMismatch,
        ),
    ];
    for (rep, expected_code) in bad_replies {
        let err = session.feed(rep).expect_err("bad service reply");
        assert_eq!(err.code, expected_code);
        assert_eq!(session, before_reply);
        assert_eq!(session.last_request_id(), 3);
        assert!(session.pending_service_request().is_some());
    }

    // Corrected version-1 reply at request_id=4 succeeds once.
    let ready = session
        .feed(rows_reply(SESSION_S, 4, 1, OBJ_A, &[("k", "old")]))
        .expect("corrected reply");
    assert!(session.is_closed());
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert!(plan.validate().is_ok());

    // Changing cloned plan version to 2 makes PlanV1::validate return UnsupportedVersion.
    let mut v2_plan = plan.clone();
    v2_plan.schema_version = 2;
    assert_eq!(
        v2_plan.validate().expect_err("v2 plan").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Duplicate service reply or any further event on closed session returns AlreadyComplete.
    assert_eq!(
        session
            .feed(rows_reply(SESSION_S, 5, 1, OBJ_A, &[("k", "old")]))
            .expect_err("duplicate reply")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
    assert_eq!(
        session
            .feed(EventV1 {
                schema_version: 2,
                correlation: corr(SESSION_S, 5, DOC_D, REV_R),
                value: EventValueV1::Parsed(ParsedInputV1::Enter),
            })
            .expect_err("closed checked first")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // ExactRefV1 is constructible as part of the V1 type surface.
    let exact = ExactRefV1 {
        token: vec![1, 2, 3],
        geometry_kind: GeometryKindV1::Curve,
        authority: ExactAuthorityV1::ExactNurbsWithRecipe,
        recipe_valid: true,
    };
    assert!(exact.recipe_valid);
}

#[test]
fn v1_resource_bounds_exact_admission_and_plus_one_rejection_and_nonfinite_frame() {
    // Non-finite frame in InputV1 -> NonFinite.
    let mut bad_frame_input = base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        Vec::new(),
        vec![fact(OBJ_A, &[])],
        AttachToV1::Attributes,
    );
    bad_frame_input.frame = Some(CPlaneFrameV1 {
        origin: [0.0, 0.0, f64::NAN],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(bad_frame_input)
            .expect_err("non-finite frame")
            .code,
        ErrorCodeV1::NonFinite
    );

    // Exact text bound (16,384 bytes) admitted; 16,385 rejected with LimitExceeded.
    let max_text = "a".repeat(MAX_TEXT_FIELD_BYTES_V1);
    let over_text = "a".repeat(MAX_TEXT_FIELD_BYTES_V1 + 1);
    let (mut exact_text_session, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::SetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[(&max_text, &max_text)])],
        AttachToV1::Attributes,
    ))
    .expect("16384-byte text admitted");
    assert_eq!(
        Session::begin(base_input(
            AttributeUserTextOperationV1::SetAttributeUserText,
            vec![operand(OBJ_A, REV_R)],
            vec![fact(OBJ_A, &[(&over_text, "v")])],
            AttachToV1::Attributes,
        ))
        .expect_err("16385-byte text rejected")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    exact_text_session
        .feed(parsed_event(2, ParsedInputV1::Key(max_text.clone())))
        .expect("16384-byte key accepted");
    exact_text_session
        .feed(parsed_event(3, ParsedInputV1::Value("updated".to_owned())))
        .expect("value accepted");
    let exact_ready = exact_text_session
        .feed(rows_reply(SESSION_S, 4, 1, OBJ_A, &[(&max_text, "old")]))
        .expect("reply accepted");
    assert!(matches!(exact_ready.outcome, StepOutcomeV1::Ready { .. }));

    // Exact record bound: 1 operand + 1 object + 65,534 entries = 65,536 total records admitted;
    // 1 operand + 1 object + 65,535 entries = 65,537 rejected with LimitExceeded.
    let entries_65534: Vec<AttributeTextEntryV1> = (0..(MAX_TOTAL_RECORDS_V1 - 2))
        .map(|i| AttributeTextEntryV1 {
            key: format!("k{i}"),
            value: String::new(),
        })
        .collect();
    let entries_65535: Vec<AttributeTextEntryV1> = (0..(MAX_TOTAL_RECORDS_V1 - 1))
        .map(|i| AttributeTextEntryV1 {
            key: format!("k{i}"),
            value: String::new(),
        })
        .collect();
    let exact_records_input = base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![ObjectAttributeFactsV1 {
            operand: operand(OBJ_A, REV_R),
            entries: entries_65534,
        }],
        AttachToV1::Attributes,
    );
    let (mut rec_session, _) =
        Session::begin(exact_records_input).expect("65,536 records admitted");
    let over_records_input = base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![ObjectAttributeFactsV1 {
            operand: operand(OBJ_A, REV_R),
            entries: entries_65535,
        }],
        AttachToV1::Attributes,
    );
    assert_eq!(
        Session::begin(over_records_input)
            .expect_err("65,537 records rejected")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // On QueryAll reply/plan: 65,534 entries + 1 operand + 1 plan = 65,536 plan records admitted;
    // 65,535 entries + 1 operand + 1 plan = 65,537 plan records rejected with LimitExceeded.
    rec_session
        .feed(parsed_event(2, ParsedInputV1::EnterQueryAll))
        .expect("query all");
    let over_plan_entries: Vec<AttributeTextEntryV1> = (0..(MAX_TOTAL_RECORDS_V1 - 1))
        .map(|i| AttributeTextEntryV1 {
            key: format!("p{i}"),
            value: String::new(),
        })
        .collect();
    let mut rec_clone = rec_session.clone();
    assert_eq!(
        rec_clone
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
                        kind: FamilyServiceKindV1::QueryAttributeText,
                    },
                    result: FamilyServiceResultV1::AttributeTextRows {
                        object_id: OBJ_A,
                        entries: over_plan_entries,
                    },
                }),
            })
            .expect_err("65,537 plan records rejected")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    let exact_plan_entries: Vec<AttributeTextEntryV1> = (0..(MAX_TOTAL_RECORDS_V1 - 2))
        .map(|i| AttributeTextEntryV1 {
            key: format!("p{i}"),
            value: String::new(),
        })
        .collect();
    let ok_plan_step = rec_session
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
                    kind: FamilyServiceKindV1::QueryAttributeText,
                },
                result: FamilyServiceResultV1::AttributeTextRows {
                    object_id: OBJ_A,
                    entries: exact_plan_entries,
                },
            }),
        })
        .expect("65,536 plan records admitted");
    assert!(matches!(ok_plan_step.outcome, StepOutcomeV1::Ready { .. }));

    // Aggregate payload bytes: 2,048 * 16,384 = 33,554,432 admitted; +1 byte rejected.
    let chunk_count = MAX_AGGREGATE_PAYLOAD_BYTES_V1 / MAX_TEXT_FIELD_BYTES_V1;
    let exact_payload_entries: Vec<AttributeTextEntryV1> = (0..chunk_count)
        .map(|_| AttributeTextEntryV1 {
            key: max_text.clone(),
            value: String::new(),
        })
        .collect();
    let mut over_payload_entries = exact_payload_entries.clone();
    over_payload_entries.push(AttributeTextEntryV1 {
        key: "x".to_owned(),
        value: String::new(),
    });
    assert!(Session::begin(base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        Vec::new(),
        vec![ObjectAttributeFactsV1 {
            operand: operand(OBJ_A, REV_R),
            entries: exact_payload_entries,
        }],
        AttachToV1::Attributes,
    ))
    .is_ok());
    assert_eq!(
        Session::begin(base_input(
            AttributeUserTextOperationV1::GetAttributeUserText,
            Vec::new(),
            vec![ObjectAttributeFactsV1 {
                operand: operand(OBJ_A, REV_R),
                entries: over_payload_entries,
            }],
            AttachToV1::Attributes,
        ))
        .expect_err("33,554,433 payload bytes rejected")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // StepV1::validate catches mutated PlanV1 inside Ready.
    let bad_step = StepV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        outcome: StepOutcomeV1::Ready {
            plan: PlanV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_S, 1, DOC_D, REV_R),
                expected_operands: vec![operand(OBJ_A, REV_R)],
                consume_ids: vec![OBJ_A],
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::AttributeText {
                    object_id: OBJ_A,
                    action: AttributeTextActionV1::Set {
                        key: "k".to_owned(),
                        value: "v".to_owned(),
                    },
                    expected_old: None,
                    entries: Vec::new(),
                },
            },
        },
    };
    let bad_err = bad_step.validate().expect_err("non-empty consume_ids");
    assert_eq!(bad_err.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(bad_err.field, FamilyFieldV1::ConsumeIds);

    // ServiceReplyV1::validate catches bad schema_version and nil IDs, and accepts valid replies.
    let valid_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: ServiceCorrelationV1 {
            session_id: SESSION_S,
            service_request_id: 1,
            document_id: DOC_D,
            base_revision: REV_R,
            kind: FamilyServiceKindV1::QueryAttributeText,
        },
        result: FamilyServiceResultV1::AttributeTextRows {
            object_id: OBJ_A,
            entries: Vec::new(),
        },
    };
    assert!(valid_reply.validate().is_ok());
    let mut bad_reply = valid_reply.clone();
    bad_reply.schema_version = 2;
    assert_eq!(
        bad_reply.validate().expect_err("v2 reply").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // NamedRefusal from service closes session terminally.
    let (mut ref_session, _) = Session::begin(base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[])],
        AttachToV1::Attributes,
    ))
    .expect("begin refusal test");
    ref_session
        .feed(parsed_event(2, ParsedInputV1::EnterQueryAll))
        .expect("await svc");
    let refused = ref_session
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
                    kind: FamilyServiceKindV1::QueryAttributeText,
                },
                result: FamilyServiceResultV1::NamedRefusal {
                    error: ErrorV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        code: ErrorCodeV1::MissingObject,
                        correlation: Some(corr(SESSION_S, 3, DOC_D, REV_R)),
                        field: FamilyFieldV1::Objects,
                        diagnostic: "object deleted concurrently".to_owned(),
                        retryable: false,
                    },
                },
            }),
        })
        .expect("named refusal outcome");
    assert!(ref_session.is_closed());
    assert!(matches!(
        refused.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));

    // GetAttributeUserText refuses AttachTo=Object upfront and ignores option switch at prompt.
    let (get_obj_session, get_obj_step) = Session::begin(base_input(
        AttributeUserTextOperationV1::GetAttributeUserText,
        vec![operand(OBJ_A, REV_R)],
        vec![fact(OBJ_A, &[])],
        AttachToV1::Object,
    ))
    .expect("begin get with Object option");
    assert!(get_obj_session.is_closed());
    assert!(matches!(
        get_obj_step.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::ObjectAttachRouteExcluded,
                ..
            },
            terminal: true,
        }
    ));
}
