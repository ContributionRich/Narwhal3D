//! Integration tests for the offline Tube V1 session (#711).
//!
//! Expected values are literal: the prompt flow is MEASURED from `TubeCmd` and the
//! ordering/annular facts from `bridge.make_tube` (`outer = max`, `inner = min`).
//! The service fixture below is a stand-in for that existing exact service, not a
//! second geometry implementation: it only orders the pair and refuses equal walls.

use narwhal_command_core::other_commands::tube::v1::*;

const SESSION: u64 = 41;
const DOCUMENT: [u8; 16] = [17; 16];
const REVISION: u64 = 7;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn input(request_id: u64, revision: u64) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, request_id, revision),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: TubeOperationV1::Tube,
            cplane: CPlaneFrameV1::WORLD_TOP,
            options: TubeOptionsV1::default(),
        },
    }
}

fn event(correlation: CorrelationV1, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation,
        value: EventValueV1::Parsed(parsed),
    }
}

fn reply_event(correlation: CorrelationV1, reply: ServiceReplyV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation,
        value: EventValueV1::ServiceReply(reply),
    }
}

/// One session with its own request watermark, like a real caller.
struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
    session_id: u64,
}

impl Driver {
    fn new() -> Self {
        Self::with_identity(SESSION, REVISION)
    }

    fn with_identity(session_id: u64, revision: u64) -> Self {
        let (session, step) = Session::begin(InputV1 {
            correlation: correlation_for(session_id, 1, revision),
            ..input(1, revision)
        })
        .expect("a valid initial snapshot");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        assert_eq!(step.correlation.request_id, 1);
        Self {
            session,
            next_request: 2,
            revision,
            session_id,
        }
    }

    fn correlation(&self) -> CorrelationV1 {
        correlation_for(self.session_id, self.next_request, self.revision)
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let result = self.session.feed(event(self.correlation(), parsed));
        if result.is_ok() {
            self.next_request += 1;
        }
        result
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("an accepted event")
    }

    fn try_reply(&mut self, reply: ServiceReplyV1) -> Result<StepV1, ErrorV1> {
        let result = self.session.feed(reply_event(self.correlation(), reply));
        if result.is_ok() {
            self.next_request += 1;
        }
        result
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        self.try_reply(reply).expect("an accepted reply")
    }

    /// Answer the four prompts and return the outstanding service request.
    fn reach_service(&mut self, wall_a: f64, wall_b: f64, height: f64) -> ServiceRequestV1 {
        self.feed(ParsedInputV1::BaseCenter([1.0, 2.0, 3.0]));
        self.feed(ParsedInputV1::FirstWallRadius(wall_a));
        self.feed(ParsedInputV1::SecondWallRadius(wall_b));
        match self.feed(ParsedInputV1::Height(height)).outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService, got {other:?}"),
        }
    }
}

fn prompt(step: &StepV1) -> FamilyPromptV1 {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert!(diagnostic.is_none(), "unexpected diagnostic {diagnostic:?}");
            assert!(actions.is_empty());
            *prompt
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn diagnostic(step: &StepV1) -> (FamilyPromptV1, ErrorV1) {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => (*prompt, diagnostic.clone().expect("a diagnostic")),
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn ready(step: &StepV1) -> PlanV1 {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => plan.clone(),
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn refusal(step: &StepV1) -> (ErrorV1, bool) {
    match &step.outcome {
        StepOutcomeV1::Refused { error, terminal } => (error.clone(), *terminal),
        other => panic!("expected Refused, got {other:?}"),
    }
}

fn wall_error(code: ErrorCodeV1, diagnostic: &str) -> ErrorV1 {
    ErrorV1 {
        schema_version: SCHEMA_VERSION,
        code,
        correlation: None,
        field: FamilyFieldV1::SecondWallRadius,
        diagnostic: diagnostic.to_owned(),
        retryable: false,
    }
}

/// The existing exact service's contract as `make_tube` documents it: the larger
/// radius is the outer wall, the smaller the inner one. `TubeCmd._make` refuses
/// equal walls; that refusal is the service's named refusal here.
fn resolve(request: &ServiceRequestV1) -> ServiceReplyV1 {
    let FamilyServiceRequestV1::ResolveTube {
        wall_a,
        wall_b,
        height,
        cplane,
        ..
    } = &request.request;
    let (wall_a, wall_b, height, cplane) = (*wall_a, *wall_b, *height, *cplane);
    let result = if wall_a == wall_b {
        FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: wall_error(
                ErrorCodeV1::EqualWallRadii,
                "Tube: the two walls have the same radius -- a tube needs a wall",
            ),
        })
    } else {
        FamilyServiceResultV1::TubeResolved {
            frame: cplane,
            inner_radius: wall_a.min(wall_b),
            outer_radius: wall_a.max(wall_b),
            height,
        }
    };
    ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result,
    }
}

fn plan_for(wall_a: f64, wall_b: f64, height: f64) -> PlanV1 {
    let mut driver = Driver::new();
    let request = driver.reach_service(wall_a, wall_b, height);
    let reply = resolve(&request);
    ready(&driver.reply(reply))
}

#[test]
fn full_flow_emits_one_annular_solid_plan() {
    let mut driver = Driver::new();
    let step = driver.feed(ParsedInputV1::BaseCenter([1.0, 2.0, 3.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::FirstWallRadius);
    let step = driver.feed(ParsedInputV1::FirstWallRadius(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::SecondWallRadius);
    let step = driver.feed(ParsedInputV1::SecondWallRadius(1.0));
    assert_eq!(prompt(&step), FamilyPromptV1::Height);
    let request = match driver.feed(ParsedInputV1::Height(2.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(request.schema_version, SCHEMA_VERSION);
    assert_eq!(request.correlation.session_id, SESSION);
    assert_eq!(request.correlation.service_request_id, 1);
    assert_eq!(request.correlation.base_revision, REVISION);
    assert_eq!(request.correlation.kind, FamilyServiceKindV1::ResolveTube);
    match request.request {
        FamilyServiceRequestV1::ResolveTube {
            base_center,
            wall_a,
            wall_b,
            height,
            cplane,
        } => {
            assert_eq!(base_center, [1.0, 2.0, 3.0]);
            assert_eq!((wall_a, wall_b, height), (3.0, 1.0, 2.0));
            assert_eq!(cplane, CPlaneFrameV1::WORLD_TOP);
        }
    }
    let reply = resolve(&request);
    let plan = ready(&driver.reply(reply.clone()));
    plan.validate().expect("a valid plan");
    assert_eq!(plan.schema_version, SCHEMA_VERSION);
    assert_eq!(plan.expected_operands, Vec::<OperandRefV1>::new());
    assert_eq!(plan.consume_ids, Vec::<[u8; 16]>::new());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    match plan.family {
        FamilyPlanV1::Tube {
            frame,
            inner_radius,
            outer_radius,
            height,
            producer,
        } => {
            assert_eq!(frame, CPlaneFrameV1::WORLD_TOP);
            assert_eq!([inner_radius, outer_radius, height], [1.0, 3.0, 2.0]);
            assert_eq!(producer, TubeProducerV1::ExactAnnularSolid);
        }
    }
    assert!(driver.session.is_closed());
    let error = driver.try_reply(reply).expect_err("the session is closed");
    assert_eq!(error.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn wall_roles_are_kept_and_the_service_orders_the_pair() {
    let mut first = Driver::new();
    let request = first.reach_service(3.0, 1.0, 2.0);
    match request.request {
        FamilyServiceRequestV1::ResolveTube { wall_a, wall_b, .. } => {
            assert_eq!((wall_a, wall_b), (3.0, 1.0));
        }
    }
    let mut second = Driver::new();
    let swapped = second.reach_service(1.0, 3.0, 2.0);
    match swapped.request {
        FamilyServiceRequestV1::ResolveTube { wall_a, wall_b, .. } => {
            assert_eq!((wall_a, wall_b), (1.0, 3.0));
        }
    }
    let ordered = plan_for(3.0, 1.0, 2.0);
    let reversed = plan_for(1.0, 3.0, 2.0);
    assert_eq!(ordered.family, reversed.family);
    match ordered.family {
        FamilyPlanV1::Tube {
            inner_radius,
            outer_radius,
            ..
        } => assert_eq!([inner_radius, outer_radius], [1.0, 3.0]),
    }
}

#[test]
fn no_ready_packet_before_the_height() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::FirstWallRadius(3.0));
    let step = driver.feed(ParsedInputV1::SecondWallRadius(1.0));
    assert_eq!(prompt(&step), FamilyPromptV1::Height);
    assert!(!matches!(step.outcome, StepOutcomeV1::Ready { .. }));
    assert!(driver.session.pending_service().is_none());
}

#[test]
fn wall_thickness_and_both_sides_remain_named_unsupported() {
    let mut driver = Driver::new();
    for (option, name) in [
        (TubeOptionV1::WallThickness, "WallThickness"),
        (TubeOptionV1::BothSides, "BothSides"),
    ] {
        let step = driver.feed(ParsedInputV1::Option(option));
        let (error, terminal) = refusal(&step);
        assert!(!terminal);
        assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
        assert_eq!(
            error.diagnostic,
            format!("Tube: the {name} option is not implemented yet")
        );
        assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::BaseCenter));
    }
    let step = driver.feed(ParsedInputV1::Text("wallthickness".into()));
    let (error, terminal) = refusal(&step);
    assert!(!terminal);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
    let step = driver.feed(ParsedInputV1::Text("something else".into()));
    let (prompt, error) = diagnostic(&step);
    assert_eq!(prompt, FamilyPromptV1::BaseCenter);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
    assert!(error.retryable);
}

#[test]
fn equal_walls_are_refused_terminally_at_height_with_the_source_message() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::FirstWallRadius(2.0));
    driver.feed(ParsedInputV1::SecondWallRadius(2.0));
    let step = driver.feed(ParsedInputV1::Height(5.0));
    let (error, terminal) = refusal(&step);
    assert!(terminal);
    assert_eq!(error.code, ErrorCodeV1::EqualWallRadii);
    assert_eq!(
        error.diagnostic,
        "Tube: the two walls have the same radius -- a tube needs a wall"
    );
    assert!(driver.session.pending_service().is_none());
    let error = driver
        .try_feed(ParsedInputV1::Height(5.0))
        .expect_err("a terminal refusal closes the session");
    assert_eq!(error.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn a_service_named_refusal_is_terminal() {
    let mut driver = Driver::new();
    let request = driver.reach_service(3.0, 1.0, 2.0);
    let reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: wall_error(
                ErrorCodeV1::UnsupportedConstruction,
                "Tube: the service declined this construction",
            ),
        }),
    };
    let (error, terminal) = refusal(&driver.reply(reply));
    assert!(terminal);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedConstruction);
    assert!(driver.session.is_closed());
}

#[test]
fn an_invalid_service_result_is_rejected_then_a_corrected_reply_succeeds_once() {
    let mut driver = Driver::new();
    let request = driver.reach_service(3.0, 1.0, 2.0);
    let mut bad = resolve(&request);
    bad.result = FamilyServiceResultV1::TubeResolved {
        frame: CPlaneFrameV1::WORLD_TOP,
        inner_radius: 2.0,
        outer_radius: 2.0,
        height: 2.0,
    };
    let error = driver.try_reply(bad).expect_err("equal resolved walls");
    assert_eq!(error.code, ErrorCodeV1::EqualWallRadii);
    assert!(driver.session.pending_service().is_some());
    let plan = ready(&driver.reply(resolve(&request)));
    plan.validate().unwrap();
    let duplicate = driver
        .try_reply(resolve(&request))
        .expect_err("the session is closed");
    assert_eq!(duplicate.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn service_correlation_mismatches_are_refused_before_use() {
    let mut driver = Driver::new();
    let request = driver.reach_service(3.0, 1.0, 2.0);

    let mut wrong_version = resolve(&request);
    wrong_version.schema_version = 2;
    assert_eq!(
        driver.try_reply(wrong_version).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut wrong_id = resolve(&request);
    wrong_id.correlation.service_request_id += 1;
    assert_eq!(
        driver.try_reply(wrong_id).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut wrong_document = resolve(&request);
    wrong_document.correlation.document_id = [18; 16];
    assert_eq!(
        driver.try_reply(wrong_document).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_kind = resolve(&request);
    wrong_kind.correlation.kind = FamilyServiceKindV1::ResolveTube;
    wrong_kind.correlation.session_id += 1;
    assert_eq!(
        driver.try_reply(wrong_kind).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_revision = resolve(&request);
    wrong_revision.correlation.base_revision += 1;
    assert_eq!(
        driver.try_reply(wrong_revision).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    driver.revision += 1;
    assert_eq!(
        driver.try_reply(resolve(&request)).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    driver.revision = REVISION;

    let plan = ready(&driver.reply(resolve(&request)));
    assert_eq!(plan.schema_version, SCHEMA_VERSION);
}

#[test]
fn an_unsolicited_service_reply_is_unexpected() {
    let mut driver = Driver::new();
    let correlation = ServiceCorrelationV1 {
        session_id: SESSION,
        service_request_id: 1,
        document_id: DOCUMENT,
        base_revision: REVISION,
        kind: FamilyServiceKindV1::ResolveTube,
    };
    let reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: wall_error(ErrorCodeV1::InvalidWallRadius, "Tube: no wall"),
        }),
    };
    let error = driver.try_reply(reply).expect_err("nothing was requested");
    assert_eq!(error.code, ErrorCodeV1::UnexpectedService);
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::BaseCenter));
}

#[test]
fn two_independent_sessions_do_not_share_state() {
    let mut a = Driver::with_identity(41, REVISION);
    let mut b = Driver::with_identity(42, REVISION);
    a.feed(ParsedInputV1::BaseCenter([1.0, 0.0, 0.0]));
    b.feed(ParsedInputV1::BaseCenter([9.0, 0.0, 0.0]));
    a.feed(ParsedInputV1::FirstWallRadius(3.0));
    let step = b.feed(ParsedInputV1::FirstWallRadius(4.0));
    assert_eq!(prompt(&step), FamilyPromptV1::SecondWallRadius);
    let request_a = a.reach_service(3.0, 1.0, 2.0);
    let request_b = b.reach_service(4.0, 2.0, 1.0);
    assert_eq!(request_a.correlation.service_request_id, 1);
    assert_eq!(request_b.correlation.service_request_id, 1);
    assert_ne!(
        request_a.correlation.session_id,
        request_b.correlation.session_id
    );
    let plan_a = ready(&a.reply(resolve(&request_a)));
    let plan_b = ready(&b.reply(resolve(&request_b)));
    match (plan_a.family, plan_b.family) {
        (
            FamilyPlanV1::Tube {
                inner_radius: ia,
                outer_radius: oa,
                ..
            },
            FamilyPlanV1::Tube {
                inner_radius: ib,
                outer_radius: ob,
                ..
            },
        ) => assert_eq!((ia, oa, ib, ob), (1.0, 3.0, 2.0, 4.0)),
    }
}

#[test]
fn cancel_closes_at_every_live_stage() {
    for stage in 0..4 {
        let mut driver = Driver::new();
        if stage >= 1 {
            driver.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
        }
        if stage >= 2 {
            driver.feed(ParsedInputV1::FirstWallRadius(3.0));
        }
        if stage >= 3 {
            driver.feed(ParsedInputV1::SecondWallRadius(1.0));
        }
        let step = driver.feed(ParsedInputV1::Cancel);
        assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
        assert!(driver.session.is_closed());
        let error = driver
            .try_feed(ParsedInputV1::Cancel)
            .expect_err("a cancelled session is closed");
        assert_eq!(error.code, ErrorCodeV1::AlreadyComplete);
    }
    let mut driver = Driver::new();
    driver.reach_service(3.0, 1.0, 2.0);
    let step = driver.feed(ParsedInputV1::Cancel);
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert!(driver.session.is_closed());
}

#[test]
fn enter_cancels_a_fixed_step() {
    let mut driver = Driver::new();
    let step = driver.feed(ParsedInputV1::Enter);
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
}

#[test]
fn invalid_answers_reprompt_at_the_same_stage_with_typed_diagnostics() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    for bad in [ParsedInputV1::Scalar(0.0), ParsedInputV1::Scalar(-1.0)] {
        let step = driver.feed(bad);
        let (prompt, error) = diagnostic(&step);
        assert_eq!(prompt, FamilyPromptV1::FirstWallRadius);
        assert!(error.retryable);
        assert_eq!(error.code, ErrorCodeV1::InvalidWallRadius);
        assert_eq!(
            driver.session.prompt(),
            Some(FamilyPromptV1::FirstWallRadius)
        );
    }
    let step = driver.feed(ParsedInputV1::FirstWallRadius(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::SecondWallRadius);
    driver.feed(ParsedInputV1::SecondWallRadius(1.0));
    let step = driver.feed(ParsedInputV1::Height(0.0));
    let (prompt, error) = diagnostic(&step);
    assert_eq!(prompt, FamilyPromptV1::Height);
    assert_eq!(error.code, ErrorCodeV1::InvalidHeight);
    assert!(error.retryable);
}

#[test]
fn nonfinite_parsed_payloads_are_rejected_without_advancing() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    let accepted = driver.session.correlation().request_id;
    for bad in [
        ParsedInputV1::Point([f64::NAN, 0.0, 0.0]),
        ParsedInputV1::Scalar(f64::NAN),
        ParsedInputV1::Scalar(f64::INFINITY),
        ParsedInputV1::BaseCenter([f64::INFINITY, 0.0, 0.0]),
        ParsedInputV1::FirstWallRadius(f64::NAN),
        ParsedInputV1::SecondWallRadius(f64::INFINITY),
        ParsedInputV1::Height(f64::NAN),
    ] {
        let error = driver
            .session
            .feed(event(driver.correlation(), bad))
            .expect_err("a nonfinite payload is rejected");
        assert_eq!(error.code, ErrorCodeV1::NonFinite);
        assert!(!error.retryable);
        assert_eq!(driver.session.correlation().request_id, accepted);
        assert_eq!(
            driver.session.prompt(),
            Some(FamilyPromptV1::FirstWallRadius)
        );
    }
    let step = driver.feed(ParsedInputV1::FirstWallRadius(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::SecondWallRadius);
}

#[test]
fn operand_budgets_count_nested_components_without_advancing_on_rejection() {
    let operand = OperandRefV1 {
        object_id: [1; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [2; 16],
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: 1,
        }),
    };
    let half = MAX_RECORDS / 2;

    let at_limit = InputV1 {
        operands: vec![operand.clone(); half],
        ..input(1, REVISION)
    };
    Session::begin(at_limit).expect("exactly the aggregate record limit is admitted");

    let over = InputV1 {
        operands: vec![operand.clone(); half + 1],
        ..input(1, REVISION)
    };
    assert_eq!(
        Session::begin(over).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    let mut driver = Driver::new();
    let step = driver.feed(ParsedInputV1::Select(vec![operand.clone(); half]));
    let (seen, error) = diagnostic(&step);
    assert_eq!(seen, FamilyPromptV1::BaseCenter);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);

    let rejected_at = driver.next_request;
    let error = driver
        .try_feed(ParsedInputV1::Select(vec![operand; half + 1]))
        .expect_err("the selection exceeds the aggregate record limit");
    assert_eq!(error.code, ErrorCodeV1::LimitExceeded);
    assert_eq!(driver.next_request, rejected_at);
    let step = driver.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::FirstWallRadius);
}

#[test]
fn the_reported_full_vector_of_nested_operands_is_rejected() {
    // The maintainer's counterexample: MAX_RECORDS operands that each carry a
    // component are 2 * MAX_RECORDS nested records, not MAX_RECORDS.
    let operand = OperandRefV1 {
        object_id: [1; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [2; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 1,
        }),
    };
    let begin = InputV1 {
        operands: vec![operand.clone(); MAX_RECORDS],
        ..input(1, REVISION)
    };
    assert_eq!(
        Session::begin(begin).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    let mut driver = Driver::new();
    let rejected_at = driver.next_request;
    let error = driver
        .try_feed(ParsedInputV1::Select(vec![operand; MAX_RECORDS]))
        .expect_err("the selection exceeds the aggregate record limit");
    assert_eq!(error.code, ErrorCodeV1::LimitExceeded);
    assert_eq!(driver.next_request, rejected_at);
    let step = driver.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::FirstWallRadius);
}

#[test]
fn nonfinite_derived_distance_is_rejected_without_advancing() {
    // Both endpoints are finite, but their difference overflows f64, so the
    // derived radius/height is non-finite: a malformed envelope, rejected
    // without advancing so the same request_id can be corrected and resent.
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::BaseCenter([-1.0e308, 0.0, 0.0]));
    let accepted = driver.session.correlation().request_id;
    let error = driver
        .try_feed(ParsedInputV1::Point([1.0e308, 0.0, 0.0]))
        .expect_err("an overflowing derived radius is rejected");
    assert_eq!(error.code, ErrorCodeV1::NonFinite);
    assert!(!error.retryable);
    assert_eq!(driver.session.correlation().request_id, accepted);
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::FirstWallRadius)
    );
    let step = driver.feed(ParsedInputV1::FirstWallRadius(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::SecondWallRadius);
    driver.feed(ParsedInputV1::SecondWallRadius(1.0));
    let accepted = driver.session.correlation().request_id;
    let error = driver
        .try_feed(ParsedInputV1::Point([1.0e308, 0.0, 0.0]))
        .expect_err("an overflowing derived height is rejected");
    assert_eq!(error.code, ErrorCodeV1::NonFinite);
    assert!(!error.retryable);
    assert_eq!(driver.session.correlation().request_id, accepted);
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::Height));
    match driver.feed(ParsedInputV1::Height(2.0)).outcome {
        StepOutcomeV1::AwaitService { .. } => {}
        other => panic!("expected AwaitService, got {other:?}"),
    }
}

#[test]
fn nonfinite_service_reply_is_rejected_then_a_corrected_reply_succeeds_once() {
    let mut driver = Driver::new();
    let request = driver.reach_service(3.0, 1.0, 2.0);
    let mut bad = resolve(&request);
    bad.result = FamilyServiceResultV1::TubeResolved {
        frame: CPlaneFrameV1::WORLD_TOP,
        inner_radius: f64::NAN,
        outer_radius: 3.0,
        height: 2.0,
    };
    let accepted = driver.session.correlation().request_id;
    let error = driver.try_reply(bad).expect_err("a non-finite reply");
    assert_eq!(error.code, ErrorCodeV1::NonFinite);
    assert!(!error.retryable);
    assert_eq!(driver.session.correlation().request_id, accepted);
    assert!(driver.session.pending_service().is_some());
    let plan = ready(&driver.reply(resolve(&request)));
    plan.validate().unwrap();
}

#[test]
fn a_point_answers_a_distance_step_from_the_base_centre() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    let step = driver.feed(ParsedInputV1::Point([3.0, 4.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::SecondWallRadius);
}

#[test]
fn a_stale_revision_is_refused_without_advancing() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    driver.revision = REVISION - 1;
    let error = driver
        .try_feed(ParsedInputV1::FirstWallRadius(3.0))
        .expect_err("stale revision");
    assert_eq!(error.code, ErrorCodeV1::StaleRevision);
    driver.revision = REVISION;
    let step = driver.feed(ParsedInputV1::FirstWallRadius(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::SecondWallRadius);
}

#[test]
fn request_identity_and_consecutive_watermark_are_enforced() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));

    let duplicate = driver
        .session
        .feed(event(
            correlation_for(SESSION, 2, REVISION),
            ParsedInputV1::FirstWallRadius(3.0),
        ))
        .expect_err("request 2 was accepted");
    assert_eq!(duplicate.code, ErrorCodeV1::DuplicateRequest);

    let gap = driver
        .session
        .feed(event(
            correlation_for(SESSION, 4, REVISION),
            ParsedInputV1::FirstWallRadius(3.0),
        ))
        .expect_err("requests must be consecutive");
    assert_eq!(gap.code, ErrorCodeV1::OutOfOrderRequest);

    let other = driver
        .session
        .feed(event(
            correlation_for(SESSION + 1, 3, REVISION),
            ParsedInputV1::FirstWallRadius(3.0),
        ))
        .expect_err("another session");
    assert_eq!(other.code, ErrorCodeV1::InvalidIdentity);

    let step = driver.feed(ParsedInputV1::FirstWallRadius(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::SecondWallRadius);
}

#[test]
fn version_controls_leave_state_and_watermark_intact() {
    let mut bad_begin = input(1, REVISION);
    bad_begin.schema_version = 2;
    assert!(matches!(
        Session::begin(bad_begin),
        Err(ErrorV1 {
            code: ErrorCodeV1::UnsupportedVersion,
            ..
        })
    ));

    let mut driver = Driver::new();
    let mut event = event(driver.correlation(), ParsedInputV1::BaseCenter([0.0; 3]));
    event.schema_version = 2;
    let error = driver.session.feed(event).expect_err("version 2");
    assert_eq!(error.code, ErrorCodeV1::UnsupportedVersion);
    let step = driver.feed(ParsedInputV1::BaseCenter([0.0; 3]));
    assert_eq!(prompt(&step), FamilyPromptV1::FirstWallRadius);
    assert_eq!(step.schema_version, SCHEMA_VERSION);

    let plan = plan_for(3.0, 1.0, 2.0);
    let mut future = plan;
    future.schema_version = 2;
    assert_eq!(
        future.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
}

#[test]
fn begin_requires_request_one_and_a_consistent_frame() {
    let mut second = input(1, REVISION);
    second.correlation.request_id = 2;
    assert_eq!(
        Session::begin(second).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let mut nil_session = input(1, REVISION);
    nil_session.correlation.session_id = 0;
    assert_eq!(
        Session::begin(nil_session).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut disagreeing = input(1, REVISION);
    disagreeing.frame = Some(CPlaneFrameV1 {
        origin: [1.0, 0.0, 0.0],
        ..CPlaneFrameV1::WORLD_TOP
    });
    assert_eq!(
        Session::begin(disagreeing).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nonfinite = input(1, REVISION);
    nonfinite.family.cplane.origin[0] = f64::NAN;
    assert_eq!(
        Session::begin(nonfinite).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
}

#[test]
fn operands_are_validated_and_input_limits_are_exact() {
    let operand = OperandRefV1 {
        object_id: [1; 16],
        revision: 1,
        component: None,
    };
    let at_limit = InputV1 {
        operands: vec![operand.clone(); MAX_RECORDS],
        ..input(1, REVISION)
    };
    Session::begin(at_limit).expect("exactly the record limit is admitted");
    let over = InputV1 {
        operands: vec![operand.clone(); MAX_RECORDS + 1],
        ..input(1, REVISION)
    };
    assert_eq!(
        Session::begin(over).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
    let nil = InputV1 {
        operands: vec![OperandRefV1 {
            object_id: [0; 16],
            ..operand
        }],
        ..input(1, REVISION)
    };
    assert_eq!(
        Session::begin(nil).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn text_and_plan_limits_are_exact() {
    let mut driver = Driver::new();
    let at_limit = "a".repeat(MAX_TEXT_BYTES);
    let step = driver.feed(ParsedInputV1::Text(at_limit));
    let (prompt, error) = diagnostic(&step);
    assert_eq!(prompt, FamilyPromptV1::BaseCenter);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);

    let over = "a".repeat(MAX_TEXT_BYTES + 1);
    let error = driver
        .try_feed(ParsedInputV1::Text(over))
        .expect_err("over the text limit");
    assert_eq!(error.code, ErrorCodeV1::LimitExceeded);

    let mut plan = plan_for(3.0, 1.0, 2.0);
    plan.expected_operands = vec![
        OperandRefV1 {
            object_id: [1; 16],
            revision: 1,
            component: None,
        };
        MAX_RECORDS + 1
    ];
    assert_eq!(
        plan.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Plan operands count their nested component records too.
    let mut plan = plan_for(3.0, 1.0, 2.0);
    plan.expected_operands = vec![
        OperandRefV1 {
            object_id: [1; 16],
            revision: 1,
            component: Some(ComponentRefV1 {
                owner_id: [2; 16],
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: 1,
            }),
        };
        MAX_RECORDS / 2 + 1
    ];
    assert_eq!(
        plan.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn plan_validation_rejects_every_family_invariant() {
    let plan = plan_for(3.0, 1.0, 2.0);

    let mut nil_consume = plan.clone();
    nil_consume.consume_ids = vec![[0; 16]];
    assert_eq!(
        nil_consume.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut equal = plan.clone();
    let FamilyPlanV1::Tube {
        inner_radius,
        outer_radius,
        ..
    } = &mut equal.family;
    *inner_radius = *outer_radius;
    assert_eq!(
        equal.validate().unwrap_err().code,
        ErrorCodeV1::EqualWallRadii
    );

    let mut nonfinite = plan.clone();
    let FamilyPlanV1::Tube { height, .. } = &mut nonfinite.family;
    *height = f64::NAN;
    assert_eq!(
        nonfinite.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut zero_height = plan.clone();
    let FamilyPlanV1::Tube { height, .. } = &mut zero_height.family;
    *height = 0.0;
    assert_eq!(
        zero_height.validate().unwrap_err().code,
        ErrorCodeV1::InvalidHeight
    );

    let mut zero_wall = plan;
    let FamilyPlanV1::Tube { inner_radius, .. } = &mut zero_wall.family;
    *inner_radius = 0.0;
    assert_eq!(
        zero_wall.validate().unwrap_err().code,
        ErrorCodeV1::InvalidWallRadius
    );
}
