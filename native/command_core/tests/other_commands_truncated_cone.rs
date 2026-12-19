//! Integration tests for the offline TruncatedCone V1 session (#710).
//!
//! Expected values are DERIVED controls from `TruncatedConeCmd` (`Base of
//! truncated cone:`, `Radius at base:`, `Top of truncated cone:`, `Radius at
//! top:`, `Solid` toggle, and `_PrimitiveCmd.not_built` modes) and
//! `bridge.make_truncated_cone`.

use narwhal_command_core::other_commands::truncated_cone::v1::*;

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

fn input_with(session_id: u64, request_id: u64, revision: u64, cplane: CPlaneFrameV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(session_id, request_id, revision),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1::new(cplane),
    }
}

fn input(request_id: u64, revision: u64) -> InputV1 {
    input_with(SESSION, request_id, revision, CPlaneFrameV1::WORLD_TOP)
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

struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
    session_id: u64,
}

impl Driver {
    fn new() -> Self {
        Self::with_identity(SESSION, REVISION, CPlaneFrameV1::WORLD_TOP)
    }

    fn with_identity(session_id: u64, revision: u64, cplane: CPlaneFrameV1) -> Self {
        let (session, step) =
            Session::begin(input_with(session_id, 1, revision, cplane)).expect("valid begin");
        step.validate().expect("valid begin step");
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
        if let Ok(ref step) = result {
            step.validate().expect("emitted step validates");
            assert_eq!(step.schema_version, SCHEMA_VERSION);
            self.next_request += 1;
        }
        result
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }

    fn try_reply(&mut self, reply: ServiceReplyV1) -> Result<StepV1, ErrorV1> {
        let result = self.session.feed(reply_event(self.correlation(), reply));
        if let Ok(ref step) = result {
            step.validate().expect("emitted step validates");
            assert_eq!(step.schema_version, SCHEMA_VERSION);
            self.next_request += 1;
        }
        result
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        self.try_reply(reply).expect("accepted service reply")
    }

    fn reach_service(
        &mut self,
        base_center: Point3,
        r1: f64,
        height: f64,
        r2: f64,
    ) -> ServiceRequestV1 {
        self.feed(ParsedInputV1::BaseCenter(base_center));
        self.feed(ParsedInputV1::BaseRadius(r1));
        self.feed(ParsedInputV1::Height(height));
        match self.feed(ParsedInputV1::EndRadius(r2)).outcome {
            StepOutcomeV1::AwaitService { request } => {
                request.validate().expect("service request validates");
                request
            }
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
        } => (*prompt, diagnostic.clone().expect("expected diagnostic")),
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn ready(step: &StepV1) -> PlanV1 {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => {
            plan.validate().expect("plan validates");
            assert_eq!(plan.schema_version, SCHEMA_VERSION);
            plan.clone()
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn refusal(step: &StepV1) -> (ErrorV1, bool) {
    match &step.outcome {
        StepOutcomeV1::Refused { error, terminal } => (error.clone(), *terminal),
        other => panic!("expected Refused, got {other:?}"),
    }
}

fn resolve(request: &ServiceRequestV1) -> ServiceReplyV1 {
    let FamilyServiceRequestV1::ResolveFrustum {
        base_center,
        base_radius_intent,
        height_intent,
        end_radius_intent,
        cplane,
    } = &request.request;
    let frame = CPlaneFrameV1 {
        origin: *base_center,
        ..*cplane
    };
    ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::FrustumResolved {
            frame,
            base_radius: base_radius_intent.radius,
            height: height_intent.signed_height,
            end_radius: end_radius_intent.radius,
            end_center: end_radius_intent.measurement_origin.center,
        },
    }
}

#[test]
fn descriptor_reuses_protocol_and_validates() {
    let desc = TruncatedConeOperationV1::TruncatedCone.descriptor();
    desc.validate().expect("descriptor validates");
    assert_eq!(desc.name, "TruncatedCone");
    let prompts: Vec<&str> = desc.steps.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        prompts,
        vec![
            "Base of truncated cone:",
            "Radius at base:",
            "Top of truncated cone:",
            "Radius at top:",
        ]
    );
    assert_eq!(desc.options.len(), 9);
    assert_eq!(desc.options[0].name, "Solid");
}

#[test]
fn literal_witness_closed_frustum_and_toggle_solid_no_at_last_stage_open_surface() {
    // Witness 1a: Base [0,0,0], r1=2, height=3, r2=1 -> [2,3,1] with Solid=true.
    let mut closed = Driver::new();
    let step = closed.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::BaseRadius);
    let step = closed.feed(ParsedInputV1::BaseRadius(2.0));
    assert_eq!(prompt(&step), FamilyPromptV1::Height);
    let step = closed.feed(ParsedInputV1::Height(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::EndRadius);
    assert_eq!(
        closed.session.top_circle_origin(),
        Some(TopCircleOriginV1 {
            center: [0.0, 0.0, 3.0]
        })
    );
    let req_closed = match closed.feed(ParsedInputV1::EndRadius(1.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan_closed = ready(&closed.reply(resolve(&req_closed)));
    assert_eq!(plan_closed.consume_ids, Vec::<[u8; 16]>::new());
    assert_eq!(
        plan_closed.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    match plan_closed.family {
        FamilyPlanV1::TruncatedCone {
            frame,
            base_radius,
            height,
            end_radius,
            end_center,
            solid,
            producer,
        } => {
            assert_eq!(frame.origin, [0.0, 0.0, 0.0]);
            assert_eq!([base_radius, height, end_radius], [2.0, 3.0, 1.0]);
            assert_eq!(end_center, [0.0, 0.0, 3.0]);
            assert!(solid);
            assert_eq!(producer, TruncatedConeProducerV1::ExactClosedFrustum);
        }
    }

    // Witness 1b: Toggle Solid=No at the last stage (EndRadius) -> open-surface request.
    let mut open = Driver::new();
    open.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    open.feed(ParsedInputV1::BaseRadius(2.0));
    open.feed(ParsedInputV1::Height(3.0));
    let toggle_step = open.feed(ParsedInputV1::Solid(false));
    assert_eq!(prompt(&toggle_step), FamilyPromptV1::EndRadius);
    assert!(!open.session.solid());
    let req_open = match open.feed(ParsedInputV1::EndRadius(1.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan_open = ready(&open.reply(resolve(&req_open)));
    match plan_open.family {
        FamilyPlanV1::TruncatedCone {
            base_radius,
            height,
            end_radius,
            end_center,
            solid,
            producer,
            ..
        } => {
            assert_eq!([base_radius, height, end_radius], [2.0, 3.0, 1.0]);
            assert_eq!(end_center, [0.0, 0.0, 3.0]);
            assert!(!solid);
            assert_eq!(producer, TruncatedConeProducerV1::ExactOpenConicalSurface);
        }
    }

    // Text Solid=No then bare Solid toggles back to Solid=Yes.
    let mut toggled = Driver::new();
    toggled.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    toggled.feed(ParsedInputV1::BaseRadius(2.0));
    toggled.feed(ParsedInputV1::Height(3.0));
    assert_eq!(
        prompt(&toggled.feed(ParsedInputV1::Text("Solid=No".into()))),
        FamilyPromptV1::EndRadius
    );
    assert!(!toggled.session.solid());
    assert_eq!(
        prompt(&toggled.feed(ParsedInputV1::Text("Solid".into()))),
        FamilyPromptV1::EndRadius
    );
    assert!(toggled.session.solid());
}

#[test]
fn end_radius_uses_top_circle_origin_and_never_remeasures_from_base() {
    // Witness 2a: already-resolved scalar 1 about [0,0,3] remains 1 (not remeasured from [0,0,0]).
    let mut scalar_driver = Driver::new();
    let req = scalar_driver.reach_service([0.0, 0.0, 0.0], 2.0, 3.0, 1.0);
    match &req.request {
        FamilyServiceRequestV1::ResolveFrustum {
            base_center,
            base_radius_intent,
            height_intent,
            end_radius_intent,
            ..
        } => {
            assert_eq!(*base_center, [0.0, 0.0, 0.0]);
            assert_eq!(base_radius_intent.origin, [0.0, 0.0, 0.0]);
            assert_eq!(
                height_intent.top_origin,
                TopCircleOriginV1 {
                    center: [0.0, 0.0, 3.0]
                }
            );
            assert_eq!(
                end_radius_intent.measurement_origin,
                TopCircleOriginV1 {
                    center: [0.0, 0.0, 3.0]
                }
            );
            assert_eq!(end_radius_intent.radius, 1.0);
        }
    }
    let plan = ready(&scalar_driver.reply(resolve(&req)));
    match plan.family {
        FamilyPlanV1::TruncatedCone {
            base_radius,
            height,
            end_radius,
            end_center,
            ..
        } => {
            assert_eq!([base_radius, height, end_radius], [2.0, 3.0, 1.0]);
            assert_eq!(end_center, [0.0, 0.0, 3.0]);
        }
    }

    // Witness 2b: picked Point([1, 0, 3]) at EndRadius measures 1.0 from [0,0,3] (not sqrt(10) from [0,0,0]).
    let mut point_driver = Driver::new();
    point_driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    point_driver.feed(ParsedInputV1::Point([2.0, 0.0, 0.0]));
    point_driver.feed(ParsedInputV1::Point([0.0, 0.0, 3.0]));
    let req = match point_driver
        .feed(ParsedInputV1::Point([1.0, 0.0, 3.0]))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan = ready(&point_driver.reply(resolve(&req)));
    match plan.family {
        FamilyPlanV1::TruncatedCone {
            base_radius,
            height,
            end_radius,
            end_center,
            ..
        } => {
            assert_eq!([base_radius, height, end_radius], [2.0, 3.0, 1.0]);
            assert_eq!(end_center, [0.0, 0.0, 3.0]);
        }
    }

    // Witness 2c: signed negative height and non-origin base on a Front CPlane.
    let front = CPlaneFrameV1 {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 0.0, 1.0],
        z_axis: [0.0, -1.0, 0.0],
    };
    let mut neg_driver = Driver::with_identity(SESSION, REVISION, front);
    neg_driver.feed(ParsedInputV1::BaseCenter([1.0, 2.0, 3.0]));
    neg_driver.feed(ParsedInputV1::BaseRadius(3.0));
    // Signed height -4 along Front z=[0,-1,0] places top circle at [1, 2 + 4, 3] = [1, 6, 3].
    neg_driver.feed(ParsedInputV1::Height(-4.0));
    assert_eq!(
        neg_driver.session.top_circle_origin(),
        Some(TopCircleOriginV1 {
            center: [1.0, 6.0, 3.0]
        })
    );
    let req = match neg_driver
        .feed(ParsedInputV1::Point([2.5, 6.0, 3.0]))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan = ready(&neg_driver.reply(resolve(&req)));
    match plan.family {
        FamilyPlanV1::TruncatedCone {
            base_radius,
            height,
            end_radius,
            end_center,
            ..
        } => {
            assert_eq!([base_radius, height, end_radius], [3.0, -4.0, 1.5]);
            assert_eq!(end_center, [1.0, 6.0, 3.0]);
        }
    }
}

#[test]
fn unsupported_construction_modes_refuse_nonterminally_by_name() {
    let modes = [
        (ConstructionModeV1::Vertical, "Vertical"),
        (ConstructionModeV1::AroundCurve, "AroundCurve"),
        (ConstructionModeV1::TwoPoint, "2Point"),
        (ConstructionModeV1::ThreePoint, "3Point"),
        (ConstructionModeV1::Tangent, "Tangent"),
        (ConstructionModeV1::FitPoints, "FitPoints"),
        (ConstructionModeV1::Diameter, "Diameter"),
        (
            ConstructionModeV1::DirectionConstraint,
            "DirectionConstraint",
        ),
    ];
    let mut driver = Driver::new();
    for (mode, name) in modes {
        let step = driver.feed(ParsedInputV1::ConstructionMode(mode));
        let (err, terminal) = refusal(&step);
        assert!(!terminal);
        assert_eq!(err.code, ErrorCodeV1::UnsupportedConstruction);
        assert_eq!(
            err.diagnostic,
            format!("TruncatedCone: the {name} option is not implemented yet")
        );
        assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::BaseCenter));

        let step = driver.feed(ParsedInputV1::Text(name.to_ascii_lowercase()));
        let (err, terminal) = refusal(&step);
        assert!(!terminal);
        assert_eq!(err.code, ErrorCodeV1::UnsupportedConstruction);
        assert_eq!(
            err.diagnostic,
            format!("TruncatedCone: the {name} option is not implemented yet")
        );
    }

    // Begin with an unsupported construction mode refuses before creating a session.
    let mut bad_begin = input(1, REVISION);
    bad_begin.family.options.construction = ConstructionModeV1::Vertical;
    assert_eq!(
        Session::begin(bad_begin).unwrap_err().code,
        ErrorCodeV1::UnsupportedConstruction
    );
}

#[test]
fn two_independent_sessions_do_not_share_state() {
    let mut a = Driver::with_identity(41, REVISION, CPlaneFrameV1::WORLD_TOP);
    let mut b = Driver::with_identity(42, REVISION, CPlaneFrameV1::WORLD_TOP);
    a.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    b.feed(ParsedInputV1::BaseCenter([10.0, 0.0, 0.0]));
    a.feed(ParsedInputV1::Solid(false));
    assert!(!a.session.solid());
    assert!(b.session.solid());

    let req_a = {
        a.feed(ParsedInputV1::BaseRadius(2.0));
        a.feed(ParsedInputV1::Height(3.0));
        match a.feed(ParsedInputV1::EndRadius(1.0)).outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService, got {other:?}"),
        }
    };
    let req_b = b.reach_service([10.0, 0.0, 0.0], 5.0, 6.0, 2.5);
    assert_eq!(req_a.correlation.session_id, 41);
    assert_eq!(req_b.correlation.session_id, 42);
    assert_eq!(req_a.correlation.service_request_id, 1);
    assert_eq!(req_b.correlation.service_request_id, 1);

    let plan_a = ready(&a.reply(resolve(&req_a)));
    let plan_b = ready(&b.reply(resolve(&req_b)));
    match (plan_a.family, plan_b.family) {
        (
            FamilyPlanV1::TruncatedCone {
                base_radius: r1a,
                height: ha,
                end_radius: r2a,
                end_center: ca,
                solid: sa,
                producer: pa,
                ..
            },
            FamilyPlanV1::TruncatedCone {
                base_radius: r1b,
                height: hb,
                end_radius: r2b,
                end_center: cb,
                solid: sb,
                producer: pb,
                ..
            },
        ) => {
            assert_eq!([r1a, ha, r2a], [2.0, 3.0, 1.0]);
            assert_eq!(ca, [0.0, 0.0, 3.0]);
            assert!(!sa);
            assert_eq!(pa, TruncatedConeProducerV1::ExactOpenConicalSurface);

            assert_eq!([r1b, hb, r2b], [5.0, 6.0, 2.5]);
            assert_eq!(cb, [10.0, 0.0, 6.0]);
            assert!(sb);
            assert_eq!(pb, TruncatedConeProducerV1::ExactClosedFrustum);
        }
    }
}

#[test]
fn cancellation_and_invalid_input_retries() {
    for stage in 0..=4 {
        let mut d = Driver::new();
        if stage >= 1 {
            d.feed(ParsedInputV1::BaseCenter([0.0; 3]));
        }
        if stage >= 2 {
            d.feed(ParsedInputV1::BaseRadius(2.0));
        }
        if stage >= 3 {
            d.feed(ParsedInputV1::Height(3.0));
        }
        if stage >= 4 {
            d.feed(ParsedInputV1::EndRadius(1.0));
        }
        let step = d.feed(ParsedInputV1::Cancel);
        assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
        assert!(d.session.is_closed());
        assert_eq!(
            d.try_feed(ParsedInputV1::Cancel).unwrap_err().code,
            ErrorCodeV1::AlreadyComplete
        );
    }

    let mut enter_driver = Driver::new();
    assert!(matches!(
        enter_driver.feed(ParsedInputV1::Enter).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert_eq!(
        enter_driver
            .try_feed(ParsedInputV1::Enter)
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    let mut d = Driver::new();
    let (p, err) = diagnostic(&d.feed(ParsedInputV1::Scalar(2.0)));
    assert_eq!(p, FamilyPromptV1::BaseCenter);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert!(err.retryable);
    d.feed(ParsedInputV1::BaseCenter([0.0; 3]));

    for bad in [0.0, -1.0] {
        let (p, err) = diagnostic(&d.feed(ParsedInputV1::BaseRadius(bad)));
        assert_eq!(p, FamilyPromptV1::BaseRadius);
        assert_eq!(err.code, ErrorCodeV1::InvalidBaseRadius);
        assert!(err.retryable);
    }
    d.feed(ParsedInputV1::BaseRadius(2.0));

    for bad in [0.0, -0.0, 1e-15] {
        let (p, err) = diagnostic(&d.feed(ParsedInputV1::Height(bad)));
        assert_eq!(p, FamilyPromptV1::Height);
        assert_eq!(err.code, ErrorCodeV1::ZeroHeight);
        assert!(err.retryable);
    }
    d.feed(ParsedInputV1::Height(3.0));

    for bad in [0.0, -0.5] {
        let (p, err) = diagnostic(&d.feed(ParsedInputV1::EndRadius(bad)));
        assert_eq!(p, FamilyPromptV1::EndRadius);
        assert_eq!(err.code, ErrorCodeV1::InvalidEndRadius);
        assert!(err.retryable);
    }
    let req = match d.feed(ParsedInputV1::EndRadius(1.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan = ready(&d.reply(resolve(&req)));
    plan.validate().expect("valid after retries");
}

#[test]
fn v1_contract_controls_versions_watermarks_service_correlation_and_closed() {
    // 1. begin with schema_version=2 returns UnsupportedVersion and no Session.
    let mut bad_begin = input(1, REVISION);
    bad_begin.schema_version = 2;
    assert_eq!(
        Session::begin(bad_begin).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // 2. Admitted session S=41, D=[17;16], revision=7, begin request=1.
    let mut d = Driver::new();
    let watermark_before = d.session.correlation().request_id;
    assert_eq!(watermark_before, 1);

    // Unsolicited constructible refusal-control reply on live no-service phase -> UnexpectedService.
    let unsolicited = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: ServiceCorrelationV1 {
            session_id: SESSION,
            service_request_id: 1,
            document_id: DOCUMENT,
            base_revision: REVISION,
            kind: FamilyServiceKindV1::ResolveFrustum,
        },
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::UnsupportedConstruction,
                correlation: None,
                field: FamilyFieldV1::Family,
                diagnostic: "TruncatedCone: unsolicited control".into(),
                retryable: false,
            },
        }),
    };
    assert_eq!(
        d.try_reply(unsolicited).unwrap_err().code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(d.session.correlation().request_id, 1);
    assert_eq!(d.session.prompt(), Some(FamilyPromptV1::BaseCenter));

    // Structurally valid events with version 2, wrong document/session/revision,
    // duplicate/out-of-order request_id, or oversized text leave state & watermark unchanged.
    let mut ev_v2 = event(d.correlation(), ParsedInputV1::BaseCenter([0.0; 3]));
    ev_v2.schema_version = 2;
    assert_eq!(
        d.session.feed(ev_v2).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut wrong_doc = d.correlation();
    wrong_doc.document_id = [99; 16];
    assert_eq!(
        d.session
            .feed(event(wrong_doc, ParsedInputV1::BaseCenter([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_sess = d.correlation();
    wrong_sess.session_id = SESSION + 1;
    assert_eq!(
        d.session
            .feed(event(wrong_sess, ParsedInputV1::BaseCenter([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut stale_rev = d.correlation();
    stale_rev.document_revision = REVISION - 1;
    assert_eq!(
        d.session
            .feed(event(stale_rev, ParsedInputV1::BaseCenter([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    let dup_req = correlation_for(SESSION, 1, REVISION);
    assert_eq!(
        d.session
            .feed(event(dup_req, ParsedInputV1::BaseCenter([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );

    let gap_req = correlation_for(SESSION, 3, REVISION);
    assert_eq!(
        d.session
            .feed(event(gap_req, ParsedInputV1::BaseCenter([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let oversized = "x".repeat(MAX_TEXT_BYTES + 1);
    assert_eq!(
        d.try_feed(ParsedInputV1::Text(oversized)).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    assert_eq!(d.session.correlation().request_id, 1);
    assert_eq!(d.session.prompt(), Some(FamilyPromptV1::BaseCenter));

    // Corrected version-1 event at the SAME next request ID (2) still works!
    let step = d.feed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    assert_eq!(step.correlation.request_id, 2);
    assert_eq!(prompt(&step), FamilyPromptV1::BaseRadius);

    d.feed(ParsedInputV1::BaseRadius(2.0));
    d.feed(ParsedInputV1::Height(3.0));
    let req = match d.feed(ParsedInputV1::EndRadius(1.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let pending_watermark = d.session.correlation().request_id;

    // 3. Pending service request Q: bad version, wrong Q/session/doc/revision/kind refused before use.
    let mut r_v2 = resolve(&req);
    r_v2.schema_version = 2;
    assert_eq!(
        d.try_reply(r_v2).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut r_q = resolve(&req);
    r_q.correlation.service_request_id += 1;
    assert_eq!(
        d.try_reply(r_q).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut r_sess = resolve(&req);
    r_sess.correlation.session_id += 1;
    assert_eq!(
        d.try_reply(r_sess).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut r_doc = resolve(&req);
    r_doc.correlation.document_id = [88; 16];
    assert_eq!(
        d.try_reply(r_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut r_rev = resolve(&req);
    r_rev.correlation.base_revision += 1;
    assert_eq!(
        d.try_reply(r_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    d.revision += 1;
    assert_eq!(
        d.try_reply(resolve(&req)).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    d.revision = REVISION;

    let mut r_kind = resolve(&req);
    r_kind.correlation.kind = FamilyServiceKindV1::UnexpectedKindControl;
    assert_eq!(
        d.try_reply(r_kind).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    // Tampered resolved geometry or placement frame is rejected before closing/emitting plan.
    let mut r_tampered_end = resolve(&req);
    if let FamilyServiceResultV1::FrustumResolved {
        ref mut end_center, ..
    } = r_tampered_end.result
    {
        *end_center = [0.0, 0.0, 99.0];
    }
    assert_eq!(
        d.try_reply(r_tampered_end).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut r_tampered_frame = resolve(&req);
    if let FamilyServiceResultV1::FrustumResolved { ref mut frame, .. } = r_tampered_frame.result {
        frame.origin = [99.0, 0.0, 0.0];
    }
    assert_eq!(
        d.try_reply(r_tampered_frame).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut bad_req = req.clone();
    bad_req.correlation.kind = FamilyServiceKindV1::UnexpectedKindControl;
    assert_eq!(
        bad_req.validate().unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    assert_eq!(d.session.correlation().request_id, pending_watermark);
    assert!(d.session.pending_service().is_some());

    // Corrected version-1 reply succeeds once; duplicate cannot emit a second plan.
    let plan = ready(&d.reply(resolve(&req)));
    assert!(d.session.is_closed());
    assert_eq!(
        d.try_reply(resolve(&req)).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );

    // Mutating cloned plan version to 2 fails PlanV1::validate with UnsupportedVersion.
    let mut cloned = plan;
    cloned.schema_version = 2;
    assert_eq!(
        cloned.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Terminal NamedRefusal closes the session and further feed returns AlreadyComplete.
    let mut ref_driver = Driver::new();
    let ref_req = ref_driver.reach_service([0.0; 3], 2.0, 3.0, 2.0);
    let named_ref = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: ref_req.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::UnsupportedConstruction,
                correlation: None,
                field: FamilyFieldV1::EndRadius,
                diagnostic: "TruncatedCone: equal radii refused by service".into(),
                retryable: false,
            },
        }),
    };
    let (err, terminal) = refusal(&ref_driver.reply(named_ref));
    assert!(terminal);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedConstruction);
    assert!(ref_driver.session.is_closed());
    assert_eq!(
        ref_driver.try_feed(ParsedInputV1::Cancel).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn resource_bounds_nonfinite_and_plan_validation_controls() {
    let nested_operand = OperandRefV1 {
        object_id: [1; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [1; 16],
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: 1,
        }),
    };
    let mismatched_owner = InputV1 {
        operands: vec![OperandRefV1 {
            object_id: [1; 16],
            revision: 1,
            component: Some(ComponentRefV1 {
                owner_id: [2; 16],
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: 1,
            }),
        }],
        ..input(1, REVISION)
    };
    assert_eq!(
        Session::begin(mismatched_owner).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let half = MAX_RECORDS / 2;

    let at_limit = InputV1 {
        operands: vec![nested_operand; half],
        ..input(1, REVISION)
    };
    Session::begin(at_limit).expect("exact record bound admitted");

    let over_limit = InputV1 {
        operands: vec![nested_operand; half + 1],
        ..input(1, REVISION)
    };
    assert_eq!(
        Session::begin(over_limit).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    let mut d = Driver::new();
    let at_text = "a".repeat(MAX_TEXT_BYTES);
    let (_, err) = diagnostic(&d.feed(ParsedInputV1::Text(at_text)));
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);

    let over_text = "a".repeat(MAX_TEXT_BYTES + 1);
    assert_eq!(
        d.try_feed(ParsedInputV1::Text(over_text)).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    let exact_ref_ok = ExactRefV1 {
        token: vec![1u8; MAX_PAYLOAD_BYTES],
        geometry_kind: GeometryKindV1::Solid,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    };
    exact_ref_ok
        .validate()
        .expect("exact payload limit admitted");

    let exact_ref_over = ExactRefV1 {
        token: vec![1u8; MAX_PAYLOAD_BYTES + 1],
        ..exact_ref_ok
    };
    assert_eq!(
        exact_ref_over.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    let curve_facts = CurveFrameFactsV1 {
        curve: OperandRefV1 {
            object_id: [3; 16],
            revision: 1,
            component: None,
        },
        point: [0.0, 0.0, 0.0],
        tangent: [1.0, 0.0, 0.0],
    };
    curve_facts.validate().expect("valid curve facts");

    // NonFinite inputs and overflowing derived height/end_center leave state unchanged.
    let mut nf = Driver::new();
    nf.feed(ParsedInputV1::BaseCenter([-1.0e308, 0.0, 0.0]));
    let wm = nf.session.correlation().request_id;
    assert_eq!(
        nf.try_feed(ParsedInputV1::Point([1.0e308, 0.0, 0.0]))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(nf.session.correlation().request_id, wm);
    assert_eq!(
        nf.try_feed(ParsedInputV1::BaseRadius(f64::NAN))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    nf.feed(ParsedInputV1::BaseRadius(2.0));
    assert_eq!(
        nf.try_feed(ParsedInputV1::Point([1.0e308, 0.0, 0.0]))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        nf.try_feed(ParsedInputV1::Height(f64::INFINITY))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );

    // PlanV1::validate checks consume_ids, solid/producer agreement, and finite/non-zero fields.
    let mut base_driver = Driver::new();
    let req = base_driver.reach_service([0.0; 3], 2.0, 3.0, 1.0);
    let plan = ready(&base_driver.reply(resolve(&req)));

    let mut bad_consume = plan.clone();
    bad_consume.consume_ids.push([5; 16]);
    assert_eq!(
        bad_consume.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_producer = plan.clone();
    let FamilyPlanV1::TruncatedCone {
        ref mut producer, ..
    } = bad_producer.family;
    *producer = TruncatedConeProducerV1::ExactOpenConicalSurface;
    assert_eq!(
        bad_producer.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_height = plan;
    let FamilyPlanV1::TruncatedCone { ref mut height, .. } = bad_height.family;
    *height = 0.0;
    assert_eq!(
        bad_height.validate().unwrap_err().code,
        ErrorCodeV1::ZeroHeight
    );
}

#[test]
fn plan_validation_and_resolved_reply_reject_non_positive_base_and_end_radius() {
    let mut driver = Driver::new();
    let req = driver.reach_service([0.0; 3], 2.0, 3.0, 1.0);

    for bad in [0.0, -1.0] {
        let mut bad_reply = resolve(&req);
        if let FamilyServiceResultV1::FrustumResolved {
            ref mut base_radius,
            ..
        } = bad_reply.result
        {
            *base_radius = bad;
        }
        let err = driver.try_reply(bad_reply).unwrap_err();
        assert_eq!(err.code, ErrorCodeV1::InvalidBaseRadius);
        assert_eq!(err.field, FamilyFieldV1::BaseRadius);
    }

    for bad in [0.0, -0.5] {
        let mut bad_reply = resolve(&req);
        if let FamilyServiceResultV1::FrustumResolved {
            ref mut end_radius, ..
        } = bad_reply.result
        {
            *end_radius = bad;
        }
        let err = driver.try_reply(bad_reply).unwrap_err();
        assert_eq!(err.code, ErrorCodeV1::InvalidEndRadius);
        assert_eq!(err.field, FamilyFieldV1::EndRadius);
    }

    let plan = ready(&driver.reply(resolve(&req)));

    for bad in [0.0, -1.0] {
        let mut bad_base = plan.clone();
        let FamilyPlanV1::TruncatedCone {
            ref mut base_radius,
            ..
        } = bad_base.family;
        *base_radius = bad;
        let err = bad_base.validate().unwrap_err();
        assert_eq!(err.code, ErrorCodeV1::InvalidBaseRadius);
        assert_eq!(err.field, FamilyFieldV1::BaseRadius);
    }

    for bad in [0.0, -0.5] {
        let mut bad_end = plan.clone();
        let FamilyPlanV1::TruncatedCone {
            ref mut end_radius, ..
        } = bad_end.family;
        *end_radius = bad;
        let err = bad_end.validate().unwrap_err();
        assert_eq!(err.code, ErrorCodeV1::InvalidEndRadius);
        assert_eq!(err.field, FamilyFieldV1::EndRadius);
    }
}
