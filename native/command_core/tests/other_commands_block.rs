// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_command_core::other_commands::block::v1::*;

const SESSION: u64 = 99;
const DOCUMENT: [u8; 16] = [0xAB; 16];
const REVISION: u64 = 12;

fn oid(n: u8) -> ObjectIdV1 {
    [1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0, 0, 0, 0, n]
}

fn did(n: u8) -> DefinitionIdV1 {
    [9, 8, 7, 6, 5, 4, 3, 2, 0, 0, 0, 0, 0, 0, 0, n]
}

fn operand(n: u8) -> OperandRefV1 {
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

fn begin_input(
    operands: Vec<OperandRefV1>,
    existing_definitions: Vec<ExistingDefinitionV1>,
    operand_definition_refs: Vec<OperandDefinitionRefV1>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(1),
        operands,
        frame: None,
        family: FamilyInputV1 {
            operation: BlockOperationV1::Block,
            cplane: CPlaneFrameV1::WORLD_TOP,
            existing_definitions,
            operand_definition_refs,
        },
    }
}

struct Driver {
    session: Session,
    next_request: u64,
}

impl Driver {
    fn start(
        operands: Vec<OperandRefV1>,
        existing_definitions: Vec<ExistingDefinitionV1>,
        operand_definition_refs: Vec<OperandDefinitionRefV1>,
    ) -> (Self, StepV1) {
        let (session, step) = Session::begin(begin_input(
            operands,
            existing_definitions,
            operand_definition_refs,
        ))
        .expect("valid initial snapshot");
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
fn preselected_three_members_base_point_5_0_0_and_metadata_produces_plan() {
    let existing = vec![ExistingDefinitionV1 {
        definition_id: did(1),
        name: "Block 01".into(),
        child_definition_ids: vec![],
    }];
    let (mut drv, first) =
        Driver::start(vec![operand(1), operand(2), operand(3)], existing, vec![]);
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
        action,
        instance_translation,
        instance_transform,
        member_relative_translation,
        member_transform,
    } = plan.family;

    assert_eq!(instance_translation, [5.0, 0.0, 0.0]);
    assert_eq!(member_relative_translation, [-5.0, 0.0, 0.0]);
    assert_eq!(
        instance_transform,
        [
            [1.0, 0.0, 0.0, 5.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
    );
    assert_eq!(
        member_transform,
        [
            [1.0, 0.0, 0.0, -5.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
    );
    match action {
        BlockActionV1::CreateDefinition {
            name,
            base_point,
            metadata,
            member_ids,
        } => {
            assert_eq!(name, "Block 02");
            assert_eq!(base_point, [5.0, 0.0, 0.0]);
            assert_eq!(metadata.description, "Bracket assembly");
            assert_eq!(metadata.url, "https://example.invalid/bracket");
            assert_eq!(metadata.url_description, "CAD Spec");
            assert_eq!(member_ids, vec![oid(1), oid(2), oid(3)]);
        }
        other => panic!("expected CreateDefinition, got {other:?}"),
    }
}

#[test]
fn empty_selection_cancels_cleanly_and_non_finite_base_point_is_rejected() {
    let (mut drv, first) = Driver::start(vec![], vec![], vec![]);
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
    let (mut drv2, _) = Driver::start(vec![], vec![], vec![]);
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
}

#[test]
fn name_collision_redefine_rename_and_cancel_flows() {
    let existing = vec![ExistingDefinitionV1 {
        definition_id: did(1),
        name: "ExistingPart".into(),
        child_definition_ids: vec![],
    }];

    // 1. Explicit Redefine
    let (mut drv_redef, _) = Driver::start(vec![operand(1)], existing.clone(), vec![]);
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
    match done.outcome {
        StepOutcomeV1::Ready { plan } => match plan.family {
            FamilyPlanV1::Block {
                action:
                    BlockActionV1::RedefineDefinition {
                        target_definition_id,
                        name,
                        ..
                    },
                ..
            } => {
                assert_eq!(target_definition_id, did(1));
                assert_eq!(name, "ExistingPart");
            }
            other => panic!("unexpected action {other:?}"),
        },
        other => panic!("expected Ready, got {other:?}"),
    }

    // 2. Rename picks a new name
    let (mut drv_ren, _) = Driver::start(vec![operand(1)], existing.clone(), vec![]);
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
    let (mut drv_cancel, _) = Driver::start(vec![operand(1)], existing, vec![]);
    drv_cancel.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    drv_cancel.feed(ParsedInputV1::Text("ExistingPart".into()));
    let cancelled = drv_cancel.feed(ParsedInputV1::Family(FamilyEventV1::CollisionChoice(
        CollisionChoiceV1::Cancel,
    )));
    assert!(matches!(cancelled.outcome, StepOutcomeV1::Cancelled));
    assert!(drv_cancel.session.is_closed());
}

#[test]
fn redefine_cycle_direct_and_transitive_are_refused_cleanly() {
    let def_d = did(4);
    let def_c = did(3);
    let def_b = did(2);
    let existing = vec![
        ExistingDefinitionV1 {
            definition_id: def_d,
            name: "D".into(),
            child_definition_ids: vec![],
        },
        ExistingDefinitionV1 {
            definition_id: def_c,
            name: "C".into(),
            child_definition_ids: vec![def_d],
        },
        ExistingDefinitionV1 {
            definition_id: def_b,
            name: "B".into(),
            child_definition_ids: vec![],
        },
    ];

    // Direct cycle: redefining D with an instance of D.
    let (mut drv_direct, _) = Driver::start(
        vec![operand(10)],
        existing.clone(),
        vec![OperandDefinitionRefV1 {
            object_id: oid(10),
            definition_id: def_d,
        }],
    );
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
    let (mut drv_trans, _) = Driver::start(
        vec![operand(11)],
        existing.clone(),
        vec![OperandDefinitionRefV1 {
            object_id: oid(11),
            definition_id: def_c,
        }],
    );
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

    // Acyclic nesting: redefining D with an instance of B (no cycle) succeeds.
    let (mut drv_ok, _) = Driver::start(
        vec![operand(12)],
        existing,
        vec![OperandDefinitionRefV1 {
            object_id: oid(12),
            definition_id: def_b,
        }],
    );
    drv_ok.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    drv_ok.feed(ParsedInputV1::Text("D".into()));
    let ok = drv_ok.feed(ParsedInputV1::Text("Redefine".into()));
    assert!(matches!(ok.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn cancel_at_every_prompt_closes_cleanly_without_plan() {
    // 1. Cancel at SelectObjects
    let (mut d1, _) = Driver::start(vec![], vec![], vec![]);
    assert!(matches!(
        d1.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d1.session.is_closed());

    // 2. Cancel at BasePoint
    let (mut d2, _) = Driver::start(vec![operand(1)], vec![], vec![]);
    assert!(matches!(
        d2.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d2.session.is_closed());

    // 3. Cancel at DefinitionName
    let (mut d3, _) = Driver::start(vec![operand(1)], vec![], vec![]);
    d3.feed(ParsedInputV1::Point([1.0, 0.0, 0.0]));
    assert!(matches!(
        d3.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d3.session.is_closed());

    // 4. Cancel at NameCollision
    let existing = vec![ExistingDefinitionV1 {
        definition_id: did(1),
        name: "Block 01".into(),
        child_definition_ids: vec![],
    }];
    let (mut d4, _) = Driver::start(vec![operand(1)], existing, vec![]);
    d4.feed(ParsedInputV1::Point([1.0, 0.0, 0.0]));
    d4.feed(ParsedInputV1::Text("Block 01".into()));
    assert!(matches!(
        d4.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d4.session.is_closed());
}

#[test]
fn revision_drift_subobject_components_and_plan_transform_invariants_are_enforced() {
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
    let err = Session::begin(begin_input(vec![subobj], vec![], vec![])).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);

    // Document revision drift (even forward) must be rejected so stale definition graphs cannot redefine.
    let (mut drv, _) = Driver::start(vec![operand(1)], vec![], vec![]);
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

    // Interactive Select without SelectObjects is refused when definitions exist (so cycle facts cannot be skipped).
    let existing = vec![ExistingDefinitionV1 {
        definition_id: did(1),
        name: "D".into(),
        child_definition_ids: vec![],
    }];
    let (mut drv_sel, _) = Driver::start(vec![], existing.clone(), vec![]);
    let need_facts = drv_sel.feed(ParsedInputV1::Select(vec![operand(2)]));
    assert!(matches!(
        need_facts.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjects,
            diagnostic: Some(_),
            ..
        }
    ));

    // Conflicting instance refs for one object are rejected.
    let conflict_err = Session::begin(begin_input(
        vec![operand(1)],
        existing,
        vec![
            OperandDefinitionRefV1 {
                object_id: oid(1),
                definition_id: did(1),
            },
            OperandDefinitionRefV1 {
                object_id: oid(1),
                definition_id: did(2),
            },
        ],
    ))
    .unwrap_err();
    assert_eq!(conflict_err.code, ErrorCodeV1::InvalidIdentity);

    // PlanV1::validate rejects a mismatched instance_transform.
    let (mut drv_plan, _) = Driver::start(vec![operand(1)], vec![], vec![]);
    drv_plan.feed(ParsedInputV1::Point([5.0, 0.0, 0.0]));
    let StepOutcomeV1::Ready { mut plan } = drv_plan.feed(ParsedInputV1::Enter).outcome else {
        panic!("expected Ready plan");
    };
    let FamilyPlanV1::Block {
        ref mut instance_transform,
        ..
    } = plan.family;
    *instance_transform = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    assert!(plan.validate().is_err());
}
