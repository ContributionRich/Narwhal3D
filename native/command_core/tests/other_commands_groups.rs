//! Integration tests for `other_commands::groups::v1` (#721).
//!
//! Exercises the real callable `v1::Session` producer across all six group-family
//! commands (`Group`, `AddToGroup`, `RemoveFromGroup`, `SetGroupName`, `Ungroup`,
//! `UngroupAll`), V1 schema/correlation/service-reply controls, resource bounds,
//! non-finite rejection, and independent concurrent sessions.

use narwhal_command_core::other_commands::groups::v1::{
    ActionV1, CPlaneFrameV1, ComponentKindV1, ComponentRefV1, CorrelationV1, ErrorCodeV1, ErrorV1,
    EventV1, EventValueV1, FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1, FamilyOptionActionV1,
    FamilyPlanV1, FamilyPromptV1, FamilyServiceKindV1, FamilyServiceRequestV1,
    FamilyServiceResultV1, GroupFactV1, GroupIdV1, GroupOperationV1, GroupOptionsV1, GroupRenameV1,
    HistoryIntentV1, InputV1, MembershipV1, NewGroupV1, ObjectFactV1, ObjectIdV1, OperandRefV1,
    ParsedInputV1, PlanV1, ServiceCorrelationV1, ServiceReplyV1, Session, StepOutcomeV1,
    TargetGroupRefV1, UngroupedCopyV1, MAX_AGGREGATE_PAYLOAD_BYTES, MAX_OUTPUT_INSTANCES,
    MAX_TEXT_FIELD_BYTES, MAX_TOTAL_RECORDS, SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [17; 16];
const DOC_OTHER: [u8; 16] = [99; 16];
const SESSION_S: u64 = 41;
const REV_R: u64 = 7;

const OBJ_A: ObjectIdV1 = [0xA1; 16];
const OBJ_B: ObjectIdV1 = [0xB2; 16];
const OBJ_C: ObjectIdV1 = [0xC3; 16];
const OBJ_D: ObjectIdV1 = [0xD4; 16];
const OBJ_STALE: ObjectIdV1 = [0xEE; 16];

const GRP_0: GroupIdV1 = [0x10; 16];
const GRP_1: GroupIdV1 = [0x11; 16];
const GRP_2: GroupIdV1 = [0x12; 16];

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

fn op(id: ObjectIdV1) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id,
        revision: REV_R,
        component: None,
    }
}

fn obj(id: ObjectIdV1, name: &str, memberships: &[GroupIdV1]) -> ObjectFactV1 {
    ObjectFactV1 {
        id,
        name: name.to_owned(),
        memberships: memberships.to_vec(),
    }
}

fn grp(id: GroupIdV1, index: u32, name: &str) -> GroupFactV1 {
    GroupFactV1 {
        id,
        index,
        name: name.to_owned(),
    }
}

fn begin_input(
    operation: GroupOperationV1,
    operands: Vec<OperandRefV1>,
    objects: Vec<ObjectFactV1>,
    groups: Vec<GroupFactV1>,
    copy: bool,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, DOC_D, REV_R),
        operands,
        frame: None,
        family: FamilyInputV1 {
            operation,
            objects,
            groups,
            options: GroupOptionsV1 { copy },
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

fn service_reply_event(
    request_id: u64,
    service_request_id: u64,
    group_ids: Vec<GroupIdV1>,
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
                kind: FamilyServiceKindV1::ResolveGroupTarget,
            },
            result: FamilyServiceResultV1::GroupTargetResolved { group_ids },
        }),
    }
}

#[test]
fn ungroup_all_witness_g0_ab_g1_bc_unrelated_g2_d_seeded_by_a() {
    let objects = vec![
        obj(OBJ_A, "A", &[GRP_0]),
        obj(OBJ_B, "B", &[GRP_0, GRP_1]),
        obj(OBJ_C, "C", &[GRP_1]),
        obj(OBJ_D, "D", &[GRP_2]),
    ];
    let groups = vec![
        grp(GRP_0, 0, "G0"),
        grp(GRP_1, 1, "G1"),
        grp(GRP_2, 2, "G2"),
    ];
    let (mut session, step) = Session::begin(begin_input(
        GroupOperationV1::UngroupAll,
        vec![op(OBJ_A)],
        objects,
        groups,
        false,
    ))
    .expect("begin UngroupAll");

    assert_eq!(step.schema_version, SCHEMA_VERSION_V1);
    assert!(session.is_closed());
    assert!(session.pending_service_request().is_none());

    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    plan.validate().expect("emitted plan validates");

    match &plan.family {
        FamilyPlanV1::GroupChanges {
            group_creations,
            group_renames,
            membership_adds,
            membership_removes,
            copy_requests,
        } => {
            assert!(group_creations.is_empty());
            assert!(group_renames.is_empty());
            assert!(membership_adds.is_empty());
            assert!(copy_requests.is_empty());
            assert_eq!(
                membership_removes,
                &vec![
                    MembershipV1 {
                        object_id: OBJ_A,
                        group_id: GRP_0,
                    },
                    MembershipV1 {
                        object_id: OBJ_B,
                        group_id: GRP_0,
                    },
                    MembershipV1 {
                        object_id: OBJ_B,
                        group_id: GRP_1,
                    },
                    MembershipV1 {
                        object_id: OBJ_C,
                        group_id: GRP_1,
                    },
                ]
            );
            assert!(!membership_removes
                .iter()
                .any(|m| m.object_id == OBJ_D || m.group_id == GRP_2));
        }
    }

    let after_close = session
        .feed(parsed_event(2, ParsedInputV1::Enter))
        .expect_err("closed zero-step session must not emit a second Ready");
    assert_eq!(after_close.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn ungroup_detaches_only_selected_objects_and_handles_ungrouped_or_stale_selection() {
    let objects = vec![
        obj(OBJ_A, "A", &[GRP_0]),
        obj(OBJ_B, "B", &[GRP_0]),
        obj(OBJ_D, "D", &[]),
    ];
    let groups = vec![grp(GRP_0, 0, "G0")];

    let (mut session, step) = Session::begin(begin_input(
        GroupOperationV1::Ungroup,
        vec![op(OBJ_A)],
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin Ungroup");
    assert!(session.is_closed());
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    plan.validate().expect("valid plan");
    match &plan.family {
        FamilyPlanV1::GroupChanges {
            membership_removes, ..
        } => {
            assert_eq!(
                membership_removes,
                &vec![MembershipV1 {
                    object_id: OBJ_A,
                    group_id: GRP_0,
                }]
            );
        }
    }
    assert_eq!(
        session
            .feed(parsed_event(2, ParsedInputV1::Enter))
            .expect_err("closed Ungroup")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    let (mut no_change_session, no_change_step) = Session::begin(begin_input(
        GroupOperationV1::Ungroup,
        vec![op(OBJ_D)],
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin Ungroup on ungrouped object");
    assert!(no_change_session.is_closed());
    assert!(matches!(
        no_change_step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NotInAnyGroup { .. }
        }
    ));
    assert_eq!(
        no_change_session
            .feed(parsed_event(2, ParsedInputV1::Enter))
            .expect_err("closed NoChange")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    let (stale_session, stale_step) = Session::begin(begin_input(
        GroupOperationV1::Ungroup,
        vec![op(OBJ_STALE)],
        objects,
        groups,
        false,
    ))
    .expect("begin Ungroup with stale selection");
    assert!(stale_session.is_closed());
    match stale_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::EmptyResolvedSelection);
        }
        other => panic!("expected terminal EmptyResolvedSelection, got {other:?}"),
    }
}

#[test]
fn group_creates_next_free_group_name_dedups_operands_and_refuses_stale_selection() {
    let objects = vec![obj(OBJ_A, "A", &[]), obj(OBJ_B, "B", &[])];
    let groups = vec![grp(GRP_0, 0, "Group0")];

    let (mut session, step) = Session::begin(begin_input(
        GroupOperationV1::Group,
        vec![op(OBJ_A), op(OBJ_B), op(OBJ_A)],
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin Group");
    assert!(session.is_closed());
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    plan.validate().expect("valid Group plan");
    assert!(plan.consume_ids.is_empty());
    match &plan.family {
        FamilyPlanV1::GroupChanges {
            group_creations,
            group_renames,
            membership_adds,
            membership_removes,
            copy_requests,
        } => {
            assert!(group_renames.is_empty());
            assert!(membership_adds.is_empty());
            assert!(membership_removes.is_empty());
            assert!(copy_requests.is_empty());
            assert_eq!(
                group_creations,
                &vec![NewGroupV1 {
                    local_result_token: 1,
                    name: "Group1".to_owned(),
                    members: vec![OBJ_A, OBJ_B],
                }]
            );
        }
    }
    assert_eq!(
        session
            .feed(parsed_event(2, ParsedInputV1::Enter))
            .expect_err("closed Group")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    let (stale_session, stale_step) = Session::begin(begin_input(
        GroupOperationV1::Group,
        vec![op(OBJ_STALE)],
        objects,
        groups,
        false,
    ))
    .expect("begin Group with stale selection");
    assert!(stale_session.is_closed());
    match stale_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::EmptyResolvedSelection);
        }
        other => panic!("expected Refused EmptyResolvedSelection, got {other:?}"),
    }
}

#[test]
fn add_to_group_idempotence_stale_names_and_duplicate_target_refusal() {
    // 1. AddToGroup A twice creates one membership edge.
    let objects = vec![obj(OBJ_A, "A", &[]), obj(OBJ_B, "B", &[GRP_0])];
    let groups = vec![grp(GRP_0, 0, "G0")];

    let (mut session, step1) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        Vec::new(),
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin AddToGroup");
    assert!(!session.is_closed());
    assert!(matches!(
        step1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjectsToAdd { .. },
            ..
        }
    ));

    // Select A twice in one batch, then stage A again, then confirm.
    let step2 = session
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::ObjectSelection(vec![OBJ_A, OBJ_A])),
        ))
        .expect("stage A twice");
    match step2.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjectsToAdd { staged_ids, .. },
            diagnostic: None,
            ..
        } => assert_eq!(staged_ids, vec![OBJ_A]),
        other => panic!("expected staged [A], got {other:?}"),
    }

    let step3 = session
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection),
        ))
        .expect("confirm selection");
    assert!(matches!(
        step3.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectTargetGroupForAdd { .. },
            ..
        }
    ));

    let step4 = session
        .feed(parsed_event(
            4,
            ParsedInputV1::Family(FamilyOptionActionV1::TargetGroup(TargetGroupRefV1::ByName(
                "G0".to_owned(),
            ))),
        ))
        .expect("target G0");
    let req_id = match step4.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, SCHEMA_VERSION_V1);
            match &request.request {
                FamilyServiceRequestV1::ResolveGroupTarget {
                    target_name,
                    ordered_object_ids,
                    ..
                } => {
                    assert_eq!(target_name, "G0");
                    assert_eq!(ordered_object_ids, &vec![OBJ_A]);
                }
            }
            request.correlation.service_request_id
        }
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let step5 = session
        .feed(service_reply_event(5, req_id, vec![GRP_0]))
        .expect("resolve target G0");
    assert!(session.is_closed());
    let plan = match step5.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    plan.validate().expect("valid AddToGroup plan");
    match &plan.family {
        FamilyPlanV1::GroupChanges {
            group_creations,
            membership_adds,
            ..
        } => {
            assert!(group_creations.is_empty());
            assert_eq!(
                membership_adds,
                &vec![MembershipV1 {
                    object_id: OBJ_A,
                    group_id: GRP_0,
                }]
            );
        }
    }

    // 2. Stale object names resolving to no IDs create no empty group.
    let (mut stale_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        Vec::new(),
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin AddToGroup stale");
    let stale_diag = stale_sess
        .feed(parsed_event(
            2,
            ParsedInputV1::Text("GhostObject".to_owned()),
        ))
        .expect("stale name diagnostic");
    match stale_diag.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjectsToAdd { staged_ids, .. },
            diagnostic: Some(err),
            ..
        } => {
            assert!(staged_ids.is_empty());
            assert!(err.retryable);
            assert_eq!(err.code, ErrorCodeV1::EmptyResolvedSelection);
        }
        other => panic!("expected retryable EmptyResolvedSelection, got {other:?}"),
    }
    let stale_end = stale_sess
        .feed(parsed_event(3, ParsedInputV1::Enter))
        .expect("confirm empty selection refuses");
    assert!(stale_sess.is_closed());
    match stale_end.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::EmptyResolvedSelection);
        }
        other => panic!("expected Refused EmptyResolvedSelection, got {other:?}"),
    }

    // 3. Duplicate target names refuse.
    let dup_groups = vec![grp(GRP_0, 0, "Dup"), grp(GRP_1, 1, "Dup")];
    let (mut dup_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        vec![op(OBJ_A)],
        objects.clone(),
        dup_groups,
        false,
    ))
    .expect("begin AddToGroup duplicate target");
    let dup_step = dup_sess
        .feed(parsed_event(2, ParsedInputV1::Text("Dup".to_owned())))
        .expect("duplicate target name");
    assert!(dup_sess.is_closed());
    match dup_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::AmbiguousGroupName);
        }
        other => panic!("expected Refused AmbiguousGroupName, got {other:?}"),
    }

    // 4. New group name creates one NewGroupV1 with fresh local_result_token.
    let (mut new_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        vec![op(OBJ_A)],
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin AddToGroup new group");
    let new_srv = new_sess
        .feed(parsed_event(2, ParsedInputV1::Text("BrandNew".to_owned())))
        .expect("target BrandNew");
    let new_req_id = match new_srv.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let new_ready = new_sess
        .feed(service_reply_event(3, new_req_id, Vec::new()))
        .expect("confirm new group");
    let new_plan = match new_ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    new_plan.validate().expect("valid new group plan");
    match &new_plan.family {
        FamilyPlanV1::GroupChanges {
            group_creations,
            membership_adds,
            ..
        } => {
            assert!(membership_adds.is_empty());
            assert_eq!(
                group_creations,
                &vec![NewGroupV1 {
                    local_result_token: 1,
                    name: "BrandNew".to_owned(),
                    members: vec![OBJ_A],
                }]
            );
        }
    }

    // 5. Already in target group produces NoChange.
    let (mut noop_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        vec![op(OBJ_B)],
        objects,
        groups,
        false,
    ))
    .expect("begin AddToGroup already member");
    let noop_srv = noop_sess
        .feed(parsed_event(2, ParsedInputV1::Text("G0".to_owned())))
        .expect("target G0");
    let noop_req_id = match noop_srv.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let noop_done = noop_sess
        .feed(service_reply_event(3, noop_req_id, vec![GRP_0]))
        .expect("resolve G0");
    assert!(noop_sess.is_closed());
    assert!(matches!(
        noop_done.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::AlreadyInTargetGroup { .. }
        }
    ));
}

#[test]
fn set_group_name_combines_complete_selected_groups_including_nonselected_c() {
    // G0 = {A, B}, G1 = {B, C}, G2 = {C, D}. User selects only A and B; C is NOT selected.
    // G2 is NOT selected so (C, G2) and (D, G2) must remain preserved!
    let objects = vec![
        obj(OBJ_A, "A", &[GRP_0]),
        obj(OBJ_B, "B", &[GRP_0, GRP_1]),
        obj(OBJ_C, "C", &[GRP_1, GRP_2]),
        obj(OBJ_D, "D", &[GRP_2]),
    ];
    let groups = vec![
        grp(GRP_0, 0, "G0"),
        grp(GRP_1, 1, "G1"),
        grp(GRP_2, 2, "G2"),
    ];

    let (mut session, step1) = Session::begin(begin_input(
        GroupOperationV1::SetGroupName,
        vec![op(OBJ_A), op(OBJ_B)],
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin SetGroupName");
    match step1.outcome {
        StepOutcomeV1::AwaitInput {
            prompt:
                FamilyPromptV1::EnterNewGroupName {
                    selected_group_ids, ..
                },
            ..
        } => assert_eq!(selected_group_ids, vec![GRP_0, GRP_1]),
        other => panic!("expected EnterNewGroupName, got {other:?}"),
    }

    // Blank name retries without closing.
    let retry_step = session
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::NewGroupName("   ".to_owned())),
        ))
        .expect("blank name retry");
    assert!(!session.is_closed());
    match retry_step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert!(err.retryable);
            assert_eq!(err.code, ErrorCodeV1::MissingTarget);
        }
        other => panic!("expected retryable MissingTarget, got {other:?}"),
    }

    let step3 = session
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyOptionActionV1::NewGroupName("Combined".to_owned())),
        ))
        .expect("supply Combined");
    let req_id = match step3.outcome {
        StepOutcomeV1::AwaitService { request } => {
            match &request.request {
                FamilyServiceRequestV1::ResolveGroupTarget {
                    target_name,
                    ordered_object_ids,
                    ..
                } => {
                    assert_eq!(target_name, "Combined");
                    assert_eq!(ordered_object_ids, &vec![OBJ_A, OBJ_B, OBJ_C]);
                }
            }
            request.correlation.service_request_id
        }
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let step4 = session
        .feed(service_reply_event(4, req_id, vec![GRP_0, GRP_1]))
        .expect("resolve combined groups");
    assert!(session.is_closed());
    let plan = match step4.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    plan.validate().expect("valid SetGroupName plan");

    match &plan.family {
        FamilyPlanV1::GroupChanges {
            group_creations,
            group_renames,
            membership_adds,
            membership_removes,
            copy_requests,
        } => {
            assert!(group_creations.is_empty());
            assert!(copy_requests.is_empty());
            assert_eq!(
                group_renames,
                &vec![GroupRenameV1 {
                    id: GRP_0,
                    expected_old_name: "G0".to_owned(),
                    new_name: "Combined".to_owned(),
                }]
            );
            assert_eq!(
                membership_adds,
                &vec![MembershipV1 {
                    object_id: OBJ_C,
                    group_id: GRP_0,
                }]
            );
            assert_eq!(
                membership_removes,
                &vec![
                    MembershipV1 {
                        object_id: OBJ_B,
                        group_id: GRP_1,
                    },
                    MembershipV1 {
                        object_id: OBJ_C,
                        group_id: GRP_1,
                    },
                ]
            );
        }
    }

    // Name collision against unselected G2 refuses with NameCollision.
    let (mut col_sess, _) = Session::begin(begin_input(
        GroupOperationV1::SetGroupName,
        vec![op(OBJ_A)],
        objects,
        groups,
        false,
    ))
    .expect("begin SetGroupName collision");
    let col_step = col_sess
        .feed(parsed_event(2, ParsedInputV1::Text("G2".to_owned())))
        .expect("colliding name");
    assert!(col_sess.is_closed());
    match col_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::NameCollision);
        }
        other => panic!("expected Refused NameCollision, got {other:?}"),
    }
}

#[test]
fn remove_from_group_copy_yes_leaves_originals_and_requests_fresh_copy_ids() {
    let objects = vec![obj(OBJ_A, "A", &[GRP_0, GRP_2]), obj(OBJ_B, "B", &[GRP_0])];
    let groups = vec![grp(GRP_0, 0, "G0"), grp(GRP_2, 1, "G2")];

    // Copy=Yes toggled interactively at prompt.
    let (mut copy_sess, step1) = Session::begin(begin_input(
        GroupOperationV1::RemoveFromGroup,
        Vec::new(),
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin RemoveFromGroup");
    match step1.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectGroupForRemove { copy, .. },
            actions,
            ..
        } => {
            assert!(!copy);
            assert!(actions.contains(&ActionV1::ToggleCopy));
        }
        other => panic!("expected SelectGroupForRemove, got {other:?}"),
    }

    let step2 = copy_sess
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::Copy(true)),
        ))
        .expect("set Copy=Yes");
    match step2.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectGroupForRemove { copy, .. },
            ..
        } => assert!(copy),
        other => panic!("expected Copy=true, got {other:?}"),
    }

    let step3 = copy_sess
        .feed(parsed_event(2 + 1, ParsedInputV1::Text("G0".to_owned())))
        .expect("select G0");
    assert!(matches!(
        step3.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjectsToRemove { copy: true, .. },
            ..
        }
    ));

    let step4 = copy_sess
        .feed(parsed_event(
            4,
            ParsedInputV1::Family(FamilyOptionActionV1::ObjectSelection(vec![OBJ_A])),
        ))
        .expect("stage A");
    assert!(matches!(
        step4.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjectsToRemove { .. },
            ..
        }
    ));

    let step5 = copy_sess
        .feed(parsed_event(
            5,
            ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection),
        ))
        .expect("confirm A");
    let req_id = match step5.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let step6 = copy_sess
        .feed(service_reply_event(6, req_id, vec![GRP_0]))
        .expect("resolve G0");
    assert!(copy_sess.is_closed());
    let copy_plan = match step6.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    copy_plan.validate().expect("valid Copy=Yes plan");
    assert!(copy_plan.consume_ids.is_empty());
    match &copy_plan.family {
        FamilyPlanV1::GroupChanges {
            group_creations,
            group_renames,
            membership_adds,
            membership_removes,
            copy_requests,
        } => {
            assert!(group_creations.is_empty());
            assert!(group_renames.is_empty());
            assert!(membership_adds.is_empty());
            assert!(membership_removes.is_empty());
            assert_eq!(
                copy_requests,
                &vec![UngroupedCopyV1 {
                    source_id: OBJ_A,
                    excluded_group_id: GRP_0,
                }]
            );
        }
    }

    // Copy=No removes only (A, G0) and preserves (A, G2) and (B, G0).
    let (mut move_sess, _) = Session::begin(begin_input(
        GroupOperationV1::RemoveFromGroup,
        Vec::new(),
        objects,
        groups,
        false,
    ))
    .expect("begin RemoveFromGroup Copy=No");
    let _ = move_sess
        .feed(parsed_event(2, ParsedInputV1::Text("G0".to_owned())))
        .expect("target G0");
    let _ = move_sess
        .feed(parsed_event(3, ParsedInputV1::Select(vec![op(OBJ_A)])))
        .expect("select A");
    let move_srv = move_sess
        .feed(parsed_event(4, ParsedInputV1::Enter))
        .expect("confirm A");
    let move_req_id = match move_srv.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let move_done = move_sess
        .feed(service_reply_event(5, move_req_id, vec![GRP_0]))
        .expect("resolve G0");
    let move_plan = match move_done.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    match &move_plan.family {
        FamilyPlanV1::GroupChanges {
            membership_removes,
            copy_requests,
            ..
        } => {
            assert!(copy_requests.is_empty());
            assert_eq!(
                membership_removes,
                &vec![MembershipV1 {
                    object_id: OBJ_A,
                    group_id: GRP_0,
                }]
            );
        }
    }
}

#[test]
fn two_independent_sessions_and_cancellation_in_live_phases() {
    let objects = vec![obj(OBJ_A, "A", &[GRP_0]), obj(OBJ_B, "B", &[])];
    let groups = vec![grp(GRP_0, 0, "G0")];

    let mut s1 = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(101, 1, DOC_D, REV_R),
        operands: vec![op(OBJ_A)],
        frame: None,
        family: FamilyInputV1 {
            operation: GroupOperationV1::SetGroupName,
            objects: objects.clone(),
            groups: groups.clone(),
            options: GroupOptionsV1::default(),
        },
    })
    .expect("begin s1")
    .0;

    let mut s2 = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(202, 1, DOC_OTHER, 11),
        operands: vec![op(OBJ_B)],
        frame: None,
        family: FamilyInputV1 {
            operation: GroupOperationV1::AddToGroup,
            objects,
            groups,
            options: GroupOptionsV1::default(),
        },
    })
    .expect("begin s2")
    .0;

    // Advance s1 to AwaitService, then cancel s1 while keeping s2 live.
    let s1_srv = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(101, 2, DOC_D, REV_R),
            value: EventValueV1::Parsed(ParsedInputV1::Text("Renamed".to_owned())),
        })
        .expect("s1 enter new name");
    assert!(matches!(s1_srv.outcome, StepOutcomeV1::AwaitService { .. }));
    assert_eq!(s1.last_request_id(), 2);
    assert_eq!(s2.last_request_id(), 1);
    assert!(s2.pending_service_request().is_none());

    let s1_cancel = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(101, 3, DOC_D, REV_R),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .expect("cancel s1 during AwaitService");
    assert!(matches!(s1_cancel.outcome, StepOutcomeV1::Cancelled));
    assert!(s1.is_closed());
    assert!(!s2.is_closed());

    // Unsupported Copy option on AddToGroup emits retryable diagnostic without closing s2.
    let s2_copy_diag = s2
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(202, 2, DOC_OTHER, 11),
            value: EventValueV1::Parsed(ParsedInputV1::Family(FamilyOptionActionV1::Copy(true))),
        })
        .expect("unsupported Copy diagnostic on s2");
    match s2_copy_diag.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert!(err.retryable);
            assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
        }
        other => panic!("expected retryable UnsupportedRoute, got {other:?}"),
    }

    // Cancel s2 in AwaitInput.
    let s2_cancel = s2
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(202, 3, DOC_OTHER, 11),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .expect("cancel s2 during AwaitInput");
    assert!(matches!(s2_cancel.outcome, StepOutcomeV1::Cancelled));
    assert!(s2.is_closed());
}

#[test]
fn v1_contract_controls_begin_feed_service_correlation_and_plan_validation() {
    let objects = vec![obj(OBJ_A, "A", &[GRP_0]), obj(OBJ_B, "B", &[])];
    let groups = vec![grp(GRP_0, 0, "G0")];

    // begin with schema_version = 2 returns UnsupportedVersion and no Session.
    let mut bad_begin = begin_input(
        GroupOperationV1::AddToGroup,
        vec![op(OBJ_B)],
        objects.clone(),
        groups.clone(),
        false,
    );
    bad_begin.schema_version = 2;
    let err = Session::begin(bad_begin).expect_err("schema_version 2 must refuse");
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);

    // Admitted session S=41, D=[17;16], revision=7, begin request=1.
    let (mut session, begin_step) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        vec![op(OBJ_B)],
        objects,
        groups,
        false,
    ))
    .expect("begin AddToGroup");
    assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(session.last_request_id(), 1);
    let snapshot_before_bad_events = session.clone();

    // Unsolicited constructible service reply during live no-service phase -> UnexpectedService.
    let unsolicited = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: 1,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::UnexpectedKindControl,
            },
            result: FamilyServiceResultV1::GroupTargetResolved {
                group_ids: vec![GRP_0],
            },
        }),
    };
    assert_eq!(
        session
            .feed(unsolicited)
            .expect_err("unsolicited service reply")
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session, snapshot_before_bad_events);

    // Version 2 event, wrong session, wrong document, wrong revision, out-of-order, oversized text
    // all leave exact prior state and watermark unchanged.
    let mut bad_ver = parsed_event(2, ParsedInputV1::Text("G0".to_owned()));
    bad_ver.schema_version = 2;
    assert_eq!(
        session.feed(bad_ver).expect_err("v2 event").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_before_bad_events);

    let wrong_sess = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S + 1, 2, DOC_D, REV_R),
        value: EventValueV1::Parsed(ParsedInputV1::Text("G0".to_owned())),
    };
    assert_eq!(
        session.feed(wrong_sess).expect_err("wrong session").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before_bad_events);

    let wrong_doc = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_OTHER, REV_R),
        value: EventValueV1::Parsed(ParsedInputV1::Text("G0".to_owned())),
    };
    assert_eq!(
        session.feed(wrong_doc).expect_err("wrong doc").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before_bad_events);

    let wrong_rev = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R + 1),
        value: EventValueV1::Parsed(ParsedInputV1::Text("G0".to_owned())),
    };
    assert_eq!(
        session.feed(wrong_rev).expect_err("wrong rev").code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_before_bad_events);

    let dup_req = parsed_event(1, ParsedInputV1::Text("G0".to_owned()));
    assert_eq!(
        session.feed(dup_req).expect_err("duplicate req").code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(session, snapshot_before_bad_events);

    let ooo_req = parsed_event(3, ParsedInputV1::Text("G0".to_owned()));
    assert_eq!(
        session.feed(ooo_req).expect_err("out-of-order req").code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, snapshot_before_bad_events);

    let oversized = parsed_event(2, ParsedInputV1::Text("x".repeat(MAX_TEXT_FIELD_BYTES + 1)));
    assert_eq!(
        session.feed(oversized).expect_err("oversized text").code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session, snapshot_before_bad_events);

    // Corrected version-1 event at the same next request ID (2) still works.
    let step2 = session
        .feed(parsed_event(2, ParsedInputV1::Text("G0".to_owned())))
        .expect("corrected event at request 2");
    assert_eq!(step2.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(session.last_request_id(), 2);
    let q_id = match &step2.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let snapshot_await_service = session.clone();

    // Pending service request Q: reject version 2, wrong Q, wrong session, wrong doc, wrong rev, wrong kind.
    let mut bad_reply_ver = service_reply_event(3, q_id, vec![GRP_0]);
    if let EventValueV1::ServiceReply(ref mut r) = bad_reply_ver.value {
        r.schema_version = 2;
    }
    assert_eq!(
        session.feed(bad_reply_ver).expect_err("reply v2").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_await_service);

    assert_eq!(
        session
            .feed(service_reply_event(3, q_id + 1, vec![GRP_0]))
            .expect_err("wrong Q")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_await_service);

    let mut wrong_srv_sess = service_reply_event(3, q_id, vec![GRP_0]);
    if let EventValueV1::ServiceReply(ref mut r) = wrong_srv_sess.value {
        r.correlation.session_id = SESSION_S + 1;
    }
    assert_eq!(
        session
            .feed(wrong_srv_sess)
            .expect_err("wrong service session")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_await_service);

    let mut wrong_srv_doc = service_reply_event(3, q_id, vec![GRP_0]);
    if let EventValueV1::ServiceReply(ref mut r) = wrong_srv_doc.value {
        r.correlation.document_id = DOC_OTHER;
    }
    assert_eq!(
        session
            .feed(wrong_srv_doc)
            .expect_err("wrong service doc")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_await_service);

    let mut wrong_srv_rev = service_reply_event(3, q_id, vec![GRP_0]);
    if let EventValueV1::ServiceReply(ref mut r) = wrong_srv_rev.value {
        r.correlation.base_revision = REV_R + 1;
    }
    assert_eq!(
        session
            .feed(wrong_srv_rev)
            .expect_err("wrong service rev")
            .code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_await_service);

    let mut wrong_srv_kind = service_reply_event(3, q_id, vec![GRP_0]);
    if let EventValueV1::ServiceReply(ref mut r) = wrong_srv_kind.value {
        r.correlation.kind = FamilyServiceKindV1::UnexpectedKindControl;
    }
    assert_eq!(
        session
            .feed(wrong_srv_kind)
            .expect_err("wrong service kind")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, snapshot_await_service);

    // Corrected v1 reply succeeds once and emits Ready { plan }.
    let step3 = session
        .feed(service_reply_event(3, q_id, vec![GRP_0]))
        .expect("corrected v1 reply");
    assert_eq!(step3.schema_version, SCHEMA_VERSION_V1);
    assert!(session.is_closed());
    let plan = match step3.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION_V1);
    plan.validate().expect("emitted plan validates");

    // Changing cloned plan version to 2 makes PlanV1::validate return UnsupportedVersion.
    let mut bad_plan = plan.clone();
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().expect_err("plan v2").code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut bad_consume_plan = plan.clone();
    bad_consume_plan.consume_ids.push(OBJ_A);
    assert_eq!(
        bad_consume_plan
            .validate()
            .expect_err("non-empty consume_ids")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_history_plan = plan.clone();
    bad_history_plan.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        bad_history_plan
            .validate()
            .expect_err("NoNewRecord history intent")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let empty_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::GroupChanges {
            group_creations: Vec::new(),
            group_renames: Vec::new(),
            membership_adds: Vec::new(),
            membership_removes: Vec::new(),
            copy_requests: Vec::new(),
        },
    };
    assert_eq!(
        empty_plan.validate().expect_err("empty plan").code,
        ErrorCodeV1::EmptyResolvedSelection
    );

    // Duplicate reply cannot emit a second plan; closed session returns AlreadyComplete.
    assert_eq!(
        session
            .feed(service_reply_event(4, q_id, vec![GRP_0]))
            .expect_err("duplicate reply after close")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // Service NamedRefusal with v2 error fails before use; v1 NamedRefusal closes with Refused.
    let (mut ref_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        vec![op(OBJ_B)],
        vec![obj(OBJ_B, "B", &[])],
        vec![grp(GRP_0, 0, "G0")],
        false,
    ))
    .expect("begin for NamedRefusal");
    let ref_srv = ref_sess
        .feed(parsed_event(2, ParsedInputV1::Text("G0".to_owned())))
        .expect("target G0");
    let ref_q = match ref_srv.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let bad_refusal = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: ref_q,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::ResolveGroupTarget,
            },
            result: FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: 2,
                    code: ErrorCodeV1::MissingTarget,
                    correlation: None,
                    field: FamilyFieldV1::TargetGroup,
                    diagnostic: "bad version refusal".to_owned(),
                    retryable: false,
                },
            },
        }),
    };
    assert_eq!(
        ref_sess
            .feed(bad_refusal)
            .expect_err("v2 NamedRefusal error")
            .code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(ref_sess.last_request_id(), 2);

    let v1_refusal = EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: ref_q,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::ResolveGroupTarget,
            },
            result: FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    code: ErrorCodeV1::MissingTarget,
                    correlation: None,
                    field: FamilyFieldV1::TargetGroup,
                    diagnostic: "group disappeared at service".to_owned(),
                    retryable: false,
                },
            },
        }),
    };
    let refused_step = ref_sess.feed(v1_refusal).expect("v1 NamedRefusal");
    assert!(ref_sess.is_closed());
    match refused_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::MissingTarget);
            assert_eq!(error.diagnostic, "group disappeared at service");
        }
        other => panic!("expected terminal Refused, got {other:?}"),
    }

    // Zero-step malformed InputV1 rejections (nil document_id, request_id != 1).
    let mut nil_doc = begin_input(
        GroupOperationV1::Group,
        vec![op(OBJ_A)],
        vec![obj(OBJ_A, "A", &[])],
        Vec::new(),
        false,
    );
    nil_doc.correlation.document_id = [0u8; 16];
    assert_eq!(
        Session::begin(nil_doc).expect_err("nil doc id").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_req1 = begin_input(
        GroupOperationV1::UngroupAll,
        vec![op(OBJ_A)],
        vec![obj(OBJ_A, "A", &[GRP_0])],
        vec![grp(GRP_0, 0, "G0")],
        false,
    );
    bad_req1.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req1).expect_err("request_id != 1").code,
        ErrorCodeV1::OutOfOrderRequest
    );
}

#[test]
fn resource_bounds_and_non_finite_frames_and_scalars_are_enforced_at_exact_limits() {
    // 1. Non-finite CPlaneFrameV1 rejected in begin; non-finite Point/Scalar rejected in feed without advancing watermark.
    let mut nan_frame_input = begin_input(
        GroupOperationV1::Group,
        vec![op(OBJ_A)],
        vec![obj(OBJ_A, "A", &[])],
        Vec::new(),
        false,
    );
    nan_frame_input.frame = Some(CPlaneFrameV1 {
        origin: [f64::NAN, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(nan_frame_input).expect_err("NaN frame").code,
        ErrorCodeV1::NonFinite
    );

    let (mut live_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        vec![op(OBJ_A)],
        vec![obj(OBJ_A, "A", &[])],
        vec![grp(GRP_0, 0, "G0")],
        false,
    ))
    .expect("begin live");
    assert_eq!(
        live_sess
            .feed(parsed_event(
                2,
                ParsedInputV1::Point([0.0, f64::INFINITY, 0.0])
            ))
            .expect_err("inf point")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(live_sess.last_request_id(), 1);
    assert_eq!(
        live_sess
            .feed(parsed_event(2, ParsedInputV1::Scalar(f64::NAN)))
            .expect_err("NaN scalar")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(live_sess.last_request_id(), 1);

    // 2. Exact MAX_TOTAL_RECORDS (65,536) admission and 65,537 rejection in begin.
    let make_id = |i: usize| -> ObjectIdV1 {
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&((i + 1) as u64).to_le_bytes());
        id
    };
    let exact_objects: Vec<ObjectFactV1> = (0..MAX_TOTAL_RECORDS)
        .map(|i| obj(make_id(i), "O", &[]))
        .collect();
    let (_, exact_step) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        Vec::new(),
        exact_objects.clone(),
        Vec::new(),
        false,
    ))
    .expect("65,536 total records admitted");
    assert!(matches!(
        exact_step.outcome,
        StepOutcomeV1::AwaitInput { .. }
    ));

    let mut over_objects = exact_objects;
    over_objects.push(obj(make_id(MAX_TOTAL_RECORDS), "O", &[]));
    assert_eq!(
        Session::begin(begin_input(
            GroupOperationV1::AddToGroup,
            Vec::new(),
            over_objects,
            Vec::new(),
            false,
        ))
        .expect_err("65,537 total records rejected")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // Also test operand+component record counting in begin.
    let comp_operand = OperandRefV1 {
        object_id: OBJ_A,
        revision: REV_R,
        component: Some(ComponentRefV1 {
            owner_id: OBJ_A,
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: REV_R,
        }),
    };
    let comp_input = begin_input(
        GroupOperationV1::Group,
        vec![comp_operand],
        vec![obj(OBJ_A, "A", &[])],
        Vec::new(),
        false,
    );
    assert!(Session::begin(comp_input).is_ok());

    // 3. Exact MAX_TEXT_FIELD_BYTES (16,384) admission and 16,385 rejection.
    let exact_name = "g".repeat(MAX_TEXT_FIELD_BYTES);
    let over_name = "g".repeat(MAX_TEXT_FIELD_BYTES + 1);
    assert!(Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        Vec::new(),
        vec![obj(OBJ_A, &exact_name, &[])],
        Vec::new(),
        false,
    ))
    .is_ok());
    assert_eq!(
        Session::begin(begin_input(
            GroupOperationV1::AddToGroup,
            Vec::new(),
            vec![obj(OBJ_A, &over_name, &[])],
            Vec::new(),
            false,
        ))
        .expect_err("16,385 text bytes rejected")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // 4. Exact MAX_AGGREGATE_PAYLOAD_BYTES (33,554,432 = 2,048 * 16,384) admission and +1 rejection.
    let exact_payload_groups: Vec<GroupFactV1> = (0..2_048)
        .map(|i| grp(make_id(i), i as u32, &exact_name))
        .collect();
    assert_eq!(2_048 * MAX_TEXT_FIELD_BYTES, MAX_AGGREGATE_PAYLOAD_BYTES);
    assert!(Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        Vec::new(),
        vec![obj(OBJ_A, "", &[])],
        exact_payload_groups.clone(),
        false,
    ))
    .is_ok());

    let mut over_payload_groups = exact_payload_groups;
    over_payload_groups.push(grp(make_id(2_048), 2_048, "x"));
    assert_eq!(
        Session::begin(begin_input(
            GroupOperationV1::AddToGroup,
            Vec::new(),
            vec![obj(OBJ_A, "", &[])],
            over_payload_groups,
            false,
        ))
        .expect_err("33,554,433 aggregate bytes rejected")
        .code,
        ErrorCodeV1::LimitExceeded
    );

    // 5. Exact MAX_OUTPUT_INSTANCES (65,536) admission and 65,537 rejection in PlanV1::validate.
    let exact_copies: Vec<UngroupedCopyV1> = (0..MAX_OUTPUT_INSTANCES)
        .map(|i| UngroupedCopyV1 {
            source_id: make_id(i),
            excluded_group_id: GRP_0,
        })
        .collect();
    let valid_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::GroupChanges {
            group_creations: Vec::new(),
            group_renames: Vec::new(),
            membership_adds: Vec::new(),
            membership_removes: Vec::new(),
            copy_requests: exact_copies.clone(),
        },
    };
    valid_plan
        .validate()
        .expect("65,536 output instances admitted");

    let mut over_copies = exact_copies;
    over_copies.push(UngroupedCopyV1 {
        source_id: make_id(MAX_OUTPUT_INSTANCES),
        excluded_group_id: GRP_0,
    });
    let over_plan = PlanV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::GroupChanges {
            group_creations: Vec::new(),
            group_renames: Vec::new(),
            membership_adds: Vec::new(),
            membership_removes: Vec::new(),
            copy_requests: over_copies,
        },
    };
    assert_eq!(
        over_plan
            .validate()
            .expect_err("65,537 output instances rejected")
            .code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn target_by_member_typed_group_and_no_change_routes() {
    let objects = vec![
        obj(OBJ_A, "A", &[GRP_0]),
        obj(OBJ_B, "B", &[GRP_0, GRP_1]),
        obj(OBJ_C, "C", &[]),
    ];
    let groups = vec![grp(GRP_0, 0, "G0"), grp(GRP_1, 1, "G1")];

    // AddToGroup targeting member A (unique group G0) succeeds; targeting member B (2 groups) refuses AmbiguousGroupName.
    let (mut add_mem_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        vec![op(OBJ_C)],
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin AddToGroup member target");
    let srv_step = add_mem_sess
        .feed(parsed_event(2, ParsedInputV1::Select(vec![op(OBJ_A)])))
        .expect("target member A");
    let q_id = match srv_step.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let ready_step = add_mem_sess
        .feed(service_reply_event(3, q_id, vec![GRP_0]))
        .expect("resolve G0");
    assert!(matches!(ready_step.outcome, StepOutcomeV1::Ready { .. }));

    let (mut ambig_mem_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        vec![op(OBJ_C)],
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin AddToGroup multi-group member");
    let ambig_step = ambig_mem_sess
        .feed(parsed_event(2, ParsedInputV1::Text("B".to_owned())))
        .expect("target member B in 2 groups");
    assert!(ambig_mem_sess.is_closed());
    match ambig_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::AmbiguousGroupName);
        }
        other => panic!("expected AmbiguousGroupName, got {other:?}"),
    }

    // SetGroupName: typing unknown name at step 0 refuses with "Not a group name."
    let (mut bad_name_sess, _) = Session::begin(begin_input(
        GroupOperationV1::SetGroupName,
        Vec::new(),
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin SetGroupName step 0");
    let not_grp = bad_name_sess
        .feed(parsed_event(
            2,
            ParsedInputV1::Text("UnknownGrp".to_owned()),
        ))
        .expect("typed non-group name");
    assert!(bad_name_sess.is_closed());
    match not_grp.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::MissingTarget);
            assert_eq!(error.diagnostic, "Not a group name.");
        }
        other => panic!("expected Not a group name., got {other:?}"),
    }

    // SetGroupName: typing existing group name at step 0 then same name produces NoChange(AlreadyNamed).
    let (mut same_name_sess, _) = Session::begin(begin_input(
        GroupOperationV1::SetGroupName,
        Vec::new(),
        objects.clone(),
        groups.clone(),
        false,
    ))
    .expect("begin SetGroupName same name");
    let _ = same_name_sess
        .feed(parsed_event(2, ParsedInputV1::Text("G0".to_owned())))
        .expect("select G0 by name");
    let already_named = same_name_sess
        .feed(parsed_event(3, ParsedInputV1::Text("G0".to_owned())))
        .expect("keep name G0");
    assert!(same_name_sess.is_closed());
    assert!(matches!(
        already_named.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::AlreadyNamed { .. }
        }
    ));

    // RemoveFromGroup: preselected member A skips to step 1; selecting C (not in G0) yields NoChange.
    let (mut rem_pre_sess, rem_pre_step) = Session::begin(begin_input(
        GroupOperationV1::RemoveFromGroup,
        vec![op(OBJ_A)],
        objects,
        groups,
        false,
    ))
    .expect("begin RemoveFromGroup preselected A");
    assert!(matches!(
        rem_pre_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjectsToRemove {
                target_group_id: GRP_0,
                ..
            },
            ..
        }
    ));
    let _ = rem_pre_sess
        .feed(parsed_event(2, ParsedInputV1::Select(vec![op(OBJ_C)])))
        .expect("stage C");
    let no_mem = rem_pre_sess
        .feed(parsed_event(3, ParsedInputV1::Enter))
        .expect("confirm C");
    assert!(rem_pre_sess.is_closed());
    assert!(matches!(
        no_mem.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoMembersInTargetGroup { .. }
        }
    ));
}

#[test]
fn review_hardening_invariants_and_bounded_diagnostics() {
    // 1. Dangling membership absent from family.groups is rejected in begin.
    let dangling = begin_input(
        GroupOperationV1::UngroupAll,
        vec![op(OBJ_A)],
        vec![obj(OBJ_A, "A", &[GRP_0])],
        Vec::new(),
        false,
    );
    assert_eq!(
        Session::begin(dangling)
            .expect_err("dangling membership")
            .code,
        ErrorCodeV1::MissingTarget
    );

    // 2. Component owner_id mismatch is rejected with InvalidIdentity.
    let mismatch_comp = OperandRefV1 {
        object_id: OBJ_A,
        revision: REV_R,
        component: Some(ComponentRefV1 {
            owner_id: OBJ_B,
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: REV_R,
        }),
    };
    let mismatch_in = begin_input(
        GroupOperationV1::Group,
        vec![mismatch_comp],
        vec![obj(OBJ_A, "A", &[]), obj(OBJ_B, "B", &[])],
        Vec::new(),
        false,
    );
    assert_eq!(
        Session::begin(mismatch_in)
            .expect_err("component owner_id mismatch")
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    // 3. Unmatched 16,384-byte name produces a diagnostic strictly within MAX_TEXT_FIELD_BYTES.
    let (mut long_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        Vec::new(),
        vec![obj(OBJ_A, "A", &[])],
        Vec::new(),
        false,
    ))
    .expect("begin AddToGroup");
    let max_name = "n".repeat(MAX_TEXT_FIELD_BYTES);
    let diag_step = long_sess
        .feed(parsed_event(2, ParsedInputV1::Text(max_name)))
        .expect("unmatched max-length name");
    match diag_step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert!(err.retryable);
            assert!(err.diagnostic.len() <= MAX_TEXT_FIELD_BYTES);
        }
        other => panic!("expected retryable AwaitInput diagnostic, got {other:?}"),
    }

    // 4. Choosing one row by ByGroupId among duplicate group names carries explicit target_group_ids.
    let dup_groups = vec![grp(GRP_0, 0, "Dup"), grp(GRP_1, 1, "Dup")];
    let (mut by_id_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        vec![op(OBJ_A)],
        vec![obj(OBJ_A, "A", &[])],
        dup_groups,
        false,
    ))
    .expect("begin AddToGroup ByGroupId");
    let srv_step = by_id_sess
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyOptionActionV1::TargetGroup(
                TargetGroupRefV1::ByGroupId(GRP_1),
            )),
        ))
        .expect("target GRP_1 by ID");
    match srv_step.outcome {
        StepOutcomeV1::AwaitService { request } => match &request.request {
            FamilyServiceRequestV1::ResolveGroupTarget {
                target_name,
                target_group_ids,
                ..
            } => {
                assert_eq!(target_name, "Dup");
                assert_eq!(target_group_ids, &vec![GRP_1]);
            }
        },
        other => panic!("expected AwaitService, got {other:?}"),
    }

    // 5. Over-budget projected plan for 32,768 objects + new group fails BEFORE entering AwaitService,
    // leaving the session live and editable.
    let make_id = |i: usize| -> ObjectIdV1 {
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&((i + 1) as u64).to_le_bytes());
        id
    };
    let big_objs: Vec<ObjectFactV1> = (0..32_768).map(|i| obj(make_id(i), "O", &[])).collect();
    let big_ops: Vec<OperandRefV1> = (0..32_768).map(|i| op(make_id(i))).collect();
    let (mut budget_sess, _) = Session::begin(begin_input(
        GroupOperationV1::AddToGroup,
        big_ops,
        big_objs,
        Vec::new(),
        false,
    ))
    .expect("begin 32,768 preselected AddToGroup");
    assert_eq!(
        budget_sess
            .feed(parsed_event(2, ParsedInputV1::Text("TooMany".to_owned())))
            .expect_err("projected 65,537 plan records rejected before AwaitService")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert!(!budget_sess.is_closed());
    assert!(budget_sess.pending_service_request().is_none());
    assert_eq!(budget_sess.last_request_id(), 1);
}
