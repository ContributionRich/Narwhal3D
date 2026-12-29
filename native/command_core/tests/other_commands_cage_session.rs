//! #732 CageEdit V1 contract and literal acceptance tests.
//!
//! All expected prompts, active-axis parameter sets, binding schema fields,
//! NURBS surface literals, and refusal rules are derived from
//! `narwhal3d/surface_commands.py` (`CageEditCmd`), `narwhal3d/cage.py`,
//! `native/pure_core/src/cage.rs`, and the issue #732 witnesses.

use narwhal_command_core::other_commands::cage_session::v1::{
    ActionV1, ActiveParameterOptionV1, AxisV1, CPlaneFrameV1, CageOperationV1, CageProducerV1,
    CaptiveBindingV1, CaptiveFactV1, CaptiveKindV1, ComponentKindV1, ComponentRefV1,
    ControllerModeV1, CorrelationV1, ErrorCodeV1, ErrorV1, EventV1, EventValueV1, ExactAuthorityV1,
    ExactCaptiveRefV1, ExactRefV1, FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1, FamilyPlanV1,
    FamilyServiceKindV1, FamilyServiceRequestV1, FamilyServiceResultV1, GeometryKindV1,
    HistoryIntentV1, InputV1, NamedRefusal, ObjectIdV1, OperandRefV1, ParsedInputV1,
    PersistedCageBindingV1, PersistedCaptiveRecordV1, PromptStageV1, ServiceCorrelationV1,
    ServiceReplyV1, Session, StepOutcomeV1, SurfaceControlNetV1, UnsupportedCageOptionV1,
    MAX_PAYLOAD_BYTES_V1, MAX_RECORDS_V1, MAX_TEXT_BYTES_V1, SCHEMA_VERSION_V1,
};
use narwhal_pure_core::cage::Cage;

const DOC: [u8; 16] = [17; 16];
const CAPTIVE_A: ObjectIdV1 = [0xAA; 16];
const CAPTIVE_B: ObjectIdV1 = [0xBB; 16];

fn corr(session_id: u64, request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: 7,
    }
}

fn operand(id: ObjectIdV1) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id,
        revision: 7,
        component: None,
    }
}

fn untrimmed_surface_captive(id: ObjectIdV1, rest: Vec<u8>) -> CaptiveFactV1 {
    CaptiveFactV1 {
        operand: operand(id),
        kind: CaptiveKindV1::UntrimmedSurface,
        trimmed: false,
        is_solid: false,
        is_controller: false,
        rest,
        recipe_ref: Some(b"recipe:untrimmed-nurbs-surface:v1".to_vec()),
        surface_net: None,
    }
}

fn begin_input_with(
    session_id: u64,
    controller: ControllerModeV1,
    captives: Vec<CaptiveFactV1>,
) -> InputV1 {
    let operands = captives.iter().map(|c| c.operand).collect();
    InputV1 {
        schema_version: 1,
        correlation: corr(session_id, 1),
        operands,
        frame: Some(CPlaneFrameV1::WORLD_TOP),
        family: FamilyInputV1 {
            operation: CageOperationV1::CageEditSurface,
            controller,
            cplane: CPlaneFrameV1::WORLD_TOP,
            counts: [4, 4, 4],
            degrees: [3, 3, 3],
            captives,
        },
    }
}

fn parsed_event(session_id: u64, request_id: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request_id),
        value: EventValueV1::Parsed(parsed),
    }
}

#[allow(clippy::too_many_arguments)]
fn resolved_reply_for_box(
    session_id: u64,
    request_id: u64,
    svc_corr: ServiceCorrelationV1,
    p0: [f64; 3],
    p1: [f64; 3],
    height: f64,
    counts: [u32; 3],
    degrees: [u32; 3],
    captives: &[CaptiveFactV1],
    recipe_valid: bool,
) -> EventV1 {
    let cage = Cage::from_box(
        p0,
        p1,
        height,
        CPlaneFrameV1::WORLD_TOP.axes_3x3(),
        [
            degrees[0] as usize,
            degrees[1] as usize,
            degrees[2] as usize,
        ],
        [counts[0] as usize, counts[1] as usize, counts[2] as usize],
    )
    .expect("valid box cage");
    let exact_captive_refs = captives
        .iter()
        .map(|c| ExactCaptiveRefV1 {
            operand: c.operand,
            rest: c.rest.clone(),
            recipe_ref: c.recipe_ref.clone().unwrap_or_default(),
            exact_ref: ExactRefV1 {
                token: b"occt-surface-token-1".to_vec(),
                geometry_kind: GeometryKindV1::Surface,
                authority: ExactAuthorityV1::ExactNurbsWithRecipe,
                recipe_valid,
            },
        })
        .collect();
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request_id),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: svc_corr,
            result: FamilyServiceResultV1::CageAdmissionResolved {
                origin: cage.origin,
                axes: cage.axes,
                normalized_counts: [
                    cage.counts[0] as u32,
                    cage.counts[1] as u32,
                    cage.counts[2] as u32,
                ],
                normalized_degrees: [
                    cage.degrees[0] as u32,
                    cage.degrees[1] as u32,
                    cage.degrees[2] as u32,
                ],
                exact_captive_refs,
                recipe_valid,
            },
        }),
    }
}

fn option_names(options: &[ActiveParameterOptionV1]) -> Vec<&'static str> {
    options.iter().map(|o| o.name()).collect()
}

// ---------------------------------------------------------------------------
// 1. Controller-switch active-axis filtering and clearing of stale answers
// ---------------------------------------------------------------------------

#[test]
fn controller_modes_expose_only_active_axis_parameters_and_switch_clears_box_answers() {
    let cap_a = untrimmed_surface_captive(CAPTIVE_A, b"REST_SURF_A_BYTES".to_vec());
    let (mut s, step) =
        Session::begin(begin_input_with(41, ControllerModeV1::Box, vec![cap_a])).unwrap();
    assert_eq!(step.schema_version, SCHEMA_VERSION_V1);

    // Box exposes X/Y/Z parameters.
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert!(diagnostic.is_none());
            assert_eq!(prompt.stage, PromptStageV1::FirstCornerOfBoxBase);
            assert_eq!(prompt.prompt, "First corner of base:");
            assert_eq!(prompt.controller, ControllerModeV1::Box);
            assert_eq!(
                option_names(&prompt.active_options),
                vec![
                    "PointCountX",
                    "PointCountY",
                    "PointCountZ",
                    "DegreeX",
                    "DegreeY",
                    "DegreeZ",
                ]
            );
            assert!(actions.contains(&ActionV1::SwitchControllerMode));
        }
        other => panic!("expected AwaitInput for Box corner 1, got {other:?}"),
    }

    // Start Box with two corners.
    let step = s
        .feed(parsed_event(
            41,
            2,
            ParsedInputV1::ControllerPoint([0.0, 0.0, 0.0]),
        ))
        .unwrap();
    match &step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.stage, PromptStageV1::OtherCornerOfBoxBase);
            assert_eq!(prompt.staged_controller_points, vec![[0.0, 0.0, 0.0]]);
        }
        other => panic!("expected Box corner 2 prompt, got {other:?}"),
    }
    let step = s
        .feed(parsed_event(
            41,
            3,
            ParsedInputV1::ControllerPoint([10.0, 8.0, 0.0]),
        ))
        .unwrap();
    match &step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.stage, PromptStageV1::BoxHeight);
            assert_eq!(prompt.prompt, "Height:");
            assert_eq!(
                prompt.staged_controller_points,
                vec![[0.0, 0.0, 0.0], [10.0, 8.0, 0.0]]
            );
        }
        other => panic!("expected Box height prompt, got {other:?}"),
    }

    // Switch to Line: old Box corner/height answers MUST be gone, active
    // options drop to X only, and Line requires two fresh endpoints.
    let switched = s
        .feed(parsed_event(
            41,
            4,
            ParsedInputV1::ControllerMode(ControllerModeV1::Line),
        ))
        .unwrap();
    match &switched.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert!(diagnostic.is_none());
            assert_eq!(prompt.controller, ControllerModeV1::Line);
            assert_eq!(prompt.stage, PromptStageV1::StartOfLine);
            assert_eq!(prompt.prompt, "Start of line:");
            assert!(
                prompt.staged_controller_points.is_empty(),
                "fresh answer list must be empty after switching Box -> Line"
            );
            assert_eq!(prompt.staged_box_height, None);
            assert_eq!(prompt.staged_captive_ids, vec![CAPTIVE_A]);
            assert_eq!(
                option_names(&prompt.active_options),
                vec!["PointCountX", "DegreeX"]
            );
        }
        other => panic!("expected StartOfLine after mode switch, got {other:?}"),
    }
    assert!(s.staged_controller_points().is_empty());
    assert_eq!(s.staged_box_height(), None);

    // Inactive axis Y/Z parameters are refused while Line is active.
    let inactive = s
        .feed(parsed_event(
            41,
            5,
            ParsedInputV1::ActiveAxisPointCount {
                axis: AxisV1::Y,
                count: 5.0,
            },
        ))
        .unwrap();
    match &inactive.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            let err = diagnostic.as_ref().expect("inactive axis diagnostic");
            assert_eq!(err.code, ErrorCodeV1::InvalidParameterShape);
            assert!(err.retryable);
            assert_eq!(prompt.stage, PromptStageV1::StartOfLine);
        }
        other => panic!("expected retryable diagnostic for inactive axis, got {other:?}"),
    }

    // Line requires two fresh endpoints before emitting ResolveCageAdmission.
    let after_first = s
        .feed(parsed_event(
            41,
            6,
            ParsedInputV1::ControllerPoint([1.0, 2.0, 0.0]),
        ))
        .unwrap();
    match &after_first.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.stage, PromptStageV1::EndOfLine);
            assert_eq!(prompt.prompt, "End of line:");
            assert_eq!(prompt.staged_controller_points, vec![[1.0, 2.0, 0.0]]);
        }
        other => panic!("expected EndOfLine after first fresh endpoint, got {other:?}"),
    }

    // Switch to Rectangle: clears Line's first endpoint and exposes X/Y only.
    let rect = s
        .feed(parsed_event(
            41,
            7,
            ParsedInputV1::ControllerMode(ControllerModeV1::Rectangle),
        ))
        .unwrap();
    match &rect.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.controller, ControllerModeV1::Rectangle);
            assert_eq!(prompt.stage, PromptStageV1::FirstCornerOfRectangle);
            assert!(prompt.staged_controller_points.is_empty());
            assert_eq!(
                option_names(&prompt.active_options),
                vec!["PointCountX", "PointCountY", "DegreeX", "DegreeY"]
            );
        }
        other => panic!("expected Rectangle first corner prompt, got {other:?}"),
    }

    // Switch back to Line and provide BOTH fresh endpoints -> AwaitService.
    s.feed(parsed_event(
        41,
        8,
        ParsedInputV1::ControllerMode(ControllerModeV1::Line),
    ))
    .unwrap();
    s.feed(parsed_event(
        41,
        9,
        ParsedInputV1::ControllerPoint([0.0, 0.0, 0.0]),
    ))
    .unwrap();
    let emit = s
        .feed(parsed_event(
            41,
            10,
            ParsedInputV1::ControllerPoint([6.0, 0.0, 0.0]),
        ))
        .unwrap();
    match emit.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(
                request.correlation.kind,
                FamilyServiceKindV1::ResolveCageAdmission
            );
            match request.request {
                FamilyServiceRequestV1::ResolveCageAdmission {
                    controller,
                    controller_points,
                    height,
                    ..
                } => {
                    assert_eq!(controller, ControllerModeV1::Line);
                    assert_eq!(controller_points, vec![[0.0, 0.0, 0.0], [6.0, 0.0, 0.0]]);
                    assert_eq!(height, None);
                }
            }
        }
        other => panic!("expected AwaitService after two Line picks, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 2. Parameter validation, cage-as-captive, trimmed/solid/curve/Global/Local/Refit refusals
// ---------------------------------------------------------------------------

#[test]
fn parameter_gates_and_captive_kind_refusals_emit_no_binding_plan() {
    let cap_a = untrimmed_surface_captive(CAPTIVE_A, b"REST_A".to_vec());

    // Fractional count 4.5 -> retryable InvalidParameterShape, counts unchanged, no BindingPlan.
    let (mut s, _) = Session::begin(begin_input_with(
        41,
        ControllerModeV1::Box,
        vec![cap_a.clone()],
    ))
    .unwrap();
    let frac = s
        .feed(parsed_event(
            41,
            2,
            ParsedInputV1::ActiveAxisPointCount {
                axis: AxisV1::X,
                count: 4.5,
            },
        ))
        .unwrap();
    match &frac.outcome {
        StepOutcomeV1::AwaitInput { diagnostic, .. } => {
            assert_eq!(
                diagnostic.as_ref().unwrap().code,
                ErrorCodeV1::InvalidParameterShape
            );
        }
        other => panic!("expected InvalidParameterShape for 4.5, got {other:?}"),
    }
    assert_eq!(s.counts(), [4, 4, 4]);

    // Nonfinite value -> Err(NonFinite), watermark unchanged.
    assert_eq!(
        s.feed(parsed_event(
            41,
            3,
            ParsedInputV1::ActiveAxisPointCount {
                axis: AxisV1::X,
                count: f64::NAN,
            },
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(s.last_request_id(), 2);

    // Count 65 -> Err(LimitExceeded) on feed and on begin.
    assert_eq!(
        s.feed(parsed_event(
            41,
            3,
            ParsedInputV1::ActiveAxisPointCount {
                axis: AxisV1::X,
                count: 65.0,
            },
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::LimitExceeded
    );
    let mut bad_begin = begin_input_with(41, ControllerModeV1::Box, vec![cap_a.clone()]);
    bad_begin.family.counts = [65, 4, 4];
    assert_eq!(
        Session::begin(bad_begin).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Truthful Global / Local / Refit refusals by name.
    for (req, opt, needle) in [
        (3, UnsupportedCageOptionV1::Global, "Global"),
        (4, UnsupportedCageOptionV1::Local, "Local"),
        (5, UnsupportedCageOptionV1::Refit, "Refit"),
    ] {
        let step = s
            .feed(parsed_event(41, req, ParsedInputV1::UnsupportedOption(opt)))
            .unwrap();
        match step.outcome {
            StepOutcomeV1::AwaitInput { diagnostic, .. } => {
                let d = diagnostic.unwrap();
                assert_eq!(d.code, ErrorCodeV1::UnsupportedRoute);
                assert!(d.diagnostic.contains(needle));
                assert!(d.diagnostic.contains("not implemented yet"));
                // No stale "Limited mode" notice: the app's CageEdit has Global/Local.
                assert!(!d.diagnostic.contains("Limited mode"), "{}", d.diagnostic);
                assert!(d.diagnostic.contains("offline session"), "{}", d.diagnostic);
            }
            other => panic!("expected UnsupportedRoute for {needle}, got {other:?}"),
        }
    }

    // Cage-as-captive produces no BindingPlan (both begin and interactive CaptiveSelection).
    let mut cage_cap = cap_a.clone();
    cage_cap.is_controller = true;
    let err = Session::begin(begin_input_with(
        42,
        ControllerModeV1::Box,
        vec![cage_cap.clone()],
    ))
    .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::CageAsCaptive);
    assert!(err.diagnostic.contains("is itself a cage"));

    let (mut interactive, _) =
        Session::begin(begin_input_with(43, ControllerModeV1::Box, vec![])).unwrap();
    let refused_cage = interactive
        .feed(parsed_event(
            43,
            2,
            ParsedInputV1::CaptiveSelection(vec![cage_cap]),
        ))
        .unwrap();
    match refused_cage.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::CageAsCaptive);
            assert!(error.diagnostic.contains("is itself a cage"));
        }
        other => panic!("expected terminal Refused for cage-as-captive, got {other:?}"),
    }
    assert!(interactive.is_closed());

    // Trimmed surface and solid captives refuse by name with no BindingPlan.
    for (sid, kind, trimmed, is_solid) in [
        (44, CaptiveKindV1::TrimmedSurface, true, false),
        (45, CaptiveKindV1::Solid, false, true),
        (46, CaptiveKindV1::Polysurface, false, false),
    ] {
        let mut bad_cap = cap_a.clone();
        bad_cap.kind = kind;
        bad_cap.trimmed = trimmed;
        bad_cap.is_solid = is_solid;
        let (mut sess, _) =
            Session::begin(begin_input_with(sid, ControllerModeV1::Box, vec![])).unwrap();
        let step = sess
            .feed(parsed_event(
                sid,
                2,
                ParsedInputV1::CaptiveSelection(vec![bad_cap]),
            ))
            .unwrap();
        match step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.code, ErrorCodeV1::TrimmedOrSolidCaptive);
                assert!(error.diagnostic.contains("trimmed surface"));
                assert!(error.diagnostic.contains("solid"));
                assert!(error.diagnostic.contains("not implemented yet"));
            }
            other => panic!("expected TrimmedOrSolidCaptive refusal, got {other:?}"),
        }
        assert!(sess.is_closed());
    }

    // Curve-edit is excluded from CageEditSurface.
    let mut curve_cap = cap_a;
    curve_cap.kind = CaptiveKindV1::Curve;
    let (mut curve_sess, _) =
        Session::begin(begin_input_with(47, ControllerModeV1::Box, vec![])).unwrap();
    let curve_refused = curve_sess
        .feed(parsed_event(
            47,
            2,
            ParsedInputV1::CaptiveSelection(vec![curve_cap]),
        ))
        .unwrap();
    assert!(matches!(
        curve_refused.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                ..
            },
            terminal: true
        }
    ));
}

// ---------------------------------------------------------------------------
// 3. Literal malformed-binding controls & byte-for-byte rest retention
// ---------------------------------------------------------------------------

#[test]
fn malformed_binding_controls_and_recipe_valid_false_produce_no_plan() {
    let rest_bytes = b"\x01\x02EXACT_NURBS_SURF_REST_TOKEN\xff\x00".to_vec();
    let cap_a = untrimmed_surface_captive(CAPTIVE_A, rest_bytes.clone());

    // Duplicate captive ID A twice -> DuplicateCaptive, no BindingPlan.
    let (mut dup_sess, _) =
        Session::begin(begin_input_with(51, ControllerModeV1::Box, vec![])).unwrap();
    let dup_step = dup_sess
        .feed(parsed_event(
            51,
            2,
            ParsedInputV1::CaptiveSelection(vec![cap_a.clone(), cap_a.clone()]),
        ))
        .unwrap();
    assert!(matches!(
        dup_step.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::DuplicateCaptive,
                ..
            },
            terminal: true
        }
    ));

    // Empty rest -> MissingRest, no BindingPlan.
    let mut missing_rest = cap_a.clone();
    missing_rest.rest = Vec::new();
    let (mut rest_sess, _) =
        Session::begin(begin_input_with(52, ControllerModeV1::Box, vec![])).unwrap();
    let rest_step = rest_sess
        .feed(parsed_event(
            52,
            2,
            ParsedInputV1::CaptiveSelection(vec![missing_rest]),
        ))
        .unwrap();
    assert!(matches!(
        rest_step.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::MissingRest,
                ..
            },
            terminal: true
        }
    ));

    // Drive a valid Box session to AwaitService, then verify recipe_valid=false
    // yields Refused(InvalidRecipe) and NO BindingPlan.
    let (mut s, _) = Session::begin(begin_input_with(
        53,
        ControllerModeV1::Box,
        vec![cap_a.clone()],
    ))
    .unwrap();
    s.feed(parsed_event(
        53,
        2,
        ParsedInputV1::ControllerPoint([0.0, 0.0, -1.0]),
    ))
    .unwrap();
    s.feed(parsed_event(
        53,
        3,
        ParsedInputV1::ControllerPoint([2.0, 2.0, -1.0]),
    ))
    .unwrap();
    let pending_step = s
        .feed(parsed_event(53, 4, ParsedInputV1::BoxHeight(2.0)))
        .unwrap();
    let svc_corr = match pending_step.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let mut rejected_recipe_ev = resolved_reply_for_box(
        53,
        5,
        svc_corr,
        [0.0, 0.0, -1.0],
        [2.0, 2.0, -1.0],
        2.0,
        [4, 4, 4],
        [3, 3, 3],
        std::slice::from_ref(&cap_a),
        false,
    );
    if let EventValueV1::ServiceReply(reply) = &mut rejected_recipe_ev.value {
        if let FamilyServiceResultV1::CageAdmissionResolved {
            exact_captive_refs, ..
        } = &mut reply.result
        {
            exact_captive_refs[0].exact_ref.recipe_valid = true;
        }
    }
    let rejected_recipe_step = s.feed(rejected_recipe_ev).unwrap();
    assert!(
        !matches!(rejected_recipe_step.outcome, StepOutcomeV1::Ready { .. }),
        "recipe_valid=false must NEVER emit a Ready BindingPlan"
    );
    match rejected_recipe_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::InvalidRecipe);
        }
        other => panic!("expected Refused(InvalidRecipe), got {other:?}"),
    }
    assert!(s.is_closed());

    // Valid reply emits PlanV1 retaining rest byte-for-byte; check PlanV1::validate
    // rejects three-count vector of length two, duplicate captive, empty rest.
    let (mut s_ok, _) = Session::begin(begin_input_with(
        54,
        ControllerModeV1::Box,
        vec![cap_a.clone()],
    ))
    .unwrap();
    s_ok.feed(parsed_event(
        54,
        2,
        ParsedInputV1::ControllerPoint([0.0, 0.0, -1.0]),
    ))
    .unwrap();
    s_ok.feed(parsed_event(
        54,
        3,
        ParsedInputV1::ControllerPoint([2.0, 2.0, -1.0]),
    ))
    .unwrap();
    let pending_ok = match s_ok
        .feed(parsed_event(54, 4, ParsedInputV1::BoxHeight(2.0)))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request.correlation,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let ready = s_ok
        .feed(resolved_reply_for_box(
            54,
            5,
            pending_ok,
            [0.0, 0.0, -1.0],
            [2.0, 2.0, -1.0],
            2.0,
            [4, 4, 4],
            [3, 3, 3],
            &[cap_a],
            true,
        ))
        .unwrap();
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    plan.validate().unwrap();
    let persisted = plan.to_persisted_binding_schema().unwrap();
    assert_eq!(
        persisted,
        PersistedCageBindingV1 {
            origin: [0.0, 0.0, -1.0],
            axes: [[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]],
            degrees: [3, 3, 3],
            counts: [4, 4, 4],
            captives: vec![PersistedCaptiveRecordV1 {
                id: CAPTIVE_A,
                rest: rest_bytes.clone(),
            }],
        }
    );

    // Malformed-binding controls on PlanV1::validate:
    // (a) three-count vector of length two
    let mut len2_counts = plan.clone();
    let FamilyPlanV1::CageBinding { counts, .. } = &mut len2_counts.family;
    *counts = vec![4, 4];
    assert_eq!(
        len2_counts.validate().unwrap_err().code,
        ErrorCodeV1::InvalidParameterShape
    );

    // (b) duplicate captive ID A twice
    let mut dup_plan = plan.clone();
    let FamilyPlanV1::CageBinding { captives, .. } = &mut dup_plan.family;
    captives.push(CaptiveBindingV1 {
        id: CAPTIVE_A,
        rest: rest_bytes,
        recipe_ref: b"r".to_vec(),
    });
    assert_eq!(
        dup_plan.validate().unwrap_err().code,
        ErrorCodeV1::DuplicateCaptive
    );

    // (c) empty rest
    let mut empty_rest_plan = plan.clone();
    let FamilyPlanV1::CageBinding { captives, .. } = &mut empty_rest_plan.family;
    captives[0].rest.clear();
    assert_eq!(
        empty_rest_plan.validate().unwrap_err().code,
        ErrorCodeV1::MissingRest
    );

    // (d) non-empty consume_ids refused
    let mut bad_consume = plan;
    bad_consume.consume_ids.push(CAPTIVE_A);
    assert_eq!(
        bad_consume.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );
}

// ---------------------------------------------------------------------------
// 4. Exact NURBS surface fixture witness (rest identity & [0,0,2] translation)
// ---------------------------------------------------------------------------

#[test]
fn exact_nurbs_surface_witness_rest_identity_and_translation_by_two() {
    let mut control_points = Vec::with_capacity(9);
    for i in 0..3 {
        for j in 0..3 {
            control_points.push([i as f64, j as f64, 0.0]);
        }
    }
    let math_clamped_knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let rhino3dm_stored_knots = vec![0.0, 0.0, 1.0, 1.0];
    assert_eq!(math_clamped_knots.len(), 6);
    assert_eq!(rhino3dm_stored_knots.len(), 4);
    assert_eq!(
        &math_clamped_knots[1..math_clamped_knots.len() - 1],
        rhino3dm_stored_knots.as_slice()
    );

    let net = SurfaceControlNetV1 {
        degrees: [2, 2],
        knots_u: math_clamped_knots.clone(),
        knots_v: math_clamped_knots.clone(),
        control_points: control_points.clone(),
        weights: vec![1.0; 9],
    };

    let mut captive = untrimmed_surface_captive(CAPTIVE_A, b"EXACT_DEG2_3X3_SURFACE".to_vec());
    captive.surface_net = Some(net.clone());

    let (mut s, _) = Session::begin(begin_input_with(
        41,
        ControllerModeV1::Box,
        vec![captive.clone()],
    ))
    .unwrap();
    s.feed(parsed_event(
        41,
        2,
        ParsedInputV1::ControllerPoint([0.0, 0.0, -1.0]),
    ))
    .unwrap();
    s.feed(parsed_event(
        41,
        3,
        ParsedInputV1::ControllerPoint([2.0, 2.0, -1.0]),
    ))
    .unwrap();
    let pending = match s
        .feed(parsed_event(41, 4, ParsedInputV1::BoxHeight(2.0)))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request.correlation,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let ready = s
        .feed(resolved_reply_for_box(
            41,
            5,
            pending,
            [0.0, 0.0, -1.0],
            [2.0, 2.0, -1.0],
            2.0,
            [4, 4, 4],
            [3, 3, 3],
            &[captive],
            true,
        ))
        .unwrap();

    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    plan.validate().unwrap();
    let FamilyPlanV1::CageBinding {
        origin,
        axes,
        degrees,
        counts,
        captives,
        producer,
        ..
    } = plan.family;
    assert_eq!(producer, CageProducerV1::LimitedStructurePreserving);
    assert_eq!(captives[0].rest, b"EXACT_DEG2_3X3_SURFACE");

    let cage = Cage::new(
        origin,
        axes,
        [
            degrees[0] as usize,
            degrees[1] as usize,
            degrees[2] as usize,
        ],
        [counts[0] as usize, counts[1] as usize, counts[2] as usize],
    )
    .expect("admitted Cage::new");

    // At rest: all 9 control points, degrees, knots, and unit weights remain identical.
    let rest_lattice = cage.rest_points();
    let rest_deformed: Vec<[f64; 3]> = net
        .control_points
        .iter()
        .map(|&p| cage.deform(&rest_lattice, p))
        .collect();
    for (idx, (&actual, &expected)) in rest_deformed.iter().zip(&control_points).enumerate() {
        for c in 0..3 {
            assert!(
                (actual[c] - expected[c]).abs() < 1e-12,
                "rest point {idx} coord {c}: actual={actual:?} expected={expected:?}"
            );
        }
    }
    assert_eq!(net.degrees, [2, 2]);
    assert_eq!(net.knots_u, [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    assert_eq!(net.knots_v, [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    assert_eq!(net.weights, vec![1.0; 9]);

    // Translation of every controller point by [0, 0, 2] shifts every captive
    // control point to [i, j, 2] without changing structure.
    let moved_lattice: Vec<[f64; 3]> = rest_lattice
        .iter()
        .map(|&p| [p[0], p[1], p[2] + 2.0])
        .collect();
    for i in 0..3 {
        for j in 0..3 {
            let p = [i as f64, j as f64, 0.0];
            let shifted = cage.deform(&moved_lattice, p);
            let expected = [i as f64, j as f64, 2.0];
            for c in 0..3 {
                assert!(
                    (shifted[c] - expected[c]).abs() < 1e-12,
                    "translated ({i},{j}) coord {c}: actual={shifted:?} expected={expected:?}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Two independent sessions, cancellation, retry, and all V1 contract controls
// ---------------------------------------------------------------------------

#[test]
fn two_independent_sessions_do_not_share_state_or_watermarks() {
    let cap_a = untrimmed_surface_captive(CAPTIVE_A, b"A".to_vec());
    let cap_b = untrimmed_surface_captive(CAPTIVE_B, b"B".to_vec());

    let (mut s1, _) =
        Session::begin(begin_input_with(101, ControllerModeV1::Box, vec![cap_a])).unwrap();
    let (mut s2, _) =
        Session::begin(begin_input_with(102, ControllerModeV1::Line, vec![cap_b])).unwrap();

    s1.feed(parsed_event(
        101,
        2,
        ParsedInputV1::ControllerPoint([0.0, 0.0, 0.0]),
    ))
    .unwrap();
    s2.feed(parsed_event(
        102,
        2,
        ParsedInputV1::ActiveAxisPointCount {
            axis: AxisV1::X,
            count: 6.0,
        },
    ))
    .unwrap();

    assert_eq!(s1.controller(), ControllerModeV1::Box);
    assert_eq!(s1.counts(), [4, 4, 4]);
    assert_eq!(s1.staged_controller_points(), &[[0.0, 0.0, 0.0]]);

    assert_eq!(s2.controller(), ControllerModeV1::Line);
    assert_eq!(s2.counts(), [6, 4, 4]);
    assert!(s2.staged_controller_points().is_empty());
}

#[test]
fn v1_contract_controls_versions_watermarks_service_correlation_and_bounds() {
    // 1. begin with schema_version = 2 returns UnsupportedVersion and no Session.
    let cap_a = untrimmed_surface_captive(CAPTIVE_A, b"REST_A".to_vec());
    let mut bad_begin = begin_input_with(41, ControllerModeV1::Box, vec![cap_a.clone()]);
    bad_begin.schema_version = 2;
    assert_eq!(
        Session::begin(bad_begin).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // 2. Admitted session S=41, D=[17;16], revision=7, begin request=1.
    let (mut s, step1) = Session::begin(begin_input_with(
        41,
        ControllerModeV1::Box,
        vec![cap_a.clone()],
    ))
    .unwrap();
    assert_eq!(step1.schema_version, 1);
    assert_eq!(step1.correlation, corr(41, 1));
    step1.validate().unwrap();

    // Unsolicited service reply in live no-service phase -> UnexpectedService without advancement.
    let unsolicited = EventV1 {
        schema_version: 1,
        correlation: corr(41, 2),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: ServiceCorrelationV1 {
                session_id: 41,
                service_request_id: 1,
                document_id: DOC,
                base_revision: 7,
                kind: FamilyServiceKindV1::UnexpectedKindControl,
            },
            result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
                error: ErrorV1 {
                    schema_version: 1,
                    code: ErrorCodeV1::UnsupportedRoute,
                    correlation: Some(corr(41, 2)),
                    field: FamilyFieldV1::ServiceReply,
                    diagnostic: "control refusal".to_string(),
                    retryable: false,
                },
            }),
        }),
    };
    assert_eq!(
        s.feed(unsolicited).unwrap_err().code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(s.last_request_id(), 1);

    // Rejected events leave exact state & watermark unchanged.
    let mut v2_ev = parsed_event(41, 2, ParsedInputV1::ControllerPoint([0.0, 0.0, -1.0]));
    v2_ev.schema_version = 2;
    assert_eq!(
        s.feed(v2_ev).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(
        s.feed(parsed_event(
            99,
            2,
            ParsedInputV1::ControllerPoint([0.0, 0.0, -1.0])
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut wrong_doc = parsed_event(41, 2, ParsedInputV1::ControllerPoint([0.0, 0.0, -1.0]));
    wrong_doc.correlation.document_id = [88; 16];
    assert_eq!(
        s.feed(wrong_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut wrong_rev = parsed_event(41, 2, ParsedInputV1::ControllerPoint([0.0, 0.0, -1.0]));
    wrong_rev.correlation.document_revision = 6;
    assert_eq!(
        s.feed(wrong_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(
        s.feed(parsed_event(
            41,
            2,
            ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1 + 1))
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s.last_request_id(), 1);
    assert!(s.staged_controller_points().is_empty());

    // Exact text bound (16,384 bytes) is admitted as retryable Text diagnostic.
    let max_text = s
        .feed(parsed_event(
            41,
            2,
            ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1)),
        ))
        .unwrap();
    assert!(matches!(
        max_text.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(_),
            ..
        }
    ));
    assert_eq!(s.last_request_id(), 2);

    // Invalid-input retry: coincident second corner gives retryable diagnostic,
    // then valid corner succeeds.
    s.feed(parsed_event(
        41,
        3,
        ParsedInputV1::ControllerPoint([0.0, 0.0, -1.0]),
    ))
    .unwrap();
    let degenerate = s
        .feed(parsed_event(
            41,
            4,
            ParsedInputV1::ControllerPoint([0.0, 0.0, -1.0]),
        ))
        .unwrap();
    assert!(matches!(
        degenerate.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::InvalidParameterShape,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    s.feed(parsed_event(
        41,
        5,
        ParsedInputV1::ControllerPoint([2.0, 2.0, -1.0]),
    ))
    .unwrap();
    let pending_step = s
        .feed(parsed_event(41, 6, ParsedInputV1::BoxHeight(2.0)))
        .unwrap();
    let svc_corr = match pending_step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            request.validate().unwrap();
            request.correlation
        }
        other => panic!("expected AwaitService, got {other:?}"),
    };

    // Pending reply refusal checks: version 2, wrong Q, wrong session, wrong revision, wrong kind.
    let mut reply_v2 = resolved_reply_for_box(
        41,
        7,
        svc_corr,
        [0.0, 0.0, -1.0],
        [2.0, 2.0, -1.0],
        2.0,
        [4, 4, 4],
        [3, 3, 3],
        std::slice::from_ref(&cap_a),
        true,
    );
    if let EventValueV1::ServiceReply(r) = &mut reply_v2.value {
        r.schema_version = 2;
    }
    assert_eq!(
        s.feed(reply_v2).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut wrong_q = svc_corr;
    wrong_q.service_request_id = 999;
    assert_eq!(
        s.feed(resolved_reply_for_box(
            41,
            7,
            wrong_q,
            [0.0, 0.0, -1.0],
            [2.0, 2.0, -1.0],
            2.0,
            [4, 4, 4],
            [3, 3, 3],
            std::slice::from_ref(&cap_a),
            true,
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut wrong_sess = svc_corr;
    wrong_sess.session_id = 42;
    assert_eq!(
        s.feed(resolved_reply_for_box(
            41,
            7,
            wrong_sess,
            [0.0, 0.0, -1.0],
            [2.0, 2.0, -1.0],
            2.0,
            [4, 4, 4],
            [3, 3, 3],
            std::slice::from_ref(&cap_a),
            true,
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut stale_rev = svc_corr;
    stale_rev.base_revision = 6;
    assert_eq!(
        s.feed(resolved_reply_for_box(
            41,
            7,
            stale_rev,
            [0.0, 0.0, -1.0],
            [2.0, 2.0, -1.0],
            2.0,
            [4, 4, 4],
            [3, 3, 3],
            std::slice::from_ref(&cap_a),
            true,
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::StaleRevision
    );

    let mut wrong_kind = svc_corr;
    wrong_kind.kind = FamilyServiceKindV1::UnexpectedKindControl;
    assert_eq!(
        s.feed(resolved_reply_for_box(
            41,
            7,
            wrong_kind,
            [0.0, 0.0, -1.0],
            [2.0, 2.0, -1.0],
            2.0,
            [4, 4, 4],
            [3, 3, 3],
            std::slice::from_ref(&cap_a),
            true,
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(s.last_request_id(), 6);

    // Corrected reply succeeds once.
    let ready = s
        .feed(resolved_reply_for_box(
            41,
            7,
            svc_corr,
            [0.0, 0.0, -1.0],
            [2.0, 2.0, -1.0],
            2.0,
            [4, 4, 4],
            [3, 3, 3],
            std::slice::from_ref(&cap_a),
            true,
        ))
        .unwrap();
    ready.validate().unwrap();
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    let mut plan_v2 = plan.clone();
    plan_v2.schema_version = 2;
    assert_eq!(
        plan_v2.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Closed session always returns AlreadyComplete (even with version=2).
    let mut dup_reply = resolved_reply_for_box(
        41,
        8,
        svc_corr,
        [0.0, 0.0, -1.0],
        [2.0, 2.0, -1.0],
        2.0,
        [4, 4, 4],
        [3, 3, 3],
        &[cap_a],
        true,
    );
    assert_eq!(
        s.feed(dup_reply.clone()).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
    dup_reply.schema_version = 2;
    assert_eq!(
        s.feed(dup_reply).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn v1_resource_bounds_exact_admit_and_over_reject() {
    // Record bound: 65,536 operands admitted, 65,537 rejected.
    let mut at_record_bound = begin_input_with(61, ControllerModeV1::Box, Vec::new());
    at_record_bound.operands = (0..MAX_RECORDS_V1)
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: None,
        })
        .collect();
    assert!(Session::begin(at_record_bound.clone()).is_ok());

    let mut over_record_bound = at_record_bound;
    over_record_bound.operands.push(OperandRefV1 {
        object_id: [1; 16],
        revision: 7,
        component: None,
    });
    assert_eq!(
        Session::begin(over_record_bound).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Component counts as an extra record toward MAX_RECORDS_V1.
    let mut component_over = begin_input_with(62, ControllerModeV1::Box, Vec::new());
    component_over.operands = (0..(MAX_RECORDS_V1 / 2 + 1))
        .map(|i| OperandRefV1 {
            object_id: [(i % 250 + 1) as u8; 16],
            revision: 7,
            component: Some(ComponentRefV1 {
                owner_id: [(i % 250 + 1) as u8; 16],
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: 7,
            }),
        })
        .collect();
    assert_eq!(
        Session::begin(component_over).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Aggregate payload bound: 33,554,432 bytes admitted, 33,554,433 rejected.
    let mut cap_at_payload =
        untrimmed_surface_captive(CAPTIVE_A, vec![0x5Au8; MAX_PAYLOAD_BYTES_V1 - 1]);
    cap_at_payload.recipe_ref = Some(vec![b'R']);
    assert!(Session::begin(begin_input_with(
        63,
        ControllerModeV1::Box,
        vec![cap_at_payload.clone()]
    ))
    .is_ok());

    let mut cap_over_payload = cap_at_payload;
    cap_over_payload.rest.push(0x5A);
    assert_eq!(
        Session::begin(begin_input_with(
            64,
            ControllerModeV1::Box,
            vec![cap_over_payload]
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn cancellation_and_empty_captive_selection_close_cleanly() {
    let cap_a = untrimmed_surface_captive(CAPTIVE_A, b"REST_A".to_vec());
    let (mut s, _) =
        Session::begin(begin_input_with(71, ControllerModeV1::Box, vec![cap_a])).unwrap();
    let cancel = s.feed(parsed_event(71, 2, ParsedInputV1::Cancel)).unwrap();
    assert_eq!(cancel.outcome, StepOutcomeV1::Cancelled);
    assert!(s.is_closed());
    assert_eq!(
        s.feed(parsed_event(71, 3, ParsedInputV1::Enter))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    let (mut empty_s, _) =
        Session::begin(begin_input_with(72, ControllerModeV1::Box, Vec::new())).unwrap();
    let nc = empty_s
        .feed(parsed_event(
            72,
            2,
            ParsedInputV1::CaptiveSelection(Vec::new()),
        ))
        .unwrap();
    assert_eq!(
        nc.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::EmptyCaptiveSelection
        }
    );
    assert!(empty_s.is_closed());
}

#[test]
fn box_degree_normalization_and_switch_to_bounding_box() {
    let cap_a = untrimmed_surface_captive(CAPTIVE_A, b"REST_A".to_vec());
    let (mut s, _) = Session::begin(begin_input_with(
        81,
        ControllerModeV1::Box,
        vec![cap_a.clone()],
    ))
    .unwrap();

    // Set PointCountX = 2 while DegreeX remains 3 -> Cage::from_box normalizes degree X to 1.
    s.feed(parsed_event(
        81,
        2,
        ParsedInputV1::ActiveAxisPointCount {
            axis: AxisV1::X,
            count: 2.0,
        },
    ))
    .unwrap();
    s.feed(parsed_event(
        81,
        3,
        ParsedInputV1::ControllerPoint([0.0, 0.0, -1.0]),
    ))
    .unwrap();
    s.feed(parsed_event(
        81,
        4,
        ParsedInputV1::ControllerPoint([2.0, 2.0, -1.0]),
    ))
    .unwrap();
    let pending = match s
        .feed(parsed_event(81, 5, ParsedInputV1::BoxHeight(2.0)))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request.correlation,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let ready = s
        .feed(resolved_reply_for_box(
            81,
            6,
            pending,
            [0.0, 0.0, -1.0],
            [2.0, 2.0, -1.0],
            2.0,
            [2, 4, 4],
            [3, 3, 3],
            std::slice::from_ref(&cap_a),
            true,
        ))
        .unwrap();
    match ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::CageBinding {
                degrees, counts, ..
            } = plan.family;
            assert_eq!(counts, vec![2, 4, 4]);
            assert_eq!(degrees, vec![1, 3, 3]);
        }
        other => panic!("expected Ready with normalized degree [1,3,3], got {other:?}"),
    }

    // Switching from Box (with staged corners) to BoundingBox clears staged
    // controller points and immediately emits ResolveCageAdmission.
    let (mut s2, _) =
        Session::begin(begin_input_with(82, ControllerModeV1::Box, vec![cap_a])).unwrap();
    s2.feed(parsed_event(
        82,
        2,
        ParsedInputV1::ControllerPoint([0.0, 0.0, 0.0]),
    ))
    .unwrap();
    let bbox_step = s2
        .feed(parsed_event(
            82,
            3,
            ParsedInputV1::ControllerMode(ControllerModeV1::BoundingBox),
        ))
        .unwrap();
    assert!(s2.staged_controller_points().is_empty());
    match bbox_step.outcome {
        StepOutcomeV1::AwaitService { request } => match request.request {
            FamilyServiceRequestV1::ResolveCageAdmission {
                controller,
                controller_points,
                height,
                ..
            } => {
                assert_eq!(controller, ControllerModeV1::BoundingBox);
                assert!(controller_points.is_empty());
                assert_eq!(height, None);
            }
        },
        other => panic!("expected immediate AwaitService on BoundingBox switch, got {other:?}"),
    }
}
