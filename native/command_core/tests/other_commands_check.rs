//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline Check V1 session (#976).

use narwhal_command_core::other_commands::check::v1::*;
use narwhal_pure_core::check_report::{
    make_exact_box_brep, make_exact_cylinder_brep, CheckObjectInput, ControlPoint, MeshInput,
    NurbsCurveInput, ObjectGeometryInput, ProblemKind, ProblemLocation, DEFAULT_TOLERANCE,
};

const SESSION: u64 = 77;
const DOCUMENT: [u8; 16] = [31; 16];
const REVISION: u64 = 5;

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn operand(id: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: [id; 16],
        revision: 1,
        component: None,
    }
}

fn closed_cube_proxy() -> MeshInput {
    MeshInput {
        vertices: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
        ],
        faces: vec![
            vec![0, 3, 2],
            vec![0, 2, 1],
            vec![4, 5, 6],
            vec![4, 6, 7],
            vec![0, 1, 5],
            vec![0, 5, 4],
            vec![1, 2, 6],
            vec![1, 6, 5],
            vec![2, 3, 7],
            vec![2, 7, 6],
            vec![3, 0, 4],
            vec![3, 4, 7],
        ],
    }
}

fn base_input(
    operands: Vec<OperandRefV1>,
    registered_masters: Vec<[u8; 16]>,
    object_snapshots: Vec<CheckObjectSnapshotV1>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, 1, REVISION),
        operands,
        frame: Some(CPlaneFrameV1::WORLD_TOP),
        family: FamilyInputV1 {
            operation: CheckOperationV1::Check,
            options: CheckOptionsV1::default(),
            registered_masters,
            object_snapshots,
            require_service_resolution: false,
            confirm_report_disposition: false,
        },
    }
}

fn event(request_id: u64, value: EventValueV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, request_id, REVISION),
        value,
    }
}

#[test]
fn interactive_select_check_valid_and_invalid_objects_with_no_new_undo_record() {
    let master_box = [1u8; 16];
    let master_cyl = [2u8; 16];
    let unregistered_master = [99u8; 16];

    let op_box = operand(10);
    let op_cyl = operand(11);
    let op_bad_nurbs = operand(12);
    let op_missing_face = operand(13);
    let op_incoherent = operand(14);

    let mut open_brep = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    open_brep.faces.remove(1);
    for edge in &mut open_brep.edges {
        edge.adjacent_faces.retain(|&f| f != 1);
    }

    let snapshots = vec![
        CheckObjectSnapshotV1 {
            operand: op_box,
            input: CheckObjectInput {
                object_id: Some(op_box.object_id),
                name: "Box01".to_string(),
                geometry: ObjectGeometryInput::Brep(make_exact_box_brep(
                    [0.0, 0.0, 0.0],
                    [2.0, 2.0, 2.0],
                )),
                claimed_master_id: Some(master_box),
                expected_master_id: Some(master_box),
                display_proxy: Some(closed_cube_proxy()),
            },
        },
        CheckObjectSnapshotV1 {
            operand: op_cyl,
            input: CheckObjectInput {
                object_id: Some(op_cyl.object_id),
                name: "Cyl01".to_string(),
                geometry: ObjectGeometryInput::Brep(make_exact_cylinder_brep(1.0, 3.0)),
                claimed_master_id: Some(master_cyl),
                expected_master_id: Some(master_cyl),
                display_proxy: None,
            },
        },
        CheckObjectSnapshotV1 {
            operand: op_bad_nurbs,
            input: CheckObjectInput {
                object_id: Some(op_bad_nurbs.object_id),
                name: "BadNurbs".to_string(),
                geometry: ObjectGeometryInput::NurbsCurve(NurbsCurveInput {
                    degree: 2,
                    rational: false,
                    knots: vec![0.0, 0.0, 2.0, 1.0, 3.0, 3.0],
                    control_points: vec![
                        ControlPoint::non_rational([0.0, 0.0, 0.0]),
                        ControlPoint::non_rational([1.0, 1.0, 0.0]),
                        ControlPoint::non_rational([2.0, 0.0, 0.0]),
                        ControlPoint::non_rational([3.0, 1.0, 0.0]),
                        ControlPoint::non_rational([4.0, 0.0, 0.0]),
                    ],
                }),
                claimed_master_id: None,
                expected_master_id: None,
                display_proxy: None,
            },
        },
        CheckObjectSnapshotV1 {
            operand: op_missing_face,
            input: CheckObjectInput {
                object_id: Some(op_missing_face.object_id),
                name: "MissingFaceWithClosedProxy".to_string(),
                geometry: ObjectGeometryInput::Brep(open_brep),
                claimed_master_id: Some(master_box),
                expected_master_id: Some(master_box),
                display_proxy: Some(closed_cube_proxy()),
            },
        },
        CheckObjectSnapshotV1 {
            operand: op_incoherent,
            input: CheckObjectInput {
                object_id: Some(op_incoherent.object_id),
                name: "IncoherentProxy".to_string(),
                geometry: ObjectGeometryInput::Brep(make_exact_box_brep(
                    [0.0, 0.0, 0.0],
                    [1.0, 1.0, 1.0],
                )),
                claimed_master_id: Some(unregistered_master),
                expected_master_id: Some(master_box),
                display_proxy: Some(closed_cube_proxy()),
            },
        },
    ];

    let (mut session, step) = Session::begin(base_input(
        Vec::new(),
        vec![master_box, master_cyl],
        snapshots,
    ))
    .expect("begin should succeed");
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitInput { .. }));

    // Persist options in session state before selecting objects.
    let s2 = session
        .feed(event(
            2,
            EventValueV1::Parsed(ParsedInputV1::SetOption(
                CheckOptionUpdateV1::CopyToClipboard(true),
            )),
        ))
        .expect("copy option");
    assert!(matches!(s2.outcome, StepOutcomeV1::AwaitInput { .. }));
    assert!(session.options().copy_to_clipboard);

    let s3 = session
        .feed(event(
            3,
            EventValueV1::Parsed(ParsedInputV1::Text(
                "Save=/tmp/check_report.txt".to_string(),
            )),
        ))
        .expect("save path option");
    assert!(matches!(s3.outcome, StepOutcomeV1::AwaitInput { .. }));
    assert_eq!(
        session.options().save_text_path.as_deref(),
        Some("/tmp/check_report.txt")
    );

    let s4 = session
        .feed(event(
            4,
            EventValueV1::Parsed(ParsedInputV1::Select(vec![
                op_box,
                op_cyl,
                op_bad_nurbs,
                op_missing_face,
                op_incoherent,
            ])),
        ))
        .expect("select objects");
    assert!(matches!(s4.outcome, StepOutcomeV1::AwaitInput { .. }));
    assert_eq!(session.staged_operands().len(), 5);

    let s5 = session
        .feed(event(5, EventValueV1::Parsed(ParsedInputV1::Enter)))
        .expect("confirm check");
    let plan = match s5.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("plan must validate");
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.consume_ids.is_empty());

    let FamilyPlanV1::Check {
        report,
        formatted_text,
        options,
    } = plan.family;
    assert!(options.copy_to_clipboard);
    assert_eq!(
        options.save_text_path.as_deref(),
        Some("/tmp/check_report.txt")
    );
    assert_eq!(report.valid_count, 2);
    assert_eq!(report.invalid_count, 3);
    assert!(report.objects[0].valid);
    assert!(report.objects[1].valid);
    assert!(report.objects[2].problems.iter().any(|p| {
        p.kind == ProblemKind::DecreasingKnot && p.location == ProblemLocation::Knot { index: 3 }
    }));
    assert!(report.objects[3]
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::NakedEdge));
    assert!(report.objects[3]
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::NotClosed));
    assert!(report.objects[4]
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::IncoherentMasterProxy));
    assert!(formatted_text.contains("Box01: valid"));
    assert!(formatted_text.contains("BadNurbs: invalid"));
    assert!(session.is_closed());
}

#[test]
fn cancel_at_any_prompt_leaves_document_unchanged_and_preserves_options() {
    let op = operand(21);
    let snap = CheckObjectSnapshotV1 {
        operand: op,
        input: CheckObjectInput {
            object_id: Some(op.object_id),
            name: "Box".to_string(),
            geometry: ObjectGeometryInput::Brep(make_exact_box_brep(
                [0.0, 0.0, 0.0],
                [1.0, 1.0, 1.0],
            )),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        },
    };

    // 1. Cancel at SelectObjects prompt after modifying options.
    let (mut s_select, _) =
        Session::begin(base_input(Vec::new(), Vec::new(), vec![snap.clone()])).expect("begin");
    s_select
        .feed(event(
            2,
            EventValueV1::Parsed(ParsedInputV1::SetOption(CheckOptionUpdateV1::Tolerance(
                1e-4,
            ))),
        ))
        .expect("set tolerance");
    let step = s_select
        .feed(event(3, EventValueV1::Parsed(ParsedInputV1::Cancel)))
        .expect("cancel at select");
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s_select.is_closed());
    assert_eq!(s_select.options().tolerance, 1e-4);

    // 2. Empty Enter at SelectObjects cancels cleanly.
    let (mut s_empty, _) =
        Session::begin(base_input(Vec::new(), Vec::new(), vec![snap.clone()])).expect("begin");
    let step = s_empty
        .feed(event(2, EventValueV1::Parsed(ParsedInputV1::Enter)))
        .expect("empty enter");
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s_empty.is_closed());

    // 3. Cancel while AwaitService is pending.
    let mut input_srv = base_input(vec![op], Vec::new(), Vec::new());
    input_srv.family.require_service_resolution = true;
    let (mut s_srv, step_srv) = Session::begin(input_srv).expect("begin service");
    assert!(matches!(
        step_srv.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let step = s_srv
        .feed(event(2, EventValueV1::Parsed(ParsedInputV1::Cancel)))
        .expect("cancel during service");
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s_srv.is_closed());

    // 4. Cancel at ReportDisposition prompt.
    let mut input_disp = base_input(vec![op], Vec::new(), vec![snap]);
    input_disp.family.confirm_report_disposition = true;
    let (mut s_disp, step_disp) = Session::begin(input_disp).expect("begin disposition");
    assert!(matches!(
        step_disp.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ReportDisposition { .. },
            ..
        }
    ));
    s_disp
        .feed(event(
            2,
            EventValueV1::Parsed(ParsedInputV1::SetOption(
                CheckOptionUpdateV1::CopyToClipboard(true),
            )),
        ))
        .expect("toggle copy at disposition");
    let step = s_disp
        .feed(event(3, EventValueV1::Parsed(ParsedInputV1::Cancel)))
        .expect("cancel at disposition");
    assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
    assert!(s_disp.options().copy_to_clipboard);
    assert!(s_disp.is_closed());
}

#[test]
fn service_resolution_flow_and_rejection_invariants() {
    let op = operand(50);
    let master = [8u8; 16];
    let mut input = base_input(vec![op], Vec::new(), Vec::new());
    input.family.require_service_resolution = true;
    let (mut session, step) = Session::begin(input).expect("begin");
    let req = match step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        req.correlation.kind,
        FamilyServiceKindV1::ResolveCheckObjects
    );

    // Reject duplicate / wrong-session requests without changing state.
    let dup_err = session
        .feed(event(1, EventValueV1::Parsed(ParsedInputV1::Cancel)))
        .expect_err("duplicate request_id 1");
    assert_eq!(dup_err.code, ErrorCodeV1::DuplicateRequest);
    assert!(session.pending_service().is_some());

    // Deliver valid service reply.
    let reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::CheckObjectsResolved {
            registered_masters: vec![master],
            objects: vec![CheckObjectSnapshotV1 {
                operand: op,
                input: CheckObjectInput {
                    object_id: Some(op.object_id),
                    name: "ResolvedBox".to_string(),
                    geometry: ObjectGeometryInput::Brep(make_exact_box_brep(
                        [0.0, 0.0, 0.0],
                        [1.0, 1.0, 1.0],
                    )),
                    claimed_master_id: Some(master),
                    expected_master_id: Some(master),
                    display_proxy: None,
                },
            }],
        },
    };
    let step = session
        .feed(event(2, EventValueV1::ServiceReply(reply)))
        .expect("service reply");
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    let FamilyPlanV1::Check {
        report, options, ..
    } = &plan.family;
    assert!(report.is_all_valid());
    assert_eq!(options.tolerance, DEFAULT_TOLERANCE);
}

#[test]
fn hardened_session_revision_matching_record_budget_and_disposition_sync() {
    // 1. Full OperandRefV1 matching: cached rev-1 does not satisfy rev-2 selection.
    let op_rev1 = operand(60);
    let op_rev2 = OperandRefV1 {
        object_id: op_rev1.object_id,
        revision: 2,
        component: None,
    };
    let snap_rev1 = CheckObjectSnapshotV1 {
        operand: op_rev1,
        input: CheckObjectInput {
            object_id: Some(op_rev1.object_id),
            name: "BoxRev1".to_string(),
            geometry: ObjectGeometryInput::Brep(make_exact_box_brep(
                [0.0, 0.0, 0.0],
                [1.0, 1.0, 1.0],
            )),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        },
    };
    let (mut s_rev, step) = Session::begin(base_input(
        vec![op_rev2],
        Vec::new(),
        vec![snap_rev1.clone()],
    ))
    .expect("begin rev mismatch");
    let req = match step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService for rev-2 operand, got {other:?}"),
    };

    // Required/pending service reply cannot omit op_rev2 and fall back to cache.
    let incomplete_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::CheckObjectsResolved {
            registered_masters: Vec::new(),
            objects: vec![snap_rev1],
        },
    };
    let miss_err = s_rev
        .feed(event(2, EventValueV1::ServiceReply(incomplete_reply)))
        .expect_err("incomplete reply must error");
    assert_eq!(miss_err.code, ErrorCodeV1::MissingObject);
    assert!(s_rev.pending_service().is_some());

    // 2. Cumulative record limit: 32,768 component operands = 65,536 records (exact boundary).
    let (mut s_budget, _) =
        Session::begin(base_input(Vec::new(), Vec::new(), Vec::new())).expect("begin budget");
    let mut batch1 = Vec::with_capacity(16_384);
    for i in 0..16_384u32 {
        let mut id = [0u8; 16];
        id[..4].copy_from_slice(&(i + 1).to_le_bytes());
        batch1.push(OperandRefV1 {
            object_id: id,
            revision: 1,
            component: Some(ComponentRefV1 {
                owner_id: id,
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: 1,
            }),
        });
    }
    let mut batch2 = Vec::with_capacity(16_384);
    for i in 16_384..32_768u32 {
        let mut id = [0u8; 16];
        id[..4].copy_from_slice(&(i + 1).to_le_bytes());
        batch2.push(OperandRefV1 {
            object_id: id,
            revision: 1,
            component: Some(ComponentRefV1 {
                owner_id: id,
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: 1,
            }),
        });
    }
    s_budget
        .feed(event(
            2,
            EventValueV1::Parsed(ParsedInputV1::Select(batch1)),
        ))
        .expect("first 32,768 records fit");
    s_budget
        .feed(event(
            3,
            EventValueV1::Parsed(ParsedInputV1::Select(batch2.clone())),
        ))
        .expect("exact 65,536 records fit");
    // Re-selecting duplicate does not fail.
    s_budget
        .feed(event(
            4,
            EventValueV1::Parsed(ParsedInputV1::Select(vec![batch2[0]])),
        ))
        .expect("duplicate does not consume budget");
    // One more new component operand exceeds 65,536 records.
    let extra = OperandRefV1 {
        object_id: [0xEE; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [0xEE; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 1,
        }),
    };
    let budget_err = s_budget
        .feed(event(
            5,
            EventValueV1::Parsed(ParsedInputV1::Select(vec![extra])),
        ))
        .expect_err("65,538 records must exceed MAX_RECORDS");
    assert_eq!(budget_err.code, ErrorCodeV1::LimitExceeded);

    // 3. ReportDisposition recomputes on Tolerance change and re-resolves on document revision bump.
    let mut broken_trim_brep = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    broken_trim_brep.faces[2].loops[0].trims[1].end_3d[2] += 0.05;
    broken_trim_brep.faces[2].loops[0].trims[1].end_uv[0] += 0.05;
    let op_disp = operand(70);
    let snap_disp = CheckObjectSnapshotV1 {
        operand: op_disp,
        input: CheckObjectInput {
            object_id: Some(op_disp.object_id),
            name: "GapBox".to_string(),
            geometry: ObjectGeometryInput::Brep(broken_trim_brep),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        },
    };
    let mut disp_input = base_input(vec![op_disp], Vec::new(), vec![snap_disp]);
    disp_input.family.confirm_report_disposition = true;
    let (mut s_disp, step_disp) = Session::begin(disp_input).expect("begin disp");
    match step_disp.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ReportDisposition { formatted_text, .. },
            ..
        } => assert!(formatted_text.contains("GapBox: invalid")),
        other => panic!("expected ReportDisposition, got {other:?}"),
    }

    // Raising tolerance to 0.1 at disposition recomputes the report cleanly.
    let step_tol = s_disp
        .feed(event(
            2,
            EventValueV1::Parsed(ParsedInputV1::SetOption(CheckOptionUpdateV1::Tolerance(
                0.1,
            ))),
        ))
        .expect("update tolerance at disposition");
    match step_tol.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ReportDisposition { formatted_text, .. },
            ..
        } => assert!(formatted_text.contains("GapBox: valid"), "{formatted_text}"),
        other => panic!("expected recomputed ReportDisposition, got {other:?}"),
    }

    // Advancing document revision at Enter forces fresh service re-check rather than emitting stale-revision Ready.
    let rev_bump_step = s_disp
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION, 3, REVISION + 1),
            value: EventValueV1::Parsed(ParsedInputV1::Enter),
        })
        .expect("enter at newer revision");
    assert!(
        matches!(rev_bump_step.outcome, StepOutcomeV1::AwaitService { .. }),
        "newer revision at ReportDisposition must require a fresh check, got {:?}",
        rev_bump_step.outcome
    );

    // When require_service_resolution is true, advancing revision at Enter emits AwaitService.
    let mut disp_srv_input = base_input(vec![op_disp], Vec::new(), Vec::new());
    disp_srv_input.family.require_service_resolution = true;
    disp_srv_input.family.confirm_report_disposition = true;
    let (mut s_disp_srv, step_srv) = Session::begin(disp_srv_input).expect("begin disp srv");
    let req_srv = match step_srv.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply_srv = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req_srv.correlation,
        result: FamilyServiceResultV1::CheckObjectsResolved {
            registered_masters: Vec::new(),
            objects: vec![CheckObjectSnapshotV1 {
                operand: op_disp,
                input: CheckObjectInput {
                    object_id: Some(op_disp.object_id),
                    name: "BoxSrv".to_string(),
                    geometry: ObjectGeometryInput::Brep(make_exact_box_brep(
                        [0.0, 0.0, 0.0],
                        [1.0, 1.0, 1.0],
                    )),
                    claimed_master_id: None,
                    expected_master_id: None,
                    display_proxy: None,
                },
            }],
        },
    };
    let step_at_disp = s_disp_srv
        .feed(event(2, EventValueV1::ServiceReply(reply_srv)))
        .expect("enter disposition");
    assert!(matches!(
        step_at_disp.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ReportDisposition { .. },
            ..
        }
    ));
    let step_recheck = s_disp_srv
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION, 3, REVISION + 1),
            value: EventValueV1::Parsed(ParsedInputV1::Enter),
        })
        .expect("re-request on newer revision");
    assert!(matches!(
        step_recheck.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
}
