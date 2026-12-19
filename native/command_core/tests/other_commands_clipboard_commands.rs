//! Integration tests for `other_commands::clipboard_commands::v1` (#723).
//!
//! Exercises the real callable `v1::Session` producer across `Cut`, `CopyToClipboard`,
//! and `Paste`, V1 schema/correlation/service-reply controls, resource bounds,
//! non-finite rejection, cancellation, and independent concurrent sessions.

use narwhal_command_core::other_commands::clipboard_commands::v1::{
    ActionV1, CPlaneFrameV1, ClipboardOperationV1, ClipboardServiceRequestV1, ComponentKindV1,
    ComponentRefV1, CorrelationV1, ErrorCodeV1, ErrorV1, EventV1, EventValueV1, ExactAuthorityV1,
    ExactRefV1, FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1, FamilyOptionActionV1, FamilyPlanV1,
    FamilyPromptV1, FamilyServiceKindV1, FamilyServiceResultV1, GeometryKindV1, HistoryIntentV1,
    InputV1, OperandRefV1, ParsedInputV1, PlanV1, ServiceCorrelationV1, ServiceReplyV1, Session,
    StepOutcomeV1, MAX_AGGREGATE_PAYLOAD_BYTES, MAX_COPY_SOURCES_V1, MAX_CUT_SOURCES_V1,
    MAX_OUTPUT_INSTANCES, MAX_TEXT_FIELD_BYTES, MAX_TOTAL_RECORDS, MSG_CUT_NO_OBJECTS_DELETED,
    MSG_PASTE_EMPTY_CLIPBOARD, PROMPT_COPY_TO_CLIPBOARD, PROMPT_CUT, SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [17; 16];
const DOC_OTHER: [u8; 16] = [99; 16];
const SESSION_S: u64 = 41;
const SESSION_OTHER: u64 = 42;
const REV_R: u64 = 7;
const OBJ_A: [u8; 16] = [0xA1; 16];
const OBJ_B: [u8; 16] = [0xB2; 16];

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

fn operand(object_id: [u8; 16], revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id,
        revision,
        component: None,
    }
}

fn make_unique_ops(count: usize) -> Vec<OperandRefV1> {
    (1..=count)
        .map(|i| {
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&(i as u64).to_le_bytes());
            operand(id, 1)
        })
        .collect()
}

fn exact_solid(token: &[u8], recipe_valid: bool) -> ExactRefV1 {
    ExactRefV1 {
        token: token.to_vec(),
        geometry_kind: GeometryKindV1::Solid,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid,
    }
}

fn begin_input(
    operation: ClipboardOperationV1,
    ordered_object_refs: Vec<OperandRefV1>,
    clipboard_snapshot: Option<Vec<u8>>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation,
            ordered_object_refs,
            clipboard_snapshot,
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

fn service_reply_event(
    session_id: u64,
    request_id: u64,
    service_request_id: u64,
    kind: FamilyServiceKindV1,
    result: FamilyServiceResultV1,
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
                kind,
            },
            result,
        }),
    }
}

#[test]
fn cut_selected_ids_ab_failed_ack_deletes_nothing_then_success_yields_delete_ab() {
    let op_a = operand(OBJ_A, 11);
    let op_b = operand(OBJ_B, 12);

    // 1. Cut [A, B] with failed clipboard write acknowledgement: no deletion, no Undo.
    let (mut cut_fail, step1) = Session::begin(begin_input(
        ClipboardOperationV1::Cut,
        vec![op_a, op_b],
        None,
    ))
    .expect("begin cut");
    assert_eq!(step1.schema_version, SCHEMA_VERSION_V1);
    assert!(!cut_fail.is_closed());
    match step1.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, SCHEMA_VERSION_V1);
            assert_eq!(request.correlation.session_id, SESSION_S);
            assert_eq!(request.correlation.service_request_id, 1);
            assert_eq!(
                request.correlation.kind,
                FamilyServiceKindV1::EncodeFragment
            );
            assert_eq!(
                request.request,
                ClipboardServiceRequestV1::EncodeFragment {
                    source_ids: vec![OBJ_A, OBJ_B],
                }
            );
        }
        other => panic!("expected AwaitService(EncodeFragment), got {other:?}"),
    }

    let encoded_bytes =
        b"application/x-narwhal3d-document-fragment;version=1+zlib+base64,QUJD".to_vec();
    let step2 = cut_fail
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::EncodeFragment,
            FamilyServiceResultV1::Encoded {
                fragment: encoded_bytes.clone(),
            },
        ))
        .expect("encode reply");
    match step2.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, SCHEMA_VERSION_V1);
            assert_eq!(request.correlation.service_request_id, 2);
            assert_eq!(
                request.correlation.kind,
                FamilyServiceKindV1::WriteClipboard
            );
            assert_eq!(
                request.request,
                ClipboardServiceRequestV1::WriteClipboard {
                    encoded_fragment: encoded_bytes.clone(),
                }
            );
        }
        other => panic!("expected AwaitService(WriteClipboard) before any deletion, got {other:?}"),
    }

    let write_refusal = ErrorV1 {
        schema_version: SCHEMA_VERSION_V1,
        code: ErrorCodeV1::ClipboardWriteFailed,
        correlation: Some(corr(SESSION_S, 3, DOC_D, REV_R)),
        field: FamilyFieldV1::ServiceReply,
        diagnostic: "clipboard write was refused".to_owned(),
        retryable: false,
    };
    let step3 = cut_fail
        .feed(service_reply_event(
            SESSION_S,
            3,
            2,
            FamilyServiceKindV1::WriteClipboard,
            FamilyServiceResultV1::WriteAcknowledged {
                written: false,
                reason: Some(write_refusal),
            },
        ))
        .expect("failed write ack");
    assert!(cut_fail.is_closed());
    assert!(cut_fail.pending_service_request().is_none());
    match step3.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.schema_version, SCHEMA_VERSION_V1);
            assert_eq!(error.code, ErrorCodeV1::ClipboardWriteFailed);
            assert!(error.diagnostic.contains(MSG_CUT_NO_OBJECTS_DELETED));
        }
        other => panic!(
            "expected terminal ClipboardWriteFailed refusal with no plan/delete, got {other:?}"
        ),
    }
    let after_fail = cut_fail
        .feed(parsed_event(4, ParsedInputV1::Enter))
        .expect_err("closed cut session");
    assert_eq!(after_fail.code, ErrorCodeV1::AlreadyComplete);

    // 2. Cut [A, B] with successful clipboard write acknowledgement: yields delete [A, B] and single Undo.
    let (mut cut_ok, _) = Session::begin(begin_input(
        ClipboardOperationV1::Cut,
        vec![op_a, op_b],
        None,
    ))
    .expect("begin cut ok");
    let _ = cut_ok
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::EncodeFragment,
            FamilyServiceResultV1::Encoded {
                fragment: encoded_bytes.clone(),
            },
        ))
        .expect("encode ok");
    let ready = cut_ok
        .feed(service_reply_event(
            SESSION_S,
            3,
            2,
            FamilyServiceKindV1::WriteClipboard,
            FamilyServiceResultV1::WriteAcknowledged {
                written: true,
                reason: None,
            },
        ))
        .expect("write ack true");
    assert!(cut_ok.is_closed());
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan for Cut after write ack, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(plan.expected_operands, vec![op_a, op_b]);
    assert_eq!(plan.consume_ids, vec![OBJ_A, OBJ_B]);
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        plan.family,
        FamilyPlanV1::ClipboardCommand {
            operation: ClipboardOperationV1::Cut,
            source_ids: vec![OBJ_A, OBJ_B],
            encoded_or_decoded_fragment_ref: encoded_bytes,
            write_ack_request: Some(2),
            paste_outputs: Vec::new(),
            fresh_id_count: 0,
        }
    );
    assert!(plan.validate().is_ok());
}

#[test]
fn copy_to_clipboard_interactive_selection_and_ack_requests_zero_history() {
    let op_a = operand(OBJ_A, 3);
    let op_b = operand(OBJ_B, 4);

    // Begin without preselection -> selection prompt.
    let (mut copy, step1) = Session::begin(begin_input(
        ClipboardOperationV1::CopyToClipboard,
        vec![],
        None,
    ))
    .expect("begin interactive copy");
    assert!(!copy.is_closed());
    match step1.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert_eq!(
                prompt,
                FamilyPromptV1 {
                    operation: ClipboardOperationV1::CopyToClipboard,
                    text: PROMPT_COPY_TO_CLIPBOARD.to_owned(),
                    staged_ids: Vec::new(),
                }
            );
            assert!(diagnostic.is_none());
            assert_eq!(
                actions,
                vec![
                    ActionV1::ObjectSelection,
                    ActionV1::ConfirmSelection,
                    ActionV1::Cancel
                ]
            );
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }

    // Parsed Text("Yes") must NEVER be accepted as clipboard confirmation/ack.
    let retry = copy
        .feed(parsed_event(2, ParsedInputV1::Text("Yes".to_owned())))
        .expect("text retry");
    match retry.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert!(prompt.staged_ids.is_empty());
            let err = diagnostic.expect("retry diagnostic");
            assert!(err.retryable);
            assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
        }
        other => panic!("expected AwaitInput retry, got {other:?}"),
    }

    // Stage A, then stage [A, B] (dedup preserves order [A, B]), then ConfirmSelection.
    let staged1 = copy
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::ObjectSelection(vec![op_a])),
        ))
        .expect("stage A");
    match staged1.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert_eq!(prompt.staged_ids, vec![OBJ_A]);
            assert!(diagnostic.is_none());
        }
        other => panic!("expected AwaitInput after staging A, got {other:?}"),
    }

    let staged2 = copy
        .feed(parsed_event(4, ParsedInputV1::Select(vec![op_a, op_b])))
        .expect("stage A,B");
    match staged2.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert_eq!(prompt.staged_ids, vec![OBJ_A, OBJ_B]);
            assert!(diagnostic.is_none());
        }
        other => panic!("expected AwaitInput after staging A,B, got {other:?}"),
    }

    let encode_step = copy
        .feed(parsed_event(
            5,
            ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection),
        ))
        .expect("confirm selection");
    match encode_step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.correlation.service_request_id, 1);
            assert_eq!(
                request.request,
                ClipboardServiceRequestV1::EncodeFragment {
                    source_ids: vec![OBJ_A, OBJ_B],
                }
            );
        }
        other => panic!("expected EncodeFragment, got {other:?}"),
    }

    let frag = b"encoded-copy-fragment".to_vec();
    let write_step = copy
        .feed(service_reply_event(
            SESSION_S,
            6,
            1,
            FamilyServiceKindV1::EncodeFragment,
            FamilyServiceResultV1::Encoded {
                fragment: frag.clone(),
            },
        ))
        .expect("encode done");
    assert!(matches!(
        write_step.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));

    let ready = copy
        .feed(service_reply_event(
            SESSION_S,
            7,
            2,
            FamilyServiceKindV1::WriteClipboard,
            FamilyServiceResultV1::WriteAcknowledged {
                written: true,
                reason: None,
            },
        ))
        .expect("write ack");
    assert!(copy.is_closed());
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.consume_ids.is_empty());
    assert_eq!(plan.expected_operands, vec![op_a, op_b]);
    assert_eq!(
        plan.family,
        FamilyPlanV1::ClipboardCommand {
            operation: ClipboardOperationV1::CopyToClipboard,
            source_ids: vec![OBJ_A, OBJ_B],
            encoded_or_decoded_fragment_ref: frag,
            write_ack_request: Some(2),
            paste_outputs: Vec::new(),
            fresh_id_count: 0,
        }
    );
    assert!(plan.validate().is_ok());

    // Confirming empty selection closes with non-silent NoChange message and zero plan.
    assert!(
        !ClipboardOperationV1::CopyToClipboard
            .descriptor()
            .silent_empty_cancel
    );
    assert!(!ClipboardOperationV1::Cut.descriptor().silent_empty_cancel);
    let (mut empty_cut, empty_cut_begin) =
        Session::begin(begin_input(ClipboardOperationV1::Cut, vec![], None)).expect("empty cut");
    match empty_cut_begin.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.text, PROMPT_CUT);
        }
        other => panic!("expected Cut prompt, got {other:?}"),
    }
    let no_change = empty_cut
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("enter on empty");
    assert!(empty_cut.is_closed());
    assert_eq!(
        no_change.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::EmptySelection {
                message: "Cut: nothing selected".to_owned(),
            }
        }
    );
    assert_eq!(
        empty_cut
            .feed(parsed_event(3, ParsedInputV1::Enter))
            .expect_err("closed empty cut")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn paste_empty_and_malformed_fragments_have_no_insert_packet() {
    // 1. None clipboard snapshot -> zero-step terminal ClipboardEmpty refusal.
    for snapshot in [None, Some(Vec::new())] {
        let (mut paste, step) =
            Session::begin(begin_input(ClipboardOperationV1::Paste, vec![], snapshot))
                .expect("begin empty paste");
        assert!(paste.is_closed());
        assert!(paste.pending_service_request().is_none());
        match step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.schema_version, SCHEMA_VERSION_V1);
                assert_eq!(error.code, ErrorCodeV1::ClipboardEmpty);
                assert_eq!(error.diagnostic, MSG_PASTE_EMPTY_CLIPBOARD);
            }
            other => panic!("expected ClipboardEmpty refusal, got {other:?}"),
        }
        assert_eq!(
            paste
                .feed(parsed_event(2, ParsedInputV1::Enter))
                .expect_err("closed empty paste")
                .code,
            ErrorCodeV1::AlreadyComplete
        );
    }

    // 2. Malformed bytes -> DecodeFragment NamedRefusal(InvalidFragment) -> terminal Refused, no plan.
    let (mut malformed, step1) = Session::begin(begin_input(
        ClipboardOperationV1::Paste,
        vec![],
        Some(b"not-a-valid-fragment".to_vec()),
    ))
    .expect("begin malformed paste");
    assert!(matches!(step1.outcome, StepOutcomeV1::AwaitService { .. }));
    let refusal = ErrorV1 {
        schema_version: SCHEMA_VERSION_V1,
        code: ErrorCodeV1::InvalidFragment,
        correlation: Some(corr(SESSION_S, 2, DOC_D, REV_R)),
        field: FamilyFieldV1::Fragment,
        diagnostic: "clipboard does not contain a valid Narwhal3D document fragment".to_owned(),
        retryable: false,
    };
    let step2 = malformed
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::DecodeFragment,
            FamilyServiceResultV1::NamedRefusal { error: refusal },
        ))
        .expect("named refusal");
    assert!(malformed.is_closed());
    match step2.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::InvalidFragment);
        }
        other => panic!("expected InvalidFragment refusal, got {other:?}"),
    }

    // 3. Decoded empty exact_objects -> terminal InvalidFragment refusal.
    let (mut empty_decoded, _) = Session::begin(begin_input(
        ClipboardOperationV1::Paste,
        vec![],
        Some(b"header".to_vec()),
    ))
    .expect("begin empty decoded");
    let step_empty = empty_decoded
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::DecodeFragment,
            FamilyServiceResultV1::Decoded {
                fragment_ref: b"frag-1".to_vec(),
                exact_objects: Vec::new(),
            },
        ))
        .expect("empty exact objects");
    assert!(empty_decoded.is_closed());
    match step_empty.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::InvalidFragment);
        }
        other => panic!("expected InvalidFragment refusal, got {other:?}"),
    }

    // 4. Decoded object with recipe_valid=false -> terminal ExactFragmentRefused, no insert packet.
    let (mut invalid_recipe, _) = Session::begin(begin_input(
        ClipboardOperationV1::Paste,
        vec![],
        Some(b"header".to_vec()),
    ))
    .expect("begin invalid recipe");
    let step_invalid_recipe = invalid_recipe
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::DecodeFragment,
            FamilyServiceResultV1::Decoded {
                fragment_ref: b"frag-2".to_vec(),
                exact_objects: vec![exact_solid(b"master-only", false)],
            },
        ))
        .expect("invalid recipe");
    assert!(invalid_recipe.is_closed());
    match step_invalid_recipe.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::ExactFragmentRefused);
        }
        other => panic!("expected ExactFragmentRefused refusal, got {other:?}"),
    }
}

#[test]
fn paste_one_exact_object_twice_requests_fresh_ids_and_preserves_nested_recipes() {
    let snapshot =
        b"application/x-narwhal3d-document-fragment;version=1+zlib+base64,EXACT".to_vec();
    let exact_obj = ExactRefV1 {
        token:
            b"exact-solid-box;recipe={kind:box,w:10,d:20,h:30};attrs={layer:Default,color:by_layer}"
                .to_vec(),
        geometry_kind: GeometryKindV1::Solid,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    };

    let mut plans = Vec::new();
    for sid in [SESSION_S, SESSION_OTHER] {
        let mut input = begin_input(ClipboardOperationV1::Paste, vec![], Some(snapshot.clone()));
        input.correlation.session_id = sid;
        let (mut session, step1) = Session::begin(input).expect("begin paste");
        match step1.outcome {
            StepOutcomeV1::AwaitService { request } => {
                assert_eq!(request.correlation.session_id, sid);
                assert_eq!(request.correlation.service_request_id, 1);
                assert_eq!(
                    request.request,
                    ClipboardServiceRequestV1::DecodeFragment {
                        bytes: snapshot.clone(),
                    }
                );
            }
            other => panic!("expected DecodeFragment, got {other:?}"),
        }

        let step2 = session
            .feed(service_reply_event(
                sid,
                2,
                1,
                FamilyServiceKindV1::DecodeFragment,
                FamilyServiceResultV1::Decoded {
                    fragment_ref: b"decoded-frag-ref-1".to_vec(),
                    exact_objects: vec![exact_obj.clone()],
                },
            ))
            .expect("decode reply");
        assert!(session.is_closed());
        let plan = match step2.outcome {
            StepOutcomeV1::Ready { plan } => plan,
            other => panic!("expected Ready plan, got {other:?}"),
        };
        assert_eq!(
            plan.history_intent,
            HistoryIntentV1::ExistingSingleRecordOnApply
        );
        assert!(plan.consume_ids.is_empty());
        assert_eq!(
            plan.family,
            FamilyPlanV1::ClipboardCommand {
                operation: ClipboardOperationV1::Paste,
                source_ids: Vec::new(),
                encoded_or_decoded_fragment_ref: b"decoded-frag-ref-1".to_vec(),
                write_ack_request: None,
                paste_outputs: vec![exact_obj.clone()],
                fresh_id_count: 1,
            }
        );
        assert!(plan.validate().is_ok());
        plans.push(plan);
    }

    assert_eq!(plans[0].correlation.session_id, SESSION_S);
    assert_eq!(plans[1].correlation.session_id, SESSION_OTHER);
}

#[test]
fn v1_contract_controls_versions_correlation_service_replies_and_closed_behavior() {
    // 1. begin with schema_version=2 returns UnsupportedVersion and no Session.
    let mut bad_begin = begin_input(ClipboardOperationV1::CopyToClipboard, vec![], None);
    bad_begin.schema_version = 2;
    assert_eq!(
        Session::begin(bad_begin).expect_err("v2 begin").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // begin with invalid identity / request_id != 1.
    let mut zero_sess = begin_input(ClipboardOperationV1::CopyToClipboard, vec![], None);
    zero_sess.correlation.session_id = 0;
    assert_eq!(
        Session::begin(zero_sess).expect_err("session 0").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nil_doc = begin_input(ClipboardOperationV1::CopyToClipboard, vec![], None);
    nil_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(nil_doc).expect_err("nil doc").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_req = begin_input(ClipboardOperationV1::CopyToClipboard, vec![], None);
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).expect_err("req 2").code,
        ErrorCodeV1::OutOfOrderRequest
    );

    // 2. Admitted live session S=41, D=[17;16], revision=7, request=1 in AwaitSelection.
    let (mut session, begin_step) =
        Session::begin(begin_input(ClipboardOperationV1::Cut, vec![], None)).expect("begin live");
    assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(begin_step.correlation, corr(SESSION_S, 1, DOC_D, REV_R));
    let snapshot_before = session.clone();

    // Event schema_version=2
    let mut v2_event = parsed_event(2, ParsedInputV1::Enter);
    v2_event.schema_version = 2;
    assert_eq!(
        session.feed(v2_event).expect_err("v2 event").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_before);

    // Wrong session_id / wrong document_id / wrong revision
    let wrong_sess = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S + 1, 2, DOC_D, REV_R),
        value: EventValueV1::Parsed(ParsedInputV1::Enter),
    };
    assert_eq!(
        session.feed(wrong_sess).expect_err("wrong sess").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before);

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

    // Duplicate & out-of-order request_id
    assert_eq!(
        session
            .feed(parsed_event(1, ParsedInputV1::Enter))
            .expect_err("dup req")
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        session
            .feed(parsed_event(3, ParsedInputV1::Enter))
            .expect_err("out of order")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, snapshot_before);

    // Oversized text field
    assert_eq!(
        session
            .feed(parsed_event(
                2,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_FIELD_BYTES + 1))
            ))
            .expect_err("oversized text")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session, snapshot_before);

    // Unsolicited service reply in live no-service phase -> UnexpectedService without advancement.
    let unsolicited = service_reply_event(
        SESSION_S,
        2,
        1,
        FamilyServiceKindV1::EncodeFragment,
        FamilyServiceResultV1::Encoded {
            fragment: b"unsolicited".to_vec(),
        },
    );
    assert_eq!(
        session.feed(unsolicited).expect_err("unsolicited").code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session, snapshot_before);

    // Corrected version-1 event at the same next request_id=2 must still work!
    let op_a = operand(OBJ_A, 1);
    let step_sel = session
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::ObjectSelection(vec![op_a])),
        ))
        .expect("corrected v1 event");
    assert!(matches!(step_sel.outcome, StepOutcomeV1::AwaitInput { .. }));
    assert_eq!(session.last_request_id(), 2);

    // Move to pending EncodeFragment service request Q=1.
    let await_encode = session
        .feed(parsed_event(3, ParsedInputV1::Enter))
        .expect("confirm to encode");
    assert!(matches!(
        await_encode.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let snapshot_encode = session.clone();

    // Pending service reply Q=1 rejections:
    let mut bad_reply_ver = service_reply_event(
        SESSION_S,
        4,
        1,
        FamilyServiceKindV1::EncodeFragment,
        FamilyServiceResultV1::Encoded {
            fragment: b"frag".to_vec(),
        },
    );
    if let EventValueV1::ServiceReply(ref mut r) = bad_reply_ver.value {
        r.schema_version = 2;
    }
    assert_eq!(
        session.feed(bad_reply_ver).expect_err("v2 reply").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_encode);

    // Nested NamedRefusal error schema_version=2
    let bad_nested_err = ErrorV1 {
        schema_version: 2,
        code: ErrorCodeV1::InvalidFragment,
        correlation: None,
        field: FamilyFieldV1::Fragment,
        diagnostic: "bad".to_owned(),
        retryable: false,
    };
    assert_eq!(
        session
            .feed(service_reply_event(
                SESSION_S,
                4,
                1,
                FamilyServiceKindV1::EncodeFragment,
                FamilyServiceResultV1::NamedRefusal {
                    error: bad_nested_err
                }
            ))
            .expect_err("v2 nested error")
            .code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_encode);

    // Wrong Q
    assert_eq!(
        session
            .feed(service_reply_event(
                SESSION_S,
                4,
                2,
                FamilyServiceKindV1::EncodeFragment,
                FamilyServiceResultV1::Encoded {
                    fragment: b"frag".to_vec(),
                }
            ))
            .expect_err("wrong Q")
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Wrong service correlation session_id / base_revision / kind / result variant
    let mut wrong_svc_sess = service_reply_event(
        SESSION_S,
        4,
        1,
        FamilyServiceKindV1::EncodeFragment,
        FamilyServiceResultV1::Encoded {
            fragment: b"frag".to_vec(),
        },
    );
    if let EventValueV1::ServiceReply(ref mut r) = wrong_svc_sess.value {
        r.correlation.session_id = SESSION_S + 1;
    }
    assert_eq!(
        session
            .feed(wrong_svc_sess)
            .expect_err("wrong svc sess")
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut wrong_svc_rev = service_reply_event(
        SESSION_S,
        4,
        1,
        FamilyServiceKindV1::EncodeFragment,
        FamilyServiceResultV1::Encoded {
            fragment: b"frag".to_vec(),
        },
    );
    if let EventValueV1::ServiceReply(ref mut r) = wrong_svc_rev.value {
        r.correlation.base_revision = REV_R + 1;
    }
    assert_eq!(
        session.feed(wrong_svc_rev).expect_err("wrong svc rev").code,
        ErrorCodeV1::ReplyMismatch
    );

    assert_eq!(
        session
            .feed(service_reply_event(
                SESSION_S,
                4,
                1,
                FamilyServiceKindV1::WriteClipboard,
                FamilyServiceResultV1::Encoded {
                    fragment: b"frag".to_vec(),
                }
            ))
            .expect_err("wrong svc kind")
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    assert_eq!(
        session
            .feed(service_reply_event(
                SESSION_S,
                4,
                1,
                FamilyServiceKindV1::EncodeFragment,
                FamilyServiceResultV1::WriteAcknowledged {
                    written: true,
                    reason: None,
                }
            ))
            .expect_err("wrong result variant")
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Non-cancel parsed event while awaiting service
    assert_eq!(
        session
            .feed(parsed_event(4, ParsedInputV1::Enter))
            .expect_err("parsed during service")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, snapshot_encode);

    // Corrected EncodeFragment reply succeeds once -> Q=2 WriteClipboard.
    let await_write = session
        .feed(service_reply_event(
            SESSION_S,
            4,
            1,
            FamilyServiceKindV1::EncodeFragment,
            FamilyServiceResultV1::Encoded {
                fragment: b"frag-v1".to_vec(),
            },
        ))
        .expect("corrected encode reply");
    match await_write.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.correlation.service_request_id, 2);
            assert_eq!(
                request.correlation.kind,
                FamilyServiceKindV1::WriteClipboard
            );
        }
        other => panic!("expected WriteClipboard Q=2, got {other:?}"),
    }

    // Complete WriteClipboard once.
    let ready = session
        .feed(service_reply_event(
            SESSION_S,
            5,
            2,
            FamilyServiceKindV1::WriteClipboard,
            FamilyServiceResultV1::WriteAcknowledged {
                written: true,
                reason: None,
            },
        ))
        .expect("write ack ok");
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert!(plan.validate().is_ok());

    // Changing cloned plan version to 2 must fail PlanV1::validate with UnsupportedVersion.
    let mut bad_plan = plan;
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().expect_err("v2 plan").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Duplicate reply after completion cannot emit a second plan.
    assert_eq!(
        session
            .feed(service_reply_event(
                SESSION_S,
                6,
                2,
                FamilyServiceKindV1::WriteClipboard,
                FamilyServiceResultV1::WriteAcknowledged {
                    written: true,
                    reason: None,
                }
            ))
            .expect_err("duplicate after ready")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn two_independent_sessions_and_cancellation_in_every_live_phase() {
    let op_a = operand(OBJ_A, 1);
    let op_b = operand(OBJ_B, 2);

    let (mut s_cut, _) =
        Session::begin(begin_input(ClipboardOperationV1::Cut, vec![], None)).expect("cut A");
    let mut input_copy = begin_input(ClipboardOperationV1::CopyToClipboard, vec![op_b], None);
    input_copy.correlation.session_id = SESSION_OTHER;
    let (mut s_copy, copy_step1) = Session::begin(input_copy).expect("copy B");

    // Advance Cut A at request 2; Copy B remains at request 1 with service request 1.
    let _ = s_cut
        .feed(parsed_event(2, ParsedInputV1::Select(vec![op_a])))
        .expect("cut select");
    assert_eq!(s_cut.last_request_id(), 2);
    assert_eq!(s_copy.last_request_id(), 1);
    assert!(matches!(
        copy_step1.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));

    // Cancel Cut A while awaiting selection.
    let c1 = s_cut
        .feed(parsed_event(3, ParsedInputV1::Cancel))
        .expect("cancel cut selection");
    assert_eq!(c1.outcome, StepOutcomeV1::Cancelled);
    assert!(s_cut.is_closed());
    assert!(!s_copy.is_closed());

    // Cancel Copy B while awaiting EncodeFragment.
    let c2 = s_copy
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_OTHER, 2, DOC_D, REV_R),
            value: EventValueV1::Parsed(ParsedInputV1::Family(FamilyOptionActionV1::Cancel)),
        })
        .expect("cancel during encode");
    assert_eq!(c2.outcome, StepOutcomeV1::Cancelled);
    assert!(s_copy.is_closed());

    // Cancel during WriteClipboard.
    let (mut s_write, _) = Session::begin(begin_input(ClipboardOperationV1::Cut, vec![op_a], None))
        .expect("cut write");
    let _ = s_write
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::EncodeFragment,
            FamilyServiceResultV1::Encoded {
                fragment: b"frag".to_vec(),
            },
        ))
        .expect("to write");
    let c3 = s_write
        .feed(parsed_event(3, ParsedInputV1::Cancel))
        .expect("cancel during write");
    assert_eq!(c3.outcome, StepOutcomeV1::Cancelled);
    assert!(s_write.is_closed());

    // Cancel during DecodeFragment.
    let (mut s_decode, _) = Session::begin(begin_input(
        ClipboardOperationV1::Paste,
        vec![],
        Some(b"snap".to_vec()),
    ))
    .expect("paste decode");
    let c4 = s_decode
        .feed(parsed_event(2, ParsedInputV1::Cancel))
        .expect("cancel during decode");
    assert_eq!(c4.outcome, StepOutcomeV1::Cancelled);
    assert!(s_decode.is_closed());
}

#[test]
fn plan_validate_enforces_ordering_and_exactness_invariants() {
    let op_a = operand(OBJ_A, 1);

    let valid_cut = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        expected_operands: vec![op_a],
        consume_ids: vec![OBJ_A],
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::ClipboardCommand {
            operation: ClipboardOperationV1::Cut,
            source_ids: vec![OBJ_A],
            encoded_or_decoded_fragment_ref: b"frag".to_vec(),
            write_ack_request: Some(2),
            paste_outputs: Vec::new(),
            fresh_id_count: 0,
        },
    };
    assert!(valid_cut.validate().is_ok());

    let mut cut_component = valid_cut.clone();
    cut_component.expected_operands[0].component = Some(ComponentRefV1 {
        owner_id: OBJ_A,
        kind: ComponentKindV1::Edge,
        occurrence: 0,
        revision: 1,
    });
    assert_eq!(
        cut_component
            .validate()
            .expect_err("cut component operand")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut cut_no_delete = valid_cut.clone();
    cut_no_delete.consume_ids.clear();
    assert_eq!(
        cut_no_delete
            .validate()
            .expect_err("cut empty consume")
            .code,
        ErrorCodeV1::ClipboardWriteFailed
    );

    let mut cut_no_ack = valid_cut.clone();
    let FamilyPlanV1::ClipboardCommand {
        ref mut write_ack_request,
        ..
    } = cut_no_ack.family;
    *write_ack_request = None;
    assert_eq!(
        cut_no_ack.validate().expect_err("cut no ack").code,
        ErrorCodeV1::ClipboardWriteFailed
    );

    let mut copy_with_history = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        expected_operands: vec![op_a],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::NoNewRecord,
        family: FamilyPlanV1::ClipboardCommand {
            operation: ClipboardOperationV1::CopyToClipboard,
            source_ids: vec![OBJ_A],
            encoded_or_decoded_fragment_ref: b"frag".to_vec(),
            write_ack_request: Some(2),
            paste_outputs: Vec::new(),
            fresh_id_count: 0,
        },
    };
    assert!(copy_with_history.validate().is_ok());
    let mut copy_component = copy_with_history.clone();
    copy_component.expected_operands[0].component = Some(ComponentRefV1 {
        owner_id: OBJ_A,
        kind: ComponentKindV1::Edge,
        occurrence: 0,
        revision: 1,
    });
    assert_eq!(
        copy_component
            .validate()
            .expect_err("copy component operand")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );
    copy_with_history.history_intent = HistoryIntentV1::ExistingSingleRecordOnApply;
    assert_eq!(
        copy_with_history.validate().expect_err("copy history").code,
        ErrorCodeV1::UnsupportedRoute
    );

    let valid_paste = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::ClipboardCommand {
            operation: ClipboardOperationV1::Paste,
            source_ids: Vec::new(),
            encoded_or_decoded_fragment_ref: b"frag".to_vec(),
            write_ack_request: None,
            paste_outputs: vec![exact_solid(b"recipe-1", true)],
            fresh_id_count: 1,
        },
    };
    assert!(valid_paste.validate().is_ok());

    let mut paste_unvalid_recipe = valid_paste.clone();
    let FamilyPlanV1::ClipboardCommand {
        ref mut paste_outputs,
        ..
    } = paste_unvalid_recipe.family;
    paste_outputs[0].recipe_valid = false;
    assert_eq!(
        paste_unvalid_recipe
            .validate()
            .expect_err("invalid recipe")
            .code,
        ErrorCodeV1::ExactFragmentRefused
    );
}

#[test]
fn resource_bounds_and_non_finite_controls_enforced_at_exact_limits() {
    // Non-finite frame at begin -> NonFinite
    let mut nan_input = begin_input(ClipboardOperationV1::Paste, vec![], None);
    nan_input.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(nan_input).expect_err("nan frame").code,
        ErrorCodeV1::NonFinite
    );

    // Non-finite event scalar/point -> NonFinite
    let (mut live, _) = Session::begin(begin_input(
        ClipboardOperationV1::CopyToClipboard,
        vec![],
        None,
    ))
    .expect("live");
    assert_eq!(
        live.feed(parsed_event(2, ParsedInputV1::Scalar(f64::INFINITY)))
            .expect_err("inf scalar")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        live.feed(parsed_event(2, ParsedInputV1::Point([0.0, f64::NAN, 0.0])))
            .expect_err("nan point")
            .code,
        ErrorCodeV1::NonFinite
    );

    // Nil component owner -> InvalidIdentity; valid component in Copy/Cut -> UnsupportedRoute
    let mut nil_comp = begin_input(ClipboardOperationV1::CopyToClipboard, vec![], None);
    nil_comp.operands.push(OperandRefV1 {
        object_id: OBJ_A,
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [0; 16],
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: 1,
        }),
    });
    assert_eq!(
        Session::begin(nil_comp).expect_err("nil component").code,
        ErrorCodeV1::InvalidIdentity
    );

    let subobj = OperandRefV1 {
        object_id: OBJ_A,
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: OBJ_A,
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 1,
        }),
    };
    assert_eq!(
        Session::begin(begin_input(ClipboardOperationV1::Cut, vec![subobj], None))
            .expect_err("subobject cut")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    // Exact MAX_TEXT_FIELD_BYTES (16,384) admitted; +1 (16,385) rejected.
    let exact_text = "a".repeat(MAX_TEXT_FIELD_BYTES);
    assert!(live
        .feed(parsed_event(2, ParsedInputV1::Text(exact_text)))
        .is_ok());
    assert_eq!(
        live.feed(parsed_event(
            3,
            ParsedInputV1::Text("a".repeat(MAX_TEXT_FIELD_BYTES + 1))
        ))
        .expect_err("text bound+1")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // Exact MAX_AGGREGATE_PAYLOAD_BYTES (33,554,432) admitted; +1 rejected on snapshot.
    let exact_blob = vec![0x41u8; MAX_AGGREGATE_PAYLOAD_BYTES];
    assert!(Session::begin(begin_input(
        ClipboardOperationV1::Paste,
        vec![],
        Some(exact_blob)
    ))
    .is_ok());

    let over_blob = vec![0x41u8; MAX_AGGREGATE_PAYLOAD_BYTES + 1];
    assert_eq!(
        Session::begin(begin_input(
            ClipboardOperationV1::Paste,
            vec![],
            Some(over_blob)
        ))
        .expect_err("payload bound+1")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // Exact MAX_TOTAL_RECORDS / MAX_OUTPUT_INSTANCES (65,536) admitted end-to-end on Paste; +1 rejected.
    assert_eq!(MAX_TOTAL_RECORDS, 65_536);
    assert_eq!(MAX_OUTPUT_INSTANCES, 65_536);
    let (mut max_paste, _) = Session::begin(begin_input(
        ClipboardOperationV1::Paste,
        vec![],
        Some(b"snap".to_vec()),
    ))
    .expect("begin max paste");
    let over_exact: Vec<ExactRefV1> = (0..=MAX_OUTPUT_INSTANCES)
        .map(|_| exact_solid(b"r", true))
        .collect();
    assert_eq!(
        max_paste
            .feed(service_reply_event(
                SESSION_S,
                2,
                1,
                FamilyServiceKindV1::DecodeFragment,
                FamilyServiceResultV1::Decoded {
                    fragment_ref: b"f".to_vec(),
                    exact_objects: over_exact,
                }
            ))
            .expect_err("65,537 output instances")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    let exact_outputs: Vec<ExactRefV1> = (0..MAX_OUTPUT_INSTANCES)
        .map(|_| exact_solid(b"r", true))
        .collect();
    let max_paste_ready = max_paste
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::DecodeFragment,
            FamilyServiceResultV1::Decoded {
                fragment_ref: b"f".to_vec(),
                exact_objects: exact_outputs,
            },
        ))
        .expect("65,536 output instances admitted");
    assert!(matches!(
        max_paste_ready.outcome,
        StepOutcomeV1::Ready { .. }
    ));

    // Derived family source bounds: CopyToClipboard (32,768) and Cut (21,845) exact admission & +1 rejection.
    assert!(Session::begin(begin_input(
        ClipboardOperationV1::CopyToClipboard,
        make_unique_ops(MAX_COPY_SOURCES_V1),
        None
    ))
    .is_ok());
    assert_eq!(
        Session::begin(begin_input(
            ClipboardOperationV1::CopyToClipboard,
            make_unique_ops(MAX_COPY_SOURCES_V1 + 1),
            None
        ))
        .expect_err("copy bound+1")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    assert!(Session::begin(begin_input(
        ClipboardOperationV1::Cut,
        make_unique_ops(MAX_CUT_SOURCES_V1),
        None
    ))
    .is_ok());
    assert_eq!(
        Session::begin(begin_input(
            ClipboardOperationV1::Cut,
            make_unique_ops(MAX_CUT_SOURCES_V1 + 1),
            None
        ))
        .expect_err("cut bound+1")
        .code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn cut_named_refusal_contradictory_ack_and_paste_admission_controls() {
    let op_a = operand(OBJ_A, 1);

    // 1. Cut WriteClipboard NamedRefusal preserves detail, appends no-delete assurance,
    //    and stays within MAX_TEXT_FIELD_BYTES even at exact max detail length (including UTF-8).
    let (mut cut_named, _) =
        Session::begin(begin_input(ClipboardOperationV1::Cut, vec![op_a], None))
            .expect("begin cut named refusal");
    let _ = cut_named
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::EncodeFragment,
            FamilyServiceResultV1::Encoded {
                fragment: b"frag".to_vec(),
            },
        ))
        .expect("encode");
    let long_detail = "é".repeat(MAX_TEXT_FIELD_BYTES / 2);
    assert_eq!(long_detail.len(), MAX_TEXT_FIELD_BYTES);
    let named_refusal_step = cut_named
        .feed(service_reply_event(
            SESSION_S,
            3,
            2,
            FamilyServiceKindV1::WriteClipboard,
            FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    code: ErrorCodeV1::ClipboardWriteFailed,
                    correlation: None,
                    field: FamilyFieldV1::ServiceReply,
                    diagnostic: long_detail,
                    retryable: false,
                },
            },
        ))
        .expect("named refusal");
    assert!(cut_named.is_closed());
    match named_refusal_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert!(error.diagnostic.len() <= MAX_TEXT_FIELD_BYTES);
            assert!(error.diagnostic.contains(MSG_CUT_NO_OBJECTS_DELETED));
        }
        other => panic!("expected Refused, got {other:?}"),
    }

    // 2. Contradictory WriteAcknowledged { written: true, reason: Some(...) } is rejected as ReplyMismatch.
    let (mut cut_contra, _) =
        Session::begin(begin_input(ClipboardOperationV1::Cut, vec![op_a], None))
            .expect("begin cut contra");
    let _ = cut_contra
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::EncodeFragment,
            FamilyServiceResultV1::Encoded {
                fragment: b"frag".to_vec(),
            },
        ))
        .expect("encode");
    assert_eq!(
        cut_contra
            .feed(service_reply_event(
                SESSION_S,
                3,
                2,
                FamilyServiceKindV1::WriteClipboard,
                FamilyServiceResultV1::WriteAcknowledged {
                    written: true,
                    reason: Some(ErrorV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        code: ErrorCodeV1::ClipboardWriteFailed,
                        correlation: None,
                        field: FamilyFieldV1::ServiceReply,
                        diagnostic: "publication failed".to_owned(),
                        retryable: false,
                    }),
                },
            ))
            .expect_err("contradictory written=true with failure reason")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert!(!cut_contra.is_closed());

    // 3. Paste rejects duplicate InputV1.operands and reserves >=1 record for decoded output.
    let mut dup_paste = begin_input(ClipboardOperationV1::Paste, vec![], Some(b"snap".to_vec()));
    dup_paste.operands = vec![op_a, op_a];
    assert_eq!(
        Session::begin(dup_paste)
            .expect_err("duplicate paste operands")
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut full_paste = begin_input(ClipboardOperationV1::Paste, vec![], Some(b"snap".to_vec()));
    full_paste.operands = make_unique_ops(MAX_TOTAL_RECORDS);
    assert_eq!(
        Session::begin(full_paste)
            .expect_err("65,536 operands leaves no room for paste output")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    let mut room_paste = begin_input(ClipboardOperationV1::Paste, vec![], Some(b"snap".to_vec()));
    room_paste.operands = make_unique_ops(MAX_TOTAL_RECORDS - 1);
    let (mut room_session, _) = Session::begin(room_paste).expect("65,535 operands admitted");
    let nurbs_curve = ExactRefV1 {
        token: b"nurbs-curve-archive-v1".to_vec(),
        geometry_kind: GeometryKindV1::Curve,
        authority: ExactAuthorityV1::ExactNurbsWithRecipe,
        recipe_valid: true,
    };
    let room_ready = room_session
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::DecodeFragment,
            FamilyServiceResultV1::Decoded {
                fragment_ref: b"frag".to_vec(),
                exact_objects: vec![nurbs_curve],
            },
        ))
        .expect("1 decoded output fits with 65,535 operands");
    assert!(matches!(room_ready.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn plan_validate_refuses_empty_token_and_invalid_recipe_paste_outputs() {
    let cases = [
        ("empty token", vec![exact_solid(b"", true)]),
        (
            "recipe_valid=false",
            vec![exact_solid(b"faceted-only", false)],
        ),
        (
            "mixed exact then empty token",
            vec![exact_solid(b"exact-1", true), exact_solid(b"", true)],
        ),
        (
            "mixed exact then recipe_valid=false",
            vec![
                exact_solid(b"exact-1", true),
                exact_solid(b"faceted-2", false),
            ],
        ),
    ];

    for (label, paste_outputs) in cases {
        let fresh_id_count = paste_outputs.len() as u32;
        let plan = PlanV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 2, DOC_D, REV_R),
            expected_operands: Vec::new(),
            consume_ids: Vec::new(),
            history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
            family: FamilyPlanV1::ClipboardCommand {
                operation: ClipboardOperationV1::Paste,
                source_ids: Vec::new(),
                encoded_or_decoded_fragment_ref: b"frag".to_vec(),
                write_ack_request: None,
                paste_outputs,
                fresh_id_count,
            },
        };
        let err = plan
            .validate()
            .expect_err(&format!("{label}: expected PlanV1::validate refusal"));
        assert_eq!(
            err.code,
            ErrorCodeV1::ExactFragmentRefused,
            "{label}: expected ExactFragmentRefused"
        );
        assert_eq!(
            err.field,
            FamilyFieldV1::ExactObjects,
            "{label}: expected ExactObjects field"
        );
    }
}

#[test]
fn paste_decode_reply_refuses_empty_token_and_invalid_recipe_and_closes_session() {
    let cases = [
        ("empty token", vec![exact_solid(b"", true)]),
        (
            "recipe_valid=false",
            vec![exact_solid(b"faceted-only", false)],
        ),
        (
            "mixed exact then empty token",
            vec![exact_solid(b"exact-1", true), exact_solid(b"", true)],
        ),
        (
            "mixed exact then recipe_valid=false",
            vec![
                exact_solid(b"exact-1", true),
                exact_solid(b"faceted-2", false),
            ],
        ),
    ];

    for (label, exact_objects) in cases {
        let (mut session, begin_step) = Session::begin(begin_input(
            ClipboardOperationV1::Paste,
            vec![],
            Some(b"header".to_vec()),
        ))
        .unwrap_or_else(|e| panic!("{label}: begin failed: {e:?}"));
        assert!(
            matches!(begin_step.outcome, StepOutcomeV1::AwaitService { .. }),
            "{label}: expected AwaitService"
        );

        let step = session
            .feed(service_reply_event(
                SESSION_S,
                2,
                1,
                FamilyServiceKindV1::DecodeFragment,
                FamilyServiceResultV1::Decoded {
                    fragment_ref: b"frag-bad".to_vec(),
                    exact_objects,
                },
            ))
            .unwrap_or_else(|e| panic!("{label}: expected terminal Refused step, got Err({e:?})"));

        assert!(
            session.is_closed(),
            "{label}: session must close on ExactFragmentRefused"
        );
        match step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal, "{label}: refusal must be terminal");
                assert_eq!(
                    error.code,
                    ErrorCodeV1::ExactFragmentRefused,
                    "{label}: expected ExactFragmentRefused"
                );
                assert_eq!(
                    error.field,
                    FamilyFieldV1::ExactObjects,
                    "{label}: expected ExactObjects field"
                );
            }
            other => panic!("{label}: expected Refused (no document effect), got {other:?}"),
        }

        let after_close = session
            .feed(parsed_event(3, ParsedInputV1::Enter))
            .expect_err("closed session must reject further events");
        assert_eq!(after_close.code, ErrorCodeV1::AlreadyComplete);
    }
}
