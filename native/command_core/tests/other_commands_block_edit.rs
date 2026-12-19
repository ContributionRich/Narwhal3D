// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for the offline `BlockEdit` V1 session (#985).

use narwhal_command_core::other_commands::block_edit::v1::*;
use std::collections::BTreeMap;

const SESSION: u64 = 71;
const DOCUMENT: [u8; 16] = [42; 16];
const REVISION: u64 = 5;
const TOL: f64 = 1e-12;

fn id(tag: u8, n: u8) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[0] = tag;
    bytes[15] = n;
    bytes
}

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn op(object_id: ObjectIdV1) -> OperandRefV1 {
    OperandRefV1 {
        object_id,
        revision: 1,
        component: None,
    }
}

fn composed_xform(t: [f64; 3], rot_z: f64, rot_x: f64, s: [f64; 3]) -> Transform4x4V1 {
    let (sz, cz) = rot_z.sin_cos();
    let (sx, cx) = rot_x.sin_cos();
    let mt = translation_4x4(t).expect("t");
    let rz = [
        [cz, -sz, 0.0, 0.0],
        [sz, cz, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let rx = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, cx, -sx, 0.0],
        [0.0, sx, cx, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let ms = [
        [s[0], 0.0, 0.0, 0.0],
        [0.0, s[1], 0.0, 0.0],
        [0.0, 0.0, s[2], 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let r = mul_4x4(&mt, &rz).expect("m1");
    let r = mul_4x4(&r, &rx).expect("m2");
    mul_4x4(&r, &ms).expect("m3")
}

fn box_geom(origin: Point3, size: Point3) -> ExactGeometryV1 {
    ExactGeometryV1::Box {
        origin,
        x_axis: [size[0], 0.0, 0.0],
        y_axis: [0.0, size[1], 0.0],
        z_axis: [0.0, 0.0, size[2]],
    }
}

fn cyl_geom(base_center: Point3, radius: f64, height: f64) -> ExactGeometryV1 {
    ExactGeometryV1::Cylinder {
        base_center,
        x_axis: [radius, 0.0, 0.0],
        y_axis: [0.0, radius, 0.0],
        z_axis: [0.0, 0.0, height],
    }
}

fn assert_geom_approx(a: &ExactGeometryV1, b: &ExactGeometryV1, tol: f64) {
    let check_vec = |va: &[f64; 3], vb: &[f64; 3]| {
        for i in 0..3 {
            let diff = (va[i] - vb[i]).abs();
            assert!(diff <= tol, "diff {diff} > {tol} ({va:?} vs {vb:?})");
        }
    };
    match (a, b) {
        (
            ExactGeometryV1::Box {
                origin: o1,
                x_axis: x1,
                y_axis: y1,
                z_axis: z1,
            },
            ExactGeometryV1::Box {
                origin: o2,
                x_axis: x2,
                y_axis: y2,
                z_axis: z2,
            },
        )
        | (
            ExactGeometryV1::Cylinder {
                base_center: o1,
                x_axis: x1,
                y_axis: y1,
                z_axis: z1,
            },
            ExactGeometryV1::Cylinder {
                base_center: o2,
                x_axis: x2,
                y_axis: y2,
                z_axis: z2,
            },
        ) => {
            check_vec(o1, o2);
            check_vec(x1, x2);
            check_vec(y1, y2);
            check_vec(z1, z2);
        }
        (ExactGeometryV1::Point(p1), ExactGeometryV1::Point(p2)) => check_vec(p1, p2),
        _ => panic!("geometry variant mismatch: {a:?} vs {b:?}"),
    }
}

struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
    session_id: u64,
}

impl Driver {
    fn begin_with(
        definitions: Vec<BlockDefinitionFactV1>,
        object_facts: Vec<BlockObjectFactV1>,
        operands: Vec<OperandRefV1>,
    ) -> (Self, StepV1) {
        let (session, step) = Session::begin(InputV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION, 1, REVISION),
            operands,
            frame: Some(CPlaneFrameV1::WORLD_TOP),
            family: FamilyInputV1 {
                definitions,
                object_facts,
            },
        })
        .expect("begin");
        (
            Self {
                session,
                next_request: 2,
                revision: REVISION,
                session_id: SESSION,
            },
            step,
        )
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let c = corr(self.session_id, self.next_request, self.revision);
        let res = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: c,
            value: EventValueV1::Parsed(parsed),
        });
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }
}

#[test]
fn descriptor_is_valid() {
    block_edit_descriptor()
        .validate()
        .expect("valid descriptor");
}

#[test]
fn non_instance_reprompts_and_edit_member_maps_by_inverse_to_1e_12() {
    let def_id = id(b'D', 1);
    let mem_box = id(b'M', 1);
    let mem_cyl = id(b'M', 2);
    let inst_a = id(b'I', 1);
    let inst_b = id(b'I', 2);
    let plain_obj = id(b'O', 1);

    let xform_a = composed_xform([12.0, -4.0, 2.5], 0.85, -0.4, [2.0, 1.5, 0.75]);
    let xform_b = composed_xform([-3.0, 7.0, 1.0], -0.6, 0.2, [0.5, 2.0, 1.5]);

    let defs = vec![BlockDefinitionFactV1 {
        definition_id: def_id,
        name: "Assembly".to_owned(),
        linked: false,
        members: vec![
            BlockMemberFactV1 {
                member_id: mem_box,
                name: "Body".to_owned(),
                content: BlockMemberContentV1::Geometry(box_geom([0.0, 0.0, 0.0], [2.0, 2.0, 2.0])),
            },
            BlockMemberFactV1 {
                member_id: mem_cyl,
                name: "Boss".to_owned(),
                content: BlockMemberContentV1::Geometry(cyl_geom([1.0, 1.0, 0.0], 0.5, 3.0)),
            },
        ],
    }];

    let objs = vec![
        BlockObjectFactV1 {
            operand: op(inst_a),
            name: "InstA".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Instance {
                definition_id: def_id,
                transform: xform_a,
            },
        },
        BlockObjectFactV1 {
            operand: op(inst_b),
            name: "InstB".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Instance {
                definition_id: def_id,
                transform: xform_b,
            },
        },
        BlockObjectFactV1 {
            operand: op(plain_obj),
            name: "Plain".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Geometry(ExactGeometryV1::Point([0.0, 0.0, 0.0])),
        },
    ];

    let (mut driver, step) = Driver::begin_with(defs, objs, vec![]);
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectInstance,
            edit_view: None,
            ..
        }
    ));

    // Picking a non-instance object re-prompts cleanly at SelectInstance.
    let reprompt = driver.feed(ParsedInputV1::Select(vec![op(plain_obj)]));
    match reprompt.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(diag),
            edit_view,
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::SelectInstance);
            assert_eq!(diag.code, ErrorCodeV1::NotBlockInstance);
            assert!(diag.retryable);
            assert!(edit_view.is_none());
        }
        other => panic!("expected retryable NotBlockInstance, got {other:?}"),
    }

    // Now pick the valid block instance.
    let entered = driver.feed(ParsedInputV1::PickInstance(inst_a));
    match &entered.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: None,
            edit_view: Some(view),
            ..
        } => {
            assert_eq!(*prompt, FamilyPromptV1::EditMode);
            assert_eq!(view.edited_instance_id, inst_a);
            assert_eq!(view.edited_definition_id, def_id);
            assert_eq!(view.world_members.len(), 2);
            // Every other model object is locked and dimmed.
            assert_eq!(view.locked_dimmed_object_ids, vec![inst_b, plain_obj]);
        }
        other => panic!("expected EditMode with edit_view, got {other:?}"),
    }

    // Edit the box & cylinder in world space via interactive sub-prompts and direct edit.
    let edited_box_world = box_geom([13.0, -3.0, 3.0], [3.0, 4.0, 5.0]);
    let edited_cyl_world = cyl_geom([14.0, -2.0, 3.0], 1.5, 4.0);

    let step = driver.feed(ParsedInputV1::Option(BlockEditOptionV1::EditMember));
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::PickMemberToEdit)
    );
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitInput { .. }));

    let step = driver.feed(ParsedInputV1::PickMember(mem_box));
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::SupplyEditedMemberGeometry)
    );
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitInput { .. }));

    driver.feed(ParsedInputV1::EditedGeometry(edited_box_world.clone()));
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::EditMode));

    driver.feed(ParsedInputV1::EditMember {
        member_id: mem_cyl,
        edited_world_geometry: edited_cyl_world.clone(),
    });

    // Save commits in ONE Undo step.
    let saved = driver.feed(ParsedInputV1::Save);
    let plan = match saved.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    plan.validate().expect("valid plan");
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );

    let FamilyPlanV1::BlockEdit {
        final_members,
        unlock_undim_object_ids,
        ..
    } = plan.family;
    assert_eq!(unlock_undim_object_ids, vec![inst_b, plain_obj]);

    let inv_a = invert_affine_4x4(&xform_a).expect("inv A");
    let expected_box_def = edited_box_world.transformed(&inv_a).expect("inv box");
    let expected_cyl_def = edited_cyl_world.transformed(&inv_a).expect("inv cyl");

    let stored_box = match &final_members[0].content {
        BlockMemberContentV1::Geometry(g) => g,
        _ => panic!("expected geometry"),
    };
    let stored_cyl = match &final_members[1].content {
        BlockMemberContentV1::Geometry(g) => g,
        _ => panic!("expected geometry"),
    };

    assert_geom_approx(stored_box, &expected_box_def, TOL);
    assert_geom_approx(stored_cyl, &expected_cyl_def, TOL);
    assert!(!stored_box.is_tessellated());
    assert!(!stored_cyl.is_tessellated());
    assert_eq!(
        stored_box.surface_counts(),
        BTreeMap::from([(SurfaceKindV1::Plane, 6)])
    );
    assert_eq!(
        stored_cyl.surface_counts(),
        BTreeMap::from([(SurfaceKindV1::Plane, 2), (SurfaceKindV1::Cylinder, 1)])
    );
    assert!(driver.session.is_closed());
}

#[test]
fn remove_base_point_and_save_produce_exact_transforms_for_all_instances() {
    let def_id = id(b'D', 1);
    let mem1 = id(b'M', 1);
    let mem2 = id(b'M', 2);
    let inst1 = id(b'I', 1);
    let inst2 = id(b'I', 2);

    let local_box = box_geom([1.0, 2.0, 3.0], [2.0, 3.0, 4.0]);
    let local_cyl = cyl_geom([0.0, 0.0, 0.0], 1.0, 2.0);
    let xform1 = composed_xform([5.0, -2.0, 1.0], 0.5, 0.25, [2.0, 1.0, 3.0]);
    let xform2 = composed_xform([-8.0, 6.0, 4.0], -1.2, 0.7, [0.5, 2.5, 1.0]);

    let defs = vec![BlockDefinitionFactV1 {
        definition_id: def_id,
        name: "B".to_owned(),
        linked: false,
        members: vec![
            BlockMemberFactV1 {
                member_id: mem1,
                name: "Box".to_owned(),
                content: BlockMemberContentV1::Geometry(local_box.clone()),
            },
            BlockMemberFactV1 {
                member_id: mem2,
                name: "Cyl".to_owned(),
                content: BlockMemberContentV1::Geometry(local_cyl.clone()),
            },
        ],
    }];

    let objs = vec![
        BlockObjectFactV1 {
            operand: op(inst1),
            name: "I1".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Instance {
                definition_id: def_id,
                transform: xform1,
            },
        },
        BlockObjectFactV1 {
            operand: op(inst2),
            name: "I2".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Instance {
                definition_id: def_id,
                transform: xform2,
            },
        },
    ];

    let (mut driver, _) = Driver::begin_with(defs, objs, vec![op(inst1)]);
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::EditMode));

    // Remove mem1 -> world object at xform1 * local_box, member count drops from 2 to 1.
    driver.feed(ParsedInputV1::RemoveMembers(vec![mem1]));
    let view = driver.session.edit_view().expect("edit view");
    assert_eq!(view.world_members.len(), 1);

    // Change base point in world space -> every instance compensated so world geometry is fixed.
    let new_base_world = [9.5, 3.25, -4.0];
    driver.feed(ParsedInputV1::Option(BlockEditOptionV1::BasePoint));
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::PickBasePoint));
    driver.feed(ParsedInputV1::Point(new_base_world));
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::EditMode));

    let plan = match driver.feed(ParsedInputV1::Text("Save".to_owned())).outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");

    let FamilyPlanV1::BlockEdit {
        final_members,
        removed_to_model,
        updated_instances,
        ..
    } = plan.family;

    assert_eq!(final_members.len(), 1);
    assert_eq!(removed_to_model.len(), 1);
    let expected_removed = local_box.transformed(&xform1).expect("removed world");
    match &removed_to_model[0].world_kind {
        BlockObjectKindV1::Geometry(g) => assert_geom_approx(g, &expected_removed, TOL),
        _ => panic!("expected geometry"),
    }

    assert_eq!(updated_instances.len(), 2);
    let stored_cyl = match &final_members[0].content {
        BlockMemberContentV1::Geometry(g) => g,
        _ => panic!("expected geometry"),
    };
    // Both instances keep exact world geometry of mem2 to 1e-12!
    let orig_world_1 = local_cyl.transformed(&xform1).expect("ow1");
    let orig_world_2 = local_cyl.transformed(&xform2).expect("ow2");
    let new_world_1 = stored_cyl
        .transformed(&updated_instances[0].new_transform)
        .expect("nw1");
    let new_world_2 = stored_cyl
        .transformed(&updated_instances[1].new_transform)
        .expect("nw2");
    assert_geom_approx(&new_world_1, &orig_world_1, TOL);
    assert_geom_approx(&new_world_2, &orig_world_2, TOL);
}

#[test]
fn linked_definition_refused_and_cycles_refused_on_add() {
    let def_a = id(b'D', 1);
    let def_b = id(b'D', 2);
    let def_linked = id(b'D', 3);
    let inst_a = id(b'I', 1);
    let inst_b = id(b'I', 2);
    let inst_linked = id(b'I', 3);
    let plain = id(b'O', 1);

    let defs = vec![
        BlockDefinitionFactV1 {
            definition_id: def_a,
            name: "A".to_owned(),
            linked: false,
            members: vec![BlockMemberFactV1 {
                member_id: id(b'M', 1),
                name: "P".to_owned(),
                content: BlockMemberContentV1::Geometry(ExactGeometryV1::Point([1.0, 0.0, 0.0])),
            }],
        },
        BlockDefinitionFactV1 {
            definition_id: def_b,
            name: "B".to_owned(),
            linked: false,
            members: vec![BlockMemberFactV1 {
                member_id: id(b'M', 2),
                name: "NestedA".to_owned(),
                content: BlockMemberContentV1::Instance {
                    definition_id: def_a,
                    transform: IDENTITY_TRANSFORM,
                },
            }],
        },
        BlockDefinitionFactV1 {
            definition_id: def_linked,
            name: "Linked".to_owned(),
            linked: true,
            members: vec![],
        },
    ];

    let objs = vec![
        BlockObjectFactV1 {
            operand: op(inst_a),
            name: "IA".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Instance {
                definition_id: def_a,
                transform: IDENTITY_TRANSFORM,
            },
        },
        BlockObjectFactV1 {
            operand: op(inst_b),
            name: "IB".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Instance {
                definition_id: def_b,
                transform: IDENTITY_TRANSFORM,
            },
        },
        BlockObjectFactV1 {
            operand: op(inst_linked),
            name: "IL".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Instance {
                definition_id: def_linked,
                transform: IDENTITY_TRANSFORM,
            },
        },
        BlockObjectFactV1 {
            operand: op(plain),
            name: "Plain".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Geometry(ExactGeometryV1::Point([2.0, 3.0, 4.0])),
        },
    ];

    // Linked definition refused terminally on begin.
    let (linked_driver, linked_step) =
        Driver::begin_with(defs.clone(), objs.clone(), vec![op(inst_linked)]);
    match linked_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::LinkedDefinitionReadOnly);
        }
        other => panic!("expected terminal LinkedDefinitionReadOnly, got {other:?}"),
    }
    assert!(linked_driver.session.is_closed());

    // Direct and transitive cycles refused non-terminally on Add.
    let (mut driver, _) = Driver::begin_with(defs, objs, vec![op(inst_a)]);
    match driver.feed(ParsedInputV1::AddObjects(vec![inst_a])).outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(!terminal);
            assert_eq!(error.code, ErrorCodeV1::CycleDetected);
        }
        other => panic!("expected direct cycle refusal, got {other:?}"),
    }
    match driver.feed(ParsedInputV1::AddObjects(vec![inst_b])).outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(!terminal);
            assert_eq!(error.code, ErrorCodeV1::CycleDetected);
        }
        other => panic!("expected transitive cycle refusal, got {other:?}"),
    }
    assert!(!driver.session.is_closed());

    // Adding plain geometry succeeds, and Discard cancels without a plan.
    driver.feed(ParsedInputV1::Option(BlockEditOptionV1::Add));
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::SelectObjectsToAdd)
    );
    driver.feed(ParsedInputV1::Select(vec![op(plain)]));
    assert_eq!(
        driver
            .session
            .edit_view()
            .expect("view")
            .world_members
            .len(),
        2
    );

    let discarded = driver.feed(ParsedInputV1::Discard);
    assert_eq!(
        discarded.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::Discarded
        }
    );
    assert!(driver.session.is_closed());
}

#[test]
fn cancel_at_every_prompt_closes_cleanly_without_plan() {
    let def_id = id(b'D', 1);
    let mem_id = id(b'M', 1);
    let inst_id = id(b'I', 1);
    let defs = vec![BlockDefinitionFactV1 {
        definition_id: def_id,
        name: "B".to_owned(),
        linked: false,
        members: vec![BlockMemberFactV1 {
            member_id: mem_id,
            name: "P".to_owned(),
            content: BlockMemberContentV1::Geometry(ExactGeometryV1::Point([0.0, 0.0, 0.0])),
        }],
    }];
    let objs = vec![BlockObjectFactV1 {
        operand: op(inst_id),
        name: "I".to_owned(),
        locked: false,
        dimmed: false,
        kind: BlockObjectKindV1::Instance {
            definition_id: def_id,
            transform: IDENTITY_TRANSFORM,
        },
    }];

    for stage in 0..7 {
        let (mut driver, _) = Driver::begin_with(defs.clone(), objs.clone(), vec![]);
        if stage >= 1 {
            driver.feed(ParsedInputV1::PickInstance(inst_id));
        }
        match stage {
            2 => {
                driver.feed(ParsedInputV1::Option(BlockEditOptionV1::Add));
            }
            3 => {
                driver.feed(ParsedInputV1::Option(BlockEditOptionV1::Remove));
            }
            4 => {
                driver.feed(ParsedInputV1::Option(BlockEditOptionV1::BasePoint));
            }
            5 => {
                driver.feed(ParsedInputV1::Option(BlockEditOptionV1::EditMember));
            }
            6 => {
                driver.feed(ParsedInputV1::Option(BlockEditOptionV1::EditMember));
                driver.feed(ParsedInputV1::PickMember(mem_id));
            }
            _ => {}
        }
        let step = driver.feed(ParsedInputV1::Cancel);
        assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
        assert!(driver.session.is_closed());
        let err = driver
            .try_feed(ParsedInputV1::Save)
            .expect_err("closed after cancel");
        assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
    }
}

#[test]
fn envelope_correlation_version_nonfinite_and_service_rejections() {
    let def_id = id(b'D', 1);
    let mem_id = id(b'M', 1);
    let inst_id = id(b'I', 1);
    let defs = vec![BlockDefinitionFactV1 {
        definition_id: def_id,
        name: "B".to_owned(),
        linked: false,
        members: vec![BlockMemberFactV1 {
            member_id: mem_id,
            name: "P".to_owned(),
            content: BlockMemberContentV1::Geometry(ExactGeometryV1::Point([0.0, 0.0, 0.0])),
        }],
    }];
    let objs = vec![BlockObjectFactV1 {
        operand: op(inst_id),
        name: "I".to_owned(),
        locked: false,
        dimmed: false,
        kind: BlockObjectKindV1::Instance {
            definition_id: def_id,
            transform: IDENTITY_TRANSFORM,
        },
    }];

    // Bad version on begin.
    let err = Session::begin(InputV1 {
        schema_version: 2,
        correlation: corr(SESSION, 1, REVISION),
        operands: vec![],
        frame: None,
        family: FamilyInputV1 {
            definitions: defs.clone(),
            object_facts: objs.clone(),
        },
    })
    .expect_err("bad version");
    assert_eq!(err.code, ErrorCodeV1::UnsupportedVersion);

    let (mut driver, _) = Driver::begin_with(defs, objs, vec![op(inst_id)]);
    let saved_req = driver.session.correlation().request_id;

    // Non-finite payload rejected without advancing watermark.
    let err = driver
        .try_feed(ParsedInputV1::SetBasePoint([f64::NAN, 0.0, 0.0]))
        .expect_err("non-finite base point");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(driver.session.correlation().request_id, saved_req);

    // Stale revision rejected without advancing watermark.
    driver.revision = REVISION - 1;
    let err = driver
        .try_feed(ParsedInputV1::Save)
        .expect_err("stale revision");
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);
    assert_eq!(driver.session.correlation().request_id, saved_req);
    driver.revision = REVISION;

    // Duplicate and out-of-order request IDs rejected.
    let dup = driver
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION, 1, REVISION),
            value: EventValueV1::Parsed(ParsedInputV1::Save),
        })
        .expect_err("duplicate");
    assert_eq!(dup.code, ErrorCodeV1::DuplicateRequest);

    let gap = driver
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION, 9, REVISION),
            value: EventValueV1::Parsed(ParsedInputV1::Save),
        })
        .expect_err("out of order");
    assert_eq!(gap.code, ErrorCodeV1::OutOfOrderRequest);

    // Session remains healthy and completes cleanly on Save.
    let plan = match driver.feed(ParsedInputV1::Save).outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");
}

#[test]
fn hardening_duplicate_add_stale_revision_component_pick_prelocked_and_nested_basepoint() {
    let def_a = id(b'D', 1);
    let def_b = id(b'D', 2);
    let mem_a = id(b'M', 1);
    let mem_b_nested = id(b'M', 2);
    let inst_a = id(b'I', 1);
    let pre_locked_obj = id(b'O', 1);
    let add_obj = id(b'O', 2);

    let defs = vec![
        BlockDefinitionFactV1 {
            definition_id: def_a,
            name: "A".to_owned(),
            linked: false,
            members: vec![BlockMemberFactV1 {
                member_id: mem_a,
                name: "P".to_owned(),
                content: BlockMemberContentV1::Geometry(ExactGeometryV1::Point([3.0, 0.0, 0.0])),
            }],
        },
        BlockDefinitionFactV1 {
            definition_id: def_b,
            name: "B".to_owned(),
            linked: false,
            members: vec![BlockMemberFactV1 {
                member_id: mem_b_nested,
                name: "NestedA".to_owned(),
                content: BlockMemberContentV1::Instance {
                    definition_id: def_a,
                    transform: IDENTITY_TRANSFORM,
                },
            }],
        },
    ];
    let objs = vec![
        BlockObjectFactV1 {
            operand: op(inst_a),
            name: "IA".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Instance {
                definition_id: def_a,
                transform: IDENTITY_TRANSFORM,
            },
        },
        BlockObjectFactV1 {
            operand: op(pre_locked_obj),
            name: "AlreadyLocked".to_owned(),
            locked: true,
            dimmed: true,
            kind: BlockObjectKindV1::Geometry(ExactGeometryV1::Point([0.0, 0.0, 0.0])),
        },
        BlockObjectFactV1 {
            operand: op(add_obj),
            name: "ToAdd".to_owned(),
            locked: false,
            dimmed: false,
            kind: BlockObjectKindV1::Geometry(ExactGeometryV1::Point([5.0, 0.0, 0.0])),
        },
    ];

    // Component selection at SelectInstance re-prompts cleanly.
    let (mut comp_driver, _) = Driver::begin_with(defs.clone(), objs.clone(), vec![]);
    let comp_step = comp_driver.feed(ParsedInputV1::Select(vec![OperandRefV1 {
        object_id: inst_a,
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: inst_a,
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: 1,
        }),
    }]));
    assert!(matches!(
        comp_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectInstance,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                retryable: true,
                ..
            }),
            ..
        }
    ));

    let (mut driver, _) = Driver::begin_with(defs, objs, vec![op(inst_a)]);

    // Pre-locked+dimmed object must NOT be in locked_dimmed_object_ids / unlock_undim_object_ids.
    let view = driver.session.edit_view().expect("view");
    assert_eq!(view.locked_dimmed_object_ids, vec![add_obj]);

    // Duplicate object ID within a single Add batch is refused without mutating state.
    let dup_add = driver.feed(ParsedInputV1::AddObjects(vec![add_obj, add_obj]));
    assert!(matches!(
        dup_add.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::DuplicateRequest,
                retryable: true,
                ..
            }),
            ..
        }
    ));

    // Concurrent revision advance is refused as StaleRevision.
    driver.revision = REVISION + 1;
    let stale_adv = driver
        .try_feed(ParsedInputV1::Save)
        .expect_err("advanced revision");
    assert_eq!(stale_adv.code, ErrorCodeV1::StaleRevision);
    driver.revision = REVISION;

    // BasePoint shift emits nested instance compensation too!
    driver.feed(ParsedInputV1::SetBasePoint([2.0, 0.0, 0.0]));
    let plan = match driver.feed(ParsedInputV1::Save).outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");
    match plan.family {
        FamilyPlanV1::BlockEdit {
            updated_nested_instances,
            unlock_undim_object_ids,
            ..
        } => {
            assert_eq!(unlock_undim_object_ids, vec![add_obj]);
            assert_eq!(updated_nested_instances.len(), 1);
            assert_eq!(updated_nested_instances[0].parent_definition_id, def_b);
            assert_eq!(updated_nested_instances[0].member_id, mem_b_nested);
            assert!((updated_nested_instances[0].new_transform[0][3] - 2.0).abs() <= TOL);
        }
    }
}
