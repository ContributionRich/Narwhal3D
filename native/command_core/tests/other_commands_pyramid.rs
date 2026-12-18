//! Integration tests for the offline Pyramid V1 session (#712).
//!
//! Expected values are literal: the prompt flow, typed-radius lock, `NumSides`,
//! `Inscribed`/`Circumscribed`, and `Solid` semantics are MEASURED from
//! `PyramidCmd` (`narwhal3d/solid_commands.py`) and `bridge.make_pyramid`
//! (`narwhal3d/bridge.py`). The service fixture below models the existing
//! polygon/frame resolution boundary (`_rotated_frame` + base polygon exact
//! reference) without substituting a second solid kernel.

use narwhal_command_core::other_commands::pyramid::v1::*;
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

fn input(request_id: u64, revision: u64) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, request_id, revision),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: PyramidOperationV1::Pyramid,
            cplane: CPlaneFrameV1::WORLD_TOP,
            defaults: PyramidDefaultsV1::default(),
            options: PyramidOptionsV1::default(),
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

    fn reach_service_with_locked_radius(
        &mut self,
        center: Point3,
        radius: f64,
        corner: Option<Point3>,
        height: f64,
    ) -> ServiceRequestV1 {
        self.feed(ParsedInputV1::Center(center));
        self.feed(ParsedInputV1::RadiusLock(radius));
        self.feed(ParsedInputV1::CornerOrEnter(corner));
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

fn dot(a: Point3, b: Point3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Point3, b: Point3) -> Point3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn rotated_frame(center: Point3, corner: Option<Point3>, cplane: CPlaneFrameV1) -> CPlaneFrameV1 {
    let Some(corner) = corner else {
        return cplane;
    };
    let z = cplane.z_axis;
    let diff = [
        corner[0] - center[0],
        corner[1] - center[1],
        corner[2] - center[2],
    ];
    let along_z = dot(diff, z);
    let planar = [
        diff[0] - along_z * z[0],
        diff[1] - along_z * z[1],
        diff[2] - along_z * z[2],
    ];
    let len = dot(planar, planar).sqrt();
    if len <= 1e-12 {
        return cplane;
    }
    let x = [planar[0] / len, planar[1] / len, planar[2] / len];
    let y = cross(z, x);
    CPlaneFrameV1 {
        origin: cplane.origin,
        x_axis: x,
        y_axis: y,
        z_axis: z,
    }
}

fn valid_base_ref() -> ExactRefV1 {
    ExactRefV1 {
        token: b"pyramid-base-polygon-v1".to_vec(),
        geometry_kind: GeometryKindV1::Curve,
        authority: ExactAuthorityV1::ExactNurbsWithRecipe,
        recipe_valid: true,
    }
}

fn resolve(request: &ServiceRequestV1) -> ServiceReplyV1 {
    let FamilyServiceRequestV1::ResolvePyramidBase {
        center,
        corner,
        cplane,
        ..
    } = &request.request;
    let frame = rotated_frame(*center, *corner, *cplane);
    ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::PyramidBaseResolved {
            frame,
            base_ref: valid_base_ref(),
        },
    }
}

fn pyramid_error(code: ErrorCodeV1, field: FamilyFieldV1, diagnostic: &str) -> ErrorV1 {
    ErrorV1 {
        schema_version: SCHEMA_VERSION,
        code,
        correlation: None,
        field,
        diagnostic: diagnostic.to_owned(),
        retryable: false,
    }
}

#[test]
fn typed_radius_locks_at_corner_then_enter_advances_to_height_and_completes_one_request() {
    let mut driver = Driver::new();
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::Center(BaseModeV1::Inscribed))
    );
    assert_eq!(
        FamilyPromptV1::Center(BaseModeV1::Inscribed).text(),
        "Center of inscribed pyramid:"
    );

    let step = driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::Corner);
    assert_eq!(FamilyPromptV1::Corner.text(), "Corner of pyramid:");

    // Typing radius 2 at Corner MUST remain at Corner and emit no final plan or service request.
    let step = driver.feed(ParsedInputV1::RadiusLock(2.0));
    assert_eq!(prompt(&step), FamilyPromptV1::Corner);
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::Corner));
    assert_eq!(driver.session.locked_radius(), Some(2.0));
    assert!(driver.session.pending_service().is_none());
    assert!(!matches!(step.outcome, StepOutcomeV1::Ready { .. }));

    // Enter accepts the locked radius at default rotation and advances to Height.
    let step = driver.feed(ParsedInputV1::Enter);
    assert_eq!(prompt(&step), FamilyPromptV1::Height);
    assert_eq!(FamilyPromptV1::Height.text(), "End of pyramid:");
    assert_eq!(driver.session.radius(), Some(2.0));
    assert_eq!(driver.session.corner(), None);

    // Height 3 emits exactly one service request, then one Ready plan.
    let request = match driver.feed(ParsedInputV1::Height(3.0)).outcome {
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
        FamilyServiceKindV1::ResolvePyramidBase
    );
    assert_eq!(
        request.request,
        FamilyServiceRequestV1::ResolvePyramidBase {
            center: [0.0, 0.0, 0.0],
            corner: None,
            locked_radius: 2.0,
            num_sides: 5,
            base_mode: BaseModeV1::Inscribed,
            cplane: CPlaneFrameV1::WORLD_TOP,
        }
    );

    let reply = resolve(&request);
    let step = driver.reply(reply.clone());
    assert_eq!(step.schema_version, SCHEMA_VERSION);
    let plan = ready(&step);
    plan.validate().expect("valid plan");
    assert_eq!(plan.schema_version, SCHEMA_VERSION);
    assert_eq!(plan.expected_operands, Vec::<OperandRefV1>::new());
    assert_eq!(plan.consume_ids, Vec::<ObjectIdV1>::new());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        plan.family,
        FamilyPlanV1::Pyramid {
            center: [0.0, 0.0, 0.0],
            frame: CPlaneFrameV1::WORLD_TOP,
            base_ref: valid_base_ref(),
            radius: 2.0,
            num_sides: 5,
            base_mode: BaseModeV1::Inscribed,
            height: 3.0,
            solid: true,
            producer: PyramidProducerV1::ExactPyramid,
        }
    );
    assert!(driver.session.is_closed());
    let duplicate = driver
        .try_reply(reply)
        .expect_err("closed session cannot emit a second plan");
    assert_eq!(duplicate.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn locked_radius_preserves_radius_when_later_corner_pick_sets_rotation() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    // Lock radius 2, then re-lock to 2 via Scalar, then pick (0, 5, 0) for rotation only.
    let step = driver.feed(ParsedInputV1::Scalar(4.0));
    assert_eq!(prompt(&step), FamilyPromptV1::Corner);
    assert_eq!(driver.session.locked_radius(), Some(4.0));
    let step = driver.feed(ParsedInputV1::RadiusLock(2.0));
    assert_eq!(prompt(&step), FamilyPromptV1::Corner);
    assert_eq!(driver.session.locked_radius(), Some(2.0));

    let step = driver.feed(ParsedInputV1::Point([0.0, 5.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::Height);
    assert_eq!(driver.session.radius(), Some(2.0));
    assert_eq!(driver.session.corner(), Some([0.0, 5.0, 0.0]));

    let request = match driver.feed(ParsedInputV1::Height(3.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    match &request.request {
        FamilyServiceRequestV1::ResolvePyramidBase {
            corner,
            locked_radius,
            ..
        } => {
            assert_eq!(*corner, Some([0.0, 5.0, 0.0]));
            assert_eq!(*locked_radius, 2.0);
        }
    }
    let plan = ready(&driver.reply(resolve(&request)));
    match plan.family {
        FamilyPlanV1::Pyramid {
            frame,
            radius,
            height,
            ..
        } => {
            assert_eq!(frame.x_axis, [0.0, 1.0, 0.0]);
            assert_eq!(frame.y_axis, [-1.0, 0.0, 0.0]);
            assert_eq!(frame.z_axis, [0.0, 0.0, 1.0]);
            assert_eq!(radius, 2.0);
            assert_eq!(height, 3.0);
        }
    }
}

#[test]
fn num_sides_four_inscribed_vs_circumscribed_invalid_restores_default_five_and_solid_no_reaches_plan(
) {
    assert_ne!(BaseModeV1::Inscribed, BaseModeV1::Circumscribed);

    let mut driver = Driver::new();
    let step = driver.feed(ParsedInputV1::NumSides(4.0));
    assert_eq!(prompt(&step), FamilyPromptV1::Center(BaseModeV1::Inscribed));
    assert_eq!(driver.session.num_sides(), 4);

    // 2.5 sides refuses retryably and restores the declared default count 5.
    let step = driver.feed(ParsedInputV1::NumSides(2.5));
    let (seen_prompt, err) = diagnostic(&step);
    assert_eq!(seen_prompt, FamilyPromptV1::Center(BaseModeV1::Inscribed));
    assert_eq!(err.code, ErrorCodeV1::InvalidNumSides);
    assert!(err.retryable);
    assert_eq!(
        err.diagnostic,
        "Pyramid: NumSides must be a whole number >= 3"
    );
    assert_eq!(driver.session.num_sides(), 5);

    // Also verify 2.0 and 0.0 refuse and keep default 5; then set NumSides=4 again.
    for bad_sides in [2.0, 0.0, -3.0] {
        driver.feed(ParsedInputV1::NumSides(4.0));
        assert_eq!(driver.session.num_sides(), 4);
        let step = driver.feed(ParsedInputV1::NumSides(bad_sides));
        let (_, err) = diagnostic(&step);
        assert_eq!(err.code, ErrorCodeV1::InvalidNumSides);
        assert_eq!(driver.session.num_sides(), 5);
    }

    driver.feed(ParsedInputV1::NumSides(4.0));
    let step = driver.feed(ParsedInputV1::BaseMode(BaseModeV1::Circumscribed));
    assert_eq!(
        prompt(&step),
        FamilyPromptV1::Center(BaseModeV1::Circumscribed)
    );
    assert_eq!(prompt(&step).text(), "Center of circumscribed pyramid:");
    let step = driver.feed(ParsedInputV1::Solid(false));
    assert_eq!(
        prompt(&step),
        FamilyPromptV1::Center(BaseModeV1::Circumscribed)
    );

    driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::CornerOrEnter(Some([0.0, 2.0, 0.0])));
    let request = match driver.feed(ParsedInputV1::Height(3.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    match &request.request {
        FamilyServiceRequestV1::ResolvePyramidBase {
            num_sides,
            base_mode,
            locked_radius,
            ..
        } => {
            assert_eq!(*num_sides, 4);
            assert_eq!(*base_mode, BaseModeV1::Circumscribed);
            assert_eq!(*locked_radius, 2.0);
        }
    }

    let plan = ready(&driver.reply(resolve(&request)));
    plan.validate().expect("valid open circumscribed plan");
    match plan.family {
        FamilyPlanV1::Pyramid {
            num_sides,
            base_mode,
            solid,
            radius,
            height,
            producer,
            ..
        } => {
            assert_eq!(num_sides, 4);
            assert_eq!(base_mode, BaseModeV1::Circumscribed);
            assert!(!solid);
            assert_eq!(radius, 2.0);
            assert_eq!(height, 3.0);
            assert_eq!(producer, PyramidProducerV1::ExactPyramid);
        }
    }
}

#[test]
fn closed_form_circumscribed_square_inradius_one_height_three_and_open_solid_no_plan() {
    // Closed-form witness from Issue #712:
    // Circumscribed square (NumSides=4, Circumscribed) with inradius r = 1, height h = 3:
    // side length = 2*r = 2 => base area A = 4 => volume V = A * h / 3 = 4.
    // With Solid=No, the planned pyramid requests an open output (4 side faces, no base face).
    for (solid, expected_faces) in [(true, 5u32), (false, 4u32)] {
        let mut driver = Driver::new();
        driver.feed(ParsedInputV1::BaseMode(BaseModeV1::Circumscribed));
        driver.feed(ParsedInputV1::NumSides(4.0));
        driver.feed(ParsedInputV1::Solid(solid));
        let request = driver.reach_service_with_locked_radius([0.0, 0.0, 0.0], 1.0, None, 3.0);
        let plan = ready(&driver.reply(resolve(&request)));
        plan.validate().unwrap();
        match plan.family {
            FamilyPlanV1::Pyramid {
                radius,
                num_sides,
                base_mode,
                height,
                solid: plan_solid,
                ..
            } => {
                assert_eq!(num_sides, 4);
                assert_eq!(base_mode, BaseModeV1::Circumscribed);
                assert_eq!(radius, 1.0);
                assert_eq!(height, 3.0);
                assert_eq!(plan_solid, solid);
                // Independent closed-form derivation on the planned parameters:
                let side = 2.0 * radius * (std::f64::consts::PI / f64::from(num_sides)).dtan();
                let base_area = f64::from(num_sides) * 0.5 * radius * side;
                let volume = base_area * height / 3.0;
                assert!((base_area - 4.0).abs() < 1e-12);
                assert!((volume - 4.0).abs() < 1e-12);
                let planned_face_count = if plan_solid { num_sides + 1 } else { num_sides };
                assert_eq!(planned_face_count, expected_faces);
            }
        }
    }
}

#[test]
fn unsupported_options_refuse_by_name_non_terminally_and_keep_prompt() {
    let mut driver = Driver::new();
    for (opt, name) in [
        (
            UnsupportedOptionV1::DirectionConstraint,
            "DirectionConstraint",
        ),
        (UnsupportedOptionV1::Vertical, "Vertical"),
        (UnsupportedOptionV1::AroundCurve, "AroundCurve"),
        (UnsupportedOptionV1::Star, "Star"),
    ] {
        let step = driver.feed(ParsedInputV1::UnsupportedOption(opt));
        let (error, terminal) = refusal(&step);
        assert!(!terminal);
        assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
        assert_eq!(
            error.diagnostic,
            format!("Pyramid: the {name} option is not implemented yet")
        );
        assert_eq!(
            driver.session.prompt(),
            Some(FamilyPromptV1::Center(BaseModeV1::Inscribed))
        );
    }

    let step = driver.feed(ParsedInputV1::Text("aroundcurve".into()));
    let (error, terminal) = refusal(&step);
    assert!(!terminal);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(
        error.diagnostic,
        "Pyramid: the AroundCurve option is not implemented yet"
    );

    let step = driver.feed(ParsedInputV1::Text("something else".into()));
    let (seen, error) = diagnostic(&step);
    assert_eq!(seen, FamilyPromptV1::Center(BaseModeV1::Inscribed));
    assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
    assert!(error.retryable);
}

#[test]
fn two_independent_sessions_do_not_share_state() {
    let mut a = Driver::with_identity(41, REVISION);
    let mut b = Driver::with_identity(42, REVISION);

    a.feed(ParsedInputV1::NumSides(6.0));
    a.feed(ParsedInputV1::BaseMode(BaseModeV1::Circumscribed));
    a.feed(ParsedInputV1::Solid(false));

    b.feed(ParsedInputV1::NumSides(4.0));
    b.feed(ParsedInputV1::Solid(true));

    assert_eq!(a.session.num_sides(), 6);
    assert_eq!(b.session.num_sides(), 4);
    assert_eq!(a.session.base_mode(), BaseModeV1::Circumscribed);
    assert_eq!(b.session.base_mode(), BaseModeV1::Inscribed);
    assert!(!a.session.solid());
    assert!(b.session.solid());

    let req_a = a.reach_service_with_locked_radius([1.0, 0.0, 0.0], 2.5, None, 5.0);
    let req_b = b.reach_service_with_locked_radius([9.0, 0.0, 0.0], 1.5, None, -3.0);
    assert_eq!(req_a.correlation.service_request_id, 1);
    assert_eq!(req_b.correlation.service_request_id, 1);
    assert_ne!(req_a.correlation.session_id, req_b.correlation.session_id);

    let plan_a = ready(&a.reply(resolve(&req_a)));
    let plan_b = ready(&b.reply(resolve(&req_b)));
    match (plan_a.family, plan_b.family) {
        (
            FamilyPlanV1::Pyramid {
                center: ca,
                radius: ra,
                num_sides: na,
                base_mode: ma,
                height: ha,
                solid: sa,
                ..
            },
            FamilyPlanV1::Pyramid {
                center: cb,
                radius: rb,
                num_sides: nb,
                base_mode: mb,
                height: hb,
                solid: sb,
                ..
            },
        ) => {
            assert_eq!(ca, [1.0, 0.0, 0.0]);
            assert_eq!(
                (ra, na, ma, ha, sa),
                (2.5, 6, BaseModeV1::Circumscribed, 5.0, false)
            );
            assert_eq!(cb, [9.0, 0.0, 0.0]);
            assert_eq!(
                (rb, nb, mb, hb, sb),
                (1.5, 4, BaseModeV1::Inscribed, -3.0, true)
            );
        }
    }
}

#[test]
fn cancel_closes_at_every_live_stage_and_enter_cancels_unless_radius_locked() {
    for stage in 0..3 {
        let mut driver = Driver::new();
        if stage >= 1 {
            driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
        }
        if stage >= 2 {
            driver.feed(ParsedInputV1::CornerOrEnter(Some([2.0, 0.0, 0.0])));
        }
        let step = driver.feed(ParsedInputV1::Cancel);
        assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
        assert!(driver.session.is_closed());
        let err = driver
            .try_feed(ParsedInputV1::Cancel)
            .expect_err("closed session returns AlreadyComplete");
        assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
    }

    // Cancel while waiting on pending service reply.
    let mut driver = Driver::new();
    driver.reach_service_with_locked_radius([0.0; 3], 2.0, None, 3.0);
    let step = driver.feed(ParsedInputV1::Cancel);
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert!(driver.session.is_closed());

    // Enter without locked radius cancels at Center, unlocked Corner, and Height.
    let mut at_center = Driver::new();
    assert!(matches!(
        at_center.feed(ParsedInputV1::Enter).outcome,
        StepOutcomeV1::Cancelled
    ));

    let mut at_unlocked_corner = Driver::new();
    at_unlocked_corner.feed(ParsedInputV1::Center([0.0; 3]));
    assert!(matches!(
        at_unlocked_corner.feed(ParsedInputV1::Enter).outcome,
        StepOutcomeV1::Cancelled
    ));

    let mut at_height = Driver::new();
    at_height.feed(ParsedInputV1::Center([0.0; 3]));
    at_height.feed(ParsedInputV1::RadiusLock(2.0));
    at_height.feed(ParsedInputV1::Enter);
    assert!(matches!(
        at_height.feed(ParsedInputV1::Enter).outcome,
        StepOutcomeV1::Cancelled
    ));
}

#[test]
fn invalid_answers_reprompt_at_the_same_stage_with_typed_diagnostics() {
    let mut driver = Driver::new();
    // Scalar at Center is retryable.
    let step = driver.feed(ParsedInputV1::Scalar(2.0));
    let (seen, err) = diagnostic(&step);
    assert_eq!(seen, FamilyPromptV1::Center(BaseModeV1::Inscribed));
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert!(err.retryable);

    driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));
    for bad in [
        ParsedInputV1::RadiusLock(0.0),
        ParsedInputV1::RadiusLock(-1.0),
        ParsedInputV1::Scalar(0.0),
        ParsedInputV1::CornerOrEnter(Some([0.0, 0.0, 0.0])),
    ] {
        let step = driver.feed(bad);
        let (seen, err) = diagnostic(&step);
        assert_eq!(seen, FamilyPromptV1::Corner);
        assert_eq!(err.code, ErrorCodeV1::NonPositiveRadius);
        assert!(err.retryable);
        assert_eq!(driver.session.locked_radius(), None);
    }

    driver.feed(ParsedInputV1::RadiusLock(2.0));
    // A subsequent non-positive radius keeps the prior locked_radius = 2.0 intact.
    let step = driver.feed(ParsedInputV1::RadiusLock(-5.0));
    let (seen, err) = diagnostic(&step);
    assert_eq!(seen, FamilyPromptV1::Corner);
    assert_eq!(err.code, ErrorCodeV1::NonPositiveRadius);
    assert_eq!(driver.session.locked_radius(), Some(2.0));

    driver.feed(ParsedInputV1::Enter);
    let step = driver.feed(ParsedInputV1::Height(0.0));
    let (seen, err) = diagnostic(&step);
    assert_eq!(seen, FamilyPromptV1::Height);
    assert_eq!(err.code, ErrorCodeV1::InvalidHeight);
    assert!(err.retryable);

    let step = driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    let (seen, err) = diagnostic(&step);
    assert_eq!(seen, FamilyPromptV1::Height);
    assert_eq!(err.code, ErrorCodeV1::InvalidHeight);
    assert!(err.retryable);

    // Negative finite height is valid and emits ResolvePyramidBase.
    match driver.feed(ParsedInputV1::Height(-3.0)).outcome {
        StepOutcomeV1::AwaitService { .. } => {}
        other => panic!("expected AwaitService, got {other:?}"),
    }
}

#[test]
fn version_and_correlation_controls_leave_state_and_watermark_intact() {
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
    let watermark = driver.session.correlation().request_id;
    assert_eq!(watermark, 1);

    // Version 2 event
    let mut bad_ver = event(driver.correlation(), ParsedInputV1::Center([0.0; 3]));
    bad_ver.schema_version = 2;
    assert_eq!(
        driver.session.feed(bad_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(driver.session.correlation().request_id, watermark);

    // Wrong session_id
    let mut wrong_sess = correlation_for(SESSION + 1, driver.next_request, REVISION);
    assert_eq!(
        driver
            .session
            .feed(event(wrong_sess, ParsedInputV1::Center([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(driver.session.correlation().request_id, watermark);

    // Wrong document_id
    wrong_sess = correlation_for(SESSION, driver.next_request, REVISION);
    wrong_sess.document_id = [99; 16];
    assert_eq!(
        driver
            .session
            .feed(event(wrong_sess, ParsedInputV1::Center([0.0; 3])))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(driver.session.correlation().request_id, watermark);

    // Stale revision
    assert_eq!(
        driver
            .session
            .feed(event(
                correlation_for(SESSION, driver.next_request, REVISION - 1),
                ParsedInputV1::Center([0.0; 3]),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(driver.session.correlation().request_id, watermark);

    // Duplicate & out-of-order requests
    assert_eq!(
        driver
            .session
            .feed(event(
                correlation_for(SESSION, 1, REVISION),
                ParsedInputV1::Center([0.0; 3]),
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
                ParsedInputV1::Center([0.0; 3]),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(driver.session.correlation().request_id, watermark);

    // Corrected version-1 event at same next_request = 2 succeeds!
    let step = driver.feed(ParsedInputV1::Center([0.0; 3]));
    assert_eq!(prompt(&step), FamilyPromptV1::Corner);
    assert_eq!(step.schema_version, SCHEMA_VERSION);

    // Plan version 2 rejected by PlanV1::validate()
    driver.feed(ParsedInputV1::RadiusLock(2.0));
    driver.feed(ParsedInputV1::Enter);
    let request = match driver.feed(ParsedInputV1::Height(3.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan = ready(&driver.reply(resolve(&request)));
    let mut future_plan = plan;
    future_plan.schema_version = 2;
    assert_eq!(
        future_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
}

#[test]
fn pending_service_reply_correlation_and_exact_ref_controls() {
    let mut driver = Driver::new();
    let request = driver.reach_service_with_locked_radius([0.0; 3], 2.0, None, 3.0);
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

    let mut wrong_session = resolve(&request);
    wrong_session.correlation.session_id += 1;
    assert_eq!(
        driver.try_reply(wrong_session).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_doc = resolve(&request);
    wrong_doc.correlation.document_id = [18; 16];
    assert_eq!(
        driver.try_reply(wrong_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_rev = resolve(&request);
    wrong_rev.correlation.base_revision += 1;
    assert_eq!(
        driver.try_reply(wrong_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // Document revision moved while service was pending.
    driver.revision += 1;
    assert_eq!(
        driver.try_reply(resolve(&request)).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    driver.revision = REVISION;

    // Wrong geometry_kind, wrong authority, invalid recipe, empty token, degenerate frame.
    let mut solid_ref = resolve(&request);
    solid_ref.result = FamilyServiceResultV1::PyramidBaseResolved {
        frame: CPlaneFrameV1::WORLD_TOP,
        base_ref: ExactRefV1 {
            geometry_kind: GeometryKindV1::Solid,
            ..valid_base_ref()
        },
    };
    assert_eq!(
        driver.try_reply(solid_ref).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut wrong_authority = resolve(&request);
    wrong_authority.result = FamilyServiceResultV1::PyramidBaseResolved {
        frame: CPlaneFrameV1::WORLD_TOP,
        base_ref: ExactRefV1 {
            authority: ExactAuthorityV1::ExactPlanarWithRecipe,
            geometry_kind: GeometryKindV1::Curve,
            ..valid_base_ref()
        },
    };
    assert_eq!(
        driver.try_reply(wrong_authority).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut invalid_recipe = resolve(&request);
    invalid_recipe.result = FamilyServiceResultV1::PyramidBaseResolved {
        frame: CPlaneFrameV1::WORLD_TOP,
        base_ref: ExactRefV1 {
            recipe_valid: false,
            ..valid_base_ref()
        },
    };
    assert_eq!(
        driver.try_reply(invalid_recipe).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut empty_token = resolve(&request);
    empty_token.result = FamilyServiceResultV1::PyramidBaseResolved {
        frame: CPlaneFrameV1::WORLD_TOP,
        base_ref: ExactRefV1 {
            token: Vec::new(),
            ..valid_base_ref()
        },
    };
    assert_eq!(
        driver.try_reply(empty_token).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    // Every rejected reply left state and watermark intact.
    assert_eq!(driver.session.correlation().request_id, watermark);
    assert!(driver.session.pending_service().is_some());

    // Corrected reply succeeds once; duplicate fails with AlreadyComplete.
    let plan = ready(&driver.reply(resolve(&request)));
    plan.validate().unwrap();
    let dup = driver
        .try_reply(resolve(&request))
        .expect_err("duplicate reply on closed session");
    assert_eq!(dup.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn unsolicited_refusal_control_reply_returns_unexpected_service_without_advancement() {
    let mut driver = Driver::new();
    let watermark = driver.session.correlation().request_id;
    let reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: ServiceCorrelationV1 {
            session_id: SESSION,
            service_request_id: 1,
            document_id: DOCUMENT,
            base_revision: REVISION,
            kind: FamilyServiceKindV1::ResolvePyramidBase,
        },
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: pyramid_error(
                ErrorCodeV1::UnsupportedConstruction,
                FamilyFieldV1::BaseRef,
                "Pyramid: unsolicited refusal control",
            ),
        }),
    };
    let err = driver
        .try_reply(reply)
        .expect_err("no service request is pending");
    assert_eq!(err.code, ErrorCodeV1::UnexpectedService);
    assert_eq!(driver.session.correlation().request_id, watermark);
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::Center(BaseModeV1::Inscribed))
    );
}

#[test]
fn named_service_refusal_is_terminal_and_closes_session() {
    let mut driver = Driver::new();
    let request = driver.reach_service_with_locked_radius([0.0; 3], 2.0, None, 3.0);
    let reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: pyramid_error(
                ErrorCodeV1::UnsupportedConstruction,
                FamilyFieldV1::BaseRef,
                "Pyramid: base service refused construction",
            ),
        }),
    };
    let (error, terminal) = refusal(&driver.reply(reply));
    assert!(terminal);
    assert_eq!(error.code, ErrorCodeV1::UnsupportedConstruction);
    assert!(driver.session.is_closed());
    assert_eq!(
        driver.try_feed(ParsedInputV1::Cancel).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn nonfinite_inputs_and_overflowing_distances_are_rejected_without_advancing() {
    let mut driver = Driver::new();
    let accepted = driver.session.correlation().request_id;
    for bad in [
        ParsedInputV1::Point([f64::NAN, 0.0, 0.0]),
        ParsedInputV1::Center([f64::INFINITY, 0.0, 0.0]),
        ParsedInputV1::NumSides(f64::NAN),
        ParsedInputV1::Scalar(f64::INFINITY),
    ] {
        let err = driver.try_feed(bad).unwrap_err();
        assert_eq!(err.code, ErrorCodeV1::NonFinite);
        assert!(!err.retryable);
        assert_eq!(driver.session.correlation().request_id, accepted);
    }

    driver.feed(ParsedInputV1::Center([-1.0e308, 0.0, 0.0]));
    let at_corner = driver.session.correlation().request_id;
    let err = driver
        .try_feed(ParsedInputV1::Point([1.0e308, 0.0, 0.0]))
        .expect_err("overflowing derived radius must be rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(driver.session.correlation().request_id, at_corner);

    for bad_corner in [
        ParsedInputV1::RadiusLock(f64::NAN),
        ParsedInputV1::CornerOrEnter(Some([f64::NEG_INFINITY, 0.0, 0.0])),
    ] {
        assert_eq!(
            driver.try_feed(bad_corner).unwrap_err().code,
            ErrorCodeV1::NonFinite
        );
        assert_eq!(driver.session.correlation().request_id, at_corner);
    }

    driver.feed(ParsedInputV1::RadiusLock(2.0));
    driver.feed(ParsedInputV1::Enter);
    let at_height = driver.session.correlation().request_id;
    let err = driver
        .try_feed(ParsedInputV1::Point([1.0e308, 0.0, 0.0]))
        .expect_err("overflowing derived height must be rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(
        driver
            .try_feed(ParsedInputV1::Height(f64::NAN))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(driver.session.correlation().request_id, at_height);
}

#[test]
fn begin_validation_rejects_malformed_inputs_without_creating_session() {
    let mut bad_req = input(2, REVISION);
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let mut nil_session = input(1, REVISION);
    nil_session.correlation.session_id = 0;
    assert_eq!(
        Session::begin(nil_session).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nil_doc = input(1, REVISION);
    nil_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(nil_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut disagreeing_frame = input(1, REVISION);
    disagreeing_frame.frame = Some(CPlaneFrameV1 {
        origin: [1.0, 0.0, 0.0],
        ..CPlaneFrameV1::WORLD_TOP
    });
    assert_eq!(
        Session::begin(disagreeing_frame).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nan_cplane = input(1, REVISION);
    nan_cplane.family.cplane.origin[0] = f64::NAN;
    assert_eq!(
        Session::begin(nan_cplane).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut zero_axis_cplane = input(1, REVISION);
    zero_axis_cplane.family.cplane.x_axis = [0.0; 3];
    assert_eq!(
        Session::begin(zero_axis_cplane).unwrap_err().code,
        ErrorCodeV1::UnsupportedConstruction
    );

    let mut bad_default_sides = input(1, REVISION);
    bad_default_sides.family.defaults.num_sides = 2;
    assert_eq!(
        Session::begin(bad_default_sides).unwrap_err().code,
        ErrorCodeV1::InvalidNumSides
    );

    let mut dependent_cplane = input(1, REVISION);
    dependent_cplane.family.cplane.y_axis = dependent_cplane.family.cplane.x_axis;
    assert_eq!(
        Session::begin(dependent_cplane).unwrap_err().code,
        ErrorCodeV1::UnsupportedConstruction
    );

    // Emitted ErrorV1 from nil request/session identity still passes ErrorV1::validate().
    let mut nil_req = input(1, REVISION);
    nil_req.correlation.request_id = 0;
    let err = Session::begin(nil_req).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);
    err.validate().expect("emitted error passes validate()");

    let mismatched_component = InputV1 {
        operands: vec![OperandRefV1 {
            object_id: [1; 16],
            revision: 1,
            component: Some(ComponentRefV1 {
                owner_id: [2; 16],
                kind: ComponentKindV1::Edge,
                occurrence: 0,
                revision: 1,
            }),
        }],
        ..input(1, REVISION)
    };
    assert_eq!(
        Session::begin(mismatched_component).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn record_text_and_payload_limits_are_exact_at_bound_and_bound_plus_one() {
    // 1) Record limit: MAX_RECORDS = 65_536 across nested operand + component records.
    let operand = OperandRefV1 {
        object_id: [1; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [1; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 1,
        }),
    };
    let half = MAX_RECORDS / 2;
    Session::begin(InputV1 {
        operands: vec![operand.clone(); half],
        ..input(1, REVISION)
    })
    .expect("exact MAX_RECORDS operand budget admitted");
    assert_eq!(
        Session::begin(InputV1 {
            operands: vec![operand.clone(); half + 1],
            ..input(1, REVISION)
        })
        .unwrap_err()
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // 2) Text limit: MAX_TEXT_BYTES = 16_384.
    let mut driver = Driver::new();
    let step = driver.feed(ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES)));
    let (_, err) = diagnostic(&step);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(
        driver
            .try_feed(ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES + 1)))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 2b) NumSides upper bound: MAX_RECORDS (65_536) admitted, bound + 1 and u32::MAX rejected before cast.
    let step = driver.feed(ParsedInputV1::NumSides(MAX_RECORDS as f64));
    assert_eq!(prompt(&step), FamilyPromptV1::Center(BaseModeV1::Inscribed));
    assert_eq!(driver.session.num_sides(), MAX_RECORDS as u32);
    for too_many in [MAX_RECORDS as f64 + 1.0, f64::from(u32::MAX)] {
        assert_eq!(
            driver
                .try_feed(ParsedInputV1::NumSides(too_many))
                .unwrap_err()
                .code,
            ErrorCodeV1::LimitExceeded
        );
        assert_eq!(driver.session.num_sides(), MAX_RECORDS as u32);
    }
    driver.feed(ParsedInputV1::NumSides(5.0));

    // Select bound check on live session.
    let step = driver.feed(ParsedInputV1::Select(vec![operand.clone(); half]));
    let (_, err) = diagnostic(&step);
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(
        driver
            .try_feed(ParsedInputV1::Select(vec![operand.clone(); half + 1]))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 3) Payload byte limit: MAX_PAYLOAD_BYTES = 33_554_432 on ExactRefV1.token.
    let request = driver.reach_service_with_locked_radius([0.0; 3], 2.0, None, 3.0);
    let over_payload = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::PyramidBaseResolved {
            frame: CPlaneFrameV1::WORLD_TOP,
            base_ref: ExactRefV1 {
                token: vec![b'x'; MAX_PAYLOAD_BYTES + 1],
                ..valid_base_ref()
            },
        },
    };
    assert_eq!(
        driver.try_reply(over_payload).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
    assert!(driver.session.pending_service().is_some());

    let at_payload = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::PyramidBaseResolved {
            frame: CPlaneFrameV1::WORLD_TOP,
            base_ref: ExactRefV1 {
                token: vec![b'x'; MAX_PAYLOAD_BYTES],
                ..valid_base_ref()
            },
        },
    };
    let mut plan = ready(&driver.reply(at_payload));
    plan.validate().expect("exact MAX_PAYLOAD_BYTES plan valid");

    plan.expected_operands = vec![operand; half + 1];
    assert_eq!(
        plan.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn plan_validation_and_descriptor_enforce_family_invariants() {
    PyramidOperationV1::Pyramid
        .descriptor(BaseModeV1::Inscribed)
        .validate()
        .expect("inscribed descriptor valid");
    PyramidOperationV1::Pyramid
        .descriptor(BaseModeV1::Circumscribed)
        .validate()
        .expect("circumscribed descriptor valid");

    let mut driver = Driver::new();
    let request = driver.reach_service_with_locked_radius([0.0; 3], 2.0, None, 3.0);
    let base_plan = ready(&driver.reply(resolve(&request)));

    let mut bad_consume = base_plan.clone();
    bad_consume.consume_ids = vec![[1; 16]];
    assert_eq!(
        bad_consume.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_history = base_plan.clone();
    bad_history.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        bad_history.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut dependent_frame = base_plan.clone();
    let FamilyPlanV1::Pyramid { frame, .. } = &mut dependent_frame.family;
    frame.y_axis = frame.x_axis;
    assert_eq!(
        dependent_frame.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedConstruction
    );

    let mut nil_consume = base_plan.clone();
    nil_consume.consume_ids = vec![[0; 16]];
    assert_eq!(
        nil_consume.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_sides = base_plan.clone();
    let FamilyPlanV1::Pyramid { num_sides, .. } = &mut bad_sides.family;
    *num_sides = 2;
    assert_eq!(
        bad_sides.validate().unwrap_err().code,
        ErrorCodeV1::InvalidNumSides
    );

    let mut bad_radius = base_plan.clone();
    let FamilyPlanV1::Pyramid { radius, .. } = &mut bad_radius.family;
    *radius = 0.0;
    assert_eq!(
        bad_radius.validate().unwrap_err().code,
        ErrorCodeV1::NonPositiveRadius
    );

    let mut bad_height = base_plan.clone();
    let FamilyPlanV1::Pyramid { height, .. } = &mut bad_height.family;
    *height = 0.0;
    assert_eq!(
        bad_height.validate().unwrap_err().code,
        ErrorCodeV1::InvalidHeight
    );

    let mut nan_height = base_plan.clone();
    let FamilyPlanV1::Pyramid { height, .. } = &mut nan_height.family;
    *height = f64::NAN;
    assert_eq!(
        nan_height.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut bad_ref = base_plan.clone();
    let FamilyPlanV1::Pyramid { base_ref, .. } = &mut bad_ref.family;
    base_ref.recipe_valid = false;
    assert_eq!(
        bad_ref.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedConstruction
    );

    let mut bad_kind = base_plan.clone();
    let FamilyPlanV1::Pyramid { base_ref, .. } = &mut bad_kind.family;
    base_ref.geometry_kind = GeometryKindV1::Polysurface;
    assert_eq!(
        bad_kind.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedConstruction
    );

    let mut bad_auth = base_plan.clone();
    let FamilyPlanV1::Pyramid { base_ref, .. } = &mut bad_auth.family;
    base_ref.authority = ExactAuthorityV1::ExactPlanarWithRecipe;
    base_ref.geometry_kind = GeometryKindV1::Curve;
    assert_eq!(
        bad_auth.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedConstruction
    );

    let mut oversized_ref = base_plan;
    let FamilyPlanV1::Pyramid { base_ref, .. } = &mut oversized_ref.family;
    base_ref.token = vec![b'a'; MAX_PAYLOAD_BYTES + 1];
    assert_eq!(
        oversized_ref.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // CurveFrameFactsV1 structural validation
    let valid_facts = CurveFrameFactsV1 {
        curve: OperandRefV1 {
            object_id: [3; 16],
            revision: 1,
            component: None,
        },
        point: [0.0, 0.0, 0.0],
        tangent: [1.0, 0.0, 0.0],
    };
    valid_facts.validate().expect("valid curve facts");
    let mut zero_tangent = valid_facts.clone();
    zero_tangent.tangent = [0.0, 0.0, 0.0];
    assert_eq!(
        zero_tangent.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut nan_point = valid_facts;
    nan_point.point = [f64::NAN, 0.0, 0.0];
    assert_eq!(
        nan_point.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
}

#[test]
fn options_can_be_toggled_at_corner_and_height_prompts_and_oversized_refusal_is_rejected() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Center([0.0, 0.0, 0.0]));

    // Switch BaseMode, NumSides, and Solid while at Corner.
    assert_eq!(
        prompt(&driver.feed(ParsedInputV1::BaseMode(BaseModeV1::Circumscribed))),
        FamilyPromptV1::Corner
    );
    assert_eq!(
        prompt(&driver.feed(ParsedInputV1::NumSides(6.0))),
        FamilyPromptV1::Corner
    );
    driver.feed(ParsedInputV1::RadiusLock(2.0));
    driver.feed(ParsedInputV1::Enter);

    // Switch Solid=No while at Height.
    assert_eq!(
        prompt(&driver.feed(ParsedInputV1::Solid(false))),
        FamilyPromptV1::Height
    );
    let request = match driver.feed(ParsedInputV1::Height(3.0)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    // Oversized NamedRefusal diagnostic is rejected before closing session.
    let oversized_refusal = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: pyramid_error(
                ErrorCodeV1::UnsupportedConstruction,
                FamilyFieldV1::BaseRef,
                &"x".repeat(MAX_TEXT_BYTES + 1),
            ),
        }),
    };
    let watermark = driver.session.correlation().request_id;
    assert_eq!(
        driver.try_reply(oversized_refusal).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(driver.session.correlation().request_id, watermark);

    // A retryable NamedRefusal cannot close the session as terminal; it is rejected.
    let mut retryable_refusal_err = pyramid_error(
        ErrorCodeV1::UnsupportedConstruction,
        FamilyFieldV1::BaseRef,
        "Pyramid: retryable refusal is invalid",
    );
    retryable_refusal_err.retryable = true;
    let retryable_refusal = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: retryable_refusal_err,
        }),
    };
    assert_eq!(
        driver.try_reply(retryable_refusal).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(driver.session.correlation().request_id, watermark);
    assert!(driver.session.pending_service().is_some());

    // A dependent resolved frame is rejected before closing the session.
    let mut dependent_reply = resolve(&request);
    if let FamilyServiceResultV1::PyramidBaseResolved { frame, .. } = &mut dependent_reply.result {
        frame.y_axis = frame.x_axis;
    }
    assert_eq!(
        driver.try_reply(dependent_reply).unwrap_err().code,
        ErrorCodeV1::UnsupportedConstruction
    );
    assert!(driver.session.pending_service().is_some());

    let plan = ready(&driver.reply(resolve(&request)));
    match plan.family {
        FamilyPlanV1::Pyramid {
            num_sides,
            base_mode,
            solid,
            ..
        } => {
            assert_eq!(num_sides, 6);
            assert_eq!(base_mode, BaseModeV1::Circumscribed);
            assert!(!solid);
        }
    }
}

#[test]
fn stale_service_wait_recovers_by_cancelling_and_starting_a_fresh_session_at_new_revision() {
    let mut stale_driver = Driver::with_identity(41, REVISION);
    let request = stale_driver.reach_service_with_locked_radius([0.0; 3], 2.0, None, 3.0);

    // Document advances from revision 7 to 8 while service reply is in flight.
    stale_driver.revision = REVISION + 1;
    assert_eq!(
        stale_driver.try_reply(resolve(&request)).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    assert!(stale_driver.session.pending_service().is_some());

    // Caller cancels the stale revision-7 session cleanly and starts a fresh session at revision 8.
    let cancel_step = stale_driver.feed(ParsedInputV1::Cancel);
    assert!(matches!(cancel_step.outcome, StepOutcomeV1::Cancelled));
    assert!(stale_driver.session.is_closed());

    let mut fresh_driver = Driver::with_identity(42, REVISION + 1);
    let fresh_req = fresh_driver.reach_service_with_locked_radius([0.0; 3], 2.0, None, 3.0);
    assert_eq!(fresh_req.correlation.base_revision, REVISION + 1);
    let plan = ready(&fresh_driver.reply(resolve(&fresh_req)));
    plan.validate().unwrap();
    assert_eq!(plan.correlation.document_revision, REVISION + 1);
}
