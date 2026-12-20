//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `DimCurveLength` V1 command session (#956).

use narwhal_pure_core::detmath::DetMath;
use std::collections::HashMap;
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};

use narwhal_command_core::other_commands::dim_curve_length::v1::*;
use narwhal_pure_core::arclength::nurbs_curve_length;
use narwhal_pure_core::dim_curve_length::{
    AnnotationPlacement, AnnotationStyleSpec, CurveTarget, CurveTargetRef, DimCurveLengthType,
    ExactCurve, FieldStatus, MISSING_FIELD_MARKER,
};
use narwhal_pure_core::unitformat::DisplayMode;

const SESSION: u64 = 956;
const DOCUMENT: [u8; 16] = [56; 16];
const REVISION: u64 = 12;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn input_with_options(
    request_id: u64,
    revision: u64,
    operands: Vec<OperandRefV1>,
    options: DimCurveLengthOptionsV1,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, request_id, revision),
        operands,
        frame: None,
        family: FamilyInputV1 {
            operation: DimCurveLengthOperationV1::DimCurveLength,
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
    revision: u64,
    session_id: u64,
}

impl Driver {
    fn new() -> Self {
        Self::with_options(Vec::new(), DimCurveLengthOptionsV1::default())
    }

    fn with_options(operands: Vec<OperandRefV1>, options: DimCurveLengthOptionsV1) -> Self {
        let (session, step) = Session::begin(input_with_options(1, REVISION, operands, options))
            .expect("valid begin snapshot");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        assert_eq!(step.correlation.request_id, 1);
        Self {
            session,
            next_request: 2,
            revision: REVISION,
            session_id: SESSION,
        }
    }

    fn correlation(&self) -> CorrelationV1 {
        correlation_for(self.session_id, self.next_request, self.revision)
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

    fn try_reply(&mut self, reply: ServiceReplyV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(reply_event(self.correlation(), reply));
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        self.try_reply(reply).expect("accepted service reply")
    }
}

fn rational_circle_r(r: f64) -> ExactCurve {
    let w = FRAC_1_SQRT_2;
    let q = FRAC_PI_2;
    let knots = vec![
        0.0,
        0.0,
        q,
        q,
        2.0 * q,
        2.0 * q,
        3.0 * q,
        3.0 * q,
        4.0 * q,
        4.0 * q,
    ];
    let pts = [
        (r, 0.0, 1.0),
        (r * w, r * w, w),
        (0.0, r, 1.0),
        (-r * w, r * w, w),
        (-r, 0.0, 1.0),
        (-r * w, -r * w, w),
        (0.0, -r, 1.0),
        (r * w, -r * w, w),
        (r, 0.0, 1.0),
    ];
    let cvs = pts
        .iter()
        .flat_map(|&(wx, wy, wt)| [wx, wy, 0.0, wt])
        .collect();
    ExactCurve::Nurbs {
        order: 3,
        knots,
        cvs,
        rational: true,
    }
}

fn coarse_circle_polyline(r: f64, segments: usize) -> Vec<[f64; 3]> {
    (0..=segments)
        .map(|i| {
            let theta = TAU * (i as f64) / (segments as f64);
            [r * theta.dcos(), r * theta.dsin(), 0.0]
        })
        .collect()
}

fn prompt(step: &StepV1) -> FamilyPromptV1 {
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

fn ready(step: &StepV1) -> PlanV1 {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => plan.clone(),
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn assert_rel_close(actual: f64, expected: f64, rel_tol: f64, label: &str) {
    let rel_err = (actual - expected).abs() / expected.abs().max(1.0);
    assert!(
        rel_err <= rel_tol,
        "{label}: actual={actual:.16}, expected={expected:.16}, rel_err={rel_err:e} > {rel_tol:e}"
    );
}

#[test]
fn text_flow_emits_one_live_field_annotation_in_one_undo_step() {
    let mut driver = Driver::new();
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::SelectCurveOrEdge)
    );

    let step = driver.feed(ParsedInputV1::Option(DimCurveLengthOptionV1::Type(
        DimCurveLengthType::Text,
    )));
    assert_eq!(prompt(&step), FamilyPromptV1::SelectCurveOrEdge);
    assert_eq!(
        driver.session.options().placement_type,
        DimCurveLengthType::Text
    );

    let curve_op = OperandRefV1 {
        object_id: [1u8; 16],
        revision: 3,
        component: None,
    };
    let step = driver.feed(ParsedInputV1::SelectCurve {
        operand: curve_op.clone(),
        target: CurveTarget::with_display_polyline(
            rational_circle_r(1.0),
            coarse_circle_polyline(1.0, 8),
        ),
    });
    assert_eq!(prompt(&step), FamilyPromptV1::TextPoint);

    let plan = ready(&driver.feed(ParsedInputV1::Point([2.0, 2.0, 0.0])));
    plan.validate().expect("valid text plan");
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(plan.expected_operands, vec![curve_op]);
    assert!(plan.consume_ids.is_empty());

    match &plan.family {
        FamilyPlanV1::DimCurveLength {
            field,
            placement_type,
            producer,
            ..
        } => {
            assert_eq!(*placement_type, DimCurveLengthType::Text);
            assert_eq!(
                *producer,
                DimCurveLengthProducerV1::ExactLiveCurveLengthField
            );
            assert_eq!(
                *field.placement(),
                AnnotationPlacement::Text {
                    position: [2.0, 2.0, 0.0]
                }
            );
            let exact = field.exact_length().expect("resolved length");
            assert_rel_close(exact, TAU, 1e-9, "circle r=1 in Text flow");
            assert_eq!(field.render_text(), "6.28");
        }
    }
    assert!(driver.session.is_closed());
}

#[test]
fn leader_flow_collects_arrow_and_further_points_until_enter() {
    let mut driver = Driver::new();
    let curve_op = OperandRefV1 {
        object_id: [2u8; 16],
        revision: 5,
        component: None,
    };
    let step = driver.feed(ParsedInputV1::Select(vec![curve_op.clone()]));
    let req = match step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        req.correlation.kind,
        FamilyServiceKindV1::ResolveCurveGeometry
    );

    let reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::CurveGeometryResolved {
            target: CurveTarget::with_display_polyline(
                rational_circle_r(1.0),
                coarse_circle_polyline(1.0, 6),
            ),
        },
    };
    let step = driver.reply(reply);
    assert_eq!(prompt(&step), FamilyPromptV1::LeaderArrowPoint);

    let step = driver.feed(ParsedInputV1::Point([1.0, 0.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::LeaderNextPoint);

    // Pressing Enter with only 1 leader point must retry with a diagnostic, not commit.
    let retry_step = driver.feed(ParsedInputV1::Enter);
    match retry_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::LeaderNextPoint);
            assert_eq!(err.code, ErrorCodeV1::InvalidPlacement);
            assert!(err.retryable);
        }
        other => panic!("expected retry at LeaderNextPoint, got {other:?}"),
    }

    // Add two further leader points, then Enter to commit.
    let step = driver.feed(ParsedInputV1::Point([3.0, 2.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::LeaderNextPoint);
    let step = driver.feed(ParsedInputV1::Point([5.0, 2.0, 0.0]));
    assert_eq!(prompt(&step), FamilyPromptV1::LeaderNextPoint);

    let plan = ready(&driver.feed(ParsedInputV1::Enter));
    plan.validate().expect("valid leader plan");
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    match &plan.family {
        FamilyPlanV1::DimCurveLength {
            field,
            placement_type,
            ..
        } => {
            assert_eq!(*placement_type, DimCurveLengthType::Leader);
            assert_eq!(
                *field.placement(),
                AnnotationPlacement::Leader {
                    points: vec![[1.0, 0.0, 0.0], [3.0, 2.0, 0.0], [5.0, 2.0, 0.0]]
                }
            );
            let exact = field.exact_length().expect("resolved length");
            assert_rel_close(exact, TAU, 1e-9, "circle r=1 in Leader flow");
        }
    }
    assert!(driver.session.is_closed());
}

#[test]
fn master_edge_and_helix_and_cubic_nurbs_measure_exact_lengths() {
    // Analytic master solid edge (not proxy triangle edge).
    let solid_id = [11u8; 16];
    let edge_op = OperandRefV1 {
        object_id: solid_id,
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: solid_id,
            kind: ComponentKindV1::Edge,
            occurrence: 4,
            revision: 1,
        }),
    };
    let mut driver = Driver::with_options(
        Vec::new(),
        DimCurveLengthOptionsV1 {
            placement_type: DimCurveLengthType::Text,
            annotation_style: AnnotationStyleSpec::default(),
        },
    );
    driver.feed(ParsedInputV1::SelectCurve {
        operand: edge_op,
        target: CurveTarget::with_display_polyline(
            ExactCurve::MasterEdge {
                owner_id: solid_id,
                edge_index: 4,
                curve: Box::new(ExactCurve::Arc {
                    radius: 3.0,
                    sweep_radians: PI,
                }),
            },
            vec![[3.0, 0.0, 0.0], [-3.0, 0.0, 0.0]],
        ),
    });
    let plan = ready(&driver.feed(ParsedInputV1::Point([0.0, 4.0, 0.0])));
    match &plan.family {
        FamilyPlanV1::DimCurveLength { field, .. } => {
            assert_eq!(*field.target(), CurveTargetRef::master_edge(solid_id, 4));
            assert_rel_close(
                field.exact_length().unwrap(),
                3.0 * PI,
                1e-9,
                "master edge arc",
            );
        }
    }

    // Helix and degree-3 NURBS curve via session.
    let mut helix_driver = Driver::with_options(
        Vec::new(),
        DimCurveLengthOptionsV1 {
            placement_type: DimCurveLengthType::Text,
            annotation_style: AnnotationStyleSpec::default(),
        },
    );
    helix_driver.feed(ParsedInputV1::SelectCurve {
        operand: OperandRefV1 {
            object_id: [12u8; 16],
            revision: 1,
            component: None,
        },
        target: CurveTarget::exact_only(ExactCurve::Helix {
            radius: 2.0,
            pitch: 1.5,
            turns: 3.0,
        }),
    });
    let helix_plan = ready(&helix_driver.feed(ParsedInputV1::Point([0.0, 0.0, 1.0])));
    let expected_helix = 3.0 * ((TAU * 2.0_f64).dpowi(2) + 1.5_f64.dpowi(2)).sqrt();
    match &helix_plan.family {
        FamilyPlanV1::DimCurveLength { field, .. } => {
            assert_rel_close(
                field.exact_length().unwrap(),
                expected_helix,
                1e-9,
                "helix session",
            );
        }
    }

    let knots = vec![0.0, 0.0, 0.0, 1.0, 2.0, 2.0, 2.0];
    let cvs = vec![
        0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 1.0, 2.0, -1.0, 1.0, 1.0, 3.0, 2.0, 2.0, 1.0, 4.0, 0.0,
        3.0, 1.0,
    ];
    let ref_len = nurbs_curve_length(4, &knots, &cvs, false).unwrap();
    let mut nurbs_driver = Driver::with_options(
        Vec::new(),
        DimCurveLengthOptionsV1 {
            placement_type: DimCurveLengthType::Text,
            annotation_style: AnnotationStyleSpec::default(),
        },
    );
    nurbs_driver.feed(ParsedInputV1::SelectCurve {
        operand: OperandRefV1 {
            object_id: [13u8; 16],
            revision: 1,
            component: None,
        },
        target: CurveTarget::exact_only(ExactCurve::Nurbs {
            order: 4,
            knots,
            cvs,
            rational: false,
        }),
    });
    let nurbs_plan = ready(&nurbs_driver.feed(ParsedInputV1::Point([2.0, 2.0, 2.0])));
    match &nurbs_plan.family {
        FamilyPlanV1::DimCurveLength { field, .. } => {
            assert_rel_close(
                field.exact_length().unwrap(),
                ref_len,
                1e-9,
                "degree-3 NURBS session",
            );
        }
    }
}

#[test]
fn cancel_at_any_prompt_or_service_leaves_document_unchanged() {
    // 1. Cancel at Prompt 1.
    let mut d1 = Driver::new();
    let s1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(s1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());

    // 2. Enter at Prompt 1 also cancels.
    let mut d2 = Driver::new();
    let s2 = d2.feed(ParsedInputV1::Enter);
    assert_eq!(s2.outcome, StepOutcomeV1::Cancelled);
    assert!(d2.session.is_closed());

    // 3. Cancel during AwaitService.
    let op = OperandRefV1 {
        object_id: [21u8; 16],
        revision: 1,
        component: None,
    };
    let mut d3 = Driver::with_options(vec![op.clone()], DimCurveLengthOptionsV1::default());
    assert!(d3.session.pending_service().is_some());
    let s3 = d3.feed(ParsedInputV1::Cancel);
    assert_eq!(s3.outcome, StepOutcomeV1::Cancelled);
    assert!(d3.session.is_closed());
    assert!(d3.session.pending_service().is_none());

    // 4. Cancel at TextPoint.
    let mut d4 = Driver::with_options(
        Vec::new(),
        DimCurveLengthOptionsV1 {
            placement_type: DimCurveLengthType::Text,
            annotation_style: AnnotationStyleSpec::default(),
        },
    );
    d4.feed(ParsedInputV1::SelectCurve {
        operand: op.clone(),
        target: CurveTarget::exact_only(rational_circle_r(1.0)),
    });
    assert_eq!(d4.session.prompt(), Some(FamilyPromptV1::TextPoint));
    let s4 = d4.feed(ParsedInputV1::Cancel);
    assert_eq!(s4.outcome, StepOutcomeV1::Cancelled);
    assert!(d4.session.is_closed());

    // 5. Cancel at LeaderArrowPoint and at LeaderNextPoint after picking points.
    let mut d5 = Driver::new();
    d5.feed(ParsedInputV1::SelectCurve {
        operand: op.clone(),
        target: CurveTarget::exact_only(rational_circle_r(1.0)),
    });
    assert_eq!(d5.session.prompt(), Some(FamilyPromptV1::LeaderArrowPoint));
    d5.feed(ParsedInputV1::Point([1.0, 0.0, 0.0]));
    d5.feed(ParsedInputV1::Point([2.0, 1.0, 0.0]));
    assert_eq!(d5.session.prompt(), Some(FamilyPromptV1::LeaderNextPoint));
    let s5 = d5.feed(ParsedInputV1::Cancel);
    assert_eq!(s5.outcome, StepOutcomeV1::Cancelled);
    assert!(d5.session.is_closed());
}

#[test]
fn options_type_and_annotation_style_persist_in_session_state() {
    let mut driver = Driver::new();

    // Change AnnotationStyle and Type via Text and Option variants.
    driver.feed(ParsedInputV1::Text("AnnotationStyle=ShopDim".to_owned()));
    driver.feed(ParsedInputV1::Option(
        DimCurveLengthOptionV1::AnnotationStyleSpec(AnnotationStyleSpec {
            style_name: "ShopDim".to_owned(),
            display_mode: DisplayMode::Decimal,
            precision: 3,
            prefix: "Len ".to_owned(),
            suffix: " m".to_owned(),
            text_height: 2.0,
            arrow_size: 1.0,
        }),
    ));
    driver.feed(ParsedInputV1::Text("Type=Text".to_owned()));
    assert_eq!(
        driver.session.options().placement_type,
        DimCurveLengthType::Text
    );
    assert_eq!(
        driver.session.options().annotation_style.style_name,
        "ShopDim"
    );

    // Select curve -> goes to TextPoint because Type=Text persisted.
    let op = OperandRefV1 {
        object_id: [31u8; 16],
        revision: 1,
        component: None,
    };
    let step = driver.feed(ParsedInputV1::SelectCurve {
        operand: op.clone(),
        target: CurveTarget::exact_only(rational_circle_r(1.0)),
    });
    assert_eq!(prompt(&step), FamilyPromptV1::TextPoint);

    // Switching Type at Prompt 2 switches prompt cleanly while preserving AnnotationStyle!
    let step = driver.feed(ParsedInputV1::Text("Type=Leader".to_owned()));
    assert_eq!(prompt(&step), FamilyPromptV1::LeaderArrowPoint);
    assert_eq!(
        driver.session.options().annotation_style.style_name,
        "ShopDim"
    );
    let step = driver.feed(ParsedInputV1::Option(DimCurveLengthOptionV1::Type(
        DimCurveLengthType::Text,
    )));
    assert_eq!(prompt(&step), FamilyPromptV1::TextPoint);

    let persisted = driver.session.options().clone();
    let plan = ready(&driver.feed(ParsedInputV1::Point([1.0, 2.0, 0.0])));
    match &plan.family {
        FamilyPlanV1::DimCurveLength { field, style, .. } => {
            assert_eq!(style.style_name, "ShopDim");
            assert_eq!(field.render_text(), "Len 6.283 m");
        }
    }

    // Reusing persisted options in a subsequent session retains them.
    let follow_up = Driver::with_options(Vec::new(), persisted);
    assert_eq!(
        follow_up.session.options().placement_type,
        DimCurveLengthType::Text
    );
    assert_eq!(
        follow_up.session.options().annotation_style.style_name,
        "ShopDim"
    );
}

#[test]
fn live_field_from_plan_updates_on_edit_and_marks_missing_on_delete() {
    let curve_id = [44u8; 16];
    let op = OperandRefV1 {
        object_id: curve_id,
        revision: 1,
        component: None,
    };
    let mut driver = Driver::with_options(
        Vec::new(),
        DimCurveLengthOptionsV1 {
            placement_type: DimCurveLengthType::Text,
            annotation_style: AnnotationStyleSpec {
                precision: 4,
                ..AnnotationStyleSpec::default()
            },
        },
    );
    driver.feed(ParsedInputV1::SelectCurve {
        operand: op,
        target: CurveTarget::with_display_polyline(
            rational_circle_r(1.0),
            coarse_circle_polyline(1.0, 8),
        ),
    });
    let plan = ready(&driver.feed(ParsedInputV1::Point([0.0, 2.0, 0.0])));
    let FamilyPlanV1::DimCurveLength { mut field, .. } = plan.family;

    let mut doc = HashMap::new();
    let target_ref = CurveTargetRef::curve(curve_id);
    doc.insert(
        target_ref,
        CurveTarget::with_display_polyline(rational_circle_r(2.0), coarse_circle_polyline(2.0, 8)),
    );
    field.recompute(|r| doc.get(r).cloned());
    assert_rel_close(field.exact_length().unwrap(), 2.0 * TAU, 1e-9, "edited r=2");
    assert_eq!(field.render_text(), "12.5664");

    doc.remove(&target_ref);
    field.recompute(|r| doc.get(r).cloned());
    assert_eq!(*field.status(), FieldStatus::Missing);
    assert_eq!(field.render_text(), MISSING_FIELD_MARKER);
}

#[test]
fn invalid_selection_and_correlation_errors_preserve_session_state() {
    let mut driver = Driver::new();
    // Face subobject selection is rejected.
    let face_op = OperandRefV1 {
        object_id: [50u8; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [50u8; 16],
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: 1,
        }),
    };
    let err = driver
        .try_feed(ParsedInputV1::Select(vec![face_op]))
        .expect_err("face subobject must be refused");
    assert_eq!(err.code, ErrorCodeV1::InvalidSelection);
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::SelectCurveOrEdge)
    );

    // Non-finite point is rejected without advancing watermark.
    let bad_pt = driver
        .try_feed(ParsedInputV1::Point([f64::NAN, 0.0, 0.0]))
        .expect_err("non-finite point rejected");
    assert_eq!(bad_pt.code, ErrorCodeV1::NonFinite);
    assert_eq!(driver.session.correlation().request_id, 1);

    // Empty selection is retryable at SelectCurveOrEdge.
    let empty_step = driver.feed(ParsedInputV1::Select(Vec::new()));
    match empty_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(d),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::SelectCurveOrEdge);
            assert_eq!(d.code, ErrorCodeV1::InvalidSelection);
            assert!(d.retryable);
        }
        other => panic!("expected retryable diagnostic, got {other:?}"),
    }
}

#[test]
fn plan_validate_rejects_mismatched_style_and_session_recovers_from_revision_change() {
    // 1. Mismatched style in PlanV1 is rejected by PlanV1::validate.
    let mut driver = Driver::with_options(
        Vec::new(),
        DimCurveLengthOptionsV1 {
            placement_type: DimCurveLengthType::Text,
            annotation_style: AnnotationStyleSpec::default(),
        },
    );
    driver.feed(ParsedInputV1::SelectCurve {
        operand: OperandRefV1 {
            object_id: [60u8; 16],
            revision: 1,
            component: None,
        },
        target: CurveTarget::exact_only(rational_circle_r(1.0)),
    });
    let mut plan = ready(&driver.feed(ParsedInputV1::Point([1.0, 1.0, 0.0])));
    let FamilyPlanV1::DimCurveLength { ref mut style, .. } = plan.family;
    style.precision = 4;
    assert_eq!(plan.validate().unwrap_err().code, ErrorCodeV1::InvalidStyle);

    // 2. Mismatched MasterEdge in service reply leaves pending intact and accepts corrected reply.
    let solid_id = [61u8; 16];
    let edge4_op = OperandRefV1 {
        object_id: solid_id,
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: solid_id,
            kind: ComponentKindV1::Edge,
            occurrence: 4,
            revision: 1,
        }),
    };
    let mut edge_driver = Driver::with_options(
        Vec::new(),
        DimCurveLengthOptionsV1 {
            placement_type: DimCurveLengthType::Text,
            annotation_style: AnnotationStyleSpec::default(),
        },
    );
    let req = match edge_driver
        .feed(ParsedInputV1::Select(vec![edge4_op]))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let wrong_edge = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::CurveGeometryResolved {
            target: CurveTarget::exact_only(ExactCurve::MasterEdge {
                owner_id: solid_id,
                edge_index: 5,
                curve: Box::new(ExactCurve::Line {
                    start: [0.0, 0.0, 0.0],
                    end: [2.0, 0.0, 0.0],
                }),
            }),
        },
    };
    assert_eq!(
        edge_driver.try_reply(wrong_edge).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert!(edge_driver.session.pending_service().is_some());

    // 3. Wrong service_request_id at newer document revision must NOT clear pending request.
    edge_driver.revision += 1;
    let mut wrong_id = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::CurveGeometryResolved {
            target: CurveTarget::exact_only(ExactCurve::MasterEdge {
                owner_id: solid_id,
                edge_index: 4,
                curve: Box::new(ExactCurve::Line {
                    start: [0.0, 0.0, 0.0],
                    end: [2.0, 0.0, 0.0],
                }),
            }),
        },
    };
    wrong_id.correlation.service_request_id += 1;
    assert_eq!(
        edge_driver.try_reply(wrong_id).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert!(edge_driver.session.pending_service().is_some());

    // Matching reply at newer document revision recovers to SelectCurveOrEdge.
    let corr_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::CurveGeometryResolved {
            target: CurveTarget::exact_only(ExactCurve::MasterEdge {
                owner_id: solid_id,
                edge_index: 4,
                curve: Box::new(ExactCurve::Line {
                    start: [0.0, 0.0, 0.0],
                    end: [2.0, 0.0, 0.0],
                }),
            }),
        },
    };
    let recovered = edge_driver.reply(corr_reply);
    match recovered.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::SelectCurveOrEdge);
            assert_eq!(err.code, ErrorCodeV1::StaleRevision);
            assert!(err.retryable);
        }
        other => panic!("expected recovery to SelectCurveOrEdge, got {other:?}"),
    }
    assert!(edge_driver.session.pending_service().is_none());

    // 4. Document revision advancing after curve measurement preserves text option & resets.
    edge_driver.feed(ParsedInputV1::SelectCurve {
        operand: OperandRefV1 {
            object_id: [62u8; 16],
            revision: edge_driver.revision,
            component: None,
        },
        target: CurveTarget::exact_only(rational_circle_r(1.0)),
    });
    assert_eq!(
        edge_driver.session.prompt(),
        Some(FamilyPromptV1::TextPoint)
    );
    edge_driver.revision += 1;
    let post_edit = edge_driver.feed(ParsedInputV1::Text("Type=Leader".to_owned()));
    assert_eq!(
        edge_driver.session.options().placement_type,
        DimCurveLengthType::Leader
    );
    match post_edit.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::SelectCurveOrEdge);
            assert_eq!(err.code, ErrorCodeV1::StaleRevision);
            assert!(err.retryable);
        }
        other => panic!("expected reset to SelectCurveOrEdge, got {other:?}"),
    }
}
