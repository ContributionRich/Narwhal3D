//! Literal-witness and V1-contract integration tests for
//! `other_commands::cap::v1` (#719).
//!
//! Expected values below are DERIVED controls from the issue contract and the
//! measured Python source (`narwhal3d/solid_commands.py` `CapCmd`,
//! `narwhal3d/bridge.py` `cap_planar_holes_occt`), asserted directly against
//! the callable Rust session.

use narwhal_command_core::other_commands::cap::v1::*;

const DOC: [u8; 16] = [17; 16];
const REV: u64 = 7;

const ID_A: [u8; 16] = [1; 16];
const ID_B: [u8; 16] = [2; 16];
const ID_C: [u8; 16] = [3; 16];
const ID_D: [u8; 16] = [4; 16];

fn id_from_u32(n: u32) -> [u8; 16] {
    let mut out = [0u8; 16];
    let bytes = (n + 1).to_le_bytes();
    out[..4].copy_from_slice(&bytes);
    out[15] = 0xA5;
    out
}

fn corr(session_id: u64, request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: REV,
    }
}

fn operand(id: [u8; 16], revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id,
        revision,
        component: None,
    }
}

fn exact_open_poly(token: &[u8]) -> ExactRefV1 {
    ExactRefV1 {
        token: token.to_vec(),
        geometry_kind: GeometryKindV1::Polysurface,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    }
}

fn exact_capped_solid(token: &[u8]) -> ExactRefV1 {
    ExactRefV1 {
        token: token.to_vec(),
        geometry_kind: GeometryKindV1::Solid,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    }
}

fn closed_operand(id: [u8; 16], revision: u64) -> CapOperandV1 {
    CapOperandV1 {
        operand: operand(id, revision),
        kind: CapObjectKindV1::Polysurface,
        already_closed: true,
        authority: Some(exact_capped_solid(b"CLOSED_SOLID")),
    }
}

fn open_cappable_operand(id: [u8; 16], revision: u64, token: &[u8]) -> CapOperandV1 {
    CapOperandV1 {
        operand: operand(id, revision),
        kind: CapObjectKindV1::Polysurface,
        already_closed: false,
        authority: Some(exact_open_poly(token)),
    }
}

fn mesh_operand(id: [u8; 16], revision: u64) -> CapOperandV1 {
    CapOperandV1 {
        operand: operand(id, revision),
        kind: CapObjectKindV1::Mesh,
        already_closed: false,
        authority: None,
    }
}

fn curve_operand(id: [u8; 16], revision: u64) -> CapOperandV1 {
    CapOperandV1 {
        operand: operand(id, revision),
        kind: CapObjectKindV1::Curve,
        already_closed: false,
        authority: None,
    }
}

fn input_with(session_id: u64, ops: Vec<CapOperandV1>) -> InputV1 {
    let operands = ops.iter().map(|o| o.operand).collect();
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
            operation: OperationV1::Cap,
            operands: ops,
            absolute_tolerance: DEFAULT_CAP_TOLERANCE_V1,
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
        base_revision: REV,
        kind: FamilyServiceKindV1::CapExactOpenings,
    }
}

fn reply_event(
    session_id: u64,
    request_id: u64,
    sc: ServiceCorrelationV1,
    result: FamilyServiceResultV1,
) -> EventV1 {
    EventV1 {
        schema_version: 1,
        correlation: corr(session_id, request_id),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: sc,
            result,
        }),
    }
}

fn ready_plan(step: StepV1) -> PlanV1 {
    match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn witness_closed_a_open_b_mesh_c_replaces_only_b_in_place() {
    let comp_b = ComponentRefV1 {
        owner_id: ID_B,
        kind: ComponentKindV1::Face,
        occurrence: 2,
        revision: 11,
    };
    let op_a = closed_operand(ID_A, 3);
    let mut op_b = open_cappable_operand(ID_B, 5, b"B_OPEN");
    op_b.operand.component = Some(comp_b);
    let op_c = mesh_operand(ID_C, 9);

    let (mut session, step1) =
        Session::begin(input_with(41, vec![op_a, op_b.clone(), op_c])).unwrap();
    assert_eq!(step1.schema_version, 1);
    assert_eq!(step1.correlation, corr(41, 1));
    assert_eq!(step1.validate(), Ok(()));
    match &step1.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert_eq!(*prompt, FamilyPromptV1::ConfirmObjectSelection);
            assert_eq!(prompt.text(), "Select objects to cap:");
            assert_eq!(*diagnostic, None);
            assert!(actions.contains(&ActionV1::ConfirmSelection));
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }

    let step2 = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert_eq!(step2.schema_version, 1);
    assert_eq!(step2.validate(), Ok(()));
    let req = match &step2.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(req.schema_version, 1);
    assert_eq!(req.correlation, service_corr(41, 1));
    match &req.request {
        FamilyServiceRequestV1::CapExactOpenings {
            operands,
            absolute_tolerance,
        } => {
            assert_eq!(operands.len(), 1);
            assert_eq!(operands[0], op_b);
            assert_eq!(*absolute_tolerance, DEFAULT_CAP_TOLERANCE_V1);
        }
    }

    let capped_b = exact_capped_solid(b"B_CAPPED_EXACT");
    let step3 = session
        .feed(reply_event(
            41,
            3,
            service_corr(41, 1),
            FamilyServiceResultV1::CapOutcomes {
                items: vec![CapOutcomeV1::Capped {
                    id: ID_B,
                    result: capped_b.clone(),
                    airtight: true,
                }],
            },
        ))
        .unwrap();
    assert_eq!(step3.schema_version, 1);
    assert_eq!(step3.validate(), Ok(()));
    let plan = ready_plan(step3);
    assert_eq!(plan.schema_version, 1);
    assert_eq!(plan.correlation, corr(41, 3));
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(plan.expected_operands, vec![op_b.operand]);
    match &plan.family {
        FamilyPlanV1::Cap {
            replacements,
            closed_ids,
            refusals,
        } => {
            assert_eq!(
                replacements,
                &vec![InPlaceExactReplacementV1 {
                    object_id: ID_B,
                    revision: 5,
                    component: Some(comp_b),
                    result: capped_b,
                    airtight: true,
                }]
            );
            assert_eq!(closed_ids, &vec![ID_A]);
            assert_eq!(
                refusals,
                &vec![CapRefusalV1 {
                    object_id: ID_C,
                    revision: 9,
                    code: ErrorCodeV1::MeshCapUnsupported,
                    reason: MSG_MESH_CAP_UNSUPPORTED.to_owned(),
                }]
            );
        }
    }
    assert_eq!(plan.validate(), Ok(()));
    assert!(session.is_complete());

    // Tampered plan version 2 fails PlanV1::validate with UnsupportedVersion.
    let mut bad_ver = plan.clone();
    bad_ver.schema_version = 2;
    assert_eq!(
        bad_ver.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Tampered non-airtight replacement fails PlanV1::validate with NonAirtightCap.
    let mut bad_air = plan.clone();
    let FamilyPlanV1::Cap { replacements, .. } = &mut bad_air.family;
    replacements[0].airtight = false;
    assert_eq!(
        bad_air.validate().unwrap_err().code,
        ErrorCodeV1::NonAirtightCap
    );

    // Tampered non-empty consume_ids fails PlanV1::validate.
    let mut bad_consume = plan.clone();
    bad_consume.consume_ids.push(ID_B);
    assert_eq!(
        bad_consume.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Tampered non-solid/planar authority replacement fails PlanV1::validate.
    let mut bad_auth = plan.clone();
    let FamilyPlanV1::Cap { replacements, .. } = &mut bad_auth.family;
    replacements[0].result.authority = ExactAuthorityV1::ExactPlanarWithRecipe;
    assert_eq!(
        bad_auth.validate().unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
}

#[test]
fn non_airtight_exact_cap_with_nonnull_token_produces_no_replacement() {
    let op_b = open_cappable_operand(ID_B, 5, b"B_OPEN");
    let (mut session, _) = Session::begin(input_with(41, vec![op_b])).unwrap();
    session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();

    // Non-null, recipe-valid Solid token, but airtight = false -> NO replacement!
    let step = session
        .feed(reply_event(
            41,
            3,
            service_corr(41, 1),
            FamilyServiceResultV1::CapOutcomes {
                items: vec![CapOutcomeV1::Capped {
                    id: ID_B,
                    result: exact_capped_solid(b"B_NON_AIRTIGHT_TOKEN"),
                    airtight: false,
                }],
            },
        ))
        .unwrap();

    assert_eq!(step.schema_version, 1);
    assert_eq!(step.validate(), Ok(()));
    match &step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(*terminal);
            assert_eq!(error.code, ErrorCodeV1::NonAirtightCap);
            assert!(error.diagnostic.contains(MSG_RESULT_NOT_CLOSED));
        }
        other => panic!("expected Refused for non-airtight result, got {other:?}"),
    }
    assert!(session.is_complete());
}

#[test]
fn batch_with_airtight_and_non_airtight_replaces_only_airtight() {
    let op_b = open_cappable_operand(ID_B, 5, b"B_OPEN");
    let op_d = open_cappable_operand(ID_D, 8, b"D_OPEN");
    let (mut session, _) = Session::begin(input_with(41, vec![op_b.clone(), op_d])).unwrap();
    session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();

    let step = session
        .feed(reply_event(
            41,
            3,
            service_corr(41, 1),
            FamilyServiceResultV1::CapOutcomes {
                items: vec![
                    CapOutcomeV1::Capped {
                        id: ID_B,
                        result: exact_capped_solid(b"B_AIRTIGHT"),
                        airtight: true,
                    },
                    CapOutcomeV1::Capped {
                        id: ID_D,
                        result: exact_capped_solid(b"D_LEAKY_TOKEN"),
                        airtight: false,
                    },
                ],
            },
        ))
        .unwrap();

    let plan = ready_plan(step);
    assert_eq!(plan.expected_operands, vec![op_b.operand]);
    match &plan.family {
        FamilyPlanV1::Cap {
            replacements,
            closed_ids,
            refusals,
        } => {
            assert_eq!(replacements.len(), 1);
            assert_eq!(replacements[0].object_id, ID_B);
            assert!(closed_ids.is_empty());
            assert_eq!(
                refusals,
                &vec![CapRefusalV1 {
                    object_id: ID_D,
                    revision: 8,
                    code: ErrorCodeV1::NonAirtightCap,
                    reason: MSG_RESULT_NOT_CLOSED.to_owned(),
                }]
            );
        }
    }
    assert_eq!(plan.validate(), Ok(()));
}

#[test]
fn closed_only_and_empty_and_unsupported_kinds_behave_per_contract() {
    // All already closed -> NoChange with no service call and no plan.
    let (mut s_closed, _) = Session::begin(input_with(41, vec![closed_operand(ID_A, 1)])).unwrap();
    let step = s_closed
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert_eq!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::AllOperandsAlreadyClosed
        }
    );
    assert!(s_closed.is_complete());

    // Empty selection + Enter cancels (`cancel_on_empty_set`).
    let (mut s_empty_enter, step_e) = Session::begin(input_with(42, vec![])).unwrap();
    match &step_e.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(*prompt, FamilyPromptV1::SelectObjectsToCap);
        }
        other => panic!("expected SelectObjectsToCap, got {other:?}"),
    }
    let step_cancel = s_empty_enter
        .feed(parsed(42, 2, ParsedInputV1::Enter))
        .unwrap();
    assert_eq!(step_cancel.outcome, StepOutcomeV1::Cancelled);
    assert!(s_empty_enter.is_complete());

    // Empty selection + explicit ConfirmSelection -> NoChange.
    let (mut s_empty_conf, _) = Session::begin(input_with(43, vec![])).unwrap();
    let step_nc = s_empty_conf
        .feed(parsed(43, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert_eq!(
        step_nc.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::EmptySelectionConfirmed
        }
    );
    assert!(s_empty_conf.is_complete());

    // Curve operand alone -> terminal Refused with UnsupportedObjectKind.
    let (mut s_curve, _) = Session::begin(input_with(44, vec![curve_operand(ID_C, 2)])).unwrap();
    let step_curve = s_curve.feed(parsed(44, 2, ParsedInputV1::Enter)).unwrap();
    match &step_curve.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(*terminal);
            assert_eq!(error.code, ErrorCodeV1::UnsupportedObjectKind);
            assert!(error.diagnostic.contains(MSG_UNSUPPORTED_OBJECT_KIND));
        }
        other => panic!("expected Refused, got {other:?}"),
    }

    // Open Brep without exact authority -> per-object refusal alongside cappable B.
    let no_auth_d = CapOperandV1 {
        operand: operand(ID_D, 4),
        kind: CapObjectKindV1::Extrusion,
        already_closed: false,
        authority: None,
    };
    let op_b = open_cappable_operand(ID_B, 5, b"B_OPEN");
    let (mut s_mix, _) = Session::begin(input_with(45, vec![no_auth_d, op_b])).unwrap();
    let step_srv = s_mix
        .feed(parsed(45, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    match &step_srv.outcome {
        StepOutcomeV1::AwaitService { request } => {
            let FamilyServiceRequestV1::CapExactOpenings { operands, .. } = &request.request;
            assert_eq!(operands.len(), 1);
            assert_eq!(operands[0].operand.object_id, ID_B);
        }
        other => panic!("expected AwaitService, got {other:?}"),
    }
    let step_done = s_mix
        .feed(reply_event(
            45,
            3,
            service_corr(45, 1),
            FamilyServiceResultV1::CapOutcomes {
                items: vec![CapOutcomeV1::Capped {
                    id: ID_B,
                    result: exact_capped_solid(b"B_CAP"),
                    airtight: true,
                }],
            },
        ))
        .unwrap();
    let plan = ready_plan(step_done);
    match &plan.family {
        FamilyPlanV1::Cap { refusals, .. } => {
            assert_eq!(refusals.len(), 1);
            assert_eq!(refusals[0].object_id, ID_D);
            assert_eq!(refusals[0].code, ErrorCodeV1::ExactCapRefused);
            assert_eq!(refusals[0].reason, MSG_NO_EXACT_AUTHORITY);
        }
    }
}

#[test]
fn service_already_closed_and_per_object_refusal_and_named_refusal() {
    // Service reports A2 as AlreadyClosed and B as Refused in a mixed batch with B2 Capped.
    let op_a2 = open_cappable_operand(ID_A, 1, b"A2");
    let op_b = open_cappable_operand(ID_B, 2, b"B");
    let op_b2 = open_cappable_operand(ID_C, 3, b"C");
    let (mut s, _) = Session::begin(input_with(41, vec![op_a2, op_b, op_b2])).unwrap();
    s.feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let step = s
        .feed(reply_event(
            41,
            3,
            service_corr(41, 1),
            FamilyServiceResultV1::CapOutcomes {
                items: vec![
                    CapOutcomeV1::AlreadyClosed { id: ID_A },
                    CapOutcomeV1::Refused {
                        id: ID_B,
                        reason: "openings are not planar".to_owned(),
                    },
                    CapOutcomeV1::Capped {
                        id: ID_C,
                        result: exact_capped_solid(b"C_CAP"),
                        airtight: true,
                    },
                ],
            },
        ))
        .unwrap();
    let plan = ready_plan(step);
    match &plan.family {
        FamilyPlanV1::Cap {
            replacements,
            closed_ids,
            refusals,
        } => {
            assert_eq!(replacements.len(), 1);
            assert_eq!(replacements[0].object_id, ID_C);
            assert_eq!(closed_ids, &vec![ID_A]);
            assert_eq!(refusals.len(), 1);
            assert_eq!(refusals[0].object_id, ID_B);
            assert_eq!(refusals[0].code, ErrorCodeV1::ExactCapRefused);
            assert_eq!(refusals[0].reason, "openings are not planar");
        }
    }

    // NamedRefusal closes terminally with ExactCapRefused.
    let (mut s2, _) =
        Session::begin(input_with(42, vec![open_cappable_operand(ID_B, 2, b"B")])).unwrap();
    s2.feed(parsed(42, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let refused = s2
        .feed(reply_event(
            42,
            3,
            service_corr(42, 1),
            FamilyServiceResultV1::NamedRefusal(NamedRefusal {
                error: ErrorV1 {
                    schema_version: 1,
                    code: ErrorCodeV1::ExactCapRefused,
                    correlation: None,
                    field: FamilyFieldV1::ServiceReply,
                    diagnostic: "OCCT unavailable for exact Cap".to_owned(),
                    retryable: false,
                },
            }),
        ))
        .unwrap();
    match &refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(*terminal);
            assert_eq!(error.code, ErrorCodeV1::ExactCapRefused);
            assert_eq!(error.diagnostic, "OCCT unavailable for exact Cap");
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert!(s2.is_complete());
}

#[test]
fn two_independent_sessions_cancellation_retry_and_selection_replacement() {
    let (mut s1, _) =
        Session::begin(input_with(41, vec![open_cappable_operand(ID_A, 1, b"A")])).unwrap();
    let (mut s2, _) =
        Session::begin(input_with(42, vec![open_cappable_operand(ID_B, 2, b"B")])).unwrap();

    // Invalid retryable text input on s1 leaves selection intact and advances watermark.
    let retry_step = s1
        .feed(parsed(41, 2, ParsedInputV1::Text("BogusOption".to_owned())))
        .unwrap();
    match &retry_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert_eq!(*prompt, FamilyPromptV1::ConfirmObjectSelection);
            let err = diagnostic.as_ref().expect("retryable diagnostic");
            assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
            assert!(err.retryable);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }
    assert_eq!(s1.next_request_id(), 3);
    assert_eq!(s2.next_request_id(), 2);

    // Replace selection on s1 via ObjectSelection, but stale revision for ID_A is rejected.
    let mut stale_a = open_cappable_operand(ID_A, 99, b"A_STALE");
    stale_a.operand.revision = 99;
    let err_stale = s1
        .feed(parsed(41, 3, ParsedInputV1::ObjectSelection(vec![stale_a])))
        .unwrap_err();
    assert_eq!(err_stale.code, ErrorCodeV1::StaleRevision);
    assert_eq!(s1.next_request_id(), 3);
    assert_eq!(s1.operands()[0].operand.object_id, ID_A);

    // Valid ObjectSelection replacing selection with [ID_A(rev 1), ID_C(mesh)].
    let step_sel = s1
        .feed(parsed(
            41,
            3,
            ParsedInputV1::ObjectSelection(vec![
                open_cappable_operand(ID_A, 1, b"A"),
                mesh_operand(ID_C, 4),
            ]),
        ))
        .unwrap();
    assert!(matches!(step_sel.outcome, StepOutcomeV1::AwaitInput { .. }));
    assert_eq!(s1.next_request_id(), 4);

    // Cancel s2 while awaiting service; s1 remains completely unaffected.
    s2.feed(parsed(42, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let s2_cancel = s2.feed(parsed(42, 3, ParsedInputV1::Cancel)).unwrap();
    assert_eq!(s2_cancel.outcome, StepOutcomeV1::Cancelled);
    assert!(s2.is_complete());
    assert!(!s1.is_complete());

    // Confirm and complete s1.
    s1.feed(parsed(41, 4, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let s1_done = s1
        .feed(reply_event(
            41,
            5,
            service_corr(41, 1),
            FamilyServiceResultV1::CapOutcomes {
                items: vec![CapOutcomeV1::Capped {
                    id: ID_A,
                    result: exact_capped_solid(b"A_CAPPED"),
                    airtight: true,
                }],
            },
        ))
        .unwrap();
    let plan = ready_plan(s1_done);
    assert_eq!(plan.expected_operands, vec![operand(ID_A, 1)]);
}

#[test]
fn v1_contract_controls_versions_correlation_service_and_closed_session() {
    // 1. begin with schema_version=2 returns UnsupportedVersion and no Session.
    let mut bad_begin = input_with(41, vec![open_cappable_operand(ID_B, 1, b"B")]);
    bad_begin.schema_version = 2;
    assert_eq!(
        Session::begin(bad_begin).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Other begin rejections: request_id 0/2, zero session, nil doc, nonfinite/nonpositive tolerance, snapshot mismatch.
    let mut b_req0 = input_with(41, vec![]);
    b_req0.correlation.request_id = 0;
    assert_eq!(
        Session::begin(b_req0).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut b_req2 = input_with(41, vec![]);
    b_req2.correlation.request_id = 2;
    assert_eq!(
        Session::begin(b_req2).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );
    let mut b_sid0 = input_with(0, vec![]);
    b_sid0.correlation.session_id = 0;
    assert_eq!(
        Session::begin(b_sid0).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut b_nil_doc = input_with(41, vec![]);
    b_nil_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(b_nil_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut b_nan_tol = input_with(41, vec![]);
    b_nan_tol.family.absolute_tolerance = f64::NAN;
    assert_eq!(
        Session::begin(b_nan_tol).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
    let mut b_zero_tol = input_with(41, vec![]);
    b_zero_tol.family.absolute_tolerance = 0.0;
    assert_eq!(
        Session::begin(b_zero_tol).unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );
    let mut b_nan_frame = input_with(41, vec![]);
    if let Some(f) = &mut b_nan_frame.frame {
        f.origin[2] = f64::INFINITY;
    }
    assert_eq!(
        Session::begin(b_nan_frame).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
    let mut b_stale = input_with(41, vec![open_cappable_operand(ID_B, 1, b"B")]);
    b_stale.operands[0].revision = 999;
    assert_eq!(
        Session::begin(b_stale).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    // 2. Admitted live session S=41, D=[17;16], rev=7, begin req=1.
    let (mut session, step1) =
        Session::begin(input_with(41, vec![open_cappable_operand(ID_B, 5, b"B")])).unwrap();
    assert_eq!(step1.schema_version, 1);

    // Reject version 2, wrong session, wrong document, stale rev, duplicate/out-of-order request,
    // NaN point/scalar, oversized text, and unsolicited ServiceReply without advancing watermark.
    let mut ev_v2 = parsed(41, 2, ParsedInputV1::ConfirmSelection);
    ev_v2.schema_version = 2;
    assert_eq!(
        session.feed(ev_v2).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut ev_bad_sess = parsed(99, 2, ParsedInputV1::ConfirmSelection);
    ev_bad_sess.correlation.session_id = 99;
    assert_eq!(
        session.feed(ev_bad_sess).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut ev_bad_doc = parsed(41, 2, ParsedInputV1::ConfirmSelection);
    ev_bad_doc.correlation.document_id = [88; 16];
    assert_eq!(
        session.feed(ev_bad_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut ev_stale_rev = parsed(41, 2, ParsedInputV1::ConfirmSelection);
    ev_stale_rev.correlation.document_revision = 8;
    assert_eq!(
        session.feed(ev_stale_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    assert_eq!(
        session
            .feed(parsed(41, 1, ParsedInputV1::ConfirmSelection))
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        session
            .feed(parsed(41, 3, ParsedInputV1::ConfirmSelection))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(
        session
            .feed(parsed(41, 2, ParsedInputV1::Point([f64::NAN, 0.0, 0.0])))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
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
            .feed(parsed(
                41,
                2,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1 + 1))
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // Unsolicited service reply during AwaitInput returns UnexpectedService without advancement.
    let unsolicited = reply_event(
        41,
        2,
        service_corr(41, 1),
        FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: 1,
                code: ErrorCodeV1::ExactCapRefused,
                correlation: None,
                field: FamilyFieldV1::ServiceReply,
                diagnostic: "unsolicited".to_owned(),
                retryable: false,
            },
        }),
    );
    assert_eq!(
        session.feed(unsolicited).unwrap_err().code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session.next_request_id(), 2);

    // Corrected v1 event at request 2 still succeeds!
    let step2 = session
        .feed(parsed(41, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert!(matches!(step2.outcome, StepOutcomeV1::AwaitService { .. }));
    assert_eq!(session.next_request_id(), 3);

    // 3. Pending service Q=1: reply version 2, wrong Q/session/doc/revision/kind, wrong ID, bad exact result.
    let ok_items = FamilyServiceResultV1::CapOutcomes {
        items: vec![CapOutcomeV1::Capped {
            id: ID_B,
            result: exact_capped_solid(b"B_CAP"),
            airtight: true,
        }],
    };
    let bad_reply_v2 = EventV1 {
        schema_version: 1,
        correlation: corr(41, 3),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 2,
            correlation: service_corr(41, 1),
            result: ok_items.clone(),
        }),
    };
    assert_eq!(
        session.feed(bad_reply_v2).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut bad_q = service_corr(41, 2);
    assert_eq!(
        session
            .feed(reply_event(41, 3, bad_q, ok_items.clone()))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    bad_q = service_corr(99, 1);
    assert_eq!(
        session
            .feed(reply_event(41, 3, bad_q, ok_items.clone()))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    bad_q = ServiceCorrelationV1 {
        document_id: [22; 16],
        ..service_corr(41, 1)
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, bad_q, ok_items.clone()))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    bad_q = ServiceCorrelationV1 {
        base_revision: 8,
        ..service_corr(41, 1)
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, bad_q, ok_items.clone()))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    bad_q = ServiceCorrelationV1 {
        kind: FamilyServiceKindV1::UnexpectedKindControl,
        ..service_corr(41, 1)
    };
    assert_eq!(
        session
            .feed(reply_event(41, 3, bad_q, ok_items.clone()))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    // Output with wrong geometry kind (Curve) or invalid recipe is refused before use.
    assert_eq!(
        session
            .feed(reply_event(
                41,
                3,
                service_corr(41, 1),
                FamilyServiceResultV1::CapOutcomes {
                    items: vec![CapOutcomeV1::Capped {
                        id: ID_B,
                        result: ExactRefV1 {
                            token: b"BAD_CURVE".to_vec(),
                            geometry_kind: GeometryKindV1::Curve,
                            authority: ExactAuthorityV1::OcctMasterWithRecipe,
                            recipe_valid: true,
                        },
                        airtight: true,
                    }],
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session.next_request_id(), 3);
    assert_eq!(session.pending_service(), Some(&service_corr(41, 1)));

    // Corrected version-1 reply succeeds once.
    let step3 = session
        .feed(reply_event(41, 3, service_corr(41, 1), ok_items.clone()))
        .unwrap();
    let plan = ready_plan(step3);
    assert_eq!(plan.validate(), Ok(()));
    assert!(session.is_complete());

    // Duplicate / any further feed on closed session returns AlreadyComplete (checked first!).
    let dup_after_close = reply_event(41, 3, service_corr(41, 1), ok_items);
    assert_eq!(
        session.feed(dup_after_close).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
    let mut v2_after_close = parsed(41, 4, ParsedInputV1::Cancel);
    v2_after_close.schema_version = 2;
    assert_eq!(
        session.feed(v2_after_close).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn reachable_resource_bounds_exact_admission_and_plus_one_rejection() {
    // 1. MAX_TEXT_BYTES_V1 (16,384) exact admission vs 16,385 rejection.
    let (mut s, _) =
        Session::begin(input_with(41, vec![open_cappable_operand(ID_B, 1, b"B")])).unwrap();
    let ok_text = s
        .feed(parsed(
            41,
            2,
            ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES_V1)),
        ))
        .unwrap();
    assert!(matches!(ok_text.outcome, StepOutcomeV1::AwaitInput { .. }));
    let err_text = s
        .feed(parsed(
            41,
            3,
            ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES_V1 + 1)),
        ))
        .unwrap_err();
    assert_eq!(err_text.code, ErrorCodeV1::LimitExceeded);
    assert_eq!(s.next_request_id(), 3);

    // 2. MAX_TOTAL_RECORDS_V1 (65,536) in InputV1 and ObjectSelection.
    let max_ops: Vec<CapOperandV1> = (0..MAX_TOTAL_RECORDS_V1 as u32)
        .map(|i| closed_operand(id_from_u32(i), 1))
        .collect();
    let input_65536 = InputV1 {
        schema_version: 1,
        correlation: corr(51, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: OperationV1::Cap,
            operands: max_ops,
            absolute_tolerance: DEFAULT_CAP_TOLERANCE_V1,
        },
    };
    let (mut s_max, _) = Session::begin(input_65536).unwrap();

    let too_many_ops: Vec<CapOperandV1> = (0..=MAX_TOTAL_RECORDS_V1 as u32)
        .map(|i| closed_operand(id_from_u32(i), 1))
        .collect();
    let input_65537 = InputV1 {
        schema_version: 1,
        correlation: corr(52, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: OperationV1::Cap,
            operands: too_many_ops.clone(),
            absolute_tolerance: DEFAULT_CAP_TOLERANCE_V1,
        },
    };
    assert_eq!(
        Session::begin(input_65537).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // ObjectSelection exact bound vs bound+1.
    assert_eq!(
        s_max
            .feed(parsed(51, 2, ParsedInputV1::ObjectSelection(too_many_ops)))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s_max.next_request_id(), 2);

    // 3. MAX_PAYLOAD_BYTES_V1 (33,554,432) exact admission vs +1 rejection.
    let exact_payload = vec![0x42u8; MAX_PAYLOAD_BYTES_V1];
    let exact_op = open_cappable_operand(ID_B, 1, &exact_payload);
    let (mut s_pay, _) = Session::begin(input_with(53, vec![exact_op])).unwrap();
    s_pay
        .feed(parsed(53, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();

    let over_payload = vec![0x43u8; MAX_PAYLOAD_BYTES_V1 + 1];
    assert_eq!(
        s_pay
            .feed(reply_event(
                53,
                3,
                service_corr(53, 1),
                FamilyServiceResultV1::CapOutcomes {
                    items: vec![CapOutcomeV1::Capped {
                        id: ID_B,
                        result: exact_capped_solid(&over_payload),
                        airtight: true,
                    }],
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s_pay.next_request_id(), 3);

    // Exact 33,554,432-byte reply token succeeds.
    let ok_pay = s_pay
        .feed(reply_event(
            53,
            3,
            service_corr(53, 1),
            FamilyServiceResultV1::CapOutcomes {
                items: vec![CapOutcomeV1::Capped {
                    id: ID_B,
                    result: exact_capped_solid(&exact_payload),
                    airtight: true,
                }],
            },
        ))
        .unwrap();
    assert_eq!(ready_plan(ok_pay).validate(), Ok(()));

    // 4. PlanV1 MAX_OUTPUT_INSTANCES_V1 / MAX_TOTAL_RECORDS_V1 checks.
    let max_plan_count = MAX_TOTAL_RECORDS_V1 / 2; // 32,768 expected_operands + 32,768 replacements = 65,536
    let plan_at_bound = PlanV1 {
        schema_version: 1,
        correlation: corr(60, 3),
        expected_operands: (0..max_plan_count as u32)
            .map(|i| operand(id_from_u32(i), 1))
            .collect(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::Cap {
            replacements: (0..max_plan_count as u32)
                .map(|i| InPlaceExactReplacementV1 {
                    object_id: id_from_u32(i),
                    revision: 1,
                    component: None,
                    result: exact_capped_solid(b"S"),
                    airtight: true,
                })
                .collect(),
            closed_ids: Vec::new(),
            refusals: Vec::new(),
        },
    };
    assert_eq!(plan_at_bound.validate(), Ok(()));

    let mut plan_over_records = plan_at_bound.clone();
    let extra_id = id_from_u32(max_plan_count as u32);
    plan_over_records
        .expected_operands
        .push(operand(extra_id, 1));
    let FamilyPlanV1::Cap { replacements, .. } = &mut plan_over_records.family;
    replacements.push(InPlaceExactReplacementV1 {
        object_id: extra_id,
        revision: 1,
        component: None,
        result: exact_capped_solid(b"S"),
        airtight: true,
    });
    assert_eq!(
        plan_over_records.validate().unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // 5. MAX_OUTPUT_INSTANCES_V1 (65,536) in CapOutcomes ServiceReply.
    let (mut s_out, _) =
        Session::begin(input_with(61, vec![open_cappable_operand(ID_B, 1, b"B")])).unwrap();
    s_out
        .feed(parsed(61, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let over_outputs: Vec<CapOutcomeV1> = (0..=MAX_OUTPUT_INSTANCES_V1 as u32)
        .map(|i| CapOutcomeV1::Capped {
            id: id_from_u32(i),
            result: exact_capped_solid(b"S"),
            airtight: true,
        })
        .collect();
    assert_eq!(
        s_out
            .feed(reply_event(
                61,
                3,
                service_corr(61, 1),
                FamilyServiceResultV1::CapOutcomes {
                    items: over_outputs,
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 6. Descriptor and CurveFrameFactsV1 validation.
    assert!(OperationV1::Cap.descriptor().validate().is_ok());
    let cff = CurveFrameFactsV1 {
        curve: operand(ID_A, 1),
        point: [0.0, 0.0, 0.0],
        tangent: [1.0, 0.0, 0.0],
    };
    assert_eq!(cff.validate(), Ok(()));
    let bad_cff = CurveFrameFactsV1 {
        curve: operand(ID_A, 1),
        point: [0.0, f64::NAN, 0.0],
        tangent: [1.0, 0.0, 0.0],
    };
    assert_eq!(bad_cff.validate().unwrap_err().code, ErrorCodeV1::NonFinite);

    // 7. CapOutcomeV1::Refused text bound 16,384 admitted vs 16,385 rejected.
    let (mut s_ref, _) =
        Session::begin(input_with(62, vec![open_cappable_operand(ID_B, 1, b"B")])).unwrap();
    s_ref
        .feed(parsed(62, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    assert_eq!(
        s_ref
            .feed(reply_event(
                62,
                3,
                service_corr(62, 1),
                FamilyServiceResultV1::CapOutcomes {
                    items: vec![CapOutcomeV1::Refused {
                        id: ID_B,
                        reason: "r".repeat(MAX_TEXT_BYTES_V1 + 1),
                    }],
                },
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s_ref.next_request_id(), 3);
    let ok_ref = s_ref
        .feed(reply_event(
            62,
            3,
            service_corr(62, 1),
            FamilyServiceResultV1::CapOutcomes {
                items: vec![CapOutcomeV1::Refused {
                    id: ID_B,
                    reason: "r".repeat(MAX_TEXT_BYTES_V1),
                }],
            },
        ))
        .unwrap();
    assert_eq!(ok_ref.validate(), Ok(()));
    assert!(matches!(
        ok_ref.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));

    // 8. ServiceReplyV1::validate, StepV1::validate, ErrorV1::validate, Select narrowing, and semantic rejections.
    let mut b_sid0_check = input_with(0, vec![]);
    b_sid0_check.correlation.session_id = 0;
    let err_sid0 = Session::begin(b_sid0_check).unwrap_err();
    assert_eq!(err_sid0.validate(), Ok(()));

    let bad_sr = ServiceReplyV1 {
        schema_version: 2,
        correlation: service_corr(62, 1),
        result: FamilyServiceResultV1::CapOutcomes { items: vec![] },
    };
    assert_eq!(
        bad_sr.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );
    let bad_sr_curve = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(62, 1),
        result: FamilyServiceResultV1::CapOutcomes {
            items: vec![CapOutcomeV1::Capped {
                id: ID_B,
                result: ExactRefV1 {
                    token: b"C".to_vec(),
                    geometry_kind: GeometryKindV1::Curve,
                    authority: ExactAuthorityV1::OcctMasterWithRecipe,
                    recipe_valid: true,
                },
                airtight: true,
            }],
        },
    };
    assert_eq!(
        bad_sr_curve.validate().unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    let bad_sr_ws = ServiceReplyV1 {
        schema_version: 1,
        correlation: service_corr(62, 1),
        result: FamilyServiceResultV1::CapOutcomes {
            items: vec![CapOutcomeV1::Refused {
                id: ID_B,
                reason: "   ".to_owned(),
            }],
        },
    };
    assert_eq!(
        bad_sr_ws.validate().unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let bad_step_srv = StepV1 {
        schema_version: 1,
        correlation: corr(62, 2),
        outcome: StepOutcomeV1::AwaitService {
            request: ServiceRequestV1 {
                schema_version: 1,
                correlation: ServiceCorrelationV1 {
                    kind: FamilyServiceKindV1::UnexpectedKindControl,
                    ..service_corr(62, 1)
                },
                request: FamilyServiceRequestV1::CapExactOpenings {
                    operands: vec![open_cappable_operand(ID_B, 1, b"B")],
                    absolute_tolerance: DEFAULT_CAP_TOLERANCE_V1,
                },
            },
        },
    };
    assert_eq!(
        bad_step_srv.validate().unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut bad_kind_op = open_cappable_operand(ID_B, 1, b"B");
    if let Some(auth) = &mut bad_kind_op.authority {
        auth.geometry_kind = GeometryKindV1::Curve;
    }
    assert_eq!(
        Session::begin(input_with(63, vec![bad_kind_op]))
            .unwrap_err()
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_recipe_op = open_cappable_operand(ID_B, 1, b"B");
    if let Some(auth) = &mut bad_recipe_op.authority {
        auth.recipe_valid = false;
    }
    assert_eq!(
        Session::begin(input_with(64, vec![bad_recipe_op]))
            .unwrap_err()
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let (mut s_sel, _) = Session::begin(input_with(
        65,
        vec![
            closed_operand(ID_A, 1),
            open_cappable_operand(ID_B, 2, b"B"),
        ],
    ))
    .unwrap();
    assert_eq!(
        s_sel
            .feed(parsed(65, 2, ParsedInputV1::Select(vec![operand(ID_C, 1)])))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(
        s_sel
            .feed(parsed(
                65,
                2,
                ParsedInputV1::Select(vec![operand(ID_B, 99)])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );
    s_sel
        .feed(parsed(65, 2, ParsedInputV1::Select(vec![operand(ID_B, 2)])))
        .unwrap();
    assert_eq!(s_sel.operands().len(), 1);
    assert_eq!(s_sel.operands()[0].operand.object_id, ID_B);

    // 9. Recovery to AwaitInput when merged plan exceeds record or payload bounds,
    //    and bounded snapshot identity tracking across disjoint ObjectSelection edits.
    let too_many_open: Vec<CapOperandV1> = (0..=(MAX_TOTAL_RECORDS_V1 / 2) as u32)
        .map(|i| open_cappable_operand(id_from_u32(i), 1, b"O"))
        .collect();
    let (mut s_rec, _) = Session::begin(InputV1 {
        schema_version: 1,
        correlation: corr(66, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: OperationV1::Cap,
            operands: too_many_open.clone(),
            absolute_tolerance: DEFAULT_CAP_TOLERANCE_V1,
        },
    })
    .unwrap();
    s_rec
        .feed(parsed(66, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let too_many_outcomes: Vec<CapOutcomeV1> = (0..=(MAX_TOTAL_RECORDS_V1 / 2) as u32)
        .map(|i| CapOutcomeV1::Capped {
            id: id_from_u32(i),
            result: exact_capped_solid(b"S"),
            airtight: true,
        })
        .collect();
    let back_to_input = s_rec
        .feed(reply_event(
            66,
            3,
            service_corr(66, 1),
            FamilyServiceResultV1::CapOutcomes {
                items: too_many_outcomes,
            },
        ))
        .unwrap();
    assert!(s_rec.pending_service().is_none());
    assert!(!s_rec.is_complete());
    match &back_to_input.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => assert_eq!(err.code, ErrorCodeV1::LimitExceeded),
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }
    let reduced = too_many_open[..MAX_TOTAL_RECORDS_V1 / 2].to_vec();
    s_rec
        .feed(parsed(66, 4, ParsedInputV1::ObjectSelection(reduced)))
        .unwrap();
    s_rec
        .feed(parsed(66, 5, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let ok_outcomes: Vec<CapOutcomeV1> = (0..(MAX_TOTAL_RECORDS_V1 / 2) as u32)
        .map(|i| CapOutcomeV1::Capped {
            id: id_from_u32(i),
            result: exact_capped_solid(b"S"),
            airtight: true,
        })
        .collect();
    let ready_step = s_rec
        .feed(reply_event(
            66,
            6,
            service_corr(66, 2),
            FamilyServiceResultV1::CapOutcomes { items: ok_outcomes },
        ))
        .unwrap();
    assert!(matches!(ready_step.outcome, StepOutcomeV1::Ready { .. }));

    // Mixed payload recovery: max-size reply token + local mesh refusal returns to input.
    let (mut s_mix_pay, _) = Session::begin(input_with(
        67,
        vec![open_cappable_operand(ID_B, 1, b"B"), mesh_operand(ID_C, 1)],
    ))
    .unwrap();
    s_mix_pay
        .feed(parsed(67, 2, ParsedInputV1::ConfirmSelection))
        .unwrap();
    let back_pay = s_mix_pay
        .feed(reply_event(
            67,
            3,
            service_corr(67, 1),
            FamilyServiceResultV1::CapOutcomes {
                items: vec![CapOutcomeV1::Capped {
                    id: ID_B,
                    result: exact_capped_solid(&vec![0x55u8; MAX_PAYLOAD_BYTES_V1]),
                    airtight: true,
                }],
            },
        ))
        .unwrap();
    assert!(s_mix_pay.pending_service().is_none());
    assert!(matches!(
        back_pay.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::LimitExceeded,
                ..
            }),
            ..
        }
    ));

    // Bounded snapshot identity tracking across disjoint ObjectSelection edits.
    let (mut s_snap, _) = Session::begin(InputV1 {
        schema_version: 1,
        correlation: corr(68, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: OperationV1::Cap,
            operands: (0..MAX_TOTAL_RECORDS_V1 as u32)
                .map(|i| closed_operand(id_from_u32(i), 1))
                .collect(),
            absolute_tolerance: DEFAULT_CAP_TOLERANCE_V1,
        },
    })
    .unwrap();
    assert_eq!(
        s_snap
            .feed(parsed(
                68,
                2,
                ParsedInputV1::ObjectSelection(vec![closed_operand(
                    id_from_u32(MAX_TOTAL_RECORDS_V1 as u32),
                    1
                )])
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn step_validate_rejects_zero_and_negative_service_request_tolerance() {
    let make_step = |absolute_tolerance: f64| StepV1 {
        schema_version: 1,
        correlation: corr(69, 2),
        outcome: StepOutcomeV1::AwaitService {
            request: ServiceRequestV1 {
                schema_version: 1,
                correlation: service_corr(69, 1),
                request: FamilyServiceRequestV1::CapExactOpenings {
                    operands: vec![open_cappable_operand(ID_B, 1, b"B")],
                    absolute_tolerance,
                },
            },
        },
    };

    assert_eq!(make_step(DEFAULT_CAP_TOLERANCE_V1).validate(), Ok(()));

    for bad_tol in [0.0, -0.0, -1e-6] {
        let err = make_step(bad_tol).validate().unwrap_err();
        assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
        assert_eq!(err.field, FamilyFieldV1::AbsoluteTolerance);
        assert!(!err.retryable);
    }
}
