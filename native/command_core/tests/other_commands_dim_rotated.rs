//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `DimRotated` V1 session (Issue #961).

use narwhal_command_core::other_commands::dim_rotated::v1::*;
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::dim_rotated::{AnnotationStyle, ExactEdgeEndpoints, ExactGeometryKind};
use narwhal_pure_core::unitformat::DisplayMode;

const SESSION: u64 = 961;
const DOCUMENT: [u8; 16] = [42; 16];
const REVISION: u64 = 3;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn default_input(request_id: u64, revision: u64) -> InputV1 {
    let arch = AnnotationStyle {
        name: "ArchFrac".to_owned(),
        display_mode: DisplayMode::Fractional,
        precision: 16,
        ..AnnotationStyle::default()
    };
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, request_id, revision),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: DimRotatedOperationV1::DimRotated,
            cplane: CPlaneFrameV1::WORLD_TOP,
            options: DimRotatedOptionsV1::default(),
            available_styles: vec![AnnotationStyle::default(), arch],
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
}

impl Driver {
    fn new() -> Self {
        let (session, step) = Session::begin(default_input(1, REVISION)).expect("valid begin");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        assert_eq!(step.correlation.request_id, 1);
        match step.outcome {
            StepOutcomeV1::AwaitInput { prompt, .. } => {
                assert_eq!(prompt, FamilyPromptV1::RotationAngle);
            }
            other => panic!("expected RotationAngle prompt, got {other:?}"),
        }
        Self {
            session,
            next_request: 2,
            revision: REVISION,
        }
    }

    fn correlation(&self) -> CorrelationV1 {
        correlation_for(SESSION, self.next_request, self.revision)
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(event(self.correlation(), parsed));
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }

    fn feed_reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        let res = self
            .session
            .feed(reply_event(self.correlation(), reply))
            .expect("accepted reply");
        self.next_request += 1;
        res
    }
}

fn expect_prompt(step: &StepV1) -> FamilyPromptV1 {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert!(diagnostic.is_none(), "unexpected diagnostic {diagnostic:?}");
            *prompt
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn expect_ready(step: &StepV1) -> PlanV1 {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => plan.clone(),
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn run_single_angle(angle_deg: f64, p1: Point3, p2: Point3, loc: Point3) -> PlanV1 {
    let mut d = Driver::new();
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Scalar(angle_deg))),
        FamilyPromptV1::FirstOrigin
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point(p1))),
        FamilyPromptV1::SecondOrigin
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point(p2))),
        FamilyPromptV1::DimensionLineLocation
    );
    let step = d.feed(ParsedInputV1::Point(loc));
    assert!(d.session.is_closed());
    assert_eq!(
        d.session.history_intent(),
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    let plan = expect_ready(&step);
    plan.validate().expect("valid plan");
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    plan
}

#[test]
fn angle_0_equals_horizontal_and_angle_90_equals_vertical() {
    let p1 = [2.0, 3.0, 0.0];
    let p2 = [14.0, 8.5, 0.0];

    let plan_0 = run_single_angle(0.0, p1, p2, [0.0, 12.0, 0.0]);
    let FamilyPlanV1::DimRotated { dimensions: d0, .. } = &plan_0.family;
    assert_eq!(d0.len(), 1);
    assert!((d0[0].measurement.value - 12.0).abs() <= 1e-12);
    assert_eq!(d0[0].measurement.formatted_text, "12.00");

    let plan_90 = run_single_angle(90.0, p1, p2, [18.0, 0.0, 0.0]);
    let FamilyPlanV1::DimRotated {
        dimensions: d90, ..
    } = &plan_90.family;
    assert_eq!(d90.len(), 1);
    assert!((d90[0].measurement.value - 5.5).abs() <= 1e-12);
    assert_eq!(d90[0].measurement.formatted_text, "5.50");
}

#[test]
fn angle_45_points_0_0_to_10_0_matches_10_cos_45() {
    let plan = run_single_angle(45.0, [0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 6.0, 0.0]);
    let FamilyPlanV1::DimRotated { dimensions, .. } = &plan.family;
    assert_eq!(dimensions.len(), 1);
    let actual = dimensions[0].measurement.value;
    let expected = 10.0 * 45.0_f64.to_radians().dcos();
    let rel_err = (actual - expected).abs() / expected;
    assert!(
        rel_err <= 1e-9,
        "actual={actual} expected={expected} rel_err={rel_err}"
    );
    assert_eq!(dimensions[0].measurement.formatted_text, "7.07");
}

#[test]
fn two_point_direction_equals_typed_45_deg() {
    let typed_plan = run_single_angle(45.0, [0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 6.0, 0.0]);

    let mut d = Driver::new();
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]))),
        FamilyPromptV1::DirectionSecondPoint
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([5.0, 5.0, 0.0]))),
        FamilyPromptV1::FirstOrigin
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]))),
        FamilyPromptV1::SecondOrigin
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]))),
        FamilyPromptV1::DimensionLineLocation
    );
    let two_pt_plan = expect_ready(&d.feed(ParsedInputV1::Point([0.0, 6.0, 0.0])));
    two_pt_plan.validate().expect("valid two-point plan");

    let FamilyPlanV1::DimRotated {
        direction: d_typed,
        dimensions: m_typed,
        ..
    } = &typed_plan.family;
    let FamilyPlanV1::DimRotated {
        direction: d_two,
        dimensions: m_two,
        ..
    } = &two_pt_plan.family;

    assert!((d_typed.angle_deg - d_two.angle_deg).abs() <= 1e-12);
    assert!((m_typed[0].measurement.value - m_two[0].measurement.value).abs() <= 1e-12);
    assert_eq!(
        m_typed[0].measurement.formatted_text,
        m_two[0].measurement.formatted_text
    );
}

#[test]
fn options_persist_across_prompts_and_chaining_works() {
    // Continue chaining with AnnotationStyle option set early.
    let mut d = Driver::new();
    let custom_style = AnnotationStyle {
        name: "Prec4".to_owned(),
        display_mode: DisplayMode::Decimal,
        precision: 4,
        baseline_spacing: 5.0,
        ..AnnotationStyle::default()
    };
    assert_eq!(
        expect_prompt(
            &d.feed(ParsedInputV1::Option(DimRotatedOptionV1::AnnotationStyle(
                custom_style.clone()
            )))
        ),
        FamilyPromptV1::RotationAngle
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Option(DimRotatedOptionV1::Continue))),
        FamilyPromptV1::RotationAngle
    );
    assert_eq!(d.session.options().annotation_style, custom_style);
    assert_eq!(d.session.options().chain_mode, ChainModeV1::Continue);

    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Scalar(45.0))),
        FamilyPromptV1::FirstOrigin
    );
    assert_eq!(d.session.options().annotation_style, custom_style);
    assert_eq!(d.session.options().chain_mode, ChainModeV1::Continue);

    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]))),
        FamilyPromptV1::SecondOrigin
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]))),
        FamilyPromptV1::DimensionLineLocation
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([0.0, 6.0, 0.0]))),
        FamilyPromptV1::ChainNextPoint
    );
    assert_eq!(d.session.staged_count(), 1);

    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([20.0, 0.0, 0.0]))),
        FamilyPromptV1::ChainNextPoint
    );
    assert_eq!(d.session.staged_count(), 2);

    let plan = expect_ready(&d.feed(ParsedInputV1::Enter));
    plan.validate().expect("valid continue plan");
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    let FamilyPlanV1::DimRotated {
        options,
        dimensions,
        ..
    } = &plan.family;
    assert_eq!(options.chain_mode, ChainModeV1::Continue);
    assert_eq!(options.annotation_style, custom_style);
    assert_eq!(dimensions.len(), 2);
    let expected = 10.0 * 45.0_f64.to_radians().dcos();
    assert!((dimensions[0].measurement.value - expected).abs() <= 1e-12);
    assert!((dimensions[1].measurement.value - expected).abs() <= 1e-12);
    assert_eq!(dimensions[0].measurement.formatted_text, "7.0711");
    assert_eq!(dimensions[1].measurement.formatted_text, "7.0711");
}

#[test]
fn baseline_chaining_measures_from_first_origin_and_offsets_spacing() {
    let mut d = Driver::new();
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Option(
            DimRotatedOptionV1::AnnotationStyleName("ArchFrac".to_owned())
        ))),
        FamilyPromptV1::RotationAngle
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Text("Baseline".to_owned()))),
        FamilyPromptV1::RotationAngle
    );
    assert_eq!(d.session.options().chain_mode, ChainModeV1::Baseline);
    assert_eq!(d.session.options().annotation_style.name, "ArchFrac");

    d.feed(ParsedInputV1::Scalar(0.0));
    d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    d.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([0.0, 4.0, 0.0]))),
        FamilyPromptV1::ChainNextPoint
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([15.5, 0.0, 0.0]))),
        FamilyPromptV1::ChainNextPoint
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Point([22.25, 0.0, 0.0]))),
        FamilyPromptV1::ChainNextPoint
    );

    let plan = expect_ready(&d.feed(ParsedInputV1::Enter));
    plan.validate().expect("valid baseline plan");
    let FamilyPlanV1::DimRotated { dimensions, .. } = &plan.family;
    assert_eq!(dimensions.len(), 3);
    assert!((dimensions[0].measurement.value - 10.0).abs() <= 1e-12);
    assert!((dimensions[1].measurement.value - 15.5).abs() <= 1e-12);
    assert!((dimensions[2].measurement.value - 22.25).abs() <= 1e-12);
    assert_eq!(dimensions[0].measurement.formatted_text, "10");
    assert_eq!(dimensions[1].measurement.formatted_text, "15-1/2");
    assert_eq!(dimensions[2].measurement.formatted_text, "22-1/4");
    assert!((dimensions[0].measurement.dim_line_end[1] - 4.0).abs() <= 1e-12);
    assert!((dimensions[1].measurement.dim_line_end[1] - 12.0).abs() <= 1e-12);
    assert!((dimensions[2].measurement.dim_line_end[1] - 20.0).abs() <= 1e-12);
}

#[test]
fn object_option_resolves_exact_edge_and_refuses_display_proxy() {
    let mut d = Driver::new();
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Scalar(45.0))),
        FamilyPromptV1::FirstOrigin
    );
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Option(DimRotatedOptionV1::Object))),
        FamilyPromptV1::SelectObject
    );
    assert!(d.session.options().object_mode);

    let operand = OperandRefV1 {
        object_id: [9; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [9; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 2,
            revision: 1,
        }),
    };
    let req = match d.feed(ParsedInputV1::Select(vec![operand.clone()])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(req.correlation.kind, FamilyServiceKindV1::ResolveExactEdge);

    let reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ExactEdgeResolved {
            edge: ExactEdgeEndpoints {
                start: [0.0, 0.0, 0.0],
                end: [10.0, 0.0, 0.0],
                kind: ExactGeometryKind::ExactBrepEdge,
            },
        },
    };
    assert_eq!(
        expect_prompt(&d.feed_reply(reply)),
        FamilyPromptV1::DimensionLineLocation
    );
    let plan = expect_ready(&d.feed(ParsedInputV1::Point([0.0, 5.0, 0.0])));
    plan.validate().expect("valid object plan");
    assert_eq!(plan.expected_operands, vec![operand]);
    let FamilyPlanV1::DimRotated { dimensions, .. } = &plan.family;
    assert!((dimensions[0].measurement.value - 10.0 * 45.0_f64.to_radians().dcos()).abs() <= 1e-12);

    // Now verify DisplayMeshProxy is refused.
    let mut d_proxy = Driver::new();
    d_proxy.feed(ParsedInputV1::Scalar(0.0));
    d_proxy.feed(ParsedInputV1::Option(DimRotatedOptionV1::Object));
    let step = d_proxy.feed(ParsedInputV1::ExactEdge(ExactEdgeEndpoints {
        start: [0.0, 0.0, 0.0],
        end: [10.0, 0.0, 0.0],
        kind: ExactGeometryKind::DisplayMeshProxy,
    }));
    match step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert_eq!(error.code, ErrorCodeV1::ExactGeometryRequired);
            assert!(!terminal);
        }
        other => panic!("expected Refused for display proxy, got {other:?}"),
    }
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged() {
    // Stage 1: RotationAngle
    {
        let mut d = Driver::new();
        assert_eq!(
            d.feed(ParsedInputV1::Cancel).outcome,
            StepOutcomeV1::Cancelled
        );
        assert!(d.session.is_closed());
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
        assert_eq!(d.session.staged_count(), 0);
    }
    // Stage 2: DirectionSecondPoint
    {
        let mut d = Driver::new();
        d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
        assert_eq!(
            d.session.prompt(),
            Some(FamilyPromptV1::DirectionSecondPoint)
        );
        assert_eq!(
            d.feed(ParsedInputV1::Cancel).outcome,
            StepOutcomeV1::Cancelled
        );
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
    }
    // Stage 3: FirstOrigin
    {
        let mut d = Driver::new();
        d.feed(ParsedInputV1::Scalar(45.0));
        assert_eq!(d.session.prompt(), Some(FamilyPromptV1::FirstOrigin));
        assert_eq!(
            d.feed(ParsedInputV1::Cancel).outcome,
            StepOutcomeV1::Cancelled
        );
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
    }
    // Stage 4: SelectObject
    {
        let mut d = Driver::new();
        d.feed(ParsedInputV1::Scalar(45.0));
        d.feed(ParsedInputV1::Option(DimRotatedOptionV1::Object));
        assert_eq!(d.session.prompt(), Some(FamilyPromptV1::SelectObject));
        assert_eq!(
            d.feed(ParsedInputV1::Cancel).outcome,
            StepOutcomeV1::Cancelled
        );
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
    }
    // Stage 5: SecondOrigin
    {
        let mut d = Driver::new();
        d.feed(ParsedInputV1::Scalar(45.0));
        d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
        assert_eq!(d.session.prompt(), Some(FamilyPromptV1::SecondOrigin));
        assert_eq!(
            d.feed(ParsedInputV1::Cancel).outcome,
            StepOutcomeV1::Cancelled
        );
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
    }
    // Stage 6: DimensionLineLocation
    {
        let mut d = Driver::new();
        d.feed(ParsedInputV1::Scalar(45.0));
        d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
        d.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
        assert_eq!(
            d.session.prompt(),
            Some(FamilyPromptV1::DimensionLineLocation)
        );
        assert_eq!(
            d.feed(ParsedInputV1::Cancel).outcome,
            StepOutcomeV1::Cancelled
        );
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
    }
    // Stage 7: ChainNextPoint (after staging 1 dimension, Cancel discards it!)
    {
        let mut d = Driver::new();
        d.feed(ParsedInputV1::Option(DimRotatedOptionV1::Continue));
        d.feed(ParsedInputV1::Scalar(45.0));
        d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
        d.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
        d.feed(ParsedInputV1::Point([0.0, 5.0, 0.0]));
        assert_eq!(d.session.prompt(), Some(FamilyPromptV1::ChainNextPoint));
        assert_eq!(d.session.staged_count(), 1);
        assert_eq!(
            d.feed(ParsedInputV1::Cancel).outcome,
            StepOutcomeV1::Cancelled
        );
        assert_eq!(d.session.staged_count(), 0);
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
    }
    // Stage 8: Service
    {
        let mut d = Driver::new();
        d.feed(ParsedInputV1::Scalar(45.0));
        d.feed(ParsedInputV1::Option(DimRotatedOptionV1::Object));
        d.feed(ParsedInputV1::Select(vec![OperandRefV1 {
            object_id: [1; 16],
            revision: 1,
            component: None,
        }]));
        assert_eq!(d.session.prompt(), None);
        assert_eq!(
            d.feed(ParsedInputV1::Cancel).outcome,
            StepOutcomeV1::Cancelled
        );
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
    }
}

#[test]
fn rejected_non_finite_and_out_of_order_events_leave_session_unchanged() {
    let mut d = Driver::new();
    let err = d
        .try_feed(ParsedInputV1::Scalar(f64::NAN))
        .expect_err("NaN must be rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    // Watermark did not advance: request_id 2 still works.
    assert_eq!(
        expect_prompt(&d.feed(ParsedInputV1::Scalar(45.0))),
        FamilyPromptV1::FirstOrigin
    );

    let bad_corr = CorrelationV1 {
        request_id: 99,
        ..d.correlation()
    };
    let err = d
        .session
        .feed(event(bad_corr, ParsedInputV1::Point([0.0, 0.0, 0.0])))
        .expect_err("out of order must be rejected");
    assert_eq!(err.code, ErrorCodeV1::OutOfOrderRequest);
    assert_eq!(d.session.prompt(), Some(FamilyPromptV1::FirstOrigin));
}

#[test]
fn edge_replacement_stale_revision_baseline_style_change_and_plan_validation() {
    // 1. Replacing edge A with direct ExactEdge B drops A from expected_operands.
    let mut d = Driver::new();
    d.feed(ParsedInputV1::Scalar(0.0));
    d.feed(ParsedInputV1::Option(DimRotatedOptionV1::Object));
    let op_a = OperandRefV1 {
        object_id: [1; 16],
        revision: 1,
        component: None,
    };
    let req_a = match d.feed(ParsedInputV1::Select(vec![op_a])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    d.feed_reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req_a.correlation,
        result: FamilyServiceResultV1::ExactEdgeResolved {
            edge: ExactEdgeEndpoints {
                start: [0.0, 0.0, 0.0],
                end: [5.0, 0.0, 0.0],
                kind: ExactGeometryKind::ExactLine,
            },
        },
    });
    d.feed(ParsedInputV1::Option(DimRotatedOptionV1::Object));
    d.feed(ParsedInputV1::ExactEdge(ExactEdgeEndpoints {
        start: [0.0, 0.0, 0.0],
        end: [12.0, 0.0, 0.0],
        kind: ExactGeometryKind::ExactLine,
    }));
    let plan = expect_ready(&d.feed(ParsedInputV1::Point([0.0, 4.0, 0.0])));
    assert!(plan.expected_operands.is_empty());

    // 2. Document revision advancing while ResolveExactEdge is pending unblocks SelectObject.
    let mut d_stale = Driver::new();
    d_stale.feed(ParsedInputV1::Scalar(0.0));
    d_stale.feed(ParsedInputV1::Option(DimRotatedOptionV1::Object));
    let op_s = OperandRefV1 {
        object_id: [7; 16],
        revision: 1,
        component: None,
    };
    let req_s = match d_stale.feed(ParsedInputV1::Select(vec![op_s])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    d_stale.revision += 1;
    let step = d_stale.feed_reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req_s.correlation,
        result: FamilyServiceResultV1::ExactEdgeResolved {
            edge: ExactEdgeEndpoints {
                start: [0.0, 0.0, 0.0],
                end: [10.0, 0.0, 0.0],
                kind: ExactGeometryKind::ExactLine,
            },
        },
    });
    match step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::SelectObject);
            assert_eq!(err.code, ErrorCodeV1::StaleRevision);
            assert!(err.retryable);
        }
        other => panic!("expected retryable SelectObject, got {other:?}"),
    }

    // 3. Baseline spacing change mid-chain accumulates offset & preserves per-record styles;
    //    ChainNextPoint omits ActionV1::Object.
    let mut d_chain = Driver::new();
    d_chain.feed(ParsedInputV1::Option(DimRotatedOptionV1::Baseline));
    d_chain.feed(ParsedInputV1::Scalar(0.0));
    d_chain.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    d_chain.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    let chain_step = d_chain.feed(ParsedInputV1::Point([0.0, 4.0, 0.0]));
    if let StepOutcomeV1::AwaitInput { actions, .. } = &chain_step.outcome {
        assert!(!actions.contains(&ActionV1::Object));
    }
    let style_4 = AnnotationStyle {
        baseline_spacing: 4.0,
        text_height: 5.0,
        ..AnnotationStyle::default()
    };
    d_chain.feed(ParsedInputV1::Option(DimRotatedOptionV1::AnnotationStyle(
        style_4.clone(),
    )));
    d_chain.feed(ParsedInputV1::Point([20.0, 0.0, 0.0]));
    let chain_plan = expect_ready(&d_chain.feed(ParsedInputV1::Enter));
    let FamilyPlanV1::DimRotated { dimensions, .. } = &chain_plan.family;
    assert_eq!(dimensions.len(), 2);
    assert!((dimensions[0].measurement.dim_line_end[1] - 4.0).abs() <= 1e-12);
    assert!((dimensions[1].measurement.dim_line_end[1] - 8.0).abs() <= 1e-12);
    assert_eq!(dimensions[0].annotation_style.text_height, 2.5);
    assert_eq!(dimensions[1].annotation_style.text_height, 5.0);

    // 4. PlanV1::validate rejects NoNewRecord and NaN projected origin; ValueOutOfRange on 1e30.
    let mut bad_plan = chain_plan.clone();
    bad_plan.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        bad_plan.validate().expect_err("NoNewRecord must fail").code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut d_range = Driver::new();
    d_range.feed(ParsedInputV1::Scalar(0.0));
    d_range.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    d_range.feed(ParsedInputV1::Point([1.0e30, 0.0, 0.0]));
    let err = d_range
        .try_feed(ParsedInputV1::Point([0.0, 1.0, 0.0]))
        .expect_err("1e30 exceeds 28-digit formatter");
    assert_eq!(err.code, ErrorCodeV1::ValueOutOfRange);
}
