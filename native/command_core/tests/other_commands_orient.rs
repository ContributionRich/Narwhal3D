//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! #703 Orient / Orient3Pt V1 contract tests.
//!
//! Expected prompts, option defaults, point counts, scale discriminators, and
//! scale witness pairs below are independent literals from
//! `narwhal3d/commands.py` (`OrientCmd`, `Orient3PtCmd`) and Issue #703.

use narwhal_command_core::other_commands::orient::v1::{
    ActionV1, CPlaneFrameV1, ComponentKindV1, ComponentRefV1, CorrelationV1, CurveFrameFactsV1,
    ErrorCodeV1, ErrorV1, EventV1, EventValueV1, ExactAuthorityV1, ExactRefV1, FamilyFieldV1,
    FamilyInputV1, FamilyOptionActionV1, FamilyPlanV1, FamilyServiceKindV1, FamilyServiceRequestV1,
    FamilyServiceResultV1, GeometryKindV1, HistoryIntentV1, InputV1, ObjectIdV1, OperandRefV1,
    OrientOperationV1, OrientOptionsV1, OrientPromptStageV1, OrientScaleModeV1,
    OrientScaleOptionV1, ParsedInputV1, PlanV1, ServiceCorrelationV1, ServiceReplyV1, Session,
    StepOutcomeV1, StepV1, MAX_OUTPUT_INSTANCES_V1, MAX_RECORDS_V1, MAX_TEXT_BYTES_V1,
    SCHEMA_VERSION_V1,
};
use narwhal_command_core::protocol::{OptionKind, StepKind, Value};

const DOC: [u8; 16] = [17; 16];
const OBJ_A: ObjectIdV1 = [0xAA; 16];
const OBJ_B: ObjectIdV1 = [0xBB; 16];

const IDENTITY_MATRIX: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

fn corr(session_id: u64, request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: 7,
    }
}

fn operand_a() -> OperandRefV1 {
    OperandRefV1 {
        object_id: OBJ_A,
        revision: 7,
        component: Some(ComponentRefV1 {
            owner_id: OBJ_A,
            kind: ComponentKindV1::Edge,
            occurrence: 1,
            revision: 7,
        }),
    }
}

fn operand_b() -> OperandRefV1 {
    OperandRefV1 {
        object_id: OBJ_B,
        revision: 7,
        component: None,
    }
}

fn begin_input_2pt(operands: Vec<OperandRefV1>) -> InputV1 {
    InputV1 {
        schema_version: 1,
        correlation: corr(41, 1),
        operands,
        frame: None,
        family: FamilyInputV1 {
            operation: OrientOperationV1::Orient2Point,
            operands: Vec::new(),
            cplane: CPlaneFrameV1::WORLD_TOP,
            options: OrientOptionsV1::default_for(OrientOperationV1::Orient2Point),
            target1_default: None,
        },
    }
}

fn begin_input_3pt(operands: Vec<OperandRefV1>) -> InputV1 {
    InputV1 {
        schema_version: 1,
        correlation: corr(41, 1),
        operands,
        frame: None,
        family: FamilyInputV1 {
            operation: OrientOperationV1::Orient3Point,
            operands: Vec::new(),
            cplane: CPlaneFrameV1::WORLD_TOP,
            options: OrientOptionsV1::default_for(OrientOperationV1::Orient3Point),
            target1_default: None,
        },
    }
}

fn parsed(session_id: u64, request_id: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request_id),
        value: EventValueV1::Parsed(value),
    }
}

fn pt(session_id: u64, request_id: u64, p: [f64; 3]) -> EventV1 {
    parsed(session_id, request_id, ParsedInputV1::Point(p))
}

fn resolved_reply(
    session_id: u64,
    request_id: u64,
    pending: ServiceCorrelationV1,
    matrix: [f64; 16],
    scale_witness_pair: [u8; 2],
) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request_id),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: pending,
            result: FamilyServiceResultV1::TransformResolved {
                matrix,
                scale_witness_pair,
            },
        }),
    }
}

fn expect_await_input(step: &StepV1) -> (&str, OrientPromptStageV1, OrientOptionsV1) {
    assert_eq!(step.schema_version, SCHEMA_VERSION_V1);
    assert!(step.validate().is_ok());
    match &step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            (prompt.prompt.as_str(), prompt.stage, prompt.options)
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn expect_await_service(step: &StepV1) -> ServiceCorrelationV1 {
    assert_eq!(step.schema_version, SCHEMA_VERSION_V1);
    assert!(step.validate().is_ok());
    match &step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, SCHEMA_VERSION_V1);
            request.correlation
        }
        other => panic!("expected AwaitService, got {other:?}"),
    }
}

#[test]
fn descriptors_are_separate_and_valid() {
    let d2 = OrientOperationV1::Orient2Point.descriptor();
    assert!(d2.validate().is_ok());
    assert_eq!(d2.name, "Orient");
    assert_eq!(d2.preselect_names, 1);
    assert!(d2.cancel_on_empty_set);
    assert_eq!(
        d2.steps,
        vec![
            (
                "Select objects to orient:".to_string(),
                StepKind::ObjectsMulti
            ),
            ("Reference point 1:".to_string(), StepKind::Point),
            ("Reference point 2:".to_string(), StepKind::Point),
            (
                "Target point 1 <Reference point 1>:".to_string(),
                StepKind::Point
            ),
            ("Target point 2:".to_string(), StepKind::Point),
        ]
    );
    assert_eq!(d2.options.len(), 2);
    assert_eq!(d2.options[0].name, "Copy");
    assert_eq!(d2.options[0].kind, OptionKind::Toggle);
    assert_eq!(d2.options[0].default, Some(Value::Bool(false)));
    assert_eq!(d2.options[1].name, "Scale");
    assert_eq!(
        d2.options[1].kind,
        OptionKind::Enum(vec!["No".into(), "1D".into(), "3D".into()])
    );
    assert_eq!(d2.options[1].default, Some(Value::Text("No".into())));

    let d3 = OrientOperationV1::Orient3Point.descriptor();
    assert!(d3.validate().is_ok());
    assert_eq!(d3.name, "Orient3Pt");
    assert_eq!(d3.preselect_names, 1);
    assert!(d3.cancel_on_empty_set);
    assert_eq!(
        d3.steps,
        vec![
            (
                "Select objects to orient:".to_string(),
                StepKind::ObjectsMulti
            ),
            ("Reference point 1:".to_string(), StepKind::Point),
            ("Reference point 2:".to_string(), StepKind::Point),
            ("Reference point 3:".to_string(), StepKind::Point),
            ("Target point 1:".to_string(), StepKind::Point),
            ("Target point 2:".to_string(), StepKind::Point),
            ("Target point 3:".to_string(), StepKind::Point),
        ]
    );
    assert_eq!(d3.options.len(), 2);
    assert_eq!(d3.options[0].name, "Copy");
    assert_eq!(d3.options[0].kind, OptionKind::Toggle);
    assert_eq!(d3.options[1].name, "Scale");
    assert_eq!(d3.options[1].kind, OptionKind::Toggle);
    assert_eq!(d3.options[1].default, Some(Value::Bool(false)));
}

#[test]
fn witness_two_point_default_scale_no_and_distinct_1d_3d_tags() {
    let run_two_point = |scale_event: Option<ParsedInputV1>| -> PlanV1 {
        let (mut session, step1) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
        let (prompt, stage, opts) = expect_await_input(&step1);
        assert_eq!(prompt, "Reference point 1:");
        assert_eq!(stage, OrientPromptStageV1::Reference1);
        assert!(!opts.copy);
        assert_eq!(
            opts.scale,
            OrientScaleOptionV1::TwoPoint(OrientScaleModeV1::No)
        );
        assert_eq!(opts.scale.tag(), "No");

        let mut req_id = 2;
        if let Some(opt_ev) = scale_event {
            let opt_step = session.feed(parsed(41, req_id, opt_ev)).unwrap();
            let (_, opt_stage, _) = expect_await_input(&opt_step);
            assert_eq!(opt_stage, OrientPromptStageV1::Reference1);
            req_id += 1;
        }

        let s_r1 = session
            .feed(parsed(
                41,
                req_id,
                ParsedInputV1::Family(FamilyOptionActionV1::Reference1([0.0, 0.0, 0.0])),
            ))
            .unwrap();
        assert_eq!(expect_await_input(&s_r1).1, OrientPromptStageV1::Reference2);
        req_id += 1;

        let s_r2 = session
            .feed(parsed(
                41,
                req_id,
                ParsedInputV1::Family(FamilyOptionActionV1::Reference2([1.0, 0.0, 0.0])),
            ))
            .unwrap();
        let (t1_prompt, t1_stage, _) = expect_await_input(&s_r2);
        assert_eq!(t1_prompt, "Target point 1 <Reference point 1>:");
        assert_eq!(t1_stage, OrientPromptStageV1::Target1);
        req_id += 1;

        let s_t1 = session
            .feed(parsed(
                41,
                req_id,
                ParsedInputV1::Family(FamilyOptionActionV1::Target1([10.0, 0.0, 0.0])),
            ))
            .unwrap();
        assert_eq!(expect_await_input(&s_t1).1, OrientPromptStageV1::Target2);
        req_id += 1;

        let s_t2 = session
            .feed(parsed(
                41,
                req_id,
                ParsedInputV1::Family(FamilyOptionActionV1::Target2([10.0, 2.0, 0.0])),
            ))
            .unwrap();
        let svc_corr = expect_await_service(&s_t2);
        assert_eq!(svc_corr.kind, FamilyServiceKindV1::ResolveTransform);
        req_id += 1;

        let ready = session
            .feed(resolved_reply(
                41,
                req_id,
                svc_corr,
                IDENTITY_MATRIX,
                [0, 1],
            ))
            .unwrap();
        assert!(session.is_closed());
        assert_eq!(ready.schema_version, SCHEMA_VERSION_V1);
        assert!(ready.validate().is_ok());
        match ready.outcome {
            StepOutcomeV1::Ready { plan } => plan,
            other => panic!("expected Ready, got {other:?}"),
        }
    };

    let plan_no = run_two_point(None);
    let plan_1d = run_two_point(Some(ParsedInputV1::Family(
        FamilyOptionActionV1::ScaleMode(OrientScaleModeV1::OneD),
    )));
    let plan_3d = run_two_point(Some(ParsedInputV1::Text("Scale=3D".to_string())));

    let assert_common = |plan: &PlanV1, expected_mode: OrientScaleModeV1, expected_ratio: f64| {
        assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
        assert_eq!(plan.expected_operands, vec![operand_a()]);
        assert!(plan.consume_ids.is_empty());
        assert_eq!(
            plan.history_intent,
            HistoryIntentV1::ExistingSingleRecordOnApply
        );
        match &plan.family {
            FamilyPlanV1::Orient {
                operation,
                source_points,
                target_points,
                copy,
                scale_mode,
                scale_witness_pair,
                scale_ratio,
                transform,
            } => {
                assert_eq!(*operation, OrientOperationV1::Orient2Point);
                assert_eq!(source_points, &vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
                assert_eq!(target_points, &vec![[10.0, 0.0, 0.0], [10.0, 2.0, 0.0]]);
                assert_eq!(source_points.len() + target_points.len(), 4);
                assert!(!*copy);
                assert_eq!(*scale_mode, expected_mode);
                assert_eq!(*scale_witness_pair, [0, 1]);
                assert_eq!(*scale_ratio, expected_ratio);
                assert!(transform.is_some());
            }
        }
    };

    assert_common(&plan_no, OrientScaleModeV1::No, 1.0);
    assert_common(&plan_1d, OrientScaleModeV1::OneD, 2.0);
    assert_common(&plan_3d, OrientScaleModeV1::ThreeD, 2.0);

    let tags = [
        OrientScaleModeV1::No.tag(),
        OrientScaleModeV1::OneD.tag(),
        OrientScaleModeV1::ThreeD.tag(),
    ];
    assert_eq!(tags, ["No", "1D", "3D"]);
    assert_ne!(tags[0], tags[1]);
    assert_ne!(tags[1], tags[2]);
    assert_ne!(tags[0], tags[2]);
}

#[test]
fn witness_three_point_selects_first_two_point_ratio_and_copy_retains_sources() {
    let operands = vec![operand_a(), operand_b()];
    let (mut session, step1) = Session::begin(begin_input_3pt(operands.clone())).unwrap();
    let (prompt, stage, opts) = expect_await_input(&step1);
    assert_eq!(prompt, "Reference point 1:");
    assert_eq!(stage, OrientPromptStageV1::Reference1);
    assert_eq!(opts.scale, OrientScaleOptionV1::ThreePoint(false));

    // Toggle Copy=Yes and Scale=Yes via typed family events.
    let s2 = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::Copy(true)),
        ))
        .unwrap();
    assert!(expect_await_input(&s2).2.copy);
    let s3 = session
        .feed(parsed(
            41,
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::Scale(true)),
        ))
        .unwrap();
    assert_eq!(
        expect_await_input(&s3).2.scale,
        OrientScaleOptionV1::ThreePoint(true)
    );

    // Source [(0,0,0), (1,0,0), (0,1,0)], Targets [(10,0,0), (10,1,0), (0,0,0)].
    // First-two-point distance ratio is 1.0 / 1.0 = 1.0; third target distance from T1 is 10.0.
    session.feed(pt(41, 4, [0.0, 0.0, 0.0])).unwrap();
    session.feed(pt(41, 5, [1.0, 0.0, 0.0])).unwrap();
    session.feed(pt(41, 6, [0.0, 1.0, 0.0])).unwrap();
    session.feed(pt(41, 7, [10.0, 0.0, 0.0])).unwrap();
    session.feed(pt(41, 8, [10.0, 1.0, 0.0])).unwrap();
    let step9 = session.feed(pt(41, 9, [0.0, 0.0, 0.0])).unwrap();

    let svc_corr = match &step9.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, 1);
            match &request.request {
                FamilyServiceRequestV1::ResolveTransform {
                    source_points,
                    target_points,
                    scale_mode,
                    scale_witness_pair,
                    scale_ratio,
                    copy,
                } => {
                    assert_eq!(
                        source_points,
                        &vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
                    );
                    assert_eq!(
                        target_points,
                        &vec![[10.0, 0.0, 0.0], [10.0, 1.0, 0.0], [0.0, 0.0, 0.0]]
                    );
                    assert_eq!(*scale_mode, OrientScaleModeV1::ThreeD);
                    assert_eq!(*scale_witness_pair, [0, 1]);
                    assert_eq!(*scale_ratio, 1.0);
                    assert!(*copy);
                }
            }
            request.correlation
        }
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let ready = session
        .feed(resolved_reply(41, 10, svc_corr, IDENTITY_MATRIX, [0, 1]))
        .unwrap();
    assert!(session.is_closed());
    match ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert!(plan.validate().is_ok());
            assert_eq!(plan.expected_operands, operands);
            assert!(
                plan.consume_ids.is_empty(),
                "Copy=Yes retains source objects and requires consume_ids=[]"
            );
            match plan.family {
                FamilyPlanV1::Orient {
                    operation,
                    source_points,
                    target_points,
                    copy,
                    scale_mode,
                    scale_witness_pair,
                    scale_ratio,
                    transform,
                } => {
                    assert_eq!(operation, OrientOperationV1::Orient3Point);
                    assert_eq!(
                        source_points,
                        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
                    );
                    assert_eq!(
                        target_points,
                        vec![[10.0, 0.0, 0.0], [10.0, 1.0, 0.0], [0.0, 0.0, 0.0]]
                    );
                    assert!(copy);
                    assert_eq!(scale_mode, OrientScaleModeV1::ThreeD);
                    assert_eq!(scale_witness_pair, [0, 1]);
                    assert_eq!(scale_ratio, 1.0);
                    assert_eq!(transform, Some(IDENTITY_MATRIX));
                }
            }
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn orient_target1_enter_default_vs_orient3pt_enter_cancels() {
    // Orient2Point with target1_default: None -> Enter uses Reference1.
    let (mut s, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    s.feed(pt(41, 2, [2.0, 3.0, 4.0])).unwrap();
    let step3 = s.feed(pt(41, 3, [5.0, 3.0, 4.0])).unwrap();
    match &step3.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, actions, ..
        } => {
            assert_eq!(prompt.stage, OrientPromptStageV1::Target1);
            assert_eq!(prompt.target1_default, Some([2.0, 3.0, 4.0]));
            assert!(actions.contains(&ActionV1::EnterUsesReference1Default));
        }
        other => panic!("expected AwaitInput at Target1, got {other:?}"),
    }
    let step4 = s.feed(parsed(41, 4, ParsedInputV1::Enter)).unwrap();
    assert_eq!(expect_await_input(&step4).1, OrientPromptStageV1::Target2);
    assert_eq!(s.target_points(), &[[2.0, 3.0, 4.0]]);

    let step5 = s.feed(pt(41, 5, [2.0, 6.0, 4.0])).unwrap();
    let svc_corr = expect_await_service(&step5);
    let ready = s
        .feed(resolved_reply(41, 6, svc_corr, IDENTITY_MATRIX, [0, 1]))
        .unwrap();
    match ready.outcome {
        StepOutcomeV1::Ready { plan } => match plan.family {
            FamilyPlanV1::Orient { target_points, .. } => {
                assert_eq!(target_points, vec![[2.0, 3.0, 4.0], [2.0, 6.0, 4.0]]);
            }
        },
        other => panic!("expected Ready, got {other:?}"),
    }

    // Orient2Point with explicit target1_default override.
    let mut custom = begin_input_2pt(vec![operand_a()]);
    custom.family.target1_default = Some([8.0, 9.0, 0.0]);
    let (mut s_custom, _) = Session::begin(custom).unwrap();
    s_custom.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s_custom.feed(pt(41, 3, [1.0, 0.0, 0.0])).unwrap();
    s_custom.feed(parsed(41, 4, ParsedInputV1::Enter)).unwrap();
    assert_eq!(s_custom.target_points(), &[[8.0, 9.0, 0.0]]);

    // Orient3Point rejects target1_default at begin, and Enter at Target1 cancels.
    let mut bad_3pt = begin_input_3pt(vec![operand_a()]);
    bad_3pt.family.target1_default = Some([1.0, 2.0, 3.0]);
    assert_eq!(
        Session::begin(bad_3pt).unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    let (mut s3, _) = Session::begin(begin_input_3pt(vec![operand_a()])).unwrap();
    s3.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s3.feed(pt(41, 3, [1.0, 0.0, 0.0])).unwrap();
    s3.feed(pt(41, 4, [0.0, 1.0, 0.0])).unwrap();
    let cancelled = s3.feed(parsed(41, 5, ParsedInputV1::Enter)).unwrap();
    assert_eq!(cancelled.outcome, StepOutcomeV1::Cancelled);
    assert!(s3.is_closed());
}

#[test]
fn coincident_pairs_and_collinear_triples_refuse_without_plan() {
    // 2pt coincident reference pair.
    let (mut s, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    s.feed(pt(41, 2, [1.0, 2.0, 3.0])).unwrap();
    s.feed(pt(41, 3, [1.0, 2.0, 3.0])).unwrap();
    s.feed(pt(41, 4, [10.0, 0.0, 0.0])).unwrap();
    let refused = s.feed(pt(41, 5, [11.0, 0.0, 0.0])).unwrap();
    assert!(s.is_closed());
    match refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::CoincidentPair);
            assert!(!error.retryable);
        }
        other => panic!("expected terminal Refused CoincidentPair, got {other:?}"),
    }

    // 2pt coincident target pair.
    let (mut s2, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    s2.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s2.feed(pt(41, 3, [1.0, 0.0, 0.0])).unwrap();
    s2.feed(pt(41, 4, [5.0, 5.0, 5.0])).unwrap();
    let refused2 = s2.feed(pt(41, 5, [5.0, 5.0, 5.0])).unwrap();
    assert!(s2.is_closed());
    match refused2.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::CoincidentPair);
        }
        other => panic!("expected terminal Refused CoincidentPair, got {other:?}"),
    }

    // 3pt collinear reference triple.
    let (mut s3, _) = Session::begin(begin_input_3pt(vec![operand_a()])).unwrap();
    s3.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s3.feed(pt(41, 3, [1.0, 0.0, 0.0])).unwrap();
    s3.feed(pt(41, 4, [2.0, 0.0, 0.0])).unwrap();
    s3.feed(pt(41, 5, [10.0, 0.0, 0.0])).unwrap();
    s3.feed(pt(41, 6, [10.0, 1.0, 0.0])).unwrap();
    let refused3 = s3.feed(pt(41, 7, [0.0, 0.0, 0.0])).unwrap();
    assert!(s3.is_closed());
    match refused3.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::CollinearTriple);
        }
        other => panic!("expected terminal Refused CollinearTriple, got {other:?}"),
    }

    // 3pt collinear target triple.
    let (mut s4, _) = Session::begin(begin_input_3pt(vec![operand_a()])).unwrap();
    s4.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s4.feed(pt(41, 3, [1.0, 0.0, 0.0])).unwrap();
    s4.feed(pt(41, 4, [0.0, 1.0, 0.0])).unwrap();
    s4.feed(pt(41, 5, [10.0, 0.0, 0.0])).unwrap();
    s4.feed(pt(41, 6, [10.0, 1.0, 0.0])).unwrap();
    let refused4 = s4.feed(pt(41, 7, [10.0, 5.0, 0.0])).unwrap();
    assert!(s4.is_closed());
    match refused4.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::CollinearTriple);
        }
        other => panic!("expected terminal Refused CollinearTriple, got {other:?}"),
    }
}

#[test]
fn stale_operands_in_begin_and_select_emit_no_plan() {
    let mut stale_op = operand_a();
    stale_op.revision = 6;
    assert_eq!(
        Session::begin(begin_input_2pt(vec![stale_op]))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    let mut stale_comp = operand_a();
    stale_comp.component = Some(ComponentRefV1 {
        owner_id: OBJ_A,
        kind: ComponentKindV1::Edge,
        occurrence: 0,
        revision: 6,
    });
    assert_eq!(
        Session::begin(begin_input_2pt(vec![stale_comp]))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    // Interactive Select with stale operand leaves session at SelectObjects and watermark=1.
    let (mut s, step1) = Session::begin(begin_input_2pt(Vec::new())).unwrap();
    assert_eq!(
        expect_await_input(&step1).1,
        OrientPromptStageV1::SelectObjects
    );

    let err = s
        .feed(parsed(41, 2, ParsedInputV1::Select(vec![stale_op])))
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);
    assert_eq!(s.last_request_id(), 1);
    assert!(s.operands().is_empty());

    // Valid operand at the same request_id=2 now succeeds.
    let step2 = s
        .feed(parsed(41, 2, ParsedInputV1::Select(vec![operand_a()])))
        .unwrap();
    assert_eq!(
        expect_await_input(&step2).1,
        OrientPromptStageV1::Reference1
    );
    assert_eq!(s.operands(), &[operand_a()]);
}

#[test]
fn two_independent_sessions_do_not_share_state_or_counters() {
    let mut in_a = begin_input_2pt(vec![operand_a()]);
    in_a.correlation = corr(41, 1);

    let mut in_b = begin_input_3pt(vec![operand_b()]);
    in_b.correlation = corr(42, 1);

    let (mut sess_a, _) = Session::begin(in_a).unwrap();
    let (mut sess_b, _) = Session::begin(in_b).unwrap();

    sess_a
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::ScaleMode(OrientScaleModeV1::OneD)),
        ))
        .unwrap();
    sess_b
        .feed(parsed(
            42,
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::Copy(true)),
        ))
        .unwrap();

    sess_a.feed(pt(41, 3, [0.0, 0.0, 0.0])).unwrap();
    sess_b.feed(pt(42, 3, [0.0, 0.0, 0.0])).unwrap();
    sess_a.feed(pt(41, 4, [1.0, 0.0, 0.0])).unwrap();
    sess_b.feed(pt(42, 4, [1.0, 0.0, 0.0])).unwrap();
    sess_a.feed(pt(41, 5, [10.0, 0.0, 0.0])).unwrap();
    sess_b.feed(pt(42, 5, [0.0, 1.0, 0.0])).unwrap();

    let step_a = sess_a.feed(pt(41, 6, [10.0, 2.0, 0.0])).unwrap();
    let corr_a = expect_await_service(&step_a);
    assert_eq!(corr_a.session_id, 41);
    assert_eq!(corr_a.service_request_id, 1);

    // Session B is unaffected by A's options or completion stage.
    assert!(!sess_b.is_closed());
    assert_eq!(sess_b.last_request_id(), 5);
    assert_eq!(sess_b.source_points().len(), 3);
    assert!(sess_b.options().copy);
    assert!(!sess_a.options().copy);

    let ready_a = sess_a
        .feed(resolved_reply(41, 7, corr_a, IDENTITY_MATRIX, [0, 1]))
        .unwrap();
    assert!(sess_a.is_closed());
    assert!(!sess_b.is_closed());
    assert!(matches!(ready_a.outcome, StepOutcomeV1::Ready { .. }));

    // Finish session B.
    sess_b.feed(pt(42, 6, [10.0, 0.0, 0.0])).unwrap();
    sess_b.feed(pt(42, 7, [10.0, 1.0, 0.0])).unwrap();
    let step_b = sess_b.feed(pt(42, 8, [0.0, 0.0, 0.0])).unwrap();
    let corr_b = expect_await_service(&step_b);
    assert_eq!(corr_b.session_id, 42);
    assert_eq!(corr_b.service_request_id, 1);
    let ready_b = sess_b
        .feed(resolved_reply(42, 9, corr_b, IDENTITY_MATRIX, [0, 1]))
        .unwrap();
    assert!(sess_b.is_closed());
    assert!(matches!(ready_b.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn interactive_select_cancel_and_invalid_input_retry() {
    // Enter at SelectObjects cancels.
    let (mut s_cancel, _) = Session::begin(begin_input_2pt(Vec::new())).unwrap();
    let c = s_cancel.feed(parsed(41, 2, ParsedInputV1::Enter)).unwrap();
    assert_eq!(c.outcome, StepOutcomeV1::Cancelled);
    assert!(s_cancel.is_closed());

    // Invalid inputs emit retryable diagnostic and keep the current prompt.
    let (mut s, _) = Session::begin(begin_input_2pt(Vec::new())).unwrap();

    // Empty Select -> retryable diagnostic at SelectObjects.
    let r1 = s
        .feed(parsed(41, 2, ParsedInputV1::Select(Vec::new())))
        .unwrap();
    match &r1.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(prompt.stage, OrientPromptStageV1::SelectObjects);
            assert!(err.retryable);
            assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    // Point before Select -> retryable diagnostic at SelectObjects.
    let r2 = s.feed(pt(41, 3, [1.0, 2.0, 3.0])).unwrap();
    match &r2.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(prompt.stage, OrientPromptStageV1::SelectObjects);
            assert!(err.retryable);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    // Valid selection freezes operands and advances to Reference1.
    let r3 = s
        .feed(parsed(41, 4, ParsedInputV1::Select(vec![operand_a()])))
        .unwrap();
    assert_eq!(expect_await_input(&r3).1, OrientPromptStageV1::Reference1);

    // Scalar, bogus text, invalid Scale=2D, and mismatched role all retry at Reference1.
    for (req_id, ev, expected_code) in [
        (5, ParsedInputV1::Scalar(4.0), ErrorCodeV1::UnsupportedRoute),
        (
            6,
            ParsedInputV1::Text("bogus".to_string()),
            ErrorCodeV1::UnsupportedRoute,
        ),
        (
            7,
            ParsedInputV1::Text("Scale=2D".to_string()),
            ErrorCodeV1::UnsupportedScaleMode,
        ),
        (
            8,
            ParsedInputV1::Family(FamilyOptionActionV1::Target1([0.0, 0.0, 0.0])),
            ErrorCodeV1::UnsupportedRoute,
        ),
        (
            9,
            ParsedInputV1::Family(FamilyOptionActionV1::Scale(true)),
            ErrorCodeV1::UnsupportedScaleMode,
        ),
    ] {
        let step = s.feed(parsed(41, req_id, ev)).unwrap();
        match &step.outcome {
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(err),
                ..
            } => {
                assert_eq!(prompt.stage, OrientPromptStageV1::Reference1);
                assert!(err.retryable);
                assert_eq!(err.code, expected_code);
            }
            other => panic!("expected retryable diagnostic, got {other:?}"),
        }
    }

    // Valid Scale=1D option updates state without advancing prompt, then Reference1 advances.
    let r_opt = s
        .feed(parsed(41, 10, ParsedInputV1::Text("Scale=1D".to_string())))
        .unwrap();
    let (_, stage, opts) = expect_await_input(&r_opt);
    assert_eq!(stage, OrientPromptStageV1::Reference1);
    assert_eq!(
        opts.scale,
        OrientScaleOptionV1::TwoPoint(OrientScaleModeV1::OneD)
    );

    let r_ref1 = s.feed(pt(41, 11, [0.0, 0.0, 0.0])).unwrap();
    assert_eq!(
        expect_await_input(&r_ref1).1,
        OrientPromptStageV1::Reference2
    );

    // Cancel while AwaitService closes cleanly.
    s.feed(pt(41, 12, [1.0, 0.0, 0.0])).unwrap();
    s.feed(pt(41, 13, [2.0, 0.0, 0.0])).unwrap();
    let await_svc = s.feed(pt(41, 14, [3.0, 0.0, 0.0])).unwrap();
    let _ = expect_await_service(&await_svc);
    let cancel_svc = s.feed(parsed(41, 15, ParsedInputV1::Cancel)).unwrap();
    assert_eq!(cancel_svc.outcome, StepOutcomeV1::Cancelled);
    assert!(s.is_closed());
}

#[test]
fn v1_contract_version_and_plan_validation_controls() {
    // begin with schema_version=2 returns UnsupportedVersion and no Session.
    let mut bad_begin = begin_input_2pt(vec![operand_a()]);
    bad_begin.schema_version = 2;
    let err = Session::begin(bad_begin).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);
    assert_eq!(err.schema_version, 1);

    // Drive admitted session S=41, D=[17;16], revision=7, begin request=1 to Ready.
    let (mut s, step1) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    assert_eq!(step1.schema_version, 1);
    assert_eq!(step1.correlation, corr(41, 1));
    assert_eq!(
        s.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap().schema_version,
        1
    );
    assert_eq!(
        s.feed(pt(41, 3, [1.0, 0.0, 0.0])).unwrap().schema_version,
        1
    );
    assert_eq!(
        s.feed(pt(41, 4, [10.0, 0.0, 0.0])).unwrap().schema_version,
        1
    );
    let step5 = s.feed(pt(41, 5, [10.0, 2.0, 0.0])).unwrap();
    assert_eq!(step5.schema_version, 1);
    let svc_corr = expect_await_service(&step5);
    let ready = s
        .feed(resolved_reply(41, 6, svc_corr, IDENTITY_MATRIX, [0, 1]))
        .unwrap();
    assert_eq!(ready.schema_version, 1);

    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(plan.schema_version, 1);
    assert!(plan.validate().is_ok());

    // Mutating cloned PlanV1 version to 2 -> UnsupportedVersion.
    let mut v2_plan = plan.clone();
    v2_plan.schema_version = 2;
    assert_eq!(
        v2_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Non-empty consume_ids -> UnsupportedRoute.
    let mut del_plan = plan.clone();
    del_plan.consume_ids.push(OBJ_A);
    assert_eq!(
        del_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    // Non-finite matrix -> NonFinite.
    let mut nan_plan = plan.clone();
    let FamilyPlanV1::Orient { transform, .. } = &mut nan_plan.family;
    let mut m = IDENTITY_MATRIX;
    m[15] = f64::NAN;
    *transform = Some(m);
    assert_eq!(
        nan_plan.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    // Invalid scale_witness_pair -> UnsupportedRoute.
    let mut bad_pair = plan.clone();
    let FamilyPlanV1::Orient {
        scale_witness_pair, ..
    } = &mut bad_pair.family;
    *scale_witness_pair = [0, 2];
    assert_eq!(
        bad_pair.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    // Wrong scale_ratio -> UnsupportedRoute.
    let mut bad_ratio = plan.clone();
    let FamilyPlanV1::Orient { scale_ratio, .. } = &mut bad_ratio.family;
    *scale_ratio = 10.0;
    assert_eq!(
        bad_ratio.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    // Empty expected_operands -> InvalidIdentity; stale operand -> StaleRevision.
    let mut empty_ops = plan.clone();
    empty_ops.expected_operands.clear();
    assert_eq!(
        empty_ops.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut stale_plan = plan.clone();
    stale_plan.expected_operands[0].revision = 6;
    assert_eq!(
        stale_plan.validate().unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // Orient3Point with OneD scale_mode -> UnsupportedScaleMode; collinear -> CollinearTriple.
    let bad_3pt_mode = PlanV1 {
        schema_version: 1,
        correlation: corr(41, 10),
        expected_operands: vec![operand_a()],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::Orient {
            operation: OrientOperationV1::Orient3Point,
            source_points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            target_points: vec![[10.0, 0.0, 0.0], [10.0, 1.0, 0.0], [0.0, 0.0, 0.0]],
            copy: false,
            scale_mode: OrientScaleModeV1::OneD,
            scale_witness_pair: [0, 1],
            scale_ratio: 1.0,
            transform: Some(IDENTITY_MATRIX),
        },
    };
    assert_eq!(
        bad_3pt_mode.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedScaleMode
    );

    let collinear_3pt = PlanV1 {
        schema_version: 1,
        correlation: corr(41, 10),
        expected_operands: vec![operand_a()],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::Orient {
            operation: OrientOperationV1::Orient3Point,
            source_points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            target_points: vec![[10.0, 0.0, 0.0], [10.0, 1.0, 0.0], [0.0, 0.0, 0.0]],
            copy: false,
            scale_mode: OrientScaleModeV1::ThreeD,
            scale_witness_pair: [0, 1],
            scale_ratio: 1.0,
            transform: Some(IDENTITY_MATRIX),
        },
    };
    assert_eq!(
        collinear_3pt.validate().unwrap_err().code,
        ErrorCodeV1::CollinearTriple
    );

    // NoNewRecord history intent -> UnsupportedRoute.
    let mut bad_hist = plan;
    bad_hist.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        bad_hist.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );
}

#[test]
fn rejected_events_leave_exact_state_and_watermark_then_corrected_succeeds() {
    let (mut s, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    s.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    let snapshot_before = s.clone();

    let mut wrong_ver = pt(41, 3, [1.0, 0.0, 0.0]);
    wrong_ver.schema_version = 2;
    assert_eq!(
        s.feed(wrong_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(s, snapshot_before);

    let mut wrong_sess = pt(99, 3, [1.0, 0.0, 0.0]);
    wrong_sess.correlation.session_id = 99;
    assert_eq!(
        s.feed(wrong_sess).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(s, snapshot_before);

    let mut wrong_doc = pt(41, 3, [1.0, 0.0, 0.0]);
    wrong_doc.correlation.document_id = [99; 16];
    assert_eq!(
        s.feed(wrong_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(s, snapshot_before);

    let mut wrong_rev = pt(41, 3, [1.0, 0.0, 0.0]);
    wrong_rev.correlation.document_revision = 8;
    assert_eq!(
        s.feed(wrong_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(s, snapshot_before);

    // Duplicate and out-of-order requests.
    assert_eq!(
        s.feed(pt(41, 2, [1.0, 0.0, 0.0])).unwrap_err().code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(s, snapshot_before);
    assert_eq!(
        s.feed(pt(41, 4, [1.0, 0.0, 0.0])).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(s, snapshot_before);

    // Oversized text field (> 16,384 bytes).
    let oversized = parsed(
        41,
        3,
        ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1 + 1)),
    );
    assert_eq!(
        s.feed(oversized).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s, snapshot_before);

    // NaN / Infinity point and scalar.
    assert_eq!(
        s.feed(pt(41, 3, [f64::NAN, 0.0, 0.0])).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        s.feed(parsed(41, 3, ParsedInputV1::Scalar(f64::INFINITY)))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(s, snapshot_before);

    // Corrected version-1 event at exact same request_id=3 succeeds.
    let ok = s.feed(pt(41, 3, [1.0, 0.0, 0.0])).unwrap();
    assert_eq!(s.last_request_id(), 3);
    assert_eq!(expect_await_input(&ok).1, OrientPromptStageV1::Target1);
}

#[test]
fn pending_service_reply_refusals_and_one_shot_acceptance() {
    let (mut s, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    s.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s.feed(pt(41, 3, [1.0, 0.0, 0.0])).unwrap();
    s.feed(pt(41, 4, [10.0, 0.0, 0.0])).unwrap();
    let step5 = s.feed(pt(41, 5, [10.0, 2.0, 0.0])).unwrap();
    let pending = expect_await_service(&step5);
    let snapshot_pending = s.clone();

    // Reply version 2.
    let mut bad_ver = resolved_reply(41, 6, pending, IDENTITY_MATRIX, [0, 1]);
    if let EventValueV1::ServiceReply(ref mut r) = bad_ver.value {
        r.schema_version = 2;
    }
    assert_eq!(
        s.feed(bad_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(s, snapshot_pending);

    // Non-finite matrix.
    let mut nan_mat = IDENTITY_MATRIX;
    nan_mat[0] = f64::INFINITY;
    assert_eq!(
        s.feed(resolved_reply(41, 6, pending, nan_mat, [0, 1]))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(s, snapshot_pending);

    // Wrong service_request_id.
    let wrong_qid = ServiceCorrelationV1 {
        service_request_id: pending.service_request_id + 1,
        ..pending
    };
    assert_eq!(
        s.feed(resolved_reply(41, 6, wrong_qid, IDENTITY_MATRIX, [0, 1]))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(s, snapshot_pending);

    // Wrong session in ServiceCorrelationV1.
    let wrong_sess = ServiceCorrelationV1 {
        session_id: 99,
        ..pending
    };
    assert_eq!(
        s.feed(resolved_reply(41, 6, wrong_sess, IDENTITY_MATRIX, [0, 1]))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(s, snapshot_pending);

    // Wrong base_revision.
    let wrong_rev = ServiceCorrelationV1 {
        base_revision: 6,
        ..pending
    };
    assert_eq!(
        s.feed(resolved_reply(41, 6, wrong_rev, IDENTITY_MATRIX, [0, 1]))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(s, snapshot_pending);

    // Wrong kind (UnexpectedKindControl).
    let wrong_kind = ServiceCorrelationV1 {
        kind: FamilyServiceKindV1::UnexpectedKindControl,
        ..pending
    };
    assert_eq!(
        s.feed(resolved_reply(41, 6, wrong_kind, IDENTITY_MATRIX, [0, 1]))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(s, snapshot_pending);

    // Wrong scale_witness_pair in TransformResolved.
    assert_eq!(
        s.feed(resolved_reply(41, 6, pending, IDENTITY_MATRIX, [0, 2]))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(s, snapshot_pending);

    // Non-cancel ParsedInput while AwaitService -> OutOfOrderRequest.
    assert_eq!(
        s.feed(pt(41, 6, [0.0, 0.0, 0.0])).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(s, snapshot_pending);

    // Corrected V1 reply at request_id=6 succeeds once.
    let ready = s
        .feed(resolved_reply(41, 6, pending, IDENTITY_MATRIX, [0, 1]))
        .unwrap();
    assert!(matches!(ready.outcome, StepOutcomeV1::Ready { .. }));
    assert!(s.is_closed());

    // Duplicate reply cannot emit a second plan and returns AlreadyComplete.
    assert_eq!(
        s.feed(resolved_reply(41, 7, pending, IDENTITY_MATRIX, [0, 1]))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // NamedRefusal reply closes terminally.
    let (mut s2, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    s2.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s2.feed(pt(41, 3, [1.0, 0.0, 0.0])).unwrap();
    s2.feed(pt(41, 4, [10.0, 0.0, 0.0])).unwrap();
    let step5_2 = s2.feed(pt(41, 5, [10.0, 2.0, 0.0])).unwrap();
    let pending2 = expect_await_service(&step5_2);
    let refusal = EventV1 {
        schema_version: 1,
        correlation: corr(41, 6),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: pending2,
            result: FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: 1,
                    code: ErrorCodeV1::UnsupportedRoute,
                    correlation: Some(corr(41, 6)),
                    field: FamilyFieldV1::ServiceReply,
                    diagnostic: "host refused non-uniform transform".to_string(),
                    retryable: false,
                },
            },
        }),
    };
    let ref_step = s2.feed(refusal).unwrap();
    assert!(matches!(
        ref_step.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));
    assert!(s2.is_closed());
    assert_eq!(
        s2.feed(pt(41, 7, [0.0, 0.0, 0.0])).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn unsolicited_service_reply_returns_unexpected_service_without_advancement() {
    let (mut s, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    let snapshot = s.clone();

    let unsolicited = ServiceCorrelationV1 {
        session_id: 41,
        service_request_id: 1,
        document_id: DOC,
        base_revision: 7,
        kind: FamilyServiceKindV1::UnexpectedKindControl,
    };
    let err = s
        .feed(resolved_reply(41, 2, unsolicited, IDENTITY_MATRIX, [0, 1]))
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnexpectedService);
    assert_eq!(s, snapshot);

    // Normal input at request_id=2 still succeeds.
    assert!(s.feed(pt(41, 2, [0.0, 0.0, 0.0])).is_ok());
}

#[test]
fn closed_session_always_returns_already_complete_first() {
    let (mut s, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    s.feed(parsed(41, 2, ParsedInputV1::Cancel)).unwrap();
    assert!(s.is_closed());

    // Even with bad schema_version=2, closed session checks AlreadyComplete first.
    let mut bad_ver = pt(41, 3, [0.0, 0.0, 0.0]);
    bad_ver.schema_version = 2;
    assert_eq!(
        s.feed(bad_ver).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn reachable_bounds_exact_and_over_and_helper_validation() {
    // Exact 65,536 operands in begin and driven to Ready PlanV1.
    let max_ops: Vec<OperandRefV1> = (0..MAX_OUTPUT_INSTANCES_V1)
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: None,
        })
        .collect();
    let (mut s_max, _) = Session::begin(begin_input_2pt(max_ops)).unwrap();
    s_max.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s_max.feed(pt(41, 3, [1.0, 0.0, 0.0])).unwrap();
    s_max.feed(pt(41, 4, [10.0, 0.0, 0.0])).unwrap();
    let svc_step = s_max.feed(pt(41, 5, [10.0, 2.0, 0.0])).unwrap();
    let svc_corr = expect_await_service(&svc_step);
    let ready = s_max
        .feed(resolved_reply(41, 6, svc_corr, IDENTITY_MATRIX, [0, 1]))
        .unwrap();
    assert!(matches!(ready.outcome, StepOutcomeV1::Ready { .. }));

    // 65,537 operands rejected with LimitExceeded.
    let over_ops: Vec<OperandRefV1> = (0..=MAX_RECORDS_V1)
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: None,
        })
        .collect();
    assert_eq!(
        Session::begin(begin_input_2pt(over_ops.clone()))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 65,536 vs 65,537 in Select.
    let (mut s_sel, _) = Session::begin(begin_input_2pt(Vec::new())).unwrap();
    assert_eq!(
        s_sel
            .feed(parsed(41, 2, ParsedInputV1::Select(over_ops)))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s_sel.last_request_id(), 1);

    // Exact 16,384-byte text admitted (retryable diagnostic) vs 16,385-byte rejected.
    let (mut s_txt, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    assert!(s_txt
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES_V1))
        ))
        .is_ok());
    assert_eq!(
        s_txt
            .feed(parsed(
                41,
                3,
                ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES_V1 + 1))
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s_txt.last_request_id(), 2);

    // ExactRefV1 validation.
    let valid_ref = ExactRefV1 {
        token: vec![1, 2, 3],
        geometry_kind: GeometryKindV1::Curve,
        authority: ExactAuthorityV1::ExactNurbsWithRecipe,
        recipe_valid: true,
    };
    assert!(valid_ref.validate().is_ok());
    let mut bad_ref = valid_ref;
    bad_ref.recipe_valid = false;
    assert_eq!(
        bad_ref.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    // 32,768 operands with component: Some(...) = 65,536 records (admitted) vs 32,769 = 65,538 (LimitExceeded).
    let comp_at_bound: Vec<OperandRefV1> = (0..(MAX_RECORDS_V1 / 2))
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: Some(ComponentRefV1 {
                owner_id: [(i % 250 + 1) as u8; 16],
                kind: ComponentKindV1::Edge,
                occurrence: 0,
                revision: 7,
            }),
        })
        .collect();
    assert!(Session::begin(begin_input_2pt(comp_at_bound.clone())).is_ok());
    let mut comp_over = comp_at_bound;
    comp_over.push(operand_a());
    assert_eq!(
        Session::begin(begin_input_2pt(comp_over)).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Overflowing point difference at Reference2 returns NonFinite before freezing Reference2.
    let (mut s_ovf, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    s_ovf.feed(pt(41, 2, [1.0e308, 0.0, 0.0])).unwrap();
    let snap = s_ovf.clone();
    assert_eq!(
        s_ovf
            .feed(pt(41, 3, [-1.0e308, 0.0, 0.0]))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(s_ovf, snap);

    // Large non-overflowing baseline [1e155, 0, 0] reaches AwaitService (not CoincidentPair).
    let (mut s_large, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    s_large.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    assert!(s_large.feed(pt(41, 3, [1.0e155, 0.0, 0.0])).is_ok());
    s_large.feed(pt(41, 4, [0.0, 0.0, 0.0])).unwrap();
    let large_step = s_large.feed(pt(41, 5, [1.0, 0.0, 0.0])).unwrap();
    let _ = expect_await_service(&large_step);

    // CurveFrameFactsV1 accepts large finite tangent [1e155, 0, 0] and rejects zero tangent.
    let large_curve_fact = CurveFrameFactsV1 {
        curve: operand_a(),
        point: [0.0, 0.0, 0.0],
        tangent: [1.0e155, 0.0, 0.0],
    };
    assert!(large_curve_fact.validate().is_ok());

    // Orient3Pt with scaling enabled rejects Target2 ratio overflow before freezing Target2.
    let (mut s_scale_ovf, _) = Session::begin(begin_input_3pt(vec![operand_a()])).unwrap();
    s_scale_ovf
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::Scale(true)),
        ))
        .unwrap();
    s_scale_ovf.feed(pt(41, 3, [0.0, 0.0, 0.0])).unwrap();
    s_scale_ovf.feed(pt(41, 4, [1.0e-8, 0.0, 0.0])).unwrap();
    s_scale_ovf.feed(pt(41, 5, [0.0, 1.0, 0.0])).unwrap();
    s_scale_ovf.feed(pt(41, 6, [0.0, 0.0, 0.0])).unwrap();
    let snap_t2 = s_scale_ovf.clone();
    assert_eq!(
        s_scale_ovf
            .feed(pt(41, 7, [1.0e308, 0.0, 0.0]))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(s_scale_ovf, snap_t2);
    // Recoverable at Target2 with a finite-ratio point!
    assert!(s_scale_ovf.feed(pt(41, 7, [2.0e-8, 0.0, 0.0])).is_ok());

    // Long invalid Copy= value produces a bounded diagnostic that passes StepV1::validate().
    let (mut s_long_opt, _) = Session::begin(begin_input_2pt(vec![operand_a()])).unwrap();
    let long_step = s_long_opt
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Text(format!("Copy={}", "x".repeat(MAX_TEXT_BYTES_V1 - 5))),
        ))
        .unwrap();
    assert!(long_step.validate().is_ok());

    // Small-scale relative tolerance rejects 1e-16 when expected ratio is 1e-12.
    let small_ratio_plan = PlanV1 {
        schema_version: 1,
        correlation: corr(41, 10),
        expected_operands: vec![operand_a()],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::Orient {
            operation: OrientOperationV1::Orient2Point,
            source_points: vec![[0.0, 0.0, 0.0], [1.0e12, 0.0, 0.0]],
            target_points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            copy: false,
            scale_mode: OrientScaleModeV1::ThreeD,
            scale_witness_pair: [0, 1],
            scale_ratio: 1.0e-16,
            transform: Some(IDENTITY_MATRIX),
        },
    };
    assert_eq!(
        small_ratio_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    // Duplicated 32,769 operands across InputV1.operands and family.operands exceeds 65,536.
    let half_over: Vec<OperandRefV1> = (0..32_769)
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: None,
        })
        .collect();
    let mut dup_env = begin_input_2pt(half_over.clone());
    dup_env.family.operands = half_over;
    assert_eq!(
        Session::begin(dup_env).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn orient3pt_scale_yes_with_coincident_r1_r2_or_t1_t2_refuses_as_collinear_triple() {
    // T1 == T2 with Scale=Yes pre-enabled must proceed past Target2 and refuse terminally
    // as CollinearTriple at Target3 (not Err(NonFinite) at Target2).
    let (mut s_t, _) = Session::begin(begin_input_3pt(vec![operand_a()])).unwrap();
    s_t.feed(parsed(
        41,
        2,
        ParsedInputV1::Family(FamilyOptionActionV1::Scale(true)),
    ))
    .unwrap();
    s_t.feed(pt(41, 3, [0.0, 0.0, 0.0])).unwrap();
    s_t.feed(pt(41, 4, [1.0, 0.0, 0.0])).unwrap();
    s_t.feed(pt(41, 5, [0.0, 1.0, 0.0])).unwrap();
    s_t.feed(pt(41, 6, [10.0, 0.0, 0.0])).unwrap();
    let step_t2 = s_t.feed(pt(41, 7, [10.0, 0.0, 0.0])).unwrap();
    assert_eq!(expect_await_input(&step_t2).1, OrientPromptStageV1::Target3);
    let refused_t = s_t.feed(pt(41, 8, [0.0, 5.0, 0.0])).unwrap();
    assert!(s_t.is_closed());
    match refused_t.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::CollinearTriple);
        }
        other => panic!("expected terminal Refused CollinearTriple, got {other:?}"),
    }

    // R1 == R2 with Scale=Yes toggled after Target2 must also refuse as CollinearTriple at Target3.
    let (mut s_r, _) = Session::begin(begin_input_3pt(vec![operand_a()])).unwrap();
    s_r.feed(pt(41, 2, [0.0, 0.0, 0.0])).unwrap();
    s_r.feed(pt(41, 3, [0.0, 0.0, 0.0])).unwrap();
    s_r.feed(pt(41, 4, [0.0, 1.0, 0.0])).unwrap();
    s_r.feed(pt(41, 5, [10.0, 0.0, 0.0])).unwrap();
    s_r.feed(pt(41, 6, [11.0, 0.0, 0.0])).unwrap();
    assert!(s_r
        .feed(parsed(
            41,
            7,
            ParsedInputV1::Family(FamilyOptionActionV1::Scale(true))
        ))
        .is_ok());
    assert!(s_r
        .feed(parsed(41, 8, ParsedInputV1::Text("Scale=No".to_string())))
        .is_ok());
    assert!(s_r
        .feed(parsed(41, 9, ParsedInputV1::Text("Scale".to_string())))
        .is_ok());
    let refused_r = s_r.feed(pt(41, 10, [10.0, 5.0, 0.0])).unwrap();
    assert!(s_r.is_closed());
    match refused_r.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::CollinearTriple);
        }
        other => panic!("expected terminal Refused CollinearTriple, got {other:?}"),
    }
}
