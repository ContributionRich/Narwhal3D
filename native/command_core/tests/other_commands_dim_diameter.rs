//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `DimDiameter` V1 session (#957).

use narwhal_command_core::other_commands::dim_diameter::v1::*;
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::dim_diameter::{
    DiameterTarget, DisplayProxyMesh, MasterEdgeGeometry, NonCircularKind,
};

const SESSION: u64 = 957;
const DOCUMENT: [u8; 16] = [0x57; 16];
const REVISION: u64 = 12;

fn object_id(tag: u8) -> ObjectIdV1 {
    [tag; 16]
}

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn base_input(request_id: u64, revision: u64) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, request_id, revision),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            cplane: CPlaneFrameV1::WORLD_TOP,
            options: DimDiameterOptionsV1::default(),
            preselected: None,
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

struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
    session_id: u64,
}

impl Driver {
    fn new() -> Self {
        Self::with_input(base_input(1, REVISION))
    }

    fn with_input(input: InputV1) -> Self {
        let session_id = input.correlation.session_id;
        let revision = input.correlation.document_revision;
        let (session, step) = Session::begin(input).expect("valid initial snapshot");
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
        let res = self.session.feed(event(self.correlation(), parsed));
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }
}

fn nurbs_circle_xy(center: Point3, r: f64) -> DiameterTarget {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let pts = [
        [1.0, 0.0, 0.0, 1.0],
        [1.0, 1.0, 0.0, w],
        [0.0, 1.0, 0.0, 1.0],
        [-1.0, 1.0, 0.0, w],
        [-1.0, 0.0, 0.0, 1.0],
        [-1.0, -1.0, 0.0, w],
        [0.0, -1.0, 0.0, 1.0],
        [1.0, -1.0, 0.0, w],
        [1.0, 0.0, 0.0, 1.0],
    ];
    let mut cvs = Vec::with_capacity(36);
    for [px, py, pz, pw] in pts {
        let x = center[0] + r * px;
        let y = center[1] + r * py;
        let z = center[2] + r * pz;
        cvs.extend_from_slice(&[x * pw, y * pw, z * pw, pw]);
    }
    DiameterTarget::NurbsCurve {
        order: 3,
        knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
        cvs,
        rational: true,
    }
}

fn nurbs_ellipse_xy(center: Point3, rx: f64, ry: f64) -> DiameterTarget {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let pts = [
        [1.0, 0.0, 0.0, 1.0],
        [1.0, 1.0, 0.0, w],
        [0.0, 1.0, 0.0, 1.0],
        [-1.0, 1.0, 0.0, w],
        [-1.0, 0.0, 0.0, 1.0],
        [-1.0, -1.0, 0.0, w],
        [0.0, -1.0, 0.0, 1.0],
        [1.0, -1.0, 0.0, w],
        [1.0, 0.0, 0.0, 1.0],
    ];
    let mut cvs = Vec::with_capacity(36);
    for [px, py, pz, pw] in pts {
        let x = center[0] + rx * px;
        let y = center[1] + ry * py;
        let z = center[2] + pz;
        cvs.extend_from_slice(&[x * pw, y * pw, z * pw, pw]);
    }
    DiameterTarget::NurbsCurve {
        order: 3,
        knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
        cvs,
        rational: true,
    }
}

#[test]
fn acceptance_circle_r12_5_gives_diameter_25_in_one_undo_step() {
    let mut driver = Driver::new();
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::SelectCircularCurve)
    );

    let operand = OperandRefV1 {
        object_id: object_id(1),
        revision: 3,
        component: None,
    };
    let step = driver.feed(ParsedInputV1::SelectCircularTarget(
        SelectedCurveOperandV1 {
            operand,
            geometry: nurbs_circle_xy([0.0, 0.0, 0.0], 12.5),
        },
    ));
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert_eq!(*prompt, FamilyPromptV1::DimensionLocation);
            assert!(diagnostic.is_none());
        }
        other => panic!("expected DimensionLocation prompt, got {other:?}"),
    }

    let step = driver.feed(ParsedInputV1::DimensionLocation([20.0, 0.0, 0.0]));
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert!(driver.session.is_closed());
    assert_eq!(
        driver.session.history_intent(),
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(plan.expected_operands, vec![operand]);
    assert!(plan.consume_ids.is_empty());

    match &plan.family {
        FamilyPlanV1::DimDiameter {
            diameter,
            radius,
            formatted_text,
            line_start,
            circle_point,
            line_end,
            text_location,
            ..
        } => {
            assert!((*radius - 12.5).abs() <= 1e-12);
            assert!((*diameter - 25.0).abs() <= 1e-12);
            assert_eq!(formatted_text, "Ø25");
            assert!((line_start[0] + 12.5).abs() <= 1e-12);
            assert!((circle_point[0] - 12.5).abs() <= 1e-12);
            assert_eq!(*text_location, [20.0, 0.0, 0.0]);
            assert_eq!(*line_end, [20.0, 0.0, 0.0]);
        }
    }
}

#[test]
fn acceptance_drilled_box_hole_edge_ignores_display_proxy() {
    let mut driver = Driver::new();
    let hole_radius = 6.25;
    let expected_diameter = 2.0 * hole_radius;

    // Deliberately coarse octagonal proxy with distorted radius 5.0.
    let mut proxy_verts = Vec::new();
    for i in 0..8 {
        let a = (i as f64) * std::f64::consts::FRAC_PI_4;
        proxy_verts.push([5.0 * a.dcos(), 5.0 * a.dsin(), 10.0]);
    }
    let proxy = DisplayProxyMesh {
        vertices: proxy_verts,
        triangles: vec![[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 5]],
    };

    let hole_operand = OperandRefV1 {
        object_id: object_id(2),
        revision: 9,
        component: Some(ComponentRefV1 {
            owner_id: object_id(2),
            kind: ComponentKindV1::Edge,
            occurrence: 4,
            revision: 9,
        }),
    };

    let step = driver.feed(ParsedInputV1::SelectCircularTarget(
        SelectedCurveOperandV1 {
            operand: hole_operand,
            geometry: DiameterTarget::SolidMasterEdge {
                master: MasterEdgeGeometry::CylinderFaceEdge {
                    cylinder_origin: [4.0, -2.0, 0.0],
                    cylinder_axis: [0.0, 0.0, 1.0],
                    cylinder_radius: hole_radius,
                    edge_plane_origin: [4.0, -2.0, 10.0],
                    edge_plane_normal: [0.0, 0.0, 1.0],
                },
                display_proxy: Some(proxy),
            },
        },
    ));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimensionLocation,
            ..
        }
    ));

    let step = driver.feed(ParsedInputV1::DimensionLocation([18.0, -2.0, 10.0]));
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    match &plan.family {
        FamilyPlanV1::DimDiameter {
            target_operand,
            diameter,
            formatted_text,
            center,
            ..
        } => {
            assert_eq!(*target_operand, hole_operand);
            let rel = (*diameter - expected_diameter).abs() / expected_diameter;
            assert!(rel <= 1e-9, "relative error {rel}");
            assert_eq!(formatted_text, "Ø12.5");
            assert_eq!(*center, [4.0, -2.0, 10.0]);
        }
    }
}

#[test]
fn acceptance_refuses_non_circular_curves_by_name_and_recovers() {
    let mut driver = Driver::new();
    let bad_operand = OperandRefV1 {
        object_id: object_id(3),
        revision: 1,
        component: None,
    };

    let step = driver.feed(ParsedInputV1::SelectCircularTarget(
        SelectedCurveOperandV1 {
            operand: bad_operand,
            geometry: nurbs_ellipse_xy([0.0, 0.0, 0.0], 10.0, 6.0),
        },
    ));
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(*prompt, FamilyPromptV1::SelectCircularCurve);
            assert!(err.retryable);
            assert_eq!(err.code, ErrorCodeV1::NonCircularCurve);
            assert!(err.diagnostic.contains("DimDiameter"));
            assert!(err.diagnostic.contains("Ellipse"));
        }
        other => panic!("expected retryable refusal for Ellipse, got {other:?}"),
    }

    let step2 = driver.feed(ParsedInputV1::SelectCircularTarget(
        SelectedCurveOperandV1 {
            operand: bad_operand,
            geometry: DiameterTarget::NonCircular {
                kind: NonCircularKind::Polyline,
            },
        },
    ));
    match &step2.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(*prompt, FamilyPromptV1::SelectCircularCurve);
            assert!(err.retryable);
            assert!(err.diagnostic.contains("Polyline"));
        }
        other => panic!("expected retryable refusal for Polyline, got {other:?}"),
    }

    // Session recovers when a valid circle is then provided.
    let good = OperandRefV1 {
        object_id: object_id(4),
        revision: 1,
        component: None,
    };
    let step3 = driver.feed(ParsedInputV1::SelectCircularTarget(
        SelectedCurveOperandV1 {
            operand: good,
            geometry: DiameterTarget::AnalyticCircle {
                center: [0.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                radius: 12.5,
            },
        },
    ));
    assert!(matches!(
        step3.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimensionLocation,
            diagnostic: None,
            ..
        }
    ));
}

#[test]
fn acceptance_cancel_at_any_prompt_leaves_document_unchanged() {
    // Cancel at Prompt 1 (SelectCircularCurve)
    let mut d1 = Driver::new();
    let s1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(
        s1.outcome,
        StepOutcomeV1::Cancelled {
            history_intent: HistoryIntentV1::NoNewRecord,
        }
    );
    assert!(d1.session.is_closed());
    assert_eq!(d1.session.history_intent(), HistoryIntentV1::NoNewRecord);
    assert!(d1.session.produced_plan().is_none());
    let closed_err = d1
        .try_feed(ParsedInputV1::Cancel)
        .expect_err("closed session rejects further input");
    assert_eq!(closed_err.code, ErrorCodeV1::AlreadyComplete);

    // Cancel at Prompt 2 (DimensionLocation)
    let mut d2 = Driver::new();
    d2.feed(ParsedInputV1::SelectCircularTarget(
        SelectedCurveOperandV1 {
            operand: OperandRefV1 {
                object_id: object_id(5),
                revision: 1,
                component: None,
            },
            geometry: DiameterTarget::AnalyticCircle {
                center: [0.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                radius: 12.5,
            },
        },
    ));
    assert_eq!(d2.session.prompt(), Some(FamilyPromptV1::DimensionLocation));
    let s2 = d2.feed(ParsedInputV1::Cancel);
    assert_eq!(
        s2.outcome,
        StepOutcomeV1::Cancelled {
            history_intent: HistoryIntentV1::NoNewRecord,
        }
    );
    assert!(d2.session.is_closed());
    assert_eq!(d2.session.history_intent(), HistoryIntentV1::NoNewRecord);
    assert!(d2.session.produced_plan().is_none());

    // Enter at Prompt 2 also cancels without modifying document
    let mut d3 = Driver::new();
    d3.feed(ParsedInputV1::SelectCircularTarget(
        SelectedCurveOperandV1 {
            operand: OperandRefV1 {
                object_id: object_id(6),
                revision: 1,
                component: None,
            },
            geometry: DiameterTarget::AnalyticCircle {
                center: [0.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                radius: 12.5,
            },
        },
    ));
    let s3 = d3.feed(ParsedInputV1::Enter);
    assert_eq!(
        s3.outcome,
        StepOutcomeV1::Cancelled {
            history_intent: HistoryIntentV1::NoNewRecord,
        }
    );
    assert_eq!(d3.session.history_intent(), HistoryIntentV1::NoNewRecord);
}

#[test]
fn acceptance_annotation_style_option_persists_in_session_state() {
    let mut driver = Driver::new();
    let fixed_style = AnnotationStyleV1 {
        name: "FixedDecimal2".to_string(),
        display_mode: DisplayModeV1::Decimal,
        precision: 2,
        suppress_trailing_zeros: false,
    };

    // Set AnnotationStyle at Prompt 1
    let step = driver.feed(ParsedInputV1::AnnotationStyle(fixed_style.clone()));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCircularCurve,
            diagnostic: None,
            ..
        }
    ));
    assert_eq!(driver.session.options().annotation_style, fixed_style);

    // Invalid style is rejected with retryable diagnostic and does NOT clobber persisted style
    let bad_style = AnnotationStyleV1 {
        name: "   ".to_string(),
        display_mode: DisplayModeV1::Decimal,
        precision: 2,
        suppress_trailing_zeros: true,
    };
    let bad_step = driver.feed(ParsedInputV1::AnnotationStyle(bad_style));
    assert!(matches!(
        bad_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCircularCurve,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::InvalidStyle,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    assert_eq!(driver.session.options().annotation_style, fixed_style);

    // Select circle -> style persists to Prompt 2
    driver.feed(ParsedInputV1::SelectCircularTarget(
        SelectedCurveOperandV1 {
            operand: OperandRefV1 {
                object_id: object_id(7),
                revision: 1,
                component: None,
            },
            geometry: DiameterTarget::AnalyticCircle {
                center: [0.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                radius: 12.5,
            },
        },
    ));
    assert_eq!(driver.session.options().annotation_style, fixed_style);

    // Update AnnotationStyle name via text option at Prompt 2, then switch to Fractional
    let frac_style = AnnotationStyleV1 {
        name: "ShopFractional".to_string(),
        display_mode: DisplayModeV1::Fractional,
        precision: 16,
        suppress_trailing_zeros: true,
    };
    let step_p2 = driver.feed(ParsedInputV1::AnnotationStyle(frac_style.clone()));
    assert!(matches!(
        step_p2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimensionLocation,
            diagnostic: None,
            ..
        }
    ));
    assert_eq!(driver.session.options().annotation_style, frac_style);

    let done = driver.feed(ParsedInputV1::DimensionLocation([20.0, 0.0, 0.0]));
    let plan = match done.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    match &plan.family {
        FamilyPlanV1::DimDiameter {
            annotation_style,
            formatted_text,
            ..
        } => {
            assert_eq!(*annotation_style, frac_style);
            assert_eq!(formatted_text, "Ø25");
        }
    }
}

#[test]
fn preselected_circle_advances_to_location_and_non_finite_leaves_watermark_unchanged() {
    let mut input = base_input(1, REVISION);
    input.family.preselected = Some(SelectedCurveOperandV1 {
        operand: OperandRefV1 {
            object_id: object_id(8),
            revision: 2,
            component: None,
        },
        geometry: DiameterTarget::AnalyticCircle {
            center: [1.0, 2.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            radius: 12.5,
        },
    });
    let mut driver = Driver::with_input(input);
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::DimensionLocation)
    );

    let err = driver
        .try_feed(ParsedInputV1::DimensionLocation([f64::NAN, 0.0, 0.0]))
        .expect_err("non-finite location rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    // Watermark did NOT advance, so request_id 2 can be resent cleanly.
    let ok = driver.feed(ParsedInputV1::DimensionLocation([20.0, 2.0, 0.0]));
    assert!(matches!(ok.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn rejects_non_edge_components_stale_revision_after_selection_and_invalid_plans() {
    // 1. Face or Vertex component reference paired with SolidMasterEdge is rejected.
    let mut driver = Driver::new();
    for kind in [ComponentKindV1::Face, ComponentKindV1::Vertex] {
        let bad = SelectedCurveOperandV1 {
            operand: OperandRefV1 {
                object_id: object_id(9),
                revision: 1,
                component: Some(ComponentRefV1 {
                    owner_id: object_id(9),
                    kind,
                    occurrence: 1,
                    revision: 1,
                }),
            },
            geometry: DiameterTarget::SolidMasterEdge {
                master: MasterEdgeGeometry::CylinderFaceEdge {
                    cylinder_origin: [0.0, 0.0, 0.0],
                    cylinder_axis: [0.0, 0.0, 1.0],
                    cylinder_radius: 5.0,
                    edge_plane_origin: [0.0, 0.0, 2.0],
                    edge_plane_normal: [0.0, 0.0, 1.0],
                },
                display_proxy: None,
            },
        };
        let step = driver.feed(ParsedInputV1::SelectCircularTarget(bad));
        assert!(matches!(
            step.outcome,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::SelectCircularCurve,
                diagnostic: Some(ErrorV1 {
                    code: ErrorCodeV1::UnsupportedRoute,
                    retryable: true,
                    ..
                }),
                ..
            }
        ));
    }

    // 2. Advancing document revision after selecting an edge invalidates the cached selection.
    let valid_edge = SelectedCurveOperandV1 {
        operand: OperandRefV1 {
            object_id: object_id(10),
            revision: 4,
            component: Some(ComponentRefV1 {
                owner_id: object_id(10),
                kind: ComponentKindV1::Edge,
                occurrence: 0,
                revision: 4,
            }),
        },
        geometry: DiameterTarget::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            radius: 12.5,
        },
    };
    driver.feed(ParsedInputV1::SelectCircularTarget(valid_edge));
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::DimensionLocation)
    );

    driver.revision += 1;
    let stale_step = driver.feed(ParsedInputV1::DimensionLocation([20.0, 0.0, 0.0]));
    assert!(matches!(
        stale_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCircularCurve,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::StaleRevision,
                retryable: true,
                ..
            }),
            ..
        }
    ));

    // 3. PlanV1::validate rejects consume_ids, NoNewRecord, and diameter != 2 * radius.
    let good_corr = correlation_for(SESSION, 2, REVISION);
    let mut d_ok = Driver::new();
    let step = d_ok.feed(ParsedInputV1::SelectCircularTarget(
        SelectedCurveOperandV1 {
            operand: OperandRefV1 {
                object_id: object_id(11),
                revision: 1,
                component: None,
            },
            geometry: DiameterTarget::AnalyticCircle {
                center: [0.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                radius: 12.5,
            },
        },
    ));
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitInput { .. }));
    let ready_step = d_ok.feed(ParsedInputV1::DimensionLocation([20.0, 0.0, 0.0]));
    let base_plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert!(base_plan.validate().is_ok());

    let mut bad_consume = base_plan.clone();
    bad_consume.consume_ids.push(object_id(11));
    assert!(bad_consume.validate().is_err());

    let mut bad_history = base_plan.clone();
    bad_history.history_intent = HistoryIntentV1::NoNewRecord;
    assert!(bad_history.validate().is_err());

    let mut bad_diam = base_plan;
    bad_diam.correlation = good_corr;
    let FamilyPlanV1::DimDiameter { diameter, .. } = &mut bad_diam.family;
    *diameter = 26.0;
    assert!(bad_diam.validate().is_err());
}
