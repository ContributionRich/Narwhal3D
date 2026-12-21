// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_command_core::other_commands::block::v1::*;

const SESSION: u64 = 99;
const DOCUMENT: [u8; 16] = [0xAB; 16];
const REVISION: u64 = 12;
const LAYER: LayerId = 1;

fn oid(n: u64) -> ObjectId {
    1000 + n
}

fn did(n: u64) -> BlockDefinitionId {
    n
}

fn operand(n: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id: oid(n),
        revision: 1,
        component: None,
    }
}

fn corr(request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: SESSION,
        request_id,
        document_id: DOCUMENT,
        document_revision: REVISION,
    }
}

fn add_geom(table: &mut BlockTable, n: u64, kind: MemberGeometryKind, state: ObjectState) {
    table
        .add_non_instance(NonInstanceObject {
            id: oid(n),
            layer_id: LAYER,
            state,
            kind,
        })
        .unwrap();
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

fn base_table_with_geoms(count: u64) -> BlockTable {
    let mut table = BlockTable::new();
    for n in 1..=count {
        add_geom(
            &mut table,
            n,
            MemberGeometryKind::Solid,
            ObjectState::Normal,
        );
    }
    table
}

fn begin_input(operands: Vec<OperandRefV1>, block_table: BlockTable) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(1),
        operands,
        frame: None,
        family: FamilyInputV1 {
            operation: BlockOperationV1::Block,
            cplane: CPlaneFrameV1::WORLD_TOP,
            block_table,
        },
    }
}

struct Driver {
    session: Session,
    next_request: u64,
}

impl Driver {
    fn start(operands: Vec<OperandRefV1>, block_table: BlockTable) -> (Self, StepV1) {
        let (session, step) =
            Session::begin(begin_input(operands, block_table)).expect("valid initial snapshot");
        (
            Self {
                session,
                next_request: 2,
            },
            step,
        )
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(self.next_request),
            value: EventValueV1::Parsed(parsed),
        });
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }
}

#[test]
fn preselected_three_members_base_point_5_0_0_and_metadata_produces_plan_and_applies() {
    let mut table = base_table_with_geoms(3);
    table
        .add_definition(make_def(
            did(1),
            "Block 01",
            vec![BlockMember {
                id: 9001,
                layer_id: LAYER,
                kind: BlockMemberKind::Geometry {
                    object_id: 9001,
                    kind: MemberGeometryKind::Curve,
                },
            }],
        ))
        .unwrap();

    let (mut drv, first) = Driver::start(vec![operand(1), operand(2), operand(3)], table.clone());
    assert!(matches!(
        first.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::BasePoint,
            ..
        }
    ));

    let s2 = drv.feed(ParsedInputV1::Point([5.0, 0.0, 0.0]));
    match &s2.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DefinitionName { default_name, .. },
            ..
        } => {
            assert_eq!(default_name, "Block 02");
        }
        other => panic!("expected DefinitionName prompt, got {other:?}"),
    }

    drv.feed(ParsedInputV1::Option(BlockOptionV1::Description(
        "Bracket assembly".into(),
    )));
    drv.feed(ParsedInputV1::Option(BlockOptionV1::Url(
        "https://example.invalid/bracket".into(),
    )));
    drv.feed(ParsedInputV1::Option(BlockOptionV1::UrlDescription(
        "CAD Spec".into(),
    )));

    // Empty Enter accepts the prompt default "Block 02".
    let ready = drv.feed(ParsedInputV1::Enter);
    assert!(drv.session.is_closed());
    let StepOutcomeV1::Ready { plan } = ready.outcome else {
        panic!("expected Ready plan, got {:?}", ready.outcome);
    };
    plan.validate().unwrap();
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(plan.consume_ids, vec![oid(1), oid(2), oid(3)]);

    let FamilyPlanV1::Block {
        ref action,
        instance_translation,
        instance_transform,
        member_relative_translation,
        member_transform,
    } = plan.family;

    assert_eq!(instance_translation, [5.0, 0.0, 0.0]);
    assert_eq!(member_relative_translation, [-5.0, 0.0, 0.0]);
    assert_eq!(
        instance_transform,
        AffineTransform4x4::translation(5.0, 0.0, 0.0).unwrap()
    );
    assert_eq!(
        member_transform,
        AffineTransform4x4::translation(-5.0, 0.0, 0.0).unwrap()
    );
    match action {
        BlockActionV1::CreateDefinition {
            name,
            base_point,
            metadata,
            members,
        } => {
            assert_eq!(name, "Block 02");
            assert_eq!(*base_point, [5.0, 0.0, 0.0]);
            assert_eq!(metadata.description, "Bracket assembly");
            assert_eq!(metadata.url, "https://example.invalid/bracket");
            assert_eq!(metadata.url_description, "CAD Spec");
            assert_eq!(
                members.iter().map(|m| m.id).collect::<Vec<_>>(),
                vec![oid(1), oid(2), oid(3)]
            );
        }
        other => panic!("expected CreateDefinition, got {other:?}"),
    }

    // Apply the plan to the shared BlockTable and verify consumed objects & placed instance.
    let new_def_id = plan
        .apply_to_table(&mut table, Some(did(2)), oid(50), LAYER)
        .unwrap();
    assert_eq!(new_def_id, did(2));
    assert_eq!(table.definition_count(), 2);
    assert!(table.non_instance(oid(1)).is_none());
    assert!(table.non_instance(oid(2)).is_none());
    assert!(table.non_instance(oid(3)).is_none());
    let placed = table.instance(oid(50)).unwrap();
    assert_eq!(placed.definition_id, did(2));
    assert_eq!(placed.transform, instance_transform);
    let stored_def = table.definition_by_name("block 02").unwrap();
    assert_eq!(stored_def.id, did(2));
    assert_eq!(stored_def.members.len(), 3);
}

#[test]
fn empty_selection_cancels_cleanly_and_non_finite_base_point_is_rejected() {
    let table = base_table_with_geoms(1);
    let (mut drv, first) = Driver::start(vec![], table.clone());
    assert!(matches!(
        first.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjects,
            ..
        }
    ));
    let cancelled = drv.feed(ParsedInputV1::Select(vec![]));
    assert!(matches!(cancelled.outcome, StepOutcomeV1::Cancelled));
    assert!(drv.session.is_closed());

    // Start again, select 1 object, send NaN and Inf base points -> rejected without advancing watermark.
    let (mut drv2, _) = Driver::start(vec![], table);
    drv2.feed(ParsedInputV1::Select(vec![operand(1)]));

    let nan_err = drv2
        .try_feed(ParsedInputV1::Point([f64::NAN, 0.0, 0.0]))
        .unwrap_err();
    assert_eq!(nan_err.code, ErrorCodeV1::NonFinite);
    let inf_err = drv2
        .try_feed(ParsedInputV1::Point([0.0, f64::INFINITY, 0.0]))
        .unwrap_err();
    assert_eq!(inf_err.code, ErrorCodeV1::NonFinite);

    // Next valid point still works on the un-advanced request watermark.
    let ok = drv2.feed(ParsedInputV1::Point([1.0, 2.0, 3.0]));
    assert!(matches!(
        ok.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DefinitionName { .. },
            ..
        }
    ));

    // Whitespace-only name refuses and re-prompts.
    let empty_name = drv2.feed(ParsedInputV1::Text("   \t  ".into()));
    match empty_name.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DefinitionName { .. },
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::EmptyDefinitionName);
            assert!(err.retryable);
        }
        other => panic!("expected retryable EmptyDefinitionName, got {other:?}"),
    }

    // Control characters inside a name also refuse and re-prompt cleanly via normalize_definition_name.
    let ctrl_name = drv2.feed(ParsedInputV1::Text("Part\n01".into()));
    match ctrl_name.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DefinitionName { .. },
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);
            assert!(err.retryable);
        }
        other => panic!("expected retryable InvalidIdentity for control char, got {other:?}"),
    }
}

#[test]
fn name_collision_redefine_rename_and_cancel_flows() {
    let mut table = base_table_with_geoms(2);
    table
        .add_definition(make_def(
            did(1),
            "ExistingPart",
            vec![BlockMember {
                id: 9001,
                layer_id: LAYER,
                kind: BlockMemberKind::Geometry {
                    object_id: 9001,
                    kind: MemberGeometryKind::Curve,
                },
            }],
        ))
        .unwrap();

    // 1. Explicit Redefine
    let (mut drv_redef, _) = Driver::start(vec![operand(1)], table.clone());
    drv_redef.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    let col = drv_redef.feed(ParsedInputV1::Text("existingpart".into()));
    assert!(matches!(
        col.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::NameCollision {
                existing_definition_id,
                choices: [CollisionChoiceV1::Redefine, CollisionChoiceV1::Rename, CollisionChoiceV1::Cancel],
                ..
            },
            ..
        } if existing_definition_id == did(1)
    ));
    let done = drv_redef.feed(ParsedInputV1::Family(FamilyEventV1::CollisionChoice(
        CollisionChoiceV1::Redefine,
    )));
    match &done.outcome {
        StepOutcomeV1::Ready { plan } => {
            match &plan.family {
                FamilyPlanV1::Block {
                    action:
                        BlockActionV1::RedefineDefinition {
                            target_definition_id,
                            name,
                            ..
                        },
                    ..
                } => {
                    assert_eq!(*target_definition_id, did(1));
                    assert_eq!(name, "ExistingPart");
                }
                other => panic!("unexpected action {other:?}"),
            }
            let mut updated_table = table.clone();
            let applied_id = plan
                .apply_to_table(&mut updated_table, None, oid(60), LAYER)
                .unwrap();
            assert_eq!(applied_id, did(1));
            assert_eq!(updated_table.definition(did(1)).unwrap().members.len(), 1);
            assert_eq!(
                updated_table.definition(did(1)).unwrap().members[0].id,
                oid(1)
            );
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // 2. Rename picks a new name
    let (mut drv_ren, _) = Driver::start(vec![operand(1)], table.clone());
    drv_ren.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    drv_ren.feed(ParsedInputV1::Text("ExistingPart".into()));
    let back = drv_ren.feed(ParsedInputV1::Text("Rename".into()));
    assert!(matches!(
        back.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DefinitionName { .. },
            ..
        }
    ));
    let renamed = drv_ren.feed(ParsedInputV1::Text("FreshPart".into()));
    assert!(matches!(renamed.outcome, StepOutcomeV1::Ready { .. }));

    // 3. Cancel at NameCollision leaves document unchanged
    let (mut drv_cancel, _) = Driver::start(vec![operand(1)], table);
    drv_cancel.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    drv_cancel.feed(ParsedInputV1::Text("ExistingPart".into()));
    let cancelled = drv_cancel.feed(ParsedInputV1::Family(FamilyEventV1::CollisionChoice(
        CollisionChoiceV1::Cancel,
    )));
    assert!(matches!(cancelled.outcome, StepOutcomeV1::Cancelled));
    assert!(drv_cancel.session.is_closed());
}

#[test]
fn redefine_cycle_direct_and_transitive_and_depth_limit_are_refused_cleanly() {
    let def_d = did(4);
    let def_c = did(3);
    let def_b = did(2);

    let mut table = BlockTable::new();
    table.add_definition(make_def(def_d, "D", vec![])).unwrap();
    table
        .add_definition(make_def(
            def_c,
            "C",
            vec![BlockMember {
                id: 3001,
                layer_id: LAYER,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: 3001,
                    definition_id: def_d,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        ))
        .unwrap();
    table.add_definition(make_def(def_b, "B", vec![])).unwrap();

    // Top-level instances for D (oid 10), C (oid 11), and B (oid 12 at [10, 2, 0]).
    table
        .add_instance(BlockInstance {
            id: oid(10),
            definition_id: def_d,
            transform: AffineTransform4x4::IDENTITY,
            layer_id: LAYER,
            state: ObjectState::Normal,
            group_ids: vec![],
        })
        .unwrap();
    table
        .add_instance(BlockInstance {
            id: oid(11),
            definition_id: def_c,
            transform: AffineTransform4x4::IDENTITY,
            layer_id: LAYER,
            state: ObjectState::Normal,
            group_ids: vec![],
        })
        .unwrap();
    table
        .add_instance(BlockInstance {
            id: oid(12),
            definition_id: def_b,
            transform: AffineTransform4x4::translation(10.0, 2.0, 0.0).unwrap(),
            layer_id: LAYER,
            state: ObjectState::Normal,
            group_ids: vec![],
        })
        .unwrap();

    // Direct cycle: redefining D with an instance of D.
    let (mut drv_direct, _) = Driver::start(vec![operand(10)], table.clone());
    drv_direct.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    drv_direct.feed(ParsedInputV1::Text("D".into()));
    let direct_refused = drv_direct.feed(ParsedInputV1::Text("Redefine".into()));
    assert!(drv_direct.session.is_closed());
    match direct_refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::CyclicReference);
        }
        other => panic!("expected terminal CyclicReference refusal, got {other:?}"),
    }

    // Transitive cycle: redefining D with an instance of C (where C -> D).
    let (mut drv_trans, _) = Driver::start(vec![operand(11)], table.clone());
    drv_trans.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    drv_trans.feed(ParsedInputV1::Text("D".into()));
    let trans_refused = drv_trans.feed(ParsedInputV1::Text("Redefine".into()));
    assert!(drv_trans.session.is_closed());
    match trans_refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::CyclicReference);
        }
        other => panic!("expected terminal CyclicReference refusal, got {other:?}"),
    }

    // Acyclic nesting: redefining D with an instance of B (at [10, 2, 0]) and base point [5, 0, 0]
    // succeeds and stores relative nested transform T(-5,0,0) * T(10,2,0) = T(5,2,0).
    let (mut drv_ok, _) = Driver::start(vec![operand(12)], table.clone());
    drv_ok.feed(ParsedInputV1::Point([5.0, 0.0, 0.0]));
    drv_ok.feed(ParsedInputV1::Text("D".into()));
    let ok = drv_ok.feed(ParsedInputV1::Text("Redefine".into()));
    let StepOutcomeV1::Ready { plan } = ok.outcome else {
        panic!("expected Ready plan, got {:?}", ok.outcome);
    };
    let FamilyPlanV1::Block {
        action: BlockActionV1::RedefineDefinition { members, .. },
        ..
    } = &plan.family
    else {
        panic!("expected RedefineDefinition");
    };
    assert_eq!(members.len(), 1);
    match members[0].kind {
        BlockMemberKind::NestedInstance {
            instance_id,
            definition_id,
            transform,
        } => {
            assert_eq!(instance_id, oid(12));
            assert_eq!(definition_id, def_b);
            assert_eq!(
                transform,
                AffineTransform4x4::translation(5.0, 2.0, 0.0).unwrap()
            );
        }
        other => panic!("expected NestedInstance member, got {other:?}"),
    }
    plan.apply_to_table(&mut table, None, oid(70), LAYER)
        .unwrap();
    assert_eq!(table.nested_child_definitions(def_d), vec![def_b]);

    // Depth cap: chain of MAX_NESTING_DEPTH edges (65 defs: 1..=65); creating a wrapper around D65
    // exceeds MAX_NESTING_DEPTH and is refused cleanly.
    let mut depth_table = BlockTable::new();
    depth_table
        .add_definition(make_def(1, "Chain0", vec![]))
        .unwrap();
    for step in 1..=MAX_NESTING_DEPTH {
        let id = (step as u64) + 1;
        depth_table
            .add_definition(make_def(
                id,
                &format!("Chain{step}"),
                vec![BlockMember {
                    id: id * 10,
                    layer_id: LAYER,
                    kind: BlockMemberKind::NestedInstance {
                        instance_id: id * 10,
                        definition_id: id - 1,
                        transform: AffineTransform4x4::IDENTITY,
                    },
                }],
            ))
            .unwrap();
    }
    let top_def_id = (MAX_NESTING_DEPTH as u64) + 1;
    depth_table
        .add_instance(BlockInstance {
            id: oid(99),
            definition_id: top_def_id,
            transform: AffineTransform4x4::IDENTITY,
            layer_id: LAYER,
            state: ObjectState::Normal,
            group_ids: vec![],
        })
        .unwrap();
    let (mut drv_depth, _) = Driver::start(vec![operand(99)], depth_table);
    drv_depth.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    let depth_refused = drv_depth.feed(ParsedInputV1::Text("TooDeep".into()));
    assert!(drv_depth.session.is_closed());
    match depth_refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::NestingDepthExceeded);
        }
        other => panic!("expected NestingDepthExceeded refusal, got {other:?}"),
    }
}

#[test]
fn cancel_at_every_prompt_closes_cleanly_without_plan() {
    let mut table = base_table_with_geoms(1);
    table
        .add_definition(make_def(did(1), "Block 01", vec![]))
        .unwrap();

    // 1. Cancel at SelectObjects
    let (mut d1, _) = Driver::start(vec![], table.clone());
    assert!(matches!(
        d1.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d1.session.is_closed());

    // 2. Cancel at BasePoint
    let (mut d2, _) = Driver::start(vec![operand(1)], table.clone());
    assert!(matches!(
        d2.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d2.session.is_closed());

    // 3. Cancel at DefinitionName
    let (mut d3, _) = Driver::start(vec![operand(1)], table.clone());
    d3.feed(ParsedInputV1::Point([1.0, 0.0, 0.0]));
    assert!(matches!(
        d3.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d3.session.is_closed());

    // 4. Cancel at NameCollision
    let (mut d4, _) = Driver::start(vec![operand(1)], table);
    d4.feed(ParsedInputV1::Point([1.0, 0.0, 0.0]));
    d4.feed(ParsedInputV1::Text("Block 01".into()));
    assert!(matches!(
        d4.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d4.session.is_closed());
}

#[test]
fn revision_drift_subobject_components_unregistered_hidden_and_plan_invariants_are_enforced() {
    let mut table = base_table_with_geoms(1);
    add_geom(
        &mut table,
        2,
        MemberGeometryKind::Curve,
        ObjectState::Hidden,
    );
    add_geom(
        &mut table,
        3,
        MemberGeometryKind::Curve,
        ObjectState::Locked,
    );

    // Sub-object component operands must be refused so selecting an edge never consumes a solid.
    let subobj = OperandRefV1 {
        object_id: oid(1),
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: oid(1),
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 1,
        }),
    };
    let err = Session::begin(begin_input(vec![subobj], table.clone())).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);

    // Hidden, locked, and unregistered objects are refused cleanly.
    let hidden_err = Session::begin(begin_input(vec![operand(2)], table.clone())).unwrap_err();
    assert_eq!(hidden_err.code, ErrorCodeV1::UnsupportedRoute);
    let locked_err = Session::begin(begin_input(vec![operand(3)], table.clone())).unwrap_err();
    assert_eq!(locked_err.code, ErrorCodeV1::UnsupportedRoute);
    let missing_err = Session::begin(begin_input(vec![operand(999)], table.clone())).unwrap_err();
    assert_eq!(missing_err.code, ErrorCodeV1::InvalidIdentity);

    // Document revision drift (even forward) must be rejected so stale definition graphs cannot redefine.
    let (mut drv, _) = Driver::start(vec![operand(1)], table.clone());
    let rev_err = drv
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: CorrelationV1 {
                session_id: SESSION,
                request_id: 2,
                document_id: DOCUMENT,
                document_revision: REVISION + 1,
            },
            value: EventValueV1::Parsed(ParsedInputV1::Point([5.0, 0.0, 0.0])),
        })
        .unwrap_err();
    assert_eq!(rev_err.code, ErrorCodeV1::StaleRevision);

    // Interactive Select works directly when definitions exist because BlockTable owns instance facts.
    let mut table_with_def = table.clone();
    table_with_def
        .add_definition(make_def(did(1), "D", vec![]))
        .unwrap();
    let (mut drv_sel, _) = Driver::start(vec![], table_with_def);
    let selected = drv_sel.feed(ParsedInputV1::Select(vec![operand(1)]));
    assert!(matches!(
        selected.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::BasePoint,
            diagnostic: None,
            ..
        }
    ));

    // PlanV1::validate rejects a mismatched instance_transform.
    let (mut drv_plan, _) = Driver::start(vec![operand(1)], table);
    drv_plan.feed(ParsedInputV1::Point([5.0, 0.0, 0.0]));
    let StepOutcomeV1::Ready { mut plan } = drv_plan.feed(ParsedInputV1::Enter).outcome else {
        panic!("expected Ready plan");
    };
    let FamilyPlanV1::Block {
        ref mut instance_transform,
        ..
    } = plan.family;
    *instance_transform = AffineTransform4x4::IDENTITY;
    assert!(plan.validate().is_err());
}
