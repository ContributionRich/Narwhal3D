// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_command_core::other_commands::sel_mirrored_blocks::v1::{
    ActionV1, AffineMatrix4x4V1, BlockDefIdV1, BlockDefinitionFactV1, CPlaneFrameV1,
    ComponentKindV1, ComponentRefV1, CorrelationV1, DocumentObjectFactV1, DocumentObjectKindV1,
    ErrorCodeV1, ErrorV1, EventV1, EventValueV1, FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1,
    FamilyOptionActionV1, FamilyPlanV1, FamilyServiceKindV1, FamilyServiceRequestV1,
    FamilyServiceResultV1, HistoryIntentV1, InputV1, MirroredBlockCandidateFactV1, ObjectIdV1,
    ObjectModeV1, OperandRefV1, ParsedInputV1, SelMirroredBlocksOptionsV1, ServiceCorrelationV1,
    ServiceReplyV1, ServiceRequestV1, Session, StepOutcomeV1, MAX_TEXT_BYTES_V1,
    MSG_NO_MIRRORED_BLOCKS, MSG_SELECTION_CLEARED, PROMPT_CONFIRM_SCAN, SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [0x44; 16];
const SESSION_S: u64 = 1009;
const REV_7: u64 = 7;

const DEF_A: BlockDefIdV1 = [0xD1; 16];
const DEF_B: BlockDefIdV1 = [0xD2; 16];

fn oid(n: u8) -> ObjectIdV1 {
    [n; 16]
}

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC_D,
        document_revision: revision,
    }
}

fn def(id: BlockDefIdV1, name: &str) -> BlockDefinitionFactV1 {
    BlockDefinitionFactV1 {
        id,
        name: name.to_string(),
    }
}

fn block_obj(
    id: ObjectIdV1,
    revision: u64,
    mode: ObjectModeV1,
    definition_id: BlockDefIdV1,
    transform: AffineMatrix4x4V1,
) -> DocumentObjectFactV1 {
    DocumentObjectFactV1 {
        id,
        revision,
        mode,
        kind: DocumentObjectKindV1::BlockInstance {
            definition_id,
            transform,
        },
    }
}

fn non_instance_obj(id: ObjectIdV1, revision: u64, mode: ObjectModeV1) -> DocumentObjectFactV1 {
    DocumentObjectFactV1 {
        id,
        revision,
        mode,
        kind: DocumentObjectKindV1::NonInstance,
    }
}

fn make_input(objects: Vec<DocumentObjectFactV1>, options: SelMirroredBlocksOptionsV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, REV_7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            block_definitions: vec![def(DEF_A, "PartA"), def(DEF_B, "PartB")],
            objects,
            options,
        },
    }
}

fn parsed_event(request_id: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, request_id, REV_7),
        value: EventValueV1::Parsed(parsed),
    }
}

fn service_reply_event(
    request_id: u64,
    service_request_id: u64,
    kind: FamilyServiceKindV1,
    result: FamilyServiceResultV1,
) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, request_id, REV_7),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id,
                document_id: DOC_D,
                base_revision: REV_7,
                kind,
            },
            result,
        }),
    }
}

#[test]
fn det_sign_acceptance_cases_select_strictly_negative_determinants_only() {
    let one_mirror = AffineMatrix4x4V1::mirror_yz();
    let two_mirrors = AffineMatrix4x4V1::mirror_xz().compose(&AffineMatrix4x4V1::mirror_yz());
    let scale_neg_neg_pos = AffineMatrix4x4V1::scale(-1.0, -1.0, 1.0);
    let scale_neg_pos_pos = AffineMatrix4x4V1::scale(-1.0, 1.0, 1.0);
    let scale_neg_neg_neg = AffineMatrix4x4V1::scale(-1.0, -1.0, -1.0);
    let singular = AffineMatrix4x4V1::scale(-1.0, 0.0, 1.0);

    let objects = vec![
        block_obj(oid(1), 10, ObjectModeV1::Normal, DEF_A, one_mirror),
        block_obj(oid(2), 11, ObjectModeV1::Normal, DEF_A, two_mirrors),
        block_obj(oid(3), 12, ObjectModeV1::Normal, DEF_A, scale_neg_neg_pos),
        block_obj(oid(4), 13, ObjectModeV1::Normal, DEF_A, scale_neg_pos_pos),
        block_obj(oid(5), 14, ObjectModeV1::Normal, DEF_B, scale_neg_neg_neg),
        block_obj(oid(6), 15, ObjectModeV1::Normal, DEF_B, singular),
    ];

    let (session, step) = Session::begin(make_input(
        objects.clone(),
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect("begin should succeed");
    assert!(session.is_closed());
    assert_eq!(step.schema_version, SCHEMA_VERSION_V1);

    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready plan, got {:?}", step.outcome);
    };
    assert!(plan.consume_ids.is_empty());
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.validate().is_ok());
    assert!(plan.verify_preconditions(DOC_D, REV_7, &objects).is_ok());

    let FamilyPlanV1::SelectMirroredBlocks {
        selected_ids,
        deselect_others_before_select,
        matched_count,
        report,
    } = plan.family;
    assert!(!deselect_others_before_select);
    assert_eq!(selected_ids, vec![oid(1), oid(4), oid(5)]);
    assert_eq!(matched_count, 3);
    assert_eq!(report, "3 mirrored block instances selected.");
}

#[test]
fn hidden_locked_and_non_instance_objects_are_skipped_and_zero_matches_emit_no_change() {
    let mirror = AffineMatrix4x4V1::mirror_yz();
    let objects = vec![
        block_obj(oid(1), 1, ObjectModeV1::Normal, DEF_A, mirror),
        block_obj(oid(2), 2, ObjectModeV1::Hidden, DEF_A, mirror),
        block_obj(oid(3), 3, ObjectModeV1::Locked, DEF_A, mirror),
        non_instance_obj(oid(4), 4, ObjectModeV1::Normal),
        block_obj(
            oid(5),
            5,
            ObjectModeV1::Normal,
            DEF_B,
            AffineMatrix4x4V1::IDENTITY,
        ),
    ];

    let (session, step) =
        Session::begin(make_input(objects, SelMirroredBlocksOptionsV1::default()))
            .expect("begin should succeed");
    assert!(session.is_closed());
    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready plan, got {:?}", step.outcome);
    };
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert_eq!(
        plan.family,
        FamilyPlanV1::SelectMirroredBlocks {
            selected_ids: vec![oid(1)],
            deselect_others_before_select: false,
            matched_count: 1,
            report: "1 mirrored block instance selected.".to_string(),
        }
    );

    // Only hidden/locked mirrored instances and non-instances -> NoChange.
    let none_selectable = vec![
        block_obj(oid(10), 1, ObjectModeV1::Hidden, DEF_A, mirror),
        block_obj(oid(11), 2, ObjectModeV1::Locked, DEF_A, mirror),
        non_instance_obj(oid(12), 3, ObjectModeV1::Normal),
        block_obj(
            oid(13),
            4,
            ObjectModeV1::Normal,
            DEF_A,
            AffineMatrix4x4V1::scale(-1.0, -1.0, 1.0),
        ),
    ];
    let (no_change_session, no_change_step) = Session::begin(make_input(
        none_selectable.clone(),
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect("zero matches should succeed with NoChange");
    assert!(no_change_session.is_closed());
    assert_eq!(
        no_change_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoMirroredBlocks {
                message: MSG_NO_MIRRORED_BLOCKS.to_string(),
            },
        }
    );

    // With DeselectOthersBeforeSelect=true and zero matches, clears existing selection with NoNewRecord.
    let (_, clear_step) = Session::begin(make_input(
        none_selectable,
        SelMirroredBlocksOptionsV1 {
            deselect_others_before_select: true,
            confirm_before_select: false,
        },
    ))
    .expect("deselect-others with zero matches clears selection");
    let StepOutcomeV1::Ready { plan: clear_plan } = clear_step.outcome else {
        panic!("expected Ready plan");
    };
    assert_eq!(clear_plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert_eq!(
        clear_plan.family,
        FamilyPlanV1::SelectMirroredBlocks {
            selected_ids: Vec::new(),
            deselect_others_before_select: true,
            matched_count: 0,
            report: MSG_SELECTION_CLEARED.to_string(),
        }
    );
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged_and_creates_no_undo_record() {
    let objects = vec![
        block_obj(
            oid(1),
            10,
            ObjectModeV1::Normal,
            DEF_A,
            AffineMatrix4x4V1::mirror_yz(),
        ),
        block_obj(
            oid(2),
            11,
            ObjectModeV1::Normal,
            DEF_B,
            AffineMatrix4x4V1::IDENTITY,
        ),
    ];

    // 1. Cancel directly at the AwaitInput prompt.
    let (mut s_prompt, step1) = Session::begin(make_input(
        objects.clone(),
        SelMirroredBlocksOptionsV1 {
            deselect_others_before_select: false,
            confirm_before_select: true,
        },
    ))
    .expect("prompt begin should succeed");
    assert!(!s_prompt.is_closed());
    assert_eq!(
        step1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: narwhal_command_core::other_commands::sel_mirrored_blocks::v1::FamilyPromptV1 {
                prompt: PROMPT_CONFIRM_SCAN.to_string(),
                deselect_others_before_select: false,
                candidate_count: 1,
            },
            diagnostic: None,
            actions: vec![
                ActionV1::ConfirmSelection,
                ActionV1::ToggleDeselectOthers,
                ActionV1::Cancel,
            ],
        }
    );

    let cancel_at_input = s_prompt
        .feed(parsed_event(2, ParsedInputV1::Cancel))
        .expect("Cancel at AwaitInput must succeed");
    assert_eq!(cancel_at_input.outcome, StepOutcomeV1::Cancelled);
    assert!(s_prompt.is_closed());
    assert_eq!(
        s_prompt
            .feed(parsed_event(3, ParsedInputV1::Enter))
            .expect_err("closed session must reject further events")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // 2. Toggle option, confirm to AwaitService, then Cancel while awaiting service.
    let (mut s_srv, _) = Session::begin(make_input(
        objects.clone(),
        SelMirroredBlocksOptionsV1 {
            deselect_others_before_select: false,
            confirm_before_select: true,
        },
    ))
    .expect("begin should succeed");

    // Retryable unsupported input keeps prompt open without losing state.
    let retry_step = s_srv
        .feed(parsed_event(
            2,
            ParsedInputV1::Text("unexpected".to_string()),
        ))
        .expect("unsupported text should produce retryable diagnostic");
    assert!(matches!(
        retry_step.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                retryable: true,
                ..
            }),
            ..
        }
    ));

    let toggle_step = s_srv
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::ToggleDeselectOthers),
        ))
        .expect("toggle should succeed");
    assert!(matches!(
        toggle_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: narwhal_command_core::other_commands::sel_mirrored_blocks::v1::FamilyPromptV1 {
                deselect_others_before_select: true,
                candidate_count: 1,
                ..
            },
            diagnostic: None,
            ..
        }
    ));

    let confirm_step = s_srv
        .feed(parsed_event(4, ParsedInputV1::Enter))
        .expect("Enter should advance to AwaitService");
    assert_eq!(
        confirm_step.outcome,
        StepOutcomeV1::AwaitService {
            request: ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_S,
                    service_request_id: 1,
                    document_id: DOC_D,
                    base_revision: REV_7,
                    kind: FamilyServiceKindV1::ResolveMirroredBlocks,
                },
                request: FamilyServiceRequestV1::ResolveMirroredBlocks {
                    candidate_ids: vec![oid(1)],
                    deselect_others_before_select: true,
                },
            },
        }
    );

    let cancel_at_service = s_srv
        .feed(parsed_event(
            5,
            ParsedInputV1::Family(FamilyOptionActionV1::Cancel),
        ))
        .expect("Cancel at AwaitService must succeed");
    assert_eq!(cancel_at_service.outcome, StepOutcomeV1::Cancelled);
    assert!(s_srv.is_closed());

    // 3. Full happy path through AwaitInput -> AwaitService -> Ready with NoNewRecord.
    let (mut s_ok, _) = Session::begin(make_input(
        objects,
        SelMirroredBlocksOptionsV1 {
            deselect_others_before_select: false,
            confirm_before_select: true,
        },
    ))
    .unwrap();
    let _ = s_ok
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection),
        ))
        .unwrap();
    let done = s_ok
        .feed(service_reply_event(
            3,
            1,
            FamilyServiceKindV1::ResolveMirroredBlocks,
            FamilyServiceResultV1::MirroredBlocksResolved {
                candidates: vec![MirroredBlockCandidateFactV1 {
                    id: oid(1),
                    revision: 10,
                    mode: ObjectModeV1::Normal,
                    kind: DocumentObjectKindV1::BlockInstance {
                        definition_id: DEF_A,
                        transform: AffineMatrix4x4V1::mirror_yz(),
                    },
                }],
            },
        ))
        .unwrap();
    let StepOutcomeV1::Ready { plan } = done.outcome else {
        panic!("expected Ready, got {:?}", done.outcome);
    };
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.consume_ids.is_empty());
    assert!(s_ok.is_closed());
}

#[test]
fn invalid_and_malformed_transforms_and_envelopes_return_structured_errors() {
    let nan_transform = AffineMatrix4x4V1::from_rows([
        [f64::NAN, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    let err_nan = Session::begin(make_input(
        vec![block_obj(
            oid(1),
            1,
            ObjectModeV1::Normal,
            DEF_A,
            nan_transform,
        )],
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect_err("NaN transform must fail without panicking");
    assert_eq!(err_nan.code, ErrorCodeV1::NonFinite);
    assert_eq!(err_nan.field, FamilyFieldV1::Transform);

    let inf_transform = AffineMatrix4x4V1::from_rows([
        [1.0, 0.0, 0.0, f64::NEG_INFINITY],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    let err_inf = Session::begin(make_input(
        vec![block_obj(
            oid(1),
            1,
            ObjectModeV1::Normal,
            DEF_A,
            inf_transform,
        )],
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect_err("Inf transform must fail without panicking");
    assert_eq!(err_inf.code, ErrorCodeV1::NonFinite);

    let non_affine_row = AffineMatrix4x4V1::from_rows([
        [-1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.1, 1.0],
    ]);
    let err_bottom = Session::begin(make_input(
        vec![block_obj(
            oid(1),
            1,
            ObjectModeV1::Normal,
            DEF_A,
            non_affine_row,
        )],
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect_err("non-affine bottom row must fail without panicking");
    assert_eq!(err_bottom.code, ErrorCodeV1::InvalidTransform);

    let overflow_det = AffineMatrix4x4V1::scale(1e200, 1e200, -1.0);
    let err_overflow = Session::begin(make_input(
        vec![block_obj(
            oid(1),
            1,
            ObjectModeV1::Normal,
            DEF_A,
            overflow_det,
        )],
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect_err("overflowing det3x3 must fail without panicking");
    assert_eq!(err_overflow.code, ErrorCodeV1::DeterminantOverflow);

    // Non-finite CPlane frame, unsupported schema version, and missing definition.
    let mut bad_frame = make_input(Vec::new(), SelMirroredBlocksOptionsV1::default());
    bad_frame.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(bad_frame).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    let mut bad_ver = make_input(Vec::new(), SelMirroredBlocksOptionsV1::default());
    bad_ver.schema_version = 99;
    assert_eq!(
        Session::begin(bad_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let missing_def = Session::begin(make_input(
        vec![block_obj(
            oid(1),
            1,
            ObjectModeV1::Normal,
            [0xEE; 16],
            AffineMatrix4x4V1::mirror_yz(),
        )],
        SelMirroredBlocksOptionsV1::default(),
    ))
    .unwrap_err();
    assert_eq!(missing_def.code, ErrorCodeV1::MissingDefinition);

    // Rejected events in feed leave session watermark unchanged.
    let (mut s, _) = Session::begin(make_input(
        vec![block_obj(
            oid(1),
            10,
            ObjectModeV1::Normal,
            DEF_A,
            AffineMatrix4x4V1::mirror_yz(),
        )],
        SelMirroredBlocksOptionsV1 {
            deselect_others_before_select: false,
            confirm_before_select: true,
        },
    ))
    .unwrap();
    let snapshot = s.clone();
    assert_eq!(
        s.feed(parsed_event(2, ParsedInputV1::Scalar(f64::NAN)))
            .unwrap_err()
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(
        s.feed(parsed_event(
            2,
            ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES_V1 + 1))
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(
        s.feed(parsed_event(3, ParsedInputV1::Enter))
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(s, snapshot);
    assert_eq!(s.last_request_id(), 1);
}

#[test]
fn preserves_determinant_sign_under_cancellation_and_rejects_component_operands_in_plan() {
    let e = 2.0_f64.powi(-27);
    let near_cancellation = AffineMatrix4x4V1::from_rows([
        [1.0, 1.0 + e, 0.0, 0.0],
        [1.0 + e, 1.0 + 2.0 * e, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    let truly_singular = AffineMatrix4x4V1::from_rows([
        [1.0, 1.0 + e, 0.0, 0.0],
        [2.0, 2.0 * (1.0 + e), 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    let objects = vec![
        block_obj(oid(1), 1, ObjectModeV1::Normal, DEF_A, near_cancellation),
        block_obj(oid(2), 2, ObjectModeV1::Normal, DEF_A, truly_singular),
    ];

    let (_, step) = Session::begin(make_input(objects, SelMirroredBlocksOptionsV1::default()))
        .expect("begin should succeed");
    let StepOutcomeV1::Ready { mut plan } = step.outcome else {
        panic!("expected Ready plan, got {:?}", step.outcome);
    };
    let FamilyPlanV1::SelectMirroredBlocks {
        ref selected_ids,
        matched_count,
        ..
    } = plan.family;
    assert_eq!(selected_ids, &vec![oid(1)]);
    assert_eq!(matched_count, 1);

    // Whole-object selection plans must reject component references in expected_operands.
    plan.expected_operands = vec![OperandRefV1 {
        object_id: oid(1),
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: oid(2),
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: 2,
        }),
    }];
    let err = plan
        .validate()
        .expect_err("component reference in selection plan must be rejected");
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    assert_eq!(err.field, FamilyFieldV1::Operands);
}
