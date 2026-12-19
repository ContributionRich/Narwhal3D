// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for the offline `ReplaceBlock` V1 command session (`#998`).

use narwhal_command_core::other_commands::replace_block::v1::*;

const SESSION: u64 = 998;
const DOC: [u8; 16] = [0xD0; 16];
const REV: u64 = 12;

const fn id(tag: u8) -> [u8; 16] {
    [0xAA, 0xBB, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, tag]
}

const fn op(tag: u8, revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id(tag),
        revision,
        component: None,
    }
}

const fn xform(tx: f64, ty: f64, tz: f64, scale: f64) -> TransformMatrixV1 {
    [
        scale, -0.0, 0.0, tx, //
        0.0, scale, 0.0, ty, //
        0.0, 0.0, scale, tz, //
        0.0, 0.0, 0.0, 1.0,
    ]
}

fn corr(request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: SESSION,
        request_id,
        document_id: DOC,
        document_revision: REV,
    }
}

fn parsed_event(request_id: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(request_id),
        value: EventValueV1::Parsed(value),
    }
}

struct Driver {
    session: Session,
    next_request: u64,
}

impl Driver {
    fn begin(family: FamilyInputV1) -> (Self, StepV1) {
        let input = InputV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(1),
            operands: Vec::new(),
            frame: None,
            family,
        };
        let (session, step) = Session::begin(input).expect("valid ReplaceBlock snapshot");
        (
            Self {
                session,
                next_request: 2,
            },
            step,
        )
    }

    fn feed(&mut self, value: ParsedInputV1) -> StepV1 {
        let step = self
            .session
            .feed(parsed_event(self.next_request, value))
            .expect("accepted event");
        self.next_request += 1;
        step
    }

    fn try_feed(&mut self, value: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(parsed_event(self.next_request, value));
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }
}

#[test]
fn descriptor_validates() {
    assert!(Session::descriptor().validate().is_ok());
}

#[test]
fn pick_replacement_instance_preserves_ids_and_transforms_bit_for_bit() {
    let def_a = id(1);
    let def_b = id(2);
    let xf_1 = xform(10.25, -4.5, 3.75, 1.25);
    let xf_2 = xform(-1.0, 2.0, 0.5, 2.0);

    let inst_1 = BlockInstanceFactV1 {
        operand: op(10, 3),
        definition_id: def_a,
        transform: xf_1,
        mode: ObjectModeV1::Normal,
        owner_definition_id: None,
    };
    let inst_2 = BlockInstanceFactV1 {
        operand: op(11, 4),
        definition_id: def_b,
        transform: xf_2,
        mode: ObjectModeV1::Normal,
        owner_definition_id: None,
    };

    let (mut d, begin) = Driver::begin(FamilyInputV1 {
        definitions: vec![
            BlockDefinitionFactV1 {
                id: def_a,
                name: "ChairA".into(),
            },
            BlockDefinitionFactV1 {
                id: def_b,
                name: "ChairB".into(),
            },
        ],
        instances: vec![inst_1.clone(), inst_2.clone()],
        non_instances: vec![op(50, 1)],
        preselected_ids: Vec::new(),
    });
    assert!(matches!(
        begin.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectInstances { .. },
            ..
        }
    ));

    let s1 = d.feed(ParsedInputV1::Select(vec![op(10, 3)]));
    assert!(matches!(
        s1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectInstances { .. },
            ..
        }
    ));

    // No other instances of def_a exist -> skips AskAll straight to PickReplacement.
    let s2 = d.feed(ParsedInputV1::ConfirmSelection);
    assert!(matches!(
        s2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PickReplacement {
                has_other_instances: false,
                ..
            },
            ..
        }
    ));

    let s3 = d.feed(ParsedInputV1::PickReplacementInstance(id(11)));
    let StepOutcomeV1::Ready { plan } = s3.outcome else {
        panic!("expected Ready plan, got {:?}", s3.outcome);
    };
    assert!(d.session.is_closed());
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    plan.validate().expect("plan validates");
    plan.verify_preconditions(DOC, REV, &[inst_1, inst_2])
        .expect("preconditions match live snapshot");

    let FamilyPlanV1::ReplaceBlock {
        target_definition_id,
        include_all,
        patches,
    } = plan.family;
    assert_eq!(target_definition_id, def_b);
    assert!(!include_all);
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].instance_id, id(10));
    assert_eq!(patches[0].expected_old_definition_id, def_a);
    assert_eq!(patches[0].new_definition_id, def_b);
    assert!(transforms_bit_equal(&patches[0].preserved_transform, &xf_1));
}

#[test]
fn all_yes_includes_hidden_and_locked_and_list_selects_by_name() {
    let def_a = id(1);
    let def_b = id(2);
    let xf_n = xform(1.0, 2.0, 3.0, 1.0);
    let xf_h = xform(4.0, 5.0, 6.0, 1.0);
    let xf_l = xform(7.0, 8.0, 9.0, 1.0);

    let instances = vec![
        BlockInstanceFactV1 {
            operand: op(10, 1),
            definition_id: def_a,
            transform: xf_n,
            mode: ObjectModeV1::Normal,
            owner_definition_id: None,
        },
        BlockInstanceFactV1 {
            operand: op(11, 2),
            definition_id: def_a,
            transform: xf_h,
            mode: ObjectModeV1::Hidden,
            owner_definition_id: None,
        },
        BlockInstanceFactV1 {
            operand: op(12, 3),
            definition_id: def_a,
            transform: xf_l,
            mode: ObjectModeV1::Locked,
            owner_definition_id: None,
        },
    ];

    let family = FamilyInputV1 {
        definitions: vec![
            BlockDefinitionFactV1 {
                id: def_a,
                name: "BoltM6".into(),
            },
            BlockDefinitionFactV1 {
                id: def_b,
                name: "BoltM8".into(),
            },
        ],
        instances: instances.clone(),
        non_instances: Vec::new(),
        preselected_ids: vec![id(10)],
    };

    // Preselection skips SelectInstances and lands on AskAll because hidden+locked siblings exist.
    let (mut d_yes, begin_yes) = Driver::begin(family.clone());
    assert!(matches!(
        begin_yes.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::AskAll {
                sibling_count: 2,
                ..
            },
            ..
        }
    ));

    let p_pick = d_yes.feed(ParsedInputV1::All(true));
    assert!(matches!(
        p_pick.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PickReplacement {
                include_all: true,
                ..
            },
            ..
        }
    ));

    let p_list = d_yes.feed(ParsedInputV1::List);
    let StepOutcomeV1::AwaitInput {
        prompt: FamilyPromptV1::ChooseDefinitionName {
            available_names, ..
        },
        ..
    } = p_list.outcome
    else {
        panic!("expected ChooseDefinitionName prompt");
    };
    assert_eq!(
        available_names,
        vec!["BoltM6".to_string(), "BoltM8".to_string()]
    );

    let ready_yes = d_yes.feed(ParsedInputV1::Text("boltm8".into()));
    let StepOutcomeV1::Ready { plan: plan_yes } = ready_yes.outcome else {
        panic!("expected Ready plan, got {:?}", ready_yes.outcome);
    };
    plan_yes.verify_preconditions(DOC, REV, &instances).unwrap();
    let FamilyPlanV1::ReplaceBlock {
        include_all,
        patches,
        ..
    } = plan_yes.family;
    assert!(include_all);
    assert_eq!(patches.len(), 3);
    assert_eq!(patches[0].instance_id, id(10));
    assert_eq!(patches[1].instance_id, id(11));
    assert_eq!(patches[1].mode, ObjectModeV1::Hidden);
    assert!(transforms_bit_equal(&patches[1].preserved_transform, &xf_h));
    assert_eq!(patches[2].instance_id, id(12));
    assert_eq!(patches[2].mode, ObjectModeV1::Locked);
    assert!(transforms_bit_equal(&patches[2].preserved_transform, &xf_l));

    // All=No updates only the selected instance.
    let (mut d_no, _) = Driver::begin(family);
    d_no.feed(ParsedInputV1::All(false));
    d_no.feed(ParsedInputV1::Text("List".into()));
    let ready_no = d_no.feed(ParsedInputV1::ChooseDefinitionName("BoltM8".into()));
    let StepOutcomeV1::Ready { plan: plan_no } = ready_no.outcome else {
        panic!("expected Ready plan");
    };
    let FamilyPlanV1::ReplaceBlock {
        include_all,
        patches,
        ..
    } = plan_no.family;
    assert!(!include_all);
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].instance_id, id(10));
}

#[test]
fn direct_and_transitive_nesting_cycles_are_refused_cleanly() {
    let def_a = id(1);
    let def_d = id(2);
    let def_e = id(3);
    let def_r = id(4);

    // R -> E -> D -> A, plus top-level A.
    let instances = vec![
        BlockInstanceFactV1 {
            operand: op(10, 1),
            definition_id: def_a,
            transform: xform(0.0, 0.0, 0.0, 1.0),
            mode: ObjectModeV1::Normal,
            owner_definition_id: Some(def_d),
        },
        BlockInstanceFactV1 {
            operand: op(11, 1),
            definition_id: def_d,
            transform: xform(0.0, 0.0, 0.0, 1.0),
            mode: ObjectModeV1::Normal,
            owner_definition_id: Some(def_e),
        },
        BlockInstanceFactV1 {
            operand: op(12, 1),
            definition_id: def_e,
            transform: xform(0.0, 0.0, 0.0, 1.0),
            mode: ObjectModeV1::Normal,
            owner_definition_id: Some(def_r),
        },
        BlockInstanceFactV1 {
            operand: op(13, 1),
            definition_id: def_a,
            transform: xform(5.0, 0.0, 0.0, 1.0),
            mode: ObjectModeV1::Normal,
            owner_definition_id: None,
        },
    ];
    let defs = vec![
        BlockDefinitionFactV1 {
            id: def_a,
            name: "LeafA".into(),
        },
        BlockDefinitionFactV1 {
            id: def_d,
            name: "DefD".into(),
        },
        BlockDefinitionFactV1 {
            id: def_e,
            name: "DefE".into(),
        },
        BlockDefinitionFactV1 {
            id: def_r,
            name: "RootR".into(),
        },
    ];

    // Direct cycle: replace instance inside D with D via List.
    let (mut d_direct, _) = Driver::begin(FamilyInputV1 {
        definitions: defs.clone(),
        instances: instances.clone(),
        non_instances: Vec::new(),
        preselected_ids: vec![id(10)],
    });
    d_direct.feed(ParsedInputV1::All(false));
    d_direct.feed(ParsedInputV1::List);
    let refused_direct = d_direct.feed(ParsedInputV1::Text("DefD".into()));
    match refused_direct.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::NestingCycle);
        }
        other => panic!("expected NestingCycle Refused, got {other:?}"),
    }
    assert!(d_direct.session.is_closed());

    // Transitive cycle: replace instance inside D with R (R -> E -> D).
    let (mut d_trans, _) = Driver::begin(FamilyInputV1 {
        definitions: defs.clone(),
        instances: instances.clone(),
        non_instances: Vec::new(),
        preselected_ids: vec![id(10)],
    });
    d_trans.feed(ParsedInputV1::All(false));
    d_trans.feed(ParsedInputV1::List);
    let refused_trans = d_trans.feed(ParsedInputV1::Text("RootR".into()));
    match refused_trans.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::NestingCycle);
        }
        other => panic!("expected NestingCycle Refused, got {other:?}"),
    }
    assert!(d_trans.session.is_closed());

    // Transitive cycle via All=Yes starting from top-level instance id(13).
    let (mut d_all, _) = Driver::begin(FamilyInputV1 {
        definitions: defs,
        instances,
        non_instances: Vec::new(),
        preselected_ids: vec![id(13)],
    });
    d_all.feed(ParsedInputV1::All(true));
    d_all.feed(ParsedInputV1::List);
    let refused_all = d_all.feed(ParsedInputV1::Text("RootR".into()));
    assert!(matches!(
        refused_all.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::NestingCycle,
                ..
            },
            terminal: true
        }
    ));
}

#[test]
fn replacement_equal_to_current_definition_emits_no_change() {
    let def_a = id(1);
    let inst_1 = BlockInstanceFactV1 {
        operand: op(10, 1),
        definition_id: def_a,
        transform: xform(0.0, 0.0, 0.0, 1.0),
        mode: ObjectModeV1::Normal,
        owner_definition_id: None,
    };
    let (mut d, _) = Driver::begin(FamilyInputV1 {
        definitions: vec![BlockDefinitionFactV1 {
            id: def_a,
            name: "Unit".into(),
        }],
        instances: vec![inst_1],
        non_instances: Vec::new(),
        preselected_ids: vec![id(10)],
    });
    d.feed(ParsedInputV1::List);
    let step = d.feed(ParsedInputV1::Text("Unit".into()));
    assert_eq!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::AlreadyTargetDefinition
        }
    );
    assert!(d.session.is_closed());
}

#[test]
fn refuses_non_instances_and_unknown_definition_names() {
    let def_a = id(1);
    let inst_1 = BlockInstanceFactV1 {
        operand: op(10, 1),
        definition_id: def_a,
        transform: xform(0.0, 0.0, 0.0, 1.0),
        mode: ObjectModeV1::Normal,
        owner_definition_id: None,
    };
    let non_inst = op(50, 1);

    let family = FamilyInputV1 {
        definitions: vec![BlockDefinitionFactV1 {
            id: def_a,
            name: "Alpha".into(),
        }],
        instances: vec![inst_1],
        non_instances: vec![non_inst],
        preselected_ids: Vec::new(),
    };

    // Preselection containing a non-instance refuses cleanly on begin.
    let mut pre_non_inst = family.clone();
    pre_non_inst.preselected_ids = vec![id(50)];
    let (s_pre, begin_pre) = Driver::begin(pre_non_inst);
    assert!(matches!(
        begin_pre.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::NotABlockInstance,
                ..
            },
            terminal: true
        }
    ));
    assert!(s_pre.session.is_closed());

    // Interactive non-instance selection, non-instance replacement pick, and unknown name.
    let (mut d, _) = Driver::begin(family);
    let r_sel = d.feed(ParsedInputV1::Select(vec![non_inst]));
    assert!(matches!(
        r_sel.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::NotABlockInstance,
                ..
            },
            terminal: false
        }
    ));
    assert!(!d.session.is_closed());

    d.feed(ParsedInputV1::Select(vec![op(10, 1)]));
    d.feed(ParsedInputV1::ConfirmSelection);

    let r_pick = d.feed(ParsedInputV1::PickReplacementInstance(id(50)));
    assert!(matches!(
        r_pick.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::NotABlockInstance,
                ..
            },
            terminal: false
        }
    ));

    d.feed(ParsedInputV1::List);
    let r_name = d.feed(ParsedInputV1::Text("DoesNotExist".into()));
    assert!(matches!(
        r_name.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::UnknownDefinitionName,
                ..
            },
            terminal: false
        }
    ));

    // Can still cancel cleanly after non-terminal refusals.
    let cancel = d.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel.outcome, StepOutcomeV1::Cancelled);
    assert!(d.session.is_closed());
}

#[test]
fn cancel_at_every_prompt_leaves_no_plan_and_closes_session() {
    let def_a = id(1);
    let def_b = id(2);
    let instances = vec![
        BlockInstanceFactV1 {
            operand: op(10, 1),
            definition_id: def_a,
            transform: xform(0.0, 0.0, 0.0, 1.0),
            mode: ObjectModeV1::Normal,
            owner_definition_id: None,
        },
        BlockInstanceFactV1 {
            operand: op(11, 1),
            definition_id: def_a,
            transform: xform(1.0, 0.0, 0.0, 1.0),
            mode: ObjectModeV1::Hidden,
            owner_definition_id: None,
        },
    ];
    let family = FamilyInputV1 {
        definitions: vec![
            BlockDefinitionFactV1 {
                id: def_a,
                name: "A".into(),
            },
            BlockDefinitionFactV1 {
                id: def_b,
                name: "B".into(),
            },
        ],
        instances,
        non_instances: Vec::new(),
        preselected_ids: Vec::new(),
    };

    // 1. Cancel at SelectInstances.
    let (mut d1, _) = Driver::begin(family.clone());
    assert_eq!(
        d1.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(d1.session.is_closed());

    // 2. Cancel at AskAll.
    let (mut d2, _) = Driver::begin(family.clone());
    d2.feed(ParsedInputV1::SelectIds(vec![id(10)]));
    let ask_all = d2.feed(ParsedInputV1::ConfirmSelection);
    assert!(matches!(
        ask_all.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::AskAll { .. },
            ..
        }
    ));
    assert_eq!(
        d2.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(d2.session.is_closed());

    // 3. Cancel at PickReplacement.
    let (mut d3, _) = Driver::begin(family.clone());
    d3.feed(ParsedInputV1::SelectIds(vec![id(10)]));
    d3.feed(ParsedInputV1::ConfirmSelection);
    let pick = d3.feed(ParsedInputV1::All(true));
    assert!(matches!(
        pick.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PickReplacement { .. },
            ..
        }
    ));
    assert_eq!(
        d3.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(d3.session.is_closed());

    // 4. Cancel at ChooseDefinitionName.
    let (mut d4, _) = Driver::begin(family);
    d4.feed(ParsedInputV1::SelectIds(vec![id(10)]));
    d4.feed(ParsedInputV1::ConfirmSelection);
    d4.feed(ParsedInputV1::All(false));
    let choose = d4.feed(ParsedInputV1::List);
    assert!(matches!(
        choose.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ChooseDefinitionName { .. },
            ..
        }
    ));
    assert_eq!(
        d4.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(d4.session.is_closed());

    // Closed session rejects subsequent events without changing watermark.
    let err = d4
        .try_feed(ParsedInputV1::Enter)
        .expect_err("closed session rejects further input");
    assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn verify_preconditions_rejects_stale_transform_or_cycle() {
    let def_a = id(1);
    let def_b = id(2);
    let xf_orig = xform(2.0, 3.0, 4.0, 1.0);
    let inst_orig = BlockInstanceFactV1 {
        operand: op(10, 1),
        definition_id: def_a,
        transform: xf_orig,
        mode: ObjectModeV1::Normal,
        owner_definition_id: None,
    };

    let (mut d, _) = Driver::begin(FamilyInputV1 {
        definitions: vec![
            BlockDefinitionFactV1 {
                id: def_a,
                name: "A".into(),
            },
            BlockDefinitionFactV1 {
                id: def_b,
                name: "B".into(),
            },
        ],
        instances: vec![inst_orig.clone()],
        non_instances: Vec::new(),
        preselected_ids: vec![id(10)],
    });
    d.feed(ParsedInputV1::List);
    let StepOutcomeV1::Ready { plan } = d.feed(ParsedInputV1::Text("B".into())).outcome else {
        panic!("expected Ready plan");
    };

    // Stale transform in live state is caught before apply.
    let mut inst_moved = inst_orig.clone();
    inst_moved.transform[3] = 999.0;
    let err = plan
        .verify_preconditions(DOC, REV, &[inst_moved])
        .expect_err("mutated live transform must be caught");
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);

    // Stale mode in live state is also caught before apply.
    let mut inst_locked = inst_orig;
    inst_locked.mode = ObjectModeV1::Locked;
    let mode_err = plan
        .verify_preconditions(DOC, REV, &[inst_locked])
        .expect_err("mutated live mode must be caught");
    assert_eq!(mode_err.code, ErrorCodeV1::StaleRevision);
}

#[test]
fn nil_picker_and_component_selections_reject_without_advancing_watermark() {
    let def_a = id(1);
    let def_b = id(2);
    let inst_1 = BlockInstanceFactV1 {
        operand: op(10, 1),
        definition_id: def_a,
        transform: xform(0.0, 0.0, 0.0, 1.0),
        mode: ObjectModeV1::Normal,
        owner_definition_id: None,
    };

    let (mut d, _) = Driver::begin(FamilyInputV1 {
        definitions: vec![
            BlockDefinitionFactV1 {
                id: def_a,
                name: "A".into(),
            },
            BlockDefinitionFactV1 {
                id: def_b,
                name: "B".into(),
            },
        ],
        instances: vec![inst_1],
        non_instances: Vec::new(),
        preselected_ids: Vec::new(),
    });

    let comp_err = d
        .try_feed(ParsedInputV1::Select(vec![OperandRefV1 {
            object_id: id(10),
            revision: 1,
            component: Some(ComponentRefV1 {
                owner_id: id(10),
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: 1,
            }),
        }]))
        .expect_err("component selection must be rejected");
    assert_eq!(comp_err.code, ErrorCodeV1::UnsupportedRoute);

    let nil_sel_err = d
        .try_feed(ParsedInputV1::SelectIds(vec![[0u8; 16]]))
        .expect_err("nil SelectIds must be rejected");
    assert_eq!(nil_sel_err.code, ErrorCodeV1::InvalidIdentity);

    // Watermark did not advance on errors, so next_request (2) is still accepted.
    d.feed(ParsedInputV1::SelectIds(vec![id(10)]));
    d.feed(ParsedInputV1::ConfirmSelection);

    let nil_pick_err = d
        .try_feed(ParsedInputV1::PickReplacementInstance([0u8; 16]))
        .expect_err("nil PickReplacementInstance must be rejected");
    assert_eq!(nil_pick_err.code, ErrorCodeV1::InvalidIdentity);

    // Cancel still works at the unadvanced watermark.
    assert_eq!(
        d.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
}
