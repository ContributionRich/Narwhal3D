//! Integration tests for `other_commands::layer_states_session::v1` (#727).
//!
//! Exercises the real callable `v1::Session` producer across all five
//! non-Import `LayerStateManager` actions (`List`, `Save`, `Restore`, `Delete`,
//! `Rename`), `Import` exclusion, action switching with argument reset, V1
//! schema/correlation/service-reply controls, resource bounds, non-finite
//! rejection, and independent concurrent sessions.

use narwhal_command_core::other_commands::layer_states_session::v1::{
    descriptor_for_action, ActionV1, CPlaneFrameV1, ComponentKindV1, ComponentRefV1, CorrelationV1,
    ErrorCodeV1, ErrorV1, EventV1, EventValueV1, FamilyFieldV1, FamilyInputV1,
    FamilyOptionActionV1, FamilyPlanV1, FamilyServiceKindV1, FamilyServiceResultV1,
    HistoryIntentV1, InputV1, LayerIdV1, LayerRecordV1, LayerStateActionV1, LayerStateOperationV1,
    LayerStatePlanActionV1, LayerStateRequestV1, LayerStateStepKindV1, OperandRefV1, ParsedInputV1,
    PlanV1, ServiceCorrelationV1, ServiceReplyV1, Session, StepOutcomeV1, CHOOSE_ACTION_PROMPT,
    MAX_AGGREGATE_PAYLOAD_BYTES, MAX_TEXT_FIELD_BYTES, MAX_TOTAL_RECORDS, MSG_BLANK_STATE_NAME,
    MSG_IMPORT_EXCLUDED, NEW_STATE_NAME_PROMPT, SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [17; 16];
const DOC_OTHER: [u8; 16] = [99; 16];
const SESSION_S: u64 = 41;
const SESSION_ALT: u64 = 42;
const REV_R: u64 = 7;

const LAYER_L_ID: LayerIdV1 = [7; 16];
const LAYER_2_ID: LayerIdV1 = [8; 16];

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

fn layer_record(id: LayerIdV1, name: &str, visible: bool, locked: bool) -> LayerRecordV1 {
    LayerRecordV1 {
        id,
        name: name.to_owned(),
        color: [10, 20, 30, 255],
        visible,
        locked,
        plot_color: [1, 2, 3, 255],
        plot_weight: 0.25,
    }
}

fn base_input(
    action: Option<LayerStateActionV1>,
    state_names: &[&str],
    records: Vec<LayerRecordV1>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: LayerStateOperationV1::LayerStateManager,
            action,
            state_names: state_names.iter().map(|s| (*s).to_owned()).collect(),
            current_layer_records: records,
        },
    }
}

fn parsed_event(session_id: u64, request_id: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, DOC_D, REV_R),
        value: EventValueV1::Parsed(value),
    }
}

fn service_reply_event(
    session_id: u64,
    request_id: u64,
    service_request_id: u64,
    kind: FamilyServiceKindV1,
    action: LayerStateActionV1,
    records: Vec<LayerRecordV1>,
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
            result: FamilyServiceResultV1::LayerStateValidated { action, records },
        }),
    }
}

#[test]
fn descriptors_for_all_non_import_actions_pass_protocol_validation() {
    for action in [
        None,
        Some(LayerStateActionV1::List),
        Some(LayerStateActionV1::Save),
        Some(LayerStateActionV1::Restore),
        Some(LayerStateActionV1::Delete),
        Some(LayerStateActionV1::Rename),
    ] {
        let desc = descriptor_for_action(action);
        assert!(desc.validate().is_ok(), "descriptor invalid for {action:?}");
    }
}

#[test]
fn rename_old_a_then_switch_to_save_clears_arguments_and_produces_save_b() {
    let live = vec![layer_record(LAYER_L_ID, "Default", true, false)];
    let (mut session, begin_step) =
        Session::begin(base_input(None, &["A", "Existing"], live.clone())).expect("begin");
    assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert_eq!(prompt.step, LayerStateStepKindV1::ChooseAction);
            assert_eq!(prompt.active_action, None);
            assert!(prompt.staged_arguments.is_empty());
            assert_eq!(prompt.text, CHOOSE_ACTION_PROMPT);
            assert!(diagnostic.is_none());
            assert_eq!(
                actions.as_slice(),
                &[
                    ActionV1::List,
                    ActionV1::Save,
                    ActionV1::Restore,
                    ActionV1::Delete,
                    ActionV1::Rename,
                ]
            );
        }
        other => panic!("expected ChooseAction AwaitInput, got {other:?}"),
    }

    // Choose Rename.
    let rename_step = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("Rename".to_owned()),
        ))
        .expect("choose Rename");
    assert_eq!(session.active_action(), Some(LayerStateActionV1::Rename));
    assert_eq!(session.staged_arguments(), &[] as &[String]);
    match rename_step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.step, LayerStateStepKindV1::EnterStateName);
            assert_eq!(prompt.active_action, Some(LayerStateActionV1::Rename));
            assert!(prompt.staged_arguments.is_empty());
            assert_eq!(prompt.text, "Rename layer state name:");
        }
        other => panic!("expected Rename step 0 AwaitInput, got {other:?}"),
    }

    // Answer old "A".
    let new_name_step = session
        .feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::Text("A".to_owned()),
        ))
        .expect("enter old name A");
    assert_eq!(session.staged_arguments(), &["A".to_owned()]);
    match new_name_step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.step, LayerStateStepKindV1::EnterNewStateName);
            assert_eq!(prompt.active_action, Some(LayerStateActionV1::Rename));
            assert_eq!(prompt.staged_arguments, vec!["A".to_owned()]);
            assert_eq!(prompt.text, NEW_STATE_NAME_PROMPT);
        }
        other => panic!("expected Rename step 1 AwaitInput, got {other:?}"),
    }

    // Switch to Save: old argument list MUST be []!
    let save_step = session
        .feed(parsed_event(
            SESSION_S,
            4,
            ParsedInputV1::Text("Save".to_owned()),
        ))
        .expect("switch to Save");
    assert_eq!(session.active_action(), Some(LayerStateActionV1::Save));
    assert_eq!(
        session.staged_arguments(),
        &[] as &[String],
        "switching Rename -> Save must clear staged arguments to []"
    );
    match save_step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.step, LayerStateStepKindV1::EnterStateName);
            assert_eq!(prompt.active_action, Some(LayerStateActionV1::Save));
            assert_eq!(
                prompt.staged_arguments,
                Vec::<String>::new(),
                "prompt staged_arguments after switch to Save must be []"
            );
            assert_eq!(prompt.text, "Save layer state name:");
        }
        other => panic!("expected Save step 0 AwaitInput, got {other:?}"),
    }

    // Next answer "B" produces Save("B") request, NOT Rename("A", "B").
    let svc_step = session
        .feed(parsed_event(
            SESSION_S,
            5,
            ParsedInputV1::Text("B".to_owned()),
        ))
        .expect("answer B for Save");
    let pending_req = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected ValidateSave AwaitService, got {other:?}"),
    };
    assert_eq!(pending_req.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(
        pending_req.correlation,
        ServiceCorrelationV1 {
            session_id: SESSION_S,
            service_request_id: 1,
            document_id: DOC_D,
            base_revision: REV_R,
            kind: FamilyServiceKindV1::ValidateSave,
        }
    );
    assert_eq!(
        pending_req.request,
        LayerStateRequestV1::ValidateSave {
            name: "B".to_owned(),
            records: live.clone(),
        }
    );

    let ready_step = session
        .feed(service_reply_event(
            SESSION_S,
            6,
            1,
            FamilyServiceKindV1::ValidateSave,
            LayerStateActionV1::Save,
            live.clone(),
        ))
        .expect("validated Save reply");
    assert!(session.is_closed());
    match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
            assert_eq!(
                plan.history_intent,
                HistoryIntentV1::ExistingSingleRecordOnApply
            );
            assert!(plan.consume_ids.is_empty());
            assert_eq!(
                plan.family,
                FamilyPlanV1::LayerState {
                    action: LayerStatePlanActionV1::Save {
                        name: "B".to_owned(),
                        records: live,
                    },
                }
            );
            assert!(plan.validate().is_ok());
        }
        other => panic!("expected Ready Save(B) plan, got {other:?}"),
    }
}

#[test]
fn typed_action_switch_also_resets_arguments_after_rename_old() {
    let live = vec![layer_record(LAYER_L_ID, "Default", true, false)];
    let (mut session, _) = Session::begin(base_input(
        Some(LayerStateActionV1::Rename),
        &["A"],
        live.clone(),
    ))
    .expect("begin Rename");
    let _ = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::StateName("A".to_owned())),
        ))
        .expect("state name A");
    assert_eq!(session.staged_arguments(), &["A".to_owned()]);

    let switched = session
        .feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::Action(LayerStateActionV1::Save)),
        ))
        .expect("typed switch to Save");
    assert_eq!(session.staged_arguments(), &[] as &[String]);
    match switched.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.active_action, Some(LayerStateActionV1::Save));
            assert!(prompt.staged_arguments.is_empty());
        }
        other => panic!("expected AwaitInput after switch, got {other:?}"),
    }

    let svc = session
        .feed(parsed_event(
            SESSION_S,
            4,
            ParsedInputV1::Family(FamilyOptionActionV1::StateName("B".to_owned())),
        ))
        .expect("Save state B");
    assert!(matches!(
        svc.outcome,
        StepOutcomeV1::AwaitService {
            request:
                narwhal_command_core::other_commands::layer_states_session::v1::ServiceRequestV1 {
                    request: LayerStateRequestV1::ValidateSave { .. },
                    ..
                }
        }
    ));
}

#[test]
fn list_emits_read_request_with_no_undo_via_begin_text_and_enter_default() {
    // 1. Direct begin with Some(List)
    let (mut s1, step1) = Session::begin(base_input(
        Some(LayerStateActionV1::List),
        &["Base"],
        vec![],
    ))
    .expect("begin List");
    assert!(!s1.is_closed());
    let req1 = match step1.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected List AwaitService, got {other:?}"),
    };
    assert_eq!(req1.request, LayerStateRequestV1::List);
    assert_eq!(req1.correlation.kind, FamilyServiceKindV1::List);
    let ready1 = s1
        .feed(service_reply_event(
            SESSION_S,
            2,
            1,
            FamilyServiceKindV1::List,
            LayerStateActionV1::List,
            vec![],
        ))
        .expect("List reply");
    assert!(s1.is_closed());
    match ready1.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
            assert!(plan.consume_ids.is_empty());
            assert_eq!(
                plan.family,
                FamilyPlanV1::LayerState {
                    action: LayerStatePlanActionV1::List,
                }
            );
            assert!(plan.validate().is_ok());
        }
        other => panic!("expected Ready List plan, got {other:?}"),
    }

    // 2. Enter at ChooseAction defaults to List
    let (mut s2, _) = Session::begin(base_input(None, &[], vec![])).expect("begin none");
    let step2 = s2
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Enter))
        .expect("enter defaults to List");
    assert!(matches!(
        step2.outcome,
        StepOutcomeV1::AwaitService {
            request:
                narwhal_command_core::other_commands::layer_states_session::v1::ServiceRequestV1 {
                    request: LayerStateRequestV1::List,
                    ..
                }
        }
    ));
}

#[test]
fn rename_collision_missing_restore_delete_collision_and_import_exclusion_refuse() {
    let live = vec![layer_record(LAYER_L_ID, "Default", true, false)];

    // 1. Rename A -> existing B (and case-insensitive/trimmed/ß collision) refuses with zero service requests.
    for target in ["B", "  b  ", "STRASSE"] {
        let (mut session, _) = Session::begin(base_input(
            Some(LayerStateActionV1::Rename),
            &["A", "B", "Straße"],
            live.clone(),
        ))
        .expect("begin Rename");
        let _ = session
            .feed(parsed_event(
                SESSION_S,
                2,
                ParsedInputV1::Text("A".to_owned()),
            ))
            .expect("old A");
        let refused = session
            .feed(parsed_event(
                SESSION_S,
                3,
                ParsedInputV1::Text(target.to_owned()),
            ))
            .expect("colliding new name returns terminal Refused");
        assert!(session.is_closed());
        assert!(session.pending_service_request().is_none());
        match refused.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.code, ErrorCodeV1::StateNameCollision);
                assert_eq!(error.field, FamilyFieldV1::NewStateName);
            }
            other => panic!("expected StateNameCollision refusal for {target:?}, got {other:?}"),
        }
    }

    // 2. Rename A -> " a " (same canonical key) is allowed and emits ValidateRename + Ready.
    let (mut rename_ok, _) = Session::begin(base_input(
        Some(LayerStateActionV1::Rename),
        &["A", "B"],
        live.clone(),
    ))
    .expect("begin Rename");
    let _ = rename_ok
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("A".to_owned()),
        ))
        .expect("old A");
    let rename_svc = rename_ok
        .feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::Text("a".to_owned()),
        ))
        .expect("same-key rename");
    assert!(matches!(
        rename_svc.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let rename_ready = rename_ok
        .feed(service_reply_event(
            SESSION_S,
            4,
            1,
            FamilyServiceKindV1::ValidateRename,
            LayerStateActionV1::Rename,
            vec![],
        ))
        .expect("rename reply");
    assert!(matches!(
        rename_ready.outcome,
        StepOutcomeV1::Ready {
            plan: PlanV1 {
                family: FamilyPlanV1::LayerState {
                    action: LayerStatePlanActionV1::Rename { .. }
                },
                ..
            }
        }
    ));

    // 3. Save colliding name refuses before service dispatch.
    let (mut save_col, _) = Session::begin(base_input(
        Some(LayerStateActionV1::Save),
        &["Base"],
        live.clone(),
    ))
    .expect("begin Save");
    let save_refused = save_col
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text(" base ".to_owned()),
        ))
        .expect("Save collision");
    assert!(save_col.is_closed());
    assert!(save_col.pending_service_request().is_none());
    match save_refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::StateNameCollision);
        }
        other => panic!("expected Save StateNameCollision, got {other:?}"),
    }

    // 4. Missing Restore target produces Refused(MissingState) and zero layer patches/plans.
    let (mut restore_missing, _) = Session::begin(base_input(
        Some(LayerStateActionV1::Restore),
        &["Existing"],
        live.clone(),
    ))
    .expect("begin Restore");
    let restore_refused = restore_missing
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("DoesNotExist".to_owned()),
        ))
        .expect("missing Restore target");
    assert!(restore_missing.is_closed());
    assert!(restore_missing.pending_service_request().is_none());
    match restore_refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::MissingState);
        }
        other => panic!("expected MissingState refusal, got {other:?}"),
    }

    // 5. Missing Delete target produces Refused(MissingState).
    let (mut delete_missing, _) = Session::begin(base_input(
        Some(LayerStateActionV1::Delete),
        &["Existing"],
        live.clone(),
    ))
    .expect("begin Delete");
    let delete_refused = delete_missing
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("NoSuch".to_owned()),
        ))
        .expect("missing Delete target");
    assert!(delete_missing.is_closed());
    match delete_refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::MissingState);
        }
        other => panic!("expected MissingState refusal, got {other:?}"),
    }

    // 6. Import remains an explicit external route.
    let (mut import_sess, _) =
        Session::begin(base_input(None, &["Existing"], live)).expect("begin none");
    let import_refused = import_sess
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("Import".to_owned()),
        ))
        .expect("Import route refusal");
    assert!(import_sess.is_closed());
    match import_refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::ImportRouteExcluded);
            assert_eq!(error.diagnostic, MSG_IMPORT_EXCLUDED);
        }
        other => panic!("expected ImportRouteExcluded refusal, got {other:?}"),
    }
}

#[test]
fn restore_preserves_layer_l_id_and_lossless_colors_and_delete_succeeds() {
    let live = vec![
        LayerRecordV1 {
            id: LAYER_L_ID,
            name: "L".to_owned(),
            color: [11, 22, 33, 255],
            visible: true,
            locked: false,
            plot_color: [44, 55, 66, 255],
            plot_weight: 0.5,
        },
        layer_record(LAYER_2_ID, "Other", true, false),
    ];
    let restored = vec![
        LayerRecordV1 {
            id: LAYER_L_ID,
            name: "L".to_owned(),
            color: [11, 22, 33, 255],
            visible: false,
            locked: true,
            plot_color: [44, 55, 66, 255],
            plot_weight: 0.5,
        },
        layer_record(LAYER_2_ID, "Other", true, false),
    ];

    let (mut restore_sess, _) = Session::begin(base_input(
        Some(LayerStateActionV1::Restore),
        &["HiddenL"],
        live.clone(),
    ))
    .expect("begin Restore");
    let req_step = restore_sess
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("HiddenL".to_owned()),
        ))
        .expect("feed Restore name");
    assert!(matches!(
        req_step.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));

    // Service reply that mutates or drops layer L UUID must be rejected before use.
    let mut bad_id_records = restored.clone();
    bad_id_records[0].id = [99; 16];
    let snapshot_await = restore_sess.clone();
    let bad_reply_err = restore_sess
        .feed(service_reply_event(
            SESSION_S,
            3,
            1,
            FamilyServiceKindV1::ResolveRestore,
            LayerStateActionV1::Restore,
            bad_id_records,
        ))
        .expect_err("changed layer UUID must be rejected");
    assert_eq!(bad_reply_err.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(restore_sess, snapshot_await);

    // Corrected reply preserving LAYER_L_ID succeeds.
    let ready = restore_sess
        .feed(service_reply_event(
            SESSION_S,
            3,
            1,
            FamilyServiceKindV1::ResolveRestore,
            LayerStateActionV1::Restore,
            restored.clone(),
        ))
        .expect("valid Restore reply");
    assert!(restore_sess.is_closed());
    match ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.history_intent,
                HistoryIntentV1::ExistingSingleRecordOnApply
            );
            assert!(plan.consume_ids.is_empty());
            match &plan.family {
                FamilyPlanV1::LayerState {
                    action: LayerStatePlanActionV1::Restore { name, records },
                } => {
                    assert_eq!(name, "HiddenL");
                    assert_eq!(records, &restored);
                    assert_eq!(records[0].id, LAYER_L_ID);
                    assert!(!records[0].visible);
                    assert_eq!(records[0].color, [11, 22, 33, 255]);
                    assert_eq!(records[0].plot_color, [44, 55, 66, 255]);
                }
                other => panic!("expected Restore plan, got {other:?}"),
            }
            assert!(plan.validate().is_ok());
        }
        other => panic!("expected Ready Restore plan, got {other:?}"),
    }

    // Delete existing state emits ValidateDelete and Ready Delete with consume_ids=[].
    let (mut del_sess, _) = Session::begin(base_input(
        Some(LayerStateActionV1::Delete),
        &["HiddenL"],
        live,
    ))
    .expect("begin Delete");
    let _ = del_sess
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("hiddenl".to_owned()),
        ))
        .expect("feed Delete name");
    let del_ready = del_sess
        .feed(service_reply_event(
            SESSION_S,
            3,
            1,
            FamilyServiceKindV1::ValidateDelete,
            LayerStateActionV1::Delete,
            vec![],
        ))
        .expect("Delete reply");
    match del_ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert!(plan.consume_ids.is_empty());
            assert_eq!(
                plan.history_intent,
                HistoryIntentV1::ExistingSingleRecordOnApply
            );
            assert_eq!(
                plan.family,
                FamilyPlanV1::LayerState {
                    action: LayerStatePlanActionV1::Delete {
                        name: "hiddenl".to_owned(),
                    },
                }
            );
            assert!(plan.validate().is_ok());
        }
        other => panic!("expected Ready Delete plan, got {other:?}"),
    }
}

#[test]
fn two_independent_sessions_cancellation_retry_and_named_refusal() {
    let live = vec![layer_record(LAYER_L_ID, "Default", true, false)];
    let (mut s1, _) = Session::begin(base_input(
        Some(LayerStateActionV1::Rename),
        &["State1"],
        live.clone(),
    ))
    .expect("begin s1");
    let mut input2 = base_input(Some(LayerStateActionV1::Save), &["State2"], live.clone());
    input2.correlation.session_id = SESSION_ALT;
    let (mut s2, _) = Session::begin(input2).expect("begin s2");

    // Advance s1 step 0 -> staged ["State1"]. s2 must remain untouched.
    let _ = s1
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("State1".to_owned()),
        ))
        .expect("s1 old");
    assert_eq!(s1.staged_arguments(), &["State1".to_owned()]);
    assert_eq!(s2.staged_arguments(), &[] as &[String]);
    assert_eq!(s2.last_request_id(), 1);

    // Invalid-input retries on s2 leave s2 at EnterStateName and do not affect s1.
    let retry_point = s2
        .feed(parsed_event(
            SESSION_ALT,
            2,
            ParsedInputV1::Point([1.0, 2.0, 3.0]),
        ))
        .expect("point retry");
    assert!(!s2.is_closed());
    assert_eq!(s2.last_request_id(), 2);
    match retry_point.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(prompt.step, LayerStateStepKindV1::EnterStateName);
            assert!(diag.retryable);
        }
        other => panic!("expected retryable AwaitInput on Point, got {other:?}"),
    }

    // OURS (owner decision 2026-12-29): at the state-name prompt an abbreviation of an
    // option (`Re` for Restore/Rename) is the NAME, so a fresh Save session saves "Re".
    let mut input3 = base_input(Some(LayerStateActionV1::Save), &[], live.clone());
    input3.correlation.session_id = SESSION_ALT;
    let (mut s3, _) = Session::begin(input3).expect("begin s3");
    let named_re = s3
        .feed(parsed_event(
            SESSION_ALT,
            2,
            ParsedInputV1::Text("Re".to_owned()),
        ))
        .expect("abbreviation is the name");
    match named_re.outcome {
        StepOutcomeV1::AwaitService { request, .. } => {
            assert!(
                format!("{request:?}").contains("ValidateSave { name: \"Re\""),
                "{request:?}"
            );
        }
        other => panic!("expected the name Re to be saved, got {other:?}"),
    }

    let retry_blank = s2
        .feed(parsed_event(
            SESSION_ALT,
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::StateName("   ".to_owned())),
        ))
        .expect("blank state name retry");
    match retry_blank.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(diag.code, ErrorCodeV1::InvalidIdentity);
            assert_eq!(diag.diagnostic, MSG_BLANK_STATE_NAME);
            assert!(diag.retryable);
        }
        other => panic!("expected retryable blank StateName, got {other:?}"),
    }

    // s2 succeeds with valid name after retries while s1 is still waiting for NewStateName.
    let s2_svc = s2
        .feed(parsed_event(
            SESSION_ALT,
            4,
            ParsedInputV1::Text("Fresh".to_owned()),
        ))
        .expect("s2 Fresh");
    assert!(matches!(s2_svc.outcome, StepOutcomeV1::AwaitService { .. }));
    assert_eq!(s1.staged_arguments(), &["State1".to_owned()]);
    assert_eq!(s1.last_request_id(), 2);

    // s2 NamedRefusal closes s2 terminally.
    let refused = s2
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_ALT, 5, DOC_D, REV_R),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_ALT,
                    service_request_id: 1,
                    document_id: DOC_D,
                    base_revision: REV_R,
                    kind: FamilyServiceKindV1::ValidateSave,
                },
                result: FamilyServiceResultV1::NamedRefusal {
                    error: ErrorV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        code: ErrorCodeV1::UnsupportedRoute,
                        correlation: Some(corr(SESSION_ALT, 5, DOC_D, REV_R)),
                        field: FamilyFieldV1::ServiceReply,
                        diagnostic: "state owner rejected save".to_owned(),
                        retryable: false,
                    },
                },
            }),
        })
        .expect("s2 NamedRefusal");
    assert!(s2.is_closed());
    assert!(matches!(
        refused.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));

    // s1 Cancel closes s1 cleanly.
    let s1_cancel = s1
        .feed(parsed_event(SESSION_S, 3, ParsedInputV1::Cancel))
        .expect("s1 cancel");
    assert!(s1.is_closed());
    assert_eq!(s1_cancel.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(
        s1.feed(parsed_event(SESSION_S, 4, ParsedInputV1::Enter))
            .expect_err("closed s1")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn v1_contract_controls_begin_feed_plan_and_service_correlation() {
    let live = vec![layer_record(LAYER_L_ID, "Default", true, false)];

    // 1. begin with schema_version = 2 returns UnsupportedVersion and no Session.
    let mut bad_begin = base_input(None, &["Base"], live.clone());
    bad_begin.schema_version = 2;
    let err = Session::begin(bad_begin).expect_err("v2 begin must fail");
    assert_eq!(err.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);

    // begin with invalid identities, non-finite plot_weight, or non-finite frame fails cleanly.
    let mut zero_sess = base_input(None, &[], live.clone());
    zero_sess.correlation.session_id = 0;
    assert_eq!(
        Session::begin(zero_sess).expect_err("session 0").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nil_doc = base_input(None, &[], live.clone());
    nil_doc.correlation.document_id = [0u8; 16];
    assert_eq!(
        Session::begin(nil_doc).expect_err("nil doc").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_req = base_input(None, &[], live.clone());
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).expect_err("req 2").code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let mut nan_frame = base_input(None, &[], live.clone());
    nan_frame.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(nan_frame).expect_err("nan frame").code,
        ErrorCodeV1::NonFinite
    );

    let mut inf_weight = live.clone();
    inf_weight[0].plot_weight = f64::INFINITY;
    assert_eq!(
        Session::begin(base_input(None, &[], inf_weight))
            .expect_err("inf plot_weight")
            .code,
        ErrorCodeV1::NonFinite
    );

    // 2. Live no-service phase: invalid version/identity/revision/sequence/bounds/UnexpectedService leave state & watermark unchanged.
    let (mut session, begin_step) = Session::begin(base_input(
        Some(LayerStateActionV1::Save),
        &["Base"],
        live.clone(),
    ))
    .expect("begin live Save");
    assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
    let snapshot_before = session.clone();

    let mut v2_ev = parsed_event(SESSION_S, 2, ParsedInputV1::Text("Draft".to_owned()));
    v2_ev.schema_version = 2;
    assert_eq!(
        session.feed(v2_ev).expect_err("v2 event").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_before);

    let wrong_doc = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_OTHER, REV_R),
        value: EventValueV1::Parsed(ParsedInputV1::Text("Draft".to_owned())),
    };
    assert_eq!(
        session.feed(wrong_doc).expect_err("wrong doc").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before);

    let wrong_sess = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S + 1, 2, DOC_D, REV_R),
        value: EventValueV1::Parsed(ParsedInputV1::Text("Draft".to_owned())),
    };
    assert_eq!(
        session.feed(wrong_sess).expect_err("wrong session").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before);

    let stale_rev = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R + 1),
        value: EventValueV1::Parsed(ParsedInputV1::Text("Draft".to_owned())),
    };
    assert_eq!(
        session.feed(stale_rev).expect_err("stale rev").code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_before);

    assert_eq!(
        session
            .feed(parsed_event(
                SESSION_S,
                1,
                ParsedInputV1::Text("Draft".to_owned())
            ))
            .expect_err("dup req")
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        session
            .feed(parsed_event(
                SESSION_S,
                3,
                ParsedInputV1::Text("Draft".to_owned())
            ))
            .expect_err("out of order req")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(
        session
            .feed(parsed_event(
                SESSION_S,
                2,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_FIELD_BYTES + 1))
            ))
            .expect_err("oversized text")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(
        session
            .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Scalar(f64::NAN)))
            .expect_err("NaN scalar")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        session
            .feed(service_reply_event(
                SESSION_S,
                2,
                1,
                FamilyServiceKindV1::ValidateSave,
                LayerStateActionV1::Save,
                live.clone(),
            ))
            .expect_err("unsolicited service reply")
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session, snapshot_before);

    // Corrected v1 event at the same next request_id = 2 succeeds.
    let svc_step = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("Draft".to_owned()),
        ))
        .expect("corrected v1 event succeeds");
    assert_eq!(svc_step.schema_version, SCHEMA_VERSION_V1);
    assert!(matches!(
        svc_step.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let snapshot_await = session.clone();

    // 3. Pending service request Q = 1 controls.
    let mut bad_reply_ver = service_reply_event(
        SESSION_S,
        3,
        1,
        FamilyServiceKindV1::ValidateSave,
        LayerStateActionV1::Save,
        live.clone(),
    );
    if let EventValueV1::ServiceReply(ref mut r) = bad_reply_ver.value {
        r.schema_version = 2;
    }
    assert_eq!(
        session.feed(bad_reply_ver).expect_err("v2 reply").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_await);

    // Wrong Q (service_request_id = 2)
    assert_eq!(
        session
            .feed(service_reply_event(
                SESSION_S,
                3,
                2,
                FamilyServiceKindV1::ValidateSave,
                LayerStateActionV1::Save,
                live.clone(),
            ))
            .expect_err("wrong Q")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_await);

    // Wrong session in ServiceCorrelationV1
    let mut bad_reply_sess = service_reply_event(
        SESSION_S,
        3,
        1,
        FamilyServiceKindV1::ValidateSave,
        LayerStateActionV1::Save,
        live.clone(),
    );
    if let EventValueV1::ServiceReply(ref mut r) = bad_reply_sess.value {
        r.correlation.session_id = SESSION_S + 1;
    }
    assert_eq!(
        session
            .feed(bad_reply_sess)
            .expect_err("wrong svc sess")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_await);

    // Wrong base_revision
    let mut bad_reply_rev = service_reply_event(
        SESSION_S,
        3,
        1,
        FamilyServiceKindV1::ValidateSave,
        LayerStateActionV1::Save,
        live.clone(),
    );
    if let EventValueV1::ServiceReply(ref mut r) = bad_reply_rev.value {
        r.correlation.base_revision = REV_R + 1;
    }
    assert_eq!(
        session.feed(bad_reply_rev).expect_err("stale svc rev").code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_await);

    // Wrong service kind
    assert_eq!(
        session
            .feed(service_reply_event(
                SESSION_S,
                3,
                1,
                FamilyServiceKindV1::ResolveRestore,
                LayerStateActionV1::Save,
                live.clone(),
            ))
            .expect_err("wrong kind")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_await);

    // Wrong action inside LayerStateValidated
    assert_eq!(
        session
            .feed(service_reply_event(
                SESSION_S,
                3,
                1,
                FamilyServiceKindV1::ValidateSave,
                LayerStateActionV1::Restore,
                live.clone(),
            ))
            .expect_err("wrong result action")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_await);

    // Corrected v1 reply at request_id = 3 succeeds once.
    let ready_step = session
        .feed(service_reply_event(
            SESSION_S,
            3,
            1,
            FamilyServiceKindV1::ValidateSave,
            LayerStateActionV1::Save,
            live,
        ))
        .expect("corrected v1 reply succeeds");
    assert!(session.is_closed());
    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert!(plan.validate().is_ok());

    // Cloned PlanV1 with schema_version = 2 fails PlanV1::validate() with UnsupportedVersion.
    let mut bad_plan = plan.clone();
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().expect_err("v2 plan").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Mutated history_intent on Save plan fails PlanV1::validate().
    let mut bad_intent_plan = plan;
    bad_intent_plan.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        bad_intent_plan.validate().expect_err("bad intent").code,
        ErrorCodeV1::UnsupportedRoute
    );

    // Duplicate service reply or any further event after close returns AlreadyComplete.
    assert_eq!(
        session
            .feed(service_reply_event(
                SESSION_S,
                4,
                1,
                FamilyServiceKindV1::ValidateSave,
                LayerStateActionV1::Save,
                vec![],
            ))
            .expect_err("closed duplicate reply")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn reachable_resource_limits_exact_bound_admitted_and_plus_one_rejected() {
    // 1. Exact MAX_TEXT_FIELD_BYTES (16,384) admitted; 16,385 rejected.
    let exact_text = "n".repeat(MAX_TEXT_FIELD_BYTES);
    let over_text = "n".repeat(MAX_TEXT_FIELD_BYTES + 1);
    assert!(Session::begin(base_input(None, &[&exact_text], vec![])).is_ok());
    assert_eq!(
        Session::begin(base_input(None, &[&over_text], vec![]))
            .expect_err("16,385-byte state name")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 2. Exact MAX_TOTAL_RECORDS (65,536) state_names admitted; 65,537 rejected.
    let names_exact: Vec<String> = (0..MAX_TOTAL_RECORDS).map(|i| format!("s{i}")).collect();
    let mut names_over = names_exact.clone();
    names_over.push("over".to_owned());

    let input_exact_names = InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: LayerStateOperationV1::LayerStateManager,
            action: None,
            state_names: names_exact,
            current_layer_records: Vec::new(),
        },
    };
    assert!(Session::begin(input_exact_names).is_ok());

    let input_over_names = InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: LayerStateOperationV1::LayerStateManager,
            action: None,
            state_names: names_over,
            current_layer_records: Vec::new(),
        },
    };
    assert_eq!(
        Session::begin(input_over_names)
            .expect_err("65,537 state names")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 3. Exact MAX_TOTAL_RECORDS / MAX_OUTPUT_INSTANCES (65,536) layer records end-to-end Save; 65,537 rejected.
    let records_exact: Vec<LayerRecordV1> = (0..MAX_TOTAL_RECORDS)
        .map(|i| {
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
            layer_record(id, "L", true, false)
        })
        .collect();
    let mut records_over = records_exact.clone();
    let mut extra_id = [0u8; 16];
    extra_id[..8].copy_from_slice(&(MAX_TOTAL_RECORDS as u64 + 1).to_le_bytes());
    records_over.push(layer_record(extra_id, "L", true, false));

    let (mut max_save, _) = Session::begin(base_input(
        Some(LayerStateActionV1::Save),
        &[],
        records_exact.clone(),
    ))
    .expect("65,536 layer records begin");
    let _ = max_save
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("Full".to_owned()),
        ))
        .expect("65,536 layer records ValidateSave");
    let max_ready = max_save
        .feed(service_reply_event(
            SESSION_S,
            3,
            1,
            FamilyServiceKindV1::ValidateSave,
            LayerStateActionV1::Save,
            records_exact,
        ))
        .expect("65,536 layer records Ready");
    assert!(matches!(max_ready.outcome, StepOutcomeV1::Ready { .. }));

    assert_eq!(
        Session::begin(base_input(None, &[], records_over))
            .expect_err("65,537 layer records")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 4. Exact MAX_AGGREGATE_PAYLOAD_BYTES (33,554,432 = 2048 * 16,384) admitted; 33,554,433 rejected.
    let chunk_count = MAX_AGGREGATE_PAYLOAD_BYTES / MAX_TEXT_FIELD_BYTES;
    assert_eq!(
        chunk_count * MAX_TEXT_FIELD_BYTES,
        MAX_AGGREGATE_PAYLOAD_BYTES
    );
    let mut payload_names: Vec<String> = (0..chunk_count)
        .map(|i| {
            let prefix = format!("{i:04}_");
            let pad = "a".repeat(MAX_TEXT_FIELD_BYTES - prefix.len());
            format!("{prefix}{pad}")
        })
        .collect();
    let payload_exact_input = InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: LayerStateOperationV1::LayerStateManager,
            action: None,
            state_names: payload_names.clone(),
            current_layer_records: Vec::new(),
        },
    };
    assert!(Session::begin(payload_exact_input).is_ok());

    payload_names.push("x".to_owned());
    let payload_over_input = InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: LayerStateOperationV1::LayerStateManager,
            action: None,
            state_names: payload_names,
            current_layer_records: Vec::new(),
        },
    };
    assert_eq!(
        Session::begin(payload_over_input)
            .expect_err("33,554,433 payload bytes")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 5. Event Select operands bound (65,536 admitted as retryable; 65,537 rejected as LimitExceeded).
    let (mut op_sess, _) = Session::begin(base_input(None, &[], vec![])).expect("begin");
    let ops_exact: Vec<OperandRefV1> = (0..MAX_TOTAL_RECORDS)
        .map(|i| {
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
            OperandRefV1 {
                object_id: id,
                revision: 1,
                component: None,
            }
        })
        .collect();
    let mut ops_over = ops_exact.clone();
    ops_over.push(OperandRefV1 {
        object_id: [1; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [2; 16],
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: 1,
        }),
    });
    let snap = op_sess.clone();
    assert_eq!(
        op_sess
            .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Select(ops_over)))
            .expect_err("65,537 operands")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(op_sess, snap);
    let exact_sel_step = op_sess
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Select(ops_exact)))
        .expect("65,536 operands envelope admitted");
    assert!(matches!(
        exact_sel_step.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(_),
            ..
        }
    ));
}
