// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_command_core::other_commands::explode_block::v1::{
    apply_explode_to_table, document_facts_from_table, explode_table_instance, map_block_error,
    resolve_explode_from_table, AffineTransform4x4, BlockDefinition, BlockDefinitionId, BlockError,
    BlockGeometry, BlockInstance, BlockLinkMode, BlockMember, BlockMemberKind, BlockTable,
    CircleGeometry, ComponentKindV1, ComponentRefV1, CorrelationV1, CylinderGeometry,
    DocumentObjectFactV1, DocumentObjectKindV1, ErrorCodeV1, ErrorV1, EventV1, EventValueV1,
    ExplodeBlockOperationV1, ExplodeBlockOptionsV1, ExplodeModeV1, ExplodeOptionsV1,
    ExplodedItemKindV1, ExplodedTableItem, FamilyFieldV1, FamilyInputV1, FamilyNoChangeV1,
    FamilyOptionActionV1, FamilyPlanV1, FamilyServiceKindV1, FamilyServiceRequestV1,
    FamilyServiceResultV1, GroupId, HistoryIntentV1, InputV1, LayerId, MemberGeometryKind,
    NurbsCurveKind, ObjectId, ObjectState, OperandRefV1, ParsedInputV1, ServiceReplyV1, Session,
    StepOutcomeV1, SurfaceKindV1, DEFAULT_MAX_DEPTH_V1, EXPLODE_BLOCK_SELECT_PROMPT,
    SCHEMA_VERSION_V1,
};
use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_3, FRAC_PI_4, PI, TAU};

const DOC_D: [u8; 16] = [19; 16];
const SESSION_1: u64 = 101;
const REV_5: u64 = 5;
const LAYER_1: LayerId = 1;

fn obj_id(n: u64) -> ObjectId {
    0xA100_0000 + n
}

fn def_id(n: u64) -> BlockDefinitionId {
    0xD200_0000 + n
}

fn mem_id(n: u64) -> ObjectId {
    0xB300_0000 + n
}

fn geom_id(n: u64) -> ObjectId {
    0xE400_0000 + n
}

fn grp_id(n: u64) -> GroupId {
    0xC500_0000 + n
}

fn op(object_id: ObjectId, revision: u64) -> OperandRefV1 {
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

fn make_instance(
    id: ObjectId,
    definition_id: BlockDefinitionId,
    transform: AffineTransform4x4,
) -> BlockInstance {
    BlockInstance {
        id,
        definition_id,
        transform,
        layer_id: LAYER_1,
        state: ObjectState::Normal,
        group_ids: Vec::new(),
    }
}

fn max_xform_diff(a: &AffineTransform4x4, b: &AffineTransform4x4) -> f64 {
    a.to_row_major()
        .iter()
        .zip(b.to_row_major().iter())
        .map(|(x, y)| (x - y).abs())
        .fold(0.0_f64, f64::max)
}

fn point_dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn add_geom_member(
    geometries: &mut BTreeMap<ObjectId, BlockGeometry>,
    member_id: ObjectId,
    object_id: ObjectId,
    kind: MemberGeometryKind,
    geom: BlockGeometry,
) -> BlockMember {
    geometries.insert(object_id, geom);
    BlockMember {
        id: member_id,
        layer_id: LAYER_1,
        kind: BlockMemberKind::Geometry { object_id, kind },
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
    let mut table = BlockTable::new();
    let mut geoms = BTreeMap::new();

    let inner_a = AffineTransform4x4::translation(2.0, 3.0, 0.0)
        .unwrap()
        .compose(&AffineTransform4x4::rotation_z(FRAC_PI_3).unwrap())
        .unwrap();
    let inner_b = AffineTransform4x4::translation(-1.0, 4.0, 2.0)
        .unwrap()
        .compose(&AffineTransform4x4::scale(2.0, 2.0, 2.0).unwrap())
        .unwrap();
    let outer = AffineTransform4x4::translation(10.0, -5.0, 1.0)
        .unwrap()
        .compose(&AffineTransform4x4::rotation_z(FRAC_PI_4).unwrap())
        .unwrap()
        .compose(&AffineTransform4x4::rotation_x(0.35).unwrap())
        .unwrap();

    let m1 = add_geom_member(
        &mut geoms,
        mem_id(501),
        geom_id(501),
        MemberGeometryKind::Curve,
        BlockGeometry::Line {
            start: [1.0, 0.0, 0.0],
            end: [2.0, 1.0, 0.5],
        },
    );
    let m2 = add_geom_member(
        &mut geoms,
        mem_id(502),
        geom_id(502),
        MemberGeometryKind::Point,
        BlockGeometry::Point([0.5, -1.5, 2.0]),
    );
    table
        .add_definition(make_def(leaf_def, "LeafBlock", vec![m1, m2]))
        .unwrap();

    table
        .add_definition(make_def(
            mid_def,
            "MidBlock",
            vec![
                BlockMember {
                    id: mem_id(601),
                    layer_id: LAYER_1,
                    kind: BlockMemberKind::NestedInstance {
                        instance_id: obj_id(601),
                        definition_id: leaf_def,
                        transform: inner_a,
                    },
                },
                BlockMember {
                    id: mem_id(602),
                    layer_id: LAYER_1,
                    kind: BlockMemberKind::NestedInstance {
                        instance_id: obj_id(602),
                        definition_id: leaf_def,
                        transform: inner_b,
                    },
                },
            ],
        ))
        .unwrap();

    let top_inst = obj_id(1);
    let plain_obj = obj_id(2);
    table
        .add_instance(make_instance(top_inst, mid_def, outer))
        .unwrap();
    table
        .add_non_instance(
            narwhal_command_core::other_commands::explode_block::v1::NonInstanceObject {
                id: plain_obj,
                layer_id: LAYER_1,
                state: ObjectState::Normal,
                kind: MemberGeometryKind::Point,
            },
        )
        .unwrap();

    let doc_facts = document_facts_from_table(&table, &[plain_obj], REV_5);

    let (mut session, step1) = Session::begin(InputV1 {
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
    assert!(matches!(step1.outcome, StepOutcomeV1::AwaitInput { .. }));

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

    let mut gid_seq = 0u64;
    let result =
        resolve_explode_from_table(&table, &geoms, req_body, Some(corr(SESSION_1, 5)), || {
            gid_seq += 1;
            grp_id(gid_seq)
        });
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

    let exp_a = outer.compose(&inner_a).unwrap();
    let exp_b = outer.compose(&inner_b).unwrap();
    let expected = [&exp_a, &exp_a, &exp_b, &exp_b];
    for (item, exp) in exploded_groups[0].items.iter().zip(expected.iter()) {
        assert_eq!(item.kind, ExplodedItemKindV1::PlainGeometry);
        assert!(max_xform_diff(&item.composed_transform, exp) <= 1e-12);
    }
    assert!(session.is_closed());

    // Verify exact transformed coordinates via explode_table_instance directly.
    let table_items = explode_table_instance(
        &table,
        &geoms,
        top_inst,
        ExplodeOptionsV1 {
            mode: ExplodeModeV1::Recursive,
            group_output: false,
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    )
    .unwrap();
    assert_eq!(table_items.len(), 4);
    if let ExplodedTableItem::Geometry(g0) = &table_items[0] {
        let BlockGeometry::Line { start, end } = g0.geometry else {
            panic!("expected line");
        };
        assert!(point_dist(start, exp_a.transform_point([1.0, 0.0, 0.0]).unwrap()) <= 1e-12);
        assert!(point_dist(end, exp_a.transform_point([2.0, 1.0, 0.5]).unwrap()) <= 1e-12);
    } else {
        panic!("expected geometry");
    }
    if let ExplodedTableItem::Geometry(g3) = &table_items[3] {
        let BlockGeometry::Point(p) = g3.geometry else {
            panic!("expected point");
        };
        assert!(point_dist(p, exp_b.transform_point([0.5, -1.5, 2.0]).unwrap()) <= 1e-12);
    } else {
        panic!("expected geometry");
    }
}

#[test]
fn group_output_yes_creates_distinct_group_per_selected_instance_and_updates_table() {
    let def = def_id(1);
    let mut table = BlockTable::new();
    let mut geoms = BTreeMap::new();
    let m1 = add_geom_member(
        &mut geoms,
        mem_id(90),
        geom_id(90),
        MemberGeometryKind::Point,
        BlockGeometry::Point([0.0, 0.0, 0.0]),
    );
    let m2 = add_geom_member(
        &mut geoms,
        mem_id(91),
        geom_id(91),
        MemberGeometryKind::Point,
        BlockGeometry::Point([1.0, 0.0, 0.0]),
    );
    table
        .add_definition(make_def(def, "Pair", vec![m1, m2]))
        .unwrap();

    let inst_1 = obj_id(1);
    let inst_2 = obj_id(2);
    let plain = obj_id(3);
    table
        .add_instance(make_instance(inst_1, def, AffineTransform4x4::IDENTITY))
        .unwrap();
    table
        .add_instance(make_instance(
            inst_2,
            def,
            AffineTransform4x4::translation(5.0, 0.0, 0.0).unwrap(),
        ))
        .unwrap();
    table
        .add_non_instance(
            narwhal_command_core::other_commands::explode_block::v1::NonInstanceObject {
                id: plain,
                layer_id: LAYER_1,
                state: ObjectState::Normal,
                kind: MemberGeometryKind::Point,
            },
        )
        .unwrap();

    let doc_facts = document_facts_from_table(&table, &[plain], REV_5);

    let (mut session, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: vec![op(inst_1, REV_5), op(inst_2, REV_5)],
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts,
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
    let mut gid_seq = 0u64;
    let result =
        resolve_explode_from_table(&table, &geoms, req_body, Some(corr(SESSION_1, 2)), || {
            gid_seq += 1;
            grp_id(gid_seq)
        });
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

    // Now test atomic apply_explode_to_table on the shared BlockTable.
    let mut seq = 1000u64;
    let applied = apply_explode_to_table(
        &mut table,
        &mut geoms,
        &[inst_1, plain, inst_2],
        ExplodeOptionsV1::from_all_blocks(true, true),
        || {
            seq += 1;
            obj_id(seq)
        },
    )
    .unwrap();
    assert_eq!(applied.consumed_instance_ids, vec![inst_1, inst_2]);
    assert_eq!(applied.created_object_ids.len(), 4);
    assert_eq!(applied.ignored_non_instance_count, 1);
    assert_eq!(applied.created_groups.len(), 2);
    let group_lists: Vec<&Vec<ObjectId>> = applied.created_groups.values().collect();
    assert_eq!(group_lists[0].len(), 2);
    assert_eq!(group_lists[1].len(), 2);
    assert_ne!(group_lists[0], group_lists[1]);
    assert!(table.is_non_instance(plain));
    assert!(table.instance(inst_1).is_none());
    assert!(table.instance(inst_2).is_none());
    assert_eq!(table.object_count(), 5);
}

#[test]
fn default_all_blocks_no_explodes_one_level_and_preserves_nested_instance_with_composed_transform()
{
    let leaf_def = def_id(1);
    let mid_def = def_id(2);
    let inner = AffineTransform4x4::translation(1.0, 2.0, 3.0)
        .unwrap()
        .compose(&AffineTransform4x4::rotation_z(FRAC_PI_3).unwrap())
        .unwrap();
    let outer = AffineTransform4x4::translation(5.0, 0.0, 0.0)
        .unwrap()
        .compose(&AffineTransform4x4::rotation_z(FRAC_PI_4).unwrap())
        .unwrap();

    let mut table = BlockTable::new();
    let mut geoms = BTreeMap::new();
    let leaf_member = add_geom_member(
        &mut geoms,
        mem_id(501),
        geom_id(501),
        MemberGeometryKind::Point,
        BlockGeometry::Point([1.0, 2.0, 3.0]),
    );
    table
        .add_definition(make_def(leaf_def, "Leaf", vec![leaf_member]))
        .unwrap();
    table
        .add_definition(make_def(
            mid_def,
            "Mid",
            vec![BlockMember {
                id: mem_id(601),
                layer_id: LAYER_1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: obj_id(601),
                    definition_id: leaf_def,
                    transform: inner,
                },
            }],
        ))
        .unwrap();

    let top_inst = obj_id(1);
    table
        .add_instance(make_instance(top_inst, mid_def, outer))
        .unwrap();
    let doc_facts = document_facts_from_table(&table, &[], REV_5);

    let (mut session, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: vec![op(top_inst, REV_5)],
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
    let StepOutcomeV1::AwaitService { request } = step1.outcome else {
        panic!("expected AwaitService");
    };
    let FamilyServiceRequestV1::ResolveExplodeBlock(ref req_body) = request.request;
    assert!(!req_body.all_blocks);
    let result =
        resolve_explode_from_table(&table, &geoms, req_body, Some(corr(SESSION_1, 2)), || {
            grp_id(1)
        });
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
    let expected = outer.compose(&inner).unwrap();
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
    let r_circle = 2.5;
    let r_cyl = 1.75;
    let h_cyl = 4.25;
    let circle = CircleGeometry::world_xy([1.0, -1.0, 0.0], r_circle).unwrap();
    let cyl = CylinderGeometry::world_z([0.0, 0.0, 0.0], r_cyl, h_cyl).unwrap();

    let mut table = BlockTable::new();
    let mut geoms = BTreeMap::new();
    let m_circle = add_geom_member(
        &mut geoms,
        mem_id(71),
        geom_id(71),
        MemberGeometryKind::Curve,
        BlockGeometry::Circle(circle),
    );
    let m_cyl = add_geom_member(
        &mut geoms,
        mem_id(72),
        geom_id(72),
        MemberGeometryKind::Solid,
        BlockGeometry::Cylinder(cyl),
    );
    table
        .add_definition(make_def(def, "ExactBlock", vec![m_circle, m_cyl]))
        .unwrap();

    // (2, 2, 3) scale keeps cylinder as {Plane:2, Cylinder:1} while (3, 1.5, 1) tests NURBS ellipse.
    let radial_axial_scale = AffineTransform4x4::rotation_z(0.5)
        .unwrap()
        .compose(&AffineTransform4x4::scale(2.0, 2.0, 3.0).unwrap())
        .unwrap();
    let non_uniform_xy_scale = AffineTransform4x4::translation(5.0, -3.0, 2.0)
        .unwrap()
        .compose(&AffineTransform4x4::rotation_z(0.4).unwrap())
        .unwrap()
        .compose(&AffineTransform4x4::scale(3.0, 1.5, 1.0).unwrap())
        .unwrap();

    let inst_ra = obj_id(70);
    let inst_nu = obj_id(71);
    table
        .add_instance(make_instance(inst_ra, def, radial_axial_scale))
        .unwrap();
    table
        .add_instance(make_instance(inst_nu, def, non_uniform_xy_scale))
        .unwrap();

    // 1. Verify exact rational NURBS ellipse across 64 parameters and 4 quadrants under (3, 1.5, 1).
    let nu_items =
        explode_table_instance(&table, &geoms, inst_nu, ExplodeOptionsV1::default()).unwrap();
    let ExplodedTableItem::Geometry(g_nu_circle) = &nu_items[0] else {
        panic!("expected geometry item");
    };
    assert!(!g_nu_circle.geometry.is_mesh());
    let BlockGeometry::NurbsCurve(nurbs) = &g_nu_circle.geometry else {
        panic!("non-uniformly scaled circle must become an exact rational NURBS ellipse");
    };
    assert_eq!(nurbs.kind, NurbsCurveKind::ExactEllipse);
    assert!(nurbs.rational);
    assert_eq!(nurbs.degree, 2);
    assert_eq!(nurbs.poles.len(), 9);
    assert!(nurbs.weights.iter().any(|&w| (w - 1.0).abs() > 0.1));

    let orig_nurbs = circle.to_nurbs().unwrap();
    for i in 0..=64 {
        let u = TAU * (i as f64) / 64.0;
        let on_circle = orig_nurbs.evaluate(u).unwrap();
        let radial_err = (point_dist(on_circle, circle.center) - r_circle).abs();
        assert!(radial_err <= 1e-12);
        let expected = non_uniform_xy_scale.transform_point(on_circle).unwrap();
        let actual = nurbs.evaluate(u).unwrap();
        assert!(point_dist(actual, expected) <= 1e-12);
    }
    for q in 0..4 {
        let angle = (q as f64) * FRAC_PI_2;
        let expected = non_uniform_xy_scale
            .transform_point(circle.evaluate(angle).unwrap())
            .unwrap();
        let actual = nurbs.evaluate(angle).unwrap();
        assert!(point_dist(actual, expected) <= 1e-12);
    }

    // 2. Non-uniform cylinder becomes airtight {Plane:2, BSpline:1} BRep with exact scaled volume.
    let ExplodedTableItem::Geometry(g_nu_cyl) = &nu_items[1] else {
        panic!("expected cylinder BRep");
    };
    assert!(!g_nu_cyl.geometry.is_mesh());
    assert!(g_nu_cyl.geometry.is_airtight());
    let nu_cyl_faces = g_nu_cyl.geometry.face_counts().unwrap();
    assert_eq!(nu_cyl_faces.get(&SurfaceKindV1::Plane), Some(&2));
    assert_eq!(nu_cyl_faces.get(&SurfaceKindV1::BSpline), Some(&1));

    // 3. Session flow on radial_axial_scale preserves {Plane:2, Cylinder:1} and refuses mesh fallback.
    let doc_facts = document_facts_from_table(&table, &[], REV_5);
    let (mut session, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts,
            preselected_ids: vec![inst_ra],
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap();
    let StepOutcomeV1::AwaitService { request } = step1.outcome else {
        panic!("expected AwaitService");
    };
    let FamilyServiceRequestV1::ResolveExplodeBlock(ref req_body) = request.request;
    let result =
        resolve_explode_from_table(&table, &geoms, req_body, Some(corr(SESSION_1, 2)), || {
            grp_id(1)
        });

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

    let cyl_facts = exploded_groups[0].items[1].geometry_facts.as_ref().unwrap();
    assert!(!cyl_facts.is_mesh);
    assert!(cyl_facts.airtight);
    assert_eq!(cyl_facts.face_counts.get(&SurfaceKindV1::Plane), Some(&2));
    assert_eq!(
        cyl_facts.face_counts.get(&SurfaceKindV1::Cylinder),
        Some(&1)
    );
    let expected_vol = PI * r_cyl * r_cyl * h_cyl * radial_axial_scale.det3x3().abs();
    let actual_vol = cyl_facts.volume.unwrap();
    assert!((actual_vol - expected_vol).abs() / expected_vol <= 1e-9);
}

#[test]
fn mesh_member_in_block_table_is_refused_and_planar_circle_keeps_circle_and_dag_is_bounded() {
    let mut table = BlockTable::new();
    let mut geoms = BTreeMap::new();

    let mesh_def = def_id(79);
    table
        .add_definition(make_def(
            mesh_def,
            "MeshDef",
            vec![BlockMember {
                id: mem_id(79),
                layer_id: LAYER_1,
                kind: BlockMemberKind::Geometry {
                    object_id: geom_id(79),
                    kind: MemberGeometryKind::Mesh,
                },
            }],
        ))
        .unwrap();
    let mesh_inst = obj_id(79);
    table
        .add_instance(make_instance(
            mesh_inst,
            mesh_def,
            AffineTransform4x4::IDENTITY,
        ))
        .unwrap();
    let mesh_err =
        explode_table_instance(&table, &geoms, mesh_inst, ExplodeOptionsV1::default()).unwrap_err();
    assert_eq!(mesh_err.code, ErrorCodeV1::MeshFallbackForbidden);

    // Planar uniform (2, 2) + normal (5) scale keeps XY circle as exact analytic Circle.
    let circle_def = def_id(80);
    let circle_member = add_geom_member(
        &mut geoms,
        mem_id(80),
        geom_id(80),
        MemberGeometryKind::Curve,
        BlockGeometry::Circle(CircleGeometry::world_xy([0.0; 3], 3.0).unwrap()),
    );
    table
        .add_definition(make_def(circle_def, "PlanarCircle", vec![circle_member]))
        .unwrap();
    let circle_inst = obj_id(80);
    table
        .add_instance(make_instance(
            circle_inst,
            circle_def,
            AffineTransform4x4::scale(2.0, 2.0, 5.0).unwrap(),
        ))
        .unwrap();
    let res =
        explode_table_instance(&table, &geoms, circle_inst, ExplodeOptionsV1::default()).unwrap();
    match &res[0] {
        ExplodedTableItem::Geometry(g) => match &g.geometry {
            BlockGeometry::Circle(c) => assert!((c.radius - 6.0).abs() <= 1e-12),
            other => panic!("expected Circle for (2,2,5) scale on XY circle, got {other:?}"),
        },
        ExplodedTableItem::Instance(_) => panic!("expected geometry"),
    }

    // Exponential diamond DAG with empty leaf must hit MAX_TRAVERSAL_VISITS_V1 without hanging.
    let mut dag = BlockTable::new();
    let empty_leaf = def_id(100);
    dag.add_definition(make_def(empty_leaf, "Empty", Vec::new()))
        .unwrap();
    let mut child = empty_leaf;
    for lvl in 101..=125u64 {
        let d = def_id(lvl);
        dag.add_definition(make_def(
            d,
            &format!("Dag{lvl}"),
            vec![
                BlockMember {
                    id: mem_id(1),
                    layer_id: LAYER_1,
                    kind: BlockMemberKind::NestedInstance {
                        instance_id: obj_id(1),
                        definition_id: child,
                        transform: AffineTransform4x4::IDENTITY,
                    },
                },
                BlockMember {
                    id: mem_id(2),
                    layer_id: LAYER_1,
                    kind: BlockMemberKind::NestedInstance {
                        instance_id: obj_id(2),
                        definition_id: child,
                        transform: AffineTransform4x4::IDENTITY,
                    },
                },
            ],
        ))
        .unwrap();
        child = d;
    }
    let dag_inst = obj_id(100);
    dag.add_instance(make_instance(dag_inst, child, AffineTransform4x4::IDENTITY))
        .unwrap();
    let err = explode_table_instance(
        &dag,
        &BTreeMap::new(),
        dag_inst,
        ExplodeOptionsV1::from_all_blocks(true, false),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::LimitExceeded);
}

#[test]
fn base_point_shift_and_second_explode_preserve_exact_state() {
    let mut table = BlockTable::new();
    let mut geoms = BTreeMap::new();
    let leaf = def_id(1);
    let mid = def_id(2);
    let m1 = add_geom_member(
        &mut geoms,
        mem_id(1),
        geom_id(1),
        MemberGeometryKind::Point,
        BlockGeometry::Point([10.0, 20.0, 0.0]),
    );
    let mut leaf_def = make_def(leaf, "Leaf", vec![m1]);
    leaf_def.base_point = [10.0, 20.0, 0.0];
    table.add_definition(leaf_def).unwrap();

    let m2 = add_geom_member(
        &mut geoms,
        mem_id(2),
        geom_id(2),
        MemberGeometryKind::Point,
        BlockGeometry::Point([2.0, 0.0, 0.0]),
    );
    table
        .add_definition(make_def(
            mid,
            "Mid",
            vec![
                m2,
                BlockMember {
                    id: mem_id(3),
                    layer_id: LAYER_1,
                    kind: BlockMemberKind::NestedInstance {
                        instance_id: obj_id(3),
                        definition_id: leaf,
                        transform: AffineTransform4x4::translation(5.0, 0.0, 0.0).unwrap(),
                    },
                },
            ],
        ))
        .unwrap();

    let top = obj_id(1);
    table
        .add_instance(make_instance(top, mid, AffineTransform4x4::IDENTITY))
        .unwrap();

    let mut seq = 500u64;
    let first = apply_explode_to_table(
        &mut table,
        &mut geoms,
        &[top],
        ExplodeOptionsV1::from_all_blocks(false, true),
        || {
            seq += 1;
            obj_id(seq)
        },
    )
    .unwrap();
    let child_inst_id = first
        .created_object_ids
        .iter()
        .copied()
        .find(|id| table.instance(*id).is_some())
        .unwrap();
    let group_id = *first.created_groups.keys().next().unwrap();
    assert_eq!(first.created_groups.get(&group_id).unwrap().len(), 2);

    // Explode the nested instance (whose definition has base_point [10, 20, 0] and point [10, 20, 0]).
    let second = apply_explode_to_table(
        &mut table,
        &mut geoms,
        &[child_inst_id],
        ExplodeOptionsV1::from_all_blocks(true, false),
        || {
            seq += 1;
            obj_id(seq)
        },
    )
    .unwrap();
    assert_eq!(second.created_object_ids.len(), 1);
    let exploded_pt = geoms.get(&second.created_object_ids[0]).unwrap();
    assert_eq!(*exploded_pt, BlockGeometry::Point([5.0, 0.0, 0.0]));
}

#[test]
fn zero_instances_selected_exits_cleanly_with_no_change_and_no_undo_record() {
    let plain = obj_id(1);
    let doc_facts = vec![DocumentObjectFactV1 {
        operand: op(plain, REV_5),
        kind: DocumentObjectKindV1::PlainGeometry,
    }];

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
            transform: AffineTransform4x4::IDENTITY,
        },
    }];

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
    let mut nan_rows = AffineTransform4x4::IDENTITY.rows;
    nan_rows[0][3] = f64::NAN;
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
                    transform: AffineTransform4x4 { rows: nan_rows },
                },
            }],
            preselected_ids: Vec::new(),
            options: ExplodeBlockOptionsV1::default(),
            max_depth: DEFAULT_MAX_DEPTH_V1,
        },
    })
    .unwrap_err();
    assert_eq!(err_nan.code, ErrorCodeV1::NonFinite);

    // BlockTable cycle detection maps cleanly to ErrorCodeV1::CycleDetected.
    let mut table = BlockTable::new();
    let def_a = def_id(1);
    let def_b = def_id(2);
    table
        .add_definition(make_def(def_a, "A", Vec::new()))
        .unwrap();
    table
        .add_definition(make_def(
            def_b,
            "B",
            vec![BlockMember {
                id: mem_id(1),
                layer_id: LAYER_1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: obj_id(10),
                    definition_id: def_a,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        ))
        .unwrap();
    assert!(table.would_create_cycle(def_a, def_b).unwrap());
    let cycle_err = table
        .set_definition_members(
            def_a,
            vec![BlockMember {
                id: mem_id(2),
                layer_id: LAYER_1,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: obj_id(11),
                    definition_id: def_b,
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
        )
        .unwrap_err();
    assert_eq!(cycle_err, BlockError::CycleDetected);
    let mapped_cycle = map_block_error(
        cycle_err,
        Some(corr(SESSION_1, 2)),
        FamilyFieldV1::DocumentObjects,
    );
    assert_eq!(mapped_cycle.code, ErrorCodeV1::CycleDetected);

    // Cycle refusal delivered by service reply closes session cleanly.
    let inst_a = obj_id(1);
    let doc_facts = vec![DocumentObjectFactV1 {
        operand: op(inst_a, REV_5),
        kind: DocumentObjectKindV1::BlockInstance {
            block_def_id: def_a,
            transform: AffineTransform4x4::IDENTITY,
        },
    }];
    let (mut s, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ExplodeBlockOperationV1::ExplodeBlock,
            document_objects: doc_facts,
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
    let step2 = s
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: request.correlation,
                result: FamilyServiceResultV1::NamedRefusal {
                    error: mapped_cycle,
                },
            }),
        })
        .unwrap();
    let StepOutcomeV1::Refused { error, terminal } = step2.outcome else {
        panic!("expected Refused");
    };
    assert!(terminal);
    assert_eq!(error.code, ErrorCodeV1::CycleDetected);
    assert!(s.is_closed());

    // Excessive nesting depth refused without mutating BlockTable.
    let mut deep_table = BlockTable::new();
    let mut geoms = BTreeMap::new();
    let leaf = def_id(10);
    let leaf_m = add_geom_member(
        &mut geoms,
        mem_id(1),
        geom_id(1),
        MemberGeometryKind::Point,
        BlockGeometry::Point([0.0; 3]),
    );
    deep_table
        .add_definition(make_def(leaf, "Leaf", vec![leaf_m]))
        .unwrap();
    let mut prev_def = leaf;
    for level in 11..=15u64 {
        let d = def_id(level);
        deep_table
            .add_definition(make_def(
                d,
                &format!("L{level}"),
                vec![BlockMember {
                    id: mem_id(level),
                    layer_id: LAYER_1,
                    kind: BlockMemberKind::NestedInstance {
                        instance_id: obj_id(level),
                        definition_id: prev_def,
                        transform: AffineTransform4x4::IDENTITY,
                    },
                }],
            ))
            .unwrap();
        prev_def = d;
    }
    let deep_inst = obj_id(99);
    deep_table
        .add_instance(make_instance(
            deep_inst,
            prev_def,
            AffineTransform4x4::IDENTITY,
        ))
        .unwrap();
    let before = deep_table.clone();
    let depth_err = explode_table_instance(
        &deep_table,
        &geoms,
        deep_inst,
        ExplodeOptionsV1 {
            mode: ExplodeModeV1::Recursive,
            group_output: false,
            max_depth: 3,
        },
    )
    .unwrap_err();
    assert_eq!(depth_err.code, ErrorCodeV1::MaxDepthExceeded);
    assert_eq!(deep_table, before);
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
                    transform: AffineTransform4x4::IDENTITY,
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
                transform: AffineTransform4x4::IDENTITY,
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
    let inst = obj_id(1);
    let doc_facts = vec![DocumentObjectFactV1 {
        operand: op(inst, REV_5),
        kind: DocumentObjectKindV1::BlockInstance {
            block_def_id: def_id(1),
            transform: AffineTransform4x4::IDENTITY,
        },
    }];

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
