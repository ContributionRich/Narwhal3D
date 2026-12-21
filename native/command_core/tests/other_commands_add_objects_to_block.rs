// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for the offline `AddObjectsToBlock` V1 session (#984)
//! backed by `narwhal_document_core::blocks`.

use narwhal_command_core::other_commands::add_objects_to_block::v1::*;
use narwhal_pure_core::detmath::DetMath;

const SESSION: u64 = 98;
const DOCUMENT: [u8; 16] = [42; 16];
const REVISION: u64 = 5;
const LAYER: LayerId = 1;

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn op_ref(object_id: ObjectId, revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id,
        revision,
        component: None,
    }
}

fn make_def(
    id: BlockDefinitionId,
    name: &str,
    link_mode: BlockLinkMode,
    members: Vec<BlockMember>,
) -> BlockDefinition {
    BlockDefinition {
        id,
        name: name.to_owned(),
        description: String::new(),
        url: String::new(),
        url_description: String::new(),
        base_point: [0.0; 3],
        link_mode,
        link_path: None,
        members,
    }
}

fn make_instance(
    id: ObjectId,
    definition_id: BlockDefinitionId,
    transform: AffineTransform4x4,
    state: ObjectState,
) -> BlockInstance {
    BlockInstance {
        id,
        definition_id,
        transform,
        layer_id: LAYER,
        state,
        group_ids: Vec::new(),
    }
}

fn make_non_instance(
    id: ObjectId,
    kind: MemberGeometryKind,
    state: ObjectState,
) -> NonInstanceObject {
    NonInstanceObject {
        id,
        layer_id: LAYER,
        state,
        kind,
    }
}

fn trs_z(t: Point3, angle_rad: f64, s_xyz: [f64; 3]) -> AffineTransform4x4 {
    let [tx, ty, tz] = t;
    let [sx, sy, sz] = s_xyz;
    let (s, c) = angle_rad.dsin_cos();
    AffineTransform4x4::from_rows([
        [c * sx, -s * sy, 0.0, tx],
        [s * sx, c * sy, 0.0, ty],
        [0.0, 0.0, sz, tz],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .expect("valid TRS transform")
}

/// Independent analytical inverse of T(t) * Rz(theta) * S(s):
/// S(1/sx, 1/sy, 1/sz) * Rz(-theta) * T(-tx, -ty, -tz).
fn analytical_trs_z_inverse(t: Point3, angle_rad: f64, s_xyz: [f64; 3], p: Point3) -> Point3 {
    let [tx, ty, tz] = t;
    let [sx, sy, sz] = s_xyz;
    let (s, c) = angle_rad.dsin_cos();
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

fn assert_matrix_close(actual: &AffineTransform4x4, expected: &AffineTransform4x4, tol: f64) {
    assert!(
        actual.approx_eq(expected, tol),
        "matrix mismatch: actual={:?} expected={:?} tol={tol}",
        actual.rows,
        expected.rows
    );
}

struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
    session_id: u64,
}

impl Driver {
    fn start(
        block_table: BlockTable,
        object_facts: Vec<ObjectRevisionFactV1>,
        operands: Vec<OperandRefV1>,
    ) -> (Self, StepV1) {
        Self::start_with(SESSION, REVISION, block_table, object_facts, operands)
    }

    fn start_with(
        session_id: u64,
        revision: u64,
        block_table: BlockTable,
        object_facts: Vec<ObjectRevisionFactV1>,
        operands: Vec<OperandRefV1>,
    ) -> (Self, StepV1) {
        let input = InputV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(session_id, 1, revision),
            operands,
            frame: None,
            family: FamilyInputV1 {
                operation: AddObjectsToBlockOperationV1::AddObjectsToBlock,
                block_table,
                object_facts,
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
    let def_id = 1;
    let inst1_id = 2;
    let inst2_id = 3;
    let existing_id = 4;
    let pt_id = 5;

    let angle1 = 41.0_f64.to_radians();
    let xform1 = trs_z([12.0, -7.0, 4.5], angle1, [2.0, 0.25, 3.0]);
    let angle2 = -28.0_f64.to_radians();
    let xform2 = trs_z([-3.0, 15.0, 1.0], angle2, [1.5, 4.0, 0.5]);
    let world_p = [16.5, -2.25, 10.5];

    let existing_member = BlockMember {
        id: existing_id,
        layer_id: LAYER,
        kind: BlockMemberKind::Geometry {
            object_id: existing_id,
            kind: MemberGeometryKind::Point,
        },
    };

    let mut table = BlockTable::new();
    table
        .add_definition(make_def(
            def_id,
            "Bracket",
            BlockLinkMode::Embedded,
            vec![existing_member],
        ))
        .unwrap();
    table
        .add_instance(make_instance(inst1_id, def_id, xform1, ObjectState::Normal))
        .unwrap();
    table
        .add_instance(make_instance(inst2_id, def_id, xform2, ObjectState::Normal))
        .unwrap();
    table
        .add_non_instance(make_non_instance(
            pt_id,
            MemberGeometryKind::Point,
            ObjectState::Normal,
        ))
        .unwrap();

    let facts = vec![
        ObjectRevisionFactV1 {
            operand: op_ref(inst1_id, 2),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(inst2_id, 3),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(pt_id, 4),
            geometry: Some(NonInstanceGeometryFactV1::Point(world_p)),
        },
    ];

    let (mut driver, step0) = Driver::start(table.clone(), facts.clone(), Vec::new());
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
    assert_eq!(plan.consume_ids, Vec::<ObjectId>::new());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        plan.expected_operands,
        vec![op_ref(inst1_id, 2), op_ref(pt_id, 4)]
    );

    plan.verify_preconditions(DOCUMENT, REVISION, &table, &facts)
        .expect("preconditions match live BlockTable");

    let FamilyPlanV1::AddObjectsToBlock {
        target_definition_id,
        picked_instance_id,
        picked_transform,
        inverse_transform,
        additions,
    } = &plan.family;
    assert_eq!(*target_definition_id, def_id);
    assert_eq!(*picked_instance_id, inst1_id);
    assert!(picked_transform.bit_eq(&xform1));

    let roundtrip = compose_transforms(inverse_transform, picked_transform, None).unwrap();
    assert_matrix_close(&roundtrip, &AffineTransform4x4::IDENTITY, 1e-12);

    assert_eq!(additions.len(), 1);
    assert_eq!(
        additions[0].member,
        BlockMember {
            id: pt_id,
            layer_id: LAYER,
            kind: BlockMemberKind::Geometry {
                object_id: pt_id,
                kind: MemberGeometryKind::Point,
            },
        }
    );

    let expected_def_p =
        analytical_trs_z_inverse([12.0, -7.0, 4.5], angle1, [2.0, 0.25, 3.0], world_p);
    let BlockObjectGeometryFactV1::Point(stored_def_p) = additions[0].definition_space_geometry
    else {
        panic!("expected Point in definition_space_geometry");
    };
    assert_point_close(stored_def_p, expected_def_p, 1e-12);

    // Another instance of the same definition evaluates the added point at xform2 * inverse(xform1) * p.
    let eval_on_inst2 = transform_point_checked(&xform2, stored_def_p, None).unwrap();
    let expected_on_inst2 = transform_point_checked(&xform2, expected_def_p, None).unwrap();
    assert_point_close(eval_on_inst2, expected_on_inst2, 1e-12);

    // Picked instance evaluates back to world_p.
    let eval_on_inst1 = transform_point_checked(&xform1, stored_def_p, None).unwrap();
    assert_point_close(eval_on_inst1, world_p, 1e-12);

    // Apply membership edit through #1270's BlockTable::set_definition_members.
    let mut applied = table.clone();
    plan.apply_to_block_table(&mut applied, DOCUMENT, REVISION, &facts)
        .expect("apply_to_block_table succeeds");
    assert!(applied.non_instance(pt_id).is_none());
    let updated_def = applied.definition(def_id).unwrap();
    assert_eq!(
        updated_def.members,
        vec![existing_member, additions[0].member]
    );

    assert!(driver.session.is_closed());
    let err = driver
        .try_feed(ParsedInputV1::Cancel)
        .expect_err("closed session must reject further events");
    assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn linked_and_linked_embedded_definitions_are_refused_cleanly() {
    for link_mode in [BlockLinkMode::Linked, BlockLinkMode::EmbeddedAndLinked] {
        let def_id = 10;
        let inst_id = 11;
        let mut table = BlockTable::new();
        table
            .add_definition(make_def(def_id, "LinkedPart", link_mode, Vec::new()))
            .unwrap();
        table
            .add_instance(make_instance(
                inst_id,
                def_id,
                AffineTransform4x4::IDENTITY,
                ObjectState::Normal,
            ))
            .unwrap();
        let facts = vec![ObjectRevisionFactV1 {
            operand: op_ref(inst_id, 1),
            geometry: None,
        }];

        // Interactive pick refusal.
        let (mut driver, _) = Driver::start(table.clone(), facts.clone(), Vec::new());
        let err = refused_error(driver.feed(ParsedInputV1::PickInstance(inst_id)));
        assert_eq!(err.code, ErrorCodeV1::LinkedDefinitionRefused);
        assert!(driver.session.is_closed());

        // Preselected pick refusal.
        let (driver_pre, step_pre) = Driver::start(table, facts, vec![op_ref(inst_id, 1)]);
        let err_pre = refused_error(step_pre);
        assert_eq!(err_pre.code, ErrorCodeV1::LinkedDefinitionRefused);
        assert!(driver_pre.session.is_closed());
    }
}

#[test]
fn direct_and_transitive_nesting_cycles_and_self_pick_are_refused_and_acyclic_nests() {
    // C -> B -> D, plus independent E -> [pt_in_e]
    let def_d = 20;
    let def_b = 21;
    let def_c = 22;
    let def_e = 23;

    let inst_d_picked = 30;
    let inst_d_other = 31;
    let inst_d_in_b = 32;
    let inst_b_in_c = 33;
    let inst_c_model = 34;
    let valid_pt = 35;
    let inst_e_model = 36;
    let pt_in_e = 37;

    let mut table = BlockTable::new();
    table
        .add_definition(make_def(def_d, "D", BlockLinkMode::Embedded, Vec::new()))
        .unwrap();
    table
        .add_definition(make_def(
            def_b,
            "B",
            BlockLinkMode::Embedded,
            vec![BlockMember {
                id: inst_d_in_b,
                layer_id: LAYER,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: inst_d_in_b,
                    definition_id: def_d,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        ))
        .unwrap();
    table
        .add_definition(make_def(
            def_c,
            "C",
            BlockLinkMode::Embedded,
            vec![BlockMember {
                id: inst_b_in_c,
                layer_id: LAYER,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: inst_b_in_c,
                    definition_id: def_b,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        ))
        .unwrap();
    table
        .add_definition(make_def(
            def_e,
            "E",
            BlockLinkMode::Embedded,
            vec![BlockMember {
                id: pt_in_e,
                layer_id: LAYER,
                kind: BlockMemberKind::Geometry {
                    object_id: pt_in_e,
                    kind: MemberGeometryKind::Point,
                },
            }],
        ))
        .unwrap();

    let d_picked_xf = trs_z([10.0, 0.0, 0.0], 0.0, [2.0, 2.0, 2.0]);
    let e_model_xf = trs_z([14.0, 6.0, -2.0], 90.0_f64.to_radians(), [1.0, 1.0, 1.0]);

    table
        .add_instance(make_instance(
            inst_d_picked,
            def_d,
            d_picked_xf,
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .add_instance(make_instance(
            inst_d_other,
            def_d,
            AffineTransform4x4::IDENTITY,
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .add_instance(make_instance(
            inst_c_model,
            def_c,
            AffineTransform4x4::IDENTITY,
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .add_instance(make_instance(
            inst_e_model,
            def_e,
            e_model_xf,
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .add_non_instance(make_non_instance(
            valid_pt,
            MemberGeometryKind::Point,
            ObjectState::Normal,
        ))
        .unwrap();

    let facts = vec![
        ObjectRevisionFactV1 {
            operand: op_ref(inst_d_picked, 1),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(inst_d_other, 1),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(inst_c_model, 1),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(inst_e_model, 1),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(valid_pt, 1),
            geometry: Some(NonInstanceGeometryFactV1::Point([1.0, 2.0, 3.0])),
        },
    ];

    // 1. Picked instance itself.
    let (mut d1, _) = Driver::start(table.clone(), facts.clone(), vec![op_ref(inst_d_picked, 1)]);
    let err1 = refused_error(d1.feed(ParsedInputV1::SelectObjects(vec![valid_pt, inst_d_picked])));
    assert_eq!(err1.code, ErrorCodeV1::CannotAddPickedInstance);
    assert!(d1.session.is_closed());

    // 2. Direct cycle (another instance of D).
    let (mut d2, _) = Driver::start(table.clone(), facts.clone(), vec![op_ref(inst_d_picked, 1)]);
    let err2 = refused_error(d2.feed(ParsedInputV1::SelectObjects(vec![valid_pt, inst_d_other])));
    assert_eq!(err2.code, ErrorCodeV1::CyclicBlockNesting);
    assert!(d2.session.is_closed());

    // 3. Transitive cycle (instance of C -> B -> D).
    let (mut d3, _) = Driver::start(table.clone(), facts.clone(), vec![op_ref(inst_d_picked, 1)]);
    let err3 = refused_error(d3.feed(ParsedInputV1::SelectObjects(vec![valid_pt, inst_c_model])));
    assert_eq!(err3.code, ErrorCodeV1::CyclicBlockNesting);
    assert!(d3.session.is_closed());

    // 4. Acyclic nested instance E -> D succeeds and places NestedInstance at inverse(d_picked_xf) * e_model_xf.
    let (mut d4, _) = Driver::start(table.clone(), facts.clone(), vec![op_ref(inst_d_picked, 1)]);
    d4.feed(ParsedInputV1::SelectObjects(vec![inst_e_model]));
    let plan = ready_plan(d4.feed(ParsedInputV1::ConfirmSelection));
    let mut applied = table;
    plan.apply_to_block_table(&mut applied, DOCUMENT, REVISION, &facts)
        .expect("acyclic nested instance apply succeeds");
    assert!(applied.instance(inst_e_model).is_none());
    let expected_local = d_picked_xf.inverse().unwrap().compose(&e_model_xf).unwrap();
    let d_members = &applied.definition(def_d).unwrap().members;
    assert_eq!(d_members.len(), 1);
    match d_members[0].kind {
        BlockMemberKind::NestedInstance {
            instance_id,
            definition_id,
            transform,
        } => {
            assert_eq!(instance_id, inst_e_model);
            assert_eq!(definition_id, def_e);
            assert_matrix_close(&transform, &expected_local, 1e-12);
        }
        other => panic!("expected NestedInstance, got {other:?}"),
    }
}

#[test]
fn singular_and_non_finite_instance_transforms_are_refused_without_panicking() {
    let def_id = 40;
    let inst_id = 41;
    let pt_id = 42;
    let singular_xf = AffineTransform4x4::from_rows([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 5.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .expect("singular matrix is affine-valid");
    let nan_err = AffineTransform4x4::from_rows([
        [f64::NAN, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .expect_err("NaN matrix rejected by AffineTransform4x4");
    assert_eq!(nan_err, BlockError::InvalidTransform);

    let mut table_sing = BlockTable::new();
    table_sing
        .add_definition(make_def(def_id, "S", BlockLinkMode::Embedded, Vec::new()))
        .unwrap();
    table_sing
        .add_instance(make_instance(
            inst_id,
            def_id,
            singular_xf,
            ObjectState::Normal,
        ))
        .unwrap();

    // Singular transform on picked instance -> Refused(SingularTransform).
    let (mut d_sing, _) = Driver::start(
        table_sing,
        vec![ObjectRevisionFactV1 {
            operand: op_ref(inst_id, 1),
            geometry: None,
        }],
        Vec::new(),
    );
    let err = refused_error(d_sing.feed(ParsedInputV1::PickInstance(inst_id)));
    assert_eq!(err.code, ErrorCodeV1::SingularTransform);
    assert!(d_sing.session.is_closed());

    // Non-finite point fact in snapshot -> rejected at Session::begin with NonFinite.
    let mut table_nan = BlockTable::new();
    table_nan
        .add_definition(make_def(def_id, "S", BlockLinkMode::Embedded, Vec::new()))
        .unwrap();
    table_nan
        .add_non_instance(make_non_instance(
            pt_id,
            MemberGeometryKind::Point,
            ObjectState::Normal,
        ))
        .unwrap();
    let input_nan = InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION, 1, REVISION),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: AddObjectsToBlockOperationV1::AddObjectsToBlock,
            block_table: table_nan,
            object_facts: vec![ObjectRevisionFactV1 {
                operand: op_ref(pt_id, 1),
                geometry: Some(NonInstanceGeometryFactV1::Point([f64::NAN, 0.0, 0.0])),
            }],
        },
    };
    let err_begin = Session::begin(input_nan).expect_err("NaN point rejected at begin");
    assert_eq!(err_begin.code, ErrorCodeV1::NonFinite);
}

#[test]
fn cancel_at_every_prompt_closes_without_emitting_plan_or_undo_intent() {
    let def_id = 50;
    let inst_id = 51;
    let pt_id = 52;
    let mut table = BlockTable::new();
    table
        .add_definition(make_def(def_id, "B", BlockLinkMode::Embedded, Vec::new()))
        .unwrap();
    table
        .add_instance(make_instance(
            inst_id,
            def_id,
            AffineTransform4x4::IDENTITY,
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .add_non_instance(make_non_instance(
            pt_id,
            MemberGeometryKind::Point,
            ObjectState::Normal,
        ))
        .unwrap();
    let facts = vec![
        ObjectRevisionFactV1 {
            operand: op_ref(inst_id, 1),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(pt_id, 1),
            geometry: Some(NonInstanceGeometryFactV1::Point([1.0, 2.0, 3.0])),
        },
    ];

    // 1. Cancel at PickBlockInstance prompt.
    let (mut d1, _) = Driver::start(table.clone(), facts.clone(), Vec::new());
    let s1 = d1.feed(ParsedInputV1::Cancel);
    assert!(matches!(s1.outcome, StepOutcomeV1::Cancelled));
    assert!(d1.session.is_closed());

    // 2. Enter at PickBlockInstance prompt cancels.
    let (mut d2, _) = Driver::start(table.clone(), facts.clone(), Vec::new());
    let s2 = d2.feed(ParsedInputV1::Enter);
    assert!(matches!(s2.outcome, StepOutcomeV1::Cancelled));
    assert!(d2.session.is_closed());

    // 3. Cancel at SelectObjects prompt before staging.
    let (mut d3, _) = Driver::start(table.clone(), facts.clone(), Vec::new());
    d3.feed(ParsedInputV1::PickInstance(inst_id));
    let s3 = d3.feed(ParsedInputV1::Cancel);
    assert!(matches!(s3.outcome, StepOutcomeV1::Cancelled));
    assert!(d3.session.is_closed());

    // 4. Empty Enter at SelectObjects prompt cancels.
    let (mut d4, _) = Driver::start(table.clone(), facts.clone(), Vec::new());
    d4.feed(ParsedInputV1::PickInstance(inst_id));
    let s4 = d4.feed(ParsedInputV1::Enter);
    assert!(matches!(s4.outcome, StepOutcomeV1::Cancelled));
    assert!(d4.session.is_closed());

    // 5. Cancel at SelectObjects prompt AFTER staging objects still cancels cleanly.
    let (mut d5, _) = Driver::start(table, facts, Vec::new());
    d5.feed(ParsedInputV1::PickInstance(inst_id));
    d5.feed(ParsedInputV1::SelectObjects(vec![pt_id]));
    let s5 = d5.feed(ParsedInputV1::Cancel);
    assert!(matches!(s5.outcome, StepOutcomeV1::Cancelled));
    assert!(d5.session.is_closed());
}

#[test]
fn analytic_master_is_preserved_in_plan_and_applied_member() {
    let def_id = 60;
    let inst_id = 61;
    let cyl_id = 62;
    let inst_xf = trs_z([10.0, 0.0, 0.0], 90.0_f64.to_radians(), [2.0, 2.0, 2.0]);
    let cyl_world_xf = trs_z([4.0, 6.0, 2.0], 0.0, [1.0, 1.0, 1.0]);

    let mut table = BlockTable::new();
    table
        .add_definition(make_def(def_id, "Hub", BlockLinkMode::Embedded, Vec::new()))
        .unwrap();
    table
        .add_instance(make_instance(inst_id, def_id, inst_xf, ObjectState::Normal))
        .unwrap();
    table
        .add_non_instance(make_non_instance(
            cyl_id,
            MemberGeometryKind::Solid,
            ObjectState::Normal,
        ))
        .unwrap();
    let facts = vec![
        ObjectRevisionFactV1 {
            operand: op_ref(inst_id, 1),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(cyl_id, 2),
            geometry: Some(NonInstanceGeometryFactV1::Analytic(AnalyticMasterFactV1 {
                kind: AnalyticKindV1::Cylinder,
                recipe_id: 777,
                recipe_valid: true,
                parameters: [2.5, 8.0, 0.0, 0.0],
                transform: cyl_world_xf,
            })),
        },
    ];

    let (mut driver, _) = Driver::start(table.clone(), facts.clone(), vec![op_ref(inst_id, 1)]);
    driver.feed(ParsedInputV1::SelectObjects(vec![cyl_id]));
    let plan = ready_plan(driver.feed(ParsedInputV1::Enter));
    let FamilyPlanV1::AddObjectsToBlock {
        inverse_transform,
        additions,
        ..
    } = &plan.family;

    let expected_xf = compose_transforms(inverse_transform, &cyl_world_xf, None).unwrap();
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

    let mut applied = table;
    plan.apply_to_block_table(&mut applied, DOCUMENT, REVISION, &facts)
        .unwrap();
    assert_eq!(
        applied.definition(def_id).unwrap().members,
        vec![BlockMember {
            id: cyl_id,
            layer_id: LAYER,
            kind: BlockMemberKind::Geometry {
                object_id: cyl_id,
                kind: MemberGeometryKind::Solid,
            },
        }]
    );
}

#[test]
fn correlation_bounds_and_nonfinite_payload_rejections_preserve_watermark() {
    let def_id = 70;
    let inst_id = 71;
    let pt_id = 72;
    let mut table = BlockTable::new();
    table
        .add_definition(make_def(def_id, "W", BlockLinkMode::Embedded, Vec::new()))
        .unwrap();
    table
        .add_instance(make_instance(
            inst_id,
            def_id,
            AffineTransform4x4::IDENTITY,
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .add_non_instance(make_non_instance(
            pt_id,
            MemberGeometryKind::Point,
            ObjectState::Normal,
        ))
        .unwrap();
    let facts = vec![
        ObjectRevisionFactV1 {
            operand: op_ref(inst_id, 1),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(pt_id, 1),
            geometry: Some(NonInstanceGeometryFactV1::Point([1.0, 0.0, 0.0])),
        },
    ];

    let (mut driver, _) = Driver::start(table, facts, Vec::new());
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

#[test]
fn hidden_locked_and_definition_member_objects_are_refused_and_apply_is_atomic() {
    let def_id = 80;
    let inst_id = 81;
    let hidden_pt = 82;
    let locked_pt = 83;
    let existing_member_id = 84;
    let valid_pt = 85;

    let mut table = BlockTable::new();
    table
        .add_definition(make_def(
            def_id,
            "G",
            BlockLinkMode::Embedded,
            vec![BlockMember {
                id: existing_member_id,
                layer_id: LAYER,
                kind: BlockMemberKind::Geometry {
                    object_id: existing_member_id,
                    kind: MemberGeometryKind::Point,
                },
            }],
        ))
        .unwrap();
    table
        .add_instance(make_instance(
            inst_id,
            def_id,
            AffineTransform4x4::IDENTITY,
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .add_non_instance(make_non_instance(
            hidden_pt,
            MemberGeometryKind::Point,
            ObjectState::Hidden,
        ))
        .unwrap();
    table
        .add_non_instance(make_non_instance(
            locked_pt,
            MemberGeometryKind::Point,
            ObjectState::Locked,
        ))
        .unwrap();
    table
        .add_non_instance(make_non_instance(
            valid_pt,
            MemberGeometryKind::Point,
            ObjectState::Normal,
        ))
        .unwrap();

    let facts = vec![
        ObjectRevisionFactV1 {
            operand: op_ref(inst_id, 1),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(valid_pt, 2),
            geometry: Some(NonInstanceGeometryFactV1::Point([2.0, 3.0, 4.0])),
        },
    ];

    for bad_id in [hidden_pt, locked_pt, existing_member_id] {
        let (mut d, _) = Driver::start(table.clone(), facts.clone(), vec![op_ref(inst_id, 1)]);
        let err = refused_error(d.feed(ParsedInputV1::SelectObjects(vec![bad_id])));
        assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
    }

    // Valid plan fails atomically on stale revision without mutating BlockTable.
    let (mut d_ok, _) = Driver::start(table.clone(), facts.clone(), vec![op_ref(inst_id, 1)]);
    d_ok.feed(ParsedInputV1::SelectObjects(vec![valid_pt]));
    let plan = ready_plan(d_ok.feed(ParsedInputV1::ConfirmSelection));

    let stale_facts = vec![
        ObjectRevisionFactV1 {
            operand: op_ref(inst_id, 1),
            geometry: None,
        },
        ObjectRevisionFactV1 {
            operand: op_ref(valid_pt, 99),
            geometry: None,
        },
    ];
    let before = table.clone();
    let err = plan
        .apply_to_block_table(&mut table, DOCUMENT, REVISION, &stale_facts)
        .expect_err("stale revision must fail apply");
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);
    assert_eq!(table, before);
}
