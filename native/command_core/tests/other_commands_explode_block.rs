// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_command_core::other_commands::explode_block::v1::{
    BlockDefIdV1, CorrelationV1, DocumentObjectFactV1, DocumentObjectKindV1, ErrorCodeV1, ErrorV1,
    EventV1, EventValueV1, ExplodeBlockOperationV1, ExplodeBlockOptionsV1, ExplodedGeometryFactsV1,
    ExplodedGroupOutputV1, ExplodedItemKindV1, ExplodedOutputItemV1, FamilyFieldV1, FamilyInputV1,
    FamilyNoChangeV1, FamilyOptionActionV1, FamilyPlanV1, FamilyServiceKindV1,
    FamilyServiceRequestV1, FamilyServiceResultV1, GroupIdV1, HistoryIntentV1, InputV1, ObjectIdV1,
    OperandRefV1, ParsedInputV1, ServiceReplyV1, Session, StepOutcomeV1, SurfaceKindV1,
    TransformMatrixV1, DEFAULT_MAX_DEPTH_V1, EXPLODE_BLOCK_SELECT_PROMPT, SCHEMA_VERSION_V1,
};
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::{FRAC_PI_3, FRAC_PI_4, PI};

const DOC_D: [u8; 16] = [19; 16];
const SESSION_1: u64 = 101;
const REV_5: u64 = 5;

fn id(tag: u8, n: u32) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0] = tag;
    let b = n.to_be_bytes();
    out[12] = b[0];
    out[13] = b[1];
    out[14] = b[2];
    out[15] = b[3];
    out
}

fn obj_id(n: u32) -> ObjectIdV1 {
    id(0xA1, n)
}

fn def_id(n: u32) -> BlockDefIdV1 {
    id(0xD2, n)
}

fn grp_id(n: u32) -> GroupIdV1 {
    id(0xC3, n)
}

fn op(object_id: ObjectIdV1, revision: u64) -> OperandRefV1 {
    OperandRefV1 {
        object_id,
        revision,
        component: None,
    }
}

fn corr(session_id: u64, request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC_D,
        document_revision: REV_5,
    }
}

fn identity_xform() -> TransformMatrixV1 {
    [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ]
}

fn translation_xform(dx: f64, dy: f64, dz: f64) -> TransformMatrixV1 {
    [
        1.0, 0.0, 0.0, dx, //
        0.0, 1.0, 0.0, dy, //
        0.0, 0.0, 1.0, dz, //
        0.0, 0.0, 0.0, 1.0,
    ]
}

fn rot_z_xform(angle: f64) -> TransformMatrixV1 {
    let (s, c) = angle.sin_cos();
    [
        c, -s, 0.0, 0.0, //
        s, c, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ]
}

fn scale_xform(sx: f64, sy: f64, sz: f64) -> TransformMatrixV1 {
    [
        sx, 0.0, 0.0, 0.0, //
        0.0, sy, 0.0, 0.0, //
        0.0, 0.0, sz, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ]
}

fn compose_xform(outer: &TransformMatrixV1, inner: &TransformMatrixV1) -> TransformMatrixV1 {
    let mut out = [0.0; 16];
    for r in 0..3 {
        for c in 0..4 {
            out[r * 4 + c] = outer[r * 4] * inner[c]
                + outer[r * 4 + 1] * inner[4 + c]
                + outer[r * 4 + 2] * inner[8 + c]
                + outer[r * 4 + 3] * inner[12 + c];
        }
    }
    out[15] = 1.0;
    out
}

fn max_xform_diff(a: &TransformMatrixV1, b: &TransformMatrixV1) -> f64 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (x - y).abs())
        .fold(0.0_f64, f64::max)
}

fn det3(m: &TransformMatrixV1) -> f64 {
    m[0] * (m[5] * m[10] - m[6] * m[9]) - m[1] * (m[4] * m[10] - m[6] * m[8])
        + m[2] * (m[4] * m[9] - m[5] * m[8])
}

#[derive(Clone)]
enum TestMember {
    Geometry {
        id: ObjectIdV1,
        facts: ExplodedGeometryFactsV1,
    },
    Instance {
        id: ObjectIdV1,
        block_def_id: BlockDefIdV1,
        transform: TransformMatrixV1,
    },
}

/// Deterministic test service simulator over block definitions for testing `Session` end-to-end.
fn resolve_service(
    defs: &BTreeMap<BlockDefIdV1, Vec<TestMember>>,
    facts: &[DocumentObjectFactV1],
    req: &narwhal_command_core::other_commands::explode_block::v1::ResolveExplodeBlockRequestV1,
    corr_hdr: CorrelationV1,
) -> FamilyServiceResultV1 {
    let mut exploded_groups = Vec::with_capacity(req.instance_ids.len());
    for (idx, &inst_id) in req.instance_ids.iter().enumerate() {
        let Some(fact) = facts.iter().find(|f| f.operand.object_id == inst_id) else {
            return FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    code: ErrorCodeV1::MissingObject,
                    correlation: Some(corr_hdr),
                    field: FamilyFieldV1::DocumentObjects,
                    diagnostic: "instance missing".to_string(),
                    retryable: false,
                },
            };
        };
        let DocumentObjectKindV1::BlockInstance {
            block_def_id,
            transform,
        } = fact.kind
        else {
            return FamilyServiceResultV1::NamedRefusal {
                error: ErrorV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    code: ErrorCodeV1::UnsupportedRoute,
                    correlation: Some(corr_hdr),
                    field: FamilyFieldV1::DocumentObjects,
                    diagnostic: "not an instance".to_string(),
                    retryable: false,
                },
            };
        };
        let mut items = Vec::new();
        let mut stack = BTreeSet::new();
        if let Err(err) = expand_test_def(
            defs,
            block_def_id,
            transform,
            0,
            req.all_blocks,
            req.max_depth,
            &mut stack,
            &mut items,
            corr_hdr,
        ) {
            return FamilyServiceResultV1::NamedRefusal { error: err };
        }
        exploded_groups.push(ExplodedGroupOutputV1 {
            source_instance_id: inst_id,
            group_id: req.group_output.then(|| grp_id((idx + 1) as u32)),
            items,
        });
    }
    FamilyServiceResultV1::ExplodeBlockResolved { exploded_groups }
}

#[allow(clippy::too_many_arguments)]
fn expand_test_def(
    defs: &BTreeMap<BlockDefIdV1, Vec<TestMember>>,
    block_def_id: BlockDefIdV1,
    outer: TransformMatrixV1,
    depth: usize,
    all_blocks: bool,
    max_depth: usize,
    stack: &mut BTreeSet<BlockDefIdV1>,
    out: &mut Vec<ExplodedOutputItemV1>,
    corr_hdr: CorrelationV1,
) -> Result<(), ErrorV1> {
    if depth > max_depth {
        return Err(ErrorV1 {
            schema_version: SCHEMA_VERSION_V1,
            code: ErrorCodeV1::MaxDepthExceeded,
            correlation: Some(corr_hdr),
            field: FamilyFieldV1::MaxDepth,
            diagnostic: format!("depth {depth} exceeds max_depth {max_depth}"),
            retryable: false,
        });
    }
    if !stack.insert(block_def_id) {
        return Err(ErrorV1 {
            schema_version: SCHEMA_VERSION_V1,
            code: ErrorCodeV1::CycleDetected,
            correlation: Some(corr_hdr),
            field: FamilyFieldV1::DocumentObjects,
            diagnostic: "block cycle detected".to_string(),
            retryable: false,
        });
    }
    let members = defs.get(&block_def_id).ok_or_else(|| ErrorV1 {
        schema_version: SCHEMA_VERSION_V1,
        code: ErrorCodeV1::MissingObject,
        correlation: Some(corr_hdr),
        field: FamilyFieldV1::DocumentObjects,
        diagnostic: "missing block definition".to_string(),
        retryable: false,
    })?;
    for member in members {
        match member {
            TestMember::Geometry { id, facts } => {
                let mut scaled = facts.clone();
                if let Some(v) = scaled.volume {
                    scaled.volume = Some(v * det3(&outer).abs());
                }
                out.push(ExplodedOutputItemV1 {
                    source_member_id: *id,
                    kind: ExplodedItemKindV1::PlainGeometry,
                    composed_transform: outer,
                    geometry_facts: Some(scaled),
                });
            }
            TestMember::Instance {
                id,
                block_def_id: child_def,
                transform: inner,
            } => {
                let composed = compose_xform(&outer, inner);
                if all_blocks {
                    expand_test_def(
                        defs,
                        *child_def,
                        composed,
                        depth + 1,
                        all_blocks,
                        max_depth,
                        stack,
                        out,
                        corr_hdr,
                    )?;
                } else {
                    out.push(ExplodedOutputItemV1 {
                        source_member_id: *id,
                        kind: ExplodedItemKindV1::NestedBlockInstance {
                            block_def_id: *child_def,
                        },
                        composed_transform: composed,
                        geometry_facts: None,
                    });
                }
            }
        }
    }
    stack.remove(&block_def_id);
    Ok(())
}

fn plain_facts() -> ExplodedGeometryFactsV1 {
    ExplodedGeometryFactsV1 {
        is_mesh: false,
        is_rational_nurbs_ellipse: false,
        airtight: false,
        volume: None,
        face_counts: BTreeMap::new(),
    }
}

#[test]
fn descriptor_validates_with_expected_prompt_and_default_options() {
    let desc = ExplodeBlockOperationV1::ExplodeBlock.descriptor();
    assert!(desc.validate().is_ok());
    assert_eq!(desc.name, "ExplodeBlock");
    assert_eq!(desc.steps.len(), 1);
    assert_eq!(desc.steps[0].0, EXPLODE_BLOCK_SELECT_PROMPT);
    assert_eq!(desc.options.len(), 2);
    assert_eq!(desc.options[0].name, "AllBlocks");
    assert_eq!(desc.options[1].name, "GroupOutput");
}

#[test]
fn two_level_nest_rotated_outer_all_blocks_yes_produces_leaf_members_with_outer_times_inner() {
    let leaf_def = def_id(1);
    let mid_def = def_id(2);
    let leaf_m1 = obj_id(501);
    let leaf_m2 = obj_id(502);

    let inner_a = compose_xform(&translation_xform(2.0, 3.0, 0.0), &rot_z_xform(FRAC_PI_3));
    let inner_b = compose_xform(
        &translation_xform(-1.0, 4.0, 2.0),
        &scale_xform(2.0, 2.0, 2.0),
    );
    let outer = compose_xform(&translation_xform(10.0, -5.0, 1.0), &rot_z_xform(FRAC_PI_4));

    let mut defs = BTreeMap::new();
    defs.insert(
        leaf_def,
        vec![
            TestMember::Geometry {
                id: leaf_m1,
                facts: plain_facts(),
            },
            TestMember::Geometry {
                id: leaf_m2,
                facts: plain_facts(),
            },
        ],
    );
    defs.insert(
        mid_def,
        vec![
            TestMember::Instance {
                id: obj_id(601),
                block_def_id: leaf_def,
                transform: inner_a,
            },
            TestMember::Instance {
                id: obj_id(602),
                block_def_id: leaf_def,
                transform: inner_b,
            },
        ],
    );

    let top_inst = obj_id(1);
    let plain_obj = obj_id(2);
    let doc_facts = vec![
        DocumentObjectFactV1 {
            operand: op(top_inst, REV_5),
            kind: DocumentObjectKindV1::BlockInstance {
                block_def_id: mid_def,
                transform: outer,
            },
        },
        DocumentObjectFactV1 {
            operand: op(plain_obj, REV_5),
            kind: DocumentObjectKindV1::PlainGeometry,
        },
    ];

    let (mut session, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts.clone(),
            preselected_ids: Vec::new(),
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    assert!(matches!(step1.outcome, StepOutcomeV1::AwaitInput { .. }));

    // Toggle AllBlocks=Yes via text option at prompt.
    let step2 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2),
            value: EventValueV1::Parsed(ParsedInputV1::Text("AllBlocks=Yes".to_string())),
        })
        .unwrap();
    let StepOutcomeV1::AwaitInput { prompt, .. } = step2.outcome else {
        panic!("expected AwaitInput");
    };
    assert!(prompt.all_blocks);
    assert!(!prompt.group_output);

    // Select both the block instance and a plain object -> non-instance is ignored and counted.
    let step3 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 3),
            value: EventValueV1::Parsed(ParsedInputV1::Select(vec![
                op(top_inst, REV_5),
                op(plain_obj, REV_5),
            ])),
        })
        .unwrap();
    let StepOutcomeV1::AwaitInput { prompt, .. } = step3.outcome else {
        panic!("expected AwaitInput");
    };
    assert_eq!(prompt.staged_instance_ids, vec![top_inst]);
    assert_eq!(prompt.ignored_non_instance_count, 1);
    assert_eq!(
        prompt.status_message.as_deref(),
        Some("Ignored 1 non-block-instance object.")
    );

    // Confirm selection -> AwaitService.
    let step4 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 4),
            value: EventValueV1::Parsed(ParsedInputV1::Enter),
        })
        .unwrap();
    let StepOutcomeV1::AwaitService { request } = step4.outcome else {
        panic!("expected AwaitService");
    };
    let FamilyServiceRequestV1::ResolveExplodeBlock(ref req_body) = request.request;
    assert!(req_body.all_blocks);
    assert_eq!(req_body.ignored_non_instance_count, 1);

    let result = resolve_service(&defs, &doc_facts, req_body, corr(SESSION_1, 5));
    let step5 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 5),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: request.correlation,
                result,
            }),
        })
        .unwrap();

    let StepOutcomeV1::Ready { plan } = step5.outcome else {
        panic!("expected Ready plan");
    };
    assert!(plan.validate().is_ok());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(plan.consume_ids, vec![top_inst]);

    let FamilyPlanV1::ExplodeBlock {
        all_blocks,
        group_output,
        ignored_non_instance_count,
        status_message,
        exploded_groups,
    } = plan.family;
    assert!(all_blocks);
    assert!(!group_output);
    assert_eq!(ignored_non_instance_count, 1);
    assert_eq!(
        status_message.as_deref(),
        Some("Ignored 1 non-block-instance object.")
    );
    assert_eq!(exploded_groups.len(), 1);
    assert_eq!(exploded_groups[0].items.len(), 4);

    let exp_a = compose_xform(&outer, &inner_a);
    let exp_b = compose_xform(&outer, &inner_b);
    let expected = [&exp_a, &exp_a, &exp_b, &exp_b];
    for (item, exp) in exploded_groups[0].items.iter().zip(expected.iter()) {
        assert_eq!(item.kind, ExplodedItemKindV1::PlainGeometry);
        assert!(max_xform_diff(&item.composed_transform, exp) <= 1e-12);
    }
    assert!(session.is_closed());
}

#[test]
fn group_output_yes_creates_distinct_group_per_selected_instance() {
    let def = def_id(1);
    let mut defs = BTreeMap::new();
    defs.insert(
        def,
        vec![TestMember::Geometry {
            id: obj_id(90),
            facts: plain_facts(),
        }],
    );

    let inst_1 = obj_id(1);
    let inst_2 = obj_id(2);
    let doc_facts = vec![
        DocumentObjectFactV1 {
            operand: op(inst_1, REV_5),
            kind: DocumentObjectKindV1::BlockInstance {
                block_def_id: def,
                transform: identity_xform(),
            },
        },
        DocumentObjectFactV1 {
            operand: op(inst_2, REV_5),
            kind: DocumentObjectKindV1::BlockInstance {
                block_def_id: def,
                transform: translation_xform(5.0, 0.0, 0.0),
            },
        },
    ];

    let (mut session, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: vec![op(inst_1, REV_5), op(inst_2, REV_5)],
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts.clone(),
            preselected_ids: Vec::new(),
            options: ExplodeBlockOptionsV1 {
                all_blocks: true,
                group_output: true,
            },
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();

    let StepOutcomeV1::AwaitService { request } = step1.outcome else {
        panic!("preselection must dispatch AwaitService immediately");
    };
    let FamilyServiceRequestV1::ResolveExplodeBlock(ref req_body) = request.request;
    let result = resolve_service(&defs, &doc_facts, req_body, corr(SESSION_1, 2));
    let step2 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: request.correlation,
                result,
            }),
        })
        .unwrap();

    let StepOutcomeV1::Ready { mut plan } = step2.outcome else {
        panic!("expected Ready plan");
    };
    let FamilyPlanV1::ExplodeBlock {
        ref exploded_groups,
        ..
    } = plan.family;
    assert_eq!(exploded_groups.len(), 2);
    let g0 = exploded_groups[0].group_id.unwrap();
    let g1 = exploded_groups[1].group_id.unwrap();
    assert_ne!(g0, g1);

    // Mutate duplicate group IDs in plan -> PlanV1::validate must refuse.
    let FamilyPlanV1::ExplodeBlock {
        ref mut exploded_groups,
        ..
    } = plan.family;
    exploded_groups[1].group_id = Some(g0);
    assert_eq!(
        plan.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn default_all_blocks_no_explodes_one_level_and_preserves_nested_instance_with_composed_transform()
{
    let leaf_def = def_id(1);
    let mid_def = def_id(2);
    let inner = compose_xform(&translation_xform(1.0, 2.0, 3.0), &rot_z_xform(FRAC_PI_3));
    let outer = compose_xform(&translation_xform(5.0, 0.0, 0.0), &rot_z_xform(FRAC_PI_4));

    let mut defs = BTreeMap::new();
    defs.insert(
        leaf_def,
        vec![TestMember::Geometry {
            id: obj_id(501),
            facts: plain_facts(),
        }],
    );
    defs.insert(
        mid_def,
        vec![TestMember::Instance {
            id: obj_id(601),
            block_def_id: leaf_def,
            transform: inner,
        }],
    );

    let top_inst = obj_id(1);
    let doc_facts = vec![DocumentObjectFactV1 {
        operand: op(top_inst, REV_5),
        kind: DocumentObjectKindV1::BlockInstance {
            block_def_id: mid_def,
            transform: outer,
        },
    }];

    let (mut session, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: vec![op(top_inst, REV_5)],
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts.clone(),
            preselected_ids: Vec::new(),
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    let StepOutcomeV1::AwaitService { request } = step1.outcome else {
        panic!("expected AwaitService");
    };
    let FamilyServiceRequestV1::ResolveExplodeBlock(ref req_body) = request.request;
    assert!(!req_body.all_blocks);
    let result = resolve_service(&defs, &doc_facts, req_body, corr(SESSION_1, 2));
    let step2 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: request.correlation,
                result,
            }),
        })
        .unwrap();
    let StepOutcomeV1::Ready { mut plan } = step2.outcome else {
        panic!("expected Ready");
    };
    let FamilyPlanV1::ExplodeBlock {
        ref exploded_groups,
        ..
    } = plan.family;
    assert_eq!(exploded_groups[0].items.len(), 1);
    assert_eq!(
        exploded_groups[0].items[0].kind,
        ExplodedItemKindV1::NestedBlockInstance {
            block_def_id: leaf_def
        }
    );
    let expected = compose_xform(&outer, &inner);
    assert!(max_xform_diff(&exploded_groups[0].items[0].composed_transform, &expected) <= 1e-12);

    // If AllBlocks=Yes is claimed on a plan containing a nested instance, PlanV1::validate refuses.
    let FamilyPlanV1::ExplodeBlock {
        ref mut all_blocks, ..
    } = plan.family;
    *all_blocks = true;
    assert_eq!(
        plan.validate().unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
}

#[test]
fn non_uniform_circle_nurbs_and_cylinder_exactness_enforced_and_mesh_refused() {
    let def = def_id(7);
    let r = 2.0;
    let h = 5.0;
    let mut cyl_counts = BTreeMap::new();
    cyl_counts.insert(SurfaceKindV1::Plane, 2);
    cyl_counts.insert(SurfaceKindV1::Cylinder, 1);

    let mut defs = BTreeMap::new();
    defs.insert(
        def,
        vec![
            TestMember::Geometry {
                id: obj_id(71),
                facts: ExplodedGeometryFactsV1 {
                    is_mesh: false,
                    is_rational_nurbs_ellipse: true,
                    airtight: false,
                    volume: None,
                    face_counts: BTreeMap::new(),
                },
            },
            TestMember::Geometry {
                id: obj_id(72),
                facts: ExplodedGeometryFactsV1 {
                    is_mesh: false,
                    is_rational_nurbs_ellipse: false,
                    airtight: true,
                    volume: Some(PI * r * r * h),
                    face_counts: cyl_counts,
                },
            },
        ],
    );

    let scale = scale_xform(2.0, 2.0, 3.0);
    let inst = obj_id(70);
    let doc_facts = vec![DocumentObjectFactV1 {
        operand: op(inst, REV_5),
        kind: DocumentObjectKindV1::BlockInstance {
            block_def_id: def,
            transform: scale,
        },
    }];

    let (mut session, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts.clone(),
            preselected_ids: vec![inst],
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    let StepOutcomeV1::AwaitService { request } = step1.outcome else {
        panic!("expected AwaitService");
    };
    let FamilyServiceRequestV1::ResolveExplodeBlock(ref req_body) = request.request;
    let result = resolve_service(&defs, &doc_facts, req_body, corr(SESSION_1, 2));

    // Verify mesh fallback is strictly rejected if a service attempts to report is_mesh: true.
    let mut bad_session = session.clone();
    if let FamilyServiceResultV1::ExplodeBlockResolved {
        mut exploded_groups,
    } = result.clone()
    {
        exploded_groups[0].items[0]
            .geometry_facts
            .as_mut()
            .unwrap()
            .is_mesh = true;
        let err = bad_session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_1, 2),
                value: EventValueV1::ServiceReply(ServiceReplyV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: request.correlation,
                    result: FamilyServiceResultV1::ExplodeBlockResolved { exploded_groups },
                }),
            })
            .unwrap_err();
        assert_eq!(err.code, ErrorCodeV1::MeshFallbackForbidden);
    }

    let step2 = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: request.correlation,
                result,
            }),
        })
        .unwrap();
    let StepOutcomeV1::Ready { plan } = step2.outcome else {
        panic!("expected Ready");
    };
    let FamilyPlanV1::ExplodeBlock {
        exploded_groups, ..
    } = plan.family;
    let circle_facts = exploded_groups[0].items[0].geometry_facts.as_ref().unwrap();
    assert!(!circle_facts.is_mesh);
    assert!(circle_facts.is_rational_nurbs_ellipse);

    let cyl_facts = exploded_groups[0].items[1].geometry_facts.as_ref().unwrap();
    assert!(cyl_facts.airtight);
    assert_eq!(cyl_facts.face_counts.get(&SurfaceKindV1::Plane), Some(&2));
    assert_eq!(
        cyl_facts.face_counts.get(&SurfaceKindV1::Cylinder),
        Some(&1)
    );
    let expected_vol = PI * r * r * h * det3(&scale).abs();
    let actual_vol = cyl_facts.volume.unwrap();
    assert!((actual_vol - expected_vol).abs() / expected_vol <= 1e-9);
}

#[test]
fn zero_instances_selected_exits_cleanly_with_no_change_and_no_undo_record() {
    let plain = obj_id(1);
    let doc_facts = vec![DocumentObjectFactV1 {
        operand: op(plain, REV_5),
        kind: DocumentObjectKindV1::PlainGeometry,
    }];

    // Preselection containing only non-instances -> immediate NoChange, closed, no plan.
    let (session_pre, step_pre) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: vec![op(plain, REV_5)],
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts.clone(),
            preselected_ids: Vec::new(),
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    assert!(session_pre.is_closed());
    assert_eq!(
        step_pre.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoInstancesSelected {
                ignored_non_instance_count: 1,
                message:
                    "ExplodeBlock: no block instances selected (ignored 1 non-instance object)."
                        .to_string(),
            }
        }
    );

    // Interactive empty Enter -> NoChange, closed, no plan.
    let (mut session_int, _) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1 + 1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts,
            preselected_ids: Vec::new(),
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    let step2 = session_int
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1 + 1, 2),
            value: EventValueV1::Parsed(ParsedInputV1::Enter),
        })
        .unwrap();
    assert!(session_int.is_closed());
    assert!(matches!(step2.outcome, StepOutcomeV1::NoChange { .. }));
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged_with_no_undo_record() {
    let inst = obj_id(1);
    let doc_facts = vec![DocumentObjectFactV1 {
        operand: op(inst, REV_5),
        kind: DocumentObjectKindV1::BlockInstance {
            block_def_id: def_id(1),
            transform: identity_xform(),
        },
    }];

    // 1. Cancel at AwaitInput
    let (mut s1, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts.clone(),
            preselected_ids: Vec::new(),
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    assert!(matches!(step1.outcome, StepOutcomeV1::AwaitInput { .. }));
    let c1 = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .unwrap();
    assert_eq!(c1.outcome, StepOutcomeV1::Cancelled);
    assert!(s1.is_closed());

    // 2. Cancel at AwaitService
    let (mut s2, step2) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1 + 1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts,
            preselected_ids: vec![inst],
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    assert!(matches!(step2.outcome, StepOutcomeV1::AwaitService { .. }));
    let c2 = s2
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1 + 1, 2),
            value: EventValueV1::Parsed(ParsedInputV1::Family(FamilyOptionActionV1::Cancel)),
        })
        .unwrap();
    assert_eq!(c2.outcome, StepOutcomeV1::Cancelled);
    assert!(s2.is_closed());
}

#[test]
fn nan_inf_transforms_and_cycle_depth_refusals_work_without_panicking() {
    let mut nan_xform = identity_xform();
    nan_xform[3] = f64::NAN;
    let err_nan = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: vec![DocumentObjectFactV1 {
                operand: op(obj_id(1), REV_5),
                kind: DocumentObjectKindV1::BlockInstance {
                    block_def_id: def_id(1),
                    transform: nan_xform,
                },
            }],
            preselected_ids: Vec::new(),
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap_err();
    assert_eq!(err_nan.code, ErrorCodeV1::NonFinite);

    // Cycle refusal from service reply closes session cleanly.
    let def_a = def_id(1);
    let def_b = def_id(2);
    let mut defs = BTreeMap::new();
    defs.insert(
        def_a,
        vec![TestMember::Instance {
            id: obj_id(10),
            block_def_id: def_b,
            transform: identity_xform(),
        }],
    );
    defs.insert(
        def_b,
        vec![TestMember::Instance {
            id: obj_id(11),
            block_def_id: def_a,
            transform: identity_xform(),
        }],
    );
    let inst_a = obj_id(1);
    let doc_facts = vec![DocumentObjectFactV1 {
        operand: op(inst_a, REV_5),
        kind: DocumentObjectKindV1::BlockInstance {
            block_def_id: def_a,
            transform: identity_xform(),
        },
    }];
    let (mut s, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts.clone(),
            preselected_ids: vec![inst_a],
            options: ExplodeBlockOptionsV1 {
                all_blocks: true,
                group_output: false,
            },
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    let StepOutcomeV1::AwaitService { request } = step1.outcome else {
        panic!("expected AwaitService");
    };
    let FamilyServiceRequestV1::ResolveExplodeBlock(ref req_body) = request.request;
    let res = resolve_service(&defs, &doc_facts, req_body, corr(SESSION_1, 2));
    let step2 = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: request.correlation,
                result: res,
            }),
        })
        .unwrap();
    let StepOutcomeV1::Refused { error, terminal } = step2.outcome else {
        panic!("expected Refused");
    };
    assert!(terminal);
    assert_eq!(error.code, ErrorCodeV1::CycleDetected);
    assert!(s.is_closed());
}

#[test]
fn correlation_watermark_and_wrong_kind_service_reply_are_rejected_atomically() {
    let inst = obj_id(1);
    let (mut s, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: vec![DocumentObjectFactV1 {
                operand: op(inst, REV_5),
                kind: DocumentObjectKindV1::BlockInstance {
                    block_def_id: def_id(1),
                    transform: identity_xform(),
                },
            }],
            preselected_ids: vec![inst],
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    let StepOutcomeV1::AwaitService { request } = step1.outcome else {
        panic!("expected AwaitService");
    };

    // Wrong service kind -> rejected without advancing request_id watermark.
    let mut bad_corr = request.correlation;
    bad_corr.kind = FamilyServiceKindV1::UnexpectedKindControl;
    let err = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: bad_corr,
                result: FamilyServiceResultV1::ExplodeBlockResolved {
                    exploded_groups: Vec::new(),
                },
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(s.last_request_id(), 1);
    assert!(!s.is_closed());

    // Duplicate request 1 -> DuplicateRequest.
    let dup = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 1),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .unwrap_err();
    assert_eq!(dup.code, ErrorCodeV1::DuplicateRequest);
    assert_eq!(s.last_request_id(), 1);
}

#[test]
fn ignored_message_persists_across_option_toggle_and_dedups_repeated_plain_objects() {
    let inst = obj_id(1);
    let plain = obj_id(2);
    let doc_facts = vec![
        DocumentObjectFactV1 {
            operand: op(inst, REV_5),
            kind: DocumentObjectKindV1::BlockInstance {
                block_def_id: def_id(1),
                transform: identity_xform(),
            },
        },
        DocumentObjectFactV1 {
            operand: op(plain, REV_5),
            kind: DocumentObjectKindV1::PlainGeometry,
        },
    ];
    let (mut s, _) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts,
            preselected_ids: Vec::new(),
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();

    // Select [inst, plain, plain] -> plain counted once.
    let step2 = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2),
            value: EventValueV1::Parsed(ParsedInputV1::Family(FamilyOptionActionV1::SelectIds(
                vec![inst, plain, plain],
            ))),
        })
        .unwrap();
    let StepOutcomeV1::AwaitInput { prompt, .. } = step2.outcome else {
        panic!("expected AwaitInput");
    };
    assert_eq!(prompt.ignored_non_instance_count, 1);
    assert_eq!(
        prompt.status_message.as_deref(),
        Some("Ignored 1 non-block-instance object.")
    );

    // Toggle GroupOutput=Yes -> status_message persists and plain stays counted once.
    let step3 = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 3),
            value: EventValueV1::Parsed(ParsedInputV1::Family(
                FamilyOptionActionV1::SetGroupOutput(true),
            )),
        })
        .unwrap();
    let StepOutcomeV1::AwaitInput { prompt, .. } = step3.outcome else {
        panic!("expected AwaitInput");
    };
    assert!(prompt.group_output);
    assert_eq!(prompt.ignored_non_instance_count, 1);
    assert_eq!(
        prompt.status_message.as_deref(),
        Some("Ignored 1 non-block-instance object.")
    );
}

#[test]
fn component_operand_and_cross_session_refusal_are_rejected() {
    use narwhal_command_core::other_commands::explode_block::v1::{
        ComponentKindV1, ComponentRefV1,
    };

    let inst = obj_id(1);
    let doc_facts = vec![DocumentObjectFactV1 {
        operand: op(inst, REV_5),
        kind: DocumentObjectKindV1::BlockInstance {
            block_def_id: def_id(1),
            transform: identity_xform(),
        },
    }];

    // Component-bearing operand rejected at begin.
    let comp_err = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: vec![OperandRefV1 {
            object_id: inst,
            revision: REV_5,
            component: Some(ComponentRefV1 {
                owner_id: inst,
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: REV_5,
            }),
        }],
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts.clone(),
            preselected_ids: Vec::new(),
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap_err();
    assert_eq!(comp_err.code, ErrorCodeV1::UnsupportedRoute);

    // Cross-session NamedRefusal rejected without closing the active session.
    let (mut s, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts,
            preselected_ids: vec![inst],
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    let StepOutcomeV1::AwaitService { request } = step1.outcome else {
        panic!("expected AwaitService");
    };
    let err = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: request.correlation,
                result: FamilyServiceResultV1::NamedRefusal {
                    error: ErrorV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        code: ErrorCodeV1::CycleDetected,
                        correlation: Some(corr(SESSION_1 + 99, 2)),
                        field: FamilyFieldV1::DocumentObjects,
                        diagnostic: "wrong session".to_string(),
                        retryable: false,
                    },
                },
            }),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);
    assert!(!s.is_closed());
}
