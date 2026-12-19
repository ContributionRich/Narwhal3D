//! Integration tests for offline Cone V1 construction/height admission and plan (#707).
//!
//! Expected prompts, sticky defaults (`radius = 1.0`, `height = 10.0`), size-mode
//! conversions, and refusal rules are derived from `ConeCmd` in `narwhal3d/commands.py`
//! and `make_cone` in `narwhal3d/bridge.py`.

use narwhal_command_core::other_commands::cone::v1::*;
use narwhal_pure_core::detmath::DetMath;

const SESSION: u64 = 41;
const DOC: [u8; 16] = [17; 16];
const REV: u64 = 7;

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: revision,
    }
}

fn default_input(session_id: u64, request_id: u64, revision: u64) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, revision),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ConeOperationV1::Cone,
            cplane: CPlaneFrameV1::WORLD_TOP,
            defaults: ConeDefaultsV1::default(),
            options: ConeOptionsV1::default(),
        },
    }
}

fn mode_input(construction: ConstructionModeV1) -> InputV1 {
    let mut inp = default_input(SESSION, 1, REV);
    inp.family.options.construction = construction;
    inp
}

fn parsed_event(c: CorrelationV1, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: c,
        value: EventValueV1::Parsed(parsed),
    }
}

fn reply_event(c: CorrelationV1, reply: ServiceReplyV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: c,
        value: EventValueV1::ServiceReply(reply),
    }
}

struct Driver {
    session: Session,
    session_id: u64,
    next_request: u64,
    revision: u64,
}

impl Driver {
    fn begin(input: InputV1) -> (Self, StepV1) {
        let session_id = input.correlation.session_id;
        let revision = input.correlation.document_revision;
        let (session, step) = Session::begin(input).expect("valid begin input");
        assert_eq!(step.schema_version, SCHEMA_VERSION_V1);
        assert_eq!(step.correlation.request_id, 1);
        step.validate().expect("valid begin step");
        (
            Self {
                session,
                session_id,
                next_request: 2,
                revision,
            },
            step,
        )
    }

    fn default_new() -> Self {
        Self::begin(default_input(SESSION, 1, REV)).0
    }

    fn corr(&self) -> CorrelationV1 {
        corr(self.session_id, self.next_request, self.revision)
    }

    fn try_parsed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(parsed_event(self.corr(), parsed));
        if let Ok(ref step) = res {
            assert_eq!(step.schema_version, SCHEMA_VERSION_V1);
            step.validate().expect("returned step validates");
            self.next_request += 1;
        }
        res
    }

    fn parsed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_parsed(parsed).expect("accepted parsed input")
    }

    fn try_reply(&mut self, reply: ServiceReplyV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(reply_event(self.corr(), reply));
        if let Ok(ref step) = res {
            assert_eq!(step.schema_version, SCHEMA_VERSION_V1);
            step.validate().expect("returned step validates");
            self.next_request += 1;
        }
        res
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        self.try_reply(reply).expect("accepted service reply")
    }

    fn resolve_cone_from_request(&mut self, req: &ServiceRequestV1) -> PlanV1 {
        let FamilyServiceRequestV1::ResolveConeFrame {
            construction,
            cplane,
            points,
            radius_intent,
            height_intent,
            curve_facts,
        } = &req.request
        else {
            panic!("expected ResolveConeFrame, got {:?}", req.request);
        };
        let frame = match construction {
            ConstructionModeV1::Default | ConstructionModeV1::Vertical => CPlaneFrameV1 {
                origin: *points.first().unwrap_or(&cplane.origin),
                ..*cplane
            },
            ConstructionModeV1::AroundCurve => CPlaneFrameV1 {
                origin: curve_facts.map(|f| f.point).unwrap_or(cplane.origin),
                ..*cplane
            },
            ConstructionModeV1::FitPoints => {
                // Independent centroid for symmetric circle fit fixtures in tests.
                let n = points.len().max(1) as f64;
                let mut sum = [0.0; 3];
                for p in points {
                    sum[0] += p[0];
                    sum[1] += p[1];
                    sum[2] += p[2];
                }
                CPlaneFrameV1 {
                    origin: [sum[0] / n, sum[1] / n, sum[2] / n],
                    ..*cplane
                }
            }
            _ => *cplane,
        };
        let reply = ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: req.correlation,
            result: FamilyServiceResultV1::ConeResolved {
                frame,
                radius: *radius_intent,
                height: *height_intent,
            },
        };
        match self.reply(reply).outcome {
            StepOutcomeV1::Ready { plan } => plan,
            other => panic!("expected Ready, got {other:?}"),
        }
    }
}

fn await_prompt(step: &StepV1) -> FamilyPromptV1 {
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

fn await_diag(step: &StepV1) -> (FamilyPromptV1, ErrorV1) {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => (*prompt, diagnostic.clone().expect("expected diagnostic")),
        other => panic!("expected AwaitInput with diagnostic, got {other:?}"),
    }
}

fn await_service(step: &StepV1) -> ServiceRequestV1 {
    match &step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, SCHEMA_VERSION_V1);
            request.clone()
        }
        other => panic!("expected AwaitService, got {other:?}"),
    }
}

fn refusal_of(step: &StepV1) -> (ErrorV1, bool) {
    match &step.outcome {
        StepOutcomeV1::Refused { error, terminal } => (error.clone(), *terminal),
        other => panic!("expected Refused, got {other:?}"),
    }
}

fn op(byte: u8, rev: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id: [byte; 16],
        revision: rev,
        component: None,
    }
}

#[test]
fn prompt_labels_match_measured_conecmd_strings() {
    assert_eq!(FamilyPromptV1::BaseCenter.label(), "Base of cone:");
    assert_eq!(FamilyPromptV1::Size(SizeModeV1::Radius).label(), "Radius:");
    assert_eq!(
        FamilyPromptV1::Size(SizeModeV1::Diameter).label(),
        "Diameter:"
    );
    assert_eq!(
        FamilyPromptV1::Size(SizeModeV1::Circumference).label(),
        "Circumference:"
    );
    assert_eq!(FamilyPromptV1::Size(SizeModeV1::Area).label(), "Area:");
    assert_eq!(FamilyPromptV1::Height.label(), "End of cone:");
    assert_eq!(FamilyPromptV1::TwoPointStart.label(), "Start of diameter:");
    assert_eq!(FamilyPromptV1::TwoPointEnd.label(), "End of diameter:");
    assert_eq!(FamilyPromptV1::ThreePointFirst.label(), "First point:");
    assert_eq!(FamilyPromptV1::ThreePointSecond.label(), "Second point:");
    assert_eq!(FamilyPromptV1::ThreePointThird.label(), "Third point:");
    assert_eq!(FamilyPromptV1::VerticalCenter.label(), "Base of cone:");
    assert_eq!(
        FamilyPromptV1::VerticalRadius(SizeModeV1::Radius).label(),
        "Radius:"
    );
    assert_eq!(FamilyPromptV1::AroundCurveSelect.label(), "Select curve:");
    assert_eq!(
        FamilyPromptV1::AroundCurvePoint.label(),
        "Base of cone on curve:"
    );
    assert_eq!(
        FamilyPromptV1::FitPointsSelect.label(),
        "Select points to fit:"
    );
}

#[test]
fn witness_center_000_radius_2_height_3_emits_single_capped_cone_plan() {
    let (mut d, begin) = Driver::begin(default_input(SESSION, 1, REV));
    assert_eq!(await_prompt(&begin), FamilyPromptV1::BaseCenter);

    let s1 = d.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    assert_eq!(await_prompt(&s1), FamilyPromptV1::Size(SizeModeV1::Radius));

    let s2 = d.parsed(ParsedInputV1::Radius(2.0));
    assert_eq!(await_prompt(&s2), FamilyPromptV1::Height);

    let s3 = d.parsed(ParsedInputV1::Height(3.0));
    let req = await_service(&s3);
    assert_eq!(req.correlation.session_id, SESSION);
    assert_eq!(req.correlation.service_request_id, 1);
    assert_eq!(req.correlation.document_id, DOC);
    assert_eq!(req.correlation.base_revision, REV);
    assert_eq!(req.correlation.kind, FamilyServiceKindV1::ResolveConeFrame);
    match &req.request {
        FamilyServiceRequestV1::ResolveConeFrame {
            construction,
            cplane,
            points,
            radius_intent,
            height_intent,
            curve_facts,
        } => {
            assert_eq!(*construction, ConstructionModeV1::Default);
            assert_eq!(*cplane, CPlaneFrameV1::WORLD_TOP);
            assert_eq!(points, &vec![[0.0, 0.0, 0.0]]);
            assert_eq!(*radius_intent, 2.0);
            assert_eq!(*height_intent, 3.0);
            assert_eq!(*curve_facts, None);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    let plan = d.resolve_cone_from_request(&req);
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert!(plan.expected_operands.is_empty());
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    match &plan.family {
        FamilyPlanV1::Cone {
            base_center,
            frame,
            radius,
            height,
            producer,
        } => {
            assert_eq!(*base_center, [0.0, 0.0, 0.0]);
            assert_eq!(*frame, CPlaneFrameV1::WORLD_TOP);
            assert_eq!(*radius, 2.0);
            assert_eq!(*height, 3.0);
            assert_eq!(*producer, ConeProducerV1::ExactCappedCone);
        }
    }
    plan.validate().expect("valid cone plan");
    assert!(d.session.is_closed());
    assert_eq!(d.session.sticky_radius(), 2.0);
    assert_eq!(d.session.sticky_height(), 3.0);
}

#[test]
fn witness_zero_height_and_negative_radius_yield_no_request_and_no_plan() {
    // Zero height yields no service request and no plan, closing terminally.
    let mut d = Driver::default_new();
    d.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d.parsed(ParsedInputV1::Radius(2.0));
    let zero_h = d.parsed(ParsedInputV1::Height(0.0));
    let (err, terminal) = refusal_of(&zero_h);
    assert_eq!(err.code, ErrorCodeV1::NonPositiveHeight);
    assert_eq!(err.diagnostic, "Radius and height must be positive");
    assert!(terminal);
    assert!(d.session.pending_service().is_none());
    assert!(d.session.is_closed());
    let after = d
        .try_parsed(ParsedInputV1::Height(3.0))
        .expect_err("closed session rejects follow-up");
    assert_eq!(after.code, ErrorCodeV1::AlreadyComplete);

    // Negative height via Point at same elevation (distance = 0) yields no request.
    let mut d_pt = Driver::default_new();
    d_pt.parsed(ParsedInputV1::BaseCenter([1.0, 2.0, 3.0]));
    d_pt.parsed(ParsedInputV1::Radius(2.0));
    let zero_pt = d_pt.parsed(ParsedInputV1::Point([1.0, 2.0, 3.0]));
    let (err, terminal) = refusal_of(&zero_pt);
    assert_eq!(err.code, ErrorCodeV1::NonPositiveHeight);
    assert!(terminal);
    assert!(d_pt.session.pending_service().is_none());

    // Negative radius yields no request and stays at the radius prompt for retry.
    let mut d_neg_r = Driver::default_new();
    d_neg_r.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    let neg_r = d_neg_r.parsed(ParsedInputV1::Radius(-2.0));
    let (prompt, diag) = await_diag(&neg_r);
    assert_eq!(prompt, FamilyPromptV1::Size(SizeModeV1::Radius));
    assert_eq!(diag.code, ErrorCodeV1::NonPositiveRadius);
    assert!(diag.retryable);
    assert!(d_neg_r.session.pending_service().is_none());
    assert!(!d_neg_r.session.is_closed());

    // Zero radius also yields no request, then retrying with positive radius succeeds.
    let zero_r = d_neg_r.parsed(ParsedInputV1::Scalar(0.0));
    assert_eq!(await_diag(&zero_r).1.code, ErrorCodeV1::NonPositiveRadius);
    assert!(d_neg_r.session.pending_service().is_none());

    d_neg_r.parsed(ParsedInputV1::Scalar(2.0));
    let req = await_service(&d_neg_r.parsed(ParsedInputV1::Height(3.0)));
    let plan = d_neg_r.resolve_cone_from_request(&req);
    assert_eq!(
        plan.family,
        FamilyPlanV1::Cone {
            base_center: [0.0, 0.0, 0.0],
            frame: CPlaneFrameV1::WORLD_TOP,
            radius: 2.0,
            height: 3.0,
            producer: ConeProducerV1::ExactCappedCone,
        }
    );
}

#[test]
fn witness_switching_2point_to_default_discards_points_and_sessions_are_isolated() {
    let (mut d1, begin1) = Driver::begin(mode_input(ConstructionModeV1::TwoPoint));
    assert_eq!(await_prompt(&begin1), FamilyPromptV1::TwoPointStart);
    assert_eq!(
        await_prompt(&d1.parsed(ParsedInputV1::Point([10.0, 20.0, 0.0]))),
        FamilyPromptV1::TwoPointEnd
    );
    assert_eq!(
        await_prompt(&d1.parsed(ParsedInputV1::Point([14.0, 20.0, 0.0]))),
        FamilyPromptV1::Height
    );
    assert_eq!(d1.session.collected_points().len(), 2);

    // Switch back to Default before completion: discards mode-local point answers.
    let switched = d1.parsed(ParsedInputV1::ConstructionMode(ConstructionModeV1::Default));
    assert_eq!(await_prompt(&switched), FamilyPromptV1::BaseCenter);
    assert_eq!(d1.session.construction(), ConstructionModeV1::Default);
    assert!(d1.session.collected_points().is_empty());

    // Independent second session started concurrently has no first-session answers or sticky values.
    let (mut d2, begin2) = Driver::begin(default_input(SESSION + 1, 1, REV));
    assert_eq!(await_prompt(&begin2), FamilyPromptV1::BaseCenter);
    assert!(d2.session.collected_points().is_empty());
    assert_eq!(d2.session.sticky_radius(), 1.0);
    assert_eq!(d2.session.sticky_height(), 10.0);

    // Complete session 1 with center [0,0,0], radius 2, height 3 -> no 2Point coordinates remain.
    d1.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d1.parsed(ParsedInputV1::Radius(2.0));
    let req1 = await_service(&d1.parsed(ParsedInputV1::Height(3.0)));
    match &req1.request {
        FamilyServiceRequestV1::ResolveConeFrame {
            construction,
            points,
            radius_intent,
            height_intent,
            ..
        } => {
            assert_eq!(*construction, ConstructionModeV1::Default);
            assert_eq!(points, &vec![[0.0, 0.0, 0.0]]);
            assert_eq!(*radius_intent, 2.0);
            assert_eq!(*height_intent, 3.0);
        }
        other => panic!("unexpected request: {other:?}"),
    }
    let plan1 = d1.resolve_cone_from_request(&req1);
    assert_eq!(d1.session.sticky_radius(), 2.0);
    assert_eq!(d1.session.sticky_height(), 3.0);
    assert_eq!(plan1.correlation.session_id, SESSION);

    // Session 2 still sees its own sticky defaults (1.0 and 10.0) when pressing Enter.
    d2.parsed(ParsedInputV1::BaseCenter([5.0, 6.0, 7.0]));
    d2.parsed(ParsedInputV1::Enter);
    let req2 = await_service(&d2.parsed(ParsedInputV1::Enter));
    match &req2.request {
        FamilyServiceRequestV1::ResolveConeFrame {
            points,
            radius_intent,
            height_intent,
            ..
        } => {
            assert_eq!(points, &vec![[5.0, 6.0, 7.0]]);
            assert_eq!(*radius_intent, 1.0);
            assert_eq!(*height_intent, 10.0);
        }
        other => panic!("unexpected request: {other:?}"),
    }
}

#[test]
fn size_modes_convert_diameter_circumference_area_and_toggle_radius() {
    // Diameter 4 -> radius 2.
    let mut d_diam = Driver::default_new();
    d_diam.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    let s = d_diam.parsed(ParsedInputV1::SizeMode(SizeModeV1::Diameter));
    assert_eq!(await_prompt(&s), FamilyPromptV1::Size(SizeModeV1::Diameter));
    d_diam.parsed(ParsedInputV1::Scalar(4.0));
    let req = await_service(&d_diam.parsed(ParsedInputV1::Height(5.0)));
    match &req.request {
        FamilyServiceRequestV1::ResolveConeFrame { radius_intent, .. } => {
            assert_eq!(*radius_intent, 2.0);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // Circumference 2*pi*3 -> radius 3.
    let mut d_circ = Driver::default_new();
    d_circ.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d_circ.parsed(ParsedInputV1::Text("Circumference".into()));
    d_circ.parsed(ParsedInputV1::Scalar(6.0 * std::f64::consts::PI));
    let req = await_service(&d_circ.parsed(ParsedInputV1::Height(2.0)));
    match &req.request {
        FamilyServiceRequestV1::ResolveConeFrame { radius_intent, .. } => {
            assert!((*radius_intent - 3.0).abs() < 1e-12);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // Area pi*16 -> radius 4 while Area is active.
    let mut d_area = Driver::default_new();
    d_area.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d_area.parsed(ParsedInputV1::SizeMode(SizeModeV1::Area));
    d_area.parsed(ParsedInputV1::Scalar(16.0 * std::f64::consts::PI));
    let req = await_service(&d_area.parsed(ParsedInputV1::Height(2.0)));
    match &req.request {
        FamilyServiceRequestV1::ResolveConeFrame { radius_intent, .. } => {
            assert!((*radius_intent - 4.0).abs() < 1e-12);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // Toggle Area back to Radius before submitting 4 -> radius 4.
    let mut d_toggle = Driver::default_new();
    d_toggle.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d_toggle.parsed(ParsedInputV1::SizeMode(SizeModeV1::Area));
    d_toggle.parsed(ParsedInputV1::SizeMode(SizeModeV1::Radius));
    d_toggle.parsed(ParsedInputV1::Scalar(4.0));
    let req_t = await_service(&d_toggle.parsed(ParsedInputV1::Height(2.0)));
    match &req_t.request {
        FamilyServiceRequestV1::ResolveConeFrame { radius_intent, .. } => {
            assert_eq!(*radius_intent, 4.0);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // Enter at Diameter prompt cancels (sticky default only applies in Radius mode).
    let mut d_enter = Driver::default_new();
    d_enter.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d_enter.parsed(ParsedInputV1::SizeMode(SizeModeV1::Diameter));
    let cancel = d_enter.parsed(ParsedInputV1::Enter);
    assert_eq!(cancel.outcome, StepOutcomeV1::Cancelled);
    assert!(d_enter.session.is_closed());
}

#[test]
fn supported_construction_modes_2pt_3pt_vertical_around_curve_and_fit_points() {
    // 2Point: [-2, 0, 0] to [2, 0, 0], height 5 -> radius 2.
    let (mut d2p, _) = Driver::begin(mode_input(ConstructionModeV1::TwoPoint));
    d2p.parsed(ParsedInputV1::Point([-2.0, 0.0, 0.0]));
    d2p.parsed(ParsedInputV1::Point([2.0, 0.0, 0.0]));
    // Size mode is refused in 2Point mode.
    let (err, terminal) = refusal_of(&d2p.parsed(ParsedInputV1::SizeMode(SizeModeV1::Diameter)));
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert!(!terminal);
    let req = await_service(&d2p.parsed(ParsedInputV1::Height(5.0)));
    match &req.request {
        FamilyServiceRequestV1::ResolveConeFrame {
            construction,
            radius_intent,
            height_intent,
            ..
        } => {
            assert_eq!(*construction, ConstructionModeV1::TwoPoint);
            assert!((*radius_intent - 2.0).abs() < 1e-12);
            assert_eq!(*height_intent, 5.0);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // 3Point: (2,0,0), (0,2,0), (-2,0,0), Enter uses sticky height 10.
    let (mut d3p, _) = Driver::begin(mode_input(ConstructionModeV1::ThreePoint));
    d3p.parsed(ParsedInputV1::Point([2.0, 0.0, 0.0]));
    d3p.parsed(ParsedInputV1::Point([0.0, 2.0, 0.0]));
    d3p.parsed(ParsedInputV1::Point([-2.0, 0.0, 0.0]));
    let req = await_service(&d3p.parsed(ParsedInputV1::Enter));
    match &req.request {
        FamilyServiceRequestV1::ResolveConeFrame {
            construction,
            radius_intent,
            height_intent,
            ..
        } => {
            assert_eq!(*construction, ConstructionModeV1::ThreePoint);
            assert!((*radius_intent - 2.0).abs() < 1e-12);
            assert_eq!(*height_intent, 10.0);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // Vertical: center [0,0,0], locked radius -1 (retryable), locked radius 2.5, pick [5,0,0], height 4.
    let (mut dv, _) = Driver::begin(mode_input(ConstructionModeV1::Vertical));
    dv.parsed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    let diag = await_diag(&dv.parsed(ParsedInputV1::Scalar(-1.0))).1;
    assert_eq!(diag.code, ErrorCodeV1::NonPositiveRadius);
    dv.parsed(ParsedInputV1::Scalar(2.5));
    assert_eq!(
        await_prompt(&dv.parsed(ParsedInputV1::Point([5.0, 0.0, 0.0]))),
        FamilyPromptV1::Height
    );
    let req = await_service(&dv.parsed(ParsedInputV1::Height(4.0)));
    match &req.request {
        FamilyServiceRequestV1::ResolveConeFrame {
            construction,
            radius_intent,
            height_intent,
            ..
        } => {
            assert_eq!(*construction, ConstructionModeV1::Vertical);
            assert!((*radius_intent - 2.5).abs() < 1e-12);
            assert_eq!(*height_intent, 4.0);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // AroundCurve: Select curve -> pick on curve -> ResolveCurveFrame -> CurveFrameResolved -> Radius -> Height.
    let curve_op = op(9, 3);
    let (mut dac, _) = Driver::begin(mode_input(ConstructionModeV1::AroundCurve));
    assert_eq!(
        await_prompt(&dac.parsed(ParsedInputV1::Select(vec![curve_op]))),
        FamilyPromptV1::AroundCurvePoint
    );
    let curve_req = await_service(&dac.parsed(ParsedInputV1::Point([1.0, 0.0, 0.0])));
    assert_eq!(
        curve_req.correlation.kind,
        FamilyServiceKindV1::ResolveCurveFrame
    );
    let facts = CurveFrameFactsV1 {
        curve: curve_op,
        point: [1.0, 0.0, 0.0],
        tangent: [0.0, 1.0, 0.0],
    };
    let after_curve = dac.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: curve_req.correlation,
        result: FamilyServiceResultV1::CurveFrameResolved { facts },
    });
    assert_eq!(
        await_prompt(&after_curve),
        FamilyPromptV1::Size(SizeModeV1::Radius)
    );
    dac.parsed(ParsedInputV1::Radius(1.5));
    let cone_req = await_service(&dac.parsed(ParsedInputV1::Height(6.0)));
    assert_eq!(
        cone_req.correlation.kind,
        FamilyServiceKindV1::ResolveConeFrame
    );
    assert_eq!(cone_req.correlation.service_request_id, 2);
    match &cone_req.request {
        FamilyServiceRequestV1::ResolveConeFrame {
            construction,
            radius_intent,
            height_intent,
            curve_facts,
            ..
        } => {
            assert_eq!(*construction, ConstructionModeV1::AroundCurve);
            assert_eq!(*radius_intent, 1.5);
            assert_eq!(*height_intent, 6.0);
            assert_eq!(*curve_facts, Some(facts));
        }
        other => panic!("unexpected request: {other:?}"),
    }
    let ac_plan = dac.resolve_cone_from_request(&cone_req);
    assert_eq!(ac_plan.expected_operands, vec![curve_op]);
    assert!(ac_plan.consume_ids.is_empty());

    // FitPoints via Select -> ResolveFitPoints -> FitPointsResolved -> Height.
    let fit_op = op(22, 4);
    let (mut dfp, _) = Driver::begin(mode_input(ConstructionModeV1::FitPoints));
    let fit_req = await_service(&dfp.parsed(ParsedInputV1::Select(vec![fit_op])));
    assert_eq!(
        fit_req.correlation.kind,
        FamilyServiceKindV1::ResolveFitPoints
    );
    let pts = vec![
        [4.0, 2.0, 0.0],
        [1.0, 5.0, 0.0],
        [-2.0, 2.0, 0.0],
        [1.0, -1.0, 0.0],
    ];
    let after_fit = dfp.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: fit_req.correlation,
        result: FamilyServiceResultV1::FitPointsResolved { points: pts },
    });
    assert_eq!(await_prompt(&after_fit), FamilyPromptV1::Height);
    let fp_cone_req = await_service(&dfp.parsed(ParsedInputV1::Height(7.0)));
    match &fp_cone_req.request {
        FamilyServiceRequestV1::ResolveConeFrame {
            construction,
            radius_intent,
            height_intent,
            ..
        } => {
            assert_eq!(*construction, ConstructionModeV1::FitPoints);
            assert!((*radius_intent - 3.0).abs() < 1e-12);
            assert_eq!(*height_intent, 7.0);
        }
        other => panic!("unexpected request: {other:?}"),
    }
    let fp_plan = dfp.resolve_cone_from_request(&fp_cone_req);
    assert_eq!(fp_plan.expected_operands, vec![fit_op]);
}

#[test]
fn unimplemented_modes_refuse_by_name_and_preserve_live_session() {
    for unsupported in [
        ConstructionModeV1::Tangent,
        ConstructionModeV1::ProjectOsnap,
    ] {
        let err = Session::begin(mode_input(unsupported))
            .expect_err("unsupported construction mode rejected at begin");
        assert_eq!(err.code, ErrorCodeV1::UnsupportedConstruction);
    }

    let mut d = Driver::default_new();
    let s1 = d.parsed(ParsedInputV1::Text("Tangent".into()));
    let (err1, term1) = refusal_of(&s1);
    assert_eq!(err1.code, ErrorCodeV1::UnsupportedConstruction);
    assert_eq!(
        err1.diagnostic,
        "Cone: the Tangent option is not implemented yet"
    );
    assert!(!term1);

    let s2 = d.parsed(ParsedInputV1::ConstructionMode(
        ConstructionModeV1::ProjectOsnap,
    ));
    let (err2, term2) = refusal_of(&s2);
    assert_eq!(err2.code, ErrorCodeV1::UnsupportedConstruction);
    assert_eq!(
        err2.diagnostic,
        "Cone: the ProjectOsnap option is not implemented yet"
    );
    assert!(!term2);

    // Session stays live and can still complete normally.
    d.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d.parsed(ParsedInputV1::Radius(2.0));
    let req = await_service(&d.parsed(ParsedInputV1::Height(3.0)));
    d.resolve_cone_from_request(&req);
    assert!(d.session.is_closed());
}

#[test]
fn v1_contract_controls_versions_identity_watermark_service_correlation_and_bounds() {
    // 1. begin with schema_version = 2 returns UnsupportedVersion and no Session.
    let mut bad_begin = default_input(SESSION, 1, REV);
    bad_begin.schema_version = 2;
    let err = Session::begin(bad_begin).expect_err("schema_version 2 rejected");
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);

    // 2. Admitted session S=41, D=[17;16], revision=7, begin request=1.
    let (mut d, begin) = Driver::begin(default_input(SESSION, 1, REV));
    assert_eq!(begin.schema_version, 1);
    assert_eq!(d.session.last_request_id(), 1);

    // Feed BaseCenter at request 2 so session holds identifiable state.
    d.parsed(ParsedInputV1::BaseCenter([1.0, 2.0, 3.0]));
    assert_eq!(d.session.last_request_id(), 2);
    assert_eq!(d.session.collected_points(), &[[1.0, 2.0, 3.0]]);

    // Version 2, wrong session, wrong document, wrong revision, duplicate/out-of-order, oversized field
    // all leave exact prior state and watermark (2) unchanged!
    let next_c = d.corr();
    let mut ev_v2 = parsed_event(next_c, ParsedInputV1::Radius(2.0));
    ev_v2.schema_version = 2;
    assert_eq!(
        d.session.feed(ev_v2).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut wrong_sess = next_c;
    wrong_sess.session_id = 999;
    assert_eq!(
        d.session
            .feed(parsed_event(wrong_sess, ParsedInputV1::Radius(2.0)))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_doc = next_c;
    wrong_doc.document_id = [99; 16];
    assert_eq!(
        d.session
            .feed(parsed_event(wrong_doc, ParsedInputV1::Radius(2.0)))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_rev = next_c;
    wrong_rev.document_revision = REV - 1;
    assert_eq!(
        d.session
            .feed(parsed_event(wrong_rev, ParsedInputV1::Radius(2.0)))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    let mut dup_req = next_c;
    dup_req.request_id = 2;
    assert_eq!(
        d.session
            .feed(parsed_event(dup_req, ParsedInputV1::Radius(2.0)))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );

    let mut ooo_req = next_c;
    ooo_req.request_id = 4;
    assert_eq!(
        d.session
            .feed(parsed_event(ooo_req, ParsedInputV1::Radius(2.0)))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let oversized_text = "x".repeat(MAX_TEXT_BYTES_V1 + 1);
    assert_eq!(
        d.session
            .feed(parsed_event(next_c, ParsedInputV1::Text(oversized_text)))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // Unsolicited service reply (constructible refusal-control) during live no-service phase -> UnexpectedService.
    let unsolicited = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: ServiceCorrelationV1 {
            session_id: SESSION,
            service_request_id: 1,
            document_id: DOC,
            base_revision: REV,
            kind: FamilyServiceKindV1::ResolveConeFrame,
        },
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                None,
                FamilyFieldV1::ServiceReply,
                "unsolicited refusal",
                false,
            ),
        }),
    };
    assert_eq!(
        d.session
            .feed(reply_event(next_c, unsolicited))
            .unwrap_err()
            .code,
        ErrorCodeV1::UnexpectedService
    );

    // NaN / infinity rejected with NonFinite without changing watermark.
    assert_eq!(
        d.session
            .feed(parsed_event(next_c, ParsedInputV1::Radius(f64::NAN)))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        d.session
            .feed(parsed_event(
                next_c,
                ParsedInputV1::Point([f64::INFINITY, 0.0, 0.0])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );

    // Watermark and state are completely untouched; corrected v1 event at request 3 still works.
    assert_eq!(d.session.last_request_id(), 2);
    assert_eq!(d.session.collected_points(), &[[1.0, 2.0, 3.0]]);
    assert_eq!(
        await_prompt(&d.parsed(ParsedInputV1::Radius(2.0))),
        FamilyPromptV1::Height
    );

    // Advance to pending service request Q.
    let req = await_service(&d.parsed(ParsedInputV1::Height(3.0)));
    let pending_c = d.corr();

    // Service reply controls: version 2, wrong Q, wrong session, stale revision, wrong kind all refused before use.
    let good_result = FamilyServiceResultV1::ConeResolved {
        frame: CPlaneFrameV1 {
            origin: [1.0, 2.0, 3.0],
            ..CPlaneFrameV1::WORLD_TOP
        },
        radius: 2.0,
        height: 3.0,
    };

    let bad_v2 = ServiceReplyV1 {
        schema_version: 2,
        correlation: req.correlation,
        result: good_result.clone(),
    };
    assert_eq!(
        d.session
            .feed(reply_event(pending_c, bad_v2))
            .unwrap_err()
            .code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut wrong_q = req.correlation;
    wrong_q.service_request_id = 99;
    assert_eq!(
        d.session
            .feed(reply_event(
                pending_c,
                ServiceReplyV1 {
                    schema_version: 1,
                    correlation: wrong_q,
                    result: good_result.clone(),
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut wrong_s = req.correlation;
    wrong_s.session_id = 99;
    assert_eq!(
        d.session
            .feed(reply_event(
                pending_c,
                ServiceReplyV1 {
                    schema_version: 1,
                    correlation: wrong_s,
                    result: good_result.clone(),
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut stale_rev = req.correlation;
    stale_rev.base_revision = REV - 1;
    assert_eq!(
        d.session
            .feed(reply_event(
                pending_c,
                ServiceReplyV1 {
                    schema_version: 1,
                    correlation: stale_rev,
                    result: good_result.clone(),
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    let mut wrong_kind = req.correlation;
    wrong_kind.kind = FamilyServiceKindV1::ResolveCurveFrame;
    assert_eq!(
        d.session
            .feed(reply_event(
                pending_c,
                ServiceReplyV1 {
                    schema_version: 1,
                    correlation: wrong_kind,
                    result: good_result.clone(),
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Corrected version-1 reply at same next request ID succeeds once.
    let valid_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: req.correlation,
        result: good_result,
    };
    valid_reply.validate().expect("valid service reply");
    let ready_step = d.reply(valid_reply.clone());
    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(plan.schema_version, 1);
    plan.validate().expect("valid plan");

    // Mutating cloned plan schema_version to 2 makes PlanV1::validate return UnsupportedVersion.
    let mut bad_plan = plan.clone();
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Duplicate reply after close returns AlreadyComplete and cannot emit a second plan.
    assert!(d.session.is_closed());
    assert_eq!(
        d.try_reply(valid_reply).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn resource_bounds_exact_admission_and_plus_one_rejection() {
    // 1. Text boundary: 16,384 admitted (returns retryable unknown option), 16,385 LimitExceeded.
    let mut d = Driver::default_new();
    let max_text = "a".repeat(MAX_TEXT_BYTES_V1);
    let ok_step = d.parsed(ParsedInputV1::Text(max_text));
    assert_eq!(await_diag(&ok_step).1.code, ErrorCodeV1::UnsupportedRoute);

    let over_text = "a".repeat(MAX_TEXT_BYTES_V1 + 1);
    let over_err = d
        .try_parsed(ParsedInputV1::Text(over_text))
        .expect_err("16,385 byte text rejected");
    assert_eq!(over_err.code, ErrorCodeV1::LimitExceeded);

    // 2. Operand record boundary in InputV1: 65,536 admitted, 65,537 LimitExceeded.
    let mut exact_inp = default_input(SESSION + 10, 1, REV);
    exact_inp.operands = vec![op(1, 1); MAX_RECORDS_V1];
    assert!(Session::begin(exact_inp).is_ok());

    let mut over_inp = default_input(SESSION + 11, 1, REV);
    over_inp.operands = vec![op(1, 1); MAX_RECORDS_V1 + 1];
    assert_eq!(
        Session::begin(over_inp).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Nested component records count toward the 65,536 total record budget.
    let comp = ComponentRefV1 {
        owner_id: [1; 16],
        kind: ComponentKindV1::Edge,
        occurrence: 0,
        revision: 1,
    };
    let mut nested_over = default_input(SESSION + 12, 1, REV);
    nested_over.operands = vec![
        OperandRefV1 {
            object_id: [1; 16],
            revision: 1,
            component: Some(comp),
        };
        (MAX_RECORDS_V1 / 2) + 1
    ];
    assert_eq!(
        Session::begin(nested_over).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // 3. FitPoints record boundary: 65,536 admitted (in envelope check), 65,537 LimitExceeded.
    let (mut dfp, _) = Driver::begin(mode_input(ConstructionModeV1::FitPoints));
    let mut circle_pts = Vec::with_capacity(MAX_RECORDS_V1);
    for i in 0..MAX_RECORDS_V1 {
        let angle = (i as f64) * (2.0 * std::f64::consts::PI / (MAX_RECORDS_V1 as f64));
        circle_pts.push([angle.dcos(), angle.dsin(), 0.0]);
    }
    let fit_ok = dfp.parsed(ParsedInputV1::FitPoints(circle_pts.clone()));
    assert_eq!(await_prompt(&fit_ok), FamilyPromptV1::Height);

    let (mut dfp_over, _) = Driver::begin(mode_input(ConstructionModeV1::FitPoints));
    circle_pts.push([1.0, 0.0, 0.0]);
    assert_eq!(
        dfp_over
            .try_parsed(ParsedInputV1::FitPoints(circle_pts))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 4. ExactRefV1 payload boundary: 33,554,432 admitted, 33,554,433 LimitExceeded.
    let exact_ref_ok = ExactRefV1 {
        token: vec![1u8; MAX_PAYLOAD_BYTES_V1],
        geometry_kind: GeometryKindV1::Solid,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    };
    assert!(exact_ref_ok.validate().is_ok());

    let exact_ref_over = ExactRefV1 {
        token: vec![1u8; MAX_PAYLOAD_BYTES_V1 + 1],
        geometry_kind: GeometryKindV1::Solid,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    };
    assert_eq!(
        exact_ref_over.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn cancellation_works_at_input_and_await_service_stages() {
    let mut d1 = Driver::default_new();
    let s1 = d1.parsed(ParsedInputV1::Cancel);
    assert_eq!(s1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());
    assert_eq!(
        d1.try_parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    let mut d2 = Driver::default_new();
    d2.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d2.parsed(ParsedInputV1::Radius(2.0));
    await_service(&d2.parsed(ParsedInputV1::Height(3.0)));
    let s2 = d2.parsed(ParsedInputV1::Cancel);
    assert_eq!(s2.outcome, StepOutcomeV1::Cancelled);
    assert!(d2.session.pending_service().is_none());
    assert!(d2.session.is_closed());
}

#[test]
fn plan_validation_named_refusals_and_begin_validation_controls() {
    // PlanV1::validate rejects consume_ids, zero height, zero radius, NaN, and wrong history intent.
    let mut d = Driver::default_new();
    d.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d.parsed(ParsedInputV1::Radius(2.0));
    let req = await_service(&d.parsed(ParsedInputV1::Height(3.0)));
    let base_plan = d.resolve_cone_from_request(&req);

    let mut bad_consume = base_plan.clone();
    bad_consume.consume_ids.push([5; 16]);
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

    let mut zero_h_plan = base_plan.clone();
    let FamilyPlanV1::Cone { height, .. } = &mut zero_h_plan.family;
    *height = 0.0;
    assert_eq!(
        zero_h_plan.validate().unwrap_err().code,
        ErrorCodeV1::NonPositiveHeight
    );

    let mut zero_r_plan = base_plan.clone();
    let FamilyPlanV1::Cone { radius, .. } = &mut zero_r_plan.family;
    *radius = 0.0;
    assert_eq!(
        zero_r_plan.validate().unwrap_err().code,
        ErrorCodeV1::NonPositiveRadius
    );

    let mut nan_plan = base_plan;
    let FamilyPlanV1::Cone { radius, .. } = &mut nan_plan.family;
    *radius = f64::NAN;
    assert_eq!(
        nan_plan.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    // Retryable NamedRefusal returns session to prompt; terminal NamedRefusal closes session.
    let mut dr = Driver::default_new();
    dr.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    dr.parsed(ParsedInputV1::Radius(2.0));
    let req_r = await_service(&dr.parsed(ParsedInputV1::Height(3.0)));
    let retry_step = dr.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: req_r.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                None,
                FamilyFieldV1::ServiceReply,
                "Cone: temporary service decline",
                true,
            ),
        }),
    });
    let (err_r, term_r) = refusal_of(&retry_step);
    assert_eq!(err_r.code, ErrorCodeV1::UnsupportedRoute);
    assert!(!term_r);
    assert!(!dr.session.is_closed());
    let req_r2 = await_service(&dr.parsed(ParsedInputV1::Height(4.0)));
    assert_eq!(req_r2.correlation.service_request_id, 2);

    let term_step = dr.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: req_r2.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                None,
                FamilyFieldV1::ServiceReply,
                "Cone: terminal service refusal",
                false,
            ),
        }),
    });
    assert!(refusal_of(&term_step).1);
    assert!(dr.session.is_closed());

    // Begin validation: nil session/doc, request_id != 1, mismatched frame, non-positive defaults.
    let mut nil_sess = default_input(0, 1, REV);
    assert_eq!(
        Session::begin(nil_sess.clone()).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    nil_sess.correlation.session_id = SESSION;
    nil_sess.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(nil_sess).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(
        Session::begin(default_input(SESSION, 2, REV))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    let mut mismatched_frame = default_input(SESSION, 1, REV);
    mismatched_frame.frame = Some(CPlaneFrameV1 {
        origin: [1.0, 0.0, 0.0],
        ..CPlaneFrameV1::WORLD_TOP
    });
    assert_eq!(
        Session::begin(mismatched_frame).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut bad_def_r = default_input(SESSION, 1, REV);
    bad_def_r.family.defaults.radius = 0.0;
    assert_eq!(
        Session::begin(bad_def_r).unwrap_err().code,
        ErrorCodeV1::NonPositiveRadius
    );
    let mut bad_def_h = default_input(SESSION, 1, REV);
    bad_def_h.family.defaults.height = -5.0;
    assert_eq!(
        Session::begin(bad_def_h).unwrap_err().code,
        ErrorCodeV1::NonPositiveHeight
    );

    // Direct CurveFacts with AroundCurve preselection and collinear FitPoints retry.
    let curve_op = op(7, 2);
    let mut ac_inp = mode_input(ConstructionModeV1::AroundCurve);
    ac_inp.operands = vec![curve_op];
    let (mut dac, begin_ac) = Driver::begin(ac_inp);
    assert_eq!(await_prompt(&begin_ac), FamilyPromptV1::AroundCurvePoint);
    let facts = CurveFrameFactsV1 {
        curve: curve_op,
        point: [0.0, 0.0, 0.0],
        tangent: [0.0, 0.0, 1.0],
    };
    assert_eq!(
        await_prompt(&dac.parsed(ParsedInputV1::CurveFacts(facts))),
        FamilyPromptV1::Size(SizeModeV1::Radius)
    );
    dac.parsed(ParsedInputV1::Radius(1.5));
    let req_ac = await_service(&dac.parsed(ParsedInputV1::Height(2.5)));
    assert_eq!(
        dac.resolve_cone_from_request(&req_ac).expected_operands,
        vec![curve_op]
    );

    let (mut dfp, _) = Driver::begin(mode_input(ConstructionModeV1::FitPoints));
    let collinear = dfp.parsed(ParsedInputV1::FitPoints(vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
    ]));
    assert_eq!(
        await_diag(&collinear).1.code,
        ErrorCodeV1::NonPositiveRadius
    );
}

#[test]
fn review_fixes_and_cplane_basis_controls() {
    // 1. ServiceReplyV1::validate rejects mismatched payload kind while keeping NamedRefusal valid.
    let bad_kind_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: ServiceCorrelationV1 {
            session_id: SESSION,
            service_request_id: 1,
            document_id: DOC,
            base_revision: REV,
            kind: FamilyServiceKindV1::ResolveCurveFrame,
        },
        result: FamilyServiceResultV1::ConeResolved {
            frame: CPlaneFrameV1::WORLD_TOP,
            radius: 2.0,
            height: 3.0,
        },
    };
    assert_eq!(
        bad_kind_reply.validate().unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    let valid_refusal_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: ServiceCorrelationV1 {
            session_id: SESSION,
            service_request_id: 1,
            document_id: DOC,
            base_revision: REV,
            kind: FamilyServiceKindV1::ResolveCurveFrame,
        },
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                None,
                FamilyFieldV1::ServiceReply,
                "Cone: refused",
                false,
            ),
        }),
    };
    assert!(valid_refusal_reply.validate().is_ok());

    // 2. FitPoints buffers individual picks until Enter, and clears failed Select dependencies.
    let mut dfp_inp = mode_input(ConstructionModeV1::FitPoints);
    let pre_op = op(31, 4);
    dfp_inp.operands = vec![pre_op];
    let (mut dfp, _) = Driver::begin(dfp_inp);
    // Enter with preselection issues ResolveFitPoints.
    let req_pre = await_service(&dfp.parsed(ParsedInputV1::Enter));
    assert_eq!(
        req_pre.correlation.kind,
        FamilyServiceKindV1::ResolveFitPoints
    );
    // Retryable refusal returns to FitPointsSelect.
    let ref_step = dfp.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: req_pre.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                None,
                FamilyFieldV1::Operand,
                "Cone: retry with points",
                true,
            ),
        }),
    });
    assert!(!refusal_of(&ref_step).1);
    // Individual points stay at FitPointsSelect until Enter confirms all 4 points.
    assert_eq!(
        await_prompt(&dfp.parsed(ParsedInputV1::Point([1.0, 0.0, 0.0]))),
        FamilyPromptV1::FitPointsSelect
    );
    assert_eq!(
        await_prompt(&dfp.parsed(ParsedInputV1::Point([0.0, 1.0, 0.0]))),
        FamilyPromptV1::FitPointsSelect
    );
    assert_eq!(
        await_prompt(&dfp.parsed(ParsedInputV1::Point([-1.0, 0.0, 0.0]))),
        FamilyPromptV1::FitPointsSelect
    );
    assert_eq!(
        await_prompt(&dfp.parsed(ParsedInputV1::Point([0.0, -1.0, 0.0]))),
        FamilyPromptV1::FitPointsSelect
    );
    assert_eq!(
        await_prompt(&dfp.parsed(ParsedInputV1::Enter)),
        FamilyPromptV1::Height
    );
    let cone_req = await_service(&dfp.parsed(ParsedInputV1::Height(5.0)));
    let fp_plan = dfp.resolve_cone_from_request(&cone_req);
    assert!(
        fp_plan.expected_operands.is_empty(),
        "coordinate fit must not retain failed object dependency"
    );

    // 3. AroundCurve keeps prompt open for radius <= 1e-12 and accepts Enter in Diameter mode.
    let curve_op = op(8, 1);
    let mut ac_inp = mode_input(ConstructionModeV1::AroundCurve);
    ac_inp.operands = vec![curve_op];
    let (mut dac, _) = Driver::begin(ac_inp);
    dac.parsed(ParsedInputV1::CurveFacts(CurveFrameFactsV1 {
        curve: curve_op,
        point: [0.0, 0.0, 0.0],
        tangent: [0.0, 1.0, 0.0],
    }));
    let tiny = dac.parsed(ParsedInputV1::Radius(1e-13));
    assert_eq!(await_diag(&tiny).1.code, ErrorCodeV1::NonPositiveRadius);
    assert!(!dac.session.is_closed());
    dac.parsed(ParsedInputV1::SizeMode(SizeModeV1::Diameter));
    // Enter at AroundCurve Diameter uses sticky_radius (1.0) as diameter -> radius 0.5.
    assert_eq!(
        await_prompt(&dac.parsed(ParsedInputV1::Enter)),
        FamilyPromptV1::Height
    );
    let ac_req = await_service(&dac.parsed(ParsedInputV1::Height(3.0)));
    match &ac_req.request {
        FamilyServiceRequestV1::ResolveConeFrame { radius_intent, .. } => {
            assert!((*radius_intent - 0.5).abs() < 1e-12);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // 4. Vertical keeps prompt open on Enter, keeps raw locked quantity across Diameter switch,
    // and keeps base circle parallel to active CPlane (accepting [0,0,5] pick on World Top).
    let (mut dv, _) = Driver::begin(mode_input(ConstructionModeV1::Vertical));
    dv.parsed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    dv.parsed(ParsedInputV1::Scalar(4.0));
    assert_eq!(
        await_prompt(&dv.parsed(ParsedInputV1::Enter)),
        FamilyPromptV1::VerticalRadius(SizeModeV1::Radius)
    );
    dv.parsed(ParsedInputV1::SizeMode(SizeModeV1::Diameter));
    assert_eq!(
        await_prompt(&dv.parsed(ParsedInputV1::Point([5.0, 0.0, 0.0]))),
        FamilyPromptV1::Height
    );
    let v_req = await_service(&dv.parsed(ParsedInputV1::Height(3.0)));
    match &v_req.request {
        FamilyServiceRequestV1::ResolveConeFrame {
            cplane,
            radius_intent,
            ..
        } => {
            assert_eq!(*cplane, CPlaneFrameV1::WORLD_TOP);
            assert!((*radius_intent - 2.0).abs() < 1e-12);
        }
        other => panic!("unexpected request: {other:?}"),
    }
    let v_plan = dv.resolve_cone_from_request(&v_req);
    match v_plan.family {
        FamilyPlanV1::Cone { frame, radius, .. } => {
            assert_eq!(frame.z_axis, [0.0, 0.0, 1.0]);
            assert!((radius - 2.0).abs() < 1e-12);
        }
    }

    // Unlocked Vertical pick along CPlane +Z ([0,0,5]) gives radius 5.
    let (mut dv_z, _) = Driver::begin(mode_input(ConstructionModeV1::Vertical));
    dv_z.parsed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    assert_eq!(
        await_prompt(&dv_z.parsed(ParsedInputV1::Point([0.0, 0.0, 5.0]))),
        FamilyPromptV1::Height
    );
    let vz_req = await_service(&dv_z.parsed(ParsedInputV1::Height(2.0)));
    match &vz_req.request {
        FamilyServiceRequestV1::ResolveConeFrame { radius_intent, .. } => {
            assert!((*radius_intent - 5.0).abs() < 1e-12);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // 5. Default retains raw entered quantity across Diameter switch at End of cone prompt.
    let mut d_recompute = Driver::default_new();
    d_recompute.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d_recompute.parsed(ParsedInputV1::Scalar(4.0));
    d_recompute.parsed(ParsedInputV1::SizeMode(SizeModeV1::Diameter));
    let req_rec = await_service(&d_recompute.parsed(ParsedInputV1::Height(3.0)));
    match &req_rec.request {
        FamilyServiceRequestV1::ResolveConeFrame { radius_intent, .. } => {
            assert!((*radius_intent - 2.0).abs() < 1e-12);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // 6. Linearly dependent CPlane axes rejected; Front CPlane carried into ResolveConeFrame.
    let mut bad_basis = default_input(SESSION + 30, 1, REV);
    bad_basis.family.cplane = CPlaneFrameV1 {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [1.0, 0.0, 0.0],
        z_axis: [1.0, 0.0, 0.0],
    };
    assert_eq!(
        Session::begin(bad_basis).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let front_cplane = CPlaneFrameV1 {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 0.0, 1.0],
        z_axis: [0.0, -1.0, 0.0],
    };
    let mut front_inp = default_input(SESSION + 31, 1, REV);
    front_inp.family.cplane = front_cplane;
    let (mut d_front, _) = Driver::begin(front_inp);
    d_front.parsed(ParsedInputV1::BaseCenter([1.0, 2.0, 3.0]));
    d_front.parsed(ParsedInputV1::Radius(2.0));
    let front_req = await_service(&d_front.parsed(ParsedInputV1::Height(3.0)));
    match &front_req.request {
        FamilyServiceRequestV1::ResolveConeFrame { cplane, .. } => {
            assert_eq!(*cplane, front_cplane);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // 7. Conflicting revisions rejected on FitPoints Select; matching revision components allowed.
    let (mut d_rev, _) = Driver::begin(mode_input(ConstructionModeV1::FitPoints));
    let err_rev = d_rev
        .try_parsed(ParsedInputV1::Select(vec![op(44, 1), op(44, 2)]))
        .expect_err("conflicting revisions in Select rejected");
    assert_eq!(err_rev.code, ErrorCodeV1::StaleRevision);

    let edge0 = OperandRefV1 {
        object_id: [44; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [44; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 1,
        }),
    };
    let edge1 = OperandRefV1 {
        object_id: [44; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [44; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 1,
            revision: 1,
        }),
    };
    assert!(d_rev
        .try_parsed(ParsedInputV1::Select(vec![edge0, edge1]))
        .is_ok());

    // 8. ConeResolved dimension/origin substitution is rejected with ReplyMismatch; corrected succeeds.
    let mut d_sub = Driver::default_new();
    d_sub.parsed(ParsedInputV1::BaseCenter([1.0, 2.0, 3.0]));
    d_sub.parsed(ParsedInputV1::Radius(2.0));
    let req_sub = await_service(&d_sub.parsed(ParsedInputV1::Height(3.0)));
    let bad_dims = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: req_sub.correlation,
        result: FamilyServiceResultV1::ConeResolved {
            frame: CPlaneFrameV1 {
                origin: [1.0, 2.0, 3.0],
                ..CPlaneFrameV1::WORLD_TOP
            },
            radius: 9.0,
            height: 8.0,
        },
    };
    assert_eq!(
        d_sub.try_reply(bad_dims).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    let bad_origin = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: req_sub.correlation,
        result: FamilyServiceResultV1::ConeResolved {
            frame: CPlaneFrameV1::WORLD_TOP,
            radius: 2.0,
            height: 3.0,
        },
    };
    assert_eq!(
        d_sub.try_reply(bad_origin).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert!(!d_sub.session.is_closed());
    d_sub.resolve_cone_from_request(&req_sub);
    assert!(d_sub.session.is_closed());

    // 9. Subnormal Default radius underflow on Diameter switch keeps size_mode and resolved radius.
    let mut d_subnorm = Driver::default_new();
    d_subnorm.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    let tiny = f64::from_bits(1);
    d_subnorm.parsed(ParsedInputV1::Radius(tiny));
    let step_under = d_subnorm.parsed(ParsedInputV1::SizeMode(SizeModeV1::Diameter));
    assert_eq!(
        await_diag(&step_under).1.code,
        ErrorCodeV1::NonPositiveRadius
    );
    assert_eq!(d_subnorm.session.size_mode(), SizeModeV1::Radius);
    let req_under = await_service(&d_subnorm.parsed(ParsedInputV1::Height(1.0)));
    match &req_under.request {
        FamilyServiceRequestV1::ResolveConeFrame { radius_intent, .. } => {
            assert_eq!(*radius_intent, tiny);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    // 10. Scaled hypot distance avoids underflow on [0, 0, 1e-170] and extreme AroundCurve tangent.
    let mut d_tiny_h = Driver::default_new();
    d_tiny_h.parsed(ParsedInputV1::BaseCenter([0.0, 0.0, 0.0]));
    d_tiny_h.parsed(ParsedInputV1::Radius(2.0));
    let req_tiny_h = await_service(&d_tiny_h.parsed(ParsedInputV1::Point([0.0, 0.0, 1e-170])));
    match &req_tiny_h.request {
        FamilyServiceRequestV1::ResolveConeFrame { height_intent, .. } => {
            assert!((*height_intent - 1e-170).abs() <= 1e-180);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    let mut ac_big_tan = mode_input(ConstructionModeV1::AroundCurve);
    ac_big_tan.operands = vec![curve_op];
    let (mut dac_tan, _) = Driver::begin(ac_big_tan);
    dac_tan.parsed(ParsedInputV1::CurveFacts(CurveFrameFactsV1 {
        curve: curve_op,
        point: [0.0, 0.0, 0.0],
        tangent: [1e200, 0.0, 0.0],
    }));
    dac_tan.parsed(ParsedInputV1::Radius(2.0));
    let req_tan = await_service(&dac_tan.parsed(ParsedInputV1::Height(3.0)));
    assert!(dac_tan
        .resolve_cone_from_request(&req_tan)
        .validate()
        .is_ok());
}

#[test]
fn service_reply_validate_rejects_zero_and_negative_cone_radius() {
    for bad_radius in [0.0, -2.5] {
        let reply = ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION,
                service_request_id: 1,
                document_id: DOC,
                base_revision: REV,
                kind: FamilyServiceKindV1::ResolveConeFrame,
            },
            result: FamilyServiceResultV1::ConeResolved {
                frame: CPlaneFrameV1::WORLD_TOP,
                radius: bad_radius,
                height: 3.0,
            },
        };
        let err = reply
            .validate()
            .expect_err("zero or negative ConeResolved radius must be refused");
        assert_eq!(err.code, ErrorCodeV1::NonPositiveRadius);
        assert_eq!(err.field, FamilyFieldV1::Radius);
        assert!(!err.retryable);
    }
}
