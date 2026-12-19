// SPDX-License-Identifier: GPL-3.0-or-later

//! Acceptance tests for the offline `BlockResetScale` command session and plan
//! contract (#988).

use narwhal_command_core::other_commands::block_reset_scale::v1::{
    ActionV1, BlockDefinitionIdV1, BlockResetScaleOperationV1, ComponentKindV1, ComponentRefV1,
    CorrelationV1, DocumentObjectFactV1, DocumentObjectKindV1, ErrorCodeV1, EventV1, EventValueV1,
    FamilyActionV1, FamilyInputV1, FamilyNoChangeV1, FamilyPlanV1, FamilyServiceKindV1,
    FamilyServiceResultV1, HistoryIntentV1, InputV1, Matrix3, Matrix4, ObjectIdV1, OperandRefV1,
    ParsedInputV1, PlanV1, PromptStageV1, ResetScaleModeV1, ServiceCorrelationV1, ServiceReplyV1,
    Session, SessionDefaultsV1, StepOutcomeV1, MODE_OPTION_PROMPT, SCALE_MATCH_TOLERANCE,
    SCHEMA_VERSION_V1, SELECT_INSTANCES_PROMPT,
};
use std::collections::BTreeMap;

const DOC_D: [u8; 16] = [0xD1; 16];
const SESSION_S: u64 = 988;
const REV_5: u64 = 5;

const DEF_BOLT: BlockDefinitionIdV1 = [0x10; 16];
const INST_A: ObjectIdV1 = [0xA1; 16];
const INST_B: ObjectIdV1 = [0xB2; 16];
const CURVE_1: ObjectIdV1 = [0xC1; 16];
const BREP_1: ObjectIdV1 = [0xC2; 16];

fn corr(session_id: u64, request_id: u64, document_revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC_D,
        document_revision,
    }
}

fn axis_angle_rotation(axis: [f64; 3], angle_rad: f64) -> Matrix3 {
    let norm = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    let [ux, uy, uz] = [axis[0] / norm, axis[1] / norm, axis[2] / norm];
    let c = angle_rad.cos();
    let s = angle_rad.sin();
    let t = 1.0 - c;
    [
        [t * ux * ux + c, t * ux * uy - uz * s, t * ux * uz + uy * s],
        [t * ux * uy + uz * s, t * uy * uy + c, t * uy * uz - ux * s],
        [t * ux * uz - uy * s, t * uy * uz + ux * s, t * uz * uz + c],
    ]
}

fn compose_trs(translation: [f64; 3], r: &Matrix3, s: [f64; 3]) -> Matrix4 {
    [
        [
            r[0][0] * s[0],
            r[0][1] * s[1],
            r[0][2] * s[2],
            translation[0],
        ],
        [
            r[1][0] * s[0],
            r[1][1] * s[1],
            r[1][2] * s[2],
            translation[1],
        ],
        [
            r[2][0] * s[0],
            r[2][1] * s[1],
            r[2][2] * s[2],
            translation[2],
        ],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn assert_matrix_matches_trs(
    m: &Matrix4,
    expected_t: [f64; 3],
    expected_r: &Matrix3,
    expected_s: [f64; 3],
) {
    let expected = compose_trs(expected_t, expected_r, expected_s);
    for (r, (row_a, row_e)) in m.iter().zip(expected.iter()).enumerate() {
        for (c, (a, e)) in row_a.iter().zip(row_e.iter()).enumerate() {
            assert!(
                (a - e).abs() <= SCALE_MATCH_TOLERANCE,
                "matrix[{r}][{c}] mismatch: actual={a}, expected={e}"
            );
        }
    }
    let actual_t = [m[0][3], m[1][3], m[2][3]];
    for (a, e) in actual_t.iter().zip(expected_t.iter()) {
        assert!((a - e).abs() <= SCALE_MATCH_TOLERANCE);
    }
}

fn instance_fact(id: ObjectIdV1, revision: u64, transform: Matrix4) -> DocumentObjectFactV1 {
    DocumentObjectFactV1 {
        operand: OperandRefV1 {
            object_id: id,
            revision,
            component: None,
        },
        kind: DocumentObjectKindV1::BlockInstance {
            definition_id: DEF_BOLT,
            transform,
        },
    }
}

fn non_instance_fact(id: ObjectIdV1, revision: u64) -> DocumentObjectFactV1 {
    DocumentObjectFactV1 {
        operand: OperandRefV1 {
            object_id: id,
            revision,
            component: None,
        },
        kind: DocumentObjectKindV1::NonInstance,
    }
}

fn make_input(
    remembered_mode: ResetScaleModeV1,
    document_objects: Vec<DocumentObjectFactV1>,
    preselected_ids: Vec<ObjectIdV1>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_S, 1, REV_5),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: BlockResetScaleOperationV1::BlockResetScale,
            remembered_mode,
            document_objects,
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

/// Minimal test harness verifying single Undo record semantics and master preservation.
struct MockDocWithUndo {
    revision: u64,
    objects: Vec<DocumentObjectFactV1>,
    masters: BTreeMap<BlockDefinitionIdV1, Vec<ObjectIdV1>>,
    undo_stack: Vec<Vec<DocumentObjectFactV1>>,
    redo_stack: Vec<Vec<DocumentObjectFactV1>>,
}

impl MockDocWithUndo {
    fn new(objects: Vec<DocumentObjectFactV1>) -> Self {
        let mut masters = BTreeMap::new();
        masters.insert(DEF_BOLT, vec![[0xF1; 16], [0xF2; 16]]);
        Self {
            revision: REV_5,
            objects,
            masters,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    fn apply_plan(&mut self, plan: &PlanV1) {
        plan.verify_preconditions(DOC_D, self.revision, &self.objects)
            .expect("preconditions must pass before commit");
        assert_eq!(
            plan.history_intent,
            HistoryIntentV1::ExistingSingleRecordOnApply
        );
        assert!(plan.consume_ids.is_empty());
        let FamilyPlanV1::BlockResetScale {
            patches,
            creates_geometry,
            touches_analytic_masters,
            ..
        } = &plan.family;
        assert!(!creates_geometry);
        assert!(!touches_analytic_masters);

        self.undo_stack.push(self.objects.clone());
        self.redo_stack.clear();
        for patch in patches {
            for fact in &mut self.objects {
                if fact.operand.object_id == patch.instance_id {
                    fact.kind = DocumentObjectKindV1::BlockInstance {
                        definition_id: patch.definition_id,
                        transform: patch.new_transform,
                    };
                    fact.operand.revision += 1;
                }
            }
        }
        self.revision += 1;
    }

    fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_stack.pop() {
            self.redo_stack.push(self.objects.clone());
            self.objects = prev;
            true
        } else {
            false
        }
    }

    fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(self.objects.clone());
            self.objects = next;
            true
        } else {
            false
        }
    }
}

#[test]
fn preselection_resets_auto_and_one_scales_without_prompting_preserving_r_and_t() {
    let rot = axis_angle_rotation([0.3, -0.8, 1.2], 0.91);
    let trans = [14.5, -3.25, 22.0];

    let auto_cases = [
        ([2.0, 2.0, 5.0], [2.0, 2.0, 2.0]),
        ([2.0, 5.0, 2.0], [2.0, 2.0, 2.0]),
        ([5.0, 2.0, 2.0], [2.0, 2.0, 2.0]),
        ([1.0, 2.0, 3.0], [2.0, 2.0, 2.0]),
    ];

    for (input_scale, expected_scale) in auto_cases {
        let m = compose_trs(trans, &rot, input_scale);
        let input = make_input(
            ResetScaleModeV1::Auto,
            vec![instance_fact(INST_A, 1, m)],
            vec![INST_A],
        );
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
                assert_matrix_matches_trs(&patch.new_transform, trans, &rot, expected_scale);
            }
            other => panic!("expected Ready plan without prompting, got {other:?}"),
        }
    }

    // Mode::One via preselection
    let m_one = compose_trs(trans, &rot, [1.0, 2.0, 3.0]);
    let input_one = make_input(
        ResetScaleModeV1::One,
        vec![instance_fact(INST_A, 1, m_one)],
        vec![INST_A],
    );
    let (session_one, step_one) = Session::begin(input_one).expect("begin Mode=One succeeds");
    assert!(session_one.is_closed());
    match step_one.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::BlockResetScale { mode, patches, .. } = &plan.family;
            assert_eq!(*mode, ResetScaleModeV1::One);
            assert_eq!(patches.len(), 1);
            assert_matrix_matches_trs(&patches[0].new_transform, trans, &rot, [1.0, 1.0, 1.0]);
        }
        other => panic!("expected Ready plan for Mode::One, got {other:?}"),
    }
}

#[test]
fn non_instance_objects_are_ignored_and_counted_in_preselection_and_interactive_selection() {
    let rot = axis_angle_rotation([0.0, 0.0, 1.0], 0.4);
    let trans = [5.0, 6.0, 7.0];
    let m = compose_trs(trans, &rot, [2.0, 2.0, 5.0]);

    // Preselection mix: 2 non-instances + 1 instance -> commits without prompting and counts 2 ignored.
    let pre_input = make_input(
        ResetScaleModeV1::Auto,
        vec![
            non_instance_fact(CURVE_1, 1),
            instance_fact(INST_A, 1, m),
            non_instance_fact(BREP_1, 1),
        ],
        vec![CURVE_1, INST_A, BREP_1],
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
            assert_eq!(ignored_non_instance_count, 2);
        }
        other => panic!("expected Ready plan, got {other:?}"),
    }

    // Interactive selection: preselecting only non-instances keeps prompting, then selecting instance commits.
    let interactive_input = make_input(
        ResetScaleModeV1::Auto,
        vec![
            non_instance_fact(CURVE_1, 1),
            instance_fact(INST_A, 1, m),
            non_instance_fact(BREP_1, 1),
        ],
        vec![CURVE_1],
    );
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
    let rot = axis_angle_rotation([1.0, 0.0, 0.0], 0.5);
    let trans = [1.0, 2.0, 3.0];
    let m1 = compose_trs(trans, &rot, [2.0, 2.0, 5.0]);
    let m2 = compose_trs(trans, &rot, [1.0, 2.0, 3.0]);

    let mut defaults = SessionDefaultsV1::default();
    assert_eq!(defaults.mode, ResetScaleModeV1::Auto);

    // Session 1: user switches Mode=One interactively and commits.
    let input1 = make_input(
        defaults.mode,
        vec![instance_fact(INST_A, 1, m1), instance_fact(INST_B, 1, m2)],
        Vec::new(),
    );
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
            assert_matrix_matches_trs(&patches[0].new_transform, trans, &rot, [1.0, 1.0, 1.0]);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
    s1.persist_defaults(&mut defaults);
    assert_eq!(defaults.mode, ResetScaleModeV1::One);

    // Session 2: preselected INST_B automatically uses remembered Mode=One without prompting!
    let input2 = make_input(
        ResetScaleModeV1::Auto,
        vec![instance_fact(INST_B, 1, m2)],
        vec![INST_B],
    );
    let (s2, step_s2) = Session::begin_with_defaults(input2, &defaults).expect("begin 2");
    assert!(s2.is_closed());
    match step_s2.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::BlockResetScale { mode, patches, .. } = plan.family;
            assert_eq!(mode, ResetScaleModeV1::One);
            assert_matrix_matches_trs(&patches[0].new_transform, trans, &rot, [1.0, 1.0, 1.0]);
        }
        other => panic!("expected Ready using remembered Mode=One, got {other:?}"),
    }
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged_and_creates_no_undo_record() {
    let rot = axis_angle_rotation([0.0, 1.0, 0.0], 0.3);
    let m = compose_trs([0.0, 0.0, 0.0], &rot, [1.0, 2.0, 3.0]);
    let mut doc = MockDocWithUndo::new(vec![instance_fact(INST_A, 1, m)]);
    let initial_objects = doc.objects.clone();

    // Prompt 1: SelectInstances -> Cancel immediately.
    let (mut s1, step1) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        doc.objects.clone(),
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
    assert_eq!(doc.objects, initial_objects);
    assert!(doc.undo_stack.is_empty());

    // Prompt 2: Open ChooseMode prompt -> Cancel there.
    let (mut s2, _) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        doc.objects.clone(),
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
    assert_eq!(doc.objects, initial_objects);
    assert!(doc.undo_stack.is_empty());

    // Commit creates exactly one Undo step and leaves masters untouched.
    let (s3, step3) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        doc.objects.clone(),
        vec![INST_A],
    ))
    .expect("begin s3");
    assert!(s3.is_closed());
    let plan = match step3.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    let masters_before = doc.masters.clone();
    doc.apply_plan(&plan);
    assert_eq!(doc.undo_stack.len(), 1);
    assert_eq!(doc.masters, masters_before);
    assert_ne!(doc.objects, initial_objects);

    // Single Undo restores exact initial state; Redo restores reset state.
    assert!(doc.undo());
    assert_eq!(doc.objects, initial_objects);
    assert!(!doc.undo());
    assert!(doc.redo());
    assert_ne!(doc.objects, initial_objects);
}

#[test]
fn invalid_singular_nan_inf_transforms_return_structured_errors_without_panicking() {
    let mut nan_m = compose_trs(
        [0.0, 0.0, 0.0],
        &axis_angle_rotation([0.0, 0.0, 1.0], 0.2),
        [1.0, 2.0, 3.0],
    );
    nan_m[0][0] = f64::NAN;
    let err_nan = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        vec![instance_fact(INST_A, 1, nan_m)],
        vec![INST_A],
    ))
    .expect_err("NaN matrix must fail cleanly");
    assert_eq!(err_nan.code, ErrorCodeV1::NonFinite);

    let mut inf_m = compose_trs(
        [0.0, 0.0, 0.0],
        &axis_angle_rotation([0.0, 0.0, 1.0], 0.2),
        [1.0, 2.0, 3.0],
    );
    inf_m[2][3] = f64::INFINITY;
    let err_inf = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        vec![instance_fact(INST_A, 1, inf_m)],
        vec![INST_A],
    ))
    .expect_err("Inf matrix must fail cleanly");
    assert_eq!(err_inf.code, ErrorCodeV1::NonFinite);

    let bad_bottom: Matrix4 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 2.0],
    ];
    let err_bottom = Session::begin(make_input(
        ResetScaleModeV1::One,
        vec![instance_fact(INST_A, 1, bad_bottom)],
        vec![INST_A],
    ))
    .expect_err("invalid bottom row must fail cleanly");
    assert_eq!(err_bottom.code, ErrorCodeV1::InvalidTransform);

    let singular: Matrix4 = [
        [2.0, 0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0, 2.0],
        [0.0, 0.0, 3.0, 3.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let err_singular = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        vec![instance_fact(INST_A, 1, singular)],
        vec![INST_A],
    ))
    .expect_err("singular transform must fail cleanly");
    assert_eq!(err_singular.code, ErrorCodeV1::SingularTransform);
}

#[test]
fn already_uniform_and_unsolicited_service_reply_behave_cleanly() {
    let rot = axis_angle_rotation([0.0, 1.0, 0.0], 0.4);
    let uniform = compose_trs([1.0, 2.0, 3.0], &rot, [2.0, 2.0, 2.0]);
    let (s_uniform, step_uniform) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        vec![instance_fact(INST_A, 1, uniform)],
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

    let (mut s_live, _) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        vec![instance_fact(INST_A, 1, uniform)],
        Vec::new(),
    ))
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
fn guards_reject_component_selection_noop_plan_duplicates_and_large_scale_rounding_passes() {
    let rot = axis_angle_rotation([0.0, 0.0, 1.0], 0.5);
    let m = compose_trs([1.0, 2.0, 3.0], &rot, [2.0, 2.0, 5.0]);
    let zero_m: Matrix4 = [
        [2.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 2.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];

    // 1. Sub-object component selection must be refused rather than reset whole instance.
    let (mut s_comp, _) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        vec![instance_fact(INST_A, 1, m)],
        Vec::new(),
    ))
    .expect("begin");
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
    let (mut s_stage, _) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        vec![
            instance_fact(INST_A, 1, m),
            instance_fact(INST_B, 1, zero_m),
        ],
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

    // 3. Duplicate live_objects in verify_preconditions must be rejected.
    let mut changed = instance_fact(INST_A, 2, m);
    changed.operand.revision = 99;
    let matching = instance_fact(INST_A, 1, m);
    let err_dup = plan
        .verify_preconditions(DOC_D, REV_5, &[changed, matching])
        .expect_err("duplicate live_objects must be rejected");
    assert_eq!(err_dup.code, ErrorCodeV1::InvalidIdentity);

    // 4. Tampered original_scale or no-op patch must fail PlanV1::validate.
    let mut tampered = plan.clone();
    let FamilyPlanV1::BlockResetScale {
        ref mut patches, ..
    } = tampered.family;
    patches[0].original_scale[0] = f64::NAN;
    assert_eq!(
        tampered.validate().expect_err("NaN original_scale").code,
        ErrorCodeV1::InvalidTransform
    );

    let mut noop_plan = plan.clone();
    let identity: Matrix4 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let FamilyPlanV1::BlockResetScale {
        ref mut mode,
        ref mut patches,
        ..
    } = noop_plan.family;
    *mode = ResetScaleModeV1::One;
    patches[0].old_transform = identity;
    patches[0].new_transform = identity;
    patches[0].original_scale = [1.0, 1.0, 1.0];
    patches[0].new_scale = [1.0, 1.0, 1.0];
    assert_eq!(
        noop_plan.validate().expect_err("no-op patch").code,
        ErrorCodeV1::UnsupportedRoute
    );

    // 5. Large-scale rounding (L = 2^40) passes PlanV1::validate cleanly.
    let l = (1u64 << 40) as f64;
    let q = std::f64::consts::FRAC_1_SQRT_2;
    let large_m: Matrix4 = [
        [1.0, 0.0, -q * l, 0.0],
        [1.0, 0.0, q * l, 0.0],
        [0.0, l, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let (_s_large, step_large) = Session::begin(make_input(
        ResetScaleModeV1::Auto,
        vec![instance_fact(INST_A, 1, large_m)],
        vec![INST_A],
    ))
    .expect("large scale rounding must pass PlanV1::validate");
    assert!(matches!(step_large.outcome, StepOutcomeV1::Ready { .. }));
}
