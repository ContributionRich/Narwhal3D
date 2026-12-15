//! Plane V1 (#713) literal witnesses and contract controls.
//!
//! Expected values are literals derived from the Python `PlaneCmd`
//! source (prompts, refusal texts, the 2x3 area fixture), asserted
//! directly against session outcomes, never against a second planner.
use narwhal_command_core::other_commands::plane::v1::*;

const DOC: [u8; 16] = [17; 16];
const RECT_2X3: [Point3; 4] = [
    [0.0, 0.0, 0.0],
    [2.0, 0.0, 0.0],
    [2.0, 3.0, 0.0],
    [0.0, 3.0, 0.0],
];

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
        revision: 3,
        component: None,
    }
}

fn input(session_id: u64, construction: ConstructionMode) -> InputV1 {
    InputV1 {
        schema_version: 1,
        correlation: corr(session_id, 1),
        operands: Vec::new(),
        frame: Some(CPlaneFrameV1::WORLD_TOP),
        family: FamilyInputV1 {
            operation: FamilyOperationV1::Plane,
            cplane: None,
            construction,
            width_default_from_length: true,
        },
    }
}

struct Driver {
    session: Session,
    next: u64,
    session_id: u64,
}

impl Driver {
    fn begin(session_id: u64, construction: ConstructionMode) -> (Self, StepV1) {
        let (session, step) = Session::begin(input(session_id, construction)).unwrap();
        (
            Self {
                session,
                next: 2,
                session_id,
            },
            step,
        )
    }

    fn corr(&self) -> CorrelationV1 {
        corr(self.session_id, self.next)
    }

    fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
        let result = self.session.feed(event);
        if result.is_ok() {
            self.next += 1;
        }
        result
    }

    fn parsed(&mut self, value: ParsedInputV1) -> StepV1 {
        let c = self.corr();
        let step = self
            .feed(EventV1 {
                schema_version: 1,
                correlation: c,
                value: EventValueV1::Parsed(value),
            })
            .unwrap();
        assert_eq!(step.schema_version, 1);
        assert_eq!(step.correlation, c);
        step
    }

    fn point(&mut self, p: Point3) -> StepV1 {
        self.parsed(ParsedInputV1::Point(p))
    }

    fn reply(&mut self, result: FamilyServiceResultV1) -> StepV1 {
        let pending = self
            .session
            .pending_service_request()
            .expect("a service request is outstanding")
            .clone();
        self.reply_with(pending.correlation, result)
    }

    fn reply_with(
        &mut self,
        service: ServiceCorrelationV1,
        result: FamilyServiceResultV1,
    ) -> StepV1 {
        let c = self.corr();
        let step = self
            .feed(EventV1 {
                schema_version: 1,
                correlation: c,
                value: EventValueV1::ServiceReply(ServiceReplyV1 {
                    schema_version: 1,
                    correlation: service,
                    result,
                }),
            })
            .unwrap();
        assert_eq!(step.schema_version, 1);
        step
    }
}

fn prompt_of(step: &StepV1) -> FamilyPromptV1 {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert!(actions.is_empty());
            let _ = diagnostic;
            *prompt
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn diagnostic_of(step: &StepV1) -> ErrorV1 {
    match &step.outcome {
        StepOutcomeV1::AwaitInput { diagnostic, .. } => {
            diagnostic.clone().expect("a diagnostic is present")
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn request_of(step: &StepV1) -> ServiceRequestV1 {
    match &step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, 1);
            request.clone()
        }
        other => panic!("expected AwaitService, got {other:?}"),
    }
}

fn plan_of(step: &StepV1) -> PlanV1 {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(plan.schema_version, 1);
            plan.clone()
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn resolved(corners: [Point3; 4]) -> FamilyServiceResultV1 {
    FamilyServiceResultV1::PlaneCornersResolved {
        corners,
        nonzero_area: true,
    }
}

fn refusal(diag: &str, retryable: bool) -> FamilyServiceResultV1 {
    FamilyServiceResultV1::NamedRefusal {
        error: ErrorV1 {
            schema_version: 1,
            code: ErrorCodeV1::UnsupportedRoute,
            correlation: None,
            field: FamilyFieldV1::General,
            diagnostic: diag.to_string(),
            retryable,
        },
    }
}

#[test]
fn prompt_labels_are_the_measured_python_prompts() {
    let expected = [
        (FamilyPromptV1::FirstCorner, "First corner of plane:"),
        (
            FamilyPromptV1::OtherCornerOrLength,
            "Other corner or length:",
        ),
        (FamilyPromptV1::Width, "Width. Press Enter to use length:"),
        (FamilyPromptV1::Corner1, "Corner 1:"),
        (FamilyPromptV1::Corner2, "Corner 2:"),
        (FamilyPromptV1::OppositeSide, "Opposite side:"),
        (FamilyPromptV1::VerticalStartOfEdge, "Start of edge:"),
        (FamilyPromptV1::VerticalEndOfEdge, "End of edge:"),
        (
            FamilyPromptV1::VerticalHeight,
            "Height. Press Enter to use width:",
        ),
        (FamilyPromptV1::VerticalChooseRectangle, "Choose rectangle:"),
    ];
    for (prompt, label) in expected {
        assert_eq!(prompt.label(), label);
    }
}

#[test]
fn default_corners_emit_planar_surface_not_a_curve() {
    let (mut d, begin) = Driver::begin(41, ConstructionMode::Default);
    assert_eq!(begin.schema_version, 1);
    assert_eq!(begin.correlation, corr(41, 1));
    assert_eq!(prompt_of(&begin), FamilyPromptV1::FirstCorner);

    let step = d.point([0.0, 0.0, 0.0]);
    assert_eq!(prompt_of(&step), FamilyPromptV1::OtherCornerOrLength);

    let step = d.point([2.0, 3.0, 0.0]);
    let request = request_of(&step);
    assert_eq!(request.correlation.session_id, 41);
    assert_eq!(request.correlation.service_request_id, 1);
    assert_eq!(request.correlation.document_id, DOC);
    assert_eq!(request.correlation.base_revision, 7);
    assert_eq!(
        request.correlation.kind,
        FamilyServiceKindV1::ResolvePlaneCorners
    );
    let FamilyServiceRequestV1::ResolvePlaneCorners {
        construction,
        points,
        typed_length,
        typed_width,
        cplane,
    } = &request.request;
    assert_eq!(*construction, ConstructionMode::Default);
    assert_eq!(points, &vec![[0.0, 0.0, 0.0], [2.0, 3.0, 0.0]]);
    assert_eq!(*typed_length, None);
    assert_eq!(*typed_width, None);
    assert_eq!(*cplane, Some(CPlaneFrameV1::WORLD_TOP));

    let step = d.reply(resolved(RECT_2X3));
    let plan = plan_of(&step);
    assert_eq!(plan.correlation.session_id, 41);
    assert_eq!(plan.correlation.document_id, DOC);
    assert_eq!(plan.correlation.document_revision, 7);
    assert!(plan.expected_operands.is_empty());
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    let FamilyPlanV1::PlaneSurface { corners, producer } = &plan.family;
    assert_eq!(*corners, RECT_2X3);
    // The 2x3 fixture: one planar face of area 6, tagged surface, never curve.
    assert_eq!(*producer, PlaneProducerV1::ExactPlanarFace);
    assert_ne!(*producer, PlaneProducerV1::RectangleCurve);
    plan.validate().unwrap();
    assert!(d.session.is_closed());

    // A closed session is checked first and never re-emits Ready.
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, d.next),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn typed_length_then_width_enter_keeps_width_two() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    let step = d.parsed(ParsedInputV1::Plane(
        PlaneParsedInputV1::OtherCornerOrLength(OtherCornerOrLengthV1::Length(2.0)),
    ));
    assert_eq!(prompt_of(&step), FamilyPromptV1::Width);

    let step = d.parsed(ParsedInputV1::Enter);
    let request = request_of(&step);
    let FamilyServiceRequestV1::ResolvePlaneCorners {
        points,
        typed_length,
        typed_width,
        ..
    } = &request.request;
    assert_eq!(points, &vec![[0.0, 0.0, 0.0]]);
    assert_eq!(*typed_length, Some(2.0));
    assert_eq!(*typed_width, Some(2.0));

    let plan = plan_of(&d.reply(resolved([
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [2.0, 2.0, 0.0],
        [0.0, 2.0, 0.0],
    ])));
    plan.validate().unwrap();
    let FamilyPlanV1::PlaneSurface { producer, .. } = &plan.family;
    assert_eq!(*producer, PlaneProducerV1::ExactPlanarFace);
}

#[test]
fn typed_length_then_typed_width_and_whitespace_enter() {
    // Typed width branch.
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    let step = d.parsed(ParsedInputV1::Scalar(2.0));
    assert_eq!(prompt_of(&step), FamilyPromptV1::Width);
    let step = d.parsed(ParsedInputV1::Scalar(3.0));
    let FamilyServiceRequestV1::ResolvePlaneCorners {
        typed_length,
        typed_width,
        ..
    } = &request_of(&step).request;
    assert_eq!(*typed_length, Some(2.0));
    assert_eq!(*typed_width, Some(3.0));
    let plan = plan_of(&d.reply(resolved(RECT_2X3)));
    plan.validate().unwrap();

    // Whitespace text is Enter (measured protocol rule).
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    d.parsed(ParsedInputV1::Scalar(2.0));
    let step = d.parsed(ParsedInputV1::Text("  ".into()));
    let FamilyServiceRequestV1::ResolvePlaneCorners { typed_width, .. } =
        &request_of(&step).request;
    assert_eq!(*typed_width, Some(2.0));
}

#[test]
fn width_enter_disabled_retries_at_width() {
    let (session, _) = Session::begin(InputV1 {
        family: FamilyInputV1 {
            width_default_from_length: false,
            ..input(41, ConstructionMode::Default).family
        },
        ..input(41, ConstructionMode::Default)
    })
    .unwrap();
    let mut d = Driver {
        session,
        next: 2,
        session_id: 41,
    };
    d.point([0.0, 0.0, 0.0]);
    d.parsed(ParsedInputV1::Scalar(2.0));
    let step = d.parsed(ParsedInputV1::Enter);
    assert_eq!(prompt_of(&step), FamilyPromptV1::Width);
    let diag = diagnostic_of(&step);
    assert_eq!(diag.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(diag.field, FamilyFieldV1::WidthDefaultFromLength);
    assert!(diag.retryable);
    let step = d.parsed(ParsedInputV1::Scalar(3.0));
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
}

#[test]
fn zero_length_and_zero_width_retry_at_their_prompts() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    let step = d.parsed(ParsedInputV1::Scalar(0.0));
    assert_eq!(prompt_of(&step), FamilyPromptV1::OtherCornerOrLength);
    let diag = diagnostic_of(&step);
    assert_eq!(diag.code, ErrorCodeV1::ZeroArea);
    assert_eq!(diag.field, FamilyFieldV1::TypedLength);
    assert_eq!(diag.diagnostic, "Plane: the length must not be zero");
    assert!(diag.retryable);

    d.parsed(ParsedInputV1::Scalar(2.0));
    let step = d.parsed(ParsedInputV1::Scalar(0.0));
    assert_eq!(prompt_of(&step), FamilyPromptV1::Width);
    let diag = diagnostic_of(&step);
    assert_eq!(diag.code, ErrorCodeV1::ZeroArea);
    assert_eq!(diag.diagnostic, "Plane: the width must not be zero");
    // The corrected answer still completes.
    let step = d.parsed(ParsedInputV1::Enter);
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
}

#[test]
fn zero_area_corners_refuse_without_a_service_request() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    let step = d.point([2.0, 0.0, 0.0]);
    let StepOutcomeV1::Refused { error, terminal } = &step.outcome else {
        panic!("expected Refused, got {:?}", step.outcome);
    };
    assert_eq!(error.code, ErrorCodeV1::ZeroArea);
    assert_eq!(
        error.diagnostic,
        "Plane: the two corners must differ in both directions -- that rectangle would have no area"
    );
    assert!(*terminal);
    assert!(d.session.pending_service_request().is_none());
    assert!(d.session.is_closed());
}

#[test]
fn three_point_branch_has_three_answers_and_its_own_tag() {
    let (mut d, begin) = Driver::begin(41, ConstructionMode::ThreePoint);
    assert_eq!(prompt_of(&begin), FamilyPromptV1::Corner1);
    assert_eq!(
        prompt_of(&d.point([0.0, 0.0, 0.0])),
        FamilyPromptV1::Corner2
    );
    assert_eq!(
        prompt_of(&d.point([2.0, 0.0, 0.0])),
        FamilyPromptV1::OppositeSide
    );
    let step = d.point([0.0, 3.0, 0.0]);
    let FamilyServiceRequestV1::ResolvePlaneCorners {
        construction,
        points,
        typed_length,
        typed_width,
        ..
    } = &request_of(&step).request;
    assert_eq!(*construction, ConstructionMode::ThreePoint);
    assert_ne!(*construction, ConstructionMode::Default);
    assert_eq!(
        points,
        &vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 3.0, 0.0]]
    );
    assert_eq!(*typed_length, None);
    assert_eq!(*typed_width, None);
    let plan = plan_of(&d.reply(resolved(RECT_2X3)));
    plan.validate().unwrap();
}

#[test]
fn vertical_branch_enter_uses_the_edge_width() {
    let (mut d, begin) = Driver::begin(41, ConstructionMode::Vertical);
    assert_eq!(prompt_of(&begin), FamilyPromptV1::VerticalStartOfEdge);
    assert_eq!(
        prompt_of(&d.point([0.0, 0.0, 0.0])),
        FamilyPromptV1::VerticalEndOfEdge
    );
    assert_eq!(
        prompt_of(&d.point([2.0, 0.0, 0.0])),
        FamilyPromptV1::VerticalHeight
    );
    assert_eq!(
        prompt_of(&d.parsed(ParsedInputV1::Enter)),
        FamilyPromptV1::VerticalChooseRectangle
    );
    let step = d.point([1.0, 0.0, 5.0]);
    let FamilyServiceRequestV1::ResolvePlaneCorners {
        construction,
        points,
        typed_length,
        typed_width,
        ..
    } = &request_of(&step).request;
    assert_eq!(*construction, ConstructionMode::Vertical);
    assert_eq!(
        points,
        &vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [1.0, 0.0, 5.0]]
    );
    assert_eq!(*typed_length, None);
    // Enter at Height used the edge length 2 as the height.
    assert_eq!(*typed_width, Some(2.0));
    let plan = plan_of(&d.reply(resolved([
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [2.0, 0.0, 2.0],
        [0.0, 0.0, 2.0],
    ])));
    plan.validate().unwrap();
}

#[test]
fn vertical_typed_height_rides_in_typed_width() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Vertical);
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 0.0, 0.0]);
    d.parsed(ParsedInputV1::Plane(PlaneParsedInputV1::WidthOrEnter(
        WidthOrEnterV1::Scalar(3.0),
    )));
    let step = d.point([0.0, 0.0, -4.0]);
    let FamilyServiceRequestV1::ResolvePlaneCorners { typed_width, .. } =
        &request_of(&step).request;
    assert_eq!(*typed_width, Some(3.0));
}

#[test]
fn unsupported_constructions_refuse_by_name_without_closing() {
    for mode in [
        ConstructionMode::EdgeMidpoint,
        ConstructionMode::Center,
        ConstructionMode::AroundCurve,
    ] {
        let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
        let step = d.parsed(ParsedInputV1::Plane(PlaneParsedInputV1::ConstructionMode(
            mode,
        )));
        let StepOutcomeV1::Refused { error, terminal } = &step.outcome else {
            panic!("expected Refused for {mode:?}, got {:?}", step.outcome);
        };
        assert_eq!(error.code, ErrorCodeV1::UnsupportedConstruction);
        assert_eq!(
            error.diagnostic,
            format!("Plane: the {} option is not implemented yet", mode.name())
        );
        assert!(!terminal);
        assert!(!d.session.is_closed());
        // Still at the first prompt: a point advances normally.
        let step = d.point([0.0, 0.0, 0.0]);
        assert_eq!(prompt_of(&step), FamilyPromptV1::OtherCornerOrLength);
    }
    // Begin with an unsupported construction constructs no session.
    let err = Session::begin(input(41, ConstructionMode::EdgeMidpoint)).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedConstruction);
    assert_eq!(err.schema_version, 1);
}

#[test]
fn construction_switch_is_only_before_the_first_point() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    let step = d.parsed(ParsedInputV1::Plane(PlaneParsedInputV1::ConstructionMode(
        ConstructionMode::ThreePoint,
    )));
    assert_eq!(prompt_of(&step), FamilyPromptV1::Corner1);
    assert_eq!(d.session.construction(), ConstructionMode::ThreePoint);

    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    let step = d.parsed(ParsedInputV1::Plane(PlaneParsedInputV1::ConstructionMode(
        ConstructionMode::Vertical,
    )));
    let StepOutcomeV1::Refused { error, terminal } = &step.outcome else {
        panic!("expected Refused, got {:?}", step.outcome);
    };
    assert_eq!(
        error.diagnostic,
        "Plane: Vertical is chosen before the first point"
    );
    assert!(!terminal);
    assert!(!d.session.is_closed());

    // A bare mode name as text takes the same rule.
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    let step = d.parsed(ParsedInputV1::Text("3Point".into()));
    assert_eq!(prompt_of(&step), FamilyPromptV1::Corner1);
}

#[test]
fn cancellation_closes_from_input_and_from_service_wait() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    let step = d.parsed(ParsedInputV1::Cancel);
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(d.session.is_closed());

    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 3.0, 0.0]);
    assert!(d.session.pending_service_request().is_some());
    let step = d.parsed(ParsedInputV1::Cancel);
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(d.session.pending_service_request().is_none());
    assert!(d.session.is_closed());

    // Enter on a fixed step with no default also cancels.
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    let step = d.parsed(ParsedInputV1::Enter);
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
}

#[test]
fn invalid_input_retries_at_the_current_prompt() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    let step = d.parsed(ParsedInputV1::Scalar(5.0));
    assert_eq!(prompt_of(&step), FamilyPromptV1::FirstCorner);
    let diag = diagnostic_of(&step);
    assert_eq!(diag.code, ErrorCodeV1::UnsupportedRoute);
    assert!(diag.retryable);

    let step = d.parsed(ParsedInputV1::Select(vec![operand()]));
    assert_eq!(prompt_of(&step), FamilyPromptV1::FirstCorner);
    assert_eq!(diagnostic_of(&step).field, FamilyFieldV1::Operands);

    let step = d.parsed(ParsedInputV1::Text("nonsense".into()));
    assert_eq!(diagnostic_of(&step).code, ErrorCodeV1::UnsupportedRoute);

    let step = d.point([0.0, 0.0, 0.0]);
    assert_eq!(prompt_of(&step), FamilyPromptV1::OtherCornerOrLength);
}

#[test]
fn independent_sessions_do_not_share_answers_or_replies() {
    let (mut a, _) = Driver::begin(41, ConstructionMode::Default);
    let (mut b, _) = Driver::begin(42, ConstructionMode::Default);
    a.point([0.0, 0.0, 0.0]);
    b.point([0.0, 0.0, 0.0]);
    // A takes the typed-length branch; B takes the corner branch.
    a.parsed(ParsedInputV1::Scalar(2.0));
    let pending_a = a.session.pending_service_request().cloned();
    assert!(pending_a.is_none(), "A is at Width, no request yet");
    let step_b = b.point([2.0, 3.0, 0.0]);
    let request_b = request_of(&step_b);
    assert_eq!(request_b.correlation.session_id, 42);

    let step_a = a.parsed(ParsedInputV1::Enter);
    let request_a = request_of(&step_a);
    assert_eq!(request_a.correlation.session_id, 41);
    // B's reply fed to A is a mismatch and leaves A intact.
    let before_a = a.session.clone();
    let err = a
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, a.next),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: request_b.correlation,
                result: resolved(RECT_2X3),
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(a.session, before_a);

    let plan_a = plan_of(&a.reply(resolved(RECT_2X3)));
    assert_eq!(plan_a.correlation.session_id, 41);
    let plan_b = plan_of(&b.reply(resolved(RECT_2X3)));
    assert_eq!(plan_b.correlation.session_id, 42);
}

#[test]
fn begin_version_and_identity_controls() {
    let mut bad = input(41, ConstructionMode::Default);
    bad.schema_version = 2;
    let err = Session::begin(bad).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);
    assert_eq!(err.schema_version, 1);

    let mut bad = input(41, ConstructionMode::Default);
    bad.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let bad = input(0, ConstructionMode::Default);
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad = input(41, ConstructionMode::Default);
    bad.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad = input(41, ConstructionMode::Default);
    bad.family.cplane = Some(CPlaneFrameV1 {
        origin: [1.0, 0.0, 0.0],
        ..CPlaneFrameV1::WORLD_TOP
    });
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad = input(41, ConstructionMode::Default);
    bad.frame = Some(CPlaneFrameV1 {
        x_axis: [f64::NAN, 0.0, 0.0],
        ..CPlaneFrameV1::WORLD_TOP
    });
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
}

#[test]
fn rejected_events_leave_state_and_watermark_unchanged() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    let before = d.session.clone();

    // Version 2 event.
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 2,
            correlation: corr(41, 2),
            value: EventValueV1::Parsed(ParsedInputV1::Point([0.0, 0.0, 0.0])),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);
    assert_eq!(d.session, before);

    // Wrong session, then wrong revision, then a skipped request id.
    for (c, code) in [
        (corr(99, 2), ErrorCodeV1::InvalidIdentity),
        (
            CorrelationV1 {
                document_revision: 8,
                ..corr(41, 2)
            },
            ErrorCodeV1::StaleRevision,
        ),
        (corr(41, 3), ErrorCodeV1::OutOfOrderRequest),
    ] {
        let err = d
            .session
            .feed(EventV1 {
                schema_version: 1,
                correlation: c,
                value: EventValueV1::Parsed(ParsedInputV1::Point([0.0, 0.0, 0.0])),
            })
            .unwrap_err();
        assert_eq!(err.code, code);
        assert_eq!(d.session, before);
    }

    // The corrected version-1 event at the same next request ID works.
    let step = d.point([0.0, 0.0, 0.0]);
    assert_eq!(prompt_of(&step), FamilyPromptV1::OtherCornerOrLength);

    // Replaying the accepted request is a duplicate.
    let before = d.session.clone();
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, 2),
            value: EventValueV1::Parsed(ParsedInputV1::Point([2.0, 3.0, 0.0])),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::DuplicateRequest);
    assert_eq!(d.session, before);
}

#[test]
fn unsolicited_service_reply_is_unexpected_and_does_not_advance() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    let before = d.session.clone();
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, 2),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: ServiceCorrelationV1 {
                    session_id: 41,
                    service_request_id: 1,
                    document_id: DOC,
                    base_revision: 7,
                    kind: FamilyServiceKindV1::ResolvePlaneCorners,
                },
                result: resolved(RECT_2X3),
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnexpectedService);
    assert_eq!(d.session, before);
    let step = d.point([0.0, 0.0, 0.0]);
    assert_eq!(prompt_of(&step), FamilyPromptV1::OtherCornerOrLength);
}

#[test]
fn pending_reply_controls_then_corrected_reply_succeeds_once() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 3.0, 0.0]);
    let pending = d.session.pending_service_request().unwrap().clone();
    let before = d.session.clone();

    // Reply version 2.
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, d.next),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 2,
                correlation: pending.correlation,
                result: resolved(RECT_2X3),
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);
    assert_eq!(d.session, before);

    // Wrong service request id, wrong session, wrong base revision.
    for (service, code) in [
        (
            ServiceCorrelationV1 {
                service_request_id: 99,
                ..pending.correlation
            },
            ErrorCodeV1::ReplyMismatch,
        ),
        (
            ServiceCorrelationV1 {
                session_id: 42,
                ..pending.correlation
            },
            ErrorCodeV1::ReplyMismatch,
        ),
        (
            ServiceCorrelationV1 {
                base_revision: 6,
                ..pending.correlation
            },
            ErrorCodeV1::StaleRevision,
        ),
        (
            ServiceCorrelationV1 {
                document_id: [3; 16],
                ..pending.correlation
            },
            ErrorCodeV1::ReplyMismatch,
        ),
    ] {
        let err = d
            .session
            .feed(EventV1 {
                schema_version: 1,
                correlation: corr(41, d.next),
                value: EventValueV1::ServiceReply(ServiceReplyV1 {
                    schema_version: 1,
                    correlation: service,
                    result: resolved(RECT_2X3),
                }),
            })
            .unwrap_err();
        assert_eq!(err.code, code);
        assert_eq!(d.session, before);
    }

    // Non-finite resolved corners are rejected before use.
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, d.next),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: pending.correlation,
                result: resolved([[f64::NAN, 0.0, 0.0]; 4]),
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(d.session, before);

    // The corrected reply succeeds exactly once.
    let step = d.reply_with(pending.correlation, resolved(RECT_2X3));
    let plan = plan_of(&step);
    plan.validate().unwrap();
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, d.next),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: pending.correlation,
                result: resolved(RECT_2X3),
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn zero_area_service_reply_refuses_terminally() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 3.0, 0.0]);
    let step = d.reply(FamilyServiceResultV1::PlaneCornersResolved {
        corners: RECT_2X3,
        nonzero_area: false,
    });
    let StepOutcomeV1::Refused { error, terminal } = &step.outcome else {
        panic!("expected Refused, got {:?}", step.outcome);
    };
    assert_eq!(error.code, ErrorCodeV1::ZeroArea);
    assert!(*terminal);
    assert!(d.session.is_closed());
}

#[test]
fn named_refusal_terminal_and_retryable_paths() {
    // Terminal service refusal closes the session with that error.
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 3.0, 0.0]);
    let step = d.reply(refusal("service unavailable", false));
    let StepOutcomeV1::Refused { error, terminal } = &step.outcome else {
        panic!("expected Refused, got {:?}", step.outcome);
    };
    assert_eq!(error.diagnostic, "service unavailable");
    assert!(*terminal);
    assert!(d.session.is_closed());

    // Retryable refusal returns to the final prompt with a fresh
    // service ID for the corrected answer.
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 3.0, 0.0]);
    let step = d.reply(refusal("try again", true));
    let StepOutcomeV1::Refused { terminal, .. } = &step.outcome else {
        panic!("expected Refused, got {:?}", step.outcome);
    };
    assert!(!terminal);
    assert!(!d.session.is_closed());
    let step = d.point([2.0, 4.0, 0.0]);
    let request = request_of(&step);
    assert_eq!(request.correlation.service_request_id, 2);
    let FamilyServiceRequestV1::ResolvePlaneCorners { points, .. } = &request.request;
    assert_eq!(points, &vec![[0.0, 0.0, 0.0], [2.0, 4.0, 0.0]]);
    let plan = plan_of(&d.reply(resolved(RECT_2X3)));
    plan.validate().unwrap();
}

#[test]
fn parsed_input_while_awaiting_service_is_rejected_without_advancing() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 3.0, 0.0]);
    let before = d.session.clone();
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, d.next),
            value: EventValueV1::Parsed(ParsedInputV1::Point([1.0, 1.0, 0.0])),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnexpectedService);
    assert_eq!(d.session, before);
    let plan = plan_of(&d.reply(resolved(RECT_2X3)));
    plan.validate().unwrap();
}

#[test]
fn text_and_record_bounds_at_the_exact_limit() {
    // Text at exactly 16,384 bytes is admitted (and retries as input);
    // one byte more is a structural LimitExceeded with no advance.
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    let step = d.parsed(ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES)));
    assert_eq!(prompt_of(&step), FamilyPromptV1::FirstCorner);
    assert_eq!(diagnostic_of(&step).code, ErrorCodeV1::UnsupportedRoute);

    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    let before = d.session.clone();
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, d.next),
            value: EventValueV1::Parsed(ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES + 1))),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::LimitExceeded);
    assert_eq!(d.session, before);
    let step = d.point([0.0, 0.0, 0.0]);
    assert_eq!(prompt_of(&step), FamilyPromptV1::OtherCornerOrLength);

    // Record bound at begin: 65,536 operands admitted, 65,537 refused.
    let mut at_bound = input(41, ConstructionMode::Default);
    at_bound.operands = vec![operand(); MAX_TOTAL_RECORDS];
    let (_, step) = Session::begin(at_bound).unwrap();
    assert_eq!(prompt_of(&step), FamilyPromptV1::FirstCorner);

    let mut over_bound = input(41, ConstructionMode::Default);
    over_bound.operands = vec![operand(); MAX_TOTAL_RECORDS + 1];
    let err = Session::begin(over_bound).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::LimitExceeded);

    // The tighter family bound: a corner request carries at most four
    // points (here the fixed [Point3; 4] result) and this family
    // collects at most three picked points before resolving.
    assert_eq!(MAX_SERVICE_POINTS, 4);
}

#[test]
fn nonfinite_point_and_scalar_are_structural_rejections() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    let before = d.session.clone();
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, d.next),
            value: EventValueV1::Parsed(ParsedInputV1::Point([f64::NAN, 0.0, 0.0])),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(d.session, before);

    d.point([0.0, 0.0, 0.0]);
    let before = d.session.clone();
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(41, d.next),
            value: EventValueV1::Parsed(ParsedInputV1::Scalar(f64::INFINITY)),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(d.session, before);
    let step = d.point([2.0, 3.0, 0.0]);
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
}

#[test]
fn plan_validation_pins_version_producer_and_area() {
    let (mut d, _) = Driver::begin(41, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 3.0, 0.0]);
    let plan = plan_of(&d.reply(resolved(RECT_2X3)));
    plan.validate().unwrap();

    let mut wrong_version = plan.clone();
    wrong_version.schema_version = 2;
    assert_eq!(
        wrong_version.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // The specific production mutant: a boundary-curve producer tag
    // instead of the planar surface tag.
    let mut wrong_producer = plan.clone();
    wrong_producer.family = FamilyPlanV1::PlaneSurface {
        corners: RECT_2X3,
        producer: PlaneProducerV1::RectangleCurve,
    };
    let err = wrong_producer.validate().unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(err.field, FamilyFieldV1::Producer);

    let mut zero_area = plan.clone();
    zero_area.family = FamilyPlanV1::PlaneSurface {
        corners: [[1.0, 1.0, 0.0]; 4],
        producer: PlaneProducerV1::ExactPlanarFace,
    };
    assert_eq!(
        zero_area.validate().unwrap_err().code,
        ErrorCodeV1::ZeroArea
    );

    // Creation deletes nothing, whatever the IDs: a nonempty deletion
    // list is outside this family's contract even when the IDs are nonnil.
    let mut consuming = plan.clone();
    consuming.consume_ids = vec![[42; 16]];
    let err = consuming.validate().unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(err.field, FamilyFieldV1::Operands);

    // The plan applies inside the host's existing Undo record; it never
    // claims that a creation needs no history.
    let mut no_history = plan.clone();
    no_history.history_intent = HistoryIntentV1::NoNewRecord;
    let err = no_history.validate().unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(err.field, FamilyFieldV1::General);

    let mut no_session = plan;
    no_session.correlation.session_id = 0;
    assert_eq!(
        no_session.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn exact_ref_validation_rejects_bad_recipe_and_empty_token() {
    let good = ExactRefV1 {
        token: vec![1, 2, 3],
        geometry_kind: GeometryKindV1::Surface,
        authority: ExactAuthorityV1::ExactPlanarWithRecipe,
        recipe_valid: true,
    };
    good.validate().unwrap();
    let bad_recipe = ExactRefV1 {
        recipe_valid: false,
        ..good.clone()
    };
    assert_eq!(
        bad_recipe.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );
    let empty = ExactRefV1 {
        token: Vec::new(),
        ..good
    };
    assert_eq!(
        empty.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let facts = CurveFrameFactsV1 {
        curve: operand(),
        point: [0.0, 0.0, 0.0],
        tangent: [1.0, 0.0, 0.0],
    };
    facts.validate().unwrap();
}

#[test]
fn begin_operands_are_carried_into_the_plan_as_expected() {
    let mut begin_input = input(41, ConstructionMode::Default);
    begin_input.operands = vec![operand()];
    let (session, _) = Session::begin(begin_input).unwrap();
    let mut d = Driver {
        session,
        next: 2,
        session_id: 41,
    };
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 3.0, 0.0]);
    let plan = plan_of(&d.reply(resolved(RECT_2X3)));
    assert_eq!(plan.expected_operands, vec![operand()]);
    plan.validate().unwrap();
}

/// A valid emitted plan used as the control for the mutation tests
/// below: each mutation changes exactly one field of this plan.
fn completed_default_plan(session_id: u64) -> PlanV1 {
    let (mut d, _) = Driver::begin(session_id, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 3.0, 0.0]);
    let plan = plan_of(&d.reply(resolved(RECT_2X3)));
    plan.validate().unwrap();
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    plan
}

#[test]
fn destructive_consume_ids_mutations_are_rejected() {
    let plan = completed_default_plan(71);

    // Whatever the IDs contain, Plane creation deletes nothing: a
    // single nonnil ID, a single nil ID, and several IDs are all
    // outside the non-destructive contract (the pre-fix code accepted
    // the nonnil cases).
    for consume_ids in [vec![[42; 16]], vec![[0; 16]], vec![[42; 16], [43; 16]]] {
        let mut consuming = plan.clone();
        consuming.consume_ids = consume_ids;
        let err = consuming.validate().unwrap_err();
        assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
        assert_eq!(err.field, FamilyFieldV1::Operands);
        assert_eq!(
            err.diagnostic,
            "Plane creation is non-destructive: consume_ids must be empty"
        );
        assert_eq!(err.correlation, Some(plan.correlation));
        assert_eq!(err.schema_version, 1);
        assert!(!err.retryable);
    }

    // Control: the unmutated plan still validates.
    plan.validate().unwrap();
}

#[test]
fn history_intent_mutation_is_rejected() {
    let plan = completed_default_plan(72);

    // The only other history intent claims the creation needs no Undo
    // history at all; the emitted plan applies inside the host's
    // existing single Undo record instead.
    let mut no_history = plan.clone();
    no_history.history_intent = HistoryIntentV1::NoNewRecord;
    let err = no_history.validate().unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(err.field, FamilyFieldV1::General);
    assert_eq!(
        err.diagnostic,
        "Plane creation applies within the existing single Undo record"
    );
    assert_eq!(err.correlation, Some(plan.correlation));
    assert_eq!(err.schema_version, 1);
    assert!(!err.retryable);

    // Control: the unmutated plan still validates.
    plan.validate().unwrap();
}

#[test]
fn stale_service_replies_are_rejected_without_advancing() {
    let (mut d, _) = Driver::begin(61, ConstructionMode::Default);
    d.point([0.0, 0.0, 0.0]);
    d.point([2.0, 3.0, 0.0]);
    let first = d.session.pending_service_request().unwrap().correlation;
    assert_eq!(first.service_request_id, 1);
    let before = d.session.clone();

    // Stale service reply: a base revision from the future is still
    // not the session's revision.
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(61, d.next),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: ServiceCorrelationV1 {
                    base_revision: 8,
                    ..first
                },
                result: resolved(RECT_2X3),
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);
    assert_eq!(d.session, before);

    // A named refusal whose own correlation is stale (revision 6, not
    // the session's 7) is a reply mismatch, pending request intact.
    let stale_refusal = match refusal("try again", true) {
        FamilyServiceResultV1::NamedRefusal { error } => ErrorV1 {
            correlation: Some(CorrelationV1 {
                document_revision: 6,
                ..corr(61, 3)
            }),
            ..error
        },
        other => panic!("expected NamedRefusal, got {other:?}"),
    };
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(61, d.next),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: first,
                result: FamilyServiceResultV1::NamedRefusal {
                    error: stale_refusal,
                },
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(d.session, before);

    // The well-formed retryable refusal is accepted exactly once and
    // returns to the final prompt with nothing outstanding.
    let step = d.reply_with(first, refusal("try again", true));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::Refused {
            terminal: false,
            ..
        }
    ));
    assert!(d.session.pending_service_request().is_none());
    assert!(!d.session.is_closed());

    // Replaying that accepted reply while nothing is outstanding is
    // stale: rejected, watermark and state unchanged.
    let before = d.session.clone();
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(61, d.next),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: first,
                result: refusal("try again", true),
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnexpectedService);
    assert_eq!(d.session, before);

    // The corrected answer issues a fresh request (id 2); the stale
    // id-1 reply no longer matches the outstanding request.
    let step = d.point([2.0, 4.0, 0.0]);
    let second = request_of(&step).correlation;
    assert_eq!(second.service_request_id, 2);
    let before = d.session.clone();
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(61, d.next),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: first,
                result: resolved(RECT_2X3),
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(d.session, before);

    // A correct service correlation wrapped in a stale event
    // correlation (document_revision 8, not the session's 7) is
    // rejected before the reply is even considered.
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: CorrelationV1 {
                document_revision: 8,
                ..corr(61, d.next)
            },
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: second,
                result: resolved(RECT_2X3),
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);
    assert_eq!(d.session, before);

    // The corrected reply succeeds exactly once; replaying it after
    // Ready hits the closed session.
    let plan = plan_of(&d.reply_with(second, resolved(RECT_2X3)));
    plan.validate().unwrap();
    assert_eq!(plan.correlation.session_id, 61);
    assert!(d.session.is_closed());
    let err = d
        .session
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(61, d.next),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: second,
                result: resolved(RECT_2X3),
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
}

fn assert_surface_plan(plan: &PlanV1, session_id: u64, corners: [Point3; 4]) {
    plan.validate().unwrap();
    assert_eq!(plan.correlation.session_id, session_id);
    assert_eq!(plan.correlation.document_id, DOC);
    assert_eq!(plan.correlation.document_revision, 7);
    assert!(plan.expected_operands.is_empty());
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    let FamilyPlanV1::PlaneSurface {
        corners: got,
        producer,
    } = &plan.family;
    assert_eq!(*got, corners);
    assert_eq!(*producer, PlaneProducerV1::ExactPlanarFace);
    assert_ne!(*producer, PlaneProducerV1::RectangleCurve);
}

#[test]
fn independent_plane_sessions_emit_distinct_valid_surface_plans() {
    // Default branch, two corners: a 5x3 plane at z=0 (area 15).
    let (mut d, _) = Driver::begin(51, ConstructionMode::Default);
    d.point([1.0, 1.0, 0.0]);
    d.point([6.0, 4.0, 0.0]);
    let default_corners = [
        [1.0, 1.0, 0.0],
        [6.0, 1.0, 0.0],
        [6.0, 4.0, 0.0],
        [1.0, 4.0, 0.0],
    ];
    let default_plan = plan_of(&d.reply(resolved(default_corners)));
    assert_surface_plan(&default_plan, 51, default_corners);
    assert!(d.session.is_closed());

    // Typed-length branch, Width Enter: a 4x4 square (area 16).
    let (mut d, _) = Driver::begin(52, ConstructionMode::Default);
    d.point([10.0, 10.0, 0.0]);
    d.parsed(ParsedInputV1::Scalar(4.0));
    d.parsed(ParsedInputV1::Enter);
    let typed_corners = [
        [10.0, 10.0, 0.0],
        [14.0, 10.0, 0.0],
        [14.0, 14.0, 0.0],
        [10.0, 14.0, 0.0],
    ];
    let typed_plan = plan_of(&d.reply(resolved(typed_corners)));
    assert_surface_plan(&typed_plan, 52, typed_corners);
    assert!(d.session.is_closed());

    // Three-point branch: a 3x2 plane at z=5 (area 6).
    let (mut d, _) = Driver::begin(53, ConstructionMode::ThreePoint);
    d.point([0.0, 0.0, 5.0]);
    d.point([3.0, 0.0, 5.0]);
    d.point([3.0, 2.0, 5.0]);
    let three_point_corners = [
        [0.0, 0.0, 5.0],
        [3.0, 0.0, 5.0],
        [3.0, 2.0, 5.0],
        [0.0, 2.0, 5.0],
    ];
    let three_point_plan = plan_of(&d.reply(resolved(three_point_corners)));
    assert_surface_plan(&three_point_plan, 53, three_point_corners);
    assert!(d.session.is_closed());

    // Vertical branch, typed height 2 over a 7-long edge (area 14).
    let (mut d, _) = Driver::begin(54, ConstructionMode::Vertical);
    d.point([0.0, 0.0, 0.0]);
    d.point([7.0, 0.0, 0.0]);
    d.parsed(ParsedInputV1::Scalar(2.0));
    d.point([0.0, 0.0, -1.0]);
    let vertical_corners = [
        [0.0, 0.0, 0.0],
        [7.0, 0.0, 0.0],
        [7.0, 0.0, 2.0],
        [0.0, 0.0, 2.0],
    ];
    let vertical_plan = plan_of(&d.reply(resolved(vertical_corners)));
    assert_surface_plan(&vertical_plan, 54, vertical_corners);
    assert!(d.session.is_closed());

    // The four results are independent: distinct sessions and
    // corners, so no session's answer leaked into another's plan.
    let plans = [
        &default_plan,
        &typed_plan,
        &three_point_plan,
        &vertical_plan,
    ];
    for (i, a) in plans.iter().enumerate() {
        for b in &plans[i + 1..] {
            assert_ne!(a.correlation.session_id, b.correlation.session_id);
            assert_ne!(a.family, b.family);
        }
    }
}
