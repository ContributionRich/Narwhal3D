//! Integration tests for `other_commands::purge_session::v1` (#728).
//!
//! Exercises the real callable `v1::Session` producer across type-choice prompts,
//! bare-Enter no-type completion, Groups/Layers/Materials deletion planning
//! (reusing `narwhal_pure_core::purge_groups::unused_group_indices`), Linetypes
//! external-route isolation, unimplemented-option refusals, protected-row checks,
//! V1 schema/correlation/service-reply controls, resource bounds, non-finite
//! rejection, and independent concurrent sessions.

use narwhal_command_core::other_commands::purge_session::v1::{
    ActionV1, CPlaneFrameV1, ComponentKindV1, ComponentRefV1, CorrelationV1, ErrorCodeV1, ErrorV1,
    EventV1, EventValueV1, ExcludedPurgeTypeV1, FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1,
    FamilyPlanV1, FamilyPromptV1, FamilyServiceKindV1, FamilyServiceRequestV1,
    FamilyServiceResultV1, HistoryIntentV1, InputV1, LayerIdV1, OperandRefV1, ParsedInputV1,
    PlanV1, PurgeChoiceV1, PurgeOperationV1, PurgeTableTypeV1, ServiceCorrelationV1,
    ServiceReplyV1, Session, StepOutcomeV1, TableRowRefV1, MAX_OUTPUT_INSTANCES,
    MAX_TEXT_FIELD_BYTES, MAX_TOTAL_RECORDS, MSG_BLOCK_DEFINITIONS_UNIMPLEMENTED,
    MSG_NO_TYPE_CHOSEN, MSG_NO_UNUSED_GROUPS, MSG_NO_UNUSED_LAYERS, MSG_NO_UNUSED_MATERIALS,
    MSG_ONLY_ONE_LAYER, PURGE_CHOOSE_TYPE_PROMPT, SCHEMA_VERSION_V1,
};
use narwhal_pure_core::purge_groups::unused_group_indices;

const DOC_D: [u8; 16] = [17; 16];
const DOC_OTHER: [u8; 16] = [99; 16];
const SESSION_S: u64 = 41;
const REV_R: u64 = 7;

const L0: LayerIdV1 = [0x10; 16];
const L1: LayerIdV1 = [0x11; 16];
const L2: LayerIdV1 = [0x12; 16];

const G0: [u8; 16] = [0x20; 16];
const G1: [u8; 16] = [0x21; 16];
const G2: [u8; 16] = [0x22; 16];

const M0: [u8; 16] = [0x30; 16];
const M1: [u8; 16] = [0x31; 16];

fn id_from_u32(tag: u8, n: u32) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0] = tag;
    let bytes = n.to_be_bytes();
    out[12] = bytes[0];
    out[13] = bytes[1];
    out[14] = bytes[2];
    out[15] = bytes[3];
    out
}

fn corr(
    session_id: u64,
    request_id: u64,
    document_id: [u8; 16],
    document_revision: u64,
) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id,
        document_revision,
    }
}

fn row(
    table_type: PurgeTableTypeV1,
    row_id: [u8; 16],
    table_index: u32,
    used: bool,
    is_current: bool,
) -> TableRowRefV1 {
    TableRowRefV1 {
        table_type,
        row_id,
        table_index,
        used,
        is_current,
    }
}

fn sample_rows() -> Vec<TableRowRefV1> {
    vec![
        row(PurgeTableTypeV1::Layers, L0, 0, false, true),
        row(PurgeTableTypeV1::Layers, L1, 1, true, false),
        row(PurgeTableTypeV1::Layers, L2, 2, false, false),
        row(PurgeTableTypeV1::Groups, G0, 0, false, false),
        row(PurgeTableTypeV1::Groups, G1, 1, true, false),
        row(PurgeTableTypeV1::Groups, G2, 2, false, false),
        row(PurgeTableTypeV1::Materials, M0, 0, false, false),
        row(PurgeTableTypeV1::Materials, M1, 1, true, false),
    ]
}

fn begin_input(
    selected_type: Option<PurgeTableTypeV1>,
    current_layer_id: Option<LayerIdV1>,
    table_rows: Vec<TableRowRefV1>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: PurgeOperationV1::Purge,
            selected_type,
            current_layer_id,
            table_rows,
        },
    }
}

fn parsed_event(request_id: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, request_id, DOC_D, REV_R),
        value: EventValueV1::Parsed(value),
    }
}

fn resolved_reply(
    request_id: u64,
    service_request_id: u64,
    table_type: PurgeTableTypeV1,
    deletion_rows: Vec<TableRowRefV1>,
    protected_rows: Vec<TableRowRefV1>,
) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, request_id, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::ResolveUnusedRows,
            },
            result: FamilyServiceResultV1::UnusedRowsResolved {
                table_type,
                deletion_rows,
                protected_rows,
            },
        }),
    }
}

#[test]
fn begin_without_type_emits_zero_deletions_and_bare_enter_completes_without_undo() {
    for bare in [
        ParsedInputV1::Enter,
        ParsedInputV1::EnterNoType,
        ParsedInputV1::Text(String::new()),
        ParsedInputV1::Text("   ".to_owned()),
    ] {
        let (mut session, begin_step) =
            Session::begin(begin_input(None, Some(L0), sample_rows())).expect("begin purge");
        assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
        assert!(!session.is_closed());
        assert!(session.pending_service_request().is_none());
        match begin_step.outcome {
            StepOutcomeV1::AwaitInput {
                prompt:
                    FamilyPromptV1::ChoosePurgeType {
                        text,
                        available_types,
                        excluded_types,
                    },
                diagnostic,
                actions,
            } => {
                assert_eq!(text, PURGE_CHOOSE_TYPE_PROMPT);
                assert_eq!(
                    available_types,
                    vec![
                        PurgeTableTypeV1::Layers,
                        PurgeTableTypeV1::Groups,
                        PurgeTableTypeV1::Materials,
                    ]
                );
                assert_eq!(excluded_types.len(), 7);
                assert!(diagnostic.is_none());
                assert!(actions.is_empty());
            }
            other => panic!("expected AwaitInput choose-type prompt, got {other:?}"),
        }

        let end_step = session.feed(parsed_event(2, bare)).expect("bare enter");
        assert_eq!(end_step.schema_version, SCHEMA_VERSION_V1);
        assert!(session.is_closed());
        assert!(session.pending_service_request().is_none());
        match end_step.outcome {
            StepOutcomeV1::NoChange {
                reason: FamilyNoChangeV1::NoTypeChosen { code, message },
            } => {
                assert_eq!(code, ErrorCodeV1::NoTypeChosen);
                assert_eq!(message, MSG_NO_TYPE_CHOSEN);
            }
            other => panic!("expected NoChange(NoTypeChosen), got {other:?}"),
        }

        let after = session
            .feed(parsed_event(
                3,
                ParsedInputV1::ChooseType(PurgeChoiceV1::Groups),
            ))
            .expect_err("closed session must reject further feed");
        assert_eq!(after.code, ErrorCodeV1::AlreadyComplete);
    }
}

#[test]
fn groups_usage_facts_g0_g1_g2_used_g1_yield_deletion_plan_g0_g2_and_all_used_yields_no_history() {
    let group_rows = vec![
        row(PurgeTableTypeV1::Groups, G0, 0, false, false),
        row(PurgeTableTypeV1::Groups, G1, 1, true, false),
        row(PurgeTableTypeV1::Groups, G2, 2, false, false),
    ];
    let (mut session, begin_step) =
        Session::begin(begin_input(None, None, group_rows.clone())).expect("begin purge");
    assert!(matches!(
        begin_step.outcome,
        StepOutcomeV1::AwaitInput { .. }
    ));

    let req_step = session
        .feed(parsed_event(
            2,
            ParsedInputV1::ChooseType(PurgeChoiceV1::Groups),
        ))
        .expect("choose groups");
    let req = match req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService for Groups, got {other:?}"),
    };
    assert_eq!(req.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(req.correlation.service_request_id, 1);
    assert_eq!(req.correlation.kind, FamilyServiceKindV1::ResolveUnusedRows);
    assert_eq!(
        req.request,
        FamilyServiceRequestV1::ResolveUnusedRows {
            table_type: PurgeTableTypeV1::Groups,
            rows: group_rows.clone(),
            current_layer_id: None,
        }
    );

    // Reuse the existing pure_core backend selector: rows [G0, G1, G2], membership [1] -> [0, 2].
    let unused_indices = unused_group_indices(3, &[1]).expect("pure_core unused_group_indices");
    assert_eq!(unused_indices, vec![0, 2]);
    let deletion_rows: Vec<TableRowRefV1> = unused_indices
        .iter()
        .map(|&i| group_rows[i as usize])
        .collect();
    let protected_rows = vec![group_rows[1]];

    let ready_step = session
        .feed(resolved_reply(
            3,
            1,
            PurgeTableTypeV1::Groups,
            deletion_rows.clone(),
            protected_rows.clone(),
        ))
        .expect("resolved groups reply");
    assert!(session.is_closed());
    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan for Groups, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(plan.correlation, corr(SESSION_S, 3, DOC_D, REV_R));
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        plan.family,
        FamilyPlanV1::PurgeRows {
            table_type: PurgeTableTypeV1::Groups,
            current_layer_id: None,
            deletion_rows: vec![
                row(PurgeTableTypeV1::Groups, G0, 0, false, false),
                row(PurgeTableTypeV1::Groups, G2, 2, false, false),
            ],
            protected_rows: vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
        }
    );
    assert!(plan.validate().is_ok());

    // Changing cloned plan version to 2 must fail PlanV1::validate with UnsupportedVersion.
    let mut bad_plan = plan.clone();
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().expect_err("v2 plan").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // All-used Groups (preflight AND service-resolved) yield NoChange and zero history intent.
    let all_used_rows = vec![
        row(PurgeTableTypeV1::Groups, G0, 0, true, false),
        row(PurgeTableTypeV1::Groups, G1, 1, true, false),
        row(PurgeTableTypeV1::Groups, G2, 2, true, false),
    ];
    let (all_used_session, all_used_step) = Session::begin(begin_input(
        Some(PurgeTableTypeV1::Groups),
        None,
        all_used_rows,
    ))
    .expect("begin all-used groups");
    assert!(all_used_session.is_closed());
    assert_eq!(
        all_used_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NothingToPurge {
                table_type: PurgeTableTypeV1::Groups,
                message: MSG_NO_UNUSED_GROUPS.to_owned(),
            },
        }
    );

    // Service-resolved empty deletions also yields NoChange and zero history intent.
    let (mut svc_session, _) = Session::begin(begin_input(
        Some(PurgeTableTypeV1::Groups),
        None,
        group_rows,
    ))
    .expect("begin groups service");
    let svc_none = svc_session
        .feed(resolved_reply(
            2,
            1,
            PurgeTableTypeV1::Groups,
            Vec::new(),
            vec![
                row(PurgeTableTypeV1::Groups, G0, 0, true, false),
                row(PurgeTableTypeV1::Groups, G1, 1, true, false),
                row(PurgeTableTypeV1::Groups, G2, 2, true, false),
            ],
        ))
        .expect("all-used service reply");
    assert!(svc_session.is_closed());
    assert_eq!(
        svc_none.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NothingToPurge {
                table_type: PurgeTableTypeV1::Groups,
                message: MSG_NO_UNUSED_GROUPS.to_owned(),
            },
        }
    );
}

#[test]
fn layers_current_l0_used_l1_empty_l2_deletes_only_l2_and_linetypes_never_touches_other_tables() {
    let all_rows = sample_rows();
    let (mut session, _) =
        Session::begin(begin_input(None, Some(L0), all_rows)).expect("begin layers");
    let req_step = session
        .feed(parsed_event(2, ParsedInputV1::Text("La".to_owned())))
        .expect("choose Layers by unambiguous prefix");
    match &req_step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(
                request.request,
                FamilyServiceRequestV1::ResolveUnusedRows {
                    table_type: PurgeTableTypeV1::Layers,
                    rows: vec![
                        row(PurgeTableTypeV1::Layers, L0, 0, false, true),
                        row(PurgeTableTypeV1::Layers, L1, 1, true, false),
                        row(PurgeTableTypeV1::Layers, L2, 2, false, false),
                    ],
                    current_layer_id: Some(L0),
                }
            );
        }
        other => panic!("expected AwaitService for Layers, got {other:?}"),
    }

    let ready_step = session
        .feed(resolved_reply(
            3,
            1,
            PurgeTableTypeV1::Layers,
            vec![row(PurgeTableTypeV1::Layers, L2, 2, false, false)],
            vec![
                row(PurgeTableTypeV1::Layers, L0, 0, false, true),
                row(PurgeTableTypeV1::Layers, L1, 1, true, false),
            ],
        ))
        .expect("layers reply");
    assert!(session.is_closed());
    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan for Layers, got {other:?}"),
    };
    assert_eq!(
        plan.family,
        FamilyPlanV1::PurgeRows {
            table_type: PurgeTableTypeV1::Layers,
            current_layer_id: Some(L0),
            deletion_rows: vec![row(PurgeTableTypeV1::Layers, L2, 2, false, false)],
            protected_rows: vec![
                row(PurgeTableTypeV1::Layers, L0, 0, false, true),
                row(PurgeTableTypeV1::Layers, L1, 1, true, false),
            ],
        }
    );

    // Only one layer -> NoChange with exact message and zero service requests.
    let (one_layer_session, one_layer_step) = Session::begin(begin_input(
        Some(PurgeTableTypeV1::Layers),
        Some(L0),
        vec![row(PurgeTableTypeV1::Layers, L0, 0, false, true)],
    ))
    .expect("begin single layer");
    assert!(one_layer_session.is_closed());
    assert_eq!(
        one_layer_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NothingToPurge {
                table_type: PurgeTableTypeV1::Layers,
                message: MSG_ONLY_ONE_LAYER.to_owned(),
            },
        }
    );

    // All remaining layers used or current -> NoChange with MSG_NO_UNUSED_LAYERS.
    let (no_unused_layers_session, no_unused_layers_step) = Session::begin(begin_input(
        Some(PurgeTableTypeV1::Layers),
        Some(L0),
        vec![
            row(PurgeTableTypeV1::Layers, L0, 0, false, true),
            row(PurgeTableTypeV1::Layers, L1, 1, true, false),
        ],
    ))
    .expect("begin no unused layers");
    assert!(no_unused_layers_session.is_closed());
    assert_eq!(
        no_unused_layers_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NothingToPurge {
                table_type: PurgeTableTypeV1::Layers,
                message: MSG_NO_UNUSED_LAYERS.to_owned(),
            },
        }
    );

    // Materials also works cleanly and all-used emits NoChange.
    let (mut mat_session, _) =
        Session::begin(begin_input(None, Some(L0), sample_rows())).expect("begin materials");
    let mat_req = mat_session
        .feed(parsed_event(2, ParsedInputV1::Text("Materials".to_owned())))
        .expect("choose materials");
    assert!(matches!(
        mat_req.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let mat_ready = mat_session
        .feed(resolved_reply(
            3,
            1,
            PurgeTableTypeV1::Materials,
            vec![row(PurgeTableTypeV1::Materials, M0, 0, false, false)],
            vec![row(PurgeTableTypeV1::Materials, M1, 1, true, false)],
        ))
        .expect("materials reply");
    assert!(matches!(mat_ready.outcome, StepOutcomeV1::Ready { .. }));

    let (empty_mat_session, empty_mat_step) = Session::begin(begin_input(
        Some(PurgeTableTypeV1::Materials),
        None,
        vec![row(PurgeTableTypeV1::Materials, M1, 1, true, false)],
    ))
    .expect("begin all-used materials");
    assert!(empty_mat_session.is_closed());
    assert_eq!(
        empty_mat_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NothingToPurge {
                table_type: PurgeTableTypeV1::Materials,
                message: MSG_NO_UNUSED_MATERIALS.to_owned(),
            },
        }
    );

    // Selecting Linetypes never invokes Groups/Materials or emits any service/deletion plan.
    for linetype_event in [
        ParsedInputV1::ChooseType(PurgeChoiceV1::ExcludedType(ExcludedPurgeTypeV1::Linetypes)),
        ParsedInputV1::Text("Linetypes".to_owned()),
    ] {
        let (mut lt_session, _) =
            Session::begin(begin_input(None, Some(L0), sample_rows())).expect("begin linetypes");
        let lt_step = lt_session
            .feed(parsed_event(2, linetype_event))
            .expect("linetypes refusal");
        assert!(lt_session.is_closed());
        assert!(lt_session.pending_service_request().is_none());
        match lt_step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
                assert!(error.diagnostic.contains("Linetypes"));
            }
            other => panic!("expected terminal UnsupportedRoute for Linetypes, got {other:?}"),
        }
    }

    // Block Definitions and the remaining 5 unimplemented options refuse by name with UnsupportedPurgeType.
    let unimplemented = [
        ("Block Definitions", MSG_BLOCK_DEFINITIONS_UNIMPLEMENTED),
        (
            "Annotation Styles",
            "Purge: the Annotation Styles option is not implemented yet",
        ),
        (
            "Bitmaps",
            "Purge: the Bitmaps option is not implemented yet",
        ),
        (
            "Environments",
            "Purge: the Environments option is not implemented yet",
        ),
        (
            "Hatch Patterns",
            "Purge: the Hatch Patterns option is not implemented yet",
        ),
        (
            "Textures",
            "Purge: the Textures option is not implemented yet",
        ),
    ];
    for (opt_name, expected_msg) in unimplemented {
        let (mut s, _) =
            Session::begin(begin_input(None, Some(L0), sample_rows())).expect("begin unimpl");
        let step = s
            .feed(parsed_event(2, ParsedInputV1::Text(opt_name.to_owned())))
            .expect("refuse unimplemented");
        assert!(s.is_closed());
        assert!(s.pending_service_request().is_none());
        match step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.code, ErrorCodeV1::UnsupportedPurgeType);
                assert_eq!(error.diagnostic, expected_msg);
            }
            other => panic!("expected terminal refusal for {opt_name}, got {other:?}"),
        }
    }
}

#[test]
fn protected_current_or_used_row_deletion_is_rejected_without_state_change() {
    // Attempt to delete current layer L0 -> ProtectedTableRow, session stays intact.
    let (mut layer_session, _) = Session::begin(begin_input(
        Some(PurgeTableTypeV1::Layers),
        Some(L0),
        vec![
            row(PurgeTableTypeV1::Layers, L0, 0, false, true),
            row(PurgeTableTypeV1::Layers, L1, 1, true, false),
            row(PurgeTableTypeV1::Layers, L2, 2, false, false),
        ],
    ))
    .expect("begin layers");
    let before = layer_session.clone();

    let err_current = layer_session
        .feed(resolved_reply(
            2,
            1,
            PurgeTableTypeV1::Layers,
            vec![
                row(PurgeTableTypeV1::Layers, L0, 0, false, true),
                row(PurgeTableTypeV1::Layers, L2, 2, false, false),
            ],
            vec![row(PurgeTableTypeV1::Layers, L1, 1, true, false)],
        ))
        .expect_err("current layer deletion must be rejected");
    assert_eq!(err_current.code, ErrorCodeV1::ProtectedTableRow);
    assert_eq!(layer_session, before);

    // Attempt to delete used layer L1 -> ProtectedTableRow, session stays intact.
    let err_used_layer = layer_session
        .feed(resolved_reply(
            2,
            1,
            PurgeTableTypeV1::Layers,
            vec![row(PurgeTableTypeV1::Layers, L1, 1, true, false)],
            vec![
                row(PurgeTableTypeV1::Layers, L0, 0, false, true),
                row(PurgeTableTypeV1::Layers, L2, 2, false, false),
            ],
        ))
        .expect_err("used layer deletion must be rejected");
    assert_eq!(err_used_layer.code, ErrorCodeV1::ProtectedTableRow);
    assert_eq!(layer_session, before);

    // Corrected reply deleting only L2 still succeeds at request_id 2!
    let ok = layer_session
        .feed(resolved_reply(
            2,
            1,
            PurgeTableTypeV1::Layers,
            vec![row(PurgeTableTypeV1::Layers, L2, 2, false, false)],
            vec![
                row(PurgeTableTypeV1::Layers, L0, 0, false, true),
                row(PurgeTableTypeV1::Layers, L1, 1, true, false),
            ],
        ))
        .expect("corrected layer reply");
    assert!(matches!(ok.outcome, StepOutcomeV1::Ready { .. }));

    // Direct PlanV1::validate rejects current/used layer, empty deletions, and non-empty consume_ids.
    let bad_plan_current = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::PurgeRows {
            table_type: PurgeTableTypeV1::Layers,
            current_layer_id: Some(L0),
            deletion_rows: vec![row(PurgeTableTypeV1::Layers, L0, 0, false, false)],
            protected_rows: vec![row(PurgeTableTypeV1::Layers, L2, 2, false, false)],
        },
    };
    assert_eq!(
        bad_plan_current
            .validate()
            .expect_err("current_layer_id")
            .code,
        ErrorCodeV1::ProtectedTableRow
    );

    let bad_plan_all_layers = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::PurgeRows {
            table_type: PurgeTableTypeV1::Layers,
            current_layer_id: None,
            deletion_rows: vec![row(PurgeTableTypeV1::Layers, L2, 2, false, false)],
            protected_rows: Vec::new(),
        },
    };
    assert_eq!(
        bad_plan_all_layers
            .validate()
            .expect_err("last layer protected")
            .code,
        ErrorCodeV1::ProtectedTableRow
    );

    let bad_plan_empty = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::PurgeRows {
            table_type: PurgeTableTypeV1::Groups,
            current_layer_id: None,
            deletion_rows: Vec::new(),
            protected_rows: vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
        },
    };
    assert_eq!(
        bad_plan_empty.validate().expect_err("empty deletions").code,
        ErrorCodeV1::NoTypeChosen
    );

    let bad_plan_consume = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: vec![[1; 16]],
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::PurgeRows {
            table_type: PurgeTableTypeV1::Groups,
            current_layer_id: None,
            deletion_rows: vec![row(PurgeTableTypeV1::Groups, G0, 0, false, false)],
            protected_rows: vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
        },
    };
    assert_eq!(
        bad_plan_consume
            .validate()
            .expect_err("non-empty consume_ids")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );
}

#[test]
fn v1_contract_controls_versions_identity_correlation_and_invalid_input_retries() {
    // begin with schema_version=2 returns UnsupportedVersion and no Session.
    let mut v2_input = begin_input(None, Some(L0), sample_rows());
    v2_input.schema_version = 2;
    assert_eq!(
        Session::begin(v2_input).expect_err("v2 begin").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // begin with request_id != 1, session_id=0, or nil document_id fails.
    let mut bad_req = begin_input(None, Some(L0), sample_rows());
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).expect_err("req!=1").code,
        ErrorCodeV1::OutOfOrderRequest
    );
    let mut bad_sid = begin_input(None, Some(L0), sample_rows());
    bad_sid.correlation.session_id = 0;
    assert_eq!(
        Session::begin(bad_sid).expect_err("sid=0").code,
        ErrorCodeV1::InvalidIdentity
    );
    let mut bad_doc = begin_input(None, Some(L0), sample_rows());
    bad_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(bad_doc).expect_err("nil doc").code,
        ErrorCodeV1::InvalidIdentity
    );

    // Live session at AwaitTypeChoice (no-service phase).
    let (mut session, begin_step) =
        Session::begin(begin_input(None, Some(L0), sample_rows())).expect("begin S=41");
    assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
    let snapshot_open = session.clone();

    // Version 2 event leaves exact state and watermark intact.
    let mut ev_v2 = parsed_event(2, ParsedInputV1::ChooseType(PurgeChoiceV1::Groups));
    ev_v2.schema_version = 2;
    assert_eq!(
        session.feed(ev_v2).expect_err("v2 event").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_open);

    // Wrong document_id, wrong session_id, stale revision, duplicate/out-of-order request, oversized text.
    let mut ev_doc = parsed_event(2, ParsedInputV1::ChooseType(PurgeChoiceV1::Groups));
    ev_doc.correlation.document_id = DOC_OTHER;
    assert_eq!(
        session.feed(ev_doc).expect_err("wrong doc").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_open);

    let mut ev_sess = parsed_event(2, ParsedInputV1::ChooseType(PurgeChoiceV1::Groups));
    ev_sess.correlation.session_id = SESSION_S + 1;
    assert_eq!(
        session.feed(ev_sess).expect_err("wrong session").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_open);

    let mut ev_rev = parsed_event(2, ParsedInputV1::ChooseType(PurgeChoiceV1::Groups));
    ev_rev.correlation.document_revision = REV_R + 1;
    assert_eq!(
        session.feed(ev_rev).expect_err("stale rev").code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_open);

    assert_eq!(
        session
            .feed(parsed_event(1, ParsedInputV1::Enter))
            .expect_err("duplicate req 1")
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(session, snapshot_open);

    assert_eq!(
        session
            .feed(parsed_event(3, ParsedInputV1::Enter))
            .expect_err("out-of-order req 3")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, snapshot_open);

    assert_eq!(
        session
            .feed(parsed_event(
                2,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_FIELD_BYTES + 1)),
            ))
            .expect_err("oversized text")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session, snapshot_open);

    // Unsolicited service reply in live no-service phase -> UnexpectedService without advancement.
    assert_eq!(
        session
            .feed(resolved_reply(
                2,
                1,
                PurgeTableTypeV1::Groups,
                Vec::new(),
                Vec::new(),
            ))
            .expect_err("unsolicited reply")
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session, snapshot_open);

    // Invalid-input retries at request 2 and 3 advance watermark cleanly while staying at prompt.
    for (req_id, bad_input) in [
        (2u64, ParsedInputV1::Text("Layers=1".to_owned())), // mode option rejects value
        (3u64, ParsedInputV1::Text("BogusOption".to_owned())),
        (4u64, ParsedInputV1::Point([1.0, 2.0, 3.0])),
    ] {
        let retry = session
            .feed(parsed_event(req_id, bad_input))
            .expect("retryable diagnostic");
        assert!(!session.is_closed());
        assert_eq!(session.last_request_id(), req_id);
        match retry.outcome {
            StepOutcomeV1::AwaitInput { diagnostic, .. } => {
                assert!(diagnostic.expect("diagnostic").retryable);
            }
            other => panic!("expected AwaitInput retry, got {other:?}"),
        }
    }

    // Choose Groups at request 5 -> AwaitService with service_request_id Q=1.
    let step_svc = session
        .feed(parsed_event(
            5,
            ParsedInputV1::ChooseType(PurgeChoiceV1::Groups),
        ))
        .expect("choose groups after retries");
    assert!(matches!(
        step_svc.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let snapshot_awaiting = session.clone();

    // Pending service reply controls: v2, wrong Q, wrong session, wrong revision, wrong kind, non-cancel parsed.
    let mut reply_v2 = resolved_reply(
        6,
        1,
        PurgeTableTypeV1::Groups,
        vec![row(PurgeTableTypeV1::Groups, G0, 0, false, false)],
        vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
    );
    if let EventValueV1::ServiceReply(ref mut r) = reply_v2.value {
        r.schema_version = 2;
    }
    assert_eq!(
        session.feed(reply_v2).expect_err("v2 reply").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_awaiting);

    assert_eq!(
        session
            .feed(resolved_reply(
                6,
                2,
                PurgeTableTypeV1::Groups,
                vec![row(PurgeTableTypeV1::Groups, G0, 0, false, false)],
                vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
            ))
            .expect_err("wrong Q")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting);

    let mut reply_wrong_sess = resolved_reply(
        6,
        1,
        PurgeTableTypeV1::Groups,
        vec![row(PurgeTableTypeV1::Groups, G0, 0, false, false)],
        vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
    );
    if let EventValueV1::ServiceReply(ref mut r) = reply_wrong_sess.value {
        r.correlation.session_id = SESSION_S + 9;
    }
    assert_eq!(
        session
            .feed(reply_wrong_sess)
            .expect_err("wrong reply sess")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting);

    let mut reply_wrong_rev = resolved_reply(
        6,
        1,
        PurgeTableTypeV1::Groups,
        vec![row(PurgeTableTypeV1::Groups, G0, 0, false, false)],
        vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
    );
    if let EventValueV1::ServiceReply(ref mut r) = reply_wrong_rev.value {
        r.correlation.base_revision = REV_R + 1;
    }
    assert_eq!(
        session
            .feed(reply_wrong_rev)
            .expect_err("wrong reply rev")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting);

    let mut reply_wrong_kind = resolved_reply(
        6,
        1,
        PurgeTableTypeV1::Groups,
        vec![row(PurgeTableTypeV1::Groups, G0, 0, false, false)],
        vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
    );
    if let EventValueV1::ServiceReply(ref mut r) = reply_wrong_kind.value {
        r.correlation.kind = FamilyServiceKindV1::UnexpectedKindControl;
    }
    assert_eq!(
        session
            .feed(reply_wrong_kind)
            .expect_err("wrong reply kind")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting);

    assert_eq!(
        session
            .feed(resolved_reply(
                6,
                1,
                PurgeTableTypeV1::Materials,
                vec![row(PurgeTableTypeV1::Materials, M0, 0, false, false)],
                vec![row(PurgeTableTypeV1::Materials, M1, 1, true, false)],
            ))
            .expect_err("wrong reply table_type")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_awaiting);

    assert_eq!(
        session
            .feed(parsed_event(6, ParsedInputV1::Enter))
            .expect_err("parsed while awaiting service")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, snapshot_awaiting);

    // Corrected version-1 reply at request 6 succeeds once.
    let ready = session
        .feed(resolved_reply(
            6,
            1,
            PurgeTableTypeV1::Groups,
            vec![
                row(PurgeTableTypeV1::Groups, G0, 0, false, false),
                row(PurgeTableTypeV1::Groups, G2, 2, false, false),
            ],
            vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
        ))
        .expect("corrected reply succeeds");
    assert!(matches!(ready.outcome, StepOutcomeV1::Ready { .. }));
    assert!(session.is_closed());

    // Duplicate reply cannot emit a second plan.
    assert_eq!(
        session
            .feed(resolved_reply(
                7,
                1,
                PurgeTableTypeV1::Groups,
                vec![row(PurgeTableTypeV1::Groups, G0, 0, false, false)],
                vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
            ))
            .expect_err("closed session rejects duplicate")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn cancellation_and_two_independent_sessions_preserve_isolation() {
    let mut input_a = begin_input(None, Some(L0), sample_rows());
    input_a.correlation.session_id = 41;
    let mut input_b = begin_input(None, Some(L0), sample_rows());
    input_b.correlation.session_id = 42;

    let (mut sa, _) = Session::begin(input_a).expect("begin A");
    let (mut sb, _) = Session::begin(input_b).expect("begin B");

    // Cancel A in AwaitTypeChoice; B stays open at watermark 1.
    let cancel_a = sa
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(41, 2, DOC_D, REV_R),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .expect("cancel A");
    assert_eq!(cancel_a.outcome, StepOutcomeV1::Cancelled);
    assert!(sa.is_closed());
    assert!(!sb.is_closed());
    assert_eq!(sb.last_request_id(), 1);

    // B chooses Materials -> service_request_id == 1 independently, then cancels while awaiting service.
    let svc_b = sb
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(42, 2, DOC_D, REV_R),
            value: EventValueV1::Parsed(ParsedInputV1::ChooseType(PurgeChoiceV1::Materials)),
        })
        .expect("B chooses Materials");
    match svc_b.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.correlation.session_id, 42);
            assert_eq!(request.correlation.service_request_id, 1);
        }
        other => panic!("expected B AwaitService, got {other:?}"),
    }
    let cancel_b = sb
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(42, 3, DOC_D, REV_R),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .expect("cancel B while awaiting service");
    assert_eq!(cancel_b.outcome, StepOutcomeV1::Cancelled);
    assert!(sb.is_closed());

    // Service NamedRefusal closes session with terminal Refused.
    let (mut sc, _) = Session::begin(begin_input(
        Some(PurgeTableTypeV1::Groups),
        None,
        sample_rows(),
    ))
    .expect("begin C");
    let refused = sc
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 2, DOC_D, REV_R),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_S,
                    service_request_id: 1,
                    document_id: DOC_D,
                    base_revision: REV_R,
                    kind: FamilyServiceKindV1::ResolveUnusedRows,
                },
                result: FamilyServiceResultV1::NamedRefusal {
                    error: ErrorV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        code: ErrorCodeV1::UnsupportedRoute,
                        correlation: Some(corr(SESSION_S, 2, DOC_D, REV_R)),
                        field: FamilyFieldV1::ServiceReply,
                        diagnostic: "backend table lock active".to_owned(),
                        retryable: false,
                    },
                },
            }),
        })
        .expect("named refusal");
    assert!(sc.is_closed());
    assert!(matches!(
        refused.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));
}

#[test]
fn resource_bounds_and_non_finite_values_are_enforced_at_exact_limits() {
    // Non-finite CPlaneFrameV1 at begin -> NonFinite.
    let mut nan_frame = begin_input(None, Some(L0), sample_rows());
    nan_frame.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(nan_frame).expect_err("NaN frame").code,
        ErrorCodeV1::NonFinite
    );

    // Non-finite Point / Scalar in feed -> NonFinite without advancing watermark.
    let (mut live, _) =
        Session::begin(begin_input(None, Some(L0), sample_rows())).expect("begin live");
    assert_eq!(
        live.feed(parsed_event(
            2,
            ParsedInputV1::Point([f64::INFINITY, 0.0, 0.0])
        ))
        .expect_err("inf point")
        .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(live.last_request_id(), 1);
    assert_eq!(
        live.feed(parsed_event(2, ParsedInputV1::Scalar(f64::NAN)))
            .expect_err("nan scalar")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(live.last_request_id(), 1);

    // Exact text field bound (16,384 bytes) admitted; bound + 1 (16,385 bytes) rejected.
    let mut exact_text = " ".repeat(MAX_TEXT_FIELD_BYTES - "Groups".len());
    exact_text.push_str("Groups");
    assert_eq!(exact_text.len(), MAX_TEXT_FIELD_BYTES);
    let exact_step = live
        .feed(parsed_event(2, ParsedInputV1::Text(exact_text)))
        .expect("16,384-byte text admitted");
    assert!(matches!(
        exact_step.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));

    // Nil component owner -> InvalidIdentity.
    let mut nil_comp = begin_input(None, Some(L0), sample_rows());
    nil_comp.operands.push(OperandRefV1 {
        object_id: [1; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [0; 16],
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: 1,
        }),
    });
    assert_eq!(
        Session::begin(nil_comp).expect_err("nil component").code,
        ErrorCodeV1::InvalidIdentity
    );

    // Exact MAX_TOTAL_RECORDS / MAX_OUTPUT_INSTANCES (65,536) in table_rows + UnusedRowsResolved admitted; +1 rejected.
    let max_group_rows: Vec<TableRowRefV1> = (0..MAX_TOTAL_RECORDS as u32)
        .map(|i| {
            row(
                PurgeTableTypeV1::Groups,
                id_from_u32(0x40, i + 1),
                i,
                false,
                false,
            )
        })
        .collect();
    let (mut max_session, max_begin) = Session::begin(begin_input(
        Some(PurgeTableTypeV1::Groups),
        None,
        max_group_rows.clone(),
    ))
    .expect("exact 65,536 rows admitted");
    assert!(matches!(
        max_begin.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));

    let max_ready = max_session
        .feed(resolved_reply(
            2,
            1,
            PurgeTableTypeV1::Groups,
            max_group_rows.clone(),
            Vec::new(),
        ))
        .expect("exact 65,536 output instances admitted");
    match max_ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(
                match &plan.family {
                    FamilyPlanV1::PurgeRows { deletion_rows, .. } => deletion_rows.len(),
                },
                MAX_OUTPUT_INSTANCES
            );
            assert!(plan.validate().is_ok());
        }
        other => panic!("expected Ready at exact bound, got {other:?}"),
    }

    let mut over_rows = max_group_rows;
    over_rows.push(row(
        PurgeTableTypeV1::Groups,
        id_from_u32(0x40, (MAX_TOTAL_RECORDS + 1) as u32),
        MAX_TOTAL_RECORDS as u32,
        false,
        false,
    ));
    assert_eq!(
        Session::begin(begin_input(Some(PurgeTableTypeV1::Groups), None, over_rows))
            .expect_err("65,537 rows rejected")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    let actions: Vec<ActionV1> = Vec::new();
    assert!(actions.is_empty());
}

#[test]
fn review_hardening_snapshot_flags_indices_refusal_correlation_and_bounded_diagnostic() {
    // 1. Reply clearing `used` / `is_current` on snapshot-protected rows (even with current_layer_id = None)
    //    must be rejected with ProtectedTableRow; deleting only L2 still succeeds.
    let (mut layer_session, _) = Session::begin(begin_input(
        Some(PurgeTableTypeV1::Layers),
        None,
        vec![
            row(PurgeTableTypeV1::Layers, L0, 0, false, true),
            row(PurgeTableTypeV1::Layers, L1, 1, true, false),
            row(PurgeTableTypeV1::Layers, L2, 2, false, false),
        ],
    ))
    .expect("begin layers without explicit current_layer_id");
    let before = layer_session.clone();

    let forged = layer_session
        .feed(resolved_reply(
            2,
            1,
            PurgeTableTypeV1::Layers,
            vec![
                row(PurgeTableTypeV1::Layers, L0, 0, false, false),
                row(PurgeTableTypeV1::Layers, L1, 1, false, false),
            ],
            vec![row(PurgeTableTypeV1::Layers, L2, 2, false, false)],
        ))
        .expect_err("reply clearing snapshot protection flags must be rejected");
    assert_eq!(forged.code, ErrorCodeV1::ProtectedTableRow);
    assert_eq!(layer_session, before);

    // 2. Reply changing a row's snapshot table_index must be rejected with ReplyMismatch.
    let wrong_idx = layer_session
        .feed(resolved_reply(
            2,
            1,
            PurgeTableTypeV1::Layers,
            vec![row(PurgeTableTypeV1::Layers, L2, 0, false, false)],
            vec![
                row(PurgeTableTypeV1::Layers, L0, 0, false, true),
                row(PurgeTableTypeV1::Layers, L1, 1, true, false),
            ],
        ))
        .expect_err("mismatched table_index must be rejected");
    assert_eq!(wrong_idx.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(layer_session, before);

    let ok_l2 = layer_session
        .feed(resolved_reply(
            2,
            1,
            PurgeTableTypeV1::Layers,
            vec![row(PurgeTableTypeV1::Layers, L2, 2, false, false)],
            vec![
                row(PurgeTableTypeV1::Layers, L0, 0, false, true),
                row(PurgeTableTypeV1::Layers, L1, 1, true, false),
            ],
        ))
        .expect("deleting only L2 still succeeds");
    assert!(matches!(ok_l2.outcome, StepOutcomeV1::Ready { .. }));

    // 3. PlanV1::validate rejects cross-list duplicate table_index.
    let dup_index_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::PurgeRows {
            table_type: PurgeTableTypeV1::Groups,
            current_layer_id: None,
            deletion_rows: vec![row(PurgeTableTypeV1::Groups, G0, 1, false, false)],
            protected_rows: vec![row(PurgeTableTypeV1::Groups, G1, 1, true, false)],
        },
    };
    assert_eq!(
        dup_index_plan
            .validate()
            .expect_err("duplicate table_index across lists")
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    // 4. NamedRefusal with mismatched error.correlation is rejected before advancing.
    let (mut ref_session, _) = Session::begin(begin_input(
        Some(PurgeTableTypeV1::Groups),
        None,
        sample_rows(),
    ))
    .expect("begin refusal check");
    let ref_before = ref_session.clone();
    let bad_refusal = ref_session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 2, DOC_D, REV_R),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_S,
                    service_request_id: 1,
                    document_id: DOC_D,
                    base_revision: REV_R,
                    kind: FamilyServiceKindV1::ResolveUnusedRows,
                },
                result: FamilyServiceResultV1::NamedRefusal {
                    error: ErrorV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        code: ErrorCodeV1::UnsupportedRoute,
                        correlation: Some(corr(SESSION_S, 99, DOC_OTHER, REV_R)),
                        field: FamilyFieldV1::ServiceReply,
                        diagnostic: "mismatched error correlation".to_owned(),
                        retryable: false,
                    },
                },
            }),
        })
        .expect_err("mismatched NamedRefusal error correlation");
    assert_eq!(bad_refusal.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(ref_session, ref_before);

    // 5. Max-length unknown option text keeps retry ErrorV1.diagnostic within MAX_TEXT_FIELD_BYTES.
    let (mut text_session, _) =
        Session::begin(begin_input(None, Some(L0), sample_rows())).expect("begin max unknown text");
    let step = text_session
        .feed(parsed_event(
            2,
            ParsedInputV1::Text("x".repeat(MAX_TEXT_FIELD_BYTES)),
        ))
        .expect("max-length unknown text retries");
    match step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert!(err.retryable);
            assert!(err.diagnostic.len() <= MAX_TEXT_FIELD_BYTES);
        }
        other => panic!("expected retry AwaitInput, got {other:?}"),
    }
}
