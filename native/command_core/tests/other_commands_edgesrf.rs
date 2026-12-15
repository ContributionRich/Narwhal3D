//! #716 `EdgeSrf` V1 session: envelope, ordering and exact-plan tests.
//!
//! Every expectation here is a DERIVED control from the documented V1
//! contract and the READ compatibility source (`EdgeSrfCmd`, `make_edge_srf`);
//! no reference-application experiment is claimed.
use narwhal_command_core::other_commands::edgesrf::v1::*;

const DOC: [u8; 16] = [17; 16];
const REV: u64 = 7;

fn corr(session: u64, request: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: session,
        request_id: request,
        document_id: DOC,
        document_revision: REV,
    }
}

/// One exact curve boundary fact: byte-ID operand at revision 7 carrying an
/// edge occurrence of itself, token `E<occurrence>`.
fn fact(token: &[u8], object: u8, occurrence: u32) -> EdgeFactV1 {
    EdgeFactV1 {
        operand: OperandRefV1 {
            object_id: [object; 16],
            revision: REV,
            component: None,
        },
        geometry_ref: ExactRefV1 {
            token: token.to_vec(),
            geometry_kind: GeometryKindV1::Curve,
            authority: ExactAuthorityV1::ExactNurbsWithRecipe,
            recipe_valid: true,
        },
        edge_occurrence: Some(ComponentRefV1 {
            owner_id: [object; 16],
            kind: ComponentKindV1::Edge,
            occurrence,
            revision: REV,
        }),
        is_curve: true,
    }
}

fn surface(token: &[u8]) -> ExactRefV1 {
    ExactRefV1 {
        token: token.to_vec(),
        geometry_kind: GeometryKindV1::Surface,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    }
}

fn input(session: u64, boundaries: Vec<EdgeFactV1>) -> InputV1 {
    InputV1 {
        schema_version: 1,
        correlation: corr(session, 1),
        operands: boundaries.iter().map(|fact| fact.operand).collect(),
        frame: None,
        family: FamilyInputV1 {
            operation: OperationV1::EdgeSrf,
            boundaries,
        },
    }
}

fn begin(session: u64, boundaries: Vec<EdgeFactV1>) -> (Session, StepV1) {
    Session::begin(input(session, boundaries)).expect("snapshot is admissible")
}

fn parsed(session: u64, request: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session, request),
        value: EventValueV1::Parsed(value),
    }
}

fn reply(
    session: u64,
    request: u64,
    service: ServiceCorrelationV1,
    result: FamilyServiceResultV1,
) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session, request),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: service,
            result,
        }),
    }
}

fn confirm(session: &mut Session, session_id: u64, request: u64) -> ServiceRequestV1 {
    match session.feed(parsed(session_id, request, ParsedInputV1::ConfirmSelection)) {
        Ok(StepV1 {
            schema_version: 1,
            outcome: StepOutcomeV1::AwaitService { request },
            ..
        }) => request,
        other => panic!("expected AwaitService, got {other:?}"),
    }
}

fn await_input_code(step: &StepV1) -> Option<ErrorCodeV1> {
    match &step.outcome {
        StepOutcomeV1::AwaitInput { diagnostic, .. } => diagnostic.as_ref().map(|error| error.code),
        _ => None,
    }
}

fn built(session: &mut Session, session_id: u64, request: u64) -> PlanV1 {
    let pending = session
        .pending_request()
        .expect("a request is pending")
        .correlation;
    match session.feed(reply(
        session_id,
        request,
        pending,
        FamilyServiceResultV1::EdgeSurfaceBuilt {
            surface: surface(b"S0"),
        },
    )) {
        Ok(StepV1 {
            schema_version: 1,
            outcome: StepOutcomeV1::Ready { plan },
            ..
        }) => plan,
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn begin_with_schema_version_2_is_unsupported_and_creates_no_session() {
    let mut bad = input(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    bad.schema_version = 2;
    let error = Session::begin(bad).unwrap_err();
    assert_eq!(error.code, ErrorCodeV1::UnsupportedVersion);
    assert_eq!(error.schema_version, 1);
}

#[test]
fn begin_requires_request_1_nonzero_session_and_non_nil_document() {
    let mut bad_request = input(41, vec![]);
    bad_request.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_request).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );
    let mut zero_session = input(41, vec![]);
    zero_session.correlation.session_id = 0;
    assert_eq!(
        Session::begin(zero_session).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut nil_doc = input(41, vec![]);
    nil_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(nil_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn four_exact_square_boundaries_survive_in_order_into_a_validated_plan() {
    let facts: Vec<EdgeFactV1> = (0..4u32)
        .map(|i| fact(format!("E{i}").as_bytes(), (i + 1) as u8, i))
        .collect();
    let (mut session, step) = begin(41, facts.clone());
    assert_eq!(step.schema_version, 1);
    assert_eq!(step.correlation, corr(41, 1));
    assert_eq!(await_input_code(&step), None);
    assert_eq!(session.next_request_id(), 2);

    let request = confirm(&mut session, 41, 2);
    assert_eq!(request.schema_version, 1);
    assert_eq!(
        request.correlation,
        ServiceCorrelationV1 {
            session_id: 41,
            service_request_id: 1,
            document_id: DOC,
            base_revision: REV,
            kind: FamilyServiceKindV1::BuildEdgeSurface,
        }
    );
    let FamilyServiceRequestV1::BuildEdgeSurface { boundaries } = &request.request;
    assert_eq!(boundaries, &facts);
    let tokens: Vec<&[u8]> = boundaries
        .iter()
        .map(|boundary| boundary.geometry_ref.token.as_slice())
        .collect();
    assert_eq!(tokens, [b"E0".as_slice(), b"E1", b"E2", b"E3"]);

    let plan = built(&mut session, 41, 3);
    assert_eq!(plan.schema_version, 1);
    assert_eq!(plan.correlation, corr(41, 3));
    assert_eq!(plan.consume_ids, Vec::<[u8; 16]>::new());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        plan.expected_operands,
        facts.iter().map(|fact| fact.operand).collect::<Vec<_>>()
    );
    match &plan.family {
        FamilyPlanV1::EdgeSurface {
            ordered_boundary_refs,
            surface: built_surface,
            producer: ProducerV1::ExactEdgePatch,
        } => {
            assert_eq!(ordered_boundary_refs, &facts);
            assert_eq!(built_surface, &surface(b"S0"));
        }
    }
    plan.validate().expect("emitted plan validates");
    assert!(session.is_closed());

    // A cloned plan restamped to version 2 must not validate.
    let mut restamped = plan.clone();
    restamped.schema_version = 2;
    assert_eq!(
        restamped.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
}

#[test]
fn two_and_three_boundaries_use_the_same_ordered_request_shape() {
    for count in 2..=3usize {
        let facts: Vec<EdgeFactV1> = (0..count as u32)
            .map(|i| fact(format!("E{i}").as_bytes(), (i + 1) as u8, i))
            .collect();
        let (mut session, _) = begin(41, vec![]);
        let step = session
            .feed(parsed(
                41,
                2,
                ParsedInputV1::BoundarySelection(facts.clone()),
            ))
            .unwrap();
        assert_eq!(step.schema_version, 1);
        assert_eq!(await_input_code(&step), None);
        let request = confirm(&mut session, 41, 3);
        let FamilyServiceRequestV1::BuildEdgeSurface { boundaries } = &request.request;
        assert_eq!(boundaries, &facts);
        let plan = built(&mut session, 41, 4);
        plan.validate().unwrap();
    }
}

#[test]
fn five_boundaries_never_reach_a_request() {
    // At begin: no session, named InvalidBoundaryCount refusal.
    let five: Vec<EdgeFactV1> = (0..5u32).map(|i| fact(b"E", (i + 1) as u8, i)).collect();
    assert_eq!(
        Session::begin(input(41, five)).unwrap_err().code,
        ErrorCodeV1::InvalidBoundaryCount
    );
    // Live: a fifth pick is a retryable diagnostic; zero requests for five.
    let four: Vec<EdgeFactV1> = (0..4u32).map(|i| fact(b"E", (i + 1) as u8, i)).collect();
    let (mut session, _) = begin(41, four);
    let step = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::BoundarySelection(vec![fact(b"E4", 5, 4)]),
        ))
        .unwrap();
    assert_eq!(
        await_input_code(&step),
        Some(ErrorCodeV1::InvalidBoundaryCount)
    );
    assert_eq!(session.accepted_boundaries().len(), 4);
    assert!(session.pending_request().is_none());
    // The held four can still be confirmed as a four-boundary request.
    let request = confirm(&mut session, 41, 3);
    let FamilyServiceRequestV1::BuildEdgeSurface { boundaries } = &request.request;
    assert_eq!(boundaries.len(), 4);
}

#[test]
fn mixed_surface_and_noncurve_records_are_named_refusals() {
    let mut surface_fact = fact(b"E0", 1, 0);
    surface_fact.is_curve = false;
    surface_fact.geometry_ref.geometry_kind = GeometryKindV1::Surface;
    assert_eq!(
        Session::begin(input(41, vec![surface_fact.clone()]))
            .unwrap_err()
            .code,
        ErrorCodeV1::NotCurveBoundary
    );
    // Live: a batch containing one bad fact is refused atomically.
    let (mut session, _) = begin(41, vec![]);
    let step = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::BoundarySelection(vec![fact(b"E0", 1, 0), surface_fact]),
        ))
        .unwrap();
    assert_eq!(await_input_code(&step), Some(ErrorCodeV1::NotCurveBoundary));
    assert!(session.accepted_boundaries().is_empty());
    assert!(session.pending_request().is_none());
    // Invalid recipe / empty token are likewise not assumed exact.
    let mut no_recipe = fact(b"E1", 2, 1);
    no_recipe.geometry_ref.recipe_valid = false;
    let step = session
        .feed(parsed(
            41,
            3,
            ParsedInputV1::BoundarySelection(vec![no_recipe]),
        ))
        .unwrap();
    assert_eq!(await_input_code(&step), Some(ErrorCodeV1::NotCurveBoundary));
}

#[test]
fn stale_or_face_edge_occurrences_cannot_be_reused() {
    let mut face = fact(b"E0", 1, 0);
    face.edge_occurrence = Some(ComponentRefV1 {
        kind: ComponentKindV1::Face,
        ..face.edge_occurrence.unwrap()
    });
    assert_eq!(
        Session::begin(input(41, vec![face])).unwrap_err().code,
        ErrorCodeV1::NotCurveBoundary
    );

    let mut stale = fact(b"E0", 1, 0);
    stale.edge_occurrence = Some(ComponentRefV1 {
        revision: REV - 1,
        ..stale.edge_occurrence.unwrap()
    });
    assert_eq!(
        Session::begin(input(41, vec![stale])).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // Re-picking the same occurrence live is an atomic diagnostic.
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0)]);
    let step = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::BoundarySelection(vec![fact(b"E0", 1, 0)]),
        ))
        .unwrap();
    assert_eq!(await_input_code(&step), Some(ErrorCodeV1::InvalidIdentity));
    assert_eq!(session.accepted_boundaries().len(), 1);

    // Both component spellings present must name the same picked edge.
    let mut conflicting = fact(b"E0", 1, 0);
    conflicting.operand.component = Some(ComponentRefV1 {
        owner_id: [1; 16],
        kind: ComponentKindV1::Edge,
        occurrence: 99,
        revision: REV,
    });
    assert_eq!(
        Session::begin(input(41, vec![conflicting]))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut agreeing = fact(b"E0", 1, 0);
    agreeing.operand.component = agreeing.edge_occurrence;
    Session::begin(input(41, vec![agreeing])).expect("agreeing component spellings admit");
}

#[test]
fn exact_authority_and_component_owner_must_match_the_typed_facts() {
    // A planar authority cannot stand in for an edge curve.
    let mut planar_curve = fact(b"E0", 1, 0);
    planar_curve.geometry_ref.authority = ExactAuthorityV1::ExactPlanarWithRecipe;
    assert_eq!(
        Session::begin(input(41, vec![planar_curve]))
            .unwrap_err()
            .code,
        ErrorCodeV1::NotCurveBoundary
    );

    // A component must belong to the operand object it was resolved from.
    let mut foreign_edge = fact(b"E0", 1, 0);
    foreign_edge.edge_occurrence = Some(ComponentRefV1 {
        owner_id: [9; 16],
        ..foreign_edge.edge_occurrence.unwrap()
    });
    assert_eq!(
        Session::begin(input(41, vec![foreign_edge]))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut foreign_operand = fact(b"E0", 1, 0);
    foreign_operand.edge_occurrence = None;
    foreign_operand.operand.component = Some(ComponentRefV1 {
        owner_id: [9; 16],
        kind: ComponentKindV1::Edge,
        occurrence: 0,
        revision: REV,
    });
    assert_eq!(
        Session::begin(input(41, vec![foreign_operand]))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    // Planar authority is valid for a planar surface result, not a polysurface.
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    let pending = confirm(&mut session, 41, 2).correlation;
    let mut planar_polysurface = surface(b"S0");
    planar_polysurface.geometry_kind = GeometryKindV1::Polysurface;
    planar_polysurface.authority = ExactAuthorityV1::ExactPlanarWithRecipe;
    assert_eq!(
        session
            .feed(reply(
                41,
                3,
                pending,
                FamilyServiceResultV1::EdgeSurfaceBuilt {
                    surface: planar_polysurface
                }
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    let mut planar_surface = surface(b"S1");
    planar_surface.authority = ExactAuthorityV1::ExactPlanarWithRecipe;
    let step = session
        .feed(reply(
            41,
            3,
            pending,
            FamilyServiceResultV1::EdgeSurfaceBuilt {
                surface: planar_surface,
            },
        ))
        .unwrap();
    match step.outcome {
        StepOutcomeV1::Ready { plan } => plan.validate().unwrap(),
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn resource_limits_admit_the_exact_bound_and_reject_one_more() {
    // Text: exactly MAX_TEXT_BYTES_V1 is admitted (as a non-terminal route).
    let (mut session, _) = begin(41, vec![]);
    let step = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1)),
        ))
        .unwrap();
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::Refused {
            terminal: false,
            ..
        }
    ));
    assert_eq!(
        session
            .feed(parsed(
                41,
                3,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1 + 1))
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session.next_request_id(), 3);

    // Records: exactly MAX_TOTAL_RECORDS_V1 operands are admitted.
    let operand = OperandRefV1 {
        object_id: [1; 16],
        revision: REV,
        component: None,
    };
    let (mut session, _) = begin(41, vec![]);
    session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Select(vec![operand; MAX_TOTAL_RECORDS_V1]),
        ))
        .unwrap();
    assert_eq!(
        session
            .feed(parsed(
                41,
                3,
                ParsedInputV1::Select(vec![operand; MAX_TOTAL_RECORDS_V1 + 1])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session.next_request_id(), 3);

    // Payload: exactly MAX_PAYLOAD_BYTES_V1 across boundary tokens is admitted.
    let half = MAX_PAYLOAD_BYTES_V1 / 2;
    let exact = vec![fact(&vec![0u8; half], 1, 0), fact(&vec![0u8; half], 2, 1)];
    let (_, step) = Session::begin(input(41, exact)).unwrap();
    assert_eq!(step.schema_version, 1);
    let over = vec![
        fact(&vec![0u8; half], 1, 0),
        fact(&vec![0u8; half + 1], 2, 1),
    ];
    assert_eq!(
        Session::begin(input(41, over)).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn bad_version_identity_or_revision_events_leave_state_and_watermark_intact() {
    let (mut session, _) = begin(41, vec![]);
    let good = vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)];

    let mut version2 = parsed(41, 2, ParsedInputV1::BoundarySelection(good.clone()));
    version2.schema_version = 2;
    assert_eq!(
        session.feed(version2).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut wrong_session = parsed(42, 2, ParsedInputV1::BoundarySelection(good.clone()));
    assert_eq!(
        session.feed(wrong_session).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    wrong_session = parsed(41, 2, ParsedInputV1::BoundarySelection(good.clone()));
    wrong_session.correlation.document_id = [99; 16];
    assert_eq!(
        session.feed(wrong_session).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut stale_revision = parsed(41, 2, ParsedInputV1::BoundarySelection(good.clone()));
    stale_revision.correlation.document_revision = REV + 1;
    assert_eq!(
        session.feed(stale_revision).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // Nothing advanced: the corrected request-2 event still works.
    assert_eq!(session.next_request_id(), 2);
    assert!(session.accepted_boundaries().is_empty());
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::BoundarySelection(good)))
        .unwrap();
    assert_eq!(await_input_code(&step), None);
    assert_eq!(session.accepted_boundaries().len(), 2);
    assert_eq!(session.next_request_id(), 3);
}

#[test]
fn duplicate_and_out_of_order_requests_are_rejected_without_advancing() {
    let (mut session, _) = begin(41, vec![]);
    assert_eq!(
        session
            .feed(parsed(41, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::BoundarySelection(vec![fact(b"E0", 1, 0)]),
        ))
        .unwrap();
    assert_eq!(
        session
            .feed(parsed(
                41,
                2,
                ParsedInputV1::BoundarySelection(vec![fact(b"E1", 2, 1)]),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(session.accepted_boundaries().len(), 1);
    assert_eq!(session.next_request_id(), 3);
}

#[test]
fn nonfinite_and_oversized_events_are_rejected_with_the_watermark_intact() {
    let (mut session, _) = begin(41, vec![]);
    assert_eq!(
        session
            .feed(parsed(41, 2, ParsedInputV1::Point([f64::NAN, 0.0, 0.0])))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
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
            .feed(parsed(
                41,
                2,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1 + 1))
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session.next_request_id(), 2);
    // A finite generic point is a non-terminal unsupported route, not a plan.
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::Point([0.0, 0.0, 0.0])))
        .unwrap();
    match step.outcome {
        StepOutcomeV1::Refused {
            error,
            terminal: false,
        } => assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute),
        other => panic!("expected non-terminal Refused, got {other:?}"),
    }
    assert!(!session.is_closed());
}

#[test]
fn confirm_with_one_boundary_is_a_retryable_diagnostic_then_succeeds() {
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0)]);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert_eq!(
        await_input_code(&step),
        Some(ErrorCodeV1::InvalidBoundaryCount)
    );
    assert!(session.pending_request().is_none());
    session
        .feed(parsed(
            41,
            3,
            ParsedInputV1::BoundarySelection(vec![fact(b"E1", 2, 1)]),
        ))
        .unwrap();
    let request = confirm(&mut session, 41, 4);
    let FamilyServiceRequestV1::BuildEdgeSurface { boundaries } = &request.request;
    assert_eq!(boundaries.len(), 2);
}

#[test]
fn confirm_with_no_boundaries_and_cancel_close_the_session() {
    let (mut session, _) = begin(41, vec![]);
    let step = session.feed(parsed(41, 2, ParsedInputV1::Enter)).unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    // Closed sessions are checked first, even for a version-2 event.
    let mut late = parsed(41, 3, ParsedInputV1::Cancel);
    late.schema_version = 2;
    assert_eq!(
        session.feed(late).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );

    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0)]);
    let step = session.feed(parsed(41, 2, ParsedInputV1::Cancel)).unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
}

#[test]
fn empty_boundary_selection_is_no_change_and_closes_the_session() {
    let (mut session, _) = begin(41, vec![]);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::BoundarySelection(vec![])))
        .unwrap();
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoBoundariesSelected
        }
    ));
    // The V1 contract closes on NoChange: no re-emission, no revival.
    assert!(session.is_closed());
    assert_eq!(
        session
            .feed(parsed(
                41,
                3,
                ParsedInputV1::BoundarySelection(vec![fact(b"E0", 1, 0)])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn parsed_events_while_pending_are_refused_without_advancing() {
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    let pending = confirm(&mut session, 41, 2).correlation;
    for value in [
        ParsedInputV1::Cancel,
        ParsedInputV1::ConfirmSelection,
        ParsedInputV1::BoundarySelection(vec![fact(b"E2", 3, 2)]),
    ] {
        assert_eq!(
            session.feed(parsed(41, 3, value)).unwrap_err().code,
            ErrorCodeV1::UnsupportedRoute
        );
    }
    assert_eq!(session.next_request_id(), 3);
    assert_eq!(session.pending_request().unwrap().correlation, pending);
    // The corrected reply at the same request ID still succeeds.
    let plan = built(&mut session, 41, 3);
    plan.validate().unwrap();
}

#[test]
fn mismatched_replies_are_refused_before_use_and_leave_the_request_intact() {
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    let pending = confirm(&mut session, 41, 2).correlation;
    let built_result = || FamilyServiceResultV1::EdgeSurfaceBuilt {
        surface: surface(b"S0"),
    };

    // Wrong nested schema version.
    let mut wrong_version = reply(41, 3, pending, built_result());
    match &mut wrong_version.value {
        EventValueV1::ServiceReply(inner) => inner.schema_version = 2,
        _ => unreachable!(),
    }
    assert_eq!(
        session.feed(wrong_version).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    // Wrong service request ID, session, document and base revision.
    let mutators: [fn(&mut ServiceCorrelationV1); 4] = [
        |c| c.service_request_id = 99,
        |c| c.session_id = 42,
        |c| c.document_id = [99; 16],
        |c| c.base_revision = REV + 1,
    ];
    for mutate in mutators {
        let mut wrong = pending;
        mutate(&mut wrong);
        assert_eq!(
            session
                .feed(reply(41, 3, wrong, built_result()))
                .unwrap_err()
                .code,
            ErrorCodeV1::ReplyMismatch
        );
    }
    assert_eq!(session.next_request_id(), 3);
    assert_eq!(session.pending_request().unwrap().correlation, pending);

    // The corrected version-1 reply succeeds exactly once.
    let plan = built(&mut session, 41, 3);
    plan.validate().unwrap();
    assert_eq!(
        session
            .feed(reply(41, 4, pending, built_result()))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn an_unsolicited_reply_is_unexpected_service_without_advancement() {
    let (mut session, _) = begin(41, vec![]);
    let service = ServiceCorrelationV1 {
        session_id: 41,
        service_request_id: 1,
        document_id: DOC,
        base_revision: REV,
        kind: FamilyServiceKindV1::BuildEdgeSurface,
    };
    assert_eq!(
        session
            .feed(reply(
                41,
                2,
                service,
                FamilyServiceResultV1::EdgeSurfaceBuilt {
                    surface: surface(b"S0")
                }
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session.next_request_id(), 2);
    // The same request ID still carries a real parsed event.
    let step = session.feed(parsed(41, 2, ParsedInputV1::Cancel)).unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
}

#[test]
fn malformed_built_surface_replies_are_reply_mismatches_not_plans() {
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    let pending = confirm(&mut session, 41, 2).correlation;
    for bad_surface in [
        ExactRefV1 {
            geometry_kind: GeometryKindV1::Curve,
            ..surface(b"S0")
        },
        ExactRefV1 {
            recipe_valid: false,
            ..surface(b"S0")
        },
        ExactRefV1 {
            token: Vec::new(),
            ..surface(b"S0")
        },
        // A stale display-name-like token is just bytes: with a Curve kind
        // it is rejected above; a Surface with no recipe is rejected here.
        surface(b"Surface 01"),
    ] {
        if bad_surface.geometry_kind == GeometryKindV1::Surface
            && bad_surface.recipe_valid
            && !bad_surface.token.is_empty()
        {
            continue; // the last entry is a valid exact surface, used below
        }
        assert_eq!(
            session
                .feed(reply(
                    41,
                    3,
                    pending,
                    FamilyServiceResultV1::EdgeSurfaceBuilt {
                        surface: bad_surface
                    }
                ))
                .unwrap_err()
                .code,
            ErrorCodeV1::ReplyMismatch
        );
        assert_eq!(session.next_request_id(), 3);
    }
    let plan = built(&mut session, 41, 3);
    assert_eq!(plan.correlation, corr(41, 3));
}

#[test]
fn a_named_refusal_finishes_terminally_with_its_typed_error() {
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    let pending = confirm(&mut session, 41, 2).correlation;
    let refusal = ErrorV1::new(
        ErrorCodeV1::ExactBuildRefused,
        Some(corr(41, 3)),
        FamilyFieldV1::NamedRefusal,
        "EdgeSrf: the curves do not meet end to end, so they bound no surface",
        false,
    );
    // The wrong code for a refusal is a reply mismatch, pending intact.
    let mut wrong_code = refusal.clone();
    wrong_code.code = ErrorCodeV1::UnsupportedRoute;
    assert_eq!(
        session
            .feed(reply(
                41,
                3,
                pending,
                FamilyServiceResultV1::NamedRefusal { error: wrong_code }
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    let step = session
        .feed(reply(
            41,
            3,
            pending,
            FamilyServiceResultV1::NamedRefusal { error: refusal },
        ))
        .unwrap();
    match step.outcome {
        StepOutcomeV1::Refused {
            error,
            terminal: true,
        } => {
            assert_eq!(error.code, ErrorCodeV1::ExactBuildRefused);
            assert_eq!(
                error.diagnostic,
                "EdgeSrf: the curves do not meet end to end, so they bound no surface"
            );
        }
        other => panic!("expected terminal Refused, got {other:?}"),
    }
    assert!(session.is_closed());
}

#[test]
fn independent_sessions_never_accept_each_others_replies() {
    let facts = || vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)];
    let (mut a, _) = begin(41, facts());
    let (mut b, _) = begin(42, facts());
    let pending_a = confirm(&mut a, 41, 2).correlation;
    let pending_b = confirm(&mut b, 42, 2).correlation;
    assert_eq!(pending_a.service_request_id, pending_b.service_request_id);
    assert_ne!(pending_a.session_id, pending_b.session_id);

    // Session A's reply event presented to B fails B's identity check...
    let event_for_b = reply(
        41,
        3,
        pending_a,
        FamilyServiceResultV1::EdgeSurfaceBuilt {
            surface: surface(b"S0"),
        },
    );
    assert_eq!(
        b.feed(event_for_b).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    // ...and presenting A's service correlation under B's envelope fails
    // the exact pending-service match.
    assert_eq!(
        b.feed(reply(
            42,
            3,
            pending_a,
            FamilyServiceResultV1::EdgeSurfaceBuilt {
                surface: surface(b"S0")
            }
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(b.pending_request().unwrap().correlation, pending_b);

    // Each session still completes with its own reply, exactly once.
    built(&mut b, 42, 3).validate().unwrap();
    built(&mut a, 41, 3).validate().unwrap();
}

#[test]
fn plan_validate_rejects_structural_mutations() {
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    confirm(&mut session, 41, 2);
    let plan = built(&mut session, 41, 3);

    let mut consuming = plan.clone();
    consuming.consume_ids = vec![[1; 16]];
    assert_eq!(
        consuming.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut no_history = plan.clone();
    no_history.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        no_history.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut dropped_operand = plan.clone();
    dropped_operand.expected_operands.pop();
    assert_eq!(
        dropped_operand.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut five = plan.clone();
    let FamilyPlanV1::EdgeSurface {
        ordered_boundary_refs,
        ..
    } = &mut five.family;
    ordered_boundary_refs.extend((3..6u32).map(|i| fact(b"E", (i + 1) as u8, i)));
    five.expected_operands = match &five.family {
        FamilyPlanV1::EdgeSurface {
            ordered_boundary_refs,
            ..
        } => ordered_boundary_refs
            .iter()
            .map(|fact| fact.operand)
            .collect(),
    };
    assert_eq!(
        five.validate().unwrap_err().code,
        ErrorCodeV1::InvalidBoundaryCount
    );

    let mut duplicate = plan.clone();
    let FamilyPlanV1::EdgeSurface {
        ordered_boundary_refs,
        ..
    } = &mut duplicate.family;
    ordered_boundary_refs[1] = ordered_boundary_refs[0].clone();
    duplicate.expected_operands = ordered_boundary_refs
        .iter()
        .map(|fact| fact.operand)
        .collect();
    assert_eq!(
        duplicate.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_boundary_authority = plan.clone();
    let FamilyPlanV1::EdgeSurface {
        ordered_boundary_refs,
        ..
    } = &mut bad_boundary_authority.family;
    ordered_boundary_refs[0].geometry_ref.authority = ExactAuthorityV1::ExactPlanarWithRecipe;
    assert_eq!(
        bad_boundary_authority.validate().unwrap_err().code,
        ErrorCodeV1::NotCurveBoundary
    );

    let mut bad_surface_authority = plan.clone();
    let FamilyPlanV1::EdgeSurface { surface, .. } = &mut bad_surface_authority.family;
    surface.geometry_kind = GeometryKindV1::Polysurface;
    surface.authority = ExactAuthorityV1::ExactPlanarWithRecipe;
    assert_eq!(
        bad_surface_authority.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn begin_validates_frame_and_top_level_operands() {
    let mut nonfinite = input(41, vec![]);
    nonfinite.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(nonfinite).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut nil_operand = input(41, vec![]);
    nil_operand.operands = vec![OperandRefV1 {
        object_id: [0; 16],
        revision: REV,
        component: None,
    }];
    assert_eq!(
        Session::begin(nil_operand).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut framed = input(41, vec![]);
    framed.frame = Some(CPlaneFrameV1 {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    let (_, step) = Session::begin(framed).unwrap();
    assert_eq!(step.schema_version, 1);
}

#[test]
fn service_reply_and_request_envelopes_validate_their_versions() {
    let mut bad_request = ServiceRequestV1 {
        schema_version: 2,
        correlation: ServiceCorrelationV1 {
            session_id: 41,
            service_request_id: 1,
            document_id: DOC,
            base_revision: REV,
            kind: FamilyServiceKindV1::BuildEdgeSurface,
        },
        request: FamilyServiceRequestV1::BuildEdgeSurface {
            boundaries: vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)],
        },
    };
    assert_eq!(
        bad_request.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    bad_request.schema_version = 1;
    bad_request.validate().unwrap();

    let bad_reply = ServiceReplyV1 {
        schema_version: 2,
        correlation: bad_request.correlation,
        result: FamilyServiceResultV1::EdgeSurfaceBuilt {
            surface: surface(b"S0"),
        },
    };
    assert_eq!(
        bad_reply.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Zeroed service-correlation identity is rejected by both envelopes.
    let mut zero_id = bad_request.clone();
    zero_id.schema_version = 1;
    zero_id.correlation.service_request_id = 0;
    assert_eq!(
        zero_id.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut zero_session_reply = bad_reply.clone();
    zero_session_reply.schema_version = 1;
    zero_session_reply.correlation.session_id = 0;
    assert_eq!(
        zero_session_reply.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn step_validate_rejects_mutated_envelopes() {
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0)]);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    step.validate().expect("emitted step validates");

    // Oversized diagnostic text in an AwaitInput step no longer validates.
    let mut oversized = step.clone();
    if let StepOutcomeV1::AwaitInput {
        diagnostic: Some(diagnostic),
        ..
    } = &mut oversized.outcome
    {
        diagnostic.diagnostic = "x".repeat(MAX_TEXT_BYTES_V1 + 1);
    }
    assert_eq!(
        oversized.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // A zero session on the step correlation itself is invalid identity.
    let mut zeroed = step.clone();
    zeroed.correlation.session_id = 0;
    assert_eq!(
        zeroed.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // More actions than the record budget no longer validates.
    let mut bloated = step.clone();
    if let StepOutcomeV1::AwaitInput { actions, .. } = &mut bloated.outcome {
        actions.resize(MAX_TOTAL_RECORDS_V1 + 1, ActionV1::ClearSelection);
    }
    assert_eq!(
        bloated.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn step_validate_rejects_nested_correlation_mutations() {
    // Ready: the plan must carry the step's own session correlation.
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    let pending = confirm(&mut session, 41, 2).correlation;
    let ready = session
        .feed(reply(
            41,
            3,
            pending,
            FamilyServiceResultV1::EdgeSurfaceBuilt {
                surface: surface(b"S0"),
            },
        ))
        .unwrap();
    ready.validate().expect("emitted Ready step validates");
    let mut foreign_plan = ready.clone();
    if let StepOutcomeV1::Ready { plan } = &mut foreign_plan.outcome {
        plan.correlation.session_id = 42;
    }
    assert_eq!(
        foreign_plan.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut stale_plan = ready;
    if let StepOutcomeV1::Ready { plan } = &mut stale_plan.outcome {
        plan.correlation.document_revision = REV + 1;
    }
    assert_eq!(
        stale_plan.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // AwaitService: the request correlation must name this session, this
    // document and this base revision (P1: a reply/request for session A
    // request 1 must be distinguishable from session B request 1).
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    let awaiting = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    awaiting.validate().expect("emitted AwaitService validates");
    let mut foreign_request = awaiting.clone();
    if let StepOutcomeV1::AwaitService { request } = &mut foreign_request.outcome {
        request.correlation.session_id = 42;
    }
    assert_eq!(
        foreign_request.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut stale_request = awaiting;
    if let StepOutcomeV1::AwaitService { request } = &mut stale_request.outcome {
        request.correlation.base_revision = REV + 1;
    }
    assert_eq!(
        stale_request.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // AwaitInput diagnostic: a diagnostic correlated to another session
    // does not validate inside this session's step.
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0)]);
    let diagnostic_step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    diagnostic_step
        .validate()
        .expect("emitted diagnostic step validates");
    let mut foreign_diagnostic = diagnostic_step;
    if let StepOutcomeV1::AwaitInput {
        diagnostic:
            Some(ErrorV1 {
                correlation: Some(correlation),
                ..
            }),
        ..
    } = &mut foreign_diagnostic.outcome
    {
        correlation.session_id = 42;
    }
    assert_eq!(
        foreign_diagnostic.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn service_reply_validate_and_feed_reject_foreign_or_zeroed_refusal_correlation() {
    let service_correlation = ServiceCorrelationV1 {
        session_id: 41,
        service_request_id: 1,
        document_id: DOC,
        base_revision: REV,
        kind: FamilyServiceKindV1::BuildEdgeSurface,
    };
    let refusal = |correlation: CorrelationV1| ServiceReplyV1 {
        schema_version: 1,
        correlation: service_correlation,
        result: FamilyServiceResultV1::NamedRefusal {
            error: ErrorV1::new(
                ErrorCodeV1::ExactBuildRefused,
                Some(correlation),
                FamilyFieldV1::NamedRefusal,
                "EdgeSrf: the curves do not bound a surface",
                false,
            ),
        },
    };
    // Matching session/document/revision correlation validates.
    refusal(corr(41, 3)).validate().unwrap();
    // A refusal correlated to another session is a reply mismatch.
    assert_eq!(
        refusal(corr(42, 3)).validate().unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    // A zeroed inner correlation identity is invalid identity.
    let mut zeroed = corr(41, 3);
    zeroed.session_id = 0;
    assert_eq!(
        refusal(zeroed).validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut nil_doc = corr(41, 3);
    nil_doc.document_id = [0; 16];
    assert_eq!(
        refusal(nil_doc).validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Through a live session the zeroed refusal is refused before use and
    // leaves the pending request and watermark intact.
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    let pending = confirm(&mut session, 41, 2);
    let error = session
        .feed(reply(
            41,
            3,
            pending.correlation,
            FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1::new(
                    ErrorCodeV1::ExactBuildRefused,
                    Some(zeroed),
                    FamilyFieldV1::NamedRefusal,
                    "EdgeSrf: the curves do not bound a surface",
                    false,
                ),
            },
        ))
        .unwrap_err();
    assert_eq!(error.code, ErrorCodeV1::InvalidIdentity);
    assert_eq!(session.pending_request(), Some(&pending));
    assert_eq!(session.next_request_id(), 3);
    assert!(!session.is_closed());
}

#[test]
fn aggregate_boundary_plus_surface_payload_exact_bound_preserves_pending_on_overflow() {
    // Boundary tokens total MAX_PAYLOAD_BYTES_V1 - 2, so a 2-byte surface
    // token lands the plan exactly on the aggregate bound and a 3-byte
    // surface token lands it one byte over.
    let half = (MAX_PAYLOAD_BYTES_V1 - 2) / 2;
    assert_eq!(2 * half + 2, MAX_PAYLOAD_BYTES_V1);
    let facts = vec![fact(&vec![0u8; half], 1, 0), fact(&vec![0u8; half], 2, 1)];
    let (mut session, _) = begin(41, facts);
    let pending = confirm(&mut session, 41, 2);
    assert_eq!(session.next_request_id(), 3);

    // Bound + 1: the complete proposed plan exceeds the aggregate payload
    // limit, so the reply is refused before any state change.
    let overflow = ExactRefV1 {
        token: vec![0u8; 3],
        ..surface(b"S0")
    };
    let error = session
        .feed(reply(
            41,
            3,
            pending.correlation,
            FamilyServiceResultV1::EdgeSurfaceBuilt { surface: overflow },
        ))
        .unwrap_err();
    assert_eq!(error.code, ErrorCodeV1::LimitExceeded);
    // Pending request, accepted boundaries and watermark are all preserved,
    // and the session is not closed.
    assert_eq!(session.pending_request(), Some(&pending));
    assert_eq!(session.accepted_boundaries().len(), 2);
    assert_eq!(session.next_request_id(), 3);
    assert!(!session.is_closed());

    // Exact bound: the corrected reply at the same request ID succeeds and
    // the emitted plan validates against the same aggregate accounting.
    let step = session
        .feed(reply(
            41,
            3,
            pending.correlation,
            FamilyServiceResultV1::EdgeSurfaceBuilt {
                surface: surface(b"S0"),
            },
        ))
        .unwrap();
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("exact-bound plan validates");
    assert!(session.is_closed());
    assert_eq!(session.next_request_id(), 4);

    // The same accounting rejects a cloned exact-bound plan grown by one
    // surface byte when validated directly.
    let mut grown = plan.clone();
    let FamilyPlanV1::EdgeSurface { surface, .. } = &mut grown.family;
    surface.token.push(0);
    assert_eq!(
        grown.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn foreign_session_replies_are_refused_in_both_directions_without_advancing() {
    let facts = || vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)];
    let (mut a, _) = begin(41, facts());
    let (mut b, _) = begin(42, facts());
    let pending_a = confirm(&mut a, 41, 2);
    let pending_b = confirm(&mut b, 42, 2);
    // Same document, revision and service request ID: only the session
    // identity distinguishes the two outstanding requests.
    assert_eq!(pending_a.correlation.service_request_id, 1);
    assert_eq!(pending_b.correlation.service_request_id, 1);
    assert_eq!(
        pending_a.correlation.document_id,
        pending_b.correlation.document_id
    );
    assert_ne!(
        pending_a.correlation.session_id,
        pending_b.correlation.session_id
    );

    let built_result = || FamilyServiceResultV1::EdgeSurfaceBuilt {
        surface: surface(b"S0"),
    };

    // B's reply details presented to A, and A's presented to B: refused as
    // ReplyMismatch under the target envelope, InvalidIdentity under the
    // foreign envelope, with neither watermark nor pending request moving.
    for (target, target_id, foreign_pending) in [
        (&mut a, 41u64, pending_b.correlation),
        (&mut b, 42u64, pending_a.correlation),
    ] {
        assert_eq!(
            target
                .feed(reply(target_id, 3, foreign_pending, built_result()))
                .unwrap_err()
                .code,
            ErrorCodeV1::ReplyMismatch
        );
        let foreign_id = if target_id == 41 { 42 } else { 41 };
        assert_eq!(
            target
                .feed(reply(foreign_id, 3, foreign_pending, built_result()))
                .unwrap_err()
                .code,
            ErrorCodeV1::InvalidIdentity
        );
        assert_eq!(target.next_request_id(), 3);
        assert!(!target.is_closed());
    }
    assert_eq!(a.pending_request(), Some(&pending_a));
    assert_eq!(b.pending_request(), Some(&pending_b));

    // A foreign-correlated NamedRefusal inner error is likewise refused
    // before use, leaving A's pending request intact for its own reply.
    let foreign_refusal = ErrorV1::new(
        ErrorCodeV1::ExactBuildRefused,
        Some(corr(42, 3)),
        FamilyFieldV1::NamedRefusal,
        "EdgeSrf: refusal belonging to another session",
        false,
    );
    assert_eq!(
        a.feed(reply(
            41,
            3,
            pending_a.correlation,
            FamilyServiceResultV1::NamedRefusal {
                error: foreign_refusal
            }
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(a.pending_request(), Some(&pending_a));
    assert_eq!(a.next_request_id(), 3);

    // Each session still completes exactly once with its own reply.
    built(&mut a, 41, 3).validate().unwrap();
    built(&mut b, 42, 3).validate().unwrap();
}

#[test]
fn every_terminal_outcome_rejects_further_events_as_already_complete() {
    fn assert_already_complete(session: &mut Session, event: EventV1) {
        let error = session.feed(event).unwrap_err();
        assert_eq!(error.code, ErrorCodeV1::AlreadyComplete);
        assert!(!error.retryable);
        assert!(session.is_closed());
    }

    // Ready: a correctly sequenced parsed event and a duplicate reply are
    // both refused; the closed check precedes version validation too.
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    let pending = confirm(&mut session, 41, 2).correlation;
    built(&mut session, 41, 3);
    assert!(session.is_closed());
    assert_already_complete(
        &mut session,
        parsed(
            41,
            4,
            ParsedInputV1::BoundarySelection(vec![fact(b"E2", 3, 2)]),
        ),
    );
    assert_already_complete(
        &mut session,
        reply(
            41,
            4,
            pending,
            FamilyServiceResultV1::EdgeSurfaceBuilt {
                surface: surface(b"S0"),
            },
        ),
    );
    let mut late_version = parsed(41, 4, ParsedInputV1::Cancel);
    late_version.schema_version = 2;
    assert_already_complete(&mut session, late_version);

    // Terminal NamedRefusal: no revival by a parsed selection or a reply.
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    let pending = confirm(&mut session, 41, 2).correlation;
    let refusal = ErrorV1::new(
        ErrorCodeV1::ExactBuildRefused,
        Some(corr(41, 3)),
        FamilyFieldV1::NamedRefusal,
        "EdgeSrf: the curves do not meet end to end, so they bound no surface",
        false,
    );
    let step = session
        .feed(reply(
            41,
            3,
            pending,
            FamilyServiceResultV1::NamedRefusal { error: refusal },
        ))
        .unwrap();
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));
    assert!(session.is_closed());
    assert_already_complete(
        &mut session,
        parsed(
            41,
            4,
            ParsedInputV1::BoundarySelection(vec![fact(b"E2", 3, 2)]),
        ),
    );
    assert_already_complete(
        &mut session,
        reply(
            41,
            4,
            pending,
            FamilyServiceResultV1::EdgeSurfaceBuilt {
                surface: surface(b"S0"),
            },
        ),
    );

    // Cancelled (explicit cancel with a fact held): confirm is refused.
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0)]);
    let step = session.feed(parsed(41, 2, ParsedInputV1::Cancel)).unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert_already_complete(&mut session, parsed(41, 3, ParsedInputV1::ConfirmSelection));

    // NoChange (empty boundary selection): a service reply is refused.
    let (mut session, _) = begin(41, vec![]);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::BoundarySelection(vec![])))
        .unwrap();
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoBoundariesSelected
        }
    ));
    assert_already_complete(
        &mut session,
        reply(
            41,
            3,
            ServiceCorrelationV1 {
                session_id: 41,
                service_request_id: 1,
                document_id: DOC,
                base_revision: REV,
                kind: FamilyServiceKindV1::BuildEdgeSurface,
            },
            FamilyServiceResultV1::EdgeSurfaceBuilt {
                surface: surface(b"S0"),
            },
        ),
    );
}

#[test]
fn produced_objects_reject_field_mutations_and_actions_this_family_never_declares() {
    // Every mutation below is applied to an object actually produced by
    // Session::begin/feed (not hand-constructed), and the unmutated original
    // is asserted to validate first, so a rejection cannot be vacuous.
    let (mut session, begin_step) = begin(41, vec![fact(b"E0", 1, 0), fact(b"E1", 2, 1)]);
    begin_step.validate().expect("emitted AwaitInput validates");

    // EdgeSrf declares no session actions: a produced AwaitInput step mutated
    // to carry ClearSelection is not a step this family can produce. (The
    // oversized-actions LimitExceeded precedence is covered separately.)
    let mut with_action = begin_step.clone();
    if let StepOutcomeV1::AwaitInput { actions, .. } = &mut with_action.outcome {
        actions.push(ActionV1::ClearSelection);
    }
    assert_eq!(
        with_action.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // AwaitService: the produced request correlation must name this document.
    let awaiting = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    awaiting.validate().expect("emitted AwaitService validates");
    let mut foreign_document = awaiting.clone();
    if let StepOutcomeV1::AwaitService { request } = &mut foreign_document.outcome {
        request.correlation.document_id = [99; 16];
    }
    assert_eq!(
        foreign_document.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // The produced service request standalone: dropping to one boundary and
    // flipping a boundary to non-curve are both rejected.
    let pending = session.pending_request().unwrap().clone();
    pending.validate().expect("emitted request validates");
    let mut one_boundary = pending.clone();
    {
        let FamilyServiceRequestV1::BuildEdgeSurface { boundaries } = &mut one_boundary.request;
        boundaries.pop();
    }
    assert_eq!(
        one_boundary.validate().unwrap_err().code,
        ErrorCodeV1::InvalidBoundaryCount
    );
    let mut non_curve = pending.clone();
    {
        let FamilyServiceRequestV1::BuildEdgeSurface { boundaries } = &mut non_curve.request;
        boundaries[0].is_curve = false;
    }
    assert_eq!(
        non_curve.validate().unwrap_err().code,
        ErrorCodeV1::NotCurveBoundary
    );

    // Ready: the produced plan correlation must match the step on document
    // and request ID too, not just session/revision.
    let ready = session
        .feed(reply(
            41,
            3,
            pending.correlation,
            FamilyServiceResultV1::EdgeSurfaceBuilt {
                surface: surface(b"S0"),
            },
        ))
        .unwrap();
    ready.validate().expect("emitted Ready step validates");
    let mut foreign_document = ready.clone();
    if let StepOutcomeV1::Ready { plan } = &mut foreign_document.outcome {
        plan.correlation.document_id = [99; 16];
    }
    assert_eq!(
        foreign_document.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut wrong_request = ready.clone();
    if let StepOutcomeV1::Ready { plan } = &mut wrong_request.outcome {
        plan.correlation.request_id = 99;
    }
    assert_eq!(
        wrong_request.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // The produced plan standalone: each boundary/surface fact mutation and
    // the expected-operand order are re-checked by PlanV1::validate.
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("emitted plan validates");
    let mut mutations: Vec<(&str, PlanV1, ErrorCodeV1)> = Vec::new();
    let mut p = plan.clone();
    {
        let FamilyPlanV1::EdgeSurface {
            ordered_boundary_refs,
            ..
        } = &mut p.family;
        ordered_boundary_refs[0].is_curve = false;
    }
    mutations.push(("boundary is_curve=false", p, ErrorCodeV1::NotCurveBoundary));
    let mut p = plan.clone();
    {
        let FamilyPlanV1::EdgeSurface {
            ordered_boundary_refs,
            ..
        } = &mut p.family;
        ordered_boundary_refs[0].geometry_ref.geometry_kind = GeometryKindV1::Surface;
    }
    mutations.push((
        "boundary geometry_kind=Surface",
        p,
        ErrorCodeV1::NotCurveBoundary,
    ));
    let mut p = plan.clone();
    {
        let FamilyPlanV1::EdgeSurface {
            ordered_boundary_refs,
            ..
        } = &mut p.family;
        ordered_boundary_refs[0].geometry_ref.recipe_valid = false;
    }
    mutations.push((
        "boundary recipe_valid=false",
        p,
        ErrorCodeV1::NotCurveBoundary,
    ));
    let mut p = plan.clone();
    {
        let FamilyPlanV1::EdgeSurface {
            ordered_boundary_refs,
            ..
        } = &mut p.family;
        ordered_boundary_refs[0].geometry_ref.token = Vec::new();
    }
    mutations.push(("boundary token empty", p, ErrorCodeV1::InvalidIdentity));
    let mut p = plan.clone();
    {
        let FamilyPlanV1::EdgeSurface { surface, .. } = &mut p.family;
        surface.geometry_kind = GeometryKindV1::Curve;
    }
    mutations.push((
        "surface geometry_kind=Curve",
        p,
        ErrorCodeV1::InvalidIdentity,
    ));
    let mut p = plan.clone();
    {
        let FamilyPlanV1::EdgeSurface { surface, .. } = &mut p.family;
        surface.recipe_valid = false;
    }
    mutations.push((
        "surface recipe_valid=false",
        p,
        ErrorCodeV1::InvalidIdentity,
    ));
    let mut p = plan.clone();
    {
        let FamilyPlanV1::EdgeSurface { surface, .. } = &mut p.family;
        surface.token = Vec::new();
    }
    mutations.push(("surface token empty", p, ErrorCodeV1::InvalidIdentity));
    let mut p = plan.clone();
    {
        let FamilyPlanV1::EdgeSurface {
            ordered_boundary_refs,
            ..
        } = &mut p.family;
        ordered_boundary_refs.pop();
    }
    p.expected_operands.pop();
    mutations.push((
        "dropped to one boundary",
        p,
        ErrorCodeV1::InvalidBoundaryCount,
    ));
    let mut p = plan.clone();
    p.expected_operands.swap(0, 1);
    mutations.push(("expected_operands swapped", p, ErrorCodeV1::InvalidIdentity));
    for (label, mutated, code) in mutations {
        assert_eq!(
            mutated.validate().unwrap_err().code,
            code,
            "mutation {label} must be rejected"
        );
    }

    // Diagnostic steps: the nested diagnostic correlation must name this
    // document and revision too, not just this session.
    let (mut session, _) = begin(41, vec![fact(b"E0", 1, 0)]);
    let diagnostic_step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    diagnostic_step
        .validate()
        .expect("emitted diagnostic validates");
    for mutate in [
        |c: &mut CorrelationV1| c.document_id = [99; 16],
        |c: &mut CorrelationV1| c.document_revision = REV + 1,
    ] {
        let mut foreign = diagnostic_step.clone();
        if let StepOutcomeV1::AwaitInput {
            diagnostic:
                Some(ErrorV1 {
                    correlation: Some(correlation),
                    ..
                }),
            ..
        } = &mut foreign.outcome
        {
            mutate(correlation);
        }
        assert_eq!(
            foreign.validate().unwrap_err().code,
            ErrorCodeV1::InvalidIdentity
        );
    }
}

#[test]
fn service_reply_surface_token_exact_payload_bound_and_overflow() {
    // Standalone reply accounting (the session additionally aggregates the
    // boundary tokens; see the combined-payload control above): a surface
    // token of exactly MAX_PAYLOAD_BYTES_V1 validates, one byte more is a
    // LimitExceeded.
    let service = ServiceCorrelationV1 {
        session_id: 41,
        service_request_id: 1,
        document_id: DOC,
        base_revision: REV,
        kind: FamilyServiceKindV1::BuildEdgeSurface,
    };
    let exact = ServiceReplyV1 {
        schema_version: 1,
        correlation: service,
        result: FamilyServiceResultV1::EdgeSurfaceBuilt {
            surface: ExactRefV1 {
                token: vec![0u8; MAX_PAYLOAD_BYTES_V1],
                ..surface(b"S")
            },
        },
    };
    exact.validate().expect("exact-bound reply validates");
    let over = ServiceReplyV1 {
        schema_version: 1,
        correlation: service,
        result: FamilyServiceResultV1::EdgeSurfaceBuilt {
            surface: ExactRefV1 {
                token: vec![0u8; MAX_PAYLOAD_BYTES_V1 + 1],
                ..surface(b"S")
            },
        },
    };
    assert_eq!(
        over.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn whole_object_curve_boundaries_without_an_occurrence_are_admitted() {
    // A picked whole curve object (no operand component, no edge occurrence)
    // is the supported object-level pick spelling: two such facts confirm
    // into a request and a validated plan, with occurrence keys by object.
    let whole = |token: &[u8], object: u8| {
        let mut fact = fact(token, object, 0);
        fact.edge_occurrence = None;
        fact
    };
    let (mut session, _) = begin(41, vec![whole(b"E0", 1), whole(b"E1", 2)]);
    let request = confirm(&mut session, 41, 2);
    let FamilyServiceRequestV1::BuildEdgeSurface { boundaries } = &request.request;
    assert_eq!(boundaries.len(), 2);
    assert!(boundaries.iter().all(|fact| fact.edge_occurrence.is_none()));
    built(&mut session, 41, 3).validate().unwrap();
}
