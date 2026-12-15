//! Literal-witness integration tests for `other_commands::planarsrf::v1`
//! (#715). Expected values below are DERIVED controls written from the issue
//! contract and the measured Python source, asserted against the real
//! callable Rust session (never against a second call to the same planner).

use narwhal_command_core::other_commands::planarsrf::v1::*;

const DOC: [u8; 16] = [17; 16];
const RECT: [u8; 16] = [9; 16];
const RECT2: [u8; 16] = [10; 16];
const NONCURVE: [u8; 16] = [11; 16];

fn corr(session_id: u64, request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: 7,
    }
}

fn operand(id: [u8; 16], revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id,
        revision,
        component: None,
    }
}

fn exact(token: &[u8], kind: GeometryKindV1) -> ExactRefV1 {
    ExactRefV1 {
        token: token.to_vec(),
        geometry_kind: kind,
        authority: ExactAuthorityV1::ExactPlanarWithRecipe,
        recipe_valid: true,
    }
}

fn curve_fact(id: [u8; 16], revision: u64, closed: bool) -> BoundaryFactV1 {
    BoundaryFactV1 {
        operand: operand(id, revision),
        geometry_ref: exact(b"curve", GeometryKindV1::Curve),
        is_curve: true,
        is_closed: closed,
        component: None,
    }
}

fn noncurve_fact(id: [u8; 16], revision: u64) -> BoundaryFactV1 {
    BoundaryFactV1 {
        operand: operand(id, revision),
        geometry_ref: exact(b"surf", GeometryKindV1::Surface),
        is_curve: false,
        is_closed: false,
        component: None,
    }
}

fn input(session_id: u64, boundaries: Vec<BoundaryFactV1>) -> InputV1 {
    let operands = boundaries.iter().map(|f| f.operand).collect();
    InputV1 {
        schema_version: 1,
        correlation: corr(session_id, 1),
        operands,
        frame: Some(CPlaneFrameV1 {
            origin: [0.0, 0.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        }),
        family: FamilyInputV1 {
            operation: OperationV1::PlanarSrf,
            boundaries,
        },
    }
}

fn parsed(session_id: u64, request_id: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request_id),
        value: EventValueV1::Parsed(value),
    }
}

fn service_corr(session_id: u64, service_request_id: u64) -> ServiceCorrelationV1 {
    ServiceCorrelationV1 {
        session_id,
        service_request_id,
        document_id: DOC,
        base_revision: 7,
        kind: FamilyServiceKindV1::BuildPlanarSurfaces,
    }
}

fn built_reply(
    session_id: u64,
    request_id: u64,
    service_request_id: u64,
    tokens: &[&str],
) -> EventV1 {
    reply_event(
        session_id,
        request_id,
        ServiceReplyV1 {
            schema_version: 1,
            correlation: service_corr(session_id, service_request_id),
            result: FamilyServiceResultV1::PlanarSurfacesBuilt {
                results: tokens
                    .iter()
                    .map(|t| exact(t.as_bytes(), GeometryKindV1::Surface))
                    .collect(),
                ignored_ids: Vec::new(),
            },
        },
    )
}

fn reply_event(session_id: u64, request_id: u64, reply: ServiceReplyV1) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request_id),
        value: EventValueV1::ServiceReply(reply),
    }
}

fn await_input(step: &StepV1) -> (FamilyPromptV1, Option<ErrorV1>) {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => (*prompt, diagnostic.clone()),
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn ready_plan(step: StepV1) -> PlanV1 {
    match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn tokens_of(results: &[ExactRefV1]) -> Vec<Vec<u8>> {
    results.iter().map(|r| r.token.clone()).collect()
}

/// Drives a fresh S=41 session with one closed RECT boundary to AwaitService
/// at request 2, returning the session ready for a reply at request 3.
fn session_at_service() -> Session {
    let (mut session, step) = Session::begin(input(41, vec![curve_fact(RECT, 3, true)])).unwrap();
    assert_eq!(step.schema_version, 1);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    match &step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, 1);
            assert_eq!(request.correlation, service_corr(41, 1));
        }
        other => panic!("expected AwaitService, got {other:?}"),
    }
    session
}

#[test]
fn closed_rectangle_yields_one_plan_entry_keeping_its_id_and_no_consume() {
    let (mut session, step) = Session::begin(input(41, vec![curve_fact(RECT, 3, true)])).unwrap();
    assert_eq!(step.schema_version, 1);
    assert_eq!(step.correlation, corr(41, 1));
    let (prompt, diagnostic) = await_input(&step);
    assert_eq!(prompt, FamilyPromptV1::ConfirmBoundarySelection);
    assert_eq!(diagnostic, None);

    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let StepOutcomeV1::AwaitService { request } = &step.outcome else {
        panic!("expected AwaitService, got {:?}", step.outcome);
    };
    match &request.request {
        FamilyServiceRequestV1::BuildPlanarSurfaces {
            boundaries,
            absolute_tolerance,
        } => {
            assert_eq!(boundaries.len(), 1);
            assert_eq!(boundaries[0].operand.object_id, RECT);
            assert_eq!(*absolute_tolerance, 1e-7);
        }
    }

    let step = session.feed(built_reply(41, 3, 1, &["R1"])).unwrap();
    assert_eq!(step.schema_version, 1);
    let plan = ready_plan(step);
    assert_eq!(plan.schema_version, 1);
    assert_eq!(plan.correlation, corr(41, 3));
    assert!(plan.consume_ids.is_empty());
    assert_eq!(plan.expected_operands, vec![operand(RECT, 3)]);
    match &plan.family {
        FamilyPlanV1::PlanarSurfaces {
            ordered_results,
            retained_boundary_ids,
            ignored_ids,
        } => {
            assert_eq!(tokens_of(ordered_results), vec![b"R1".to_vec()]);
            assert_eq!(*retained_boundary_ids, vec![RECT]);
            assert!(ignored_ids.is_empty());
        }
    }
    assert_eq!(plan.validate(), Ok(()));
    // A cloned plan with version 2 is refused by PlanV1::validate.
    let mut tampered = plan.clone();
    tampered.schema_version = 2;
    assert_eq!(
        tampered.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert!(session.is_complete());
}

#[test]
fn two_result_response_publishes_both_in_order() {
    // Mutation verified: truncating the producer's `ordered_results` to only
    // the first result makes the exact token assertion below RED; restoring
    // `results.clone()` returns it GREEN. This locks the ordered multi-result
    // publication guarantee (#715) without an external worker report.
    let mut session = session_at_service();
    let step = session.feed(built_reply(41, 3, 1, &["R1", "R2"])).unwrap();
    let plan = ready_plan(step);
    match &plan.family {
        FamilyPlanV1::PlanarSurfaces {
            ordered_results, ..
        } => {
            assert_eq!(
                tokens_of(ordered_results),
                vec![b"R1".to_vec(), b"R2".to_vec()]
            );
        }
    }
    assert!(plan.consume_ids.is_empty());
    assert_eq!(plan.validate(), Ok(()));
}

#[test]
fn all_open_boundary_set_has_no_ready_and_recovers_by_correction() {
    let (mut session, step) = Session::begin(input(41, vec![curve_fact(RECT, 3, false)])).unwrap();
    let (prompt, diagnostic) = await_input(&step);
    assert_eq!(prompt, FamilyPromptV1::SelectPlanarCurves);
    let diagnostic = diagnostic.expect("all-open diagnostic");
    assert_eq!(diagnostic.code, ErrorCodeV1::NoClosedBoundary);
    assert!(diagnostic.retryable);
    assert_eq!(
        diagnostic.diagnostic,
        "No faces were made. Curve must be closed and planar."
    );

    // Confirming an all-open selection stays live with the diagnostic.
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let (_, diagnostic) = await_input(&step);
    assert_eq!(diagnostic.unwrap().code, ErrorCodeV1::NoClosedBoundary);

    // Corrected selection at the next request recovers the session.
    let step = session
        .feed(parsed(
            41,
            3,
            ParsedInputV1::BoundarySelection(vec![curve_fact(RECT, 3, true)]),
        ))
        .unwrap();
    let (prompt, diagnostic) = await_input(&step);
    assert_eq!(prompt, FamilyPromptV1::ConfirmBoundarySelection);
    assert_eq!(diagnostic, None);

    let step = session
        .feed(parsed(41, 4, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
    let step = session.feed(built_reply(41, 5, 1, &["R1"])).unwrap();
    let plan = ready_plan(step);
    assert_eq!(plan.expected_operands, vec![operand(RECT, 3)]);
}

#[test]
fn noncurve_omissions_are_ignored_and_never_sent_to_the_service() {
    let (mut session, step) = Session::begin(input(
        41,
        vec![curve_fact(RECT, 3, true), noncurve_fact(NONCURVE, 2)],
    ))
    .unwrap();
    let (_, diagnostic) = await_input(&step);
    assert_eq!(diagnostic, None);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    match &step.outcome {
        StepOutcomeV1::AwaitService { request } => match &request.request {
            FamilyServiceRequestV1::BuildPlanarSurfaces { boundaries, .. } => {
                assert_eq!(boundaries.len(), 1);
                assert_eq!(boundaries[0].operand.object_id, RECT);
            }
        },
        other => panic!("expected AwaitService, got {other:?}"),
    }
    let step = session.feed(built_reply(41, 3, 1, &["R1"])).unwrap();
    let plan = ready_plan(step);
    match &plan.family {
        FamilyPlanV1::PlanarSurfaces {
            retained_boundary_ids,
            ignored_ids,
            ..
        } => {
            assert_eq!(*retained_boundary_ids, vec![RECT]);
            assert_eq!(*ignored_ids, vec![NONCURVE]);
        }
    }
}

#[test]
fn begin_rejects_version_two_and_bad_identity_with_no_session() {
    let mut bad = input(41, vec![curve_fact(RECT, 3, true)]);
    bad.schema_version = 2;
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let bad = input(0, vec![curve_fact(RECT, 3, true)]);
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad = input(41, vec![curve_fact(RECT, 3, true)]);
    bad.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad = input(41, vec![curve_fact(RECT, 3, true)]);
    bad.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    // Non-finite frame fact.
    let mut bad = input(41, vec![curve_fact(RECT, 3, true)]);
    bad.frame.as_mut().unwrap().origin[0] = f64::NAN;
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    // Duplicate boundary object.
    let dup = Session::begin(input(
        41,
        vec![curve_fact(RECT, 3, true), curve_fact(RECT, 3, true)],
    ));
    assert_eq!(dup.unwrap_err().code, ErrorCodeV1::InvalidIdentity);
}

#[test]
fn stale_subobject_revision_refuses_the_whole_begin() {
    // operands pin RECT at revision 2; the boundary fact claims revision 3.
    let mut inp = input(41, vec![curve_fact(RECT, 3, true)]);
    inp.operands = vec![operand(RECT, 2)];
    assert_eq!(
        Session::begin(inp).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // Same rule for a later BoundarySelection against the pinned snapshot.
    let (mut session, _) = Session::begin(input(41, vec![curve_fact(RECT, 3, true)])).unwrap();
    let err = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::BoundarySelection(vec![curve_fact(RECT, 99, true)]),
        ))
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);
    // Prior state and watermark intact: request 2 still works when corrected.
    let step = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::BoundarySelection(vec![curve_fact(RECT, 3, true)]),
        ))
        .unwrap();
    let (_, diagnostic) = await_input(&step);
    assert_eq!(diagnostic, None);
    assert_eq!(session.boundaries()[0].operand, operand(RECT, 3));
}

#[test]
fn malformed_events_leave_state_and_watermark_unchanged() {
    let (mut session, _) = Session::begin(input(41, vec![curve_fact(RECT, 3, false)])).unwrap();

    // Version 2.
    let mut ev = parsed(
        41,
        2,
        ParsedInputV1::BoundarySelection(vec![curve_fact(RECT, 3, true)]),
    );
    ev.schema_version = 2;
    assert_eq!(
        session.feed(ev).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    // Wrong session / document / revision.
    assert_eq!(
        session
            .feed(parsed(42, 2, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut ev = parsed(41, 2, ParsedInputV1::Cancel);
    ev.correlation.document_id = [18; 16];
    assert_eq!(
        session.feed(ev).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut ev = parsed(41, 2, ParsedInputV1::Cancel);
    ev.correlation.document_revision = 8;
    assert_eq!(
        session.feed(ev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    // Duplicate and out-of-order request IDs.
    assert_eq!(
        session
            .feed(parsed(41, 1, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        session
            .feed(parsed(41, 9, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    // Oversized text and non-finite scalar.
    assert_eq!(
        session
            .feed(parsed(41, 2, ParsedInputV1::Text("x".repeat(16_385))))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(
        session
            .feed(parsed(41, 2, ParsedInputV1::Scalar(f64::INFINITY)))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        session
            .feed(parsed(41, 2, ParsedInputV1::Point([f64::NAN, 0.0, 0.0])))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    // Exact prior state: still the all-open selection, still expecting 2.
    assert_eq!(session.next_request_id(), 2);
    assert_eq!(session.boundaries().len(), 1);
    assert!(!session.boundaries()[0].is_closed);
    assert!(!session.is_complete());

    // Corrected event at the same request ID succeeds.
    let step = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::BoundarySelection(vec![curve_fact(RECT, 3, true)]),
        ))
        .unwrap();
    let (_, diagnostic) = await_input(&step);
    assert_eq!(diagnostic, None);
    assert_eq!(session.next_request_id(), 3);

    // A finite scalar is a retryable user-input diagnostic, not an error:
    // the command stays at its prompt with the selection intact.
    let step = session
        .feed(parsed(41, 3, ParsedInputV1::Scalar(2.5)))
        .unwrap();
    let (prompt, diagnostic) = await_input(&step);
    assert_eq!(prompt, FamilyPromptV1::ConfirmBoundarySelection);
    let diagnostic = diagnostic.unwrap();
    assert_eq!(diagnostic.code, ErrorCodeV1::UnsupportedRoute);
    assert!(diagnostic.retryable);
    assert_eq!(session.boundaries()[0].operand, operand(RECT, 3));
}

#[test]
fn unsolicited_reply_is_unexpected_service_and_does_not_advance() {
    let (mut session, _) = Session::begin(input(41, vec![curve_fact(RECT, 3, true)])).unwrap();
    assert_eq!(
        session
            .feed(built_reply(41, 2, 1, &["R1"]))
            .unwrap_err()
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session.next_request_id(), 2);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
}

#[test]
fn wrong_service_replies_are_refused_and_the_corrected_reply_succeeds_once() {
    let mut session = session_at_service();

    // Reply schema version 2.
    let mut ev = built_reply(41, 3, 1, &["R1"]);
    match &mut ev.value {
        EventValueV1::ServiceReply(r) => r.schema_version = 2,
        _ => unreachable!(),
    }
    assert_eq!(
        session.feed(ev).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    // Wrong service request ID.
    assert_eq!(
        session
            .feed(built_reply(41, 3, 99, &["R1"]))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    // Wrong session in the service correlation.
    assert_eq!(
        session
            .feed(built_reply(42, 3, 1, &["R1"]))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    // Stale base revision in the service correlation.
    let mut reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: ServiceCorrelationV1 {
            base_revision: 6,
            ..service_corr(41, 1)
        },
        result: FamilyServiceResultV1::PlanarSurfacesBuilt {
            results: vec![exact(b"R1", GeometryKindV1::Surface)],
            ignored_ids: Vec::new(),
        },
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, reply.clone()))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    // Service correlation session mismatch (outer event session is right).
    reply.correlation = ServiceCorrelationV1 {
        session_id: 77,
        ..service_corr(41, 1)
    };
    assert_eq!(
        session.feed(reply_event(41, 3, reply)).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    // Pending request survived every rejected reply.
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));
    assert_eq!(session.next_request_id(), 3);

    // Corrected reply succeeds once; a duplicate cannot emit a second plan.
    let step = session.feed(built_reply(41, 3, 1, &["R1"])).unwrap();
    let _ = ready_plan(step);
    assert_eq!(
        session
            .feed(built_reply(41, 4, 1, &["R1"]))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn parsed_input_while_awaiting_service_is_refused_without_advancing() {
    let mut session = session_at_service();
    assert_eq!(
        session
            .feed(parsed(41, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));
    let step = session.feed(built_reply(41, 3, 1, &["R1"])).unwrap();
    let _ = ready_plan(step);
}

#[test]
fn named_refusal_is_terminal_and_never_partial_output() {
    let mut session = session_at_service();
    let reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: 1,
                code: ErrorCodeV1::UnsupportedRoute,
                correlation: Some(corr(41, 3)),
                field: FamilyFieldV1::ServiceReply,
                diagnostic: "PlanarSrf needs the OCCT kernel".to_owned(),
                retryable: false,
            },
        }),
    };
    let step = session.feed(reply_event(41, 3, reply)).unwrap();
    match &step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert_eq!(error.code, ErrorCodeV1::ExactBuildRefused);
            assert_eq!(error.diagnostic, "PlanarSrf needs the OCCT kernel");
            assert!(*terminal);
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert_eq!(
        session
            .feed(built_reply(41, 4, 1, &["R1"]))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn wrong_exact_result_kind_is_rejected_and_pending_survives() {
    let mut session = session_at_service();
    let reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::PlanarSurfacesBuilt {
            results: vec![exact(b"C1", GeometryKindV1::Curve)],
            ignored_ids: Vec::new(),
        },
    };
    assert_eq!(
        session.feed(reply_event(41, 3, reply)).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));

    // Unknown ignored id is also a reply mismatch.
    let reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::PlanarSurfacesBuilt {
            results: vec![exact(b"R1", GeometryKindV1::Surface)],
            ignored_ids: vec![[55; 16]],
        },
    };
    assert_eq!(
        session.feed(reply_event(41, 3, reply)).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let step = session.feed(built_reply(41, 3, 1, &["R1"])).unwrap();
    let _ = ready_plan(step);
}

#[test]
fn cancellation_and_empty_confirm_close_without_a_plan() {
    let (mut session, _) = Session::begin(input(41, vec![curve_fact(RECT, 3, true)])).unwrap();
    let step = session.feed(parsed(41, 2, ParsedInputV1::Cancel)).unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert_eq!(
        session
            .feed(parsed(41, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // Explicitly confirming an empty boundary list is a closing NoChange.
    let (mut session, step) = Session::begin(input(41, Vec::new())).unwrap();
    let (_, diagnostic) = await_input(&step);
    assert_eq!(diagnostic.unwrap().code, ErrorCodeV1::NoUsableCurves);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    match &step.outcome {
        StepOutcomeV1::NoChange { reason } => {
            assert_eq!(*reason, FamilyNoChangeV1::EmptySelectionConfirmed);
        }
        other => panic!("expected NoChange, got {other:?}"),
    }
    assert!(session.is_complete());

    // Confirming only noncurve facts is a terminal NoUsableCurves refusal.
    let (mut session, _) = Session::begin(input(41, vec![noncurve_fact(NONCURVE, 2)])).unwrap();
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    match &step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert_eq!(error.code, ErrorCodeV1::NoUsableCurves);
            assert!(*terminal);
        }
        other => panic!("expected Refused, got {other:?}"),
    }
}

#[test]
fn independent_sessions_do_not_share_state() {
    let (mut a, _) = Session::begin(input(41, vec![curve_fact(RECT, 3, true)])).unwrap();
    let (mut b, _) = Session::begin(input(42, vec![curve_fact(RECT2, 5, true)])).unwrap();

    let step = a
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
    // B is untouched by A's progression.
    assert_eq!(b.next_request_id(), 2);
    assert_eq!(b.boundaries()[0].operand, operand(RECT2, 5));
    let step = b.feed(parsed(42, 2, ParsedInputV1::Cancel)).unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));

    // A still completes with its own pending request.
    let step = a.feed(built_reply(41, 3, 1, &["R1"])).unwrap();
    let plan = ready_plan(step);
    assert_eq!(plan.expected_operands, vec![operand(RECT, 3)]);
    assert_eq!(
        b.feed(parsed(42, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn record_bound_exact_admission_and_bound_plus_one_rejection() {
    // Exactly 65,536 boundary records (operands list empty, no components)
    // is admitted; 65,537 is refused at begin with LimitExceeded.
    let facts: Vec<BoundaryFactV1> = (0..MAX_TOTAL_RECORDS_V1)
        .map(|i| {
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
            curve_fact(id, 1, true)
        })
        .collect();
    let mut inp = input(41, facts);
    inp.operands = Vec::new();
    let (mut session, step) = Session::begin(inp).unwrap();
    let (_, diagnostic) = await_input(&step);
    assert_eq!(diagnostic, None);
    let step = session.feed(parsed(41, 2, ParsedInputV1::Cancel)).unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));

    let mut facts: Vec<BoundaryFactV1> = (0..MAX_TOTAL_RECORDS_V1 + 1)
        .map(|i| {
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
            curve_fact(id, 1, true)
        })
        .collect();
    let mut inp = input(41, std::mem::take(&mut facts));
    inp.operands = Vec::new();
    assert_eq!(
        Session::begin(inp).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn output_bound_uses_the_total_record_budget_and_pending_survives() {
    // One retained boundary: 65,534 results + expected + retained = the
    // exact 65,536 total-record bound. One more result is refused with
    // LimitExceeded before any plan is emitted, leaving the pending
    // request intact for a corrected reply.
    let mut session = session_at_service();
    let many: Vec<Vec<u8>> = vec![b"R".to_vec(); 65_535];
    let reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::PlanarSurfacesBuilt {
            results: many
                .iter()
                .map(|t| exact(t, GeometryKindV1::Surface))
                .collect(),
            ignored_ids: Vec::new(),
        },
    };
    assert_eq!(
        session.feed(reply_event(41, 3, reply)).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));
    assert_eq!(session.next_request_id(), 3);

    let reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::PlanarSurfacesBuilt {
            results: vec![exact(b"R", GeometryKindV1::Surface); 65_534],
            ignored_ids: Vec::new(),
        },
    };
    let step = session.feed(reply_event(41, 3, reply)).unwrap();
    let plan = ready_plan(step);
    match &plan.family {
        FamilyPlanV1::PlanarSurfaces {
            ordered_results, ..
        } => assert_eq!(ordered_results.len(), 65_534),
    }
    assert_eq!(plan.validate(), Ok(()));
}

#[test]
fn plan_validate_rejects_structural_tampering() {
    let mut session = session_at_service();
    let step = session.feed(built_reply(41, 3, 1, &["R1"])).unwrap();
    let plan = ready_plan(step);
    let mut tampered = plan.clone();
    tampered.consume_ids = vec![[0; 16]];
    assert_eq!(
        tampered.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    // A fresh nonnil deletion ID is still refused: this family retains its
    // boundary operands and must never consume them.
    let mut tampered = plan.clone();
    tampered.consume_ids = vec![[42; 16]];
    let err = tampered.validate().unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);
    assert_eq!(err.field, FamilyFieldV1::ConsumeIds);
    let mut tampered = plan;
    match &mut tampered.family {
        FamilyPlanV1::PlanarSurfaces {
            retained_boundary_ids,
            ..
        } => retained_boundary_ids.push(RECT),
    }
    assert!(tampered.validate().is_err());
}
