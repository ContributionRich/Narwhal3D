// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for the offline `ReplaceBlock` V1 command session (`#998`)
//! backed by `narwhal_document_core::blocks`.

use narwhal_command_core::other_commands::replace_block::v1::*;
use narwhal_document_core::blocks::{BlockLinkMode, MemberGeometryKind};
use std::collections::BTreeMap;

const SESSION: u64 = 998;
const DOC: [u8; 16] = [0xD0; 16];
const REV: u64 = 12;

const fn id(tag: u8) -> ObjectId {
    0xAA_BB_00_00_00_00_00_00 | (tag as u64)
}

const fn op(tag: u8, revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id(tag),
        revision,
        component: None,
    }
}

fn xform(tx: f64, ty: f64, tz: f64, scale: f64) -> AffineTransform4x4 {
    AffineTransform4x4::from_rows([
        [scale, -0.0, 0.0, tx],
        [0.0, scale, 0.0, ty],
        [0.0, 0.0, scale, tz],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .expect("valid affine transform")
}

fn make_def(def_id: BlockDefinitionId, name: &str) -> BlockDefinition {
    BlockDefinition {
        id: def_id,
        name: name.to_string(),
        description: String::new(),
        url: String::new(),
        url_description: String::new(),
        base_point: [0.0, 0.0, 0.0],
        link_mode: BlockLinkMode::Embedded,
        link_path: None,
        members: vec![BlockMember {
            id: 0xBB_CC_00_00_00_00_00_00 | (def_id & 0xFF),
            layer_id: 1,
            kind: BlockMemberKind::Geometry {
                object_id: 0xBB_CC_00_00_00_00_00_00 | (def_id & 0xFF),
                kind: MemberGeometryKind::Solid,
            },
        }],
    }
}

fn make_instance(
    inst_id: ObjectId,
    definition_id: BlockDefinitionId,
    transform: AffineTransform4x4,
    state: ObjectState,
) -> BlockInstance {
    BlockInstance {
        id: inst_id,
        definition_id,
        transform,
        layer_id: 1,
        state,
        group_ids: Vec::new(),
    }
}

fn make_nested_member(
    inst_id: ObjectId,
    definition_id: BlockDefinitionId,
    transform: AffineTransform4x4,
) -> BlockMember {
    BlockMember {
        id: inst_id,
        layer_id: 1,
        kind: BlockMemberKind::NestedInstance {
            instance_id: inst_id,
            definition_id,
            transform,
        },
    }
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

    let mut table = BlockTable::new();
    table.add_definition(make_def(def_a, "ChairA")).unwrap();
    table.add_definition(make_def(def_b, "ChairB")).unwrap();
    table
        .add_instance(make_instance(id(10), def_a, xf_1, ObjectState::Normal))
        .unwrap();
    table
        .add_instance(make_instance(id(11), def_b, xf_2, ObjectState::Normal))
        .unwrap();
    table
        .add_non_instance(NonInstanceObject {
            id: id(50),
            layer_id: 1,
            state: ObjectState::Normal,
            kind: MemberGeometryKind::Curve,
        })
        .unwrap();

    let mut revisions = BTreeMap::new();
    revisions.insert(id(10), 3);
    revisions.insert(id(11), 4);
    revisions.insert(id(50), 1);

    let (mut d, begin) = Driver::begin(FamilyInputV1 {
        block_table: table.clone(),
        object_revisions: revisions.clone(),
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
    plan.verify_preconditions(DOC, REV, &table, &revisions)
        .expect("preconditions match live snapshot");

    let FamilyPlanV1::ReplaceBlock {
        target_definition_id,
        include_all,
        ref patches,
    } = plan.family;
    assert_eq!(target_definition_id, def_b);
    assert!(!include_all);
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].instance_id, id(10));
    assert_eq!(patches[0].owner_definition_id, None);
    assert_eq!(patches[0].expected_old_definition_id, def_a);
    assert_eq!(patches[0].new_definition_id, def_b);
    assert!(patches[0].preserved_transform.bit_eq(&xf_1));

    // Apply via BlockTable::set_instance_definition and verify bit-exact transform & ID.
    plan.apply_to_block_table(DOC, REV, &mut table, &revisions)
        .expect("apply_to_block_table succeeds");
    let updated = table.instance(id(10)).expect("instance 10 remains");
    assert_eq!(updated.id, id(10));
    assert_eq!(updated.definition_id, def_b);
    assert!(updated.transform.bit_eq(&xf_1));
    assert_eq!(table.instance(id(11)).unwrap().definition_id, def_b);
}

#[test]
fn all_yes_includes_hidden_and_locked_and_list_selects_by_name() {
    let def_a = id(1);
    let def_b = id(2);
    let xf_n = xform(1.0, 2.0, 3.0, 1.0);
    let xf_h = xform(4.0, 5.0, 6.0, 1.0);
    let xf_l = xform(7.0, 8.0, 9.0, 1.0);

    let mut table = BlockTable::new();
    table.add_definition(make_def(def_a, "BoltM6")).unwrap();
    table.add_definition(make_def(def_b, "BoltM8")).unwrap();
    table
        .add_instance(make_instance(id(10), def_a, xf_n, ObjectState::Normal))
        .unwrap();
    table
        .add_instance(make_instance(id(11), def_a, xf_h, ObjectState::Hidden))
        .unwrap();
    table
        .add_instance(make_instance(id(12), def_a, xf_l, ObjectState::Locked))
        .unwrap();

    let mut revisions = BTreeMap::new();
    revisions.insert(id(10), 1);
    revisions.insert(id(11), 2);
    revisions.insert(id(12), 3);

    let family = FamilyInputV1 {
        block_table: table.clone(),
        object_revisions: revisions.clone(),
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
    plan_yes
        .verify_preconditions(DOC, REV, &table, &revisions)
        .unwrap();
    let FamilyPlanV1::ReplaceBlock {
        include_all,
        ref patches,
        ..
    } = plan_yes.family;
    assert!(include_all);
    assert_eq!(patches.len(), 3);
    assert_eq!(patches[0].instance_id, id(10));
    assert_eq!(patches[1].instance_id, id(11));
    assert_eq!(patches[1].mode, ObjectState::Hidden);
    assert!(patches[1].preserved_transform.bit_eq(&xf_h));
    assert_eq!(patches[2].instance_id, id(12));
    assert_eq!(patches[2].mode, ObjectState::Locked);
    assert!(patches[2].preserved_transform.bit_eq(&xf_l));

    let mut applied_yes = table.clone();
    plan_yes
        .apply_to_block_table(DOC, REV, &mut applied_yes, &revisions)
        .unwrap();
    assert_eq!(applied_yes.instance(id(10)).unwrap().definition_id, def_b);
    assert_eq!(applied_yes.instance(id(11)).unwrap().definition_id, def_b);
    assert_eq!(applied_yes.instance(id(12)).unwrap().definition_id, def_b);
    assert!(applied_yes
        .instance(id(11))
        .unwrap()
        .transform
        .bit_eq(&xf_h));
    assert!(applied_yes
        .instance(id(12))
        .unwrap()
        .transform
        .bit_eq(&xf_l));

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
        ref patches,
        ..
    } = plan_no.family;
    assert!(!include_all);
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].instance_id, id(10));

    let mut applied_no = table;
    plan_no
        .apply_to_block_table(DOC, REV, &mut applied_no, &revisions)
        .unwrap();
    assert_eq!(applied_no.instance(id(10)).unwrap().definition_id, def_b);
    assert_eq!(applied_no.instance(id(11)).unwrap().definition_id, def_a);
    assert_eq!(applied_no.instance(id(12)).unwrap().definition_id, def_a);
}

#[test]
fn direct_and_transitive_nesting_cycles_are_refused_cleanly() {
    let def_a = id(1);
    let def_d = id(2);
    let def_e = id(3);
    let def_r = id(4);
    let def_safe = id(5);

    // R -> E -> D -> A, plus top-level A, and standalone SafeLeaf.
    let mut table = BlockTable::new();
    table.add_definition(make_def(def_a, "LeafA")).unwrap();
    table.add_definition(make_def(def_d, "DefD")).unwrap();
    table.add_definition(make_def(def_e, "DefE")).unwrap();
    table.add_definition(make_def(def_r, "RootR")).unwrap();
    table
        .add_definition(make_def(def_safe, "SafeLeaf"))
        .unwrap();

    let xf_nested = xform(1.5, -2.5, 0.25, 1.0);
    table
        .set_definition_members(def_d, vec![make_nested_member(id(10), def_a, xf_nested)])
        .unwrap();
    table
        .set_definition_members(
            def_e,
            vec![make_nested_member(
                id(11),
                def_d,
                AffineTransform4x4::IDENTITY,
            )],
        )
        .unwrap();
    table
        .set_definition_members(
            def_r,
            vec![make_nested_member(
                id(12),
                def_e,
                AffineTransform4x4::IDENTITY,
            )],
        )
        .unwrap();
    table
        .add_instance(make_instance(
            id(13),
            def_a,
            xform(5.0, 0.0, 0.0, 1.0),
            ObjectState::Normal,
        ))
        .unwrap();

    // Direct cycle: replace instance inside D with D via List.
    let (mut d_direct, _) = Driver::begin(FamilyInputV1 {
        block_table: table.clone(),
        object_revisions: BTreeMap::new(),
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
        block_table: table.clone(),
        object_revisions: BTreeMap::new(),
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
        block_table: table.clone(),
        object_revisions: BTreeMap::new(),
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

    // Acyclic nested replacement succeeds and updates both top-level and nested instances cleanly.
    let (mut d_ok, _) = Driver::begin(FamilyInputV1 {
        block_table: table.clone(),
        object_revisions: BTreeMap::new(),
        preselected_ids: vec![id(13)],
    });
    d_ok.feed(ParsedInputV1::All(true));
    d_ok.feed(ParsedInputV1::List);
    let StepOutcomeV1::Ready { plan } = d_ok.feed(ParsedInputV1::Text("SafeLeaf".into())).outcome
    else {
        panic!("expected Ready plan for acyclic replacement");
    };
    plan.apply_to_block_table(DOC, REV, &mut table, &BTreeMap::new())
        .expect("acyclic apply_to_block_table succeeds");
    assert_eq!(table.instance(id(13)).unwrap().definition_id, def_safe);
    assert_eq!(
        table.definition(def_d).unwrap().members[0].kind,
        BlockMemberKind::NestedInstance {
            instance_id: id(10),
            definition_id: def_safe,
            transform: xf_nested,
        }
    );
}

#[test]
fn replacement_equal_to_current_definition_emits_no_change() {
    let def_a = id(1);
    let mut table = BlockTable::new();
    table.add_definition(make_def(def_a, "Unit")).unwrap();
    table
        .add_instance(make_instance(
            id(10),
            def_a,
            xform(0.0, 0.0, 0.0, 1.0),
            ObjectState::Normal,
        ))
        .unwrap();

    let (mut d, _) = Driver::begin(FamilyInputV1 {
        block_table: table,
        object_revisions: BTreeMap::new(),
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
    let mut table = BlockTable::new();
    table.add_definition(make_def(def_a, "Alpha")).unwrap();
    table
        .add_instance(make_instance(
            id(10),
            def_a,
            xform(0.0, 0.0, 0.0, 1.0),
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .add_non_instance(NonInstanceObject {
            id: id(50),
            layer_id: 1,
            state: ObjectState::Normal,
            kind: MemberGeometryKind::Curve,
        })
        .unwrap();

    let mut revisions = BTreeMap::new();
    revisions.insert(id(10), 1);
    revisions.insert(id(50), 1);

    let family = FamilyInputV1 {
        block_table: table,
        object_revisions: revisions,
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
    let r_sel = d.feed(ParsedInputV1::Select(vec![op(50, 1)]));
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
    let mut table = BlockTable::new();
    table.add_definition(make_def(def_a, "A")).unwrap();
    table.add_definition(make_def(def_b, "B")).unwrap();
    table
        .add_instance(make_instance(
            id(10),
            def_a,
            xform(0.0, 0.0, 0.0, 1.0),
            ObjectState::Normal,
        ))
        .unwrap();
    table
        .add_instance(make_instance(
            id(11),
            def_a,
            xform(1.0, 0.0, 0.0, 1.0),
            ObjectState::Hidden,
        ))
        .unwrap();

    let family = FamilyInputV1 {
        block_table: table,
        object_revisions: BTreeMap::new(),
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
fn verify_preconditions_rejects_stale_transform_mode_or_cycle() {
    let def_a = id(1);
    let def_b = id(2);
    let xf_orig = xform(2.0, 3.0, 4.0, 1.0);
    let mut table = BlockTable::new();
    table.add_definition(make_def(def_a, "A")).unwrap();
    table.add_definition(make_def(def_b, "B")).unwrap();
    table
        .add_instance(make_instance(id(10), def_a, xf_orig, ObjectState::Normal))
        .unwrap();

    let (mut d, _) = Driver::begin(FamilyInputV1 {
        block_table: table.clone(),
        object_revisions: BTreeMap::new(),
        preselected_ids: vec![id(10)],
    });
    d.feed(ParsedInputV1::List);
    let StepOutcomeV1::Ready { plan } = d.feed(ParsedInputV1::Text("B".into())).outcome else {
        panic!("expected Ready plan");
    };

    // Stale transform in live state is caught before apply.
    let mut moved_table = table.clone();
    moved_table
        .set_instance_transform(id(10), xform(999.0, 3.0, 4.0, 1.0))
        .unwrap();
    let err = plan
        .verify_preconditions(DOC, REV, &moved_table, &BTreeMap::new())
        .expect_err("mutated live transform must be caught");
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);

    // Stale mode in live state is also caught before apply.
    let mut locked_table = table.clone();
    locked_table
        .set_instance_state(id(10), ObjectState::Locked)
        .unwrap();
    let mode_err = plan
        .verify_preconditions(DOC, REV, &locked_table, &BTreeMap::new())
        .expect_err("mutated live mode must be caught");
    assert_eq!(mode_err.code, ErrorCodeV1::StaleRevision);

    // Live cycle introduced after planning is also caught at precondition/apply time.
    let def_c = id(3);
    let mut nested_table = BlockTable::new();
    nested_table.add_definition(make_def(def_a, "A")).unwrap();
    nested_table.add_definition(make_def(def_b, "B")).unwrap();
    nested_table.add_definition(make_def(def_c, "C")).unwrap();
    nested_table
        .set_definition_members(
            def_c,
            vec![make_nested_member(
                id(20),
                def_a,
                AffineTransform4x4::IDENTITY,
            )],
        )
        .unwrap();

    let (mut d_nested, _) = Driver::begin(FamilyInputV1 {
        block_table: nested_table.clone(),
        object_revisions: BTreeMap::new(),
        preselected_ids: vec![id(20)],
    });
    d_nested.feed(ParsedInputV1::List);
    let StepOutcomeV1::Ready { plan: nested_plan } =
        d_nested.feed(ParsedInputV1::Text("B".into())).outcome
    else {
        panic!("expected Ready plan");
    };
    // Mutate B to nest C so C -> B -> C becomes a cycle at apply time.
    nested_table
        .set_definition_members(
            def_b,
            vec![make_nested_member(
                id(21),
                def_c,
                AffineTransform4x4::IDENTITY,
            )],
        )
        .unwrap();
    let cycle_err = nested_plan
        .apply_to_block_table(DOC, REV, &mut nested_table, &BTreeMap::new())
        .expect_err("late cycle introduced before apply must be refused");
    assert_eq!(cycle_err.code, ErrorCodeV1::NestingCycle);
}

#[test]
fn nil_picker_and_component_selections_reject_without_advancing_watermark() {
    let def_a = id(1);
    let def_b = id(2);
    let mut table = BlockTable::new();
    table.add_definition(make_def(def_a, "A")).unwrap();
    table.add_definition(make_def(def_b, "B")).unwrap();
    table
        .add_instance(make_instance(
            id(10),
            def_a,
            xform(0.0, 0.0, 0.0, 1.0),
            ObjectState::Normal,
        ))
        .unwrap();

    let (mut d, _) = Driver::begin(FamilyInputV1 {
        block_table: table,
        object_revisions: BTreeMap::new(),
        preselected_ids: Vec::new(),
    });

    let comp_err = d
        .try_feed(ParsedInputV1::Select(vec![OperandRefV1 {
            object_id: id(10),
            revision: 0,
            component: Some(ComponentRefV1 {
                owner_id: id(10),
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: 0,
            }),
        }]))
        .expect_err("component selection must be rejected");
    assert_eq!(comp_err.code, ErrorCodeV1::UnsupportedRoute);

    let nil_sel_err = d
        .try_feed(ParsedInputV1::SelectIds(vec![NIL_ID]))
        .expect_err("nil SelectIds must be rejected");
    assert_eq!(nil_sel_err.code, ErrorCodeV1::InvalidIdentity);

    // Watermark did not advance on errors, so next_request (2) is still accepted.
    d.feed(ParsedInputV1::SelectIds(vec![id(10)]));
    d.feed(ParsedInputV1::ConfirmSelection);

    let nil_pick_err = d
        .try_feed(ParsedInputV1::PickReplacementInstance(NIL_ID))
        .expect_err("nil PickReplacementInstance must be rejected");
    assert_eq!(nil_pick_err.code, ErrorCodeV1::InvalidIdentity);

    // Cancel still works at the unadvanced watermark.
    assert_eq!(
        d.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
}
