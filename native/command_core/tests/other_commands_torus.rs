//! Integration tests for the offline Torus V1 session (#708).
//!
//! Expected values are derived literals: the prompt flow (`Center of torus:`,
//! `Radius:`, `Second radius:`) and declared options are MEASURED from
//! `narwhal3d/solid_commands.py` (`TorusCmd` / `_PrimitiveCmd`), and the exact
//! torus bounds (`0 < minor < major`, volume `2 * pi^2 * R * r^2`) are from
//! `narwhal3d/bridge.py` (`make_torus`) and `native/geometry_core/src/recipe.rs`.
//! The service helper below is a deterministic test fixture for
//! `ResolveTorusRadii` (including second-circle pick projection on the frozen
//! CPlane), not a second production geometry kernel.

use narwhal_command_core::other_commands::torus::v1::*;
use narwhal_pure_core::detmath::DetMath;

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
        family: FamilyInputV1 {
            operation: TorusOperationV1::Torus,
            cplane,
            options: TorusOptionsV1::default(),
        },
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
        let (session, step) = Session::begin(input_with(session_id, 1, revision, cplane))
            .expect("a valid initial snapshot");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        assert_eq!(step.correlation.request_id, 1);
        assert_eq!(prompt(&step), FamilyPromptV1::Center);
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

    fn reach_service(&mut self, center: Point3, major: f64, minor: f64) -> ServiceRequestV1 {
        self.feed(ParsedInputV1::Center(center));
        self.feed(ParsedInputV1::MajorRadius(major));
        match self.feed(ParsedInputV1::MinorRadius(minor)).outcome {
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

fn dot(a: Point3, b: Point3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: Point3, b: Point3) -> Point3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn resolve_measurement(
    center: Point3,
    cplane: CPlaneFrameV1,
    intent: RadiusIntentV1,
    major_for_minor: Option<f64>,
) -> f64 {
    match intent.measurement {
        RadiusMeasurementV1::Scalar(value) => value,
        RadiusMeasurementV1::PickedPoint(point) => {
            let v = sub(point, center);
            match major_for_minor {
                None => (dot(v, v)).sqrt(),
                Some(major) => {
                    // Measured from TorusCmd._parse_distance: distance from the
                    // base circle of radius `major` in `cplane`.
                    let h = dot(v, cplane.z_axis);
                    let rho = (dot(v, v) - h * h).max(0.0).sqrt();
                    (rho - major).dhypot(h)
                }
            }
        }
    }
}

/// Deterministic fixture modeling the existing radius-resolution and exact
/// torus service (`TorusCmd._parse_distance` + `recipe.rs` torus bounds).
fn resolve(request: &ServiceRequestV1) -> ServiceReplyV1 {
    let FamilyServiceRequestV1::ResolveTorusRadii {
        center,
        major_intent,
        minor_intent,
        cplane,
    } = &request.request;
    assert_eq!(major_intent.role, RadiusRoleV1::Major);
    assert_eq!(minor_intent.role, RadiusRoleV1::Minor);

    let major = resolve_measurement(*center, *cplane, *major_intent, None);
    let minor = resolve_measurement(*center, *cplane, *minor_intent, Some(major));

    let result = if !major.is_finite() || major <= 0.0 {
        FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::InvalidMajorRadius,
                correlation: None,
                field: FamilyFieldV1::MajorRadius,
                diagnostic: "Torus: major radius must be positive".to_owned(),
                retryable: true,
            },
        })
    } else if !minor.is_finite() || minor <= 0.0 || minor >= major {
        FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::InvalidMinorRadius,
                correlation: None,
                field: FamilyFieldV1::MinorRadius,
                diagnostic: "Torus: minor radius must satisfy 0 < minor < major".to_owned(),
                retryable: true,
            },
        })
    } else {
        FamilyServiceResultV1::TorusResolved {
            center: *center,
            major,
            minor,
            frame: *cplane,
        }
    };
    ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result,
    }
}

fn plan_for(center: Point3, major: f64, minor: f64) -> PlanV1 {
    let mut driver = Driver::new();
    let request = driver.reach_service(center, major, minor);
    ready(&driver.reply(resolve(&request)))
}

#[test]
fn literal_witness_center_zero_major_three_minor_one() {
    // Independent literal acceptance witness:
    // Center [0,0,0], major 3, minor 1 yields {major: 3, minor: 1};
    // completion only after minor input.
    let mut driver = Driver::new();
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::Center));
    assert_eq!(driver.session.active_radius_role(), None);

    let step = driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::MajorRadius);
    assert_eq!(prompt(&step).text(), "Radius:");
    assert_eq!(
        driver.session.active_radius_role(),
        Some(RadiusRoleV1::Major)
    );
    assert!(!matches!(step.outcome, StepOutcomeV1::Ready { .. }));
    assert!(driver.session.pending_service().is_none());

    let step = driver.feed(ParsedInputV1::MajorRadius(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::MinorRadius);
    assert_eq!(prompt(&step).text(), "Second radius:");
    assert_eq!(
        driver.session.active_radius_role(),
        Some(RadiusRoleV1::Minor)
    );
    assert!(!matches!(step.outcome, StepOutcomeV1::Ready { .. }));
    assert!(driver.session.pending_service().is_none());

    let request = match driver.feed(ParsedInputV1::MinorRadius(1.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(request.schema_version, SCHEMA_VERSION);
    assert_eq!(request.correlation.session_id, SESSION);
    assert_eq!(request.correlation.service_request_id, 1);
    assert_eq!(request.correlation.base_revision, REVISION);
    assert_eq!(
        request.correlation.kind,
        FamilyServiceKindV1::ResolveTorusRadii
    );
    match request.request {
        FamilyServiceRequestV1::ResolveTorusRadii {
            center,
            major_intent,
            minor_intent,
            cplane,
        } => {
            assert_eq!(center, [0.0, 0.0, 0.0]);
            assert_eq!(
                major_intent,
                RadiusIntentV1 {
                    role: RadiusRoleV1::Major,
                    measurement: RadiusMeasurementV1::Scalar(3.0),
                }
            );
            assert_eq!(
                minor_intent,
                RadiusIntentV1 {
                    role: RadiusRoleV1::Minor,
                    measurement: RadiusMeasurementV1::Scalar(1.0),
                }
            );
            assert_eq!(cplane, CPlaneFrameV1::WORLD_TOP);
        }
    }

    let reply = resolve(&request);
    let plan = ready(&driver.reply(reply.clone()));
    plan.validate().expect("a valid torus plan");
    assert_eq!(plan.schema_version, SCHEMA_VERSION);
    assert_eq!(plan.expected_operands, Vec::<OperandRefV1>::new());
    assert_eq!(plan.consume_ids, Vec::<ObjectIdV1>::new());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    match plan.family {
        FamilyPlanV1::Torus {
            center,
            major,
            minor,
            frame,
            producer,
        } => {
            assert_eq!(center, [0.0, 0.0, 0.0]);
            assert_eq!([major, minor], [3.0, 1.0]);
            assert_eq!(frame, CPlaneFrameV1::WORLD_TOP);
            assert_eq!(producer, TorusProducerV1::ExactTorus);
        }
    }
    assert!(driver.session.is_closed());
    let after_close = driver
        .try_reply(reply)
        .expect_err("closed session rejects duplicate reply");
    assert_eq!(after_close.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn session_reset_has_no_previous_minor_answer() {
    let completed = plan_for([0.0, 0.0, 0.0], 3.0, 1.0);
    completed.validate().expect("first session completes");

    // A fresh session starts at Center with no previous minor answer, and Enter
    // at MinorRadius cancels instead of reusing 1.0 from the previous session.
    let mut fresh = Driver::with_identity(SESSION + 1, REVISION, CPlaneFrameV1::WORLD_TOP);
    fresh.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    let step = fresh.feed(ParsedInputV1::MajorRadius(3.0));
    assert_eq!(prompt(&step), FamilyPromptV1::MinorRadius);
    let cancelled = fresh.feed(ParsedInputV1::Enter);
    assert!(matches!(cancelled.outcome, StepOutcomeV1::Cancelled));
    assert!(fresh.session.is_closed());
    assert!(fresh.session.pending_service().is_none());
}

#[test]
fn fix_inner_dimension_and_declared_options_refuse_by_name_with_no_request() {
    let mut driver = Driver::new();
    let step = driver.feed(ParsedInputV1::UnsupportedMode(
        TorusOptionV1::FixInnerDimension,
    ));
    let (error, terminal) = refusal(&step);
    assert!(!terminal);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(
        error.diagnostic,
        "Torus: the FixInnerDimension option is not implemented yet"
    );
    assert!(driver.session.pending_service().is_none());
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::Center));

    // Also via text command and at later prompts (including MinorRadius).
    driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::MajorRadius(3.0));
    for opt in TorusOptionV1::ALL {
        let step = driver.feed(ParsedInputV1::UnsupportedMode(opt));
        let (error, terminal) = refusal(&step);
        assert!(!terminal);
        assert_eq!(
            error.diagnostic,
            format!("Torus: the {} option is not implemented yet", opt.name())
        );
        if opt.is_construction() {
            assert_eq!(error.code, ErrorCodeV1::UnsupportedConstruction);
        } else {
            assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
        }
        assert!(driver.session.pending_service().is_none());
        assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::MinorRadius));
    }

    let text_fix = driver.feed(ParsedInputV1::Text("fixinnerdimension".to_owned()));
    let (error, terminal) = refusal(&text_fix);
    assert!(!terminal);
    assert_eq!(
        error.diagnostic,
        "Torus: the FixInnerDimension option is not implemented yet"
    );
    assert!(driver.session.pending_service().is_none());
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::MinorRadius));

    // Numeric text at a radius prompt is not hijacked by "2Point".
    let numeric_text = driver.feed(ParsedInputV1::Text("2".to_owned()));
    let (at_prompt, error) = diagnostic(&numeric_text);
    assert_eq!(at_prompt, FamilyPromptV1::MinorRadius);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
    assert!(error.retryable);
    assert!(driver.session.pending_service().is_none());

    // Prefix "2P" still resolves to the declared "2Point" refusal via Protocol.
    let two_point = driver.feed(ParsedInputV1::Text("2P".to_owned()));
    let (error, terminal) = refusal(&two_point);
    assert!(!terminal);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedConstruction);
    assert_eq!(
        error.diagnostic,
        "Torus: the 2Point option is not implemented yet"
    );
}

#[test]
fn failed_radius_resolution_leaves_minor_prompt_active_without_consuming_value() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::MajorRadius(3.0));

    // Direct non-positive minor radius fails at MinorRadius and stays active.
    for bad in [0.0, -1.0] {
        let step = driver.feed(ParsedInputV1::MinorRadius(bad));
        let (active_prompt, error) = diagnostic(&step);
        assert_eq!(active_prompt, FamilyPromptV1::MinorRadius);
        assert_eq!(error.code, ErrorCodeV1::InvalidMinorRadius);
        assert!(error.retryable);
        assert!(driver.session.pending_service().is_none());
        assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::MinorRadius));
    }

    // Service-level failure (e.g. horn torus minor == major, or picked point
    // on base circle giving minor == 0) returns NamedRefusal and leaves the
    // minor prompt active rather than consuming a value.
    let req1 = match driver.feed(ParsedInputV1::MinorRadius(3.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let refusal_reply = resolve(&req1);
    assert!(matches!(
        refusal_reply.result,
        FamilyServiceResultV1::NamedRefusal(_)
    ));
    let step = driver.reply(refusal_reply);
    let (error, terminal) = refusal(&step);
    assert!(!terminal);
    assert_eq!(error.code, ErrorCodeV1::InvalidMinorRadius);
    assert!(driver.session.pending_service().is_none());
    assert!(!driver.session.is_closed());
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::MinorRadius));
    assert_eq!(
        driver.session.active_radius_role(),
        Some(RadiusRoleV1::Minor)
    );

    // Next valid minor input succeeds with a fresh service_request_id = 2.
    let req2 = match driver.feed(ParsedInputV1::MinorRadius(1.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(req2.correlation.service_request_id, 2);
    let plan = ready(&driver.reply(resolve(&req2)));
    match plan.family {
        FamilyPlanV1::Torus { major, minor, .. } => assert_eq!([major, minor], [3.0, 1.0]),
    }
}

#[test]
fn picked_points_and_frozen_tilted_cplane_flow_through_service() {
    let tilted = CPlaneFrameV1 {
        origin: [10.0, 20.0, 30.0],
        x_axis: [0.0, 1.0, 0.0],
        y_axis: [0.0, 0.0, 1.0],
        z_axis: [1.0, 0.0, 0.0],
    };
    let mut driver = Driver::with_identity(SESSION, REVISION, tilted);
    assert_eq!(driver.session.frame(), tilted);

    driver.feed(ParsedInputV1::Point([1.0, 2.0, 3.0]));
    // Pick point 3 units away in CPlane Y -> major = 3.0.
    let step = driver.feed(ParsedInputV1::Point([1.0, 5.0, 3.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::MinorRadius);
    // Pick point 1 unit above base circle along CPlane Z (x_world + 1, rho = 3): minor = 1.0.
    let req = match driver.feed(ParsedInputV1::Point([2.0, 5.0, 3.0])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan = ready(&driver.reply(resolve(&req)));
    match plan.family {
        FamilyPlanV1::Torus {
            center,
            major,
            minor,
            frame,
            producer,
        } => {
            assert_eq!(center, [1.0, 2.0, 3.0]);
            assert!((major - 3.0).abs() < 1e-12);
            assert!((minor - 1.0).abs() < 1e-12);
            assert_eq!(frame, tilted);
            assert_eq!(producer, TorusProducerV1::ExactTorus);
        }
    }
}

#[test]
fn two_independent_sessions_do_not_share_state() {
    let mut a = Driver::with_identity(41, REVISION, CPlaneFrameV1::WORLD_TOP);
    let mut b = Driver::with_identity(42, REVISION, CPlaneFrameV1::WORLD_TOP);

    a.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    b.feed(ParsedInputV1::Center([5.0, 6.0, 7.0]));
    a.feed(ParsedInputV1::MajorRadius(3.0));
    let step_b = b.feed(ParsedInputV1::MajorRadius(8.0));
    assert_eq!(prompt(&step_b), FamilyPromptV1::MinorRadius);

    let req_a = match a.feed(ParsedInputV1::MinorRadius(1.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let req_b = match b.feed(ParsedInputV1::MinorRadius(2.0)).outcome {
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
            FamilyPlanV1::Torus {
                center: ca,
                major: ma,
                minor: na,
                ..
            },
            FamilyPlanV1::Torus {
                center: cb,
                major: mb,
                minor: nb,
                ..
            },
        ) => {
            assert_eq!(ca, [0.0, 0.0, 0.0]);
            assert_eq!((ma, na), (3.0, 1.0));
            assert_eq!(cb, [5.0, 6.0, 7.0]);
            assert_eq!((mb, nb), (8.0, 2.0));
        }
    }
}

#[test]
fn cancel_and_enter_close_session_at_every_live_stage() {
    for stage in 0..3 {
        let mut driver = Driver::new();
        if stage >= 1 {
            driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
        }
        if stage >= 2 {
            driver.feed(ParsedInputV1::MajorRadius(3.0));
        }
        let step = driver.feed(ParsedInputV1::Cancel);
        assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
        assert!(driver.session.is_closed());
        let err = driver
            .try_feed(ParsedInputV1::Cancel)
            .expect_err("closed session returns AlreadyComplete");
        assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
    }

    let mut enter_driver = Driver::new();
    let step = enter_driver.feed(ParsedInputV1::Enter);
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert!(enter_driver.session.is_closed());

    let mut service_driver = Driver::new();
    service_driver.reach_service([0.0, 0.0, 0.0], 3.0, 1.0);
    let step = service_driver.feed(ParsedInputV1::Cancel);
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert!(service_driver.session.is_closed());
    assert!(service_driver.session.pending_service().is_none());
}

#[test]
fn invalid_input_retries_and_wrong_prompt_role_leave_prompt_active() {
    let mut driver = Driver::new();
    let step = driver.feed(ParsedInputV1::Scalar(3.0));
    let (p, err) = diagnostic(&step);
    assert_eq!(p, FamilyPromptV1::Center);
    assert!(err.retryable);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);

    let step = driver.feed(ParsedInputV1::MajorRadius(3.0));
    let (p, err) = diagnostic(&step);
    assert_eq!(p, FamilyPromptV1::Center);
    assert!(err.retryable);

    driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    for bad in [0.0, -2.5] {
        let step = driver.feed(ParsedInputV1::MajorRadius(bad));
        let (p, err) = diagnostic(&step);
        assert_eq!(p, FamilyPromptV1::MajorRadius);
        assert_eq!(err.code, ErrorCodeV1::InvalidMajorRadius);
        assert!(err.retryable);
    }

    let step = driver.feed(ParsedInputV1::MinorRadius(1.0));
    let (p, err) = diagnostic(&step);
    assert_eq!(p, FamilyPromptV1::MajorRadius);
    assert!(err.retryable);

    driver.feed(ParsedInputV1::MajorRadius(3.0));
    let step = driver.feed(ParsedInputV1::Center([1.0, 1.0, 1.0]));
    let (p, err) = diagnostic(&step);
    assert_eq!(p, FamilyPromptV1::MinorRadius);
    assert!(err.retryable);

    let req = match driver.feed(ParsedInputV1::MinorRadius(1.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan = ready(&driver.reply(resolve(&req)));
    plan.validate().unwrap();
}

#[test]
fn v1_version_correlation_and_watermark_controls() {
    // begin with schema_version = 2 returns UnsupportedVersion and no Session.
    let mut bad_begin = input(1, REVISION);
    bad_begin.schema_version = 2;
    assert_eq!(
        Session::begin(bad_begin).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Changing a cloned plan's schema_version to 2 fails PlanV1::validate.
    let mut future_plan = plan_for([0.0, 0.0, 0.0], 3.0, 1.0);
    future_plan.schema_version = 2;
    assert_eq!(
        future_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Session S=41, D=[17;16], revision=7, begin request=1.
    let mut driver = Driver::new();
    let watermark = driver.session.correlation().request_id;
    assert_eq!(watermark, 1);

    // Version 2 event leaves exact prior state & watermark unchanged.
    let mut v2 = event(driver.correlation(), ParsedInputV1::Center([0.0; 3]));
    v2.schema_version = 2;
    assert_eq!(
        driver.session.feed(v2).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(driver.session.correlation().request_id, watermark);

    // Wrong document, wrong session, stale revision, oversized field leave watermark unchanged.
    let mut wrong_doc = driver.correlation();
    wrong_doc.document_id = [99; 16];
    assert_eq!(
        driver
            .session
            .feed(event(wrong_doc, ParsedInputV1::Center([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(driver.session.correlation().request_id, watermark);

    let mut wrong_sess = driver.correlation();
    wrong_sess.session_id = SESSION + 1;
    assert_eq!(
        driver
            .session
            .feed(event(wrong_sess, ParsedInputV1::Center([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(driver.session.correlation().request_id, watermark);

    let mut stale_rev = driver.correlation();
    stale_rev.document_revision = REVISION - 1;
    assert_eq!(
        driver
            .session
            .feed(event(stale_rev, ParsedInputV1::Center([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(driver.session.correlation().request_id, watermark);

    let oversized = "x".repeat(MAX_TEXT_BYTES + 1);
    assert_eq!(
        driver
            .try_feed(ParsedInputV1::Text(oversized))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(driver.session.correlation().request_id, watermark);
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::Center));

    // Corrected version-1 event at the same next request ID (2) still works.
    let step = driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    assert_eq!(step.schema_version, SCHEMA_VERSION);
    assert_eq!(step.correlation.request_id, 2);
    assert_eq!(prompt(&step), FamilyPromptV1::MajorRadius);

    // Duplicate and out-of-order request IDs are refused without advancing.
    assert_eq!(
        driver
            .session
            .feed(event(
                correlation_for(SESSION, 2, REVISION),
                ParsedInputV1::MajorRadius(3.0),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        driver
            .session
            .feed(event(
                correlation_for(SESSION, 4, REVISION),
                ParsedInputV1::MajorRadius(3.0),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(driver.session.correlation().request_id, 2);
}

#[test]
fn service_reply_correlation_and_unsolicited_controls() {
    // Live no-service phase: unsolicited constructible refusal-control reply
    // returns UnexpectedService without advancement.
    let mut no_service = Driver::new();
    let unsolicited = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: ServiceCorrelationV1 {
            session_id: SESSION,
            service_request_id: 1,
            document_id: DOCUMENT,
            base_revision: REVISION,
            kind: FamilyServiceKindV1::ResolveTorusRadii,
        },
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::InvalidMinorRadius,
                correlation: None,
                field: FamilyFieldV1::MinorRadius,
                diagnostic: "Torus: unsolicited".to_owned(),
                retryable: true,
            },
        }),
    };
    assert_eq!(
        no_service.try_reply(unsolicited).unwrap_err().code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(no_service.session.correlation().request_id, 1);
    assert_eq!(no_service.session.prompt(), Some(FamilyPromptV1::Center));

    // Pending service request Q: wrong version, Q, session, doc, revision are
    // refused before use without advancing; corrected reply succeeds once, and
    // duplicate cannot emit a second plan.
    let mut driver = Driver::new();
    let request = driver.reach_service([0.0, 0.0, 0.0], 3.0, 1.0);
    let watermark = driver.session.correlation().request_id;

    let mut wrong_ver = resolve(&request);
    wrong_ver.schema_version = 2;
    assert_eq!(
        driver.try_reply(wrong_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut wrong_q = resolve(&request);
    wrong_q.correlation.service_request_id += 1;
    assert_eq!(
        driver.try_reply(wrong_q).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut wrong_sess = resolve(&request);
    wrong_sess.correlation.session_id += 1;
    assert_eq!(
        driver.try_reply(wrong_sess).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_doc = resolve(&request);
    wrong_doc.correlation.document_id = [88; 16];
    assert_eq!(
        driver.try_reply(wrong_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_rev = resolve(&request);
    wrong_rev.correlation.base_revision = REVISION + 1;
    assert_eq!(
        driver.try_reply(wrong_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    let mut changed_major = resolve(&request);
    if let FamilyServiceResultV1::TorusResolved { major, .. } = &mut changed_major.result {
        *major = 4.0;
    }
    assert_eq!(
        driver.try_reply(changed_major).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    assert_eq!(driver.session.correlation().request_id, watermark);
    assert!(driver.session.pending_service().is_some());

    let reply = resolve(&request);
    let plan = ready(&driver.reply(reply.clone()));
    plan.validate().unwrap();
    assert!(driver.session.is_closed());
    assert_eq!(
        driver.try_reply(reply).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn bounds_nonfinite_and_plan_validation_controls() {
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
    Session::begin(at_limit).expect("exact record limit is admitted");

    let over_limit = InputV1 {
        operands: vec![operand.clone(); half + 1],
        ..input(1, REVISION)
    };
    assert_eq!(
        Session::begin(over_limit).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Non-finite scalars, points, and frames are rejected without advancing.
    let mut bad_frame = input(1, REVISION);
    bad_frame.family.cplane.origin[0] = f64::NAN;
    assert_eq!(
        Session::begin(bad_frame).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut driver = Driver::new();
    let watermark = driver.session.correlation().request_id;
    for bad in [
        ParsedInputV1::Point([f64::NAN, 0.0, 0.0]),
        ParsedInputV1::Center([f64::INFINITY, 0.0, 0.0]),
        ParsedInputV1::Scalar(f64::NAN),
        ParsedInputV1::MajorRadius(f64::INFINITY),
        ParsedInputV1::MinorRadius(f64::NEG_INFINITY),
    ] {
        let err = driver.try_feed(bad).unwrap_err();
        assert_eq!(err.code, ErrorCodeV1::NonFinite);
        assert!(!err.retryable);
        assert_eq!(driver.session.correlation().request_id, watermark);
    }

    // Text exact bound vs bound + 1.
    let at_text = "t".repeat(MAX_TEXT_BYTES);
    let step = driver.feed(ParsedInputV1::Text(at_text));
    assert_eq!(diagnostic(&step).0, FamilyPromptV1::Center);
    let over_text = "t".repeat(MAX_TEXT_BYTES + 1);
    assert_eq!(
        driver
            .try_feed(ParsedInputV1::Text(over_text))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // Selection exact bound vs bound + 1.
    let step = driver.feed(ParsedInputV1::Select(vec![operand.clone(); half]));
    assert_eq!(diagnostic(&step).0, FamilyPromptV1::Center);
    assert_eq!(
        driver
            .try_feed(ParsedInputV1::Select(vec![operand.clone(); half + 1]))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // PlanV1::validate rejects nil IDs, record overflow, non-finite, minor >= major, <= 0.
    let base_plan = plan_for([0.0, 0.0, 0.0], 3.0, 1.0);

    let mut over_plan = base_plan.clone();
    over_plan.expected_operands = vec![operand; half + 1];
    assert_eq!(
        over_plan.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    let mut horn_torus = base_plan.clone();
    let FamilyPlanV1::Torus { minor, .. } = &mut horn_torus.family;
    *minor = 3.0;
    assert_eq!(
        horn_torus.validate().unwrap_err().code,
        ErrorCodeV1::InvalidMinorRadius
    );

    let mut nonfinite_plan = base_plan.clone();
    let FamilyPlanV1::Torus { major, .. } = &mut nonfinite_plan.family;
    *major = f64::NAN;
    assert_eq!(
        nonfinite_plan.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut nil_consume = base_plan.clone();
    nil_consume.consume_ids = vec![[0; 16]];
    assert_eq!(
        nil_consume.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut zero_major = base_plan.clone();
    let FamilyPlanV1::Torus { major, .. } = &mut zero_major.family;
    *major = 0.0;
    assert_eq!(
        zero_major.validate().unwrap_err().code,
        ErrorCodeV1::InvalidMajorRadius
    );

    let mut zero_minor = base_plan;
    let FamilyPlanV1::Torus { minor, .. } = &mut zero_minor.family;
    *minor = 0.0;
    assert_eq!(
        zero_minor.validate().unwrap_err().code,
        ErrorCodeV1::InvalidMinorRadius
    );
}

#[test]
fn begin_validation_descriptor_and_terminal_refusal_controls() {
    let desc = TorusOperationV1::Torus.descriptor();
    desc.validate().expect("descriptor validates");
    assert_eq!(desc.name, "Torus");
    assert_eq!(desc.steps.len(), 3);
    assert_eq!(desc.options.len(), 9);

    let mut req2 = input(2, REVISION);
    assert_eq!(
        Session::begin(req2.clone()).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );
    req2.correlation.request_id = 1;
    req2.correlation.session_id = 0;
    let nil_err = Session::begin(req2).unwrap_err();
    assert_eq!(nil_err.code, ErrorCodeV1::InvalidIdentity);
    nil_err
        .validate()
        .expect("emitted error record must not carry a nil correlation");

    let mut mismatch_frame = input(1, REVISION);
    mismatch_frame.frame = Some(CPlaneFrameV1 {
        origin: [1.0, 0.0, 0.0],
        ..CPlaneFrameV1::WORLD_TOP
    });
    assert_eq!(
        Session::begin(mismatch_frame).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut degen_frame = input(1, REVISION);
    degen_frame.family.cplane.z_axis = [0.0, 0.0, 0.0];
    assert_eq!(
        Session::begin(degen_frame).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Non-orthonormal / wrong-normal basis must be refused at begin and PlanV1::validate.
    let mut bad_normal_frame = input(1, REVISION);
    bad_normal_frame.family.cplane.z_axis = [1.0, 0.0, 0.0];
    assert_eq!(
        Session::begin(bad_normal_frame).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut bad_plan_frame = plan_for([0.0, 0.0, 0.0], 3.0, 1.0);
    let FamilyPlanV1::Torus { frame, .. } = &mut bad_plan_frame.family;
    frame.z_axis = [0.0, 0.0, -1.0];
    assert_eq!(
        bad_plan_frame.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Service-level InvalidMajorRadius reopens MajorRadius and clears both radii.
    let mut major_retry = Driver::new();
    major_retry.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    major_retry.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    let bad_major_req = match major_retry.feed(ParsedInputV1::MinorRadius(1.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step = major_retry.reply(resolve(&bad_major_req));
    let (err, terminal) = refusal(&step);
    assert!(!terminal);
    assert_eq!(err.code, ErrorCodeV1::InvalidMajorRadius);
    assert_eq!(
        major_retry.session.prompt(),
        Some(FamilyPromptV1::MajorRadius)
    );
    assert_eq!(
        major_retry.session.active_radius_role(),
        Some(RadiusRoleV1::Major)
    );
    major_retry.feed(ParsedInputV1::MajorRadius(3.0));
    let ok_req = match major_retry.feed(ParsedInputV1::MinorRadius(1.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let recovered = ready(&major_retry.reply(resolve(&ok_req)));
    recovered.validate().unwrap();

    // Document advancing during Service rejects the stale reply and still permits Cancel.
    let mut edited = Driver::new();
    let req_rev7 = edited.reach_service([0.0, 0.0, 0.0], 3.0, 1.0);
    edited.revision = REVISION + 1;
    assert_eq!(
        edited.try_reply(resolve(&req_rev7)).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    let cancelled = edited.feed(ParsedInputV1::Cancel);
    assert!(matches!(cancelled.outcome, StepOutcomeV1::Cancelled));
    assert!(edited.session.is_closed());

    let mut driver = Driver::new();
    let ambig = driver.feed(ParsedInputV1::Text("Fi".to_owned()));
    assert_eq!(diagnostic(&ambig).0, FamilyPromptV1::Center);
    assert!(diagnostic(&ambig).1.retryable);

    let request = driver.reach_service([0.0, 0.0, 0.0], 3.0, 1.0);
    let foreign_refusal = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::InvalidMinorRadius,
                correlation: Some(correlation_for(SESSION + 1, driver.next_request, REVISION)),
                field: FamilyFieldV1::MinorRadius,
                diagnostic: "Torus: foreign refusal".to_owned(),
                retryable: false,
            },
        }),
    };
    assert_eq!(
        driver.try_reply(foreign_refusal).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    assert!(driver.session.pending_service().is_some());

    let terminal_refusal = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::UnsupportedConstruction,
                correlation: None,
                field: FamilyFieldV1::Construction,
                diagnostic: "Torus: terminal refusal".to_owned(),
                retryable: false,
            },
        }),
    };
    let (err, terminal) = refusal(&driver.reply(terminal_refusal));
    assert!(terminal);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedConstruction);
    assert!(driver.session.is_closed());
    assert_eq!(
        driver.try_feed(ParsedInputV1::Cancel).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}
