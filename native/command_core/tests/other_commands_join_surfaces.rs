//! Literal-witness and V1 contract integration tests for
//! `other_commands::join_surfaces::v1` (#717).
//!
//! Expected values below are DERIVED controls from Issue #717 and the measured
//! Python source (`narwhal3d/commands.py`), asserted directly against the real
//! callable Rust session.

use narwhal_command_core::other_commands::join_surfaces::v1::*;

const DOC: [u8; 16] = [17; 16];
const LAYER_A: LayerIdV1 = [0xA1; 16];
const LAYER_B: LayerIdV1 = [0xB2; 16];
const LAYER_C: LayerIdV1 = [0xC3; 16];

const F0: ObjectIdV1 = [1; 16];
const F1: ObjectIdV1 = [2; 16];
const F2: ObjectIdV1 = [3; 16];
const F3: ObjectIdV1 = [4; 16];
const F4: ObjectIdV1 = [5; 16];
const F5: ObjectIdV1 = [6; 16];
const LEFTOVER_L: ObjectIdV1 = [99; 16];

fn id_from_u64(n: u64) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&n.to_le_bytes());
    out
}

fn corr(session_id: u64, request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: 7,
    }
}

fn operand(id: ObjectIdV1, revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id,
        revision,
        component: None,
    }
}

fn exact(token: &[u8], kind: GeometryKindV1, authority: ExactAuthorityV1) -> ExactRefV1 {
    ExactRefV1 {
        token: token.to_vec(),
        geometry_kind: kind,
        authority,
        recipe_valid: true,
    }
}

fn surface_op(
    id: ObjectIdV1,
    revision: u64,
    layer_id: LayerIdV1,
    token: &[u8],
) -> SurfaceOperandV1 {
    SurfaceOperandV1 {
        operand: operand(id, revision),
        layer_id,
        geometry_ref: exact(
            token,
            GeometryKindV1::Surface,
            ExactAuthorityV1::ExactPlanarWithRecipe,
        ),
    }
}

fn polysurface_op(
    id: ObjectIdV1,
    revision: u64,
    layer_id: LayerIdV1,
    token: &[u8],
) -> SurfaceOperandV1 {
    SurfaceOperandV1 {
        operand: operand(id, revision),
        layer_id,
        geometry_ref: exact(
            token,
            GeometryKindV1::Polysurface,
            ExactAuthorityV1::OcctMasterWithRecipe,
        ),
    }
}

fn input_with(
    session_id: u64,
    operation: OperationV1,
    ordered_operands: Vec<SurfaceOperandV1>,
    absolute_tolerance: f64,
) -> InputV1 {
    let operands = ordered_operands.iter().map(|s| s.operand).collect();
    InputV1 {
        schema_version: 1,
        correlation: corr(session_id, 1),
        operands,
        frame: Some(CPlaneFrameV1 {
            origin: [0.0, 0.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        }),
        family: FamilyInputV1 {
            operation,
            ordered_operands,
            absolute_tolerance,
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

fn service_corr(session_id: u64, service_request_id: u64) -> ServiceCorrelationV1 {
    ServiceCorrelationV1 {
        session_id,
        service_request_id,
        document_id: DOC,
        base_revision: 7,
        kind: FamilyServiceKindV1::JoinSurfaceGroups,
    }
}

fn reply_event(session_id: u64, request_id: u64, reply: ServiceReplyV1) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request_id),
        value: EventValueV1::ServiceReply(reply),
    }
}

fn joined_reply(
    session_id: u64,
    request_id: u64,
    service_request_id: u64,
    groups: Vec<JoinGroupV1>,
    leftover_ids: Vec<ObjectIdV1>,
) -> EventV1 {
    reply_event(
        session_id,
        request_id,
        ServiceReplyV1 {
            schema_version: 1,
            correlation: service_corr(session_id, service_request_id),
            result: FamilyServiceResultV1::SurfaceGroupsJoined {
                groups,
                leftover_ids,
            },
        },
    )
}

fn await_input(step: &StepV1) -> (FamilyPromptV1, Option<ErrorV1>, Vec<ActionV1>) {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => (*prompt, diagnostic.clone(), actions.clone()),
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn ready_plan(step: StepV1) -> PlanV1 {
    match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn cube_faces(layer: LayerIdV1) -> Vec<SurfaceOperandV1> {
    [F0, F1, F2, F3, F4, F5]
        .iter()
        .enumerate()
        .map(|(i, id)| surface_op(*id, 1, layer, format!("face-{i}").as_bytes()))
        .collect()
}

fn session_at_service(operation: OperationV1, operands: Vec<SurfaceOperandV1>) -> Session {
    let (mut session, step) = Session::begin(input_with(41, operation, operands, 0.01)).unwrap();
    assert_eq!(step.schema_version, 1);
    assert_eq!(step.validate(), Ok(()));
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert_eq!(step.validate(), Ok(()));
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
    session
}

#[test]
fn six_unit_cube_faces_join_and_joincopy_literal_witness() {
    // JoinSurfaces: F0..F5 with one result group yields 1 output and consumes F0..F5.
    let (mut join_session, step) = Session::begin(input_with(
        41,
        OperationV1::JoinSurfaces,
        cube_faces(LAYER_A),
        0.01,
    ))
    .unwrap();
    assert_eq!(step.schema_version, 1);
    assert_eq!(step.correlation, corr(41, 1));
    assert_eq!(step.validate(), Ok(()));
    let (prompt, diagnostic, _) = await_input(&step);
    assert_eq!(prompt, FamilyPromptV1::ConfirmSurfaceSelection);
    assert_eq!(diagnostic, None);

    let step = join_session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert_eq!(step.schema_version, 1);
    assert_eq!(step.validate(), Ok(()));
    let StepOutcomeV1::AwaitService { request } = &step.outcome else {
        panic!("expected AwaitService, got {:?}", step.outcome);
    };
    assert_eq!(request.schema_version, 1);
    assert_eq!(request.correlation, service_corr(41, 1));
    match &request.request {
        FamilyServiceRequestV1::JoinSurfaceGroups {
            ordered_operands,
            surface_tolerance,
        } => {
            assert_eq!(ordered_operands.len(), 6);
            assert_eq!(*surface_tolerance, 0.02);
        }
    }

    let cube_group = JoinGroupV1 {
        consumed_ids: vec![F0, F1, F2, F3, F4, F5],
        result: exact(
            b"joined-cube-brep",
            GeometryKindV1::Solid,
            ExactAuthorityV1::OcctMasterWithRecipe,
        ),
        first_input_layer: LAYER_A,
    };
    let step = join_session
        .feed(joined_reply(41, 3, 1, vec![cube_group.clone()], Vec::new()))
        .unwrap();
    assert_eq!(step.schema_version, 1);
    assert_eq!(step.validate(), Ok(()));
    let join_plan = ready_plan(step);
    assert_eq!(join_plan.schema_version, 1);
    assert_eq!(join_plan.correlation, corr(41, 3));
    assert_eq!(join_plan.consume_ids, vec![F0, F1, F2, F3, F4, F5]);
    assert_eq!(
        join_plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    match &join_plan.family {
        FamilyPlanV1::SurfaceJoin {
            groups,
            leftover_ids,
            copy,
        } => {
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].consumed_ids, vec![F0, F1, F2, F3, F4, F5]);
            assert_eq!(groups[0].first_input_layer, LAYER_A);
            assert_eq!(groups[0].result.geometry_kind, GeometryKindV1::Solid);
            assert!(leftover_ids.is_empty());
            assert!(!*copy);
        }
    }
    assert_eq!(join_plan.validate(), Ok(()));
    assert!(join_session.is_complete());

    // JoinCopySurfaces: same F0..F5 produces 1 output and consumes [].
    let mut copy_session = session_at_service(OperationV1::JoinCopySurfaces, cube_faces(LAYER_A));
    let step = copy_session
        .feed(joined_reply(41, 3, 1, vec![cube_group], Vec::new()))
        .unwrap();
    assert_eq!(step.schema_version, 1);
    assert_eq!(step.validate(), Ok(()));
    let copy_plan = ready_plan(step);
    assert!(copy_plan.consume_ids.is_empty());
    match &copy_plan.family {
        FamilyPlanV1::SurfaceJoin {
            groups,
            leftover_ids,
            copy,
        } => {
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].consumed_ids, vec![F0, F1, F2, F3, F4, F5]);
            assert!(leftover_ids.is_empty());
            assert!(*copy);
        }
    }
    assert_eq!(copy_plan.validate(), Ok(()));
    assert!(copy_session.is_complete());
}

#[test]
fn first_input_layer_and_disjoint_leftover_literal_witness() {
    // Forward order: A then B, plus disjoint leftover L -> chooses LAYER_A, L not consumed.
    let forward = vec![
        surface_op(F0, 1, LAYER_A, b"f0"),
        polysurface_op(F1, 2, LAYER_B, b"f1"),
        surface_op(LEFTOVER_L, 3, LAYER_C, b"leftover"),
    ];
    let mut session_fwd = session_at_service(OperationV1::JoinSurfaces, forward);
    let step = session_fwd
        .feed(joined_reply(
            41,
            3,
            1,
            vec![JoinGroupV1 {
                consumed_ids: vec![F0, F1],
                result: exact(
                    b"poly-ab",
                    GeometryKindV1::Polysurface,
                    ExactAuthorityV1::ExactNurbsWithRecipe,
                ),
                first_input_layer: LAYER_A,
            }],
            vec![LEFTOVER_L],
        ))
        .unwrap();
    let plan_fwd = ready_plan(step);
    assert_eq!(plan_fwd.consume_ids, vec![F0, F1]);
    assert!(!plan_fwd.consume_ids.contains(&LEFTOVER_L));
    match &plan_fwd.family {
        FamilyPlanV1::SurfaceJoin {
            groups,
            leftover_ids,
            copy,
        } => {
            assert_eq!(groups[0].first_input_layer, LAYER_A);
            assert_eq!(*leftover_ids, vec![LEFTOVER_L]);
            assert!(!*copy);
        }
    }

    // Reversed ordered input: B then A, plus disjoint leftover L -> chooses LAYER_B.
    let reversed = vec![
        polysurface_op(F1, 2, LAYER_B, b"f1"),
        surface_op(F0, 1, LAYER_A, b"f0"),
        surface_op(LEFTOVER_L, 3, LAYER_C, b"leftover"),
    ];
    let mut session_rev = session_at_service(OperationV1::JoinSurfaces, reversed.clone());
    // A service reply claiming LAYER_A on reversed [F1(B), F0(A)] is refused before use.
    assert_eq!(
        session_rev
            .feed(joined_reply(
                41,
                3,
                1,
                vec![JoinGroupV1 {
                    consumed_ids: vec![F0, F1],
                    result: exact(
                        b"poly-ba",
                        GeometryKindV1::Polysurface,
                        ExactAuthorityV1::ExactNurbsWithRecipe,
                    ),
                    first_input_layer: LAYER_A,
                }],
                vec![LEFTOVER_L],
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session_rev.pending_service(), Some(&service_corr(41, 1)));
    assert_eq!(session_rev.next_request_id(), 3);

    // A service reply placing consumed F1 in leftover_ids is also refused.
    assert_eq!(
        session_rev
            .feed(joined_reply(
                41,
                3,
                1,
                vec![JoinGroupV1 {
                    consumed_ids: vec![F1, F0],
                    result: exact(
                        b"poly-ba",
                        GeometryKindV1::Polysurface,
                        ExactAuthorityV1::ExactNurbsWithRecipe,
                    ),
                    first_input_layer: LAYER_B,
                }],
                vec![F1, LEFTOVER_L],
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Corrected reply with LAYER_B succeeds and orders consumed_ids as [F1, F0].
    let step = session_rev
        .feed(joined_reply(
            41,
            3,
            1,
            vec![JoinGroupV1 {
                consumed_ids: vec![F0, F1],
                result: exact(
                    b"poly-ba",
                    GeometryKindV1::Polysurface,
                    ExactAuthorityV1::ExactNurbsWithRecipe,
                ),
                first_input_layer: LAYER_B,
            }],
            vec![LEFTOVER_L],
        ))
        .unwrap();
    let plan_rev = ready_plan(step);
    assert_eq!(plan_rev.consume_ids, vec![F1, F0]);
    assert!(!plan_rev.consume_ids.contains(&LEFTOVER_L));
    match &plan_rev.family {
        FamilyPlanV1::SurfaceJoin {
            groups,
            leftover_ids,
            ..
        } => {
            assert_eq!(groups[0].first_input_layer, LAYER_B);
            assert_eq!(groups[0].consumed_ids, vec![F1, F0]);
            assert_eq!(*leftover_ids, vec![LEFTOVER_L]);
        }
    }

    // Reversed JoinCopy keeps [] in consume_ids and still preserves L in leftover_ids.
    let mut copy_rev = session_at_service(OperationV1::JoinCopySurfaces, reversed);
    let step = copy_rev
        .feed(joined_reply(
            41,
            3,
            1,
            vec![JoinGroupV1 {
                consumed_ids: vec![F1, F0],
                result: exact(
                    b"poly-ba-copy",
                    GeometryKindV1::Polysurface,
                    ExactAuthorityV1::OcctMasterWithRecipe,
                ),
                first_input_layer: LAYER_B,
            }],
            Vec::new(),
        ))
        .unwrap();
    let copy_plan = ready_plan(step);
    assert!(copy_plan.consume_ids.is_empty());
    match &copy_plan.family {
        FamilyPlanV1::SurfaceJoin {
            groups,
            leftover_ids,
            copy,
        } => {
            assert!(*copy);
            assert_eq!(groups[0].first_input_layer, LAYER_B);
            assert_eq!(*leftover_ids, vec![LEFTOVER_L]);
        }
    }
}

#[test]
fn surface_only_rejects_mixed_curves_and_invalid_exact_facts() {
    let curve_op = SurfaceOperandV1 {
        operand: operand(F1, 1),
        layer_id: LAYER_A,
        geometry_ref: exact(
            b"crv",
            GeometryKindV1::Curve,
            ExactAuthorityV1::ExactNurbsWithRecipe,
        ),
    };
    let err = Session::begin(input_with(
        41,
        OperationV1::JoinSurfaces,
        vec![surface_op(F0, 1, LAYER_A, b"s0"), curve_op.clone()],
        0.01,
    ))
    .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::MixedCurveRouteExcluded);

    // Live session rejects SurfaceSelection containing a curve without mutating state.
    let (mut session, _) = Session::begin(input_with(
        41,
        OperationV1::JoinSurfaces,
        vec![
            surface_op(F0, 1, LAYER_A, b"s0"),
            surface_op(F2, 1, LAYER_B, b"s2"),
        ],
        0.01,
    ))
    .unwrap();
    let err = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::SurfaceSelection(vec![surface_op(F0, 1, LAYER_A, b"s0"), curve_op]),
        ))
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::MixedCurveRouteExcluded);
    assert_eq!(session.next_request_id(), 2);
    assert_eq!(session.ordered_operands().len(), 2);

    // Closed solid input, invalid recipe, empty token, mismatched authority, and edge component are refused.
    let solid_op = SurfaceOperandV1 {
        operand: operand(F1, 1),
        layer_id: LAYER_A,
        geometry_ref: exact(
            b"solid",
            GeometryKindV1::Solid,
            ExactAuthorityV1::OcctMasterWithRecipe,
        ),
    };
    assert_eq!(
        Session::begin(input_with(
            41,
            OperationV1::JoinSurfaces,
            vec![solid_op],
            0.01
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_recipe = surface_op(F0, 1, LAYER_A, b"s0");
    bad_recipe.geometry_ref.recipe_valid = false;
    assert_eq!(
        Session::begin(input_with(
            41,
            OperationV1::JoinSurfaces,
            vec![bad_recipe],
            0.01
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let empty_token = surface_op(F0, 1, LAYER_A, b"");
    assert_eq!(
        Session::begin(input_with(
            41,
            OperationV1::JoinSurfaces,
            vec![empty_token],
            0.01
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let bad_authority = SurfaceOperandV1 {
        operand: operand(F0, 1),
        layer_id: LAYER_A,
        geometry_ref: exact(
            b"poly",
            GeometryKindV1::Polysurface,
            ExactAuthorityV1::ExactPlanarWithRecipe,
        ),
    };
    assert_eq!(
        Session::begin(input_with(
            41,
            OperationV1::JoinSurfaces,
            vec![bad_authority],
            0.01
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let edge_component = SurfaceOperandV1 {
        operand: OperandRefV1 {
            object_id: F0,
            revision: 1,
            component: Some(ComponentRefV1 {
                owner_id: F0,
                kind: ComponentKindV1::Edge,
                occurrence: 0,
                revision: 1,
            }),
        },
        layer_id: LAYER_A,
        geometry_ref: exact(
            b"s0",
            GeometryKindV1::Surface,
            ExactAuthorityV1::ExactPlanarWithRecipe,
        ),
    };
    assert_eq!(
        Session::begin(input_with(
            41,
            OperationV1::JoinSurfaces,
            vec![edge_component],
            0.01
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::UnsupportedRoute
    );
}

#[test]
fn two_independent_sessions_local_undo_retry_and_cancellations() {
    // Session A starts with 1 surface (TooFewSurfaces diagnostic), Session B with 2 surfaces.
    let (mut a, step_a) = Session::begin(input_with(
        41,
        OperationV1::JoinSurfaces,
        vec![surface_op(F0, 1, LAYER_A, b"f0")],
        0.01,
    ))
    .unwrap();
    let (mut b, step_b) = Session::begin(input_with(
        42,
        OperationV1::JoinCopySurfaces,
        vec![
            surface_op(F2, 1, LAYER_B, b"f2"),
            surface_op(F3, 1, LAYER_B, b"f3"),
        ],
        0.02,
    ))
    .unwrap();

    let (prompt_a, diag_a, actions_a) = await_input(&step_a);
    assert_eq!(prompt_a, FamilyPromptV1::SelectSurfacesToJoin);
    assert_eq!(diag_a.unwrap().code, ErrorCodeV1::TooFewSurfaces);
    assert!(!actions_a.contains(&ActionV1::LocalSelectionUndo));

    let (prompt_b, diag_b, _) = await_input(&step_b);
    assert_eq!(prompt_b, FamilyPromptV1::ConfirmSurfaceSelection);
    assert_eq!(diag_b, None);
    assert_eq!(b.surface_tolerance(), 0.04);

    // Confirming A with 1 surface stays live with retryable TooFewSurfaces.
    let step_a = a
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let (prompt_a, diag_a, _) = await_input(&step_a);
    assert_eq!(prompt_a, FamilyPromptV1::SelectSurfacesToJoin);
    assert_eq!(diag_a.as_ref().unwrap().code, ErrorCodeV1::TooFewSurfaces);
    assert!(diag_a.unwrap().retryable);

    // B is completely untouched by A's progression.
    assert_eq!(b.next_request_id(), 2);
    assert_eq!(b.ordered_operands().len(), 2);

    // Invalid scalar/point/text input keeps A at prompt with prior selection intact.
    let step_a = a.feed(parsed(41, 3, ParsedInputV1::Scalar(4.0))).unwrap();
    let (_, diag_a, _) = await_input(&step_a);
    assert_eq!(diag_a.unwrap().code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(a.ordered_operands().len(), 1);

    // LocalSelectionUndo when empty returns retryable diagnostic without losing selection.
    let step_a = a
        .feed(parsed(41, 4, ParsedInputV1::LocalSelectionUndo))
        .unwrap();
    let (_, diag_a, _) = await_input(&step_a);
    assert_eq!(diag_a.unwrap().code, ErrorCodeV1::UnsupportedRoute);

    // Add F1 -> 2 surfaces -> ConfirmSurfaceSelection, then add F4 -> 3 surfaces -> LocalSelectionUndo back to 2.
    let two = vec![
        surface_op(F0, 1, LAYER_A, b"f0"),
        surface_op(F1, 1, LAYER_B, b"f1"),
    ];
    let three = vec![
        surface_op(F0, 1, LAYER_A, b"f0"),
        surface_op(F1, 1, LAYER_B, b"f1"),
        surface_op(F4, 1, LAYER_C, b"f4"),
    ];
    let step_a = a
        .feed(parsed(41, 5, ParsedInputV1::SurfaceSelection(two.clone())))
        .unwrap();
    let (prompt_a, diag_a, actions_a) = await_input(&step_a);
    assert_eq!(prompt_a, FamilyPromptV1::ConfirmSurfaceSelection);
    assert_eq!(diag_a, None);
    assert!(actions_a.contains(&ActionV1::LocalSelectionUndo));

    let _ = a
        .feed(parsed(41, 6, ParsedInputV1::SurfaceSelection(three)))
        .unwrap();
    assert_eq!(a.ordered_operands().len(), 3);

    let step_a = a
        .feed(parsed(41, 7, ParsedInputV1::LocalSelectionUndo))
        .unwrap();
    let (prompt_a, diag_a, _) = await_input(&step_a);
    assert_eq!(prompt_a, FamilyPromptV1::ConfirmSurfaceSelection);
    assert_eq!(diag_a, None);
    assert_eq!(a.ordered_operands().len(), 2);

    // Confirm A, drive B to Cancel independently, then finish A.
    let step_a = a
        .feed(parsed(41, 8, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step_a.outcome, StepOutcomeV1::AwaitService { .. }));

    let step_b = b.feed(parsed(42, 2, ParsedInputV1::Cancel)).unwrap();
    assert!(matches!(step_b.outcome, StepOutcomeV1::Cancelled));
    assert!(b.is_complete());
    assert_eq!(
        b.feed(parsed(42, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    let step_a = a
        .feed(joined_reply(
            41,
            9,
            1,
            vec![JoinGroupV1 {
                consumed_ids: vec![F0, F1],
                result: exact(
                    b"poly-01",
                    GeometryKindV1::Polysurface,
                    ExactAuthorityV1::OcctMasterWithRecipe,
                ),
                first_input_layer: LAYER_A,
            }],
            Vec::new(),
        ))
        .unwrap();
    let plan_a = ready_plan(step_a);
    assert_eq!(plan_a.consume_ids, vec![F0, F1]);

    // Empty Enter cancels; explicit empty ConfirmSelection yields NoChange; empty service groups yields NoChange.
    let (mut empty_enter, _) =
        Session::begin(input_with(51, OperationV1::JoinSurfaces, Vec::new(), 0.01)).unwrap();
    assert!(matches!(
        empty_enter
            .feed(parsed(51, 2, ParsedInputV1::Enter))
            .unwrap()
            .outcome,
        StepOutcomeV1::Cancelled
    ));
    assert_eq!(
        empty_enter
            .feed(parsed(51, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    let (mut empty_confirm, _) =
        Session::begin(input_with(52, OperationV1::JoinSurfaces, Vec::new(), 0.01)).unwrap();
    assert!(matches!(
        empty_confirm
            .feed(parsed(52, 2, ParsedInputV1::ConfirmSelection))
            .unwrap()
            .outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::EmptySelectionConfirmed
        }
    ));
    assert_eq!(
        empty_confirm
            .feed(parsed(52, 3, ParsedInputV1::ConfirmSelection))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    let mut no_shared = session_at_service(
        OperationV1::JoinSurfaces,
        vec![
            surface_op(F0, 1, LAYER_A, b"f0"),
            surface_op(F1, 1, LAYER_B, b"f1"),
        ],
    );
    let step = no_shared
        .feed(joined_reply(41, 3, 1, Vec::new(), vec![F0, F1]))
        .unwrap();
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoSharedEdgesWithinTolerance
        }
    ));
    assert_eq!(
        no_shared
            .feed(parsed(41, 4, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn v1_contract_version_correlation_service_and_tamper_controls() {
    // begin with schema_version=2 returns UnsupportedVersion and no session.
    let mut bad_begin = input_with(41, OperationV1::JoinSurfaces, cube_faces(LAYER_A), 0.01);
    bad_begin.schema_version = 2;
    assert_eq!(
        Session::begin(bad_begin).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Bad session_id, nil document_id, bad begin request_id, stale operand revision.
    assert_eq!(
        Session::begin(input_with(
            0,
            OperationV1::JoinSurfaces,
            cube_faces(LAYER_A),
            0.01
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut bad_doc = input_with(41, OperationV1::JoinSurfaces, cube_faces(LAYER_A), 0.01);
    bad_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(bad_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut bad_req = input_with(41, OperationV1::JoinSurfaces, cube_faces(LAYER_A), 0.01);
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );
    let mut stale_op = input_with(41, OperationV1::JoinSurfaces, cube_faces(LAYER_A), 0.01);
    stale_op.operands[0].revision = 99;
    assert_eq!(
        Session::begin(stale_op).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // Live session rejects version 2, wrong session/doc/revision, duplicate/out-of-order,
    // unsolicited service reply, and oversized/stale inputs without changing state/watermark.
    let (mut session, _) = Session::begin(input_with(
        41,
        OperationV1::JoinSurfaces,
        vec![
            surface_op(F0, 1, LAYER_A, b"f0"),
            surface_op(F1, 1, LAYER_B, b"f1"),
        ],
        0.01,
    ))
    .unwrap();

    let mut ev_v2 = parsed(41, 2, ParsedInputV1::Cancel);
    ev_v2.schema_version = 2;
    assert_eq!(
        session.feed(ev_v2).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(
        session
            .feed(parsed(42, 2, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut ev_doc = parsed(41, 2, ParsedInputV1::Cancel);
    ev_doc.correlation.document_id = [18; 16];
    assert_eq!(
        session.feed(ev_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut ev_rev = parsed(41, 2, ParsedInputV1::Cancel);
    ev_rev.correlation.document_revision = 8;
    assert_eq!(
        session.feed(ev_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(
        session
            .feed(parsed(41, 1, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        session
            .feed(parsed(41, 9, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(
        session
            .feed(parsed(41, 2, ParsedInputV1::Text("a".repeat(16_385))))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(
        session
            .feed(parsed(
                41,
                2,
                ParsedInputV1::SurfaceSelection(vec![surface_op(F0, 99, LAYER_A, b"f0")])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    // Unsolicited service reply while in no-service phase -> UnexpectedService without advancing.
    assert_eq!(
        session
            .feed(joined_reply(41, 2, 1, Vec::new(), Vec::new()))
            .unwrap_err()
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session.next_request_id(), 2);
    assert_eq!(session.ordered_operands().len(), 2);

    // Corrected version-1 event at request 2 still works.
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
    assert_eq!(session.next_request_id(), 3);

    // Parsed input while awaiting service is refused without advancing.
    assert_eq!(
        session
            .feed(parsed(41, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );

    // Pending service reply controls: version 2, wrong Q, wrong session, wrong kind, stale base revision, wrong exact kind.
    let group_ok = JoinGroupV1 {
        consumed_ids: vec![F0, F1],
        result: exact(
            b"joined-01",
            GeometryKindV1::Polysurface,
            ExactAuthorityV1::OcctMasterWithRecipe,
        ),
        first_input_layer: LAYER_A,
    };
    let mut bad_ver_reply = joined_reply(41, 3, 1, vec![group_ok.clone()], Vec::new());
    if let EventValueV1::ServiceReply(r) = &mut bad_ver_reply.value {
        r.schema_version = 2;
    }
    assert_eq!(
        session.feed(bad_ver_reply).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(
        session
            .feed(joined_reply(41, 3, 77, vec![group_ok.clone()], Vec::new()))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    let mut wrong_sc_session = service_corr(41, 1);
    wrong_sc_session.session_id = 42;
    assert_eq!(
        session
            .feed(reply_event(
                41,
                3,
                ServiceReplyV1 {
                    schema_version: 1,
                    correlation: wrong_sc_session,
                    result: FamilyServiceResultV1::SurfaceGroupsJoined {
                        groups: vec![group_ok.clone()],
                        leftover_ids: Vec::new(),
                    },
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    let mut wrong_kind = service_corr(41, 1);
    wrong_kind.kind = FamilyServiceKindV1::UnexpectedKindControl;
    assert_eq!(
        session
            .feed(reply_event(
                41,
                3,
                ServiceReplyV1 {
                    schema_version: 1,
                    correlation: wrong_kind,
                    result: FamilyServiceResultV1::SurfaceGroupsJoined {
                        groups: vec![group_ok.clone()],
                        leftover_ids: Vec::new(),
                    },
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    let mut stale_sc_rev = service_corr(41, 1);
    stale_sc_rev.base_revision = 6;
    assert_eq!(
        session
            .feed(reply_event(
                41,
                3,
                ServiceReplyV1 {
                    schema_version: 1,
                    correlation: stale_sc_rev,
                    result: FamilyServiceResultV1::SurfaceGroupsJoined {
                        groups: vec![group_ok.clone()],
                        leftover_ids: Vec::new(),
                    },
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    let curve_result = JoinGroupV1 {
        consumed_ids: vec![F0, F1],
        result: exact(
            b"bad-crv",
            GeometryKindV1::Curve,
            ExactAuthorityV1::ExactNurbsWithRecipe,
        ),
        first_input_layer: LAYER_A,
    };
    assert_eq!(
        session
            .feed(joined_reply(41, 3, 1, vec![curve_result], Vec::new()))
            .unwrap_err()
            .code,
        ErrorCodeV1::MixedCurveRouteExcluded
    );
    let singleton_group = JoinGroupV1 {
        consumed_ids: vec![F0],
        result: exact(
            b"singleton",
            GeometryKindV1::Surface,
            ExactAuthorityV1::ExactPlanarWithRecipe,
        ),
        first_input_layer: LAYER_A,
    };
    assert_eq!(
        session
            .feed(joined_reply(41, 3, 1, vec![singleton_group], vec![F1]))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));
    assert_eq!(session.next_request_id(), 3);

    // Corrected version-1 reply succeeds once; duplicate cannot emit a second plan.
    let step = session
        .feed(joined_reply(41, 3, 1, vec![group_ok.clone()], Vec::new()))
        .unwrap();
    let plan = ready_plan(step);
    assert_eq!(plan.validate(), Ok(()));

    let mut tampered = plan.clone();
    tampered.schema_version = 2;
    assert_eq!(
        tampered.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut tampered_consume = plan;
    tampered_consume.consume_ids = vec![F0];
    assert_eq!(
        tampered_consume.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    assert_eq!(
        session
            .feed(joined_reply(41, 4, 1, vec![group_ok], Vec::new()))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // NamedRefusal is terminal and maps to ExactJoinRefused.
    let mut refused_session = session_at_service(
        OperationV1::JoinSurfaces,
        vec![
            surface_op(F0, 1, LAYER_A, b"f0"),
            surface_op(F1, 1, LAYER_B, b"f1"),
        ],
    );
    let refusal = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::NamedRefusal {
            error: ErrorV1 {
                schema_version: 1,
                code: ErrorCodeV1::UnsupportedRoute,
                correlation: Some(corr(41, 3)),
                field: FamilyFieldV1::ServiceReply,
                diagnostic: "exact Join requires valid OCCT master".to_owned(),
                retryable: false,
            },
        },
    };
    let step = refused_session.feed(reply_event(41, 3, refusal)).unwrap();
    match &step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert_eq!(error.code, ErrorCodeV1::ExactJoinRefused);
            assert_eq!(error.diagnostic, "exact Join requires valid OCCT master");
            assert!(*terminal);
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert_eq!(
        refused_session
            .feed(parsed(41, 4, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn v1_resource_bounds_and_nonfinite_controls() {
    // 1. NonFinite checks on tolerance, frame, point, scalar, CurveFrameFactsV1.
    for bad_tol in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX] {
        assert_eq!(
            Session::begin(input_with(
                41,
                OperationV1::JoinSurfaces,
                cube_faces(LAYER_A),
                bad_tol
            ))
            .unwrap_err()
            .code,
            ErrorCodeV1::NonFinite
        );
    }
    assert_eq!(
        Session::begin(input_with(
            41,
            OperationV1::JoinSurfaces,
            cube_faces(LAYER_A),
            0.0
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::UnsupportedRoute
    );
    let mut bad_frame = input_with(41, OperationV1::JoinSurfaces, cube_faces(LAYER_A), 0.01);
    bad_frame.frame.as_mut().unwrap().z_axis[2] = f64::NAN;
    assert_eq!(
        Session::begin(bad_frame).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
    let bad_curve_facts = CurveFrameFactsV1 {
        curve: operand(F0, 1),
        point: [0.0, 0.0, 0.0],
        tangent: [f64::INFINITY, 0.0, 0.0],
    };
    assert_eq!(
        bad_curve_facts.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    // 2. Exact 65,536 record bound at begin and SurfaceSelection; 65,537 rejected.
    let ops_65536: Vec<SurfaceOperandV1> = (1..=MAX_TOTAL_RECORDS_V1 as u64)
        .map(|i| surface_op(id_from_u64(i), 1, LAYER_A, b"s"))
        .collect();
    let mut max_begin = input_with(41, OperationV1::JoinSurfaces, ops_65536, 0.01);
    max_begin.operands = Vec::new();
    let (mut sess_max, _) = Session::begin(max_begin).unwrap();

    let ops_65537: Vec<SurfaceOperandV1> = (1..=(MAX_TOTAL_RECORDS_V1 as u64 + 1))
        .map(|i| surface_op(id_from_u64(i), 1, LAYER_A, b"s"))
        .collect();
    assert_eq!(
        sess_max
            .feed(parsed(41, 2, ParsedInputV1::SurfaceSelection(ops_65537)))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(sess_max.next_request_id(), 2);

    let mut over_begin = input_with(
        41,
        OperationV1::JoinSurfaces,
        (1..=(MAX_TOTAL_RECORDS_V1 as u64 + 1))
            .map(|i| surface_op(id_from_u64(i), 1, LAYER_A, b"s"))
            .collect(),
        0.01,
    );
    over_begin.operands = Vec::new();
    assert_eq!(
        Session::begin(over_begin).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // 3. Exact 65,536 total-record bound in PlanV1 (32,766 inputs, 1 group of 3 + 32,763 leftovers = 65,536)
    //    vs 65,537 (32,767 inputs, 1 group of 2 + 32,765 leftovers = 65,537 -> LimitExceeded).
    let ops_32766: Vec<SurfaceOperandV1> = (1..=32_766u64)
        .map(|i| surface_op(id_from_u64(i), 1, LAYER_A, b"s"))
        .collect();
    let mut inp_32766 = input_with(41, OperationV1::JoinSurfaces, ops_32766, 0.01);
    inp_32766.operands = Vec::new();
    let (mut sess_32766, _) = Session::begin(inp_32766).unwrap();
    let _ = sess_32766
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let group_3 = JoinGroupV1 {
        consumed_ids: vec![id_from_u64(1), id_from_u64(2), id_from_u64(3)],
        result: exact(
            b"g3",
            GeometryKindV1::Polysurface,
            ExactAuthorityV1::OcctMasterWithRecipe,
        ),
        first_input_layer: LAYER_A,
    };
    let step = sess_32766
        .feed(joined_reply(41, 3, 1, vec![group_3], Vec::new()))
        .unwrap();
    let plan_65536 = ready_plan(step);
    assert_eq!(plan_65536.validate(), Ok(()));

    let ops_32767: Vec<SurfaceOperandV1> = (1..=32_767u64)
        .map(|i| surface_op(id_from_u64(i), 1, LAYER_A, b"s"))
        .collect();
    let mut inp_32767 = input_with(41, OperationV1::JoinSurfaces, ops_32767, 0.01);
    inp_32767.operands = Vec::new();
    let (mut sess_32767, _) = Session::begin(inp_32767).unwrap();
    let _ = sess_32767
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let group_2 = JoinGroupV1 {
        consumed_ids: vec![id_from_u64(1), id_from_u64(2)],
        result: exact(
            b"g2",
            GeometryKindV1::Polysurface,
            ExactAuthorityV1::OcctMasterWithRecipe,
        ),
        first_input_layer: LAYER_A,
    };
    assert_eq!(
        sess_32767
            .feed(joined_reply(41, 3, 1, vec![group_2], Vec::new()))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(sess_32767.pending_service(), Some(&service_corr(41, 1)));

    // 4. Output-instance bound: 65,537 groups rejected with LimitExceeded, pending intact.
    let mut sess_out = session_at_service(
        OperationV1::JoinSurfaces,
        vec![
            surface_op(F0, 1, LAYER_A, b"f0"),
            surface_op(F1, 1, LAYER_B, b"f1"),
        ],
    );
    let too_many_groups = vec![
        JoinGroupV1 {
            consumed_ids: vec![F0, F1],
            result: exact(
                b"r",
                GeometryKindV1::Polysurface,
                ExactAuthorityV1::OcctMasterWithRecipe,
            ),
            first_input_layer: LAYER_A,
        };
        MAX_OUTPUT_INSTANCES_V1 + 1
    ];
    assert_eq!(
        sess_out
            .feed(joined_reply(41, 3, 1, too_many_groups, Vec::new()))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(sess_out.pending_service(), Some(&service_corr(41, 1)));

    // 5. Text bound: 16,384 admitted, 16,385 rejected.
    let (mut sess_txt, _) = Session::begin(input_with(
        41,
        OperationV1::JoinSurfaces,
        vec![
            surface_op(F0, 1, LAYER_A, b"f0"),
            surface_op(F1, 1, LAYER_B, b"f1"),
        ],
        0.01,
    ))
    .unwrap();
    assert_eq!(
        sess_txt
            .feed(parsed(
                41,
                2,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1 + 1))
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(sess_txt.next_request_id(), 2);
    let step = sess_txt
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1)),
        ))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitInput { .. }));

    // 6. Aggregate payload bound: 33,554,432 admitted, 33,554,433 rejected.
    let half = MAX_PAYLOAD_BYTES_V1 / 2;
    let tok_half = vec![b't'; half];
    let tok_over = vec![b't'; half + 1];
    assert_eq!(
        Session::begin(input_with(
            41,
            OperationV1::JoinSurfaces,
            vec![
                surface_op(F0, 1, LAYER_A, &tok_half),
                surface_op(F1, 1, LAYER_B, &tok_over),
            ],
            0.01,
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::LimitExceeded
    );
    let (mut sess_pay, _) = Session::begin(input_with(
        41,
        OperationV1::JoinSurfaces,
        vec![
            surface_op(F0, 1, LAYER_A, &tok_half),
            surface_op(F1, 1, LAYER_B, &tok_half),
        ],
        0.01,
    ))
    .unwrap();
    let _ = sess_pay
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let over_reply_group = JoinGroupV1 {
        consumed_ids: vec![F0, F1],
        result: exact(
            &vec![b'r'; MAX_PAYLOAD_BYTES_V1 + 1],
            GeometryKindV1::Polysurface,
            ExactAuthorityV1::OcctMasterWithRecipe,
        ),
        first_input_layer: LAYER_A,
    };
    assert_eq!(
        sess_pay
            .feed(joined_reply(41, 3, 1, vec![over_reply_group], Vec::new()))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    let ok_reply_group = JoinGroupV1 {
        consumed_ids: vec![F0, F1],
        result: exact(
            &vec![b'r'; MAX_PAYLOAD_BYTES_V1],
            GeometryKindV1::Polysurface,
            ExactAuthorityV1::OcctMasterWithRecipe,
        ),
        first_input_layer: LAYER_A,
    };
    let step = sess_pay
        .feed(joined_reply(41, 3, 1, vec![ok_reply_group], Vec::new()))
        .unwrap();
    let plan = ready_plan(step);
    assert_eq!(plan.validate(), Ok(()));
}

#[test]
fn service_request_validate_refuses_single_operand_join() {
    let single_operand_request = ServiceRequestV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: service_corr(41, 1),
        request: FamilyServiceRequestV1::JoinSurfaceGroups {
            ordered_operands: vec![surface_op(F0, 1, LAYER_A, b"f0")],
            surface_tolerance: 0.02,
        },
    };

    let err = single_operand_request.validate().unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::TooFewSurfaces);
    assert_eq!(err.field, FamilyFieldV1::OrderedOperands);
    assert!(!err.retryable);

    let step = StepV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(41, 2),
        outcome: StepOutcomeV1::AwaitService {
            request: single_operand_request,
        },
    };
    let step_err = step.validate().unwrap_err();
    assert_eq!(step_err.code, ErrorCodeV1::TooFewSurfaces);
    assert_eq!(step_err.field, FamilyFieldV1::OrderedOperands);
}
