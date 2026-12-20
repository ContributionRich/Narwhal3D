//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `DimRadius` V1 session (#960).

use narwhal_command_core::other_commands::dim_radius::v1::*;
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::dim_radius::{
    nurbs_from_poles_weights_knots, AnnotationStyle, ExactRadiusSource, MasterEdgeKind, Vec3,
};
use narwhal_pure_core::unitformat::DisplayMode;
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI};

const SESSION: u64 = 96;
const DOCUMENT: [u8; 16] = [9; 16];
const REVISION: u64 = 3;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn operand(id_byte: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: [id_byte; 16],
        revision: REVISION,
        component: None,
    }
}

fn edge_operand(owner_byte: u8, occurrence: u32) -> OperandRefV1 {
    OperandRefV1 {
        object_id: [owner_byte; 16],
        revision: REVISION,
        component: Some(ComponentRefV1 {
            owner_id: [owner_byte; 16],
            kind: ComponentKindV1::Edge,
            occurrence,
            revision: REVISION,
        }),
    }
}

fn begin_input(options: DimRadiusOptionsV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 1, REVISION),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: DimRadiusOperationV1::DimRadius,
            cplane: CPlaneFrameV1::WORLD_TOP,
            options,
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
}

impl Driver {
    fn new(options: DimRadiusOptionsV1) -> Self {
        let (session, step) = Session::begin(begin_input(options)).expect("valid begin");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        assert_eq!(step.correlation.request_id, 1);
        match &step.outcome {
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::SelectCurve,
                diagnostic: None,
                ..
            } => {}
            other => panic!("expected SelectCurve prompt, got {other:?}"),
        }
        Self {
            session,
            next_request: 2,
        }
    }

    fn correlation(&self) -> CorrelationV1 {
        correlation_for(SESSION, self.next_request, REVISION)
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

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        let res = self
            .session
            .feed(reply_event(self.correlation(), reply))
            .expect("accepted service reply");
        self.next_request += 1;
        res
    }
}

#[test]
fn circle_r12_5_session_emits_exact_plan_and_single_undo_record() {
    let mut driver = Driver::new(DimRadiusOptionsV1::default());
    let step = driver.feed(ParsedInputV1::SelectCurve(ExactCurveSelectionV1 {
        operand: operand(1),
        object_name: "Circle_12_5".to_owned(),
        source: ExactRadiusSource::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 12.5,
        },
    }));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimLocation,
            diagnostic: None,
            ..
        }
    ));

    let done = driver.feed(ParsedInputV1::DimLocation([20.0, 0.0, 0.0]));
    let plan = match done.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert!(plan.consume_ids.is_empty());
    assert_eq!(plan.expected_operands, vec![operand(1)]);
    assert_eq!(
        driver.session.history_intent(),
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert!(driver.session.is_closed());

    match plan.family {
        FamilyPlanV1::DimRadius {
            object_name,
            radius,
            formatted_text,
            arrow_point,
            leader_points,
            is_full_circle,
            ..
        } => {
            assert_eq!(object_name, "Circle_12_5");
            assert!((radius - 12.5).abs() <= 1.0e-12);
            assert_eq!(formatted_text, "R12.5");
            assert_eq!(arrow_point, [12.5, 0.0, 0.0]);
            assert_eq!(
                leader_points,
                vec![[0.0, 0.0, 0.0], [12.5, 0.0, 0.0], [20.0, 0.0, 0.0]]
            );
            assert!(is_full_circle);
        }
    }
}

#[test]
fn cylinder_edge_r7_ignores_coarse_proxy_and_filleted_box_arc_keeps_exact_radius() {
    // Cylinder edge via service resolution with coarse faceted proxy attached.
    let mut driver = Driver::new(DimRadiusOptionsV1::default());
    let req = match driver
        .feed(ParsedInputV1::Select(vec![edge_operand(2, 4)]))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        req.correlation.kind,
        FamilyServiceKindV1::ResolveCircularSource
    );

    let coarse_proxy: Vec<Vec3> = (0..6)
        .map(|i| {
            let angle = (i as f64) * (2.0 * PI / 6.0);
            [6.4 * angle.dcos(), 6.4 * angle.dsin(), 10.0]
        })
        .collect();
    let reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::CurveResolved {
            selection: ExactCurveSelectionV1 {
                operand: edge_operand(2, 4),
                object_name: "Cylinder_TopRim".to_owned(),
                source: ExactRadiusSource::AnalyticMasterEdge {
                    master: MasterEdgeKind::CylinderCircle {
                        center: [0.0, 0.0, 10.0],
                        axis: [0.0, 0.0, 1.0],
                        radius: 7.0,
                    },
                    display_proxy: Some(coarse_proxy),
                },
            },
        },
    };
    let step = driver.reply(reply);
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimLocation,
            diagnostic: None,
            ..
        }
    ));

    let done = driver.feed(ParsedInputV1::Point([11.0, 0.0, 10.0]));
    if let StepOutcomeV1::Ready { plan } = done.outcome {
        match plan.family {
            FamilyPlanV1::DimRadius {
                radius,
                formatted_text,
                ..
            } => {
                assert!((radius - 7.0).abs() / 7.0 <= 1.0e-9);
                assert_eq!(formatted_text, "R7");
            }
        }
    } else {
        panic!("expected Ready plan");
    }

    // Filleted box arc edge.
    let mut box_driver = Driver::new(DimRadiusOptionsV1::default());
    let _ = box_driver.feed(ParsedInputV1::SelectCurve(ExactCurveSelectionV1 {
        operand: edge_operand(3, 11),
        object_name: "FilletedBox_Edge11".to_owned(),
        source: ExactRadiusSource::AnalyticMasterEdge {
            master: MasterEdgeKind::FilletArc {
                center: [5.0, 5.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                x_axis: [1.0, 0.0, 0.0],
                radius: 1.5,
                start_angle: 0.0,
                sweep_angle: FRAC_PI_2,
            },
            display_proxy: Some(vec![[6.5, 5.0, 0.0], [5.0, 6.5, 0.0]]),
        },
    }));
    let done = box_driver.feed(ParsedInputV1::DimLocation([8.0, 8.0, 0.0]));
    if let StepOutcomeV1::Ready { plan } = done.outcome {
        let FamilyPlanV1::DimRadius {
            radius,
            formatted_text,
            is_full_circle,
            ..
        } = plan.family;
        assert!((radius - 1.5).abs() <= 1.0e-12);
        assert_eq!(formatted_text, "R1.5");
        assert!(!is_full_circle);
    } else {
        panic!("expected Ready plan for filleted box arc");
    }
}

#[test]
fn non_circular_degree_3_curve_is_refused_by_name_and_allows_retry() {
    let mut driver = Driver::new(DimRadiusOptionsV1::default());
    let freeform = nurbs_from_poles_weights_knots(
        "MyFreeformSpline_7",
        3,
        &[
            [0.0, 0.0, 0.0],
            [1.0, 4.0, 0.0],
            [4.0, -3.0, 0.0],
            [7.0, 2.0, 0.0],
        ],
        None,
        &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    )
    .expect("valid NURBS");

    let step = driver.feed(ParsedInputV1::SelectCurve(ExactCurveSelectionV1 {
        operand: operand(4),
        object_name: "MyFreeformSpline_7".to_owned(),
        source: ExactRadiusSource::NurbsCurve(freeform),
    }));
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCurve,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::NonCircularCurve);
            assert!(err.retryable);
            assert!(
                err.diagnostic.contains("MyFreeformSpline_7"),
                "refusal must include curve name, got: {}",
                err.diagnostic
            );
        }
        other => panic!("expected retryable NonCircularCurve refusal, got {other:?}"),
    }
    assert!(!driver.session.is_closed());
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::SelectCurve));

    // Retry with an actual circle in the same session succeeds.
    let step2 = driver.feed(ParsedInputV1::SelectCurve(ExactCurveSelectionV1 {
        operand: operand(5),
        object_name: "ValidCircle_8".to_owned(),
        source: ExactRadiusSource::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 4.0,
        },
    }));
    assert!(matches!(
        step2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimLocation,
            diagnostic: None,
            ..
        }
    ));
}

#[test]
fn point_on_curve_and_annotation_style_persist_in_session_state() {
    let mut driver = Driver::new(DimRadiusOptionsV1::default());
    let custom_style = AnnotationStyle {
        name: "Architectural".to_owned(),
        display_mode: DisplayMode::Fractional,
        precision: 16,
        suppress_trailing_zeros: true,
        prefix: "R".to_owned(),
        suffix: String::new(),
        text_height: 2.5,
        arrow_size: 1.5,
    };

    // Set AnnotationStyle and PointOnCurve at Prompt 1.
    let s1 = driver.feed(ParsedInputV1::Option(DimRadiusOptionV1::AnnotationStyle(
        custom_style.clone(),
    )));
    assert!(matches!(
        s1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCurve,
            diagnostic: None,
            ..
        }
    ));
    let s2 = driver.feed(ParsedInputV1::Option(DimRadiusOptionV1::PointOnCurve([
        0.0, 10.0, 0.0,
    ])));
    assert!(matches!(
        s2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCurve,
            diagnostic: None,
            ..
        }
    ));

    // Select circle r = 1.75.
    let _ = driver.feed(ParsedInputV1::SelectCurve(ExactCurveSelectionV1 {
        operand: operand(6),
        object_name: "Circle_1_75".to_owned(),
        source: ExactRadiusSource::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 1.75,
        },
    }));

    // Update PointOnCurve at Prompt 2 to 45 deg.
    let s3 = driver.feed(ParsedInputV1::Option(DimRadiusOptionV1::PointOnCurve([
        5.0, 5.0, 0.0,
    ])));
    assert!(matches!(
        s3.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimLocation,
            diagnostic: None,
            ..
        }
    ));

    // Persisted options match the latest AnnotationStyle + PointOnCurve.
    assert_eq!(driver.session.options().annotation_style, custom_style);
    assert_eq!(
        driver.session.options().point_on_curve,
        Some([5.0, 5.0, 0.0])
    );

    let done = driver.feed(ParsedInputV1::DimLocation([10.0, 0.0, 0.0]));
    if let StepOutcomeV1::Ready { plan } = done.outcome {
        let FamilyPlanV1::DimRadius {
            arrow_point,
            formatted_text,
            annotation_style,
            radius,
            ..
        } = plan.family;
        let expected_arrow = 1.75 * FRAC_1_SQRT_2;
        assert!((arrow_point[0] - expected_arrow).abs() <= 1.0e-12);
        assert!((arrow_point[1] - expected_arrow).abs() <= 1.0e-12);
        assert!((radius - 1.75).abs() <= 1.0e-12);
        assert_eq!(formatted_text, "R1-3/4");
        assert_eq!(annotation_style, custom_style);
    } else {
        panic!("expected Ready plan");
    }
}

#[test]
fn cancel_at_any_prompt_leaves_document_unchanged_and_preserves_options() {
    let style = AnnotationStyle {
        name: "Shop".to_owned(),
        precision: 3,
        ..AnnotationStyle::default()
    };

    // Cancel at Prompt 1 (SelectCurve)
    let mut d1 = Driver::new(DimRadiusOptionsV1 {
        annotation_style: style.clone(),
        point_on_curve: Some([1.0, 0.0, 0.0]),
    });
    let cancel1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());
    assert_eq!(d1.session.history_intent(), HistoryIntentV1::NoNewRecord);
    assert_eq!(d1.session.options().annotation_style, style);
    assert_eq!(d1.session.options().point_on_curve, Some([1.0, 0.0, 0.0]));

    // Cancel at Prompt 2 (DimLocation)
    let mut d2 = Driver::new(DimRadiusOptionsV1::default());
    let _ = d2.feed(ParsedInputV1::Option(DimRadiusOptionV1::AnnotationStyle(
        style.clone(),
    )));
    let _ = d2.feed(ParsedInputV1::SelectCurve(ExactCurveSelectionV1 {
        operand: operand(7),
        object_name: "Circle_Cancel2".to_owned(),
        source: ExactRadiusSource::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 5.0,
        },
    }));
    let cancel2 = d2.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel2.outcome, StepOutcomeV1::Cancelled);
    assert!(d2.session.is_closed());
    assert_eq!(d2.session.history_intent(), HistoryIntentV1::NoNewRecord);
    assert_eq!(d2.session.options().annotation_style, style);

    // Cancel while waiting for service reply
    let mut d3 = Driver::new(DimRadiusOptionsV1::default());
    let _ = d3.feed(ParsedInputV1::Select(vec![operand(8)]));
    let cancel3 = d3.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel3.outcome, StepOutcomeV1::Cancelled);
    assert!(d3.session.is_closed());
    assert_eq!(d3.session.history_intent(), HistoryIntentV1::NoNewRecord);

    // Feeding after close is rejected cleanly without panicking.
    let err = d3
        .try_feed(ParsedInputV1::Point([1.0, 0.0, 0.0]))
        .expect_err("closed session must reject further events");
    assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn rejected_malformed_or_stale_event_does_not_mutate_session_or_watermark() {
    let mut driver = Driver::new(DimRadiusOptionsV1::default());
    let bad_req = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 99, REVISION),
        value: EventValueV1::Parsed(ParsedInputV1::Point([f64::NAN, 0.0, 0.0])),
    };
    let err = driver
        .session
        .feed(bad_req)
        .expect_err("non-finite point must fail before watermark advance");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(driver.session.correlation().request_id, 1);

    // Request ID 2 still works!
    let step = driver.feed(ParsedInputV1::SelectCurve(ExactCurveSelectionV1 {
        operand: operand(9),
        object_name: "Circle_Recover".to_owned(),
        source: ExactRadiusSource::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 3.0,
        },
    }));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimLocation,
            ..
        }
    ));
}

#[test]
fn nil_correlation_error_and_mismatched_reply_operand_and_bounded_diagnostics() {
    // 1. Nil request_id error omits invalid correlation so ErrorV1::validate() succeeds.
    let mut driver = Driver::new(DimRadiusOptionsV1::default());
    let zero_req = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 0, REVISION),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    };
    let err = driver
        .session
        .feed(zero_req)
        .expect_err("zero request_id rejected");
    assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);
    assert!(err.correlation.is_none());
    err.validate()
        .expect("emitted ErrorV1 must validate cleanly");

    // 2. Service reply for edge 5 when edge 4 was requested returns ReplyMismatch
    //    without clearing pending service so edge 4 reply still works.
    let req = match driver
        .feed(ParsedInputV1::Select(vec![edge_operand(2, 4)]))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let wrong_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::CurveResolved {
            selection: ExactCurveSelectionV1 {
                operand: edge_operand(2, 5),
                object_name: "WrongEdge5".to_owned(),
                source: ExactRadiusSource::AnalyticCircle {
                    center: [0.0, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    x_axis: [1.0, 0.0, 0.0],
                    radius: 5.0,
                },
            },
        },
    };
    let mismatch_err = driver
        .session
        .feed(reply_event(driver.correlation(), wrong_reply))
        .expect_err("mismatched operand must return ReplyMismatch");
    assert_eq!(mismatch_err.code, ErrorCodeV1::ReplyMismatch);
    assert!(driver.session.pending_service().is_some());

    // Genuine reply for edge 4 still succeeds!
    let ok_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::CurveResolved {
            selection: ExactCurveSelectionV1 {
                operand: edge_operand(2, 4),
                object_name: "RightEdge4".to_owned(),
                source: ExactRadiusSource::AnalyticCircle {
                    center: [0.0, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    x_axis: [1.0, 0.0, 0.0],
                    radius: 7.0,
                },
            },
        },
    };
    let step = driver.reply(ok_reply);
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimLocation,
            ..
        }
    ));

    // 3. Max-length object name refusal diagnostic remains <= MAX_TEXT_BYTES and validates.
    let mut long_driver = Driver::new(DimRadiusOptionsV1::default());
    let long_name = "L".repeat(MAX_TEXT_BYTES);
    let line = nurbs_from_poles_weights_knots(
        &long_name,
        1,
        &[[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]],
        None,
        &[0.0, 1.0],
    )
    .expect("line NURBS");
    let step_long = long_driver.feed(ParsedInputV1::SelectCurve(ExactCurveSelectionV1 {
        operand: operand(10),
        object_name: long_name,
        source: ExactRadiusSource::NurbsCurve(line),
    }));
    match step_long.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(diag_err),
            ..
        } => {
            assert!(diag_err.diagnostic.len() <= MAX_TEXT_BYTES);
            diag_err
                .validate()
                .expect("bounded diagnostic must validate");
        }
        other => panic!("expected retryable diagnostic, got {other:?}"),
    }

    // 4. Plan with leader_points exceeding MAX_RECORDS fails PlanV1::validate().
    let bad_plan = PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 2, REVISION),
        expected_operands: vec![operand(11)],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::DimRadius {
            object_name: "OversizedLeader".to_owned(),
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            arrow_point: [1.0, 0.0, 0.0],
            text_location: [2.0, 0.0, 0.0],
            leader_points: vec![[0.0, 0.0, 0.0]; MAX_RECORDS],
            radius: 1.0,
            formatted_text: "R1".to_owned(),
            annotation_style: AnnotationStyle::default(),
            is_full_circle: true,
            producer: DimRadiusProducerV1::ExactRadialDimension,
        },
    };
    let plan_err = bad_plan
        .validate()
        .expect_err("oversized leader_points rejected");
    assert_eq!(plan_err.code, ErrorCodeV1::LimitExceeded);
}

#[test]
fn face_and_vertex_operands_refused_and_stale_pending_reply_restores_select_curve() {
    // 1. Face and Vertex operands are refused across Select, SelectCurve, and PlanV1::validate.
    let mut driver = Driver::new(DimRadiusOptionsV1::default());
    let face_operand = OperandRefV1 {
        object_id: [12; 16],
        revision: REVISION,
        component: Some(ComponentRefV1 {
            owner_id: [12; 16],
            kind: ComponentKindV1::Face,
            occurrence: 1,
            revision: REVISION,
        }),
    };
    let vertex_operand = OperandRefV1 {
        object_id: [12; 16],
        revision: REVISION,
        component: Some(ComponentRefV1 {
            owner_id: [12; 16],
            kind: ComponentKindV1::Vertex,
            occurrence: 2,
            revision: REVISION,
        }),
    };
    let s_face = driver.feed(ParsedInputV1::Select(vec![face_operand.clone()]));
    assert!(matches!(
        s_face.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCurve,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::InvalidSelection,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    let s_vert = driver.feed(ParsedInputV1::SelectCurve(ExactCurveSelectionV1 {
        operand: vertex_operand.clone(),
        object_name: "VertexOperand".to_owned(),
        source: ExactRadiusSource::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 3.0,
        },
    }));
    assert!(matches!(
        s_vert.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCurve,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::InvalidSelection,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    let bad_plan = PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 2, REVISION),
        expected_operands: vec![face_operand],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::DimRadius {
            object_name: "FacePlan".to_owned(),
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            arrow_point: [1.0, 0.0, 0.0],
            text_location: [2.0, 0.0, 0.0],
            leader_points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            radius: 1.0,
            formatted_text: "R1".to_owned(),
            annotation_style: AnnotationStyle::default(),
            is_full_circle: true,
            producer: DimRadiusProducerV1::ExactRadialDimension,
        },
    };
    assert_eq!(
        bad_plan.validate().expect_err("face plan rejected").code,
        ErrorCodeV1::InvalidSelection
    );

    // 2. Document revision advancing during pending resolution clears pending and restores SelectCurve.
    let req = match driver
        .feed(ParsedInputV1::Select(vec![edge_operand(13, 4)]))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let next_rev_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::CurveResolved {
            selection: ExactCurveSelectionV1 {
                operand: edge_operand(13, 4),
                object_name: "RimAtRev3".to_owned(),
                source: ExactRadiusSource::AnalyticCircle {
                    center: [0.0, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    x_axis: [1.0, 0.0, 0.0],
                    radius: 7.0,
                },
            },
        },
    };
    let stale_step = driver
        .session
        .feed(reply_event(
            correlation_for(SESSION, driver.next_request, REVISION + 1),
            next_rev_reply,
        ))
        .expect("advancing document revision restores SelectCurve");
    driver.next_request += 1;
    assert!(matches!(
        stale_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCurve,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::StaleRevision,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    assert!(driver.session.pending_service().is_none());
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::SelectCurve));

    // Caller can immediately reselect at the new revision!
    let reselect = driver
        .session
        .feed(event(
            correlation_for(SESSION, driver.next_request, REVISION + 1),
            ParsedInputV1::SelectCurve(ExactCurveSelectionV1 {
                operand: edge_operand(13, 4),
                object_name: "RimAtRev4".to_owned(),
                source: ExactRadiusSource::AnalyticCircle {
                    center: [0.0, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    x_axis: [1.0, 0.0, 0.0],
                    radius: 9.0,
                },
            }),
        ))
        .expect("reselection at new revision succeeds");
    assert!(matches!(
        reselect.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimLocation,
            diagnostic: None,
            ..
        }
    ));
}

#[test]
fn duplicate_old_service_reply_at_newer_revision_preserves_pending_and_leader_points_must_match() {
    let mut driver = Driver::new(DimRadiusOptionsV1::default());
    let req1 = match driver
        .feed(ParsedInputV1::Select(vec![edge_operand(14, 1)]))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    // Retryable refusal moves session back to SelectCurve; select a second edge (service_request_id = 2).
    let refusal_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req1.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::NonCircularCurve,
                correlation: None,
                field: FamilyFieldV1::CurveSelection,
                diagnostic: "DimRadius: 'Edge1' is not circular".to_owned(),
                retryable: true,
            },
        }),
    };
    let _ = driver.reply(refusal_reply);
    let req2 = match driver
        .feed(ParsedInputV1::Select(vec![edge_operand(14, 2)]))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService 2, got {other:?}"),
    };
    assert_eq!(req2.correlation.service_request_id, 2);

    // Duplicate reply for request 1 at document revision + 1 must return ReplyMismatch
    // WITHOUT clearing pending request 2!
    let stale_dup = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req1.correlation,
        result: FamilyServiceResultV1::CurveResolved {
            selection: ExactCurveSelectionV1 {
                operand: edge_operand(14, 1),
                object_name: "DupEdge1".to_owned(),
                source: ExactRadiusSource::AnalyticCircle {
                    center: [0.0, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    x_axis: [1.0, 0.0, 0.0],
                    radius: 5.0,
                },
            },
        },
    };
    let dup_err = driver
        .session
        .feed(reply_event(
            correlation_for(SESSION, driver.next_request, REVISION + 1),
            stale_dup,
        ))
        .expect_err("duplicate old request reply must fail with ReplyMismatch");
    assert_eq!(dup_err.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(
        driver
            .session
            .pending_service()
            .expect("req2 must still be pending")
            .correlation
            .service_request_id,
        2
    );

    // Plan with collapsed leader_points [center, center, center] fails validation.
    let bad_leader_plan = PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 2, REVISION),
        expected_operands: vec![operand(15)],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::DimRadius {
            object_name: "CollapsedLeader".to_owned(),
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            arrow_point: [1.0, 0.0, 0.0],
            text_location: [2.0, 0.0, 0.0],
            leader_points: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]],
            radius: 1.0,
            formatted_text: "R1".to_owned(),
            annotation_style: AnnotationStyle::default(),
            is_full_circle: true,
            producer: DimRadiusProducerV1::ExactRadialDimension,
        },
    };
    assert_eq!(
        bad_leader_plan
            .validate()
            .expect_err("collapsed leader rejected")
            .code,
        ErrorCodeV1::InvalidCurveData
    );
}
