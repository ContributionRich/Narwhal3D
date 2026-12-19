// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for the offline `AddObjectsToBlock` V1 session (#984).

use narwhal_command_core::other_commands::add_objects_to_block::v1::*;

const SESSION: u64 = 98;
const DOCUMENT: [u8; 16] = [42; 16];
const REVISION: u64 = 5;

fn id(tag: u8) -> ObjectIdV1 {
    let mut out = [0u8; 16];
    out[0] = tag;
    out[15] = 1;
    out
}

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn op_ref(object_id: ObjectIdV1, revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id,
        revision,
        component: None,
    }
}

fn trs_z(t: Point3, angle_rad: f64, s_xyz: [f64; 3]) -> AffineMatrixV1 {
    let [tx, ty, tz] = t;
    let [sx, sy, sz] = s_xyz;
    let (s, c) = angle_rad.sin_cos();
    [
        c * sx,
        -s * sy,
        0.0,
        tx,
        s * sx,
        c * sy,
        0.0,
        ty,
        0.0,
        0.0,
        sz,
        tz,
        0.0,
        0.0,
        0.0,
        1.0,
    ]
}

/// Independent analytical inverse of T(t) * Rz(theta) * S(s):
/// S(1/sx, 1/sy, 1/sz) * Rz(-theta) * T(-tx, -ty, -tz).
fn analytical_trs_z_inverse(t: Point3, angle_rad: f64, s_xyz: [f64; 3], p: Point3) -> Point3 {
    let [tx, ty, tz] = t;
    let [sx, sy, sz] = s_xyz;
    let (s, c) = angle_rad.sin_cos();
    let dx = p[0] - tx;
    let dy = p[1] - ty;
    let dz = p[2] - tz;
    let rx = c * dx + s * dy;
    let ry = -s * dx + c * dy;
    [rx / sx, ry / sy, dz / sz]
}

fn assert_point_close(actual: Point3, expected: Point3, tol: f64) {
    for (axis, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        let diff = (a - e).abs();
        assert!(
            diff <= tol,
            "axis {axis}: actual={a} expected={e} diff={diff} > tol={tol}"
        );
    }
}

fn assert_matrix_close(actual: &AffineMatrixV1, expected: &AffineMatrixV1, tol: f64) {
    for (idx, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        let diff = (a - e).abs();
        assert!(
            diff <= tol,
            "entry {idx}: actual={a} expected={e} diff={diff} > tol={tol}"
        );
    }
}

struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
    session_id: u64,
}

impl Driver {
    fn start(
        definitions: Vec<BlockDefinitionFactV1>,
        objects: Vec<BlockObjectFactV1>,
        operands: Vec<OperandRefV1>,
    ) -> (Self, StepV1) {
        Self::start_with(SESSION, REVISION, definitions, objects, operands)
    }

    fn start_with(
        session_id: u64,
        revision: u64,
        definitions: Vec<BlockDefinitionFactV1>,
        objects: Vec<BlockObjectFactV1>,
        operands: Vec<OperandRefV1>,
    ) -> (Self, StepV1) {
        let input = InputV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(session_id, 1, revision),
            operands,
            frame: None,
            family: FamilyInputV1 {
                operation: AddObjectsToBlockOperationV1::AddObjectsToBlock,
                definitions,
                objects,
            },
        };
        let (session, step) = Session::begin(input).expect("valid initial snapshot");
        step.validate().expect("valid begin step");
        (
            Self {
                session,
                next_request: 2,
                revision,
                session_id,
            },
            step,
        )
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let event = EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(self.session_id, self.next_request, self.revision),
            value: EventValueV1::Parsed(parsed),
        };
        let result = self.session.feed(event);
        if let Ok(ref step) = result {
            step.validate().expect("emitted step must validate");
            self.next_request += 1;
        }
        result
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }
}

fn ready_plan(step: StepV1) -> PlanV1 {
    match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn refused_error(step: StepV1) -> ErrorV1 {
    match step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            error
        }
        other => panic!("expected Refused, got {other:?}"),
    }
}

#[test]
fn add_point_through_rotated_non_uniform_scaled_translated_instance() {
    let def_id = id(1);
    let inst1_id = id(2);
    let inst2_id = id(3);
    let existing_id = id(4);
    let pt_id = id(5);

    let angle1 = 41.0_f64.to_radians();
    let xform1 = trs_z([12.0, -7.0, 4.5], angle1, [2.0, 0.25, 3.0]);
    let angle2 = -28.0_f64.to_radians();
    let xform2 = trs_z([-3.0, 15.0, 1.0], angle2, [1.5, 4.0, 0.5]);
    let world_p = [16.5, -2.25, 10.5];

    let defs = vec![BlockDefinitionFactV1 {
        id: def_id,
        name: "Bracket".to_owned(),
        link_kind: BlockLinkKindV1::Embedded,
        base_point: [0.0; 3],
        member_ids: vec![existing_id],
    }];
    let objs = vec![
        BlockObjectFactV1 {
            operand: op_ref(existing_id, 1),
            placement: ObjectPlacementV1::DefinitionMember(def_id),
            geometry: BlockObjectGeometryFactV1::Point([0.0, 0.0, 0.0]),
        },
        BlockObjectFactV1 {
            operand: op_ref(inst1_id, 2),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_id,
                transform: xform1,
            },
        },
        BlockObjectFactV1 {
            operand: op_ref(inst2_id, 3),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_id,
                transform: xform2,
            },
        },
        BlockObjectFactV1 {
            operand: op_ref(pt_id, 4),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::Point(world_p),
        },
    ];

    let (mut driver, step0) = Driver::start(defs.clone(), objs.clone(), Vec::new());
    match &step0.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.stage, PromptStageV1::PickBlockInstance);
            assert_eq!(prompt.prompt, PICK_INSTANCE_PROMPT);
        }
        other => panic!("expected AwaitInput at PickBlockInstance, got {other:?}"),
    }

    let step1 = driver.feed(ParsedInputV1::PickInstance(inst1_id));
    match &step1.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.stage, PromptStageV1::SelectObjects);
            assert_eq!(prompt.prompt, SELECT_OBJECTS_PROMPT);
            assert_eq!(prompt.picked_instance_id, Some(inst1_id));
            assert_eq!(prompt.target_definition_id, Some(def_id));
        }
        other => panic!("expected AwaitInput at SelectObjects, got {other:?}"),
    }

    let step2 = driver.feed(ParsedInputV1::SelectObjects(vec![pt_id]));
    assert!(matches!(step2.outcome, StepOutcomeV1::AwaitInput { .. }));

    let plan = ready_plan(driver.feed(ParsedInputV1::ConfirmSelection));
    plan.validate().expect("emitted plan validates");
    assert_eq!(plan.consume_ids, Vec::<ObjectIdV1>::new());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        plan.expected_operands,
        vec![op_ref(inst1_id, 2), op_ref(pt_id, 4)]
    );

    plan.verify_preconditions(DOCUMENT, REVISION, &defs, &objs)
        .expect("preconditions match live snapshot");

    let FamilyPlanV1::AddObjectsToBlock {
        target_definition_id,
        picked_instance_id,
        picked_transform,
        inverse_transform,
        additions,
    } = &plan.family;
    assert_eq!(*target_definition_id, def_id);
    assert_eq!(*picked_instance_id, inst1_id);
    assert_eq!(*picked_transform, xform1);

    let roundtrip = compose_affine_v1(inverse_transform, picked_transform, None).unwrap();
    assert_matrix_close(&roundtrip, &IDENTITY_MATRIX_V1, 1e-12);

    assert_eq!(additions.len(), 1);
    let expected_def_p =
        analytical_trs_z_inverse([12.0, -7.0, 4.5], angle1, [2.0, 0.25, 3.0], world_p);
    let BlockObjectGeometryFactV1::Point(stored_def_p) = additions[0].definition_space_geometry
    else {
        panic!("expected Point in definition_space_geometry");
    };
    assert_point_close(stored_def_p, expected_def_p, 1e-12);

    // Another instance of the same definition evaluates the added point at xform2 * inverse(xform1) * p.
    let eval_on_inst2 = transform_point_v1(&xform2, stored_def_p, None).unwrap();
    let expected_on_inst2 = transform_point_v1(&xform2, expected_def_p, None).unwrap();
    assert_point_close(eval_on_inst2, expected_on_inst2, 1e-12);

    // Picked instance evaluates back to world_p.
    let eval_on_inst1 = transform_point_v1(&xform1, stored_def_p, None).unwrap();
    assert_point_close(eval_on_inst1, world_p, 1e-12);

    assert!(driver.session.is_closed());
    let err = driver
        .try_feed(ParsedInputV1::Cancel)
        .expect_err("closed session must reject further events");
    assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn linked_and_linked_embedded_definitions_are_refused_cleanly() {
    for link_kind in [BlockLinkKindV1::Linked, BlockLinkKindV1::LinkedAndEmbedded] {
        let def_id = id(10);
        let inst_id = id(11);
        let defs = vec![BlockDefinitionFactV1 {
            id: def_id,
            name: "LinkedPart".to_owned(),
            link_kind,
            base_point: [0.0; 3],
            member_ids: Vec::new(),
        }];
        let objs = vec![BlockObjectFactV1 {
            operand: op_ref(inst_id, 1),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_id,
                transform: IDENTITY_MATRIX_V1,
            },
        }];

        // Interactive pick refusal.
        let (mut driver, _) = Driver::start(defs.clone(), objs.clone(), Vec::new());
        let err = refused_error(driver.feed(ParsedInputV1::PickInstance(inst_id)));
        assert_eq!(err.code, ErrorCodeV1::LinkedDefinitionRefused);
        assert!(driver.session.is_closed());

        // Preselected pick refusal.
        let (driver_pre, step_pre) = Driver::start(defs, objs, vec![op_ref(inst_id, 1)]);
        let err_pre = refused_error(step_pre);
        assert_eq!(err_pre.code, ErrorCodeV1::LinkedDefinitionRefused);
        assert!(driver_pre.session.is_closed());
    }
}

#[test]
fn direct_and_transitive_nesting_cycles_and_self_pick_are_refused() {
    // C -> B -> D
    let def_d = id(20);
    let def_b = id(21);
    let def_c = id(22);

    let inst_d_picked = id(30);
    let inst_d_other = id(31);
    let inst_d_in_b = id(32);
    let inst_b_in_c = id(33);
    let inst_c_model = id(34);
    let valid_pt = id(35);

    let defs = vec![
        BlockDefinitionFactV1 {
            id: def_d,
            name: "D".to_owned(),
            link_kind: BlockLinkKindV1::Embedded,
            base_point: [0.0; 3],
            member_ids: Vec::new(),
        },
        BlockDefinitionFactV1 {
            id: def_b,
            name: "B".to_owned(),
            link_kind: BlockLinkKindV1::Embedded,
            base_point: [0.0; 3],
            member_ids: vec![inst_d_in_b],
        },
        BlockDefinitionFactV1 {
            id: def_c,
            name: "C".to_owned(),
            link_kind: BlockLinkKindV1::Embedded,
            base_point: [0.0; 3],
            member_ids: vec![inst_b_in_c],
        },
    ];
    let objs = vec![
        BlockObjectFactV1 {
            operand: op_ref(inst_d_in_b, 1),
            placement: ObjectPlacementV1::DefinitionMember(def_b),
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_d,
                transform: IDENTITY_MATRIX_V1,
            },
        },
        BlockObjectFactV1 {
            operand: op_ref(inst_b_in_c, 1),
            placement: ObjectPlacementV1::DefinitionMember(def_c),
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_b,
                transform: IDENTITY_MATRIX_V1,
            },
        },
        BlockObjectFactV1 {
            operand: op_ref(inst_d_picked, 1),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_d,
                transform: IDENTITY_MATRIX_V1,
            },
        },
        BlockObjectFactV1 {
            operand: op_ref(inst_d_other, 1),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_d,
                transform: IDENTITY_MATRIX_V1,
            },
        },
        BlockObjectFactV1 {
            operand: op_ref(inst_c_model, 1),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_c,
                transform: IDENTITY_MATRIX_V1,
            },
        },
        BlockObjectFactV1 {
            operand: op_ref(valid_pt, 1),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::Point([1.0, 2.0, 3.0]),
        },
    ];

    // 1. Picked instance itself.
    let (mut d1, _) = Driver::start(defs.clone(), objs.clone(), vec![op_ref(inst_d_picked, 1)]);
    let err1 = refused_error(d1.feed(ParsedInputV1::SelectObjects(vec![valid_pt, inst_d_picked])));
    assert_eq!(err1.code, ErrorCodeV1::CannotAddPickedInstance);
    assert!(d1.session.is_closed());

    // 2. Direct cycle (another instance of D).
    let (mut d2, _) = Driver::start(defs.clone(), objs.clone(), vec![op_ref(inst_d_picked, 1)]);
    let err2 = refused_error(d2.feed(ParsedInputV1::SelectObjects(vec![valid_pt, inst_d_other])));
    assert_eq!(err2.code, ErrorCodeV1::CyclicBlockNesting);
    assert!(d2.session.is_closed());

    // 3. Transitive cycle (instance of C -> B -> D).
    let (mut d3, _) = Driver::start(defs, objs, vec![op_ref(inst_d_picked, 1)]);
    let err3 = refused_error(d3.feed(ParsedInputV1::SelectObjects(vec![valid_pt, inst_c_model])));
    assert_eq!(err3.code, ErrorCodeV1::CyclicBlockNesting);
    assert!(d3.session.is_closed());
}

#[test]
fn singular_and_non_finite_instance_transforms_are_refused_without_panicking() {
    let def_id = id(40);
    let inst_id = id(41);
    let singular_xf: AffineMatrixV1 = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 0.0, 5.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let nan_xf: AffineMatrixV1 = [
        f64::NAN,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ];
    let defs = vec![BlockDefinitionFactV1 {
        id: def_id,
        name: "S".to_owned(),
        link_kind: BlockLinkKindV1::Embedded,
        base_point: [0.0; 3],
        member_ids: Vec::new(),
    }];

    // Singular transform on picked instance -> Refused(SingularTransform).
    let objs_sing = vec![BlockObjectFactV1 {
        operand: op_ref(inst_id, 1),
        placement: ObjectPlacementV1::ModelSpace,
        geometry: BlockObjectGeometryFactV1::BlockInstance {
            definition_id: def_id,
            transform: singular_xf,
        },
    }];
    let (mut d_sing, _) = Driver::start(defs.clone(), objs_sing, Vec::new());
    let err = refused_error(d_sing.feed(ParsedInputV1::PickInstance(inst_id)));
    assert_eq!(err.code, ErrorCodeV1::SingularTransform);
    assert!(d_sing.session.is_closed());

    // Non-finite transform in snapshot -> rejected at Session::begin with NonFinite.
    let objs_nan = vec![BlockObjectFactV1 {
        operand: op_ref(inst_id, 1),
        placement: ObjectPlacementV1::ModelSpace,
        geometry: BlockObjectGeometryFactV1::BlockInstance {
            definition_id: def_id,
            transform: nan_xf,
        },
    }];
    let input_nan = InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION, 1, REVISION),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: AddObjectsToBlockOperationV1::AddObjectsToBlock,
            definitions: defs,
            objects: objs_nan,
        },
    };
    let err_begin = Session::begin(input_nan).expect_err("NaN transform rejected at begin");
    assert_eq!(err_begin.code, ErrorCodeV1::NonFinite);
}

#[test]
fn cancel_at_every_prompt_closes_without_emitting_plan_or_undo_intent() {
    let def_id = id(50);
    let inst_id = id(51);
    let pt_id = id(52);
    let defs = vec![BlockDefinitionFactV1 {
        id: def_id,
        name: "B".to_owned(),
        link_kind: BlockLinkKindV1::Embedded,
        base_point: [0.0; 3],
        member_ids: Vec::new(),
    }];
    let objs = vec![
        BlockObjectFactV1 {
            operand: op_ref(inst_id, 1),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_id,
                transform: IDENTITY_MATRIX_V1,
            },
        },
        BlockObjectFactV1 {
            operand: op_ref(pt_id, 1),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::Point([1.0, 2.0, 3.0]),
        },
    ];

    // 1. Cancel at PickBlockInstance prompt.
    let (mut d1, _) = Driver::start(defs.clone(), objs.clone(), Vec::new());
    let s1 = d1.feed(ParsedInputV1::Cancel);
    assert!(matches!(s1.outcome, StepOutcomeV1::Cancelled));
    assert!(d1.session.is_closed());

    // 2. Enter at PickBlockInstance prompt cancels.
    let (mut d2, _) = Driver::start(defs.clone(), objs.clone(), Vec::new());
    let s2 = d2.feed(ParsedInputV1::Enter);
    assert!(matches!(s2.outcome, StepOutcomeV1::Cancelled));
    assert!(d2.session.is_closed());

    // 3. Cancel at SelectObjects prompt before staging.
    let (mut d3, _) = Driver::start(defs.clone(), objs.clone(), Vec::new());
    d3.feed(ParsedInputV1::PickInstance(inst_id));
    let s3 = d3.feed(ParsedInputV1::Cancel);
    assert!(matches!(s3.outcome, StepOutcomeV1::Cancelled));
    assert!(d3.session.is_closed());

    // 4. Empty Enter at SelectObjects prompt cancels.
    let (mut d4, _) = Driver::start(defs.clone(), objs.clone(), Vec::new());
    d4.feed(ParsedInputV1::PickInstance(inst_id));
    let s4 = d4.feed(ParsedInputV1::Enter);
    assert!(matches!(s4.outcome, StepOutcomeV1::Cancelled));
    assert!(d4.session.is_closed());

    // 5. Cancel at SelectObjects prompt AFTER staging objects still cancels cleanly.
    let (mut d5, _) = Driver::start(defs, objs, Vec::new());
    d5.feed(ParsedInputV1::PickInstance(inst_id));
    d5.feed(ParsedInputV1::SelectObjects(vec![pt_id]));
    let s5 = d5.feed(ParsedInputV1::Cancel);
    assert!(matches!(s5.outcome, StepOutcomeV1::Cancelled));
    assert!(d5.session.is_closed());
}

#[test]
fn analytic_master_is_preserved_in_plan() {
    let def_id = id(60);
    let inst_id = id(61);
    let cyl_id = id(62);
    let inst_xf = trs_z([10.0, 0.0, 0.0], 90.0_f64.to_radians(), [2.0, 2.0, 2.0]);
    let cyl_world_xf = trs_z([4.0, 6.0, 2.0], 0.0, [1.0, 1.0, 1.0]);

    let defs = vec![BlockDefinitionFactV1 {
        id: def_id,
        name: "Hub".to_owned(),
        link_kind: BlockLinkKindV1::Embedded,
        base_point: [0.0; 3],
        member_ids: Vec::new(),
    }];
    let objs = vec![
        BlockObjectFactV1 {
            operand: op_ref(inst_id, 1),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_id,
                transform: inst_xf,
            },
        },
        BlockObjectFactV1 {
            operand: op_ref(cyl_id, 2),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::Analytic(AnalyticMasterFactV1 {
                kind: AnalyticKindV1::Cylinder,
                recipe_id: 777,
                recipe_valid: true,
                parameters: [2.5, 8.0, 0.0, 0.0],
                transform: cyl_world_xf,
            }),
        },
    ];

    let (mut driver, _) = Driver::start(defs, objs, vec![op_ref(inst_id, 1)]);
    driver.feed(ParsedInputV1::SelectObjects(vec![cyl_id]));
    let plan = ready_plan(driver.feed(ParsedInputV1::Enter));
    let FamilyPlanV1::AddObjectsToBlock {
        inverse_transform,
        additions,
        ..
    } = &plan.family;

    let expected_xf = compose_affine_v1(inverse_transform, &cyl_world_xf, None).unwrap();
    match &additions[0].definition_space_geometry {
        BlockObjectGeometryFactV1::Analytic(master) => {
            assert_eq!(master.kind, AnalyticKindV1::Cylinder);
            assert_eq!(master.recipe_id, 777);
            assert!(master.recipe_valid);
            assert_eq!(master.parameters, [2.5, 8.0, 0.0, 0.0]);
            assert_matrix_close(&master.transform, &expected_xf, 1e-12);
        }
        other => panic!("expected Analytic master, got {other:?}"),
    }
}

#[test]
fn correlation_bounds_and_nonfinite_payload_rejections_preserve_watermark() {
    let def_id = id(70);
    let inst_id = id(71);
    let pt_id = id(72);
    let defs = vec![BlockDefinitionFactV1 {
        id: def_id,
        name: "W".to_owned(),
        link_kind: BlockLinkKindV1::Embedded,
        base_point: [0.0; 3],
        member_ids: Vec::new(),
    }];
    let objs = vec![
        BlockObjectFactV1 {
            operand: op_ref(inst_id, 1),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::BlockInstance {
                definition_id: def_id,
                transform: IDENTITY_MATRIX_V1,
            },
        },
        BlockObjectFactV1 {
            operand: op_ref(pt_id, 1),
            placement: ObjectPlacementV1::ModelSpace,
            geometry: BlockObjectGeometryFactV1::Point([1.0, 0.0, 0.0]),
        },
    ];

    let (mut driver, _) = Driver::start(defs, objs, Vec::new());
    let accepted_before = driver.session.last_request_id();

    // Non-finite point payload rejected without advancing watermark.
    let err_nan = driver
        .try_feed(ParsedInputV1::Point([f64::NAN, 0.0, 0.0]))
        .expect_err("NaN point rejected");
    assert_eq!(err_nan.code, ErrorCodeV1::NonFinite);
    assert_eq!(driver.session.last_request_id(), accepted_before);

    // Out-of-order request rejected without advancing watermark.
    let err_ooo = driver
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION, 99, REVISION),
            value: EventValueV1::Parsed(ParsedInputV1::PickInstance(inst_id)),
        })
        .expect_err("out of order rejected");
    assert_eq!(err_ooo.code, ErrorCodeV1::OutOfOrderRequest);
    assert_eq!(driver.session.last_request_id(), accepted_before);

    // Stale revision rejected without advancing watermark.
    let err_stale = driver
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION, 2, REVISION - 1),
            value: EventValueV1::Parsed(ParsedInputV1::PickInstance(inst_id)),
        })
        .expect_err("stale revision rejected");
    assert_eq!(err_stale.code, ErrorCodeV1::StaleRevision);

    // Unsolicited service reply rejected.
    let err_svc = driver
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION, 2, REVISION),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION,
                    service_request_id: 1,
                    document_id: DOCUMENT,
                    base_revision: REVISION,
                    kind: FamilyServiceKindV1::UnexpectedKindControl,
                },
                result: FamilyServiceResultV1::NamedRefusal {
                    error: ErrorV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        code: ErrorCodeV1::UnsupportedRoute,
                        correlation: None,
                        field: FamilyFieldV1::ServiceReply,
                        diagnostic: "unsolicited".to_owned(),
                        retryable: false,
                    },
                },
            }),
        })
        .expect_err("unsolicited service reply rejected");
    assert_eq!(err_svc.code, ErrorCodeV1::UnexpectedService);

    // Corrected request_id 2 still succeeds!
    let step = driver.feed(ParsedInputV1::PickInstance(inst_id));
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitInput { .. }));
    assert_eq!(driver.session.last_request_id(), 2);

    // Descriptor contract matches protocol rules.
    let desc = AddObjectsToBlockOperationV1::AddObjectsToBlock.descriptor();
    assert_eq!(desc.name, "AddObjectsToBlock");
    desc.validate().expect("descriptor validates");
}
