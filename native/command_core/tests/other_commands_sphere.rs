//! #706 Sphere V1 contract and literal acceptance tests.
//!
//! Expected centers, radii, frames, and prompt labels are independently
//! derived literals and MEASURED `SphereCmd` contracts (`narwhal3d/commands.py`),
//! never outputs compared against another call to the same session planner.

use narwhal_command_core::other_commands::sphere::v1::{
    resolve_sphere_service, ActionV1, CPlaneFrameV1, ComponentKindV1, ComponentRefV1,
    ConstructionModeV1, CorrelationV1, CurveFrameFactsV1, ErrorCodeV1, ErrorV1, EventV1,
    EventValueV1, ExactAuthorityV1, ExactRefV1, FamilyInputV1, FamilyPlanV1, FamilyPromptV1,
    FamilyServiceKindV1, FamilyServiceRequestV1, FamilyServiceResultV1, GeometryKindV1,
    HistoryIntentV1, InputV1, NamedRefusal, OperandRefV1, ParsedInputV1, PlanV1,
    ResolvedModeFactsV1, ServiceCorrelationV1, ServiceReplyV1, Session, SizeModeV1,
    SphereDefaultsV1, SphereOperationV1, SphereOptionsV1, SphereParsedInputV1, SphereProducerV1,
    StepOutcomeV1, UnsupportedModeV1, MAX_PAYLOAD_BYTES, MAX_RECORDS, MAX_TEXT_BYTES,
    SCHEMA_VERSION,
};

const DOC: [u8; 16] = [17; 16];
const OBJ_A: [u8; 16] = [0xA1; 16];
const OBJ_B: [u8; 16] = [0xB2; 16];

fn corr(session_id: u64, request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: 7,
    }
}

fn default_input(session_id: u64) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(session_id, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: SphereOperationV1::Sphere,
            cplane: CPlaneFrameV1::WORLD_TOP,
            defaults: SphereDefaultsV1 { radius: 1.0 },
            options: SphereOptionsV1::default(),
            resolved_mode_facts: None,
        },
    }
}

fn parsed_event(session_id: u64, request_id: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(session_id, request_id),
        value: EventValueV1::Parsed(value),
    }
}

fn reply_event(session_id: u64, request_id: u64, reply: ServiceReplyV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(session_id, request_id),
        value: EventValueV1::ServiceReply(reply),
    }
}

fn assert_vec_close(actual: [f64; 3], expected: [f64; 3], tol: f64) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= tol,
            "axis {i}: expected {}, got {}",
            expected[i],
            actual[i]
        );
    }
}

// ---- Literal witness 1: Default center (1,2,3), radius 2; no plan after center alone ----

#[test]
fn witness_default_center_1_2_3_radius_2_exact_sphere_no_plan_after_center() {
    let (mut session, begin_step) = Session::begin(default_input(41)).unwrap();
    assert_eq!(begin_step.schema_version, 1);
    assert_eq!(begin_step.correlation, corr(41, 1));
    match begin_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::CenterOfSphere);
            assert_eq!(prompt.text(), "Center of sphere:");
            assert!(diagnostic.is_none());
        }
        other => panic!("expected CenterOfSphere prompt, got {other:?}"),
    }

    // Center alone must NOT emit a plan or service request.
    let center_step = session
        .feed(parsed_event(
            41,
            2,
            ParsedInputV1::Sphere(SphereParsedInputV1::Center([1.0, 2.0, 3.0])),
        ))
        .unwrap();
    assert_eq!(center_step.schema_version, 1);
    match center_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert_eq!(prompt, FamilyPromptV1::Size(SizeModeV1::Radius));
            assert_eq!(prompt.text(), "Radius:");
            assert_eq!(prompt.formatted(1.0), "Radius <1.000>:");
            assert!(diagnostic.is_none());
            assert!(actions.contains(&ActionV1::AcceptDefaultRadius));
        }
        other => panic!("expected Radius prompt after center alone, got {other:?}"),
    }
    assert!(!session.is_closed());
    assert!(session.pending_service_request().is_none());

    // Radius 2 emits ResolveSphereFrame service request.
    let req_step = session
        .feed(parsed_event(
            41,
            3,
            ParsedInputV1::Sphere(SphereParsedInputV1::Radius(2.0)),
        ))
        .unwrap();
    assert_eq!(req_step.schema_version, 1);
    let request = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(request.schema_version, 1);
    assert_eq!(
        request.correlation,
        ServiceCorrelationV1 {
            session_id: 41,
            service_request_id: 1,
            document_id: DOC,
            base_revision: 7,
            kind: FamilyServiceKindV1::ResolveSphereFrame,
        }
    );
    assert_eq!(
        request.request,
        FamilyServiceRequestV1::ResolveSphereFrame {
            construction: ConstructionModeV1::Default,
            points: vec![[1.0, 2.0, 3.0]],
            size_mode: SizeModeV1::Radius,
            size_value: Some(2.0),
            curve_facts: None,
        }
    );

    let reply = resolve_sphere_service(&request, CPlaneFrameV1::WORLD_TOP).unwrap();
    let ready_step = session.feed(reply_event(41, 4, reply)).unwrap();
    assert_eq!(ready_step.schema_version, 1);
    match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(plan.schema_version, 1);
            assert_eq!(plan.correlation, corr(41, 4));
            assert!(plan.consume_ids.is_empty());
            assert_eq!(
                plan.history_intent,
                HistoryIntentV1::ExistingSingleRecordOnApply
            );
            assert_eq!(
                plan.family,
                FamilyPlanV1::Sphere {
                    center: [1.0, 2.0, 3.0],
                    radius: 2.0,
                    frame: CPlaneFrameV1::WORLD_TOP,
                    producer: SphereProducerV1::ExactSphere,
                }
            );
            plan.validate().unwrap();
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }
    assert!(session.is_closed());
}

// ---- Literal witness 2: Diameter 4 -> radius 2 (plus Circumference, Area, Radius toggle) ----

#[test]
fn witness_diameter_4_selects_size_service_and_resolves_radius_2() {
    let (mut session, _) = Session::begin(default_input(41)).unwrap();

    // Choose Diameter via text option (reusing protocol::Descriptor matching).
    let diam_step = session
        .feed(parsed_event(41, 2, ParsedInputV1::Text("Diameter".into())))
        .unwrap();
    assert!(matches!(
        diam_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::CenterOfSphere,
            diagnostic: None,
            ..
        }
    ));
    assert_eq!(session.size_mode(), SizeModeV1::Diameter);

    // Center [1,2,3] -> prompt now reads "Diameter:".
    let center_step = session
        .feed(parsed_event(41, 3, ParsedInputV1::Point([1.0, 2.0, 3.0])))
        .unwrap();
    match center_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, actions, ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::Size(SizeModeV1::Diameter));
            assert_eq!(prompt.text(), "Diameter:");
            // Enter must NOT silently apply sticky radius in Diameter mode.
            assert!(!actions.contains(&ActionV1::AcceptDefaultRadius));
        }
        other => panic!("expected Diameter prompt, got {other:?}"),
    }

    // Diameter input 4.0 selects size service Diameter with value 4.0.
    let req_step = session
        .feed(parsed_event(41, 4, ParsedInputV1::Scalar(4.0)))
        .unwrap();
    let request = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        request.request,
        FamilyServiceRequestV1::ResolveSphereFrame {
            construction: ConstructionModeV1::Default,
            points: vec![[1.0, 2.0, 3.0]],
            size_mode: SizeModeV1::Diameter,
            size_value: Some(4.0),
            curve_facts: None,
        }
    );

    let reply = resolve_sphere_service(&request, CPlaneFrameV1::WORLD_TOP).unwrap();
    let ready = session.feed(reply_event(41, 5, reply)).unwrap();
    match ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::Sphere {
                    center: [1.0, 2.0, 3.0],
                    radius: 2.0,
                    frame: CPlaneFrameV1::WORLD_TOP,
                    producer: SphereProducerV1::ExactSphere,
                }
            );
            plan.validate().unwrap();
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }
}

#[test]
fn size_modes_circumference_area_and_radius_toggle() {
    // Circumference = 4 * pi -> r = 2
    let (mut s_circ, _) = Session::begin(default_input(51)).unwrap();
    s_circ
        .feed(parsed_event(
            51,
            2,
            ParsedInputV1::Sphere(SphereParsedInputV1::SizeMode(SizeModeV1::Circumference)),
        ))
        .unwrap();
    s_circ
        .feed(parsed_event(51, 3, ParsedInputV1::Point([1.0, 2.0, 3.0])))
        .unwrap();
    assert_eq!(s_circ.prompt().text(), "Circumference:");
    let req_step = s_circ
        .feed(parsed_event(
            51,
            4,
            ParsedInputV1::Scalar(4.0 * std::f64::consts::PI),
        ))
        .unwrap();
    let req = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_sphere_service(&req, CPlaneFrameV1::WORLD_TOP).unwrap();
    match s_circ.feed(reply_event(51, 5, reply)).unwrap().outcome {
        StepOutcomeV1::Ready { plan } => match plan.family {
            FamilyPlanV1::Sphere { radius, center, .. } => {
                assert_vec_close(center, [1.0, 2.0, 3.0], 1e-12);
                assert!((radius - 2.0).abs() <= 1e-12);
            }
        },
        other => panic!("expected Ready, got {other:?}"),
    }

    // Area = 4 * pi -> equator circle area pi*r^2 = 4*pi -> r = 2
    let (mut s_area, _) = Session::begin(default_input(52)).unwrap();
    s_area
        .feed(parsed_event(52, 2, ParsedInputV1::Text("Area".into())))
        .unwrap();
    s_area
        .feed(parsed_event(52, 3, ParsedInputV1::Point([0.0, 0.0, 0.0])))
        .unwrap();
    assert_eq!(s_area.prompt().text(), "Area:");
    let req_step = s_area
        .feed(parsed_event(
            52,
            4,
            ParsedInputV1::Scalar(4.0 * std::f64::consts::PI),
        ))
        .unwrap();
    let req = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_sphere_service(&req, CPlaneFrameV1::WORLD_TOP).unwrap();
    match s_area.feed(reply_event(52, 5, reply)).unwrap().outcome {
        StepOutcomeV1::Ready { plan } => match plan.family {
            FamilyPlanV1::Sphere { radius, .. } => {
                assert!((radius - 2.0).abs() <= 1e-12);
            }
        },
        other => panic!("expected Ready, got {other:?}"),
    }

    // Descriptor swaps Diameter <-> Radius option when toggling Diameter then Radius.
    let (mut s_tog, _) = Session::begin(default_input(53)).unwrap();
    s_tog
        .feed(parsed_event(53, 2, ParsedInputV1::Text("Diameter".into())))
        .unwrap();
    assert!(s_tog
        .descriptor()
        .options
        .iter()
        .any(|o| o.name == "Radius"));
    s_tog
        .feed(parsed_event(53, 3, ParsedInputV1::Text("Radius".into())))
        .unwrap();
    assert_eq!(s_tog.size_mode(), SizeModeV1::Radius);
    assert!(s_tog
        .descriptor()
        .options
        .iter()
        .any(|o| o.name == "Diameter"));
}

// ---- Literal witness 3: 2Point endpoints (-2,0,0), (2,0,0) -> center [0,0,0], radius 2 ----

#[test]
fn witness_2point_endpoints_resolve_origin_center_and_radius_2() {
    let (mut session, _) = Session::begin(default_input(42)).unwrap();
    let mode_step = session
        .feed(parsed_event(42, 2, ParsedInputV1::Text("2Point".into())))
        .unwrap();
    match mode_step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt, FamilyPromptV1::TwoPointStart);
            assert_eq!(prompt.text(), "Start of diameter:");
        }
        other => panic!("expected TwoPointStart, got {other:?}"),
    }
    let second_step = session
        .feed(parsed_event(
            42,
            3,
            ParsedInputV1::Sphere(SphereParsedInputV1::ModePoint([-2.0, 0.0, 0.0])),
        ))
        .unwrap();
    match second_step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt, FamilyPromptV1::TwoPointEnd);
            assert_eq!(prompt.text(), "End of diameter:");
        }
        other => panic!("expected TwoPointEnd, got {other:?}"),
    }

    let req_step = session
        .feed(parsed_event(
            42,
            4,
            ParsedInputV1::Sphere(SphereParsedInputV1::ModePoint([2.0, 0.0, 0.0])),
        ))
        .unwrap();
    let request = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        request.request,
        FamilyServiceRequestV1::ResolveSphereFrame {
            construction: ConstructionModeV1::TwoPoint,
            points: vec![[-2.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            size_mode: SizeModeV1::Radius,
            size_value: None,
            curve_facts: None,
        }
    );

    let reply = resolve_sphere_service(&request, CPlaneFrameV1::WORLD_TOP).unwrap();
    match session.feed(reply_event(42, 5, reply)).unwrap().outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                plan.family,
                FamilyPlanV1::Sphere {
                    center: [0.0, 0.0, 0.0],
                    radius: 2.0,
                    frame: CPlaneFrameV1::WORLD_TOP,
                    producer: SphereProducerV1::ExactSphere,
                }
            );
            plan.validate().unwrap();
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }
}

// ---- Literal witness 4: Tangent and ProjectOsnap refuse by name, never default-radius success ----

#[test]
fn witness_tangent_and_project_osnap_refuse_explicitly_with_no_plan() {
    for (label, event_val) in [
        ("Tangent", ParsedInputV1::Text("Tangent".into())),
        (
            "Tangent",
            ParsedInputV1::Sphere(SphereParsedInputV1::UnsupportedMode(
                UnsupportedModeV1::Tangent,
            )),
        ),
        ("ProjectOsnap", ParsedInputV1::Text("ProjectOsnap".into())),
        (
            "ProjectOsnap",
            ParsedInputV1::Sphere(SphereParsedInputV1::UnsupportedMode(
                UnsupportedModeV1::ProjectOsnap,
            )),
        ),
    ] {
        let (mut session, _) = Session::begin(default_input(60)).unwrap();
        let step = session.feed(parsed_event(60, 2, event_val)).unwrap();
        match step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(!terminal, "{label} refusal must be non-terminal");
                assert_eq!(error.schema_version, 1);
                assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
                assert!(
                    error.diagnostic.contains(label),
                    "expected {label} in diagnostic, got {}",
                    error.diagnostic
                );
                assert!(error.diagnostic.contains("not implemented yet"));
            }
            other => panic!("expected Refused for {label}, got {other:?}"),
        }
        assert!(session.pending_service_request().is_none());
        assert!(!session.is_closed());
        assert_eq!(session.construction(), ConstructionModeV1::Default);
        assert_eq!(session.prompt(), FamilyPromptV1::CenterOfSphere);
    }
}

// ---- Remaining construction modes: 3Point, Orientation, AroundCurve, FitPoints & Sticky ----

#[test]
fn construction_mode_3point_orientation_around_curve_fit_points_and_sticky() {
    // 1. 3Point: points (3,2,3), (1,4,3), (-1,2,3) -> circumcenter [1,2,3], radius 2.0
    let mut cfg_3p = default_input(71);
    cfg_3p.family.options.construction = ConstructionModeV1::ThreePoint;
    let (mut s_3p, step0) = Session::begin(cfg_3p).unwrap();
    assert!(matches!(
        step0.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ThreePointFirst,
            ..
        }
    ));
    s_3p.feed(parsed_event(71, 2, ParsedInputV1::Point([3.0, 2.0, 3.0])))
        .unwrap();
    s_3p.feed(parsed_event(71, 3, ParsedInputV1::Point([1.0, 4.0, 3.0])))
        .unwrap();
    let req_step = s_3p
        .feed(parsed_event(71, 4, ParsedInputV1::Point([-1.0, 2.0, 3.0])))
        .unwrap();
    let req = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_sphere_service(&req, CPlaneFrameV1::WORLD_TOP).unwrap();
    match s_3p.feed(reply_event(71, 5, reply)).unwrap().outcome {
        StepOutcomeV1::Ready { plan } => match plan.family {
            FamilyPlanV1::Sphere {
                center,
                radius,
                producer,
                ..
            } => {
                assert_vec_close(center, [1.0, 2.0, 3.0], 1e-12);
                assert!((radius - 2.0).abs() <= 1e-12);
                assert_eq!(producer, SphereProducerV1::ExactSphere);
            }
        },
        other => panic!("expected Ready, got {other:?}"),
    }

    // 2. Orientation: center [1,2,3], pole end [1,2,5], diameter 4 -> radius 2, z_axis [0,0,1]
    let mut cfg_or = default_input(72);
    cfg_or.family.options.construction = ConstructionModeV1::Orientation;
    let (mut s_or, _) = Session::begin(cfg_or).unwrap();
    s_or.feed(parsed_event(72, 2, ParsedInputV1::Point([1.0, 2.0, 3.0])))
        .unwrap();
    s_or.feed(parsed_event(72, 3, ParsedInputV1::Point([1.0, 2.0, 5.0])))
        .unwrap();
    s_or.feed(parsed_event(72, 4, ParsedInputV1::Text("Diameter".into())))
        .unwrap();
    assert_eq!(s_or.prompt(), FamilyPromptV1::Size(SizeModeV1::Diameter));
    let req_step = s_or
        .feed(parsed_event(72, 5, ParsedInputV1::Scalar(4.0)))
        .unwrap();
    let req = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_sphere_service(&req, CPlaneFrameV1::WORLD_TOP).unwrap();
    match s_or.feed(reply_event(72, 6, reply)).unwrap().outcome {
        StepOutcomeV1::Ready { plan } => match plan.family {
            FamilyPlanV1::Sphere {
                center,
                radius,
                frame,
                ..
            } => {
                assert_vec_close(center, [1.0, 2.0, 3.0], 1e-12);
                assert!((radius - 2.0).abs() <= 1e-12);
                assert_vec_close(frame.z_axis, [0.0, 0.0, 1.0], 1e-12);
            }
        },
        other => panic!("expected Ready, got {other:?}"),
    }

    // 3. AroundCurve: select curve, supply CurveFrameFactsV1, radius 2
    let curve_ref = OperandRefV1 {
        object_id: OBJ_A,
        revision: 7,
        component: None,
    };
    let mut cfg_ac = default_input(73);
    cfg_ac.family.options.construction = ConstructionModeV1::AroundCurve;
    let (mut s_ac, step0) = Session::begin(cfg_ac).unwrap();
    assert!(matches!(
        step0.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::AroundCurveSelect,
            ..
        }
    ));
    let after_sel = s_ac
        .feed(parsed_event(73, 2, ParsedInputV1::Select(vec![curve_ref])))
        .unwrap();
    assert!(matches!(
        after_sel.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::AroundCurvePoint,
            ..
        }
    ));
    // Point without tangent cannot solve AroundCurve -> retryable MissingModeFacts
    let missing_tan = s_ac
        .feed(parsed_event(73, 3, ParsedInputV1::Point([2.0, 0.0, 0.0])))
        .unwrap();
    assert!(matches!(
        missing_tan.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::AroundCurvePoint,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::MissingModeFacts,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    s_ac.feed(parsed_event(
        73,
        4,
        ParsedInputV1::Sphere(SphereParsedInputV1::CurveFacts(CurveFrameFactsV1 {
            curve: curve_ref,
            point: [2.0, 0.0, 0.0],
            tangent: [0.0, 1.0, 0.0],
        })),
    ))
    .unwrap();
    let req_step = s_ac
        .feed(parsed_event(73, 5, ParsedInputV1::Scalar(2.0)))
        .unwrap();
    let req = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_sphere_service(&req, CPlaneFrameV1::WORLD_TOP).unwrap();
    match s_ac.feed(reply_event(73, 6, reply)).unwrap().outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(plan.expected_operands, vec![curve_ref]);
            match plan.family {
                FamilyPlanV1::Sphere {
                    center,
                    radius,
                    frame,
                    ..
                } => {
                    assert_vec_close(center, [2.0, 0.0, 0.0], 1e-12);
                    assert!((radius - 2.0).abs() <= 1e-12);
                    assert_vec_close(frame.z_axis, [0.0, 1.0, 0.0], 1e-12);
                }
            }
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // 4. FitPoints: 6 points on sphere center [2.5, -1.5, 4.0], radius 5.0
    let mut cfg_fp = default_input(74);
    cfg_fp.family.options.construction = ConstructionModeV1::FitPoints;
    let (mut s_fp, step0) = Session::begin(cfg_fp).unwrap();
    assert!(matches!(
        step0.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::FitPointsSelect,
            ..
        }
    ));
    let fit_pts = vec![
        [7.5, -1.5, 4.0],
        [-2.5, -1.5, 4.0],
        [2.5, 3.5, 4.0],
        [2.5, -6.5, 4.0],
        [2.5, -1.5, 9.0],
        [2.5, -1.5, -1.0],
    ];
    let req_step = s_fp
        .feed(parsed_event(
            74,
            2,
            ParsedInputV1::Sphere(SphereParsedInputV1::FitPoints(fit_pts)),
        ))
        .unwrap();
    let req = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_sphere_service(&req, CPlaneFrameV1::WORLD_TOP).unwrap();
    match s_fp.feed(reply_event(74, 3, reply)).unwrap().outcome {
        StepOutcomeV1::Ready { plan } => match plan.family {
            FamilyPlanV1::Sphere { center, radius, .. } => {
                assert_vec_close(center, [2.5, -1.5, 4.0], 1e-10);
                assert!((radius - 5.0).abs() <= 1e-10);
            }
        },
        other => panic!("expected Ready, got {other:?}"),
    }

    // 5. Sticky default radius 4.028 accepted via Enter at Radius prompt
    let mut cfg_sticky = default_input(75);
    cfg_sticky.family.defaults.radius = 4.028;
    let (mut s_st, _) = Session::begin(cfg_sticky).unwrap();
    s_st.feed(parsed_event(75, 2, ParsedInputV1::Point([1.0, 1.0, 0.0])))
        .unwrap();
    assert_eq!(s_st.prompt().formatted(4.028), "Radius <4.028>:");
    let req_step = s_st
        .feed(parsed_event(75, 3, ParsedInputV1::Enter))
        .unwrap();
    let req = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        req.request,
        FamilyServiceRequestV1::ResolveSphereFrame {
            construction: ConstructionModeV1::Default,
            points: vec![[1.0, 1.0, 0.0]],
            size_mode: SizeModeV1::Radius,
            size_value: Some(4.028),
            curve_facts: None,
        }
    );
}

#[test]
fn mode_guards_and_service_refusals_preserve_contracts() {
    // Late construction switch refused; mode stays 2Point; size mode refused in 2Point.
    let (mut s, _) = Session::begin(default_input(80)).unwrap();
    s.feed(parsed_event(80, 2, ParsedInputV1::Text("2Point".into())))
        .unwrap();
    let late = s
        .feed(parsed_event(80, 3, ParsedInputV1::Text("3Point".into())))
        .unwrap();
    assert!(matches!(
        late.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::UnsupportedConstruction,
                ..
            },
            terminal: false
        }
    ));
    assert_eq!(s.construction(), ConstructionModeV1::TwoPoint);

    let diam_refusal = s
        .feed(parsed_event(80, 4, ParsedInputV1::Text("Diameter".into())))
        .unwrap();
    assert!(matches!(
        diam_refusal.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                ..
            },
            terminal: false
        }
    ));

    // Degenerate collinear 3Point via service -> NamedRefusal terminal closure.
    let mut cfg = default_input(81);
    cfg.family.options.construction = ConstructionModeV1::ThreePoint;
    let (mut s3, _) = Session::begin(cfg).unwrap();
    s3.feed(parsed_event(81, 2, ParsedInputV1::Point([0.0, 0.0, 0.0])))
        .unwrap();
    s3.feed(parsed_event(81, 3, ParsedInputV1::Point([1.0, 1.0, 1.0])))
        .unwrap();
    let req = match s3
        .feed(parsed_event(81, 4, ParsedInputV1::Point([2.0, 2.0, 2.0])))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = resolve_sphere_service(&req, CPlaneFrameV1::WORLD_TOP).unwrap();
    match s3.feed(reply_event(81, 5, reply)).unwrap().outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::MissingModeFacts);
            assert!(error.diagnostic.contains("in a line"));
        }
        other => panic!("expected terminal Refused, got {other:?}"),
    }
    assert!(s3.is_closed());
}

// ---- Concurrent independent sessions, invalid-input retry, cancellation ----

#[test]
fn two_independent_sessions_cancellation_and_invalid_input_retry() {
    let (mut s1, _) = Session::begin(default_input(101)).unwrap();
    let (mut s2, _) = Session::begin(default_input(102)).unwrap();

    // Drive s1 to Diameter and s2 to 2Point concurrently.
    s1.feed(parsed_event(101, 2, ParsedInputV1::Text("Diameter".into())))
        .unwrap();
    s2.feed(parsed_event(102, 2, ParsedInputV1::Text("2Point".into())))
        .unwrap();
    assert_eq!(s1.construction(), ConstructionModeV1::Default);
    assert_eq!(s1.size_mode(), SizeModeV1::Diameter);
    assert_eq!(s2.construction(), ConstructionModeV1::TwoPoint);
    assert_eq!(s2.size_mode(), SizeModeV1::Radius);

    s1.feed(parsed_event(101, 3, ParsedInputV1::Point([1.0, 2.0, 3.0])))
        .unwrap();
    // Invalid non-positive radius on s1 retries at the Diameter prompt without closing.
    let retry = s1
        .feed(parsed_event(101, 4, ParsedInputV1::Scalar(-3.0)))
        .unwrap();
    assert!(matches!(
        retry.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::Size(SizeModeV1::Diameter),
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::NonPositiveRadius,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    assert!(!s1.is_closed());

    // Valid retry succeeds on s1 while s2 remains independent.
    let req1 = match s1
        .feed(parsed_event(101, 5, ParsedInputV1::Scalar(4.0)))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService on s1, got {other:?}"),
    };
    let reply1 = resolve_sphere_service(&req1, CPlaneFrameV1::WORLD_TOP).unwrap();
    assert!(matches!(
        s1.feed(reply_event(101, 6, reply1)).unwrap().outcome,
        StepOutcomeV1::Ready { .. }
    ));

    // Cancel s2 mid-flow -> Cancelled and closed.
    s2.feed(parsed_event(102, 3, ParsedInputV1::Point([-2.0, 0.0, 0.0])))
        .unwrap();
    let cancel_step = s2
        .feed(parsed_event(102, 4, ParsedInputV1::Cancel))
        .unwrap();
    assert_eq!(cancel_step.outcome, StepOutcomeV1::Cancelled);
    assert!(s2.is_closed());
    assert_eq!(
        s2.feed(parsed_event(102, 5, ParsedInputV1::Point([2.0, 0.0, 0.0])))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

// ---- V1 contract controls: versions, correlation, service matching, bounds, NaN ----

#[test]
fn v1_contract_begin_version_and_malformed_snapshots() {
    let mut bad_ver = default_input(41);
    bad_ver.schema_version = 2;
    assert_eq!(
        Session::begin(bad_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut bad_sess = default_input(0);
    bad_sess.correlation.session_id = 0;
    assert_eq!(
        Session::begin(bad_sess).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_doc = default_input(41);
    bad_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(bad_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_req = default_input(41);
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let mut bad_nan = default_input(41);
    bad_nan.family.defaults.radius = f64::NAN;
    assert_eq!(
        Session::begin(bad_nan).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut bad_neg = default_input(41);
    bad_neg.family.defaults.radius = 0.0;
    assert_eq!(
        Session::begin(bad_neg).unwrap_err().code,
        ErrorCodeV1::NonPositiveRadius
    );

    let mut bad_facts = default_input(41);
    bad_facts.family.resolved_mode_facts = Some(ResolvedModeFactsV1 {
        curve_facts: Some(CurveFrameFactsV1 {
            curve: OperandRefV1 {
                object_id: OBJ_A,
                revision: 7,
                component: None,
            },
            point: [0.0, 0.0, 0.0],
            tangent: [1.0, 0.0, 0.0],
        }),
        fit_points: Vec::new(),
    });
    assert_eq!(
        Session::begin(bad_facts).unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );
}

#[test]
fn v1_contract_rejected_event_leaves_state_and_watermark_unchanged() {
    let (mut s, _) = Session::begin(default_input(41)).unwrap();

    // Version 2 event rejected without advancing watermark.
    let mut bad_ver = parsed_event(41, 2, ParsedInputV1::Point([1.0, 2.0, 3.0]));
    bad_ver.schema_version = 2;
    assert_eq!(
        s.feed(bad_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(s.last_request_id(), 1);
    assert_eq!(s.prompt(), FamilyPromptV1::CenterOfSphere);

    // Wrong session, wrong document, stale revision rejected without advancing.
    let mut wrong_sess = parsed_event(999, 2, ParsedInputV1::Point([1.0, 2.0, 3.0]));
    wrong_sess.correlation.session_id = 999;
    assert_eq!(
        s.feed(wrong_sess).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_doc = parsed_event(41, 2, ParsedInputV1::Point([1.0, 2.0, 3.0]));
    wrong_doc.correlation.document_id = [99; 16];
    assert_eq!(
        s.feed(wrong_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut stale_rev = parsed_event(41, 2, ParsedInputV1::Point([1.0, 2.0, 3.0]));
    stale_rev.correlation.document_revision = 8;
    assert_eq!(
        s.feed(stale_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // NonFinite point rejected without advancing.
    assert_eq!(
        s.feed(parsed_event(
            41,
            2,
            ParsedInputV1::Point([f64::INFINITY, 0.0, 0.0])
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::NonFinite
    );

    // Oversized text rejected without advancing.
    let over_text = "x".repeat(MAX_TEXT_BYTES + 1);
    assert_eq!(
        s.feed(parsed_event(41, 2, ParsedInputV1::Text(over_text)))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // Unsolicited service reply during no-service phase returns UnexpectedService without advancing.
    let unsolicited = ServiceReplyV1 {
        schema_version: 1,
        correlation: ServiceCorrelationV1 {
            session_id: 41,
            service_request_id: 1,
            document_id: DOC,
            base_revision: 7,
            kind: FamilyServiceKindV1::ResolveSphereFrame,
        },
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: 1,
                code: ErrorCodeV1::MissingModeFacts,
                correlation: None,
                field: narwhal_command_core::other_commands::sphere::v1::FamilyFieldV1::Center,
                diagnostic: "unsolicited control".into(),
                retryable: false,
            },
        }),
    };
    assert_eq!(
        s.feed(reply_event(41, 2, unsolicited)).unwrap_err().code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(s.last_request_id(), 1);

    // Corrected version-1 event at the SAME request_id=2 still works!
    let step2 = s
        .feed(parsed_event(41, 2, ParsedInputV1::Point([1.0, 2.0, 3.0])))
        .unwrap();
    assert!(matches!(
        step2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::Size(SizeModeV1::Radius),
            ..
        }
    ));
    assert_eq!(s.last_request_id(), 2);

    // Duplicate & out-of-order request_id checks.
    assert_eq!(
        s.feed(parsed_event(41, 2, ParsedInputV1::Scalar(2.0)))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        s.feed(parsed_event(41, 4, ParsedInputV1::Scalar(2.0)))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(s.last_request_id(), 2);
}

#[test]
fn v1_contract_pending_service_reply_validation_and_plan_validation() {
    let (mut s, _) = Session::begin(default_input(41)).unwrap();
    s.feed(parsed_event(41, 2, ParsedInputV1::Point([1.0, 2.0, 3.0])))
        .unwrap();
    let req = match s
        .feed(parsed_event(41, 3, ParsedInputV1::Scalar(2.0)))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let valid_reply = resolve_sphere_service(&req, CPlaneFrameV1::WORLD_TOP).unwrap();

    // Reply schema_version = 2 refused before use.
    let mut bad_ver = valid_reply.clone();
    bad_ver.schema_version = 2;
    assert_eq!(
        s.feed(reply_event(41, 4, bad_ver)).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Wrong Q, wrong session, stale revision refused before use.
    let mut bad_q = valid_reply.clone();
    bad_q.correlation.service_request_id = 99;
    assert_eq!(
        s.feed(reply_event(41, 4, bad_q)).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut bad_sess = valid_reply.clone();
    bad_sess.correlation.session_id = 99;
    assert_eq!(
        s.feed(reply_event(41, 4, bad_sess)).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut stale_rev = valid_reply.clone();
    stale_rev.correlation.base_revision = 8;
    assert_eq!(
        s.feed(reply_event(41, 4, stale_rev)).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    let mut nan_radius = valid_reply.clone();
    nan_radius.result = FamilyServiceResultV1::SphereResolved {
        center: [1.0, 2.0, 3.0],
        radius: f64::NAN,
        frame: CPlaneFrameV1::WORLD_TOP,
    };
    assert_eq!(
        s.feed(reply_event(41, 4, nan_radius)).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    // Corrected version-1 reply at request_id=4 succeeds once.
    let plan = match s
        .feed(reply_event(41, 4, valid_reply.clone()))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().unwrap();

    // Changing cloned PlanV1 schema_version to 2 makes validate() return UnsupportedVersion.
    let mut bad_plan = plan.clone();
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Duplicate reply after close returns AlreadyComplete and cannot emit a second plan.
    assert_eq!(
        s.feed(reply_event(41, 5, valid_reply)).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn v1_contract_resource_bounds_exact_and_over() {
    // 1. Record bound: 65,536 operands admitted, 65,537 rejected.
    let mut at_bound = default_input(41);
    at_bound.operands = (0..MAX_RECORDS)
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: None,
        })
        .collect();
    assert!(Session::begin(at_bound).is_ok());

    let mut over_bound = default_input(41);
    over_bound.operands = (0..=MAX_RECORDS)
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: None,
        })
        .collect();
    assert_eq!(
        Session::begin(over_bound).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Operand with component counts as 2 records: 32,768 operands with component = 65,536 admitted; +1 rejected.
    let mut comp_at = default_input(41);
    comp_at.operands = (0..(MAX_RECORDS / 2))
        .map(|_| OperandRefV1 {
            object_id: OBJ_A,
            revision: 7,
            component: Some(ComponentRefV1 {
                owner_id: OBJ_A,
                kind: ComponentKindV1::Edge,
                occurrence: 0,
                revision: 7,
            }),
        })
        .collect();
    assert!(Session::begin(comp_at).is_ok());

    let mut bad_comp_owner = default_input(41);
    bad_comp_owner.operands = vec![OperandRefV1 {
        object_id: OBJ_A,
        revision: 7,
        component: Some(ComponentRefV1 {
            owner_id: OBJ_B,
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 7,
        }),
    }];
    assert_eq!(
        Session::begin(bad_comp_owner).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // 2. Text byte bound: 16,384 admitted (returns retryable diagnostic passing ErrorV1::validate), 16,385 rejected.
    let (mut s_txt, _) = Session::begin(default_input(41)).unwrap();
    let max_txt = "a".repeat(MAX_TEXT_BYTES);
    let max_step = s_txt
        .feed(parsed_event(41, 2, ParsedInputV1::Text(max_txt)))
        .unwrap();
    match max_step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            err.validate().unwrap();
        }
        other => panic!("expected retryable AwaitInput diagnostic, got {other:?}"),
    }
    let over_txt = "a".repeat(MAX_TEXT_BYTES + 1);
    assert_eq!(
        s_txt
            .feed(parsed_event(41, 3, ParsedInputV1::Text(over_txt)))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 3. FitPoints record bound: 65,536 points admitted and resolved by service, 65,537 rejected.
    let mut fp_at = default_input(41);
    fp_at.family.options.construction = ConstructionModeV1::FitPoints;
    let (mut s_fp_at, _) = Session::begin(fp_at.clone()).unwrap();
    let cycle_pts = [
        [7.5, -1.5, 4.0],
        [-2.5, -1.5, 4.0],
        [2.5, 3.5, 4.0],
        [2.5, -6.5, 4.0],
        [2.5, -1.5, 9.0],
        [2.5, -1.5, -1.0],
    ];
    let ok_pts: Vec<[f64; 3]> = (0..MAX_RECORDS).map(|i| cycle_pts[i % 6]).collect();
    let fp_req = match s_fp_at
        .feed(parsed_event(
            41,
            2,
            ParsedInputV1::Sphere(SphereParsedInputV1::FitPoints(ok_pts)),
        ))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService at 65,536 fit points, got {other:?}"),
    };
    let fp_reply = resolve_sphere_service(&fp_req, s_fp_at.cplane()).unwrap();
    assert!(matches!(
        s_fp_at.feed(reply_event(41, 3, fp_reply)).unwrap().outcome,
        StepOutcomeV1::Ready { .. }
    ));

    let (mut s_fp_over, _) = Session::begin(fp_at.clone()).unwrap();
    let over_pts = vec![[1.0, 0.0, 0.0]; MAX_RECORDS + 1];
    assert_eq!(
        s_fp_over
            .feed(parsed_event(
                41,
                2,
                ParsedInputV1::Sphere(SphereParsedInputV1::FitPoints(over_pts)),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // Single-point FitPoints append stops at MAX_RECORDS and rejects MAX_RECORDS + 1 without losing staged points.
    let mut fp_near_limit = fp_at;
    fp_near_limit.family.resolved_mode_facts = None;
    fp_near_limit.operands = (0..(MAX_RECORDS - 1))
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: None,
        })
        .collect();
    let (mut s_fp_single, _) = Session::begin(fp_near_limit).unwrap();
    assert!(s_fp_single
        .feed(parsed_event(41, 2, ParsedInputV1::Point([1.0, 0.0, 0.0])))
        .is_ok());
    assert_eq!(
        s_fp_single
            .feed(parsed_event(41, 3, ParsedInputV1::Point([0.0, 1.0, 0.0])))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s_fp_single.last_request_id(), 2);

    // 4. Payload byte bound via ExactRefV1::validate: 33,554,432 admitted, 33,554,433 rejected.
    let ok_ref = ExactRefV1 {
        token: vec![1; MAX_PAYLOAD_BYTES],
        geometry_kind: GeometryKindV1::Solid,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    };
    ok_ref.validate().unwrap();

    let over_ref = ExactRefV1 {
        token: vec![1; MAX_PAYLOAD_BYTES + 1],
        geometry_kind: GeometryKindV1::Solid,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    };
    assert_eq!(
        over_ref.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // ExactRefV1 validation: empty token, invalid recipe, wrong geometry kind, planar authority.
    let mut empty_tok = ok_ref.clone();
    empty_tok.token.clear();
    assert_eq!(
        empty_tok.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_recipe = ok_ref.clone();
    bad_recipe.recipe_valid = false;
    assert_eq!(
        bad_recipe.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_kind = ok_ref.clone();
    bad_kind.geometry_kind = GeometryKindV1::Curve;
    assert_eq!(
        bad_kind.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_auth = ok_ref;
    bad_auth.authority = ExactAuthorityV1::ExactPlanarWithRecipe;
    assert_eq!(
        bad_auth.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );
}

#[test]
fn plan_v1_validation_rejects_malformed_plans_and_preselected_modes_work() {
    // Constructible PlanV1 validation checks.
    let valid_plan = PlanV1 {
        schema_version: 1,
        correlation: corr(41, 4),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::Sphere {
            center: [1.0, 2.0, 3.0],
            radius: 2.0,
            frame: CPlaneFrameV1::WORLD_TOP,
            producer: SphereProducerV1::ExactSphere,
        },
    };
    valid_plan.validate().unwrap();

    let mut bad_consume = valid_plan.clone();
    bad_consume.consume_ids = vec![OBJ_A];
    assert_eq!(
        bad_consume.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_history = valid_plan.clone();
    bad_history.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        bad_history.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_radius = valid_plan.clone();
    bad_radius.family = FamilyPlanV1::Sphere {
        center: [1.0, 2.0, 3.0],
        radius: 0.0,
        frame: CPlaneFrameV1::WORLD_TOP,
        producer: SphereProducerV1::ExactSphere,
    };
    assert_eq!(
        bad_radius.validate().unwrap_err().code,
        ErrorCodeV1::NonPositiveRadius
    );

    let mut nan_radius = valid_plan.clone();
    nan_radius.family = FamilyPlanV1::Sphere {
        center: [1.0, 2.0, 3.0],
        radius: f64::NAN,
        frame: CPlaneFrameV1::WORLD_TOP,
        producer: SphereProducerV1::ExactSphere,
    };
    assert_eq!(
        nan_radius.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut zero_sess = valid_plan;
    zero_sess.correlation.session_id = 0;
    assert_eq!(
        zero_sess.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Preselected FitPoints at Session::begin emits AwaitService immediately; coplanar refuses.
    let mut cfg_fp = default_input(91);
    cfg_fp.family.options.construction = ConstructionModeV1::FitPoints;
    cfg_fp.family.resolved_mode_facts = Some(ResolvedModeFactsV1 {
        curve_facts: None,
        fit_points: vec![
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
        ],
    });
    let (mut s_fp, step_fp) = Session::begin(cfg_fp).unwrap();
    let req_fp = match step_fp.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService for preselected FitPoints, got {other:?}"),
    };
    let reply_fp = resolve_sphere_service(&req_fp, CPlaneFrameV1::WORLD_TOP).unwrap();
    match s_fp.feed(reply_event(91, 2, reply_fp)).unwrap().outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::MissingModeFacts);
            assert!(error.diagnostic.contains("4 non-coplanar"));
        }
        other => panic!("expected terminal Refused for coplanar FitPoints, got {other:?}"),
    }

    // Cancel while AwaitService is pending closes session cleanly.
    let (mut s_cancel, _) = Session::begin(default_input(92)).unwrap();
    s_cancel
        .feed(parsed_event(92, 2, ParsedInputV1::Point([1.0, 2.0, 3.0])))
        .unwrap();
    s_cancel
        .feed(parsed_event(92, 3, ParsedInputV1::Scalar(2.0)))
        .unwrap();
    assert!(s_cancel.pending_service_request().is_some());
    let cancelled = s_cancel
        .feed(parsed_event(92, 4, ParsedInputV1::Cancel))
        .unwrap();
    assert_eq!(cancelled.outcome, StepOutcomeV1::Cancelled);
    assert!(s_cancel.is_closed());
    assert!(s_cancel.pending_service_request().is_none());

    // Enter in Diameter mode cancels instead of applying sticky radius default.
    let mut cfg_diam = default_input(93);
    cfg_diam.family.options.size = SizeModeV1::Diameter;
    let (mut s_diam, _) = Session::begin(cfg_diam).unwrap();
    s_diam
        .feed(parsed_event(93, 2, ParsedInputV1::Point([0.0, 0.0, 0.0])))
        .unwrap();
    let diam_enter = s_diam
        .feed(parsed_event(93, 3, ParsedInputV1::Enter))
        .unwrap();
    assert_eq!(diam_enter.outcome, StepOutcomeV1::Cancelled);
    assert!(s_diam.is_closed());

    // Pre-resolved AroundCurve at begin initializes center so Enter and point-pick work.
    let curve_ref = OperandRefV1 {
        object_id: OBJ_A,
        revision: 7,
        component: Some(ComponentRefV1 {
            owner_id: OBJ_A,
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 7,
        }),
    };
    let mut cfg_ac = default_input(94);
    cfg_ac.family.options.construction = ConstructionModeV1::AroundCurve;
    cfg_ac.family.defaults.radius = 2.5;
    cfg_ac.family.resolved_mode_facts = Some(ResolvedModeFactsV1 {
        curve_facts: Some(CurveFrameFactsV1 {
            curve: curve_ref,
            point: [2.0, 0.0, 0.0],
            tangent: [0.0, 1.0, 0.0],
        }),
        fit_points: Vec::new(),
    });
    let (mut s_ac_enter, ac_step0) = Session::begin(cfg_ac.clone()).unwrap();
    assert!(matches!(
        ac_step0.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::Size(SizeModeV1::Radius),
            ..
        }
    ));
    let ac_req = match s_ac_enter
        .feed(parsed_event(94, 2, ParsedInputV1::Enter))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService on AroundCurve Enter, got {other:?}"),
    };
    let ac_reply = resolve_sphere_service(&ac_req, s_ac_enter.cplane()).unwrap();
    match s_ac_enter
        .feed(reply_event(94, 3, ac_reply))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::Ready { plan } => match plan.family {
            FamilyPlanV1::Sphere { center, radius, .. } => {
                assert_vec_close(center, [2.0, 0.0, 0.0], 1e-12);
                assert!((radius - 2.5).abs() <= 1e-12);
            }
        },
        other => panic!("expected Ready, got {other:?}"),
    }

    let (mut s_ac_pick, _) = Session::begin(cfg_ac).unwrap();
    let ac_pick_req = match s_ac_pick
        .feed(parsed_event(94, 2, ParsedInputV1::Point([5.0, 0.0, 0.0])))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService on AroundCurve point pick, got {other:?}"),
    };
    let ac_pick_reply = resolve_sphere_service(&ac_pick_req, s_ac_pick.cplane()).unwrap();
    match s_ac_pick
        .feed(reply_event(94, 3, ac_pick_reply))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::Ready { plan } => match plan.family {
            FamilyPlanV1::Sphere { radius, .. } => assert!((radius - 3.0).abs() <= 1e-12),
        },
        other => panic!("expected Ready, got {other:?}"),
    }

    // AroundCurve rejects CurveFrameFactsV1 whose component occurrence differs from selected curve.
    let mut cfg_ac_sel = default_input(95);
    cfg_ac_sel.family.options.construction = ConstructionModeV1::AroundCurve;
    let (mut s_ac_comp, _) = Session::begin(cfg_ac_sel).unwrap();
    s_ac_comp
        .feed(parsed_event(95, 2, ParsedInputV1::Select(vec![curve_ref])))
        .unwrap();
    let wrong_comp = OperandRefV1 {
        object_id: OBJ_A,
        revision: 7,
        component: Some(ComponentRefV1 {
            owner_id: OBJ_A,
            kind: ComponentKindV1::Edge,
            occurrence: 1,
            revision: 7,
        }),
    };
    let mismatch_step = s_ac_comp
        .feed(parsed_event(
            95,
            3,
            ParsedInputV1::Sphere(SphereParsedInputV1::CurveFacts(CurveFrameFactsV1 {
                curve: wrong_comp,
                point: [2.0, 0.0, 0.0],
                tangent: [0.0, 1.0, 0.0],
            })),
        ))
        .unwrap();
    assert!(matches!(
        mismatch_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::AroundCurvePoint,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::InvalidIdentity,
                ..
            }),
            ..
        }
    ));

    // Singular CPlane frame (x_axis == y_axis) rejected; invalid-identity error validates cleanly.
    let mut singular_frame = default_input(96);
    singular_frame.family.cplane = CPlaneFrameV1 {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [1.0, 0.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    assert_eq!(
        Session::begin(singular_frame).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut zero_id = default_input(0);
    zero_id.correlation.session_id = 0;
    let zero_err = Session::begin(zero_id).unwrap_err();
    zero_err.validate().unwrap();

    // Overflow-safe point-picked radius at [1e155, 0, 0] from [0, 0, 0].
    let (mut s_huge, _) = Session::begin(default_input(97)).unwrap();
    s_huge
        .feed(parsed_event(97, 2, ParsedInputV1::Point([0.0, 0.0, 0.0])))
        .unwrap();
    let huge_req = match s_huge
        .feed(parsed_event(97, 3, ParsedInputV1::Point([1e155, 0.0, 0.0])))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService for huge finite pick, got {other:?}"),
    };
    assert_eq!(
        huge_req.request,
        FamilyServiceRequestV1::ResolveSphereFrame {
            construction: ConstructionModeV1::Default,
            points: vec![[0.0, 0.0, 0.0]],
            size_mode: SizeModeV1::Radius,
            size_value: Some(1e155),
            curve_facts: None,
        }
    );
}
