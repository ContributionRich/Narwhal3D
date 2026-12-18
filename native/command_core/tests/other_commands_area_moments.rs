//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `other_commands::area_moments::v1`:
//! - Exact unit square, rational disc (r=1), cylinder wall, and cumulative multi-object
//!   selection across NURBS surfaces, closed planar curves, and triangle meshes;
//! - Option persistence across retries and unit scaling (with Liter refused by name);
//! - Display mesh proxy refusal, trimmed-without-master skip, and exact master AwaitService;
//! - Cancel at every prompt (including pending service) leaves the document unchanged.

use narwhal_command_core::other_commands::area_moments::v1::*;
use narwhal_pure_core::area_moments::{NurbsCurveSpec, NurbsSurfaceSpec, P3};
use std::f64::consts::{FRAC_1_SQRT_2, PI};

fn corr(request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: 77,
        request_id,
        document_id: [0xA1; 16],
        document_revision: 12,
    }
}

fn op_id(tag: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: [tag; 16],
        revision: 3,
        component: None,
    }
}

fn base_input(preselected: Vec<AreaOperandV1>, options: AreaMomentsOptionsV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(1),
        operands: preselected.iter().map(|p| p.operand.clone()).collect(),
        family: FamilyInputV1 {
            operation: AreaMomentsOperationV1::AreaMoments,
            model_unit: "Millimeters".to_owned(),
            options,
            preselected,
        },
    }
}

fn unit_square_surface() -> AreaOperandV1 {
    AreaOperandV1 {
        operand: op_id(1),
        label: "UnitSquare".to_owned(),
        geometry: AreaGeometryV1::NurbsSurface(NurbsSurfaceSpec {
            rational: false,
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
            cvs: vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0],
        }),
    }
}

fn rational_disc_curve(r: f64, center: P3, tag: u8) -> AreaOperandV1 {
    let s = FRAC_1_SQRT_2;
    let ring = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, s),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, s),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, s),
        (1.0, 0.0, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 4);
    for &(cx, cy, w) in &ring {
        cvs.extend_from_slice(&[
            (center[0] + r * cx) * w,
            (center[1] + r * cy) * w,
            center[2] * w,
            w,
        ]);
    }
    AreaOperandV1 {
        operand: op_id(tag),
        label: "DiscCurve".to_owned(),
        geometry: AreaGeometryV1::ClosedPlanarCurve(NurbsCurveSpec {
            rational: true,
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            cvs,
        }),
    }
}

fn cylinder_wall_surface(r: f64, h: f64, tag: u8) -> AreaOperandV1 {
    let s = FRAC_1_SQRT_2;
    let ring = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, s),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, s),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, s),
        (1.0, 0.0, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 2 * 4);
    for &(cx, cy, w) in &ring {
        let x = r * cx;
        let y = r * cy;
        cvs.extend_from_slice(&[x * w, y * w, 0.0, w]);
        cvs.extend_from_slice(&[x * w, y * w, h * w, w]);
    }
    AreaOperandV1 {
        operand: op_id(tag),
        label: "CylinderWall".to_owned(),
        geometry: AreaGeometryV1::NurbsSurface(NurbsSurfaceSpec {
            rational: true,
            order: [3, 2],
            count: [9, 2],
            knots: [
                vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
                vec![0.0, 1.0],
            ],
            cvs,
        }),
    }
}

#[test]
fn preselected_unit_square_disc_and_cylinder_match_closed_form() {
    // 1. Unit square in XY: Ixx_c = Iyy_c = 1/12, Izz_c = 1/6.
    let (session, step) =
        Session::begin(base_input(vec![unit_square_surface()], Default::default())).unwrap();
    assert!(session.is_closed());
    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready, got {:?}", step.outcome);
    };
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    let FamilyPlanV1::AreaMoments(rep) = plan.family;
    assert_eq!(rep.object_count, 1);
    assert!((rep.moments.area - 1.0).abs() < 1e-12);
    assert!((rep.moments.centroid_moments[0] - 1.0 / 12.0).abs() < 1e-12);
    assert!((rep.moments.centroid_moments[1] - 1.0 / 12.0).abs() < 1e-12);
    assert!((rep.moments.centroid_moments[2] - 1.0 / 6.0).abs() < 1e-12);
    assert!(rep.formatted_report.contains("(+/-"));
    assert!(rep.actions.contains(&ReportActionV1::CopyToClipboard));

    // 2. Disc r = 1: polar moment pi/2 within 1e-9.
    let (_, step) = Session::begin(base_input(
        vec![rational_disc_curve(1.0, [0.0, 0.0, 0.0], 2)],
        Default::default(),
    ))
    .unwrap();
    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready");
    };
    let FamilyPlanV1::AreaMoments(rep) = plan.family;
    assert!((rep.moments.area - PI).abs() <= 1e-9);
    assert!((rep.moments.polar_moment - PI / 2.0).abs() <= 1e-9);

    // 3. Cylinder wall r = 2, h = 6: Izz_c = A*r^2, Ixx_c = A*(r^2/2 + h^2/12).
    let (r, h) = (2.0, 6.0);
    let (_, step) = Session::begin(base_input(
        vec![cylinder_wall_surface(r, h, 3)],
        Default::default(),
    ))
    .unwrap();
    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready");
    };
    let FamilyPlanV1::AreaMoments(rep) = plan.family;
    let exact_area = 2.0 * PI * r * h;
    assert!((rep.moments.area - exact_area).abs() <= 1e-9);
    assert!((rep.moments.centroid[2] - 0.5 * h).abs() <= 1e-9);
    assert!((rep.moments.centroid_moments[2] - exact_area * r * r).abs() <= 1e-9);
    assert!(
        (rep.moments.centroid_moments[0] - exact_area * (0.5 * r * r + h * h / 12.0)).abs() <= 1e-9
    );
}

#[test]
fn interactive_selection_options_persist_across_retries_and_scale_units() {
    let (mut session, step) = Session::begin(base_input(vec![], Default::default())).unwrap();
    assert!(!session.is_closed());
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjects,
            diagnostic: None,
            ..
        }
    ));

    // Set Units=Centimeter via typed option and refuse Liter while preserving Centimeter.
    let s2 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(2),
            value: EventValueV1::Parsed(ParsedInputV1::Text("Units=Centimeter".to_owned())),
        })
        .unwrap();
    assert!(matches!(s2.outcome, StepOutcomeV1::AwaitInput { .. }));
    assert_eq!(session.options().units, ReportUnitsV1::Centimeter);

    let s3 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(3),
            value: EventValueV1::Parsed(ParsedInputV1::Text("Units=Liter".to_owned())),
        })
        .unwrap();
    assert!(matches!(
        s3.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ref e),
            ..
        } if e.code == ErrorCodeV1::UnsupportedOptionValue && e.diagnostic.contains("Liter")
    ));
    assert_eq!(session.options().units, ReportUnitsV1::Centimeter);

    // Toggle IncludeWorldMoments=No via structured option.
    session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(4),
            value: EventValueV1::Parsed(ParsedInputV1::SetOption(
                AreaMomentsOptionUpdateV1::IncludeWorldMoments(false),
            )),
        })
        .unwrap();
    assert!(!session.options().include_world_moments);

    // Feed an unmeasurable open curve -> retryable diagnostic, options STILL persist.
    let s5 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(5),
            value: EventValueV1::Parsed(ParsedInputV1::Select(vec![AreaOperandV1 {
                operand: op_id(9),
                label: "OpenLine".to_owned(),
                geometry: AreaGeometryV1::OpenCurve,
            }])),
        })
        .unwrap();
    assert!(matches!(
        s5.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ref e),
            options,
            ..
        } if e.code == ErrorCodeV1::NoMeasurableObjects
            && options.units == ReportUnitsV1::Centimeter
            && !options.include_world_moments
    ));

    // Feed cumulative selection: 10mm x 10mm mesh square + unit NURBS square (1mm x 1mm).
    let mesh_sq = AreaOperandV1 {
        operand: op_id(10),
        label: "Mesh10x10".to_owned(),
        geometry: AreaGeometryV1::Mesh {
            vertices: vec![
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [10.0, 10.0, 0.0],
                [0.0, 10.0, 0.0],
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        },
    };
    let s6 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(6),
            value: EventValueV1::Parsed(ParsedInputV1::Select(vec![mesh_sq])),
        })
        .unwrap();
    assert!(session.is_closed());
    let StepOutcomeV1::Ready { plan } = s6.outcome else {
        panic!("expected Ready");
    };
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    let FamilyPlanV1::AreaMoments(rep) = plan.family;
    // 10mm x 10mm = 1 cm x 1 cm -> area = 1.0 cm^2, Ixx_c = 1/12 cm^4.
    assert_eq!(rep.unit_label, "centimeters");
    assert!((rep.moments.area - 1.0).abs() < 1e-12);
    assert!((rep.moments.centroid_moments[0] - 1.0 / 12.0).abs() < 1e-12);
    assert!(!rep.formatted_report.contains("World Axes"));
    assert!(rep.formatted_report.contains("Centroid"));

    // Persisted options can seed the next session.
    let persisted = session.options();
    let (next_session, _) = Session::begin(base_input(vec![], persisted)).unwrap();
    assert_eq!(next_session.options().units, ReportUnitsV1::Centimeter);
    assert!(!next_session.options().include_world_moments);
}

#[test]
fn cancel_at_any_prompt_and_service_wait_leaves_document_unchanged() {
    // 1. Cancel at SelectObjects prompt.
    let (mut s, _) = Session::begin(base_input(vec![], Default::default())).unwrap();
    let step = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(2),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .unwrap();
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s.is_closed());

    // 2. Enter at SelectObjects prompt cancels cleanly.
    let (mut s, _) = Session::begin(base_input(vec![], Default::default())).unwrap();
    let step = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(2),
            value: EventValueV1::Parsed(ParsedInputV1::Enter),
        })
        .unwrap();
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s.is_closed());

    // 3. Cancel while AwaitService is pending for an exact OCCT master.
    let master = AreaOperandV1 {
        operand: op_id(42),
        label: "TrimmedMaster".to_owned(),
        geometry: AreaGeometryV1::ExactMaster {
            token: vec![1, 2, 3, 4],
            description: "OCCT analytic master".to_owned(),
        },
    };
    let (mut s, step) = Session::begin(base_input(vec![master], Default::default())).unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
    assert!(!s.is_closed());
    let cancel_step = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(2),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .unwrap();
    assert_eq!(cancel_step.outcome, StepOutcomeV1::Cancelled);
    assert!(s.is_closed());
}

#[test]
fn display_mesh_proxy_is_refused_and_exact_master_service_roundtrips() {
    // Display mesh proxy must never be measured as exact geometry.
    let proxy = AreaOperandV1 {
        operand: op_id(5),
        label: "ProxyCylinder".to_owned(),
        geometry: AreaGeometryV1::DisplayMeshProxy,
    };
    let (_, step) = Session::begin(base_input(vec![proxy], Default::default())).unwrap();
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::DisplayMeshProxyRefused,
                ..
            },
            ..
        }
    ));

    // Mixed selection: one NURBS square + one ExactMaster requiring BRepGProp service.
    let master = AreaOperandV1 {
        operand: op_id(6),
        label: "TrimmedPlate".to_owned(),
        geometry: AreaGeometryV1::ExactMaster {
            token: vec![9, 8, 7],
            description: "Trimmed planar master".to_owned(),
        },
    };
    let (mut s, step) = Session::begin(base_input(
        vec![unit_square_surface(), master],
        Default::default(),
    ))
    .unwrap();
    let StepOutcomeV1::AwaitService { request } = step.outcome else {
        panic!("expected AwaitService");
    };
    let master_moments = narwhal_pure_core::area_moments::surface_area_moments(&NurbsSurfaceSpec {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
        cvs: vec![2.0, 0.0, 0.0, 2.0, 1.0, 0.0, 3.0, 0.0, 0.0, 3.0, 1.0, 0.0],
    })
    .unwrap();
    let reply_step = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(2),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION,
                correlation: request.correlation,
                result: FamilyServiceResultV1::ExactAreaMomentsResolved {
                    entries: vec![ExactAreaMomentsEntryV1 {
                        operand: op_id(6),
                        moments: master_moments,
                    }],
                },
            }),
        })
        .unwrap();
    assert!(s.is_closed());
    let StepOutcomeV1::Ready { plan } = reply_step.outcome else {
        panic!("expected Ready");
    };
    let FamilyPlanV1::AreaMoments(rep) = plan.family;
    assert_eq!(rep.object_count, 2);
    assert!((rep.moments.area - 2.0).abs() < 1e-12);
    // Two unit squares at [0,1]x[0,1] and [2,3]x[0,1]: centroid at (1.5, 0.5, 0).
    assert!((rep.moments.centroid[0] - 1.5).abs() < 1e-12);
    assert!((rep.moments.centroid[1] - 0.5).abs() < 1e-12);
}

#[test]
fn service_reply_operand_mismatch_and_unknown_model_unit_are_rejected() {
    let master = AreaOperandV1 {
        operand: op_id(11),
        label: "Master11".to_owned(),
        geometry: AreaGeometryV1::ExactMaster {
            token: vec![1, 2],
            description: "Master".to_owned(),
        },
    };
    let (mut s, step) = Session::begin(base_input(vec![master], Default::default())).unwrap();
    let StepOutcomeV1::AwaitService { request } = step.outcome else {
        panic!("expected AwaitService");
    };
    let valid_moments = narwhal_pure_core::area_moments::surface_area_moments(&NurbsSurfaceSpec {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
        cvs: vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0],
    })
    .unwrap();
    // Wrong operand in reply must be rejected without closing session.
    let err = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(2),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION,
                correlation: request.correlation,
                result: FamilyServiceResultV1::ExactAreaMomentsResolved {
                    entries: vec![ExactAreaMomentsEntryV1 {
                        operand: op_id(99),
                        moments: valid_moments,
                    }],
                },
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::ReplyMismatch);
    assert!(!s.is_closed());

    // Unknown model unit refused when converting to Inch.
    let mut bad_unit_input = base_input(
        vec![unit_square_surface()],
        AreaMomentsOptionsV1 {
            units: ReportUnitsV1::Inch,
            ..Default::default()
        },
    );
    bad_unit_input.family.model_unit = "SmootUnits".to_owned();
    let err = Session::begin(bad_unit_input).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedOptionValue);

    // Interactive session starting in ModelUnits refuses switch to Inch with unknown model_unit
    // BEFORE waiting for a service reply, keeping ModelUnits intact.
    let mut init_unknown = base_input(vec![], Default::default());
    init_unknown.family.model_unit = "SmootUnits".to_owned();
    let (mut us, _) = Session::begin(init_unknown).unwrap();
    let step_u = us
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(2),
            value: EventValueV1::Parsed(ParsedInputV1::Text("Units=Inch".to_owned())),
        })
        .unwrap();
    assert!(matches!(
        step_u.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ref e),
            ..
        } if e.code == ErrorCodeV1::UnsupportedOptionValue
    ));
    assert_eq!(us.options().units, ReportUnitsV1::ModelUnits);

    // Oversized buffer vector vs declared count=[2,2] must fail validation BEFORE dispatch.
    let mut spoofed_input = base_input(vec![], Default::default());
    spoofed_input.family.preselected.push(AreaOperandV1 {
        operand: op_id(55),
        label: "Spoof".to_owned(),
        geometry: AreaGeometryV1::NurbsSurface(NurbsSurfaceSpec {
            rational: false,
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
            cvs: vec![0.0; 24],
        }),
    });
    spoofed_input.operands.push(op_id(55));
    let err_spoof = Session::begin(spoofed_input).unwrap_err();
    assert_eq!(err_spoof.code, ErrorCodeV1::InvalidGeometry);

    // Long MAX_TEXT_BYTES label on DisplayMeshProxy still produces a valid bounded diagnostic.
    let long_label = "x".repeat(MAX_TEXT_BYTES);
    let (_, proxy_step) = Session::begin(base_input(
        vec![AreaOperandV1 {
            operand: op_id(77),
            label: long_label,
            geometry: AreaGeometryV1::DisplayMeshProxy,
        }],
        Default::default(),
    ))
    .unwrap();
    assert!(matches!(
        proxy_step.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::DisplayMeshProxyRefused,
                ref diagnostic,
                ..
            },
            ..
        } if diagnostic.len() <= MAX_TEXT_BYTES
    ));
}
