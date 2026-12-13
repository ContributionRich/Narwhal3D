//! #714 SrfPt V1 contract tests (literal witnesses from the issue).
//!
//! Expected prompts/kinds/plan corners below are literals from
//! `narwhal3d/surface_commands.py` (`SrfPtCmd`) and the issue witnesses, not
//! values derived from another call to the planner.

use narwhal_command_core::other_commands::srfpt::v1::{
    ComponentKindV1, ComponentRefV1, CornerSurfaceKindV1, CornerSurfaceProducerV1, CorrelationV1,
    ErrorCodeV1, ErrorV1, EventV1, EventValueV1, FamilyFieldV1, FamilyInputV1,
    FamilyOptionActionV1, FamilyPlanV1, FamilyServiceKindV1, FamilyServiceRequestV1,
    FamilyServiceResultV1, HistoryIntentV1, InputV1, OperandRefV1, ParsedInputV1, PlanV1,
    ServiceCorrelationV1, ServiceReplyV1, Session, SrfPtOperationV1, StepOutcomeV1,
    SCHEMA_VERSION_V1,
};

const DOC: [u8; 16] = [17; 16];

fn corr(session_id: u64, request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: 7,
    }
}

fn operand() -> OperandRefV1 {
    OperandRefV1 {
        object_id: [9; 16],
        revision: 7,
        component: Some(ComponentRefV1 {
            owner_id: [9; 16],
            kind: ComponentKindV1::Vertex,
            occurrence: 0,
            revision: 7,
        }),
    }
}

fn begin_input() -> InputV1 {
    InputV1 {
        schema_version: 1,
        correlation: corr(41, 1),
        operands: vec![operand()],
        frame: None,
        family: FamilyInputV1 {
            operation: SrfPtOperationV1,
        },
    }
}

fn begin_empty() -> (
    Session,
    narwhal_command_core::other_commands::srfpt::v1::StepV1,
) {
    Session::begin(begin_input()).unwrap()
}

fn parsed(session: u64, request: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session, request),
        value: EventValueV1::Parsed(value),
    }
}

fn corner(session: u64, request: u64, point: [f64; 3]) -> EventV1 {
    parsed(
        session,
        request,
        ParsedInputV1::Family(FamilyOptionActionV1::Corner(point)),
    )
}

fn enter(session: u64, request: u64) -> EventV1 {
    parsed(session, request, ParsedInputV1::Enter)
}

/// Stage three literal corners (requests 2,3,4) and Enter at the fourth
/// (request 5); returns the pending service correlation and request payload.
fn drive_to_triangle_pending(session_id: u64) -> (Session, ServiceCorrelationV1) {
    let (mut s, _) = Session::begin(InputV1 {
        correlation: corr(session_id, 1),
        ..begin_input()
    })
    .unwrap();
    s.feed(corner(session_id, 2, [0.0, 0.0, 0.0])).unwrap();
    s.feed(corner(session_id, 3, [2.0, 0.0, 0.0])).unwrap();
    s.feed(corner(session_id, 4, [2.0, 3.0, 0.0])).unwrap();
    let step = s.feed(enter(session_id, 5)).unwrap();
    match step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, 1);
            assert_eq!(
                request.request,
                FamilyServiceRequestV1::ValidateCornerSurface {
                    corners: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 3.0, 0.0]],
                    kind: CornerSurfaceKindV1::Triangle,
                }
            );
            (s, request.correlation)
        }
        other => panic!("expected AwaitService Triangle, got {:?}", other),
    }
}

fn validated_reply(
    session_id: u64,
    request: u64,
    pending: ServiceCorrelationV1,
    corners: Vec<[f64; 3]>,
    kind: CornerSurfaceKindV1,
) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: pending,
            result: FamilyServiceResultV1::CornerSurfaceValidated { corners, kind },
        }),
    }
}

// ---- begin: empty, versioned, malformed snapshots ----

#[test]
fn begin_starts_empty_at_first_corner() {
    let (session, step) = begin_empty();
    assert!(session.corners().is_empty());
    assert_eq!(step.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(step.correlation, corr(41, 1));
    match step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert_eq!(prompt.corner_index, 0);
            assert_eq!(prompt.prompt, "First corner of surface:");
            assert!(prompt.corners.is_empty());
            assert!(diagnostic.is_none());
            assert!(!actions.is_empty());
        }
        other => panic!("expected AwaitInput, got {:?}", other),
    }
}

#[test]
fn begin_version_2_is_unsupported_and_yields_no_session() {
    let mut input = begin_input();
    input.schema_version = 2;
    let err = Session::begin(input).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);
    assert_eq!(err.schema_version, 1);
}

#[test]
fn begin_malformed_snapshots_are_rejected() {
    let mut bad_session = begin_input();
    bad_session.correlation.session_id = 0;
    assert_eq!(
        Session::begin(bad_session).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_doc = begin_input();
    bad_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(bad_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_request = begin_input();
    bad_request.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_request).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let mut bad_frame = begin_input();
    bad_frame.frame = Some(
        narwhal_command_core::other_commands::srfpt::v1::CPlaneFrameV1 {
            origin: [f64::NAN, 0.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        },
    );
    assert_eq!(
        Session::begin(bad_frame).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut bad_operand = begin_input();
    bad_operand.operands = vec![OperandRefV1 {
        object_id: [0; 16],
        revision: 7,
        component: None,
    }];
    assert_eq!(
        Session::begin(bad_operand).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn begin_operand_record_bound_exact_and_over() {
    let mut at_bound = begin_input();
    at_bound.operands = (0..65_536)
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: None,
        })
        .collect();
    // Duplicate IDs with same revision are tolerated at input level; the
    // exact generic bound (65,536 records) must be admitted.
    assert!(Session::begin(at_bound).is_ok());

    let mut over = begin_input();
    over.operands = (0..65_537)
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: None,
        })
        .collect();
    assert_eq!(
        Session::begin(over).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
}

// ---- actual corners are stored (review counterexample) ----

#[test]
fn feed_stores_actual_corner_coordinates_in_order() {
    let (mut s, _) = begin_empty();
    let step = s.feed(corner(41, 2, [1.0, 2.0, 3.0])).unwrap();
    assert_eq!(s.corners(), &[[1.0, 2.0, 3.0]]);
    match step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.corner_index, 1);
            assert_eq!(prompt.prompt, "Second corner of surface:");
            assert_eq!(prompt.corners, vec![[1.0, 2.0, 3.0]]);
        }
        other => panic!("expected AwaitInput, got {:?}", other),
    }
    // Generic Point parsed input also carries its actual payload.
    let step = s
        .feed(parsed(41, 3, ParsedInputV1::Point([4.0, 5.0, 6.0])))
        .unwrap();
    assert_eq!(s.corners(), &[[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
    match step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.prompt, "Third corner of surface:");
        }
        other => panic!("expected AwaitInput, got {:?}", other),
    }
}

// ---- literal witnesses: Triangle via Enter, Bilinear via fourth corner ----

#[test]
fn witness_triangle_enter_then_validated_reply_ready_plan() {
    let (mut s, pending) = drive_to_triangle_pending(41);
    assert_eq!(
        pending,
        ServiceCorrelationV1 {
            session_id: 41,
            service_request_id: 1,
            document_id: DOC,
            base_revision: 7,
            kind: FamilyServiceKindV1::ValidateCornerSurface,
        }
    );
    let step = s
        .feed(validated_reply(
            41,
            6,
            pending,
            vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 3.0, 0.0]],
            CornerSurfaceKindV1::Triangle,
        ))
        .unwrap();
    assert_eq!(step.schema_version, 1);
    assert_eq!(step.correlation, corr(41, 6));
    match step.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(plan.schema_version, 1);
            assert_eq!(plan.correlation, corr(41, 6));
            assert_eq!(plan.expected_operands, vec![operand()]);
            assert!(plan.consume_ids.is_empty());
            assert_eq!(
                plan.history_intent,
                HistoryIntentV1::ExistingSingleRecordOnApply
            );
            assert_eq!(
                plan.family,
                FamilyPlanV1::CornerSurface {
                    kind: CornerSurfaceKindV1::Triangle,
                    corners: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 3.0, 0.0]],
                    producer: CornerSurfaceProducerV1::ExactCornerSurface,
                }
            );
            plan.validate().unwrap();
        }
        other => panic!("expected Ready Triangle, got {:?}", other),
    }
    assert!(s.is_closed());
}

#[test]
fn witness_bilinear_explicit_fourth_corner_guarded_pending() {
    let (mut s, _) = begin_empty();
    s.feed(corner(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s.feed(corner(41, 3, [2.0, 0.0, 0.0])).unwrap();
    let third = s.feed(corner(41, 4, [2.0, 3.0, 0.0])).unwrap();
    match &third.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, actions, ..
        } => {
            assert_eq!(prompt.corner_index, 3);
            assert_eq!(prompt.prompt, "Fourth corner of surface:");
            assert!(actions.contains(
                &narwhal_command_core::other_commands::srfpt::v1::ActionV1::EnterCreatesTriangle
            ));
        }
        other => panic!("expected fourth prompt, got {:?}", other),
    }
    let step = s.feed(corner(41, 5, [0.0, 3.0, 1.0])).unwrap();
    let pending = match step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(
                request.request,
                FamilyServiceRequestV1::ValidateCornerSurface {
                    corners: vec![
                        [0.0, 0.0, 0.0],
                        [2.0, 0.0, 0.0],
                        [2.0, 3.0, 0.0],
                        [0.0, 3.0, 1.0],
                    ],
                    kind: CornerSurfaceKindV1::Bilinear,
                }
            );
            request.correlation
        }
        other => panic!("expected AwaitService Bilinear, got {:?}", other),
    };
    let step = s
        .feed(validated_reply(
            41,
            6,
            pending,
            vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 3.0, 0.0],
                [0.0, 3.0, 1.0],
            ],
            CornerSurfaceKindV1::Bilinear,
        ))
        .unwrap();
    match step.outcome {
        StepOutcomeV1::Ready { plan } => assert_eq!(
            plan.family,
            FamilyPlanV1::CornerSurface {
                kind: CornerSurfaceKindV1::Bilinear,
                corners: vec![
                    [0.0, 0.0, 0.0],
                    [2.0, 0.0, 0.0],
                    [2.0, 3.0, 0.0],
                    [0.0, 3.0, 1.0],
                ],
                producer: CornerSurfaceProducerV1::ExactCornerSurface,
            }
        ),
        other => panic!("expected Ready Bilinear, got {:?}", other),
    }
}

#[test]
fn enter_after_two_corners_is_cancelled_not_triangle() {
    let (mut s, _) = begin_empty();
    s.feed(corner(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s.feed(corner(41, 3, [2.0, 0.0, 0.0])).unwrap();
    let step = s.feed(enter(41, 4)).unwrap();
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s.is_closed());
}

#[test]
fn enter_at_first_prompt_cancels() {
    let (mut s, _) = begin_empty();
    let step = s
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::Enter),
        ))
        .unwrap();
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
}

// ---- closed-first, no repeated success (review counterexample) ----

#[test]
fn closed_session_always_already_complete_first() {
    let (mut s, pending) = drive_to_triangle_pending(41);
    s.feed(validated_reply(
        41,
        6,
        pending,
        vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 3.0, 0.0]],
        CornerSurfaceKindV1::Triangle,
    ))
    .unwrap();
    // Duplicate validated reply cannot emit a second plan.
    let dup = validated_reply(
        41,
        7,
        pending,
        vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 3.0, 0.0]],
        CornerSurfaceKindV1::Triangle,
    );
    assert_eq!(s.feed(dup).unwrap_err().code, ErrorCodeV1::AlreadyComplete);
    // Even a malformed-version event on a closed session: AlreadyComplete first.
    let mut bad_version = corner(41, 8, [9.0, 9.0, 9.0]);
    bad_version.schema_version = 2;
    assert_eq!(
        s.feed(bad_version).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn cancel_closes_and_later_feed_is_already_complete() {
    let (mut s, _) = begin_empty();
    let step = s.feed(parsed(41, 2, ParsedInputV1::Cancel)).unwrap();
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(
        s.feed(corner(41, 3, [1.0, 1.0, 1.0])).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

// ---- structural rejection leaves state + watermark unchanged ----

#[test]
fn rejected_events_leave_state_and_watermark_then_corrected_works() {
    let (mut s, _) = begin_empty();
    s.feed(corner(41, 2, [1.0, 2.0, 3.0])).unwrap();
    let before = s.corners().to_vec();
    let watermark = s.last_request_id();

    // Version 2.
    let mut ev = corner(41, 3, [9.0, 9.0, 9.0]);
    ev.schema_version = 2;
    assert_eq!(
        s.feed(ev).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(s.corners(), before.as_slice());
    assert_eq!(s.last_request_id(), watermark);

    // Wrong session identity.
    assert_eq!(
        s.feed(corner(99, 3, [9.0, 9.0, 9.0])).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    // Stale revision.
    let mut stale = corner(41, 3, [9.0, 9.0, 9.0]);
    stale.correlation.document_revision = 6;
    assert_eq!(s.feed(stale).unwrap_err().code, ErrorCodeV1::StaleRevision);
    // Out of order (skip request 3).
    assert_eq!(
        s.feed(corner(41, 4, [9.0, 9.0, 9.0])).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );
    // Duplicate (replay request 2).
    assert_eq!(
        s.feed(corner(41, 2, [9.0, 9.0, 9.0])).unwrap_err().code,
        ErrorCodeV1::DuplicateRequest
    );
    // Non-finite corner.
    assert_eq!(
        s.feed(corner(41, 3, [f64::NAN, 0.0, 0.0]))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    // Oversized text.
    assert_eq!(
        s.feed(parsed(41, 3, ParsedInputV1::Text("x".repeat(16_385))))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s.corners(), before.as_slice());
    assert_eq!(s.last_request_id(), watermark);

    // Corrected event at the same next request ID still works.
    s.feed(corner(41, 3, [4.0, 5.0, 6.0])).unwrap();
    assert_eq!(s.corners(), &[[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
}

// ---- invalid-input retry (accepted event, diagnostic, stays at prompt) ----

#[test]
fn wrong_kind_input_is_retryable_diagnostic_and_advances_watermark() {
    let (mut s, _) = begin_empty();
    let step = s
        .feed(parsed(41, 2, ParsedInputV1::Text("hello".into())))
        .unwrap();
    match step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert_eq!(prompt.corner_index, 0);
            let d = diagnostic.expect("retryable diagnostic");
            assert_eq!(d.code, ErrorCodeV1::UnsupportedRoute);
            assert!(d.retryable);
            assert_eq!(d.schema_version, 1);
        }
        other => panic!("expected retry AwaitInput, got {:?}", other),
    }
    assert!(s.corners().is_empty());
    // Watermark advanced: replaying request 2 is a duplicate.
    assert_eq!(
        s.feed(corner(41, 2, [1.0, 1.0, 1.0])).unwrap_err().code,
        ErrorCodeV1::DuplicateRequest
    );
    // Scalar and Select are also retry diagnostics, not corners.
    for (req, bad) in [
        (3, ParsedInputV1::Scalar(1.5)),
        (4, ParsedInputV1::Select(vec![operand()])),
    ] {
        match s.feed(parsed(41, req, bad)).unwrap().outcome {
            StepOutcomeV1::AwaitInput { diagnostic, .. } => {
                assert_eq!(diagnostic.unwrap().code, ErrorCodeV1::UnsupportedRoute)
            }
            other => panic!("expected retry, got {:?}", other),
        }
    }
    s.feed(corner(41, 5, [7.0, 8.0, 9.0])).unwrap();
    assert_eq!(s.corners(), &[[7.0, 8.0, 9.0]]);
    // Infinity scalar is structural NonFinite (no advancement).
    assert_eq!(
        s.feed(parsed(41, 6, ParsedInputV1::Scalar(f64::INFINITY)))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    s.feed(corner(41, 6, [10.0, 0.0, 0.0])).unwrap();
}

// ---- service correlation controls ----

#[test]
fn unsolicited_reply_is_unexpected_service_without_advancement() {
    let (mut s, _) = begin_empty();
    let bogus = ServiceCorrelationV1 {
        session_id: 41,
        service_request_id: 1,
        document_id: DOC,
        base_revision: 7,
        kind: FamilyServiceKindV1::ValidateCornerSurface,
    };
    let ev = EventV1 {
        schema_version: 1,
        correlation: corr(41, 2),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: bogus,
            result: FamilyServiceResultV1::CornerSurfaceValidated {
                corners: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                kind: CornerSurfaceKindV1::Triangle,
            },
        }),
    };
    assert_eq!(s.feed(ev).unwrap_err().code, ErrorCodeV1::UnexpectedService);
    assert_eq!(s.last_request_id(), 1);
    s.feed(corner(41, 2, [1.0, 2.0, 3.0])).unwrap();
}

#[test]
fn pending_reply_mismatches_refused_then_corrected_succeeds_once() {
    let (mut s, pending) = drive_to_triangle_pending(41);
    let good_corners = vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 3.0, 0.0]];
    let wm = s.last_request_id();

    // Reply schema version 2.
    let mut ev = validated_reply(
        41,
        6,
        pending,
        good_corners.clone(),
        CornerSurfaceKindV1::Triangle,
    );
    if let EventValueV1::ServiceReply(reply) = &mut ev.value {
        reply.schema_version = 2;
    }
    assert_eq!(
        s.feed(ev).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Wrong service_request_id.
    let mut wrong_id = pending;
    wrong_id.service_request_id = 99;
    assert_eq!(
        s.feed(validated_reply(
            41,
            6,
            wrong_id,
            good_corners.clone(),
            CornerSurfaceKindV1::Triangle
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Wrong session in service correlation.
    let mut wrong_session = pending;
    wrong_session.session_id = 42;
    assert_eq!(
        s.feed(validated_reply(
            41,
            6,
            wrong_session,
            good_corners.clone(),
            CornerSurfaceKindV1::Triangle
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Stale base_revision.
    let mut stale = pending;
    stale.base_revision = 6;
    assert_eq!(
        s.feed(validated_reply(
            41,
            6,
            stale,
            good_corners.clone(),
            CornerSurfaceKindV1::Triangle
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::StaleRevision
    );

    // Payload corners/kind mismatch (including 5-corner reply > family bound).
    assert_eq!(
        s.feed(validated_reply(
            41,
            6,
            pending,
            vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            CornerSurfaceKindV1::Triangle,
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(
        s.feed(validated_reply(
            41,
            6,
            pending,
            vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 3.0, 0.0],
                [0.0, 3.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            CornerSurfaceKindV1::Bilinear,
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Parsed input other than Cancel while pending: refused, no advancement.
    assert_eq!(
        s.feed(corner(41, 6, [1.0, 1.0, 1.0])).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(s.last_request_id(), wm);
    assert_eq!(s.corners(), good_corners.as_slice());

    // Corrected reply succeeds once.
    let step = s
        .feed(validated_reply(
            41,
            6,
            pending,
            good_corners,
            CornerSurfaceKindV1::Triangle,
        ))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn named_refusal_reply_is_terminal_refused() {
    let (mut s, pending) = drive_to_triangle_pending(41);
    let error = narwhal_command_core::other_commands::srfpt::v1::ErrorV1 {
        schema_version: 1,
        code: ErrorCodeV1::InvalidCornerConfiguration,
        correlation: Some(corr(41, 6)),
        field: narwhal_command_core::other_commands::srfpt::v1::FamilyFieldV1::Corners,
        diagnostic: "the first three corners are in a line".into(),
        retryable: false,
    };
    let ev = EventV1 {
        schema_version: 1,
        correlation: corr(41, 6),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: pending,
            result: FamilyServiceResultV1::NamedRefusal {
                error: error.clone(),
            },
        }),
    };
    let step = s.feed(ev).unwrap();
    assert_eq!(
        step.outcome,
        StepOutcomeV1::Refused {
            error,
            terminal: true
        }
    );
    assert!(s.is_closed());
    assert_eq!(
        s.feed(corner(41, 7, [0.0, 0.0, 0.0])).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

fn named_refusal_event(
    session_id: u64,
    request: u64,
    pending: ServiceCorrelationV1,
    nested: Option<CorrelationV1>,
) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: pending,
            result: FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: 1,
                    code: ErrorCodeV1::InvalidCornerConfiguration,
                    correlation: nested,
                    field: FamilyFieldV1::Corners,
                    diagnostic: "the first three corners are in a line".into(),
                    retryable: false,
                },
            },
        }),
    }
}

#[test]
fn named_refusal_nested_correlation_must_match_local_session() {
    let (mut s, pending) = drive_to_triangle_pending(41);
    let watermark = s.last_request_id();

    let foreign_session = CorrelationV1 {
        session_id: 42,
        ..corr(41, 6)
    };
    let foreign_document = CorrelationV1 {
        document_id: [23; 16],
        ..corr(41, 6)
    };
    let stale_revision = CorrelationV1 {
        document_revision: 6,
        ..corr(41, 6)
    };
    let nil_document = CorrelationV1 {
        document_id: [0; 16],
        ..corr(41, 6)
    };
    let nil_session = CorrelationV1 {
        session_id: 0,
        ..corr(41, 6)
    };
    let nil_request = CorrelationV1 {
        request_id: 0,
        ..corr(41, 6)
    };
    let wrong_request = CorrelationV1 {
        request_id: 7,
        ..corr(41, 6)
    };

    for (nested, code) in [
        (foreign_session, ErrorCodeV1::InvalidIdentity),
        (foreign_document, ErrorCodeV1::InvalidIdentity),
        (stale_revision, ErrorCodeV1::StaleRevision),
        (nil_document, ErrorCodeV1::InvalidIdentity),
        (nil_session, ErrorCodeV1::InvalidIdentity),
        (nil_request, ErrorCodeV1::InvalidIdentity),
        (wrong_request, ErrorCodeV1::ReplyMismatch),
    ] {
        let err = s
            .feed(named_refusal_event(41, 6, pending, Some(nested)))
            .unwrap_err();
        assert_eq!(err.code, code, "nested correlation {nested:?}");
        assert!(
            !s.is_closed(),
            "nested correlation {nested:?} closed the session"
        );
        assert_eq!(s.last_request_id(), watermark);
    }

    // The pending request survives every rejection: a corrected reply at the
    // same request ID is accepted as terminal once.
    let step = s
        .feed(named_refusal_event(41, 6, pending, Some(corr(41, 6))))
        .unwrap();
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));
    assert!(s.is_closed());
}

#[test]
fn named_refusal_without_nested_correlation_remains_terminal() {
    let (mut s, pending) = drive_to_triangle_pending(41);
    let step = s.feed(named_refusal_event(41, 6, pending, None)).unwrap();
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));
    assert!(s.is_closed());
}

#[test]
fn cancel_while_awaiting_service_closes() {
    let (mut s, _pending) = drive_to_triangle_pending(41);
    let step = s.feed(parsed(41, 6, ParsedInputV1::Cancel)).unwrap();
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s.is_closed());
}

// ---- Plan::validate ----

#[test]
fn plan_validate_rejects_version_kind_and_consume_mutations() {
    let (mut s, pending) = drive_to_triangle_pending(41);
    let step = s
        .feed(validated_reply(
            41,
            6,
            pending,
            vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 3.0, 0.0]],
            CornerSurfaceKindV1::Triangle,
        ))
        .unwrap();
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {:?}", other),
    };
    plan.validate().unwrap();

    let mut v2: PlanV1 = plan.clone();
    v2.schema_version = 2;
    assert_eq!(
        v2.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut two_corners: PlanV1 = plan.clone();
    let FamilyPlanV1::CornerSurface { corners, .. } = &mut two_corners.family;
    corners.truncate(2);
    assert_eq!(
        two_corners.validate().unwrap_err().code,
        ErrorCodeV1::InsufficientCorners
    );

    let mut wrong_kind: PlanV1 = plan.clone();
    let FamilyPlanV1::CornerSurface { kind, .. } = &mut wrong_kind.family;
    *kind = CornerSurfaceKindV1::Bilinear;
    assert_eq!(
        wrong_kind.validate().unwrap_err().code,
        ErrorCodeV1::InvalidCornerConfiguration
    );

    let mut consuming: PlanV1 = plan.clone();
    consuming.consume_ids = vec![[3; 16]];
    assert_eq!(
        consuming.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut wrong_history: PlanV1 = plan;
    wrong_history.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        wrong_history.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );
}

// ---- independent sessions ----

#[test]
fn independent_sessions_do_not_share_corners_or_counters() {
    let (mut a, _) = Session::begin(begin_input()).unwrap();
    let (mut b, _) = Session::begin(InputV1 {
        correlation: corr(42, 1),
        operands: vec![],
        ..begin_input()
    })
    .unwrap();
    a.feed(corner(41, 2, [1.0, 0.0, 0.0])).unwrap();
    b.feed(corner(42, 2, [9.0, 9.0, 9.0])).unwrap();
    a.feed(corner(41, 3, [2.0, 0.0, 0.0])).unwrap();
    assert_eq!(a.corners(), &[[1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]);
    assert_eq!(b.corners(), &[[9.0, 9.0, 9.0]]);
    // Cross-session event is identity-rejected on A.
    assert_eq!(
        a.feed(corner(42, 4, [0.0, 0.0, 0.0])).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    // B's watermark is its own: request 3 works there.
    b.feed(corner(42, 3, [8.0, 8.0, 8.0])).unwrap();
    assert_eq!(b.corners(), &[[9.0, 9.0, 9.0], [8.0, 8.0, 8.0]]);
}
