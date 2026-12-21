// SPDX-License-Identifier: GPL-3.0-or-later

//! Acceptance tests for the offline `BlockResetScale` command session and plan
//! contract (#988), built on `narwhal_document_core::blocks`.

use narwhal_command_core::other_commands::block_reset_scale::v1::{
    ActionV1, BlockResetScaleOperationV1, ComponentKindV1, ComponentRefV1, CorrelationV1,
    ErrorCodeV1, EventV1, EventValueV1, FamilyActionV1, FamilyInputV1, FamilyNoChangeV1,
    FamilyPlanV1, FamilyServiceKindV1, FamilyServiceResultV1, HistoryIntentV1, InputV1,
    OperandRefV1, ParsedInputV1, PlanV1, PromptStageV1, ResetScaleModeV1, ServiceCorrelationV1,
    ServiceReplyV1, Session, SessionDefaultsV1, StepOutcomeV1, MODE_OPTION_PROMPT,
    SCHEMA_VERSION_V1, SELECT_INSTANCES_PROMPT,
};
use narwhal_document_core::blocks::{
    AffineTransform4x4, BlockDefinition, BlockDefinitionId, BlockError, BlockInstance,
    BlockLinkMode, BlockMember, BlockMemberKind, BlockTable, MemberGeometryKind, NonInstanceObject,
    ObjectId, ObjectState, SCALE_MATCH_TOLERANCE,
};
use std::collections::BTreeMap;

const DOC_D: [u8; 16] = [0xD1; 16];
const SESSION_S: u64 = 988;
const REV_5: u64 = 5;
const LAYER_1: u64 = 1;

const DEF_BOLT: BlockDefinitionId = 10;
const INST_A: ObjectId = 101;
const INST_B: ObjectId = 102;
const INST_LOCKED: ObjectId = 103;
const CURVE_1: ObjectId = 201;
const BREP_1: ObjectId = 202;

fn corr(session_id: u64, request_id: u64, document_revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC_D,
        document_revision,
    }
}

fn bolt_definition() -> BlockDefinition {
    BlockDefinition {
        id: DEF_BOLT,
        name: "Bolt".to_string(),
        description: String::new(),
        url: String::new(),
        url_description: String::new(),
        base_point: [0.0, 0.0, 0.0],
        link_mode: BlockLinkMode::Embedded,
        link_path: None,
        members: vec![
            BlockMember {
                id: 9001,
                layer_id: LAYER_1,
                kind: BlockMemberKind::Geometry {
                    object_id: 9001,
                    kind: MemberGeometryKind::Solid,
                },
            },
            BlockMember {
                id: 9002,
                layer_id: LAYER_1,
                kind: BlockMemberKind::Geometry {
                    object_id: 9002,
                    kind: MemberGeometryKind::Curve,
                },
            },
        ],
    }
}

fn base_table() -> BlockTable {
    let mut table = BlockTable::new();
    table.add_definition(bolt_definition()).expect("add def");
    table
}

fn add_inst(
    table: &mut BlockTable,
    revisions: &mut BTreeMap<ObjectId, u64>,
    id: ObjectId,
    revision: u64,
    state: ObjectState,
    transform: AffineTransform4x4,
) {
    table
        .add_instance(BlockInstance {
            id,
            definition_id: DEF_BOLT,
            transform,
            layer_id: LAYER_1,
            state,
            group_ids: Vec::new(),
        })
        .expect("add instance");
    revisions.insert(id, revision);
}

fn add_non_inst(
    table: &mut BlockTable,
    revisions: &mut BTreeMap<ObjectId, u64>,
    id: ObjectId,
    revision: u64,
    kind: MemberGeometryKind,
) {
    table
        .add_non_instance(NonInstanceObject {
            id,
            layer_id: LAYER_1,
            state: ObjectState::Normal,
            kind,
        })
        .expect("add non-instance");
    revisions.insert(id, revision);
}

fn rotation_zyx(rx: f64, ry: f64, rz: f64) -> AffineTransform4x4 {
    let ax = AffineTransform4x4::rotation_x(rx).expect("rx");
    let ay = AffineTransform4x4::rotation_y(ry).expect("ry");
    let az = AffineTransform4x4::rotation_z(rz).expect("rz");
    az.compose(&ay)
        .expect("compose")
        .compose(&ax)
        .expect("compose")
}

fn compose_trs(
    translation: [f64; 3],
    rot_or_mirror: &AffineTransform4x4,
    scale: [f64; 3],
) -> AffineTransform4x4 {
    let t = AffineTransform4x4::translation(translation[0], translation[1], translation[2])
        .expect("translation");
    let s = AffineTransform4x4::scale(scale[0], scale[1], scale[2]).expect("scale");
    t.compose(rot_or_mirror)
        .expect("compose t*r")
        .compose(&s)
        .expect("compose t*r*s")
}

fn assert_transform_matches_trs(
    actual: &AffineTransform4x4,
    expected_t: [f64; 3],
    expected_rot: &AffineTransform4x4,
    expected_s: [f64; 3],
) {
    let expected = compose_trs(expected_t, expected_rot, expected_s);
    assert!(
        actual.approx_eq(&expected, SCALE_MATCH_TOLERANCE),
        "transform mismatch:\nactual: {actual:?}\nexpected: {expected:?}"
    );
}

fn make_input(
    remembered_mode: ResetScaleModeV1,
    block_table: BlockTable,
    object_revisions: BTreeMap<ObjectId, u64>,
    preselected_ids: Vec<ObjectId>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, REV_5),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: BlockResetScaleOperationV1::BlockResetScale,
            remembered_mode,
            block_table,
            object_revisions,
            preselected_ids,
        },
    }
}

fn parsed_event(request_id: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, request_id, REV_5),
        value: EventValueV1::Parsed(parsed),
    }
}

/// Minimal test harness verifying single Undo record semantics and definition
/// master preservation on top of `narwhal_document_core::blocks::BlockTable`.
struct MockDocWithUndo {
    revision: u64,
    table: BlockTable,
    object_revisions: BTreeMap<ObjectId, u64>,
    undo_stack: Vec<(BlockTable, BTreeMap<ObjectId, u64>)>,
    redo_stack: Vec<(BlockTable, BTreeMap<ObjectId, u64>)>,
}

impl MockDocWithUndo {
    fn new(table: BlockTable, object_revisions: BTreeMap<ObjectId, u64>) -> Self {
        Self {
            revision: REV_5,
            table,
            object_revisions,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    fn apply_plan(&mut self, plan: &PlanV1) {
        assert_eq!(
            plan.history_intent,
            HistoryIntentV1::ExistingSingleRecordOnApply
        );
        assert!(plan.consume_ids.is_empty());
        let FamilyPlanV1::BlockResetScale {
            creates_geometry,
            touches_analytic_masters,
            ..
        } = &plan.family;
        assert!(!creates_geometry);
        assert!(!touches_analytic_masters);

        let snapshot = (self.table.clone(), self.object_revisions.clone());
        plan.apply_to_block_table(
            DOC_D,
            self.revision,
            &mut self.table,
            &mut self.object_revisions,
        )
        .expect("apply_to_block_table must succeed");
        self.undo_stack.push(snapshot);
        self.redo_stack.clear();
        self.revision += 1;
    }

    fn undo(&mut self) -> bool {
        if let Some((prev_table, prev_revs)) = self.undo_stack.pop() {
            self.redo_stack
                .push((self.table.clone(), self.object_revisions.clone()));
            self.table = prev_table;
            self.object_revisions = prev_revs;
            true
        } else {
            false
        }
    }

    fn redo(&mut self) -> bool {
        if let Some((next_table, next_revs)) = self.redo_stack.pop() {
            self.undo_stack
                .push((self.table.clone(), self.object_revisions.clone()));
            self.table = next_table;
            self.object_revisions = next_revs;
            true
        } else {
            false
        }
    }
}

#[test]
fn preselection_resets_auto_and_one_scales_without_prompting_preserving_r_and_t() {
    let rot = rotation_zyx(0.3, -0.5, 0.91);
    let trans = [14.5, -3.25, 22.0];

    let auto_cases = [
        ([2.0, 2.0, 5.0], [2.0, 2.0, 2.0]),
        ([2.0, 5.0, 2.0], [2.0, 2.0, 2.0]),
        ([5.0, 2.0, 2.0], [2.0, 2.0, 2.0]),
        ([1.0, 2.0, 3.0], [2.0, 2.0, 2.0]),
    ];

    for (input_scale, expected_scale) in auto_cases {
        let mut table = base_table();
        let mut revs = BTreeMap::new();
        let m = compose_trs(trans, &rot, input_scale);
        add_inst(&mut table, &mut revs, INST_A, 1, ObjectState::Normal, m);
        let input = make_input(ResetScaleModeV1::Auto, table, revs, vec![INST_A]);
        let (session, step) = Session::begin(input).expect("begin with preselection succeeds");
        assert!(session.is_closed());
        match step.outcome {
            StepOutcomeV1::Ready { plan } => {
                plan.validate().expect("plan validates");
                assert_eq!(
                    plan.history_intent,
                    HistoryIntentV1::ExistingSingleRecordOnApply
                );
                let FamilyPlanV1::BlockResetScale {
                    mode,
                    patches,
                    ignored_non_instance_count,
                    creates_geometry,
                    touches_analytic_masters,
                    ..
                } = plan.family;
                assert_eq!(mode, ResetScaleModeV1::Auto);
                assert_eq!(ignored_non_instance_count, 0);
                assert!(!creates_geometry);
                assert!(!touches_analytic_masters);
                assert_eq!(patches.len(), 1);
                let patch = &patches[0];
                for (actual, expected) in patch.new_scale.iter().zip(expected_scale.iter()) {
                    assert!((actual - expected).abs() <= SCALE_MATCH_TOLERANCE);
                }
                assert_transform_matches_trs(&patch.new_transform, trans, &rot, expected_scale);
            }
            other => panic!("expected Ready plan without prompting, got {other:?}"),
        }
    }

    // Mode::One via preselection on uniform non-unit scale [2.5, 2.5, 2.5] -> [1, 1, 1]
    let mut table_one = base_table();
    let mut revs_one = BTreeMap::new();
    let m_one = compose_trs(trans, &rot, [2.5, 2.5, 2.5]);
    add_inst(
        &mut table_one,
        &mut revs_one,
        INST_A,
        1,
        ObjectState::Normal,
        m_one,
    );
    let input_one = make_input(ResetScaleModeV1::One, table_one, revs_one, vec![INST_A]);
    let (session_one, step_one) = Session::begin(input_one).expect("begin Mode=One succeeds");
    assert!(session_one.is_closed());
    match step_one.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::BlockResetScale { mode, patches, .. } = &plan.family;
            assert_eq!(*mode, ResetScaleModeV1::One);
            assert_eq!(patches.len(), 1);
            assert_transform_matches_trs(&patches[0].new_transform, trans, &rot, [1.0, 1.0, 1.0]);
        }
        other => panic!("expected Ready plan for Mode::One, got {other:?}"),
    }

    // Mirrored instance retains improper rotation sign (det3x3 < 0.0) in both One and Auto.
    let mirror = AffineTransform4x4::mirror_plane_through_origin([1.0, 2.0, -1.0]).expect("mirror");
    let rot_mirror = rot.compose(&mirror).expect("rot*mirror");
    let m_mirrored = compose_trs(trans, &rot_mirror, [2.0, 2.0, 5.0]);
    for mode in [ResetScaleModeV1::Auto, ResetScaleModeV1::One] {
        let mut t = base_table();
        let mut r = BTreeMap::new();
        add_inst(&mut t, &mut r, INST_A, 1, ObjectState::Normal, m_mirrored);
        let (_, step) = Session::begin(make_input(mode, t, r, vec![INST_A])).expect("mirror");
        match step.outcome {
            StepOutcomeV1::Ready { plan } => {
                let FamilyPlanV1::BlockResetScale { patches, .. } = &plan.family;
                assert!(patches[0].new_transform.is_mirrored());
                let expected_scale = match mode {
                    ResetScaleModeV1::Auto => [2.0, 2.0, 2.0],
                    ResetScaleModeV1::One => [1.0, 1.0, 1.0],
                };
                assert_transform_matches_trs(
                    &patches[0].new_transform,
                    trans,
                    &rot_mirror,
                    expected_scale,
                );
            }
            other => panic!("expected Ready plan for mirrored instance, got {other:?}"),
        }
    }
}

#[test]
fn non_instance_objects_are_ignored_and_counted_in_preselection_and_interactive_selection() {
    let rot = AffineTransform4x4::rotation_z(0.4).expect("rz");
    let trans = [5.0, 6.0, 7.0];
    let m = compose_trs(trans, &rot, [2.0, 2.0, 5.0]);

    // Preselection mix: 2 non-instances + 1 locked instance + 1 normal instance -> commits normal only, counts 2 non-instances.
    let mut pre_table = base_table();
    let mut pre_revs = BTreeMap::new();
    add_non_inst(
        &mut pre_table,
        &mut pre_revs,
        CURVE_1,
        1,
        MemberGeometryKind::Curve,
    );
    add_inst(
        &mut pre_table,
        &mut pre_revs,
        INST_A,
        1,
        ObjectState::Normal,
        m,
    );
    add_inst(
        &mut pre_table,
        &mut pre_revs,
        INST_LOCKED,
        1,
        ObjectState::Locked,
        m,
    );
    add_non_inst(
        &mut pre_table,
        &mut pre_revs,
        BREP_1,
        1,
        MemberGeometryKind::Polysurface,
    );

    let pre_input = make_input(
        ResetScaleModeV1::Auto,
        pre_table,
        pre_revs,
        vec![CURVE_1, INST_A, INST_LOCKED, BREP_1],
    );
    let (session_pre, step_pre) = Session::begin(pre_input).expect("mixed preselection succeeds");
    assert_eq!(session_pre.ignored_non_instance_count(), 2);
    match step_pre.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::BlockResetScale {
                patches,
                ignored_non_instance_count,
                ..
            } = plan.family;
            assert_eq!(patches.len(), 1);
            assert_eq!(patches[0].instance_id, INST_A);
            assert_eq!(ignored_non_instance_count, 2);
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }

    // Interactive selection: preselecting only non-instances keeps prompting, then selecting instance commits.
    let mut int_table = base_table();
    let mut int_revs = BTreeMap::new();
    add_non_inst(
        &mut int_table,
        &mut int_revs,
        CURVE_1,
        1,
        MemberGeometryKind::Curve,
    );
    add_inst(
        &mut int_table,
        &mut int_revs,
        INST_A,
        1,
        ObjectState::Normal,
        m,
    );
    add_non_inst(
        &mut int_table,
        &mut int_revs,
        BREP_1,
        1,
        MemberGeometryKind::Polysurface,
    );
    let interactive_input = make_input(ResetScaleModeV1::Auto, int_table, int_revs, vec![CURVE_1]);
    let (mut session, step1) = Session::begin(interactive_input).expect("begin prompts");
    assert!(!session.is_closed());
    match step1.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.prompt, SELECT_INSTANCES_PROMPT);
            assert_eq!(prompt.ignored_non_instance_count, 1);
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }

    let step2 = session
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyActionV1::SelectIds(vec![BREP_1, INST_A])),
        ))
        .expect("select mixed");
    match step2.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.staged_instance_ids, vec![INST_A]);
            assert_eq!(prompt.ignored_non_instance_count, 2);
        }
        other => panic!("expected AwaitInput after staging, got {other:?}"),
    }

    let step3 = session
        .feed(parsed_event(3, ParsedInputV1::Enter))
        .expect("confirm commits");
    assert!(session.is_closed());
    match step3.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::BlockResetScale {
                ignored_non_instance_count,
                patches,
                ..
            } = plan.family;
            assert_eq!(ignored_non_instance_count, 2);
            assert_eq!(patches.len(), 1);
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }
}

#[test]
fn mode_option_persists_across_sessions_and_preselection_uses_remembered_mode() {
    let rot = AffineTransform4x4::rotation_x(0.5).expect("rx");
    let trans = [1.0, 2.0, 3.0];
    let m1 = compose_trs(trans, &rot, [2.0, 2.0, 5.0]);
    let m2 = compose_trs(trans, &rot, [1.0, 2.0, 3.0]);

    let mut table = base_table();
    let mut revs = BTreeMap::new();
    add_inst(&mut table, &mut revs, INST_A, 1, ObjectState::Normal, m1);
    add_inst(&mut table, &mut revs, INST_B, 1, ObjectState::Normal, m2);

    let mut defaults = SessionDefaultsV1::default();
    assert_eq!(defaults.mode, ResetScaleModeV1::Auto);

    // Session 1: user switches Mode=One interactively and commits.
    let input1 = make_input(defaults.mode, table.clone(), revs.clone(), Vec::new());
    let (mut s1, _) = Session::begin_with_defaults(input1, &defaults).expect("begin 1");
    let step_mode = s1
        .feed(parsed_event(2, ParsedInputV1::Text("Mode=One".to_string())))
        .expect("set Mode=One via text");
    match step_mode.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt.mode, ResetScaleModeV1::One);
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }
    s1.feed(parsed_event(
        3,
        ParsedInputV1::Select(vec![OperandRefV1 {
            object_id: INST_A,
            revision: 1,
            component: None,
        }]),
    ))
    .expect("select INST_A");
    let commit1 = s1
        .feed(parsed_event(
            4,
            ParsedInputV1::Family(FamilyActionV1::ConfirmSelection),
        ))
        .expect("commit s1");
    match commit1.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::BlockResetScale { mode, patches, .. } = plan.family;
            assert_eq!(mode, ResetScaleModeV1::One);
            assert_transform_matches_trs(&patches[0].new_transform, trans, &rot, [1.0, 1.0, 1.0]);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
    s1.persist_defaults(&mut defaults);
    assert_eq!(defaults.mode, ResetScaleModeV1::One);

    // Session 2: preselected INST_B automatically uses remembered Mode=One without prompting!
    let input2 = make_input(ResetScaleModeV1::Auto, table, revs, vec![INST_B]);
    let (s2, step_s2) = Session::begin_with_defaults(input2, &defaults).expect("begin 2");
    assert!(s2.is_closed());
    match step_s2.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::BlockResetScale { mode, patches, .. } = plan.family;
            assert_eq!(mode, ResetScaleModeV1::One);
            assert_transform_matches_trs(&patches[0].new_transform, trans, &rot, [1.0, 1.0, 1.0]);
        }
        other => panic!("expected Ready using remembered Mode=One, got {other:?}"),
    }
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged_and_creates_no_undo_record() {
    let rot = AffineTransform4x4::rotation_y(0.3).expect("ry");
    let m = compose_trs([0.0, 0.0, 0.0], &rot, [1.0, 2.0, 3.0]);
    let mut table = base_table();
    let mut revs = BTreeMap::new();
    add_inst(&mut table, &mut revs, INST_A, 1, ObjectState::Normal, m);
    let mut doc = MockDocWithUndo::new(table, revs);
    let initial_table = doc.table.clone();

    // Prompt 1: SelectInstances -> Cancel immediately.
    let (mut s1, step1) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        doc.table.clone(),
        doc.object_revisions.clone(),
        Vec::new(),
    ))
    .expect("begin s1");
    assert!(matches!(
        step1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: narwhal_command_core::other_commands::block_reset_scale::v1::FamilyPromptV1 {
                stage: PromptStageV1::SelectInstances,
                ..
            },
            ..
        }
    ));
    let cancel1 = s1
        .feed(parsed_event(2, ParsedInputV1::Cancel))
        .expect("cancel at SelectInstances");
    assert_eq!(cancel1.outcome, StepOutcomeV1::Cancelled);
    assert!(s1.is_closed());
    assert_eq!(doc.table, initial_table);
    assert!(doc.undo_stack.is_empty());

    // Prompt 2: Open ChooseMode prompt -> Cancel there.
    let (mut s2, _) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        doc.table.clone(),
        doc.object_revisions.clone(),
        Vec::new(),
    ))
    .expect("begin s2");
    s2.feed(parsed_event(
        2,
        ParsedInputV1::Family(FamilyActionV1::SelectIds(vec![INST_A])),
    ))
    .expect("stage INST_A");
    let step_mode = s2
        .feed(parsed_event(3, ParsedInputV1::Text("Mode".to_string())))
        .expect("open Mode prompt");
    match step_mode.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, actions, ..
        } => {
            assert_eq!(prompt.stage, PromptStageV1::ChooseMode);
            assert_eq!(prompt.prompt, MODE_OPTION_PROMPT);
            assert!(actions.contains(&ActionV1::Cancel));
        }
        other => panic!("expected ChooseMode prompt, got {other:?}"),
    }
    let cancel2 = s2
        .feed(parsed_event(
            4,
            ParsedInputV1::Family(FamilyActionV1::Cancel),
        ))
        .expect("cancel at ChooseMode");
    assert_eq!(cancel2.outcome, StepOutcomeV1::Cancelled);
    assert!(s2.is_closed());
    assert_eq!(doc.table, initial_table);
    assert!(doc.undo_stack.is_empty());

    // Commit creates exactly one Undo step and leaves definition masters untouched.
    let (s3, step3) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        doc.table.clone(),
        doc.object_revisions.clone(),
        vec![INST_A],
    ))
    .expect("begin s3");
    assert!(s3.is_closed());
    let plan = match step3.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    let def_before = doc.table.definition(DEF_BOLT).expect("def").clone();
    doc.apply_plan(&plan);
    assert_eq!(doc.undo_stack.len(), 1);
    assert_eq!(doc.table.definition(DEF_BOLT).expect("def"), &def_before);
    assert_ne!(doc.table, initial_table);

    // Single Undo restores exact initial state; Redo restores reset state.
    assert!(doc.undo());
    assert_eq!(doc.table, initial_table);
    assert!(!doc.undo());
    assert!(doc.redo());
    assert_ne!(doc.table, initial_table);
}

#[test]
fn invalid_singular_non_orthogonal_nan_inf_transforms_return_structured_errors_without_panicking() {
    let mut nan_rows = AffineTransform4x4::IDENTITY.rows;
    nan_rows[0][0] = f64::NAN;
    assert_eq!(
        AffineTransform4x4::from_rows(nan_rows),
        Err(BlockError::InvalidTransform)
    );

    let mut inf_rows = AffineTransform4x4::IDENTITY.rows;
    inf_rows[2][3] = f64::INFINITY;
    assert_eq!(
        AffineTransform4x4::from_rows(inf_rows),
        Err(BlockError::InvalidTransform)
    );

    let bad_bottom = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 2.0],
    ];
    assert_eq!(
        AffineTransform4x4::from_rows(bad_bottom),
        Err(BlockError::InvalidTransform)
    );

    // Singular matrix (valid affine bottom row, zero Y scale) is accepted in BlockTable
    // and must fail cleanly with SingularTransform in BlockResetScale.
    let singular = AffineTransform4x4::from_rows([
        [2.0, 0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0, 2.0],
        [0.0, 0.0, 3.0, 3.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .expect("singular affine rows");
    let mut t_sing = base_table();
    let mut r_sing = BTreeMap::new();
    add_inst(
        &mut t_sing,
        &mut r_sing,
        INST_A,
        1,
        ObjectState::Normal,
        singular,
    );
    let err_singular = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        t_sing,
        r_sing,
        vec![INST_A],
    ))
    .expect_err("singular transform must fail cleanly");
    assert_eq!(err_singular.code, ErrorCodeV1::SingularTransform);

    // Non-orthogonal / sheared matrix must fail cleanly with InvalidTransform.
    let sheared = AffineTransform4x4::from_rows([
        [1.0, 0.35, 0.0, 1.0],
        [0.0, 1.0, 0.0, 2.0],
        [0.0, 0.0, 1.0, 3.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .expect("sheared affine rows");
    let mut t_shear = base_table();
    let mut r_shear = BTreeMap::new();
    add_inst(
        &mut t_shear,
        &mut r_shear,
        INST_A,
        1,
        ObjectState::Normal,
        sheared,
    );
    let err_shear = Session::begin(make_input(
        ResetScaleModeV1::One,
        t_shear,
        r_shear,
        vec![INST_A],
    ))
    .expect_err("sheared transform must fail cleanly");
    assert_eq!(err_shear.code, ErrorCodeV1::InvalidTransform);
}

#[test]
fn already_uniform_already_unit_and_unsolicited_service_reply_behave_cleanly() {
    let rot = AffineTransform4x4::rotation_y(0.4).expect("ry");
    let uniform = compose_trs([1.0, 2.0, 3.0], &rot, [2.0, 2.0, 2.0]);
    let mut t_uni = base_table();
    let mut r_uni = BTreeMap::new();
    add_inst(
        &mut t_uni,
        &mut r_uni,
        INST_A,
        1,
        ObjectState::Normal,
        uniform,
    );
    let (s_uniform, step_uniform) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        t_uni.clone(),
        r_uni.clone(),
        vec![INST_A],
    ))
    .expect("uniform auto returns NoChange");
    assert!(s_uniform.is_closed());
    assert_eq!(
        step_uniform.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::AlreadyUniformScale {
                mode: ResetScaleModeV1::Auto,
                ignored_non_instance_count: 0,
            }
        }
    );

    // Mode=One on unit scale [1.0, 1.0, 1.0] hits TrsDecomposition::is_unit_scale and returns NoChange.
    let unit = compose_trs([1.0, 2.0, 3.0], &rot, [1.0, 1.0, 1.0]);
    let mut t_unit = base_table();
    let mut r_unit = BTreeMap::new();
    add_inst(
        &mut t_unit,
        &mut r_unit,
        INST_A,
        1,
        ObjectState::Normal,
        unit,
    );
    let (s_unit, step_unit) = Session::begin(make_input(
        ResetScaleModeV1::One,
        t_unit,
        r_unit,
        vec![INST_A],
    ))
    .expect("unit one returns NoChange");
    assert!(s_unit.is_closed());
    assert_eq!(
        step_unit.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::AlreadyUniformScale {
                mode: ResetScaleModeV1::One,
                ignored_non_instance_count: 0,
            }
        }
    );

    let (mut s_live, _) =
        Session::begin(make_input(ResetScaleModeV1::Auto, t_uni, r_uni, Vec::new()))
            .expect("begin live");
    let err_srv = s_live
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 2, REV_5),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_S,
                    service_request_id: 1,
                    document_id: DOC_D,
                    base_revision: REV_5,
                    kind: FamilyServiceKindV1::NoService,
                },
                result: FamilyServiceResultV1::Unsolicited,
            }),
        })
        .expect_err("unsolicited service reply must be rejected");
    assert_eq!(err_srv.code, ErrorCodeV1::UnexpectedService);
    assert_eq!(s_live.last_request_id(), 1);
    assert!(!s_live.is_closed());
}

#[test]
fn guards_reject_component_selection_noop_plan_stale_table_and_large_scale_rounding_passes() {
    let rot = AffineTransform4x4::rotation_z(0.5).expect("rz");
    let m = compose_trs([1.0, 2.0, 3.0], &rot, [2.0, 2.0, 5.0]);
    let zero_m = AffineTransform4x4::from_rows([
        [2.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 2.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .expect("zero scale affine rows");

    // 1. Sub-object component selection must be refused rather than reset whole instance.
    let mut t1 = base_table();
    let mut r1 = BTreeMap::new();
    add_inst(&mut t1, &mut r1, INST_A, 1, ObjectState::Normal, m);
    let (mut s_comp, _) =
        Session::begin(make_input(ResetScaleModeV1::Auto, t1, r1, Vec::new())).expect("begin");
    let err_comp = s_comp
        .feed(parsed_event(
            2,
            ParsedInputV1::Select(vec![OperandRefV1 {
                object_id: INST_A,
                revision: 1,
                component: Some(ComponentRefV1 {
                    owner_id: INST_A,
                    kind: ComponentKindV1::Face,
                    occurrence: 0,
                    revision: 1,
                }),
            }]),
        ))
        .expect_err("component selection must be refused");
    assert_eq!(err_comp.code, ErrorCodeV1::UnsupportedRoute);

    // 2. Selecting invalid target fails before staging while keeping valid staged targets intact.
    let mut t2 = base_table();
    let mut r2 = BTreeMap::new();
    add_inst(&mut t2, &mut r2, INST_A, 1, ObjectState::Normal, m);
    add_inst(&mut t2, &mut r2, INST_B, 1, ObjectState::Normal, zero_m);
    let (mut s_stage, _) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        t2.clone(),
        r2.clone(),
        Vec::new(),
    ))
    .expect("begin");
    s_stage
        .feed(parsed_event(
            2,
            ParsedInputV1::Family(FamilyActionV1::SelectIds(vec![INST_A])),
        ))
        .expect("stage valid A");
    let err_zero = s_stage
        .feed(parsed_event(
            3,
            ParsedInputV1::Family(FamilyActionV1::SelectIds(vec![INST_B])),
        ))
        .expect_err("staging zero-scale instance must fail");
    assert_eq!(err_zero.code, ErrorCodeV1::SingularTransform);
    // Watermark did not advance on rejected event; Confirm at req 3 commits INST_A cleanly!
    let commit = s_stage
        .feed(parsed_event(3, ParsedInputV1::Enter))
        .expect("valid staged INST_A still commits");
    let plan = match commit.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };

    // 3. Stale revision / missing object / non-instance replacement in verify_preconditions must be rejected.
    let mut stale_revs = r2.clone();
    stale_revs.insert(INST_A, 99);
    let err_stale = plan
        .verify_preconditions(DOC_D, REV_5, &t2, &stale_revs)
        .expect_err("stale revision must be rejected");
    assert_eq!(err_stale.code, ErrorCodeV1::StaleRevision);

    let mut nil_rev_map = r2.clone();
    nil_rev_map.insert(0, 1);
    let err_nil = plan
        .verify_preconditions(DOC_D, REV_5, &t2, &nil_rev_map)
        .expect_err("nil ID in revision map must be rejected");
    assert_eq!(err_nil.code, ErrorCodeV1::InvalidIdentity);

    // 4. Tampered original_scale, NaN old_transform, or no-op patch must fail PlanV1::validate.
    let mut tampered = plan.clone();
    let FamilyPlanV1::BlockResetScale {
        ref mut patches, ..
    } = tampered.family;
    patches[0].original_scale[0] = f64::NAN;
    assert_eq!(
        tampered.validate().expect_err("NaN original_scale").code,
        ErrorCodeV1::InvalidTransform
    );

    let mut tampered_mat = plan.clone();
    let FamilyPlanV1::BlockResetScale {
        ref mut patches, ..
    } = tampered_mat.family;
    patches[0].old_transform.rows[0][0] = f64::NAN;
    assert_eq!(
        tampered_mat.validate().expect_err("NaN old_transform").code,
        ErrorCodeV1::InvalidTransform
    );

    let mut noop_plan = plan.clone();
    let FamilyPlanV1::BlockResetScale {
        ref mut mode,
        ref mut patches,
        ..
    } = noop_plan.family;
    *mode = ResetScaleModeV1::One;
    patches[0].old_transform = AffineTransform4x4::IDENTITY;
    patches[0].new_transform = AffineTransform4x4::IDENTITY;
    patches[0].original_scale = [1.0, 1.0, 1.0];
    patches[0].new_scale = [1.0, 1.0, 1.0];
    assert_eq!(
        noop_plan.validate().expect_err("no-op patch").code,
        ErrorCodeV1::UnsupportedRoute
    );

    // 5. Large-scale rounding (L = 2^40) passes PlanV1::validate cleanly.
    let l = (1u64 << 40) as f64;
    let q = std::f64::consts::FRAC_1_SQRT_2;
    let large_m = AffineTransform4x4::from_rows([
        [1.0, 0.0, -q * l, 0.0],
        [1.0, 0.0, q * l, 0.0],
        [0.0, l, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
    .expect("large_m affine");
    let mut t_large = base_table();
    let mut r_large = BTreeMap::new();
    add_inst(
        &mut t_large,
        &mut r_large,
        INST_A,
        1,
        ObjectState::Normal,
        large_m,
    );
    let (_s_large, step_large) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        t_large,
        r_large,
        vec![INST_A],
    ))
    .expect("large scale rounding must pass PlanV1::validate");
    assert!(matches!(step_large.outcome, StepOutcomeV1::Ready { .. }));
}
