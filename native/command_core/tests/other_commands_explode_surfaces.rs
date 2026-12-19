//! Literal-witness and V1 contract integration tests for
//! `other_commands::explode_surfaces::v1` (#718).
//!
//! Expected values below are DERIVED controls written from Issue #718 and the
//! measured Python source (`ExplodeCmd`, `bridge.explode_brep`), asserted
//! directly against the real callable Rust `v1::Session` producer.

use narwhal_command_core::other_commands::explode_surfaces::v1::*;

const DOC: [u8; 16] = [17; 16];
const LAYER_A: [u8; 16] = [0xA0; 16];
const LAYER_B: [u8; 16] = [0xB0; 16];
const OBJ_CYL: [u8; 16] = [1; 16];
const OBJ_SINGLE: [u8; 16] = [2; 16];
const OBJ_CURVE: [u8; 16] = [3; 16];
const OBJ_BLOCK: [u8; 16] = [4; 16];
const OBJ_MESH: [u8; 16] = [5; 16];
const OBJ_PROXY: [u8; 16] = [6; 16];

fn corr(session_id: u64, request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: 7,
    }
}

fn operand(id: [u8; 16], revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id,
        revision,
        component: None,
    }
}

fn exact_surface_fact(
    id: [u8; 16],
    revision: u64,
    layer_id: LayerIdV1,
    face_count: u32,
    kind: OperandObjectKindV1,
) -> SurfaceOperandFactV1 {
    SurfaceOperandFactV1 {
        operand: operand(id, revision),
        layer_id,
        face_count,
        kind,
        authority: SurfaceAuthorityV1::Exact {
            authority: ExactAuthorityV1::OcctMasterWithRecipe,
            recipe_valid: true,
        },
    }
}

fn exact_face(token: &[u8], authority: ExactAuthorityV1, recipe_valid: bool) -> ExactRefV1 {
    ExactRefV1 {
        token: token.to_vec(),
        geometry_kind: GeometryKindV1::Surface,
        authority,
        recipe_valid,
    }
}

fn frame() -> CPlaneFrameV1 {
    CPlaneFrameV1 {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    }
}

fn input(session_id: u64, facts: Vec<SurfaceOperandFactV1>) -> InputV1 {
    let operands = facts.iter().map(|f| f.operand).collect();
    InputV1 {
        schema_version: 1,
        correlation: corr(session_id, 1),
        operands,
        frame: Some(frame()),
        family: FamilyInputV1 {
            operation: ExplodeOperationV1::ExplodeSurfaces,
            operands: facts,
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
        kind: FamilyServiceKindV1::ExplodeExactFaces,
    }
}

fn reply_event(session_id: u64, request_id: u64, reply: ServiceReplyV1) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request_id),
        value: EventValueV1::ServiceReply(reply),
    }
}

fn cylinder_reply(session_id: u64, request_id: u64, service_request_id: u64) -> EventV1 {
    reply_event(
        session_id,
        request_id,
        ServiceReplyV1 {
            schema_version: 1,
            correlation: service_corr(session_id, service_request_id),
            result: FamilyServiceResultV1::FacesExploded {
                groups: vec![FaceGroupV1 {
                    source_id: OBJ_CYL,
                    source_layer: LAYER_A,
                    faces: vec![
                        exact_face(
                            b"PLANE:cap_bottom",
                            ExactAuthorityV1::ExactPlanarWithRecipe,
                            true,
                        ),
                        exact_face(
                            b"PLANE:cap_top",
                            ExactAuthorityV1::ExactPlanarWithRecipe,
                            true,
                        ),
                        exact_face(
                            b"CYLINDER:wall",
                            ExactAuthorityV1::OcctMasterWithRecipe,
                            true,
                        ),
                    ],
                }],
                already_single_ids: Vec::new(),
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

fn session_at_service() -> Session {
    let cyl = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Solid);
    let (mut session, step) = Session::begin(input(41, vec![cyl])).unwrap();
    assert_eq!(step.schema_version, 1);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    match &step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, 1);
            assert_eq!(request.correlation, service_corr(41, 1));
        }
        other => panic!("expected AwaitService, got {other:?}"),
    }
    session
}

#[test]
fn descriptor_matches_source_prompt_and_validates() {
    let desc = ExplodeOperationV1::ExplodeSurfaces.descriptor();
    assert_eq!(desc.name, "Explode");
    assert_eq!(desc.preselect_names, 1);
    assert!(desc.cancel_on_empty_set);
    assert_eq!(desc.steps.len(), 1);
    assert_eq!(desc.steps[0].0, PROMPT_SELECT_OBJECTS_V1);
    assert_eq!(desc.validate(), Ok(()));
}

#[test]
fn exact_cylinder_three_faces_retains_layer_a_and_exact_tokens() {
    let cyl = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Solid);
    let (mut session, step) = Session::begin(input(41, vec![cyl])).unwrap();
    assert_eq!(step.schema_version, 1);
    assert_eq!(step.correlation, corr(41, 1));
    let (prompt, diagnostic, actions) = await_input(&step);
    assert_eq!(prompt, FamilyPromptV1::ConfirmSurfaceSelection);
    assert_eq!(prompt.text(), "Select objects to explode:");
    assert_eq!(diagnostic, None);
    assert_eq!(
        actions,
        vec![
            ActionV1::ConfirmSelection,
            ActionV1::SurfaceSelection,
            ActionV1::Cancel
        ]
    );

    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert_eq!(step.schema_version, 1);
    let StepOutcomeV1::AwaitService { request } = &step.outcome else {
        panic!("expected AwaitService, got {:?}", step.outcome);
    };
    assert_eq!(request.schema_version, 1);
    assert_eq!(request.correlation, service_corr(41, 1));
    match &request.request {
        FamilyServiceRequestV1::ExplodeExactFaces { operands } => {
            assert_eq!(operands.len(), 1);
            assert_eq!(operands[0].operand, operand(OBJ_CYL, 3));
            assert_eq!(operands[0].layer_id, LAYER_A);
            assert_eq!(operands[0].face_count, 3);
        }
    }

    let step = session.feed(cylinder_reply(41, 3, 1)).unwrap();
    assert_eq!(step.schema_version, 1);
    assert_eq!(step.correlation, corr(41, 3));
    let plan = ready_plan(step);
    assert_eq!(plan.schema_version, 1);
    assert_eq!(plan.correlation, corr(41, 3));
    assert_eq!(plan.expected_operands, vec![operand(OBJ_CYL, 3)]);
    assert_eq!(plan.consume_ids, vec![OBJ_CYL]);
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    match &plan.family {
        FamilyPlanV1::SurfaceExplode {
            face_groups,
            already_single_ids,
        } => {
            assert!(already_single_ids.is_empty());
            assert_eq!(face_groups.len(), 1);
            let group = &face_groups[0];
            assert_eq!(group.source_id, OBJ_CYL);
            assert_eq!(group.source_layer, LAYER_A);
            assert_eq!(group.faces.len(), 3);
            let tokens: Vec<&[u8]> = group.faces.iter().map(|f| f.token.as_slice()).collect();
            assert_eq!(
                tokens,
                vec![
                    b"PLANE:cap_bottom".as_slice(),
                    b"PLANE:cap_top".as_slice(),
                    b"CYLINDER:wall".as_slice()
                ]
            );
            assert!(group.faces.iter().all(|f| f.recipe_valid));
            assert!(group
                .faces
                .iter()
                .all(|f| f.geometry_kind == GeometryKindV1::Surface));
        }
    }
    assert_eq!(plan.validate(), Ok(()));

    // Mutating a cloned plan's schema_version to 2 makes PlanV1::validate return UnsupportedVersion.
    let mut tampered = plan.clone();
    tampered.schema_version = 2;
    assert_eq!(
        tampered.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    assert!(session.is_complete());
    assert_eq!(
        session
            .feed(parsed(41, 4, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn one_face_surface_produces_no_destructive_plan_and_mixed_excludes_single_from_consume() {
    // Only a 1-face surface: NoChange, no service call, no PlanV1, no consume_ids.
    let single = exact_surface_fact(OBJ_SINGLE, 4, LAYER_B, 1, OperandObjectKindV1::Surface);
    let (mut session, step) = Session::begin(input(41, vec![single.clone()])).unwrap();
    let (prompt, diagnostic, _) = await_input(&step);
    assert_eq!(prompt, FamilyPromptV1::ConfirmSurfaceSelection);
    assert_eq!(diagnostic, None);

    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(session.pending_service().is_none());
    assert!(session.is_complete());
    match step.outcome {
        StepOutcomeV1::NoChange {
            reason:
                FamilyNoChangeV1::AlreadySingleSurface {
                    already_single_ids,
                    message,
                },
        } => {
            assert_eq!(already_single_ids, vec![OBJ_SINGLE]);
            assert_eq!(
                message,
                "Explode: nothing to explode -- 1 selected object(s) are already a single segment or surface"
            );
        }
        other => panic!("expected NoChange(AlreadySingleSurface), got {other:?}"),
    }

    // Service classifying all sent operands as already_single_ids also yields NoChange.
    let mut session = session_at_service();
    let reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::FacesExploded {
            groups: Vec::new(),
            already_single_ids: vec![OBJ_CYL],
        },
    };
    let step = session.feed(reply_event(41, 3, reply)).unwrap();
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::AlreadySingleSurface { .. }
        }
    ));
    assert!(session.is_complete());

    // Mixed batch: 3-face cylinder on layer A + 1-face surface on layer B.
    let cyl = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Polysurface);
    let (mut session, _) = Session::begin(input(41, vec![cyl, single])).unwrap();
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    match &step.outcome {
        StepOutcomeV1::AwaitService { request } => match &request.request {
            FamilyServiceRequestV1::ExplodeExactFaces { operands } => {
                assert_eq!(operands.len(), 1);
                assert_eq!(operands[0].operand.object_id, OBJ_CYL);
            }
        },
        other => panic!("expected AwaitService, got {other:?}"),
    }
    let step = session.feed(cylinder_reply(41, 3, 1)).unwrap();
    let plan = ready_plan(step);
    assert_eq!(
        plan.expected_operands,
        vec![operand(OBJ_CYL, 3), operand(OBJ_SINGLE, 4)]
    );
    assert_eq!(plan.consume_ids, vec![OBJ_CYL]);
    match &plan.family {
        FamilyPlanV1::SurfaceExplode {
            face_groups,
            already_single_ids,
        } => {
            assert_eq!(face_groups.len(), 1);
            assert_eq!(face_groups[0].source_layer, LAYER_A);
            assert_eq!(*already_single_ids, vec![OBJ_SINGLE]);
        }
    }
    assert_eq!(plan.validate(), Ok(()));
}

#[test]
fn proxy_only_face_list_without_provenance_is_refused_with_no_plan() {
    // Service reply returns 3 Surface faces without exact-face provenance (recipe_valid = false).
    // Must be refused with ProxyOnlyFaceResult, emit no plan, and leave pending intact.
    let mut session = session_at_service();
    let proxy_reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::FacesExploded {
            groups: vec![FaceGroupV1 {
                source_id: OBJ_CYL,
                source_layer: LAYER_A,
                faces: vec![
                    exact_face(
                        b"PROXY:tri_1",
                        ExactAuthorityV1::OcctMasterWithRecipe,
                        false,
                    ),
                    exact_face(
                        b"PROXY:tri_2",
                        ExactAuthorityV1::OcctMasterWithRecipe,
                        false,
                    ),
                    exact_face(
                        b"PROXY:tri_3",
                        ExactAuthorityV1::OcctMasterWithRecipe,
                        false,
                    ),
                ],
            }],
            already_single_ids: Vec::new(),
        },
    };
    let err = session.feed(reply_event(41, 3, proxy_reply)).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::ProxyOnlyFaceResult);
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));
    assert_eq!(session.next_request_id(), 3);
    assert!(!session.is_complete());

    // Corrected exact reply succeeds once.
    let step = session.feed(cylinder_reply(41, 3, 1)).unwrap();
    let plan = ready_plan(step);
    assert_eq!(plan.validate(), Ok(()));

    // Input operand marked DisplayProxyOnly is refused terminally on ConfirmSelection with no plan.
    let proxy_operand = SurfaceOperandFactV1 {
        operand: operand(OBJ_PROXY, 2),
        layer_id: LAYER_A,
        face_count: 6,
        kind: OperandObjectKindV1::Polysurface,
        authority: SurfaceAuthorityV1::DisplayProxyOnly,
    };
    let (mut session, step) = Session::begin(input(41, vec![proxy_operand])).unwrap();
    let (prompt, diagnostic, _) = await_input(&step);
    assert_eq!(prompt, FamilyPromptV1::SelectObjectsToExplode);
    assert_eq!(diagnostic.unwrap().code, ErrorCodeV1::ProxyOnlyFaceResult);

    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    match step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::ProxyOnlyFaceResult);
        }
        other => panic!("expected terminal Refused(ProxyOnlyFaceResult), got {other:?}"),
    }
    assert!(session.pending_service().is_none());
    assert!(session.is_complete());
}

#[test]
fn excluded_object_kinds_refuse_and_recover_via_selection_retry() {
    for (id, kind) in [
        (OBJ_CURVE, OperandObjectKindV1::Curve),
        (OBJ_BLOCK, OperandObjectKindV1::Block),
        (OBJ_MESH, OperandObjectKindV1::Mesh),
    ] {
        let bad = exact_surface_fact(id, 1, LAYER_A, 2, kind);
        let (mut session, step) = Session::begin(input(41, vec![bad])).unwrap();
        let (prompt, diagnostic, _) = await_input(&step);
        assert_eq!(prompt, FamilyPromptV1::SelectObjectsToExplode);
        let diag = diagnostic.expect("excluded object diagnostic");
        assert_eq!(diag.code, ErrorCodeV1::UnsupportedObjectKind);
        assert!(diag.retryable);

        let step = session
            .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
            .unwrap();
        match step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.code, ErrorCodeV1::UnsupportedObjectKind);
                assert!(!error.retryable);
            }
            other => panic!("expected Refused(UnsupportedObjectKind), got {other:?}"),
        }
        assert!(session.is_complete());
    }

    // Retry path: start with a Curve, replace via SurfaceSelection with an exact cylinder.
    let curve = exact_surface_fact(OBJ_CURVE, 1, LAYER_A, 2, OperandObjectKindV1::Curve);
    let (mut session, step) = Session::begin(input(41, vec![curve])).unwrap();
    let (_, diagnostic, _) = await_input(&step);
    assert_eq!(diagnostic.unwrap().code, ErrorCodeV1::UnsupportedObjectKind);

    let cyl = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Solid);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::SurfaceSelection(vec![cyl])))
        .unwrap();
    let (prompt, diagnostic, _) = await_input(&step);
    assert_eq!(prompt, FamilyPromptV1::ConfirmSurfaceSelection);
    assert_eq!(diagnostic, None);

    let step = session
        .feed(parsed(41, 3, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
    let step = session.feed(cylinder_reply(41, 4, 1)).unwrap();
    let plan = ready_plan(step);
    assert_eq!(plan.consume_ids, vec![OBJ_CYL]);
}

#[test]
fn begin_rejects_version_two_bad_identity_stale_revision_and_nonfinite() {
    let cyl = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Solid);

    let mut bad = input(41, vec![cyl.clone()]);
    bad.schema_version = 2;
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    assert_eq!(
        Session::begin(input(0, vec![cyl.clone()]))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad = input(41, vec![cyl.clone()]);
    bad.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad = input(41, vec![cyl.clone()]);
    bad.correlation.request_id = 0;
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad = input(41, vec![cyl.clone()]);
    bad.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let mut bad = input(41, vec![cyl.clone()]);
    bad.frame.as_mut().unwrap().origin[0] = f64::NAN;
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut bad = input(41, vec![cyl.clone()]);
    bad.frame.as_mut().unwrap().z_axis[2] = f64::INFINITY;
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    // Mismatched revision between operands and family.operands.
    let mut bad = input(41, vec![cyl.clone()]);
    bad.operands = vec![operand(OBJ_CYL, 2)];
    assert_eq!(
        Session::begin(bad).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // Nil layer_id.
    let mut bad_layer = cyl.clone();
    bad_layer.layer_id = [0; 16];
    assert_eq!(
        Session::begin(input(41, vec![bad_layer])).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Duplicate operand.
    assert_eq!(
        Session::begin(input(41, vec![cyl.clone(), cyl]))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    // CurveFrameFactsV1 non-finite check.
    let curve_facts = CurveFrameFactsV1 {
        curve: operand(OBJ_CURVE, 1),
        point: [0.0, f64::NAN, 0.0],
        tangent: [1.0, 0.0, 0.0],
    };
    assert_eq!(
        curve_facts.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
}

#[test]
fn malformed_events_leave_prior_state_and_watermark_unchanged() {
    let cyl = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Solid);
    let (mut session, _) = Session::begin(input(41, vec![cyl.clone()])).unwrap();

    // Schema version 2.
    let mut ev = parsed(41, 2, ParsedInputV1::ConfirmSelection);
    ev.schema_version = 2;
    assert_eq!(
        session.feed(ev).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Wrong session, wrong document, stale document revision.
    assert_eq!(
        session
            .feed(parsed(42, 2, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut ev = parsed(41, 2, ParsedInputV1::Cancel);
    ev.correlation.document_id = [18; 16];
    assert_eq!(
        session.feed(ev).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut ev = parsed(41, 2, ParsedInputV1::Cancel);
    ev.correlation.document_revision = 8;
    assert_eq!(
        session.feed(ev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // Duplicate and out-of-order request IDs.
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

    // Oversized text field (> 16,384 bytes) and non-finite scalar/point.
    assert_eq!(
        session
            .feed(parsed(
                41,
                2,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1 + 1))
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(
        session
            .feed(parsed(41, 2, ParsedInputV1::Scalar(f64::INFINITY)))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        session
            .feed(parsed(41, 2, ParsedInputV1::Point([0.0, f64::NAN, 0.0])))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );

    // Stale operand revision in SurfaceSelection.
    let stale_cyl = exact_surface_fact(OBJ_CYL, 99, LAYER_A, 3, OperandObjectKindV1::Solid);
    assert_eq!(
        session
            .feed(parsed(
                41,
                2,
                ParsedInputV1::SurfaceSelection(vec![stale_cyl])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    // Exact prior state and watermark preserved.
    assert_eq!(session.next_request_id(), 2);
    assert_eq!(session.operands(), &[cyl]);
    assert!(!session.is_complete());

    // Exact text bound (16,384 bytes) is admitted as a retryable diagnostic (no state loss).
    let step = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES_V1)),
        ))
        .unwrap();
    let (_, diag, _) = await_input(&step);
    assert_eq!(diag.unwrap().code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(session.next_request_id(), 3);

    // Corrected ConfirmSelection at next request ID proceeds normally.
    let step = session
        .feed(parsed(41, 3, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
}

#[test]
fn unsolicited_reply_returns_unexpected_service_without_advancement() {
    let cyl = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Solid);
    let (mut session, _) = Session::begin(input(41, vec![cyl])).unwrap();
    assert_eq!(
        session.feed(cylinder_reply(41, 2, 1)).unwrap_err().code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session.next_request_id(), 2);
    assert!(!session.is_complete());

    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
}

#[test]
fn pending_service_reply_controls_reject_bad_replies_and_succeed_once() {
    let mut session = session_at_service();

    // ServiceReply schema_version = 2.
    let mut ev = cylinder_reply(41, 3, 1);
    if let EventValueV1::ServiceReply(r) = &mut ev.value {
        r.schema_version = 2;
    }
    assert_eq!(
        session.feed(ev).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Wrong service_request_id (Q=99).
    assert_eq!(
        session.feed(cylinder_reply(41, 3, 99)).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    // Wrong session in outer correlation vs inner ServiceCorrelationV1.
    assert_eq!(
        session.feed(cylinder_reply(42, 3, 1)).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut bad_inner = ServiceReplyV1 {
        schema_version: 1,
        correlation: ServiceCorrelationV1 {
            session_id: 77,
            ..service_corr(41, 1)
        },
        result: FamilyServiceResultV1::FacesExploded {
            groups: Vec::new(),
            already_single_ids: vec![OBJ_CYL],
        },
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, bad_inner.clone()))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Stale base_revision.
    bad_inner.correlation = ServiceCorrelationV1 {
        base_revision: 6,
        ..service_corr(41, 1)
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, bad_inner.clone()))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    // Wrong service kind (UnexpectedKindControl).
    bad_inner.correlation = ServiceCorrelationV1 {
        kind: FamilyServiceKindV1::UnexpectedKindControl,
        ..service_corr(41, 1)
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, bad_inner))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Wrong source_layer in reply (LAYER_B instead of LAYER_A).
    let wrong_layer = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::FacesExploded {
            groups: vec![FaceGroupV1 {
                source_id: OBJ_CYL,
                source_layer: LAYER_B,
                faces: vec![
                    exact_face(b"F1", ExactAuthorityV1::ExactPlanarWithRecipe, true),
                    exact_face(b"F2", ExactAuthorityV1::ExactPlanarWithRecipe, true),
                ],
            }],
            already_single_ids: Vec::new(),
        },
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, wrong_layer))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Wrong face geometry_kind (Curve instead of Surface).
    let wrong_geom = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::FacesExploded {
            groups: vec![FaceGroupV1 {
                source_id: OBJ_CYL,
                source_layer: LAYER_A,
                faces: vec![
                    ExactRefV1 {
                        token: b"C1".to_vec(),
                        geometry_kind: GeometryKindV1::Curve,
                        authority: ExactAuthorityV1::ExactNurbsWithRecipe,
                        recipe_valid: true,
                    },
                    exact_face(b"F2", ExactAuthorityV1::ExactPlanarWithRecipe, true),
                ],
            }],
            already_single_ids: Vec::new(),
        },
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, wrong_geom))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Parsed input while awaiting service is rejected.
    assert_eq!(
        session
            .feed(parsed(41, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );

    // Pending request and watermark survived every rejected reply.
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));
    assert_eq!(session.next_request_id(), 3);

    // Corrected reply succeeds once; duplicate cannot emit a second plan.
    let step = session.feed(cylinder_reply(41, 3, 1)).unwrap();
    let _ = ready_plan(step);
    assert_eq!(
        session.feed(cylinder_reply(41, 4, 1)).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn named_refusal_cancellation_and_empty_selection_paths() {
    let mut session = session_at_service();
    let refusal = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: 1,
                code: ErrorCodeV1::UnsupportedRoute,
                correlation: Some(corr(41, 3)),
                field: FamilyFieldV1::ServiceReply,
                diagnostic: "explode_brep failed: invalid master brep".to_owned(),
                retryable: false,
            },
        }),
    };
    let step = session.feed(reply_event(41, 3, refusal)).unwrap();
    match step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::ExactExplodeRefused);
            assert_eq!(error.diagnostic, "explode_brep failed: invalid master brep");
        }
        other => panic!("expected terminal Refused, got {other:?}"),
    }
    assert_eq!(
        session.feed(cylinder_reply(41, 4, 1)).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );

    // Explicit Cancel closes session.
    let cyl = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Solid);
    let (mut session, _) = Session::begin(input(41, vec![cyl])).unwrap();
    let step = session.feed(parsed(41, 2, ParsedInputV1::Cancel)).unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert_eq!(
        session
            .feed(parsed(41, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // Empty selection: Enter cancels; ConfirmSelection emits NoChange.
    let (mut s_enter, _) = Session::begin(input(41, Vec::new())).unwrap();
    let step = s_enter.feed(parsed(41, 2, ParsedInputV1::Enter)).unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
    assert!(s_enter.is_complete());

    let (mut s_confirm, _) = Session::begin(input(41, Vec::new())).unwrap();
    let step = s_confirm
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::EmptySelectionConfirmed
        }
    ));
    assert!(s_confirm.is_complete());
}

#[test]
fn two_independent_sessions_do_not_share_state() {
    let cyl_a = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Solid);
    let cyl_b = exact_surface_fact(OBJ_SINGLE, 5, LAYER_B, 4, OperandObjectKindV1::Polysurface);
    let (mut a, _) = Session::begin(input(41, vec![cyl_a.clone()])).unwrap();
    let (mut b, _) = Session::begin(input(42, vec![cyl_b.clone()])).unwrap();

    let step_a = a
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step_a.outcome, StepOutcomeV1::AwaitService { .. }));
    assert_eq!(b.next_request_id(), 2);
    assert_eq!(b.operands(), &[cyl_b]);
    assert!(b.pending_service().is_none());

    let step_b = b.feed(parsed(42, 2, ParsedInputV1::Cancel)).unwrap();
    assert!(matches!(step_b.outcome, StepOutcomeV1::Cancelled));
    assert!(b.is_complete());
    assert!(!a.is_complete());

    let step_a = a.feed(cylinder_reply(41, 3, 1)).unwrap();
    let plan_a = ready_plan(step_a);
    assert_eq!(plan_a.consume_ids, vec![OBJ_CYL]);
    assert_eq!(
        b.feed(parsed(42, 3, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn resource_bounds_exact_admission_and_bound_plus_one_rejection() {
    // 1) Record bound at begin: 65,536 operands admitted, 65,537 rejected.
    let make_facts = |n: usize| -> Vec<SurfaceOperandFactV1> {
        (0..n)
            .map(|i| {
                let mut id = [0u8; 16];
                id[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
                exact_surface_fact(id, 1, LAYER_A, 2, OperandObjectKindV1::Polysurface)
            })
            .collect()
    };
    let mut inp = input(41, make_facts(MAX_TOTAL_RECORDS_V1));
    inp.operands = Vec::new();
    let (mut session, _) = Session::begin(inp).unwrap();
    assert!(matches!(
        session
            .feed(parsed(41, 2, ParsedInputV1::Cancel))
            .unwrap()
            .outcome,
        StepOutcomeV1::Cancelled
    ));

    let mut inp_over = input(41, make_facts(MAX_TOTAL_RECORDS_V1 + 1));
    inp_over.operands = Vec::new();
    assert_eq!(
        Session::begin(inp_over).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // 2) Projected plan budget at ConfirmSelection and reply budget:
    // 1 expected_operand + 1 consume_id + 1 face_group + 65,533 faces = 65,536.
    // Requesting 65,534 faces is rejected before dispatch so the session stays
    // live for revision via SurfaceSelection.
    let over_fact = exact_surface_fact(
        OBJ_CYL,
        3,
        LAYER_A,
        65_534,
        OperandObjectKindV1::Polysurface,
    );
    let (mut session, _) = Session::begin(input(41, vec![over_fact])).unwrap();
    assert_eq!(
        session
            .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert!(session.pending_service().is_none());
    assert_eq!(session.next_request_id(), 2);

    let exact_fact = exact_surface_fact(
        OBJ_CYL,
        3,
        LAYER_A,
        65_533,
        OperandObjectKindV1::Polysurface,
    );
    let _ = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::SurfaceSelection(vec![exact_fact]),
        ))
        .unwrap();
    let step = session
        .feed(parsed(41, 3, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));

    let exact_faces = vec![exact_face(b"F", ExactAuthorityV1::ExactPlanarWithRecipe, true); 65_533];
    let exact_reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::FacesExploded {
            groups: vec![FaceGroupV1 {
                source_id: OBJ_CYL,
                source_layer: LAYER_A,
                faces: exact_faces,
            }],
            already_single_ids: Vec::new(),
        },
    };
    let plan = ready_plan(session.feed(reply_event(41, 4, exact_reply)).unwrap());
    assert_eq!(plan.validate(), Ok(()));

    // 3) Aggregate payload bound: 33,554,432 bytes admitted; 33,554,433 rejected.
    let mut session = session_at_service();
    let half = MAX_PAYLOAD_BYTES_V1 / 2;
    let payload_over = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::FacesExploded {
            groups: vec![FaceGroupV1 {
                source_id: OBJ_CYL,
                source_layer: LAYER_A,
                faces: vec![
                    exact_face(
                        &vec![b'A'; half],
                        ExactAuthorityV1::ExactPlanarWithRecipe,
                        true,
                    ),
                    exact_face(
                        &vec![b'B'; half],
                        ExactAuthorityV1::ExactPlanarWithRecipe,
                        true,
                    ),
                    exact_face(b"C", ExactAuthorityV1::OcctMasterWithRecipe, true),
                ],
            }],
            already_single_ids: Vec::new(),
        },
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, payload_over))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));

    let payload_exact = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::FacesExploded {
            groups: vec![FaceGroupV1 {
                source_id: OBJ_CYL,
                source_layer: LAYER_A,
                faces: vec![
                    exact_face(
                        &vec![b'A'; half],
                        ExactAuthorityV1::ExactPlanarWithRecipe,
                        true,
                    ),
                    exact_face(
                        &vec![b'B'; half - 1],
                        ExactAuthorityV1::ExactPlanarWithRecipe,
                        true,
                    ),
                    exact_face(b"C", ExactAuthorityV1::OcctMasterWithRecipe, true),
                ],
            }],
            already_single_ids: Vec::new(),
        },
    };
    let plan = ready_plan(session.feed(reply_event(41, 3, payload_exact)).unwrap());
    assert_eq!(plan.validate(), Ok(()));
}

#[test]
fn plan_validate_rejects_structural_and_provenance_tampering() {
    let mut session = session_at_service();
    let plan = ready_plan(session.feed(cylinder_reply(41, 3, 1)).unwrap());

    // Tampered consume_ids (empty or including extra id).
    let mut bad = plan.clone();
    bad.consume_ids.clear();
    assert_eq!(
        bad.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Tampered history_intent.
    let mut bad = plan.clone();
    bad.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        bad.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Tampered face recipe_valid -> ProxyOnlyFaceResult.
    let mut bad = plan.clone();
    let FamilyPlanV1::SurfaceExplode { face_groups, .. } = &mut bad.family;
    face_groups[0].faces[0].recipe_valid = false;
    assert_eq!(
        bad.validate().unwrap_err().code,
        ErrorCodeV1::ProxyOnlyFaceResult
    );

    // Tampered source_layer to nil.
    let mut bad = plan.clone();
    let FamilyPlanV1::SurfaceExplode { face_groups, .. } = &mut bad.family;
    face_groups[0].source_layer = [0; 16];
    assert_eq!(
        bad.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Tampered empty face_groups.
    let mut bad = plan.clone();
    let FamilyPlanV1::SurfaceExplode { face_groups, .. } = &mut bad.family;
    face_groups.clear();
    assert_eq!(
        bad.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Tampered consume_ids containing an already_single_id.
    let mut bad = plan;
    bad.expected_operands.push(operand(OBJ_SINGLE, 1));
    bad.consume_ids.push(OBJ_SINGLE);
    let FamilyPlanV1::SurfaceExplode {
        already_single_ids, ..
    } = &mut bad.family;
    already_single_ids.push(OBJ_SINGLE);
    assert_eq!(
        bad.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn single_face_result_group_is_rejected_and_not_reported_as_exploded() {
    let mut session = session_at_service();
    let single_face_reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::FacesExploded {
            groups: vec![FaceGroupV1 {
                source_id: OBJ_CYL,
                source_layer: LAYER_A,
                faces: vec![exact_face(
                    b"CYLINDER:single",
                    ExactAuthorityV1::OcctMasterWithRecipe,
                    true,
                )],
            }],
            already_single_ids: Vec::new(),
        },
    };
    let err = session
        .feed(reply_event(41, 3, single_face_reply))
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(err.field, FamilyFieldV1::FaceResult);
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));
    assert!(!session.is_complete());

    let plan = ready_plan(session.feed(cylinder_reply(41, 3, 1)).unwrap());

    // Direct PlanV1::validate check: a single-face result group must not be admitted as exploded.
    let mut single_face_plan = plan.clone();
    let FamilyPlanV1::SurfaceExplode { face_groups, .. } = &mut single_face_plan.family;
    face_groups[0].faces.truncate(1);
    let err = single_face_plan.validate().unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(err.field, FamilyFieldV1::FaceResult);

    // Zero-face result group is likewise rejected.
    let mut empty_face_plan = plan;
    let FamilyPlanV1::SurfaceExplode { face_groups, .. } = &mut empty_face_plan.family;
    face_groups[0].faces.clear();
    let err = empty_face_plan.validate().unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(err.field, FamilyFieldV1::FaceResult);
}

#[test]
fn select_subset_oversized_refusal_and_output_instance_limit_controls() {
    let cyl = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Solid);
    let single = exact_surface_fact(OBJ_SINGLE, 4, LAYER_B, 1, OperandObjectKindV1::Surface);
    let (mut session, _) = Session::begin(input(41, vec![cyl.clone(), single])).unwrap();

    // Select with stale revision is rejected leaving operands and watermark intact.
    assert_eq!(
        session
            .feed(parsed(
                41,
                2,
                ParsedInputV1::Select(vec![operand(OBJ_CYL, 99)])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session.operands().len(), 2);
    assert_eq!(session.next_request_id(), 2);

    // Valid Select narrows to OBJ_CYL only.
    let step = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Select(vec![operand(OBJ_CYL, 3)]),
        ))
        .unwrap();
    let (prompt, diag, _) = await_input(&step);
    assert_eq!(prompt, FamilyPromptV1::ConfirmSurfaceSelection);
    assert_eq!(diag, None);
    assert_eq!(session.operands(), &[cyl]);

    let step = session
        .feed(parsed(41, 3, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));

    // NamedRefusal exceeding MAX_TEXT_BYTES_V1 (16,385 bytes) is rejected before use.
    let oversized_refusal = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: 1,
                code: ErrorCodeV1::UnsupportedRoute,
                correlation: Some(corr(41, 4)),
                field: FamilyFieldV1::ServiceReply,
                diagnostic: "e".repeat(MAX_TEXT_BYTES_V1 + 1),
                retryable: false,
            },
        }),
    };
    assert_eq!(
        session
            .feed(reply_event(41, 4, oversized_refusal))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));

    // Output instance bound MAX_OUTPUT_INSTANCES_V1 + 1 (65,537 faces) is rejected.
    let too_many_faces = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::FacesExploded {
            groups: vec![FaceGroupV1 {
                source_id: OBJ_CYL,
                source_layer: LAYER_A,
                faces: vec![
                    exact_face(b"F", ExactAuthorityV1::ExactPlanarWithRecipe, true);
                    MAX_OUTPUT_INSTANCES_V1 + 1
                ],
            }],
            already_single_ids: Vec::new(),
        },
    };
    assert_eq!(
        session
            .feed(reply_event(41, 4, too_many_faces))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    let plan = ready_plan(session.feed(cylinder_reply(41, 4, 1)).unwrap());
    assert_eq!(plan.validate(), Ok(()));
}

#[test]
fn incomplete_face_group_component_pick_and_post_begin_snapshot_pinning_controls() {
    // 1) Incomplete face group (2 faces for a 3-face cylinder) is refused before consume_ids.
    let mut session = session_at_service();
    let incomplete_reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(41, 1),
        result: FamilyServiceResultV1::FacesExploded {
            groups: vec![FaceGroupV1 {
                source_id: OBJ_CYL,
                source_layer: LAYER_A,
                faces: vec![
                    exact_face(
                        b"PLANE:cap_bottom",
                        ExactAuthorityV1::ExactPlanarWithRecipe,
                        true,
                    ),
                    exact_face(
                        b"PLANE:cap_top",
                        ExactAuthorityV1::ExactPlanarWithRecipe,
                        true,
                    ),
                ],
            }],
            already_single_ids: Vec::new(),
        },
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, incomplete_reply))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));
    let plan = ready_plan(session.feed(cylinder_reply(41, 3, 1)).unwrap());
    assert_eq!(plan.consume_ids, vec![OBJ_CYL]);

    // 2) Sub-object face component pick cannot explode and consume the parent cylinder.
    let face_pick = SurfaceOperandFactV1 {
        operand: OperandRefV1 {
            object_id: OBJ_CYL,
            revision: 3,
            component: Some(ComponentRefV1 {
                owner_id: OBJ_CYL,
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: 3,
            }),
        },
        layer_id: LAYER_A,
        face_count: 3,
        kind: OperandObjectKindV1::Solid,
        authority: SurfaceAuthorityV1::Exact {
            authority: ExactAuthorityV1::OcctMasterWithRecipe,
            recipe_valid: true,
        },
    };
    let (mut session, step) = Session::begin(input(41, vec![face_pick])).unwrap();
    let (_, diag, _) = await_input(&step);
    assert_eq!(diag.unwrap().code, ErrorCodeV1::UnsupportedRoute);
    let step = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    match step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
        }
        other => panic!("expected terminal Refused for component pick, got {other:?}"),
    }

    // 3) Object introduced post-begin in SurfaceSelection pins its revision against stale downgrade.
    let cyl_a = exact_surface_fact(OBJ_CYL, 3, LAYER_A, 3, OperandObjectKindV1::Solid);
    let obj_b_v4 = exact_surface_fact(OBJ_SINGLE, 4, LAYER_B, 2, OperandObjectKindV1::Polysurface);
    let obj_b_v3 = exact_surface_fact(OBJ_SINGLE, 3, LAYER_B, 2, OperandObjectKindV1::Polysurface);
    let (mut session, _) = Session::begin(input(41, vec![cyl_a])).unwrap();
    let _ = session
        .feed(parsed(
            41,
            2,
            ParsedInputV1::SurfaceSelection(vec![obj_b_v4]),
        ))
        .unwrap();
    let err = session
        .feed(parsed(
            41,
            3,
            ParsedInputV1::SurfaceSelection(vec![obj_b_v3]),
        ))
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);
    assert_eq!(err.validate(), Ok(()));

    // 4) Errors from invalid identity inputs carry valid (None) correlation so validate() passes.
    let bad_doc_err = Session::begin(InputV1 {
        schema_version: 1,
        correlation: CorrelationV1 {
            session_id: 41,
            request_id: 1,
            document_id: [0; 16],
            document_revision: 7,
        },
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeOperationV1::ExplodeSurfaces,
            operands: Vec::new(),
        },
    })
    .unwrap_err();
    assert_eq!(bad_doc_err.code, ErrorCodeV1::InvalidIdentity);
    assert_eq!(bad_doc_err.correlation, None);
    assert_eq!(bad_doc_err.validate(), Ok(()));
}
