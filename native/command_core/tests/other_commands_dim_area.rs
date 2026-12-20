//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `DimArea` V1 session (Issue #955).

use narwhal_command_core::other_commands::dim_area::v1::*;
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::dim_area::{
    AnnotationStyle, AreaGeometry, AreaSourceKind, ClosedPlanarCurveSpec, DimAreaPlacement,
    ExactFace, FieldStatus, MeshData, SurfaceRecordData, MISSING_FIELD_TEXT,
};
use narwhal_pure_core::unitformat::DisplayMode;
use std::f64::consts::PI;

const SESSION: u64 = 955;
const DOCUMENT: [u8; 16] = [0x95; 16];
const REVISION: u64 = 12;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn operand(id: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: [id; 16],
        revision: REVISION,
        component: None,
    }
}

fn input_with_options(options: DimAreaOptionsV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 1, REVISION),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: DimAreaOperationV1::DimArea,
            cplane: CPlaneFrameV1::WORLD_TOP,
            options,
        },
    }
}

struct Driver {
    session: Session,
    next_request: u64,
}

impl Driver {
    fn new(options: DimAreaOptionsV1) -> Self {
        let (session, step) = Session::begin(input_with_options(options)).expect("valid begin");
        assert!(matches!(
            step.outcome,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::SelectTarget,
                diagnostic: None,
                ..
            }
        ));
        Self {
            session,
            next_request: 2,
        }
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        let step = self
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: correlation_for(SESSION, self.next_request, REVISION),
                value: EventValueV1::Parsed(parsed),
            })
            .expect("accepted event");
        self.next_request += 1;
        step
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION, self.next_request, REVISION),
            value: EventValueV1::Parsed(parsed),
        });
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn reply(
        &mut self,
        req: &ServiceRequestV1,
        target: OperandRefV1,
        geometry: AreaGeometry,
    ) -> StepV1 {
        let step = self
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: correlation_for(SESSION, self.next_request, REVISION),
                value: EventValueV1::ServiceReply(ServiceReplyV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: req.correlation,
                    result: FamilyServiceResultV1::TargetGeometry { target, geometry },
                }),
            })
            .expect("accepted reply");
        self.next_request += 1;
        step
    }
}

fn await_service(step: &StepV1) -> ServiceRequestV1 {
    match &step.outcome {
        StepOutcomeV1::AwaitService { request } => request.clone(),
        other => panic!("expected AwaitService, got {other:?}"),
    }
}

fn ready_plan(step: &StepV1) -> PlanV1 {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => plan.clone(),
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn box_geometry(dx: f64, dy: f64, dz: f64) -> AreaGeometry {
    let quads = [
        (
            [0.0, 0.0, 0.0],
            [0.0, dy, 0.0],
            [dx, 0.0, 0.0],
            [dx, dy, 0.0],
        ),
        ([0.0, 0.0, dz], [dx, 0.0, dz], [0.0, dy, dz], [dx, dy, dz]),
        (
            [0.0, 0.0, 0.0],
            [dx, 0.0, 0.0],
            [0.0, 0.0, dz],
            [dx, 0.0, dz],
        ),
        ([0.0, dy, 0.0], [0.0, dy, dz], [dx, dy, 0.0], [dx, dy, dz]),
        (
            [0.0, 0.0, 0.0],
            [0.0, 0.0, dz],
            [0.0, dy, 0.0],
            [0.0, dy, dz],
        ),
        ([dx, 0.0, 0.0], [dx, dy, 0.0], [dx, 0.0, dz], [dx, dy, dz]),
    ];
    AreaGeometry::Polysurface {
        faces: quads
            .into_iter()
            .map(|(p00, p10, p01, p11)| ExactFace::NurbsSurface {
                surface: SurfaceRecordData::bilinear_quad(p00, p10, p01, p11),
                orientation_reversed: false,
            })
            .collect(),
        display_mesh: None,
    }
}

fn cylinder_with_proxy(radius: f64, height: f64) -> AreaGeometry {
    let wall =
        SurfaceRecordData::rational_cylinder_wall([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], radius, height)
            .unwrap();
    let bottom =
        ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], radius).unwrap();
    let top = ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, height], [0.0, 0.0, 1.0], radius)
        .unwrap();
    // Coarse octagonal display mesh proxy (area != 6*pi)
    let mut vertices = vec![[0.0, 0.0, 0.0], [0.0, 0.0, height]];
    let segs = 8usize;
    for i in 0..segs {
        let a = 2.0 * PI * (i as f64) / (segs as f64);
        vertices.push([radius * a.dcos(), radius * a.dsin(), 0.0]);
        vertices.push([radius * a.dcos(), radius * a.dsin(), height]);
    }
    let mut triangles = Vec::new();
    for i in 0..segs {
        let next = (i + 1) % segs;
        let b0 = (2 + 2 * i) as u32;
        let t0 = (3 + 2 * i) as u32;
        let b1 = (2 + 2 * next) as u32;
        let t1 = (3 + 2 * next) as u32;
        triangles.push([0, b1, b0]);
        triangles.push([1, t0, t1]);
        triangles.push([b0, b1, t1]);
        triangles.push([b0, t1, t0]);
    }
    AreaGeometry::Polysurface {
        faces: vec![
            ExactFace::NurbsSurface {
                surface: wall,
                orientation_reversed: false,
            },
            ExactFace::PlanarTrimmed {
                outer: bottom,
                holes: Vec::new(),
            },
            ExactFace::PlanarTrimmed {
                outer: top,
                holes: Vec::new(),
            },
        ],
        display_mesh: Some(MeshData {
            vertices,
            triangles,
        }),
    }
}

#[test]
fn leader_flow_cylinder_r1_h2_commits_single_undo_live_field() {
    let mut driver = Driver::new(DimAreaOptionsV1::default());
    let target = operand(1);
    let req = await_service(&driver.feed(ParsedInputV1::Select(vec![target])));
    let step = driver.reply(&req, target, cylinder_with_proxy(1.0, 2.0));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PlaceArrowPoint,
            diagnostic: None,
            ..
        }
    ));

    let step = driver.feed(ParsedInputV1::Point([1.0, 0.0, 1.0]));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PlaceLeaderPoint,
            diagnostic: None,
            ..
        }
    ));

    // Enter without any leader point retries cleanly
    let retry = driver.feed(ParsedInputV1::Enter);
    assert!(matches!(
        retry.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PlaceLeaderPoint,
            diagnostic: Some(ref err),
            ..
        } if err.code == ErrorCodeV1::InvalidPlacement && err.retryable
    ));

    driver.feed(ParsedInputV1::Point([3.0, 0.0, 2.0]));
    driver.feed(ParsedInputV1::Point([5.0, 0.0, 2.0]));
    let plan = ready_plan(&driver.feed(ParsedInputV1::Enter));
    plan.validate().expect("valid plan");
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert!(plan.consume_ids.is_empty());
    assert_eq!(plan.expected_operands, vec![target]);

    match plan.family {
        FamilyPlanV1::DimArea {
            annotation_type,
            mut field,
            producer,
        } => {
            assert_eq!(annotation_type, AnnotationTypeV1::Leader);
            assert_eq!(producer, DimAreaProducerV1::LiveAreaField);
            let want = 6.0 * PI;
            let got = field.exact_area.unwrap();
            assert!((got - want).abs() / want <= 1e-9, "got {got}, want {want}");
            assert_eq!(
                field.placement,
                DimAreaPlacement::Leader {
                    arrow_point: [1.0, 0.0, 1.0],
                    leader_points: vec![[3.0, 0.0, 2.0], [5.0, 0.0, 2.0]],
                }
            );
            // Live recompute on edit (box) and delete (missing)
            assert_eq!(
                field.recompute(|_| Some(box_geometry(10.0, 20.0, 30.0))),
                FieldStatus::Valid
            );
            assert!((field.exact_area.unwrap() - 2200.0).abs() <= 1e-12);
            assert_eq!(field.recompute(|_| None), FieldStatus::Missing);
            assert_eq!(field.render_text().unwrap(), MISSING_FIELD_TEXT);
        }
    }
}

#[test]
fn text_flow_circle_r2_and_option_persistence() {
    let custom_style = AnnotationStyle {
        name: "MetricArea".to_owned(),
        display_mode: DisplayMode::Decimal,
        precision: 2,
        unit_suffix: "mm^2".to_owned(),
        text_height: 3.5,
        arrow_size: 2.0,
    };
    let mut driver = Driver::new(DimAreaOptionsV1::default());
    // Set Type=Text and AnnotationStyle via options at Prompt 1
    driver.feed(ParsedInputV1::Text("Type=Text".to_owned()));
    driver.feed(ParsedInputV1::Option(DimAreaOptionV1::AnnotationStyle(
        custom_style.clone(),
    )));
    assert_eq!(
        driver.session.options().annotation_type,
        AnnotationTypeV1::Text
    );
    assert_eq!(driver.session.options().annotation_style, custom_style);

    // Refuse open curve cleanly while preserving options
    let bad_target = operand(2);
    let req = await_service(&driver.feed(ParsedInputV1::Select(vec![bad_target])));
    let refused = driver.reply(
        &req,
        bad_target,
        AreaGeometry::ClosedPlanarCurve(ClosedPlanarCurveSpec::Polyline {
            points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
        }),
    );
    assert!(matches!(
        refused.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectTarget,
            diagnostic: Some(ref err),
            ..
        } if err.code == ErrorCodeV1::CurveNotClosed && err.retryable
    ));
    // Options persisted across refusal
    assert_eq!(
        driver.session.options().annotation_type,
        AnnotationTypeV1::Text
    );
    assert_eq!(driver.session.options().annotation_style, custom_style);

    // Select valid circle r = 2
    let circle_target = operand(3);
    let req = await_service(&driver.feed(ParsedInputV1::Select(vec![circle_target])));
    let next = driver.reply(
        &req,
        circle_target,
        AreaGeometry::ClosedPlanarCurve(
            ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 2.0).unwrap(),
        ),
    );
    assert!(matches!(
        next.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PlaceTextPoint,
            diagnostic: None,
            ..
        }
    ));

    let plan = ready_plan(&driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0])));
    match plan.family {
        FamilyPlanV1::DimArea {
            annotation_type,
            field,
            ..
        } => {
            assert_eq!(annotation_type, AnnotationTypeV1::Text);
            assert_eq!(field.style, custom_style);
            let want = 4.0 * PI;
            assert!((field.exact_area.unwrap() - want).abs() / want <= 1e-9);
            assert_eq!(field.render_text().unwrap(), "12.57 mm^2");
        }
    }
}

#[test]
fn mesh_target_allowed_and_labelled_as_mesh_area() {
    let mut driver = Driver::new(DimAreaOptionsV1 {
        annotation_type: AnnotationTypeV1::Text,
        annotation_style: AnnotationStyle {
            precision: 1,
            ..AnnotationStyle::default()
        },
    });
    let target = operand(4);
    let req = await_service(&driver.feed(ParsedInputV1::Select(vec![target])));
    driver.reply(
        &req,
        target,
        AreaGeometry::Mesh(MeshData {
            vertices: vec![
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [4.0, 3.0, 0.0],
                [0.0, 3.0, 0.0],
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        }),
    );
    let plan = ready_plan(&driver.feed(ParsedInputV1::Point([2.0, 1.5, 0.0])));
    match plan.family {
        FamilyPlanV1::DimArea { field, .. } => {
            assert_eq!(field.source_kind, AreaSourceKind::Mesh);
            assert!((field.exact_area.unwrap() - 12.0).abs() <= 1e-12);
            assert_eq!(field.render_text().unwrap(), "12.0 (mesh area)");
        }
    }
}

#[test]
fn cancel_at_any_prompt_or_service_leaves_document_unchanged() {
    // Cancel at Prompt 1
    let mut d1 = Driver::new(DimAreaOptionsV1::default());
    let s1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(s1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());
    assert!(d1.try_feed(ParsedInputV1::Enter).is_err());

    // Cancel while awaiting service
    let mut d2 = Driver::new(DimAreaOptionsV1::default());
    d2.feed(ParsedInputV1::Select(vec![operand(5)]));
    let s2 = d2.feed(ParsedInputV1::Cancel);
    assert_eq!(s2.outcome, StepOutcomeV1::Cancelled);
    assert!(d2.session.is_closed());

    // Cancel at Prompt 2 (PlaceArrowPoint)
    let mut d3 = Driver::new(DimAreaOptionsV1::default());
    let req = await_service(&d3.feed(ParsedInputV1::Select(vec![operand(6)])));
    d3.reply(&req, operand(6), box_geometry(10.0, 20.0, 30.0));
    let s3 = d3.feed(ParsedInputV1::Cancel);
    assert_eq!(s3.outcome, StepOutcomeV1::Cancelled);
    assert!(d3.session.is_closed());

    // Cancel at Prompt 2 (PlaceLeaderPoint after partial leader point)
    let mut d4 = Driver::new(DimAreaOptionsV1::default());
    let req = await_service(&d4.feed(ParsedInputV1::Select(vec![operand(7)])));
    d4.reply(&req, operand(7), box_geometry(10.0, 20.0, 30.0));
    d4.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    d4.feed(ParsedInputV1::Point([1.0, 1.0, 0.0]));
    let s4 = d4.feed(ParsedInputV1::Cancel);
    assert_eq!(s4.outcome, StepOutcomeV1::Cancelled);
    assert!(d4.session.is_closed());
}

#[test]
fn switching_type_option_mid_session_persists_and_updates_prompt() {
    let mut driver = Driver::new(DimAreaOptionsV1::default());
    let req = await_service(&driver.feed(ParsedInputV1::Select(vec![operand(8)])));
    let step = driver.reply(&req, operand(8), box_geometry(1.0, 2.0, 3.0));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PlaceArrowPoint,
            ..
        }
    ));

    // Switch from Leader to Text at Prompt 2
    let step = driver.feed(ParsedInputV1::Option(DimAreaOptionV1::Type(
        AnnotationTypeV1::Text,
    )));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PlaceTextPoint,
            ..
        }
    ));
    assert_eq!(
        driver.session.options().annotation_type,
        AnnotationTypeV1::Text
    );

    // Complete as Text
    let plan = ready_plan(&driver.feed(ParsedInputV1::Point([0.5, 0.5, 0.0])));
    match plan.family {
        FamilyPlanV1::DimArea {
            annotation_type,
            field,
            ..
        } => {
            assert_eq!(annotation_type, AnnotationTypeV1::Text);
            assert!((field.exact_area.unwrap() - 22.0).abs() <= 1e-12);
        }
    }
}

#[test]
fn polysurface_face_component_selection_and_non_planar_refusal() {
    let mut driver = Driver::new(DimAreaOptionsV1 {
        annotation_type: AnnotationTypeV1::Text,
        annotation_style: AnnotationStyle {
            display_mode: DisplayMode::Fractional,
            precision: 4,
            ..AnnotationStyle::default()
        },
    });

    // Non-planar curve is refused cleanly and keeps session at Prompt 1
    let bad = operand(10);
    let req = await_service(&driver.feed(ParsedInputV1::Select(vec![bad])));
    let refused = driver.reply(
        &req,
        bad,
        AreaGeometry::ClosedPlanarCurve(ClosedPlanarCurveSpec::Polyline {
            points: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 2.0, 1.0],
                [0.0, 2.0, 0.0],
                [0.0, 0.0, 0.0],
            ],
        }),
    );
    assert!(matches!(
        refused.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectTarget,
            diagnostic: Some(ref err),
            ..
        } if err.code == ErrorCodeV1::CurveNotPlanar && err.retryable
    ));

    // Sub-object polysurface face preserves component reference and renders fractional area
    let face_target = OperandRefV1 {
        object_id: [11; 16],
        revision: REVISION,
        component: Some(ComponentRefV1 {
            owner_id: [11; 16],
            kind: ComponentKindV1::Face,
            occurrence: 2,
            revision: REVISION,
        }),
    };
    let req = await_service(&driver.feed(ParsedInputV1::Select(vec![face_target])));
    driver.reply(
        &req,
        face_target,
        AreaGeometry::PolysurfaceFace {
            face: ExactFace::NurbsSurface {
                surface: SurfaceRecordData::bilinear_quad(
                    [0.0, 0.0, 0.0],
                    [1.5, 0.0, 0.0],
                    [0.0, 1.5, 0.0],
                    [1.5, 1.5, 0.0],
                ),
                orientation_reversed: false,
            },
            display_mesh: None,
        },
    );
    let plan = ready_plan(&driver.feed(ParsedInputV1::Point([0.75, 0.75, 0.0])));
    match plan.family {
        FamilyPlanV1::DimArea { field, .. } => {
            assert_eq!(field.source_kind, AreaSourceKind::PolysurfaceFace);
            assert!(field.target.component.is_some());
            assert!((field.exact_area.unwrap() - 2.25).abs() <= 1e-12);
            assert_eq!(field.render_text().unwrap(), "2-1/4");
        }
    }
}

#[test]
fn correlation_bounds_and_mismatch_rejections_leave_session_unchanged() {
    let mut driver = Driver::new(DimAreaOptionsV1::default());
    let duplicate = driver.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 1, REVISION),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    });
    assert_eq!(duplicate.unwrap_err().code, ErrorCodeV1::DuplicateRequest);
    assert!(!driver.session.is_closed());

    let out_of_order = driver.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 99, REVISION),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    });
    assert_eq!(
        out_of_order.unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert!(!driver.session.is_closed());
}

#[test]
fn plan_validation_and_revision_advance_recovery_behave_cleanly() {
    // 1. Revision advance while awaiting ResolveAreaTarget restarts selection cleanly
    let mut driver = Driver::new(DimAreaOptionsV1 {
        annotation_type: AnnotationTypeV1::Text,
        ..DimAreaOptionsV1::default()
    });
    let target = operand(20);
    let req = await_service(&driver.feed(ParsedInputV1::Select(vec![target])));
    let stale_reply = driver
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION, driver.next_request, REVISION + 1),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION,
                correlation: req.correlation,
                result: FamilyServiceResultV1::TargetGeometry {
                    target,
                    geometry: box_geometry(1.0, 1.0, 1.0),
                },
            }),
        })
        .expect("recoverable stale reply");
    driver.next_request += 1;
    assert!(matches!(
        stale_reply.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectTarget,
            diagnostic: Some(ref err),
            ..
        } if err.code == ErrorCodeV1::StaleRevision && err.retryable
    ));
    assert!(driver.session.pending_service().is_none());

    // Caller can immediately re-select at REVISION + 1 without cancelling
    let target_v2 = OperandRefV1 {
        object_id: [20; 16],
        revision: REVISION + 1,
        component: None,
    };
    let req2 = match driver
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION, driver.next_request, REVISION + 1),
            value: EventValueV1::Parsed(ParsedInputV1::Select(vec![target_v2])),
        })
        .expect("re-select")
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    driver.next_request += 1;
    driver
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION, driver.next_request, REVISION + 1),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION,
                correlation: req2.correlation,
                result: FamilyServiceResultV1::TargetGeometry {
                    target: target_v2,
                    geometry: box_geometry(2.0, 2.0, 2.0),
                },
            }),
        })
        .expect("accepted v2 reply");
    driver.next_request += 1;

    // Placement at a newer revision than resolved_revision is rejected
    let bad_rev_place = driver.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, driver.next_request, REVISION + 2),
        value: EventValueV1::Parsed(ParsedInputV1::Point([0.0, 0.0, 0.0])),
    });
    assert_eq!(bad_rev_place.unwrap_err().code, ErrorCodeV1::StaleRevision);

    // Placement at resolved revision succeeds
    let mut plan = ready_plan(
        &driver
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: correlation_for(SESSION, driver.next_request, REVISION + 1),
                value: EventValueV1::Parsed(ParsedInputV1::Point([0.0, 0.0, 0.0])),
            })
            .expect("accepted placement"),
    );
    plan.validate().expect("valid plan");

    // 2. PlanV1::validate rejects oversized style text and target mismatch
    {
        let FamilyPlanV1::DimArea { field, .. } = &mut plan.family;
        field.style.name = "x".repeat(MAX_TEXT_BYTES + 1);
    }
    assert_eq!(
        plan.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
    {
        let FamilyPlanV1::DimArea { field, .. } = &mut plan.family;
        field.style.name = "Default".to_owned();
        field.target.object_id = [99; 16];
    }
    assert_eq!(
        plan.validate().unwrap_err().code,
        ErrorCodeV1::InvalidSelection
    );
}
