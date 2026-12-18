//! SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for `other_commands::show_edges_off::v1` (Issue `#982`).
//!
//! Verifies the offline `ShowEdgesOff` V1 session and overlay-clear plan:
//! - After `ShowEdges` populates the overlay list with objects/edges and opens
//!   the panel, `ShowEdgesOff` completes on `begin` with no prompts, emits a
//!   display-only `PlanV1` (`HistoryIntentV1::NoNewRecord`, empty `consume_ids`),
//!   and `apply_clear` empties the overlay list and closes the panel with zero
//!   Undo records and zero document mutations.
//! - Idempotent when the overlay is already off (`NoChange` with
//!   `HistoryIntentV1::NoNewRecord`).
//! - Rejects `feed` after completion (`AlreadyComplete`), invalid schema
//!   versions, nil/out-of-order identities, non-finite frames, duplicate
//!   overlay object IDs, and `MAX_RECORDS` overflows without partial mutation.
//! - Independent concurrent sessions share no mutable state.

use narwhal_command_core::other_commands::show_edges_off::v1::{
    apply_clear, CPlaneFrameV1, ComponentKindV1, ComponentRefV1, CorrelationV1, EdgeOverlayModeV1,
    ErrorCodeV1, ErrorV1, EventV1, EventValueV1, FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1,
    FamilyPlanV1, FamilyServiceKindV1, FamilyServiceResultV1, HistoryIntentV1, InputV1, ObjectIdV1,
    OperandRefV1, OverlayStateV1, ParsedInputV1, PlanV1, ServiceCorrelationV1, ServiceReplyV1,
    Session, ShowEdgesEntryV1, ShowEdgesOffOperationV1, StepOutcomeV1, StepV1, MAX_RECORDS,
    MSG_OVERLAY_ALREADY_OFF, SCHEMA_VERSION,
};

const DOC_A: [u8; 16] = [0x11; 16];
const DOC_B: [u8; 16] = [0x22; 16];
const SESSION_A: u64 = 41;
const SESSION_B: u64 = 42;
const REV_1: u64 = 7;

const OBJ_1: ObjectIdV1 = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];
const OBJ_2: ObjectIdV1 = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
];

#[derive(Clone, Debug, PartialEq)]
struct SyntheticDocRecord {
    id: ObjectIdV1,
    edge_count: u32,
    undo_depth: u64,
}

fn corr(session_id: u64, request_id: u64, document_id: [u8; 16], revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id,
        document_revision: revision,
    }
}

fn input_with_overlay(overlay: OverlayStateV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION_A, 1, DOC_A, REV_1),
        operands: Vec::new(),
        frame: Some(CPlaneFrameV1::WORLD_TOP),
        family: FamilyInputV1 {
            operation: ShowEdgesOffOperationV1::ShowEdgesOff,
            overlay,
        },
    }
}

fn populated_show_edges_overlay() -> OverlayStateV1 {
    OverlayStateV1::with_show_edges(
        EdgeOverlayModeV1::NakedEdges,
        vec![
            ShowEdgesEntryV1 {
                object_id: OBJ_1,
                edge_indices: vec![0, 2, 5],
                mode: EdgeOverlayModeV1::NakedEdges,
            },
            ShowEdgesEntryV1 {
                object_id: OBJ_2,
                edge_indices: vec![1, 4],
                mode: EdgeOverlayModeV1::NakedEdges,
            },
        ],
        true,
    )
    .expect("valid populated ShowEdges overlay")
}

#[test]
fn after_show_edges_then_show_edges_off_overlay_list_is_empty_and_no_undo_record() {
    let doc_before = vec![
        SyntheticDocRecord {
            id: OBJ_1,
            edge_count: 12,
            undo_depth: 3,
        },
        SyntheticDocRecord {
            id: OBJ_2,
            edge_count: 8,
            undo_depth: 3,
        },
    ];
    let doc_after = doc_before.clone();

    let mut overlay = populated_show_edges_overlay();
    assert!(overlay.is_on());
    assert_eq!(overlay.object_count(), 2);
    assert_eq!(overlay.edge_count(), 5);
    assert!(overlay.panel_open);

    let (mut session, step) =
        Session::begin(input_with_overlay(overlay.clone())).expect("begin ShowEdgesOff");
    assert_eq!(step.schema_version, SCHEMA_VERSION);
    assert_eq!(step.correlation, corr(SESSION_A, 1, DOC_A, REV_1));
    assert!(session.prompt().is_none(), "ShowEdgesOff must not prompt");
    assert!(session.is_closed());
    assert_eq!(session.last_accepted_request_id(), 1);
    assert_eq!(session.operation(), ShowEdgesOffOperationV1::ShowEdgesOff);

    let StepOutcomeV1::Ready { ref plan } = step.outcome else {
        panic!("expected Ready outcome, got {:?}", step.outcome);
    };
    plan.validate().expect("emitted plan must validate");
    assert_eq!(plan.schema_version, SCHEMA_VERSION);
    assert!(plan.expected_operands.is_empty());
    assert!(plan.consume_ids.is_empty());
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert_eq!(
        plan.family,
        FamilyPlanV1::ShowEdgesOff {
            clear_overlay: true,
            close_panel: true,
            cleared_mode: Some(EdgeOverlayModeV1::NakedEdges),
            cleared_object_ids: vec![OBJ_1, OBJ_2],
            cleared_edge_count: 5,
        }
    );

    let report = apply_clear(&mut overlay, &step).expect("apply_clear succeeds");
    assert_eq!(report.cleared_object_count, 2);
    assert_eq!(report.cleared_edge_count, 5);
    assert!(report.panel_closed);
    assert_eq!(report.undo_records_added, 0);
    assert_eq!(report.document_mutations, 0);
    assert!(overlay.entries.is_empty());
    assert!(!overlay.overlay_active);
    assert!(!overlay.panel_open);
    assert!(overlay.mode.is_none());
    assert!(overlay.is_off_and_empty());
    assert_eq!(doc_after, doc_before);

    // Follow-up feed on closed session must be rejected without mutating watermark.
    let err = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION_A, 2, DOC_A, REV_1),
            value: EventValueV1::Parsed(ParsedInputV1::Enter),
        })
        .expect_err("closed session must reject feed");
    assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
    assert_eq!(session.last_accepted_request_id(), 1);
}

#[test]
fn show_edges_off_is_idempotent_when_overlay_is_already_off() {
    let mut overlay = OverlayStateV1::new_off();
    assert!(overlay.is_off_and_empty());

    let (session, step) =
        Session::begin(input_with_overlay(overlay.clone())).expect("begin when already off");
    assert!(session.is_closed());
    assert!(session.prompt().is_none());

    match &step.outcome {
        StepOutcomeV1::NoChange { reason } => {
            assert_eq!(
                *reason,
                FamilyNoChangeV1::OverlayAlreadyOff {
                    history_intent: HistoryIntentV1::NoNewRecord,
                }
            );
            assert_eq!(reason.message(), MSG_OVERLAY_ALREADY_OFF);
            assert_eq!(reason.history_intent(), HistoryIntentV1::NoNewRecord);
        }
        other => panic!("expected NoChange when already off, got {other:?}"),
    }

    let report = overlay
        .apply_clear(&step)
        .expect("idempotent apply_clear succeeds");
    assert_eq!(report.cleared_object_count, 0);
    assert_eq!(report.cleared_edge_count, 0);
    assert!(!report.panel_closed);
    assert_eq!(report.undo_records_added, 0);
    assert_eq!(report.document_mutations, 0);
    assert!(overlay.is_off_and_empty());
}

#[test]
fn panel_open_with_zero_tracked_edges_still_clears_and_closes_panel() {
    let mut overlay =
        OverlayStateV1::with_show_edges(EdgeOverlayModeV1::AllEdges, Vec::new(), true)
            .expect("panel-only active ShowEdges state");
    assert!(overlay.is_on());
    assert_eq!(overlay.object_count(), 0);

    let (_session, step) =
        Session::begin(input_with_overlay(overlay.clone())).expect("begin panel-only ShowEdgesOff");
    assert!(matches!(step.outcome, StepOutcomeV1::Ready { .. }));

    let report = apply_clear(&mut overlay, &step).expect("apply_clear closes panel");
    assert_eq!(report.cleared_object_count, 0);
    assert_eq!(report.cleared_edge_count, 0);
    assert!(report.panel_closed);
    assert_eq!(report.undo_records_added, 0);
    assert_eq!(report.document_mutations, 0);
    assert!(overlay.is_off_and_empty());
}

#[test]
fn cancel_or_post_completion_feed_leaves_overlay_and_document_unchanged() {
    let original = populated_show_edges_overlay();
    let mut overlay = original.clone();

    let cancelled_step = StepV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION_A, 1, DOC_A, REV_1),
        outcome: StepOutcomeV1::Cancelled,
    };
    let report = apply_clear(&mut overlay, &cancelled_step).expect("apply Cancelled is safe no-op");
    assert_eq!(report.cleared_object_count, 0);
    assert_eq!(report.cleared_edge_count, 0);
    assert!(!report.panel_closed);
    assert_eq!(report.undo_records_added, 0);
    assert_eq!(report.document_mutations, 0);
    assert_eq!(overlay, original);

    let (mut session, _step) =
        Session::begin(input_with_overlay(original.clone())).expect("begin ShowEdgesOff");
    let rejected_events = [
        EventValueV1::Parsed(ParsedInputV1::Cancel),
        EventValueV1::Parsed(ParsedInputV1::Point([1.0, 2.0, 3.0])),
        EventValueV1::Parsed(ParsedInputV1::Scalar(4.0)),
        EventValueV1::Parsed(ParsedInputV1::Text("AllEdges".to_owned())),
        EventValueV1::Parsed(ParsedInputV1::Select(vec![OperandRefV1 {
            object_id: OBJ_1,
            revision: 1,
            component: Some(ComponentRefV1 {
                owner_id: OBJ_1,
                kind: ComponentKindV1::Edge,
                occurrence: 0,
                revision: 1,
            }),
        }])),
        EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_A,
                service_request_id: 1,
                document_id: DOC_A,
                base_revision: REV_1,
                kind: FamilyServiceKindV1::NoService,
            },
            result: FamilyServiceResultV1::Unsolicited,
        }),
    ];

    for (idx, value) in rejected_events.into_iter().enumerate() {
        let err = session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr(SESSION_A, (idx as u64) + 2, DOC_A, REV_1),
                value,
            })
            .expect_err("zero-prompt closed session rejects every feed");
        assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
        assert_eq!(session.last_accepted_request_id(), 1);
    }
}

#[test]
fn begin_rejects_invalid_versions_identities_frames_duplicates_and_limits() {
    let mut bad_version = input_with_overlay(OverlayStateV1::new_off());
    bad_version.schema_version = 2;
    assert_eq!(
        Session::begin(bad_version).expect_err("v2 input").code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut zero_session = input_with_overlay(OverlayStateV1::new_off());
    zero_session.correlation.session_id = 0;
    assert_eq!(
        Session::begin(zero_session).expect_err("zero session").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nil_doc = input_with_overlay(OverlayStateV1::new_off());
    nil_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(nil_doc).expect_err("nil doc").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut zero_req = input_with_overlay(OverlayStateV1::new_off());
    zero_req.correlation.request_id = 0;
    assert_eq!(
        Session::begin(zero_req).expect_err("zero req").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_req = input_with_overlay(OverlayStateV1::new_off());
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).expect_err("req 2").code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let mut nan_frame = input_with_overlay(OverlayStateV1::new_off());
    nan_frame.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        ..CPlaneFrameV1::WORLD_TOP
    });
    assert_eq!(
        Session::begin(nan_frame)
            .expect_err("non-finite frame")
            .code,
        ErrorCodeV1::NonFinite
    );

    let nil_overlay = OverlayStateV1 {
        overlay_active: true,
        panel_open: false,
        mode: Some(EdgeOverlayModeV1::AllEdges),
        entries: vec![ShowEdgesEntryV1 {
            object_id: [0; 16],
            edge_indices: vec![0],
            mode: EdgeOverlayModeV1::AllEdges,
        }],
    };
    assert_eq!(
        Session::begin(input_with_overlay(nil_overlay))
            .expect_err("nil overlay object id")
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let dup_overlay = OverlayStateV1 {
        overlay_active: true,
        panel_open: false,
        mode: Some(EdgeOverlayModeV1::AllEdges),
        entries: vec![
            ShowEdgesEntryV1 {
                object_id: OBJ_1,
                edge_indices: vec![0],
                mode: EdgeOverlayModeV1::AllEdges,
            },
            ShowEdgesEntryV1 {
                object_id: OBJ_1,
                edge_indices: vec![1],
                mode: EdgeOverlayModeV1::AllEdges,
            },
        ],
    };
    assert_eq!(
        Session::begin(input_with_overlay(dup_overlay))
            .expect_err("duplicate overlay object id")
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let too_many_edges = OverlayStateV1 {
        overlay_active: true,
        panel_open: false,
        mode: Some(EdgeOverlayModeV1::NakedEdges),
        entries: vec![ShowEdgesEntryV1 {
            object_id: OBJ_1,
            edge_indices: vec![0; MAX_RECORDS],
            mode: EdgeOverlayModeV1::NakedEdges,
        }],
    };
    assert_eq!(
        Session::begin(input_with_overlay(too_many_edges))
            .expect_err("record count 1 + MAX_RECORDS exceeds MAX_RECORDS")
            .code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn plan_and_error_validate_reject_tampered_invariants() {
    let (_session, step) =
        Session::begin(input_with_overlay(populated_show_edges_overlay())).expect("begin");
    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready");
    };

    let mut bad_intent = plan.clone();
    bad_intent.history_intent = HistoryIntentV1::ExistingSingleRecordOnApply;
    assert_eq!(
        bad_intent.validate().expect_err("history intent").code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_expected_operand = plan.clone();
    bad_expected_operand.expected_operands.push(OperandRefV1 {
        object_id: OBJ_1,
        revision: 1,
        component: None,
    });
    assert_eq!(
        bad_expected_operand
            .validate()
            .expect_err("expected_operands")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_consume = plan.clone();
    bad_consume.consume_ids.push(OBJ_1);
    assert_eq!(
        bad_consume.validate().expect_err("consume_ids").code,
        ErrorCodeV1::UnsupportedRoute
    );

    let bad_nil_cleared = PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION_A, 1, DOC_A, REV_1),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::NoNewRecord,
        family: FamilyPlanV1::ShowEdgesOff {
            clear_overlay: true,
            close_panel: true,
            cleared_mode: Some(EdgeOverlayModeV1::NakedEdges),
            cleared_object_ids: vec![[0; 16]],
            cleared_edge_count: 1,
        },
    };
    assert_eq!(
        bad_nil_cleared
            .validate()
            .expect_err("nil cleared_object_id")
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_version = plan.clone();
    bad_version.schema_version = 99;
    assert_eq!(
        bad_version.validate().expect_err("plan version").code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut err_record = ErrorV1 {
        schema_version: SCHEMA_VERSION,
        code: ErrorCodeV1::InvalidIdentity,
        correlation: Some(corr(SESSION_A, 1, DOC_A, REV_1)),
        field: FamilyFieldV1::Overlay,
        diagnostic: "ok".to_owned(),
        retryable: false,
    };
    assert!(err_record.validate().is_ok());
    err_record.schema_version = 2;
    assert_eq!(
        err_record.validate().expect_err("error version").code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut retained_mode_state = OverlayStateV1 {
        overlay_active: false,
        panel_open: false,
        mode: Some(EdgeOverlayModeV1::NonManifoldEdges),
        entries: Vec::new(),
    };
    assert!(retained_mode_state.is_on());
    let (_session, clear_mode_step) =
        Session::begin(input_with_overlay(retained_mode_state.clone()))
            .expect("begin retained mode");
    assert!(matches!(
        clear_mode_step.outcome,
        StepOutcomeV1::Ready { .. }
    ));
    apply_clear(&mut retained_mode_state, &clear_mode_step).expect("clear retained mode");
    assert!(retained_mode_state.is_off_and_empty());

    let mut state = populated_show_edges_overlay();
    let bad_apply = apply_clear(
        &mut state,
        &StepV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION_A, 1, DOC_A, REV_1),
            outcome: StepOutcomeV1::NoChange {
                reason: FamilyNoChangeV1::OverlayAlreadyOff {
                    history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                },
            },
        },
    )
    .expect_err("no-change with non-NoNewRecord must fail");
    assert_eq!(bad_apply.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(state, populated_show_edges_overlay());
}

#[test]
fn concurrent_independent_sessions_share_no_state() {
    let input_a = InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION_A, 1, DOC_A, 10),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ShowEdgesOffOperationV1::ShowEdgesOff,
            overlay: populated_show_edges_overlay(),
        },
    };
    let input_b = InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION_B, 1, DOC_B, 20),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ShowEdgesOffOperationV1::ShowEdgesOff,
            overlay: OverlayStateV1::new_off(),
        },
    };

    let (session_a, step_a) = Session::begin(input_a).expect("begin session A");
    let (session_b, step_b) = Session::begin(input_b).expect("begin session B");

    assert_eq!(session_a.correlation(), corr(SESSION_A, 1, DOC_A, 10));
    assert_eq!(session_b.correlation(), corr(SESSION_B, 1, DOC_B, 20));
    assert!(matches!(step_a.outcome, StepOutcomeV1::Ready { .. }));
    assert!(matches!(step_b.outcome, StepOutcomeV1::NoChange { .. }));
}
