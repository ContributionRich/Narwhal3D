//! Integration tests for the offline Ellipsoid V1 session (#709).
//!
//! Expected values are derived independently from `EllipsoidCmd` prompts and
//! option declarations (`narwhal3d/solid_commands.py`) and `bridge.make_ellipsoid`
//! half-axis role order (`narwhal3d/bridge.py`). The service fixture below
//! plays the role of the existing `EllipsoidCmd._make` exact-frame boundary
//! (`v - dot(v, z)*z` in the active CPlane) without duplicating it in `Session`.

use narwhal_command_core::other_commands::ellipsoid::v1::*;
use narwhal_command_core::protocol::{OptionKind, StepKind};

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
            operation: EllipsoidOperationV1::Ellipsoid,
            cplane: CPlaneFrameV1::WORLD_TOP,
            options: EllipsoidOptionsV1::default(),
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

/// One independent session with its own request watermark.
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
        Self::with_cplane(session_id, revision, CPlaneFrameV1::WORLD_TOP)
    }

    fn with_cplane(session_id: u64, revision: u64, cplane: CPlaneFrameV1) -> Self {
        let mut init = input(1, revision);
        init.correlation = correlation_for(session_id, 1, revision);
        init.family.cplane = cplane;
        let (session, step) = Session::begin(init).expect("a valid initial snapshot");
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

    fn reach_service(
        &mut self,
        center: Point3,
        first_endpoint: Point3,
        second_half_length: f64,
        third_half_length: f64,
    ) -> ServiceRequestV1 {
        self.feed(ParsedInputV1::Center(center));
        self.feed(ParsedInputV1::FirstAxisEndpoint(first_endpoint));
        self.feed(ParsedInputV1::SecondHalfLength(second_half_length));
        match self
            .feed(ParsedInputV1::ThirdHalfLength(third_half_length))
            .outcome
        {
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

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Stand-in for the existing `EllipsoidCmd._make` / `bridge.make_ellipsoid`
/// boundary: projects `first_endpoint - center` into `cplane` and refuses a
/// zero in-plane first axis.
fn resolve(request: &ServiceRequestV1) -> ServiceReplyV1 {
    let FamilyServiceRequestV1::ResolveEllipsoidAxes {
        center,
        first_endpoint,
        second_half_length,
        third_half_length,
        cplane,
    } = &request.request;
    let z = cplane.z_axis;
    let raw = [
        first_endpoint[0] - center[0],
        first_endpoint[1] - center[1],
        first_endpoint[2] - center[2],
    ];
    let proj_z = dot(raw, z);
    let in_plane = [
        raw[0] - proj_z * z[0],
        raw[1] - proj_z * z[1],
        raw[2] - proj_z * z[2],
    ];
    let a = dot(in_plane, in_plane).sqrt();
    let result = if a <= 0.0 {
        FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::ZeroProjectedFirstAxis,
                correlation: None,
                field: FamilyFieldV1::FirstAxisEndpoint,
                diagnostic: "Ellipsoid: the first axis has no length in the construction plane"
                    .to_owned(),
                retryable: false,
            },
        })
    } else {
        let x = [in_plane[0] / a, in_plane[1] / a, in_plane[2] / a];
        let y = cross(z, x);
        FamilyServiceResultV1::EllipsoidResolved {
            frame: CPlaneFrameV1 {
                origin: *center,
                x_axis: x,
                y_axis: y,
                z_axis: z,
            },
            semiaxes: [a, *second_half_length, *third_half_length],
        }
    };
    ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result,
    }
}

fn plan_for(
    center: Point3,
    first_endpoint: Point3,
    second_half_length: f64,
    third_half_length: f64,
) -> PlanV1 {
    let mut driver = Driver::new();
    let request = driver.reach_service(
        center,
        first_endpoint,
        second_half_length,
        third_half_length,
    );
    let reply = resolve(&request);
    ready(&driver.reply(reply))
}

#[test]
fn literal_witness_retains_three_axis_role_order_not_diameters() {
    let mut driver = Driver::new();
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::Center));

    let step = driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::FirstAxisEndpoint);
    assert_eq!(step.schema_version, SCHEMA_VERSION);

    let step = driver.feed(ParsedInputV1::FirstAxisEndpoint([2.0, 0.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::SecondHalfLength);
    assert_eq!(step.schema_version, SCHEMA_VERSION);

    let step = driver.feed(ParsedInputV1::SecondHalfLength(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::ThirdHalfLength);
    assert_eq!(step.schema_version, SCHEMA_VERSION);

    let request = match driver.feed(ParsedInputV1::ThirdHalfLength(4.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(request.schema_version, SCHEMA_VERSION);
    assert_eq!(request.correlation.session_id, SESSION);
    assert_eq!(request.correlation.service_request_id, 1);
    assert_eq!(request.correlation.document_id, DOCUMENT);
    assert_eq!(request.correlation.base_revision, REVISION);
    assert_eq!(
        request.correlation.kind,
        FamilyServiceKindV1::ResolveEllipsoidAxes
    );
    match request.request {
        FamilyServiceRequestV1::ResolveEllipsoidAxes {
            center,
            first_endpoint,
            second_half_length,
            third_half_length,
            cplane,
        } => {
            assert_eq!(center, [0.0, 0.0, 0.0]);
            assert_eq!(first_endpoint, [2.0, 0.0, 0.0]);
            assert_eq!(second_half_length, 3.0);
            assert_eq!(third_half_length, 4.0);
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
        FamilyPlanV1::Ellipsoid {
            center,
            frame,
            semiaxes,
            producer,
        } => {
            assert_eq!(center, [0.0, 0.0, 0.0]);
            assert_eq!(frame, CPlaneFrameV1::WORLD_TOP);
            assert_eq!(semiaxes, [2.0, 3.0, 4.0]);
            assert_eq!(producer, EllipsoidProducerV1::ExactEllipsoid);
        }
    }
    assert!(driver.session.is_closed());
    let duplicate = driver.try_reply(reply).expect_err("the session is closed");
    assert_eq!(duplicate.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn no_request_or_ready_after_second_half_length() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::FirstAxisEndpoint([2.0, 0.0, 0.0]));
    let step = driver.feed(ParsedInputV1::SecondHalfLength(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::ThirdHalfLength);
    assert!(!matches!(
        step.outcome,
        StepOutcomeV1::AwaitService { .. } | StepOutcomeV1::Ready { .. }
    ));
    assert!(driver.session.pending_service().is_none());
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::ThirdHalfLength)
    );
}

#[test]
fn zero_projected_first_axis_is_refused_without_ready_packet() {
    let mut driver = Driver::new();
    let request = driver.reach_service([0.0, 0.0, 0.0], [0.0, 0.0, 5.0], 3.0, 4.0);
    let reply = resolve(&request);
    let step = driver.reply(reply);
    assert!(!matches!(step.outcome, StepOutcomeV1::Ready { .. }));
    let (error, terminal) = refusal(&step);
    assert!(terminal);
    assert_eq!(error.code, ErrorCodeV1::ZeroProjectedFirstAxis);
    assert_eq!(
        error.diagnostic,
        "Ellipsoid: the first axis has no length in the construction plane"
    );
    assert!(driver.session.is_closed());
    let after = driver
        .try_feed(ParsedInputV1::ThirdHalfLength(4.0))
        .expect_err("a terminal refusal closes the session");
    assert_eq!(after.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn generic_point_and_scalar_inputs_respect_per_step_roles() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Point([1.0, 2.0, 3.0]));
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::FirstAxisEndpoint)
    );

    // First axis is a POINT step: a bare scalar cannot answer it.
    let step = driver.feed(ParsedInputV1::Scalar(5.0));
    let (seen_prompt, err) = diagnostic(&step);
    assert_eq!(seen_prompt, FamilyPromptV1::FirstAxisEndpoint);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert!(err.retryable);

    // Endpoint tilted out of CPlane: service projects it into XY ([3, 2, 3] -> length 2).
    driver.feed(ParsedInputV1::Point([3.0, 2.0, 9.0]));
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::SecondHalfLength)
    );

    // Second and third axes are DISTANCE steps: a picked point measures distance from center.
    driver.feed(ParsedInputV1::Point([1.0, 5.0, 3.0]));
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::ThirdHalfLength)
    );
    let request = match driver.feed(ParsedInputV1::Point([1.0, 2.0, 7.0])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan = ready(&driver.reply(resolve(&request)));
    match plan.family {
        FamilyPlanV1::Ellipsoid {
            center, semiaxes, ..
        } => {
            assert_eq!(center, [1.0, 2.0, 3.0]);
            assert_eq!(semiaxes, [2.0, 3.0, 4.0]);
        }
    }
}

#[test]
fn declared_unimplemented_options_and_constructions_are_refused_by_name() {
    for (mode, name) in [
        (ConstructionModeV1::Corner, "Corner"),
        (ConstructionModeV1::Diameter, "Diameter"),
        (ConstructionModeV1::FromFoci, "FromFoci"),
        (ConstructionModeV1::Vertical, "Vertical"),
        (ConstructionModeV1::AroundCurve, "AroundCurve"),
        (ConstructionModeV1::MarkFoci, "MarkFoci"),
    ] {
        let mut init = input(1, REVISION);
        init.family.options.construction = mode;
        let err = Session::begin(init).expect_err("unimplemented construction mode");
        assert_eq!(err.code, ErrorCodeV1::UnsupportedConstruction);
        assert!(err.diagnostic.contains(name));
    }

    let mut driver = Driver::new();
    for (option, name) in [
        (EllipsoidOptionV1::Corner, "Corner"),
        (EllipsoidOptionV1::Diameter, "Diameter"),
        (EllipsoidOptionV1::FromFoci, "FromFoci"),
        (EllipsoidOptionV1::Vertical, "Vertical"),
        (EllipsoidOptionV1::AroundCurve, "AroundCurve"),
        (EllipsoidOptionV1::MarkFoci, "MarkFoci"),
    ] {
        let step = driver.feed(ParsedInputV1::Option(option));
        let (error, terminal) = refusal(&step);
        assert!(!terminal);
        assert_eq!(error.code, ErrorCodeV1::UnsupportedConstruction);
        assert_eq!(
            error.diagnostic,
            format!("Ellipsoid: the {name} option is not implemented yet")
        );
        assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::Center));
    }

    // Text option matching through Protocol (case-insensitive & unique prefix).
    let step = driver.feed(ParsedInputV1::Text("fromfoci".into()));
    let (error, terminal) = refusal(&step);
    assert!(!terminal);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedConstruction);
    assert_eq!(
        error.diagnostic,
        "Ellipsoid: the FromFoci option is not implemented yet"
    );

    let step = driver.feed(ParsedInputV1::Text("Dia".into()));
    let (error, terminal) = refusal(&step);
    assert!(!terminal);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedConstruction);
    assert_eq!(
        error.diagnostic,
        "Ellipsoid: the Diameter option is not implemented yet"
    );

    let step = driver.feed(ParsedInputV1::Text("something else".into()));
    let (seen_prompt, error) = diagnostic(&step);
    assert_eq!(seen_prompt, FamilyPromptV1::Center);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
    assert!(error.retryable);
}

#[test]
fn two_independent_sessions_do_not_share_state_or_watermarks() {
    let mut a = Driver::with_identity(41, REVISION);
    let mut b = Driver::with_identity(42, REVISION);
    a.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    b.feed(ParsedInputV1::Center([10.0, 0.0, 0.0]));
    a.feed(ParsedInputV1::FirstAxisEndpoint([2.0, 0.0, 0.0]));
    let step_b = b.feed(ParsedInputV1::FirstAxisEndpoint([15.0, 0.0, 0.0]));
    assert_eq!(prompt(&step_b), FamilyPromptV1::SecondHalfLength);
    a.feed(ParsedInputV1::SecondHalfLength(3.0));
    b.feed(ParsedInputV1::SecondHalfLength(6.0));
    let req_a = match a.feed(ParsedInputV1::ThirdHalfLength(4.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let req_b = match b.feed(ParsedInputV1::ThirdHalfLength(7.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(req_a.correlation.service_request_id, 1);
    assert_eq!(req_b.correlation.service_request_id, 1);
    assert_ne!(req_a.correlation.session_id, req_b.correlation.session_id);

    let plan_a = ready(&a.reply(resolve(&req_a)));
    let plan_b = ready(&b.reply(resolve(&req_b)));
    match (plan_a.family, plan_b.family) {
        (
            FamilyPlanV1::Ellipsoid {
                center: ca,
                semiaxes: sa,
                ..
            },
            FamilyPlanV1::Ellipsoid {
                center: cb,
                semiaxes: sb,
                ..
            },
        ) => {
            assert_eq!(ca, [0.0, 0.0, 0.0]);
            assert_eq!(sa, [2.0, 3.0, 4.0]);
            assert_eq!(cb, [10.0, 0.0, 0.0]);
            assert_eq!(sb, [5.0, 6.0, 7.0]);
        }
    }
}

#[test]
fn cancel_closes_at_every_live_stage_and_enter_cancels_fixed_step() {
    for stage in 0..4 {
        let mut driver = Driver::new();
        if stage >= 1 {
            driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
        }
        if stage >= 2 {
            driver.feed(ParsedInputV1::FirstAxisEndpoint([2.0, 0.0, 0.0]));
        }
        if stage >= 3 {
            driver.feed(ParsedInputV1::SecondHalfLength(3.0));
        }
        let step = driver.feed(ParsedInputV1::Cancel);
        assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
        assert!(driver.session.is_closed());
        let err = driver
            .try_feed(ParsedInputV1::Cancel)
            .expect_err("a cancelled session is closed");
        assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
    }

    let mut driver = Driver::new();
    driver.reach_service([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], 3.0, 4.0);
    let step = driver.feed(ParsedInputV1::Cancel);
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert!(driver.session.is_closed());
    assert_eq!(
        driver.try_feed(ParsedInputV1::Cancel).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );

    let mut enter_driver = Driver::new();
    let step = enter_driver.feed(ParsedInputV1::Enter);
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert!(enter_driver.session.is_closed());
}

#[test]
fn invalid_inputs_reprompt_at_same_stage_without_advancing() {
    let mut driver = Driver::new();

    // Scalar, Select, and out-of-stage variants at Center.
    let step = driver.feed(ParsedInputV1::Scalar(1.0));
    assert_eq!(diagnostic(&step).0, FamilyPromptV1::Center);
    let step = driver.feed(ParsedInputV1::Select(Vec::new()));
    assert_eq!(diagnostic(&step).0, FamilyPromptV1::Center);
    let step = driver.feed(ParsedInputV1::FirstAxisEndpoint([1.0, 0.0, 0.0]));
    assert_eq!(diagnostic(&step).0, FamilyPromptV1::Center);

    driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    let step = driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    assert_eq!(diagnostic(&step).0, FamilyPromptV1::FirstAxisEndpoint);
    driver.feed(ParsedInputV1::FirstAxisEndpoint([2.0, 0.0, 0.0]));

    for bad in [
        ParsedInputV1::Scalar(0.0),
        ParsedInputV1::Scalar(-2.0),
        ParsedInputV1::SecondHalfLength(0.0),
    ] {
        let step = driver.feed(bad);
        let (seen, err) = diagnostic(&step);
        assert_eq!(seen, FamilyPromptV1::SecondHalfLength);
        assert_eq!(err.code, ErrorCodeV1::InvalidSemiaxis);
        assert!(err.retryable);
    }
    driver.feed(ParsedInputV1::SecondHalfLength(3.0));

    let step = driver.feed(ParsedInputV1::ThirdHalfLength(-0.5));
    let (seen, err) = diagnostic(&step);
    assert_eq!(seen, FamilyPromptV1::ThirdHalfLength);
    assert_eq!(err.code, ErrorCodeV1::InvalidSemiaxis);
    assert!(err.retryable);

    let request = match driver.feed(ParsedInputV1::ThirdHalfLength(4.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan = ready(&driver.reply(resolve(&request)));
    plan.validate().expect("valid plan after retry");
}

#[test]
fn v1_version_identity_revision_and_envelope_controls_leave_state_intact() {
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
    let accepted = driver.session.correlation().request_id;
    assert_eq!(accepted, 1);

    // Version 2 event leaves state & watermark unchanged.
    let mut v2_event = event(driver.correlation(), ParsedInputV1::Center([0.0; 3]));
    v2_event.schema_version = 2;
    assert_eq!(
        driver.session.feed(v2_event).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(driver.session.correlation().request_id, accepted);
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::Center));

    // Wrong document, wrong session, stale revision, nil request, duplicate, out-of-order.
    let mut wrong_doc = correlation_for(SESSION, 2, REVISION);
    wrong_doc.document_id = [18; 16];
    assert_eq!(
        driver
            .session
            .feed(event(wrong_doc, ParsedInputV1::Center([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(
        driver
            .session
            .feed(event(
                correlation_for(SESSION + 1, 2, REVISION),
                ParsedInputV1::Center([0.0; 3])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(
        driver
            .session
            .feed(event(
                correlation_for(SESSION, 2, REVISION - 1),
                ParsedInputV1::Center([0.0; 3])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    let nil_req_err = driver
        .session
        .feed(event(
            correlation_for(SESSION, 0, REVISION),
            ParsedInputV1::Center([0.0; 3]),
        ))
        .unwrap_err();
    assert_eq!(nil_req_err.code, ErrorCodeV1::InvalidIdentity);
    nil_req_err
        .validate()
        .expect("returned error strips malformed nil correlation");

    // Finite InputV1.frame + non-finite family.cplane returns NonFinite, not InvalidIdentity.
    let mut nonfinite_cplane = input(1, REVISION);
    nonfinite_cplane.frame = Some(CPlaneFrameV1::WORLD_TOP);
    nonfinite_cplane.family.cplane.origin[0] = f64::NAN;
    assert_eq!(
        Session::begin(nonfinite_cplane).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        driver
            .session
            .feed(event(
                correlation_for(SESSION, 1, REVISION),
                ParsedInputV1::Center([0.0; 3])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        driver
            .session
            .feed(event(
                correlation_for(SESSION, 3, REVISION),
                ParsedInputV1::Center([0.0; 3])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );

    // Oversized text leaves watermark unchanged.
    let over_text = "a".repeat(MAX_TEXT_BYTES + 1);
    assert_eq!(
        driver
            .try_feed(ParsedInputV1::Text(over_text))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(driver.session.correlation().request_id, accepted);
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::Center));

    // Corrected version-1 event at the exact same next request ID (2) succeeds.
    let step = driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::FirstAxisEndpoint);
    assert_eq!(step.schema_version, SCHEMA_VERSION);
    assert_eq!(driver.session.correlation().request_id, 2);

    // Cloned plan with version 2 fails PlanV1::validate().
    let mut plan = plan_for([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], 3.0, 4.0);
    assert_eq!(plan.schema_version, SCHEMA_VERSION);
    plan.schema_version = 2;
    assert_eq!(
        plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
}

#[test]
fn service_correlation_and_unsolicited_reply_controls() {
    let mut driver = Driver::new();
    let unsolicited = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: ServiceCorrelationV1 {
            session_id: SESSION,
            service_request_id: 1,
            document_id: DOCUMENT,
            base_revision: REVISION,
            kind: FamilyServiceKindV1::ResolveEllipsoidAxes,
        },
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::ZeroProjectedFirstAxis,
                correlation: None,
                field: FamilyFieldV1::FirstAxisEndpoint,
                diagnostic: "Ellipsoid: unsolicited refusal".to_owned(),
                retryable: false,
            },
        }),
    };
    let accepted_before = driver.session.correlation().request_id;
    assert_eq!(
        driver.try_reply(unsolicited).unwrap_err().code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(driver.session.correlation().request_id, accepted_before);
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::Center));

    let request = driver.reach_service([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], 3.0, 4.0);
    let watermark_at_service = driver.session.correlation().request_id;

    let mut wrong_version = resolve(&request);
    wrong_version.schema_version = 2;
    assert_eq!(
        driver.try_reply(wrong_version).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut wrong_q = resolve(&request);
    wrong_q.correlation.service_request_id += 1;
    assert_eq!(
        driver.try_reply(wrong_q).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut wrong_session = resolve(&request);
    wrong_session.correlation.session_id += 1;
    assert_eq!(
        driver.try_reply(wrong_session).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_doc = resolve(&request);
    wrong_doc.correlation.document_id = [19; 16];
    assert_eq!(
        driver.try_reply(wrong_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_base_rev = resolve(&request);
    wrong_base_rev.correlation.base_revision += 1;
    assert_eq!(
        driver.try_reply(wrong_base_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // Event revision mismatch against pending request base_revision.
    driver.revision += 1;
    assert_eq!(
        driver.try_reply(resolve(&request)).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    driver.revision = REVISION;

    // Parsed input during pending service is rejected without advancing.
    assert_eq!(
        driver
            .try_feed(ParsedInputV1::ThirdHalfLength(4.0))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Service reply changing second or third semiaxis is rejected before use.
    let mut swapped_semiaxes = resolve(&request);
    swapped_semiaxes.result = FamilyServiceResultV1::EllipsoidResolved {
        frame: CPlaneFrameV1::WORLD_TOP,
        semiaxes: [2.0, 4.0, 3.0],
    };
    assert_eq!(
        driver.try_reply(swapped_semiaxes).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    // Service reply with zero semiaxis is rejected before use.
    let mut zero_semiaxis = resolve(&request);
    zero_semiaxis.result = FamilyServiceResultV1::EllipsoidResolved {
        frame: CPlaneFrameV1::WORLD_TOP,
        semiaxes: [0.0, 3.0, 4.0],
    };
    assert_eq!(
        driver.try_reply(zero_semiaxis).unwrap_err().code,
        ErrorCodeV1::InvalidSemiaxis
    );

    assert_eq!(
        driver.session.correlation().request_id,
        watermark_at_service
    );
    assert!(driver.session.pending_service().is_some());

    // Corrected version-1 reply succeeds once; duplicate cannot emit a second plan.
    let plan = ready(&driver.reply(resolve(&request)));
    plan.validate().expect("valid plan");
    assert_eq!(
        driver.try_reply(resolve(&request)).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );

    // A terminal NamedRefusal always clears retryable, and a revision advance
    // during pending service can be recovered by Cancel at the new revision.
    let mut retry_refusal_driver = Driver::new();
    let req = retry_refusal_driver.reach_service([0.0, 0.0, 0.0], [0.0, 0.0, 5.0], 3.0, 4.0);
    let mut refusal_reply = resolve(&req);
    if let FamilyServiceResultV1::NamedRefusal(ref mut nr) = refusal_reply.result {
        nr.error.retryable = true;
    }
    let (err, terminal) = refusal(&retry_refusal_driver.reply(refusal_reply));
    assert!(terminal);
    assert!(!err.retryable);
    assert!(retry_refusal_driver.session.is_closed());

    let mut advanced_doc = Driver::new();
    let pending_req = advanced_doc.reach_service([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], 3.0, 4.0);
    advanced_doc.revision = REVISION + 1;
    assert_eq!(
        advanced_doc
            .try_reply(resolve(&pending_req))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    let cancel_step = advanced_doc.feed(ParsedInputV1::Cancel);
    assert!(matches!(cancel_step.outcome, StepOutcomeV1::Cancelled));
    assert!(advanced_doc.session.is_closed());
    let mut fresh = Driver::with_identity(SESSION + 1, REVISION + 1);
    let fresh_req = fresh.reach_service([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], 3.0, 4.0);
    let fresh_plan = ready(&fresh.reply(resolve(&fresh_req)));
    fresh_plan
        .validate()
        .expect("fresh session at new revision");
}

#[test]
fn nonfinite_inputs_derived_distances_and_service_replies_reject_without_advancing() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Center([-1.0e308, 0.0, 0.0]));
    let accepted = driver.session.correlation().request_id;

    for bad in [
        ParsedInputV1::Point([f64::NAN, 0.0, 0.0]),
        ParsedInputV1::Scalar(f64::INFINITY),
        ParsedInputV1::Center([f64::NEG_INFINITY, 0.0, 0.0]),
        ParsedInputV1::FirstAxisEndpoint([f64::NAN, 0.0, 0.0]),
        ParsedInputV1::SecondHalfLength(f64::INFINITY),
        ParsedInputV1::ThirdHalfLength(f64::NAN),
    ] {
        let err = driver.try_feed(bad).expect_err("nonfinite payload");
        assert_eq!(err.code, ErrorCodeV1::NonFinite);
        assert!(!err.retryable);
        assert_eq!(driver.session.correlation().request_id, accepted);
    }

    driver.feed(ParsedInputV1::FirstAxisEndpoint([0.0, 0.0, 0.0]));
    let accepted = driver.session.correlation().request_id;

    // Finite endpoints whose distance overflows f64 to +inf.
    let err = driver
        .try_feed(ParsedInputV1::Point([1.0e308, 0.0, 0.0]))
        .expect_err("overflowing derived distance");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert!(!err.retryable);
    assert_eq!(driver.session.correlation().request_id, accepted);
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::SecondHalfLength)
    );

    driver.feed(ParsedInputV1::SecondHalfLength(3.0));
    let accepted = driver.session.correlation().request_id;
    let err = driver
        .try_feed(ParsedInputV1::Point([1.0e308, 0.0, 0.0]))
        .expect_err("overflowing third distance");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert!(!err.retryable);
    assert_eq!(driver.session.correlation().request_id, accepted);

    let request = match driver.feed(ParsedInputV1::ThirdHalfLength(4.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let mut nonfinite_reply = resolve(&request);
    nonfinite_reply.result = FamilyServiceResultV1::EllipsoidResolved {
        frame: CPlaneFrameV1::WORLD_TOP,
        semiaxes: [f64::NAN, 3.0, 4.0],
    };
    assert_eq!(
        driver.try_reply(nonfinite_reply).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
    assert!(driver.session.pending_service().is_some());
}

#[test]
fn resource_bounds_and_plan_invariants_are_exact() {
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
    Session::begin(at_limit).expect("exact record limit admitted");

    let over_limit = InputV1 {
        operands: vec![operand.clone(); half + 1],
        ..input(1, REVISION)
    };
    assert_eq!(
        Session::begin(over_limit).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    let mut driver = Driver::new();
    let step = driver.feed(ParsedInputV1::Select(vec![operand.clone(); half]));
    assert_eq!(diagnostic(&step).1.code, ErrorCodeV1::UnsupportedRoute);

    let watermark = driver.next_request;
    assert_eq!(
        driver
            .try_feed(ParsedInputV1::Select(vec![operand; half + 1]))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(driver.next_request, watermark);

    let at_text_limit = "x".repeat(MAX_TEXT_BYTES);
    let step = driver.feed(ParsedInputV1::Text(at_text_limit));
    assert_eq!(diagnostic(&step).1.code, ErrorCodeV1::UnsupportedRoute);

    let plan = plan_for([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], 3.0, 4.0);

    let mut nil_consume = plan.clone();
    nil_consume.consume_ids = vec![[0; 16]];
    assert_eq!(
        nil_consume.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut non_empty_consume = plan.clone();
    non_empty_consume.consume_ids = vec![[9; 16]];
    assert_eq!(
        non_empty_consume.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut over_plan_operands = plan.clone();
    over_plan_operands.expected_operands = vec![
        OperandRefV1 {
            object_id: [1; 16],
            revision: 1,
            component: None,
        };
        MAX_RECORDS + 1
    ];
    assert_eq!(
        over_plan_operands.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    let mut nonfinite_center = plan.clone();
    let FamilyPlanV1::Ellipsoid { center, .. } = &mut nonfinite_center.family;
    *center = [f64::NAN, 0.0, 0.0];
    assert_eq!(
        nonfinite_center.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut zero_axis = plan;
    let FamilyPlanV1::Ellipsoid { semiaxes, .. } = &mut zero_axis.family;
    *semiaxes = [2.0, 0.0, 4.0];
    assert_eq!(
        zero_axis.validate().unwrap_err().code,
        ErrorCodeV1::InvalidSemiaxis
    );
}

#[test]
fn descriptor_matches_source_prompts_and_options() {
    let desc = EllipsoidOperationV1::Ellipsoid.descriptor();
    desc.validate().expect("valid Ellipsoid descriptor");
    assert_eq!(desc.name, "Ellipsoid");
    assert_eq!(
        desc.steps,
        vec![
            ("Ellipsoid center:".to_owned(), StepKind::Point),
            ("End of first axis:".to_owned(), StepKind::Point),
            ("End of second axis:".to_owned(), StepKind::Distance),
            ("End of third axis:".to_owned(), StepKind::Distance),
        ]
    );
    let option_names: Vec<&str> = desc.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(
        option_names,
        vec![
            "Corner",
            "Diameter",
            "FromFoci",
            "Vertical",
            "AroundCurve",
            "MarkFoci",
        ]
    );
    assert!(desc.options.iter().all(|o| o.kind == OptionKind::Mode));
}
