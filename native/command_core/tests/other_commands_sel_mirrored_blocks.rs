// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;

use narwhal_command_core::other_commands::sel_mirrored_blocks::v1::{
    is_instance_mirrored, validate_nested_block_link, ActionV1, AffineTransform4x4,
    BlockDefinition, BlockDefinitionId, BlockInstance, BlockLinkMode, BlockMember, BlockMemberKind,
    BlockTable, CPlaneFrameV1, ComponentKindV1, ComponentRefV1, CorrelationV1, ErrorCodeV1,
    ErrorV1, EventV1, EventValueV1, FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1,
    FamilyOptionActionV1, FamilyPlanV1, FamilyPromptV1, FamilyServiceKindV1,
    FamilyServiceRequestV1, FamilyServiceResultV1, HistoryIntentV1, InputV1, LayerId,
    MemberGeometryKind, MirroredBlockCandidateFactV1, NonInstanceObject, ObjectId, ObjectState,
    OperandRefV1, ParsedInputV1, SelMirroredBlocksOptionsV1, ServiceCorrelationV1, ServiceReplyV1,
    ServiceRequestV1, Session, StepOutcomeV1, MAX_TEXT_BYTES_V1, MSG_NO_MIRRORED_BLOCKS,
    MSG_SELECTION_CLEARED, PROMPT_CONFIRM_SCAN, SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [0x44; 16];
const SESSION_S: u64 = 1009;
const REV_7: u64 = 7;

const LAYER_1: LayerId = 1;
const DEF_A: BlockDefinitionId = 101;
const DEF_B: BlockDefinitionId = 102;
const DEF_OUTER: BlockDefinitionId = 103;

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC_D,
        document_revision: revision,
    }
}

fn make_def(id: BlockDefinitionId, name: &str, members: Vec<BlockMember>) -> BlockDefinition {
    BlockDefinition {
        id,
        name: name.to_string(),
        description: String::new(),
        url: String::new(),
        url_description: String::new(),
        base_point: [0.0, 0.0, 0.0],
        link_mode: BlockLinkMode::Embedded,
        link_path: None,
        members,
    }
}

fn make_geom_def(id: BlockDefinitionId, name: &str) -> BlockDefinition {
    make_def(
        id,
        name,
        vec![BlockMember {
            id: id * 1000 + 1,
            layer_id: LAYER_1,
            kind: BlockMemberKind::Geometry {
                object_id: id * 1000 + 1,
                kind: MemberGeometryKind::Solid,
            },
        }],
    )
}

fn make_instance(
    id: ObjectId,
    definition_id: BlockDefinitionId,
    state: ObjectState,
    transform: AffineTransform4x4,
) -> BlockInstance {
    BlockInstance {
        id,
        definition_id,
        transform,
        layer_id: LAYER_1,
        state,
        group_ids: Vec::new(),
    }
}

fn make_non_instance(id: ObjectId, state: ObjectState) -> NonInstanceObject {
    NonInstanceObject {
        id,
        layer_id: LAYER_1,
        state,
        kind: MemberGeometryKind::Polysurface,
    }
}

fn base_table() -> BlockTable {
    let mut table = BlockTable::new();
    table.add_definition(make_geom_def(DEF_A, "PartA")).unwrap();
    table.add_definition(make_geom_def(DEF_B, "PartB")).unwrap();
    table
}

fn make_input(
    block_table: BlockTable,
    object_revisions: BTreeMap<ObjectId, u64>,
    options: SelMirroredBlocksOptionsV1,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, REV_7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            block_table,
            object_revisions,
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
    let mirror_yz = AffineTransform4x4::mirror_plane_through_origin([1.0, 0.0, 0.0]).unwrap();
    let mirror_xz = AffineTransform4x4::mirror_plane_through_origin([0.0, 1.0, 0.0]).unwrap();
    let two_mirrors = mirror_xz.compose(&mirror_yz).unwrap();
    let scale_neg_neg_pos = AffineTransform4x4::scale(-1.0, -1.0, 1.0).unwrap();
    let scale_neg_pos_pos = AffineTransform4x4::scale(-2.0, 1.5, 3.0).unwrap();
    let scale_neg_neg_neg = AffineTransform4x4::scale(-1.0, -1.0, -1.0).unwrap();
    let singular = AffineTransform4x4::scale(-1.0, 0.0, 1.0).unwrap();

    // Verify TRS decomposition agrees with mirrored orientation for orthogonal transforms.
    assert!(mirror_yz.decompose_trs().unwrap().is_mirrored());
    assert!(!two_mirrors.decompose_trs().unwrap().is_mirrored());
    assert!(scale_neg_pos_pos.decompose_trs().unwrap().is_mirrored());

    let mut table = base_table();
    let instances = [
        (1, DEF_A, mirror_yz, 10),
        (2, DEF_A, two_mirrors, 11),
        (3, DEF_A, scale_neg_neg_pos, 12),
        (4, DEF_A, scale_neg_pos_pos, 13),
        (5, DEF_B, scale_neg_neg_neg, 14),
        (6, DEF_B, singular, 15),
    ];
    let mut revs = BTreeMap::new();
    for (id, def_id, xform, rev) in instances {
        table
            .add_instance(make_instance(id, def_id, ObjectState::Normal, xform))
            .unwrap();
        revs.insert(id, rev);
    }

    let (session, step) = Session::begin(make_input(
        table.clone(),
        revs.clone(),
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
    assert!(plan
        .verify_preconditions(DOC_D, REV_7, &table, &revs)
        .is_ok());

    let FamilyPlanV1::SelectMirroredBlocks {
        selected_ids,
        deselect_others_before_select,
        matched_count,
        report,
    } = plan.family;
    assert!(!deselect_others_before_select);
    assert_eq!(selected_ids, vec![1, 4, 5]);
    assert_eq!(matched_count, 3);
    assert_eq!(report, "3 mirrored block instances selected.");
}

#[test]
fn hidden_locked_and_non_instance_objects_are_skipped_and_zero_matches_emit_no_change() {
    let mirror = AffineTransform4x4::mirror_plane_through_origin([1.0, 0.0, 0.0]).unwrap();
    let mut table = base_table();
    table
        .add_instance(make_instance(1, DEF_A, ObjectState::Normal, mirror))
        .unwrap();
    table
        .add_instance(make_instance(2, DEF_A, ObjectState::Hidden, mirror))
        .unwrap();
    table
        .add_instance(make_instance(3, DEF_A, ObjectState::Locked, mirror))
        .unwrap();
    table
        .add_non_instance(make_non_instance(4, ObjectState::Normal))
        .unwrap();
    table
        .add_instance(make_instance(
            5,
            DEF_B,
            ObjectState::Normal,
            AffineTransform4x4::IDENTITY,
        ))
        .unwrap();

    let (session, step) = Session::begin(make_input(
        table,
        BTreeMap::new(),
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect("begin should succeed");
    assert!(session.is_closed());
    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready plan, got {:?}", step.outcome);
    };
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert_eq!(
        plan.family,
        FamilyPlanV1::SelectMirroredBlocks {
            selected_ids: vec![1],
            deselect_others_before_select: false,
            matched_count: 1,
            report: "1 mirrored block instance selected.".to_string(),
        }
    );

    // Only hidden/locked mirrored instances, non-instances, and double-mirrored -> NoChange.
    let mut none_table = base_table();
    none_table
        .add_instance(make_instance(10, DEF_A, ObjectState::Hidden, mirror))
        .unwrap();
    none_table
        .add_instance(make_instance(11, DEF_A, ObjectState::Locked, mirror))
        .unwrap();
    none_table
        .add_non_instance(make_non_instance(12, ObjectState::Normal))
        .unwrap();
    none_table
        .add_instance(make_instance(
            13,
            DEF_A,
            ObjectState::Normal,
            AffineTransform4x4::scale(-1.0, -1.0, 1.0).unwrap(),
        ))
        .unwrap();

    let (no_change_session, no_change_step) = Session::begin(make_input(
        none_table.clone(),
        BTreeMap::new(),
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
        none_table,
        BTreeMap::new(),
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
fn sheared_non_orthogonal_and_near_singular_transforms_handled_without_false_positives() {
    // Sheared mirrored transform: det = -1.0, non-orthogonal columns.
    let sheared_mirrored = AffineTransform4x4::from_rows([
        [1.0, 0.5, 0.0, 2.0],
        [0.0, -1.0, 0.0, 3.0],
        [0.0, 0.0, 1.0, 4.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .unwrap();
    // Sheared non-mirrored transform: det = +1.0.
    let sheared_positive = AffineTransform4x4::from_rows([
        [1.0, 0.5, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .unwrap();
    // Near-singular negative determinant within SINGULAR_TOLERANCE (1e-12) must not be treated as mirrored.
    let near_singular_neg = AffineTransform4x4::scale(-1e-13, 1.0, 1.0).unwrap();
    // Sheared near-singular negative determinant: det = -(1e-13) with non-orthogonal axes.
    let sheared_near_singular_neg = AffineTransform4x4::from_rows([
        [1.0, 1.0, 0.0, 0.0],
        [1.0, 1.0 + 1e-13, 0.0, 0.0],
        [0.0, 0.0, -1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .unwrap();

    assert!(is_instance_mirrored(&sheared_mirrored, None).unwrap());
    assert!(!is_instance_mirrored(&sheared_positive, None).unwrap());
    assert!(!is_instance_mirrored(&near_singular_neg, None).unwrap());
    assert!(!is_instance_mirrored(&sheared_near_singular_neg, None).unwrap());

    let mut table = base_table();
    table
        .add_instance(make_instance(
            1,
            DEF_A,
            ObjectState::Normal,
            sheared_mirrored,
        ))
        .unwrap();
    table
        .add_instance(make_instance(
            2,
            DEF_A,
            ObjectState::Normal,
            sheared_positive,
        ))
        .unwrap();
    table
        .add_instance(make_instance(
            3,
            DEF_B,
            ObjectState::Normal,
            near_singular_neg,
        ))
        .unwrap();

    let (_, step) = Session::begin(make_input(
        table,
        BTreeMap::new(),
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect("sheared and near-singular transforms should evaluate cleanly");
    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready plan, got {:?}", step.outcome);
    };
    let FamilyPlanV1::SelectMirroredBlocks {
        selected_ids,
        matched_count,
        ..
    } = plan.family;
    assert_eq!(selected_ids, vec![1]);
    assert_eq!(matched_count, 1);
}

#[test]
fn nested_block_cycle_check_rejects_cycles_and_allows_acyclic_dags() {
    let mut table = base_table();
    let mirror = AffineTransform4x4::mirror_plane_through_origin([0.0, 0.0, 1.0]).unwrap();

    // Build DEF_OUTER -> DEF_A, and update DEF_A -> DEF_B (acyclic chain DEF_OUTER -> DEF_A -> DEF_B).
    table
        .set_definition_members(
            DEF_A,
            vec![BlockMember {
                id: 9001,
                layer_id: LAYER_1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: 9001,
                    definition_id: DEF_B,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        )
        .unwrap();
    table
        .add_definition(make_def(
            DEF_OUTER,
            "OuterAssembly",
            vec![BlockMember {
                id: 9002,
                layer_id: LAYER_1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: 9002,
                    definition_id: DEF_A,
                    transform: mirror,
                },
            }],
        ))
        .unwrap();

    // Acyclic prospective edge DEF_OUTER -> DEF_B is allowed.
    assert!(validate_nested_block_link(&table, DEF_OUTER, DEF_B, None).is_ok());

    // Self-cycle and transitive back-edge DEF_B -> DEF_OUTER must be rejected via shared would_create_cycle.
    let self_err = validate_nested_block_link(&table, DEF_A, DEF_A, None)
        .expect_err("self-cycle must be rejected");
    assert_eq!(self_err.code, ErrorCodeV1::CycleDetected);

    let cycle_err = validate_nested_block_link(&table, DEF_B, DEF_OUTER, None)
        .expect_err("transitive cycle DEF_B -> DEF_OUTER must be rejected");
    assert_eq!(cycle_err.code, ErrorCodeV1::CycleDetected);

    // Top-level instance of DEF_OUTER with identity transform is NOT mirrored even though
    // its nested member uses a mirrored transform; top-level mirrored DEF_OUTER IS selected.
    table
        .add_instance(make_instance(
            20,
            DEF_OUTER,
            ObjectState::Normal,
            AffineTransform4x4::IDENTITY,
        ))
        .unwrap();
    table
        .add_instance(make_instance(21, DEF_OUTER, ObjectState::Normal, mirror))
        .unwrap();

    let (_, step) = Session::begin(make_input(
        table,
        BTreeMap::new(),
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect("acyclic nested definitions should succeed");
    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready plan, got {:?}", step.outcome);
    };
    let FamilyPlanV1::SelectMirroredBlocks { selected_ids, .. } = plan.family;
    assert_eq!(selected_ids, vec![21]);
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged_and_creates_no_undo_record() {
    let mirror = AffineTransform4x4::mirror_plane_through_origin([1.0, 0.0, 0.0]).unwrap();
    let mut table = base_table();
    table
        .add_instance(make_instance(1, DEF_A, ObjectState::Normal, mirror))
        .unwrap();
    table
        .add_instance(make_instance(
            2,
            DEF_B,
            ObjectState::Normal,
            AffineTransform4x4::IDENTITY,
        ))
        .unwrap();
    let mut revs = BTreeMap::new();
    revs.insert(1, 10);
    revs.insert(2, 11);

    // 1. Cancel directly at the AwaitInput prompt.
    let (mut s_prompt, step1) = Session::begin(make_input(
        table.clone(),
        revs.clone(),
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
            prompt: FamilyPromptV1 {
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
        table.clone(),
        revs.clone(),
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
            prompt: FamilyPromptV1 {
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
                    candidate_ids: vec![1],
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
        table,
        revs,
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
                    instance: make_instance(1, DEF_A, ObjectState::Normal, mirror),
                    revision: 10,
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
    let mirror = AffineTransform4x4::mirror_plane_through_origin([1.0, 0.0, 0.0]).unwrap();

    // Overflowing det3x3 in BlockTable instance must fail with DeterminantOverflow.
    let overflow_det = AffineTransform4x4::scale(1e200, 1e200, -1.0).unwrap();
    let mut overflow_table = base_table();
    overflow_table
        .add_instance(make_instance(1, DEF_A, ObjectState::Normal, overflow_det))
        .unwrap();
    let err_overflow = Session::begin(make_input(
        overflow_table,
        BTreeMap::new(),
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect_err("overflowing det3x3 must fail without panicking");
    assert_eq!(err_overflow.code, ErrorCodeV1::DeterminantOverflow);

    // Non-finite CPlane frame and unsupported schema version.
    let mut bad_frame = make_input(
        base_table(),
        BTreeMap::new(),
        SelMirroredBlocksOptionsV1::default(),
    );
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

    let mut bad_ver = make_input(
        base_table(),
        BTreeMap::new(),
        SelMirroredBlocksOptionsV1::default(),
    );
    bad_ver.schema_version = 99;
    assert_eq!(
        Session::begin(bad_ver).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Malformed transforms in ServiceReplyV1 (NaN, Inf, non-affine bottom row) fail cleanly.
    let mut tbl = base_table();
    tbl.add_instance(make_instance(1, DEF_A, ObjectState::Normal, mirror))
        .unwrap();
    let mut revs = BTreeMap::new();
    revs.insert(1, 10);

    let mut s_nan = Session::begin(make_input(
        tbl.clone(),
        revs.clone(),
        SelMirroredBlocksOptionsV1 {
            deselect_others_before_select: false,
            confirm_before_select: true,
        },
    ))
    .unwrap()
    .0;
    s_nan
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect("Enter should advance to AwaitService");

    let nan_xform = AffineTransform4x4 {
        rows: [
            [f64::NAN, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };
    let err_nan = s_nan
        .feed(service_reply_event(
            3,
            1,
            FamilyServiceKindV1::ResolveMirroredBlocks,
            FamilyServiceResultV1::MirroredBlocksResolved {
                candidates: vec![MirroredBlockCandidateFactV1 {
                    instance: make_instance(1, DEF_A, ObjectState::Normal, nan_xform),
                    revision: 10,
                }],
            },
        ))
        .expect_err("NaN transform in service reply must fail");
    assert_eq!(err_nan.code, ErrorCodeV1::NonFinite);
    assert_eq!(err_nan.field, FamilyFieldV1::Transform);

    let non_affine_xform = AffineTransform4x4 {
        rows: [
            [-1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.1, 1.0],
        ],
    };
    let err_bottom = s_nan
        .feed(service_reply_event(
            3,
            1,
            FamilyServiceKindV1::ResolveMirroredBlocks,
            FamilyServiceResultV1::MirroredBlocksResolved {
                candidates: vec![MirroredBlockCandidateFactV1 {
                    instance: make_instance(1, DEF_A, ObjectState::Normal, non_affine_xform),
                    revision: 10,
                }],
            },
        ))
        .expect_err("non-affine bottom row in service reply must fail");
    assert_eq!(err_bottom.code, ErrorCodeV1::InvalidTransform);

    // Rejected events in feed leave session watermark unchanged.
    let (mut s, _) = Session::begin(make_input(
        tbl,
        revs,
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
fn verify_preconditions_detects_stale_live_state_and_rejects_component_operands() {
    let mirror = AffineTransform4x4::mirror_plane_through_origin([1.0, 0.0, 0.0]).unwrap();
    let mut table = base_table();
    table
        .add_instance(make_instance(1, DEF_A, ObjectState::Normal, mirror))
        .unwrap();
    let mut revs = BTreeMap::new();
    revs.insert(1, 10);

    let (_, step) = Session::begin(make_input(
        table.clone(),
        revs.clone(),
        SelMirroredBlocksOptionsV1::default(),
    ))
    .expect("begin should succeed");
    let StepOutcomeV1::Ready { mut plan } = step.outcome else {
        panic!("expected Ready plan, got {:?}", step.outcome);
    };

    // Valid preconditions pass.
    assert!(plan
        .verify_preconditions(DOC_D, REV_7, &table, &revs)
        .is_ok());

    // Hidden live instance -> StaleRevision.
    let mut hidden_table = table.clone();
    hidden_table
        .set_instance_state(1, ObjectState::Hidden)
        .unwrap();
    assert_eq!(
        plan.verify_preconditions(DOC_D, REV_7, &hidden_table, &revs)
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    // Un-mirrored live instance -> StaleRevision.
    let mut unmirrored_table = table.clone();
    unmirrored_table
        .set_instance_transform(1, AffineTransform4x4::IDENTITY)
        .unwrap();
    assert_eq!(
        plan.verify_preconditions(DOC_D, REV_7, &unmirrored_table, &revs)
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    // Object revision mismatch -> StaleRevision.
    let mut stale_revs = revs.clone();
    stale_revs.insert(1, 99);
    assert_eq!(
        plan.verify_preconditions(DOC_D, REV_7, &table, &stale_revs)
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    // Replaced with NonInstanceObject -> StaleRevision.
    let mut non_inst_table = table.clone();
    non_inst_table.remove_instance(1).unwrap();
    non_inst_table
        .add_non_instance(make_non_instance(1, ObjectState::Normal))
        .unwrap();
    assert_eq!(
        plan.verify_preconditions(DOC_D, REV_7, &non_inst_table, &revs)
            .unwrap_err()
            .code,
        ErrorCodeV1::StaleRevision
    );

    // Removed altogether -> MissingObject.
    let mut missing_table = table.clone();
    missing_table.remove_instance(1).unwrap();
    assert_eq!(
        plan.verify_preconditions(DOC_D, REV_7, &missing_table, &revs)
            .unwrap_err()
            .code,
        ErrorCodeV1::MissingObject
    );

    // Whole-object selection plans must reject component references in expected_operands.
    plan.expected_operands = vec![OperandRefV1 {
        object_id: 1,
        revision: 10,
        component: Some(ComponentRefV1 {
            owner_id: 2,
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
