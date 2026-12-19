// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_document_core::blocks::{
    BlockDefId, BlockDefinition, BlockError, BlockGeometry, BlockInstance, BlockMember, BlockTable,
    CircleGeometry, CylinderGeometry, DocumentObject, ExplodeMode, ExplodeOptions, ExplodedItem,
    NurbsCurveKind, ObjectId, SurfaceKind, Transform4x4,
};
use std::f64::consts::{FRAC_PI_3, FRAC_PI_4, PI, TAU};

fn id_from_u32(n: u32) -> [u8; 16] {
    let mut out = [0u8; 16];
    let bytes = n.to_be_bytes();
    out[12] = bytes[0];
    out[13] = bytes[1];
    out[14] = bytes[2];
    out[15] = bytes[3];
    out
}

fn def_id(n: u32) -> BlockDefId {
    let mut out = id_from_u32(n);
    out[0] = 0xD0;
    out
}

fn obj_id(n: u32) -> ObjectId {
    let mut out = id_from_u32(n);
    out[0] = 0xA0;
    out
}

fn mem_id(n: u32) -> ObjectId {
    let mut out = id_from_u32(n);
    out[0] = 0xB0;
    out
}

fn point_dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[test]
fn two_level_nest_rotated_outer_composes_outer_times_inner_to_1e12() {
    let mut table = BlockTable::new();

    // Leaf block definition with two geometry members (a line and a point).
    let leaf_def_id = def_id(1);
    let leaf_line_id = mem_id(10);
    let leaf_pt_id = mem_id(11);
    table
        .define_block(BlockDefinition {
            id: leaf_def_id,
            name: "LeafBlock".to_string(),
            base_point: [0.0, 0.0, 0.0],
            members: vec![
                BlockMember::Geometry {
                    id: leaf_line_id,
                    geometry: BlockGeometry::Line {
                        start: [1.0, 0.0, 0.0],
                        end: [2.0, 1.0, 0.5],
                    },
                    layer_id: None,
                    name: Some("leaf-line".to_string()),
                },
                BlockMember::Geometry {
                    id: leaf_pt_id,
                    geometry: BlockGeometry::Point([0.5, -1.5, 2.0]),
                    layer_id: None,
                    name: Some("leaf-pt".to_string()),
                },
            ],
        })
        .unwrap();

    // Middle block definition containing two rotated/translated instances of LeafBlock (4 leaf members total).
    let inner_xform_a = Transform4x4::translation(3.0, -2.0, 1.0)
        .unwrap()
        .compose(&Transform4x4::rotation_z(FRAC_PI_3).unwrap())
        .unwrap();
    let inner_xform_b = Transform4x4::translation(-1.0, 4.0, 0.5)
        .unwrap()
        .compose(&Transform4x4::scale(2.0, 2.0, 2.0).unwrap())
        .unwrap();

    let mid_def_id = def_id(2);
    table
        .define_block(BlockDefinition {
            id: mid_def_id,
            name: "MidBlock".to_string(),
            base_point: [0.0, 0.0, 0.0],
            members: vec![
                BlockMember::Instance {
                    id: mem_id(20),
                    block_def_id: leaf_def_id,
                    transform: inner_xform_a,
                    layer_id: None,
                    name: None,
                },
                BlockMember::Instance {
                    id: mem_id(21),
                    block_def_id: leaf_def_id,
                    transform: inner_xform_b,
                    layer_id: None,
                    name: None,
                },
            ],
        })
        .unwrap();

    // Outer placed instance rotated about X and Z and translated.
    let outer_xform = Transform4x4::translation(10.0, 20.0, -5.0)
        .unwrap()
        .compose(&Transform4x4::rotation_z(FRAC_PI_4).unwrap())
        .unwrap()
        .compose(&Transform4x4::rotation_x(0.35).unwrap())
        .unwrap();
    let top_inst_id = obj_id(100);
    table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: top_inst_id,
            block_def_id: mid_def_id,
            transform: outer_xform,
            layer_id: None,
            name: Some("TopInst".to_string()),
        }))
        .unwrap();

    let expected_a = outer_xform.compose(&inner_xform_a).unwrap();
    let expected_b = outer_xform.compose(&inner_xform_b).unwrap();

    let result = table
        .explode_block(
            top_inst_id,
            ExplodeOptions {
                mode: ExplodeMode::Recursive,
                group_output: false,
                ..ExplodeOptions::default()
            },
        )
        .unwrap();

    // Two inner instances x 2 leaf members each = 4 leaf outputs.
    assert_eq!(result.items.len(), 4);

    let expected_transforms = [&expected_a, &expected_a, &expected_b, &expected_b];
    for (item, expected_xform) in result.items.iter().zip(expected_transforms.iter()) {
        match item {
            ExplodedItem::Geometry(g) => {
                assert!(!g.geometry.is_mesh());
                let diff = g.applied_transform.max_abs_diff(expected_xform);
                assert!(
                    diff <= 1e-12,
                    "composed transform differed from outer * inner by {diff}"
                );
            }
            ExplodedItem::Instance(_) => panic!("recursive explode must emit only leaf objects"),
        }
    }

    // Check transformed coordinates of first line and fourth point against outer * inner * p.
    if let ExplodedItem::Geometry(g0) = &result.items[0] {
        let BlockGeometry::Line { start, end } = g0.geometry else {
            panic!("expected line");
        };
        assert!(point_dist(start, expected_a.transform_point([1.0, 0.0, 0.0]).unwrap()) <= 1e-12);
        assert!(point_dist(end, expected_a.transform_point([2.0, 1.0, 0.5]).unwrap()) <= 1e-12);
    }
    if let ExplodedItem::Geometry(g3) = &result.items[3] {
        let BlockGeometry::Point(p) = g3.geometry else {
            panic!("expected point");
        };
        assert!(point_dist(p, expected_b.transform_point([0.5, -1.5, 2.0]).unwrap()) <= 1e-12);
    }
}

#[test]
fn one_level_explode_preserves_nested_instance_with_composed_transform() {
    let mut table = BlockTable::new();
    let leaf_def = def_id(1);
    let mid_def = def_id(2);
    table
        .define_block(BlockDefinition {
            id: leaf_def,
            name: "Leaf".to_string(),
            base_point: [0.0; 3],
            members: vec![BlockMember::Geometry {
                id: mem_id(1),
                geometry: BlockGeometry::Point([1.0, 2.0, 3.0]),
                layer_id: None,
                name: None,
            }],
        })
        .unwrap();

    let inner = Transform4x4::translation(0.0, 5.0, 0.0).unwrap();
    let outer = Transform4x4::rotation_z(FRAC_PI_4).unwrap();
    table
        .define_block(BlockDefinition {
            id: mid_def,
            name: "Mid".to_string(),
            base_point: [0.0; 3],
            members: vec![BlockMember::Instance {
                id: mem_id(2),
                block_def_id: leaf_def,
                transform: inner,
                layer_id: None,
                name: None,
            }],
        })
        .unwrap();
    let inst_id = obj_id(1);
    table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: inst_id,
            block_def_id: mid_def,
            transform: outer,
            layer_id: None,
            name: None,
        }))
        .unwrap();

    let res = table
        .explode_block(
            inst_id,
            ExplodeOptions {
                mode: ExplodeMode::OneLevel,
                ..ExplodeOptions::default()
            },
        )
        .unwrap();
    assert_eq!(res.items.len(), 1);
    match &res.items[0] {
        ExplodedItem::Instance(sub) => {
            let expected = outer.compose(&inner).unwrap();
            assert!(sub.transform.max_abs_diff(&expected) <= 1e-12);
        }
        ExplodedItem::Geometry(_) => panic!("expected nested instance on OneLevel"),
    }
}

#[test]
fn group_output_yes_creates_one_distinct_group_per_selected_instance() {
    let mut table = BlockTable::new();
    let block_def = def_id(1);
    table
        .define_block(BlockDefinition {
            id: block_def,
            name: "Pair".to_string(),
            base_point: [0.0; 3],
            members: vec![
                BlockMember::Geometry {
                    id: mem_id(1),
                    geometry: BlockGeometry::Point([0.0, 0.0, 0.0]),
                    layer_id: None,
                    name: None,
                },
                BlockMember::Geometry {
                    id: mem_id(2),
                    geometry: BlockGeometry::Point([1.0, 0.0, 0.0]),
                    layer_id: None,
                    name: None,
                },
            ],
        })
        .unwrap();

    let inst_a = obj_id(1);
    let inst_b = obj_id(2);
    let plain = obj_id(3);
    table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: inst_a,
            block_def_id: block_def,
            transform: Transform4x4::translation(0.0, 0.0, 0.0).unwrap(),
            layer_id: None,
            name: None,
        }))
        .unwrap();
    table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: inst_b,
            block_def_id: block_def,
            transform: Transform4x4::translation(10.0, 0.0, 0.0).unwrap(),
            layer_id: None,
            name: None,
        }))
        .unwrap();
    table
        .insert_object(DocumentObject::Geometry {
            id: plain,
            geometry: BlockGeometry::Point([99.0, 0.0, 0.0]),
            layer_id: None,
            name: None,
        })
        .unwrap();

    let mut next_num = 1000u32;
    let applied = table
        .apply_explode(
            &[inst_a, plain, inst_b],
            ExplodeOptions {
                mode: ExplodeMode::Recursive,
                group_output: true,
                ..ExplodeOptions::default()
            },
            || {
                next_num += 1;
                obj_id(next_num)
            },
        )
        .unwrap();

    assert_eq!(applied.consumed_instance_ids, vec![inst_a, inst_b]);
    assert_eq!(applied.created_object_ids.len(), 4);
    assert_eq!(applied.ignored_non_instance_count, 1);
    assert_eq!(applied.created_groups.len(), 2);

    let group_lists: Vec<&Vec<ObjectId>> = applied.created_groups.values().collect();
    assert_eq!(group_lists[0].len(), 2);
    assert_eq!(group_lists[1].len(), 2);
    assert_ne!(group_lists[0], group_lists[1]);

    // Plain object survived, instances consumed, 4 new geometry objects + 1 plain = 5 objects.
    assert!(table.object(&plain).is_some());
    assert!(table.object(&inst_a).is_none());
    assert!(table.object(&inst_b).is_none());
    assert_eq!(table.object_count(), 5);
    assert_eq!(table.groups().len(), 2);
}

#[test]
fn non_uniform_scale_on_circle_produces_exact_rational_nurbs_ellipse_never_mesh() {
    let mut table = BlockTable::new();
    let circle_def = def_id(10);
    let r = 2.5;
    let circle = CircleGeometry::world_xy([1.0, -1.0, 0.0], r).unwrap();
    table
        .define_block(BlockDefinition {
            id: circle_def,
            name: "CircleBlock".to_string(),
            base_point: [0.0; 3],
            members: vec![BlockMember::Geometry {
                id: mem_id(1),
                geometry: BlockGeometry::Circle(circle),
                layer_id: None,
                name: None,
            }],
        })
        .unwrap();

    let non_uniform = Transform4x4::translation(5.0, -3.0, 2.0)
        .unwrap()
        .compose(&Transform4x4::rotation_z(0.4).unwrap())
        .unwrap()
        .compose(&Transform4x4::scale(3.0, 1.5, 1.0).unwrap())
        .unwrap();
    let inst_id = obj_id(10);
    table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: inst_id,
            block_def_id: circle_def,
            transform: non_uniform,
            layer_id: None,
            name: None,
        }))
        .unwrap();

    let res = table
        .explode_block(inst_id, ExplodeOptions::default())
        .unwrap();
    assert_eq!(res.items.len(), 1);

    let ExplodedItem::Geometry(g) = &res.items[0] else {
        panic!("expected geometry item");
    };
    assert!(!g.geometry.is_mesh());

    let BlockGeometry::NurbsCurve(nurbs) = &g.geometry else {
        panic!("non-uniformly scaled circle must become an exact rational NURBS ellipse");
    };
    assert_eq!(nurbs.kind, NurbsCurveKind::ExactEllipse);
    assert!(nurbs.rational);
    assert_eq!(nurbs.degree, 2);
    assert_eq!(nurbs.poles.len(), 9);
    assert!(nurbs.weights.iter().any(|&w| (w - 1.0).abs() > 0.1));

    // Verify exactness across 64 parameters around the full domain [0, TAU]:
    // 1) The underlying rational NURBS evaluates strictly on the exact circle (|p - c| == r)
    //    and crosses all 4 quadrants at multiples of PI/2.
    // 2) The transformed rational NURBS evaluates to non_uniform * orig_nurbs(u) to 1e-12.
    let orig_nurbs = circle.to_nurbs().unwrap();
    for i in 0..=64 {
        let u = TAU * (i as f64) / 64.0;
        let on_circle = orig_nurbs.evaluate(u).unwrap();
        let radial_err = (point_dist(on_circle, circle.center) - r).abs();
        assert!(
            radial_err <= 1e-12,
            "rational NURBS circle deviated from radius {r} by {radial_err} at u={u}"
        );
        let expected = non_uniform.transform_point(on_circle).unwrap();
        let actual = nurbs.evaluate(u).unwrap();
        let err = point_dist(actual, expected);
        assert!(
            err <= 1e-12,
            "NURBS ellipse evaluation at u={u} deviated by {err}"
        );
    }
    // Check exact quadrant points against circle.evaluate(q * PI/2).
    for q in 0..4 {
        let angle = (q as f64) * std::f64::consts::FRAC_PI_2;
        let expected = non_uniform
            .transform_point(circle.evaluate(angle).unwrap())
            .unwrap();
        let actual = nurbs.evaluate(angle).unwrap();
        assert!(point_dist(actual, expected) <= 1e-12);
    }
}

#[test]
fn cylinder_member_preserves_plane2_cylinder1_airtight_topology_and_exact_volume() {
    let mut table = BlockTable::new();
    let cyl_def = def_id(20);
    let r = 1.75;
    let h = 4.25;
    let cyl = CylinderGeometry::world_z([0.0, 0.0, 0.0], r, h).unwrap();
    table
        .define_block(BlockDefinition {
            id: cyl_def,
            name: "CylBlock".to_string(),
            base_point: [0.0; 3],
            members: vec![BlockMember::Geometry {
                id: mem_id(1),
                geometry: BlockGeometry::Cylinder(cyl),
                layer_id: None,
                name: None,
            }],
        })
        .unwrap();

    // Test 1: rotated + uniformly scaled outer instance.
    let sim_xform = Transform4x4::translation(-4.0, 7.0, 1.5)
        .unwrap()
        .compose(&Transform4x4::rotation_y(0.6).unwrap())
        .unwrap()
        .compose(&Transform4x4::scale(2.5, 2.5, 2.5).unwrap())
        .unwrap();
    let inst_sim = obj_id(20);
    table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: inst_sim,
            block_def_id: cyl_def,
            transform: sim_xform,
            layer_id: None,
            name: None,
        }))
        .unwrap();

    // Test 2: radial-uniform + distinct axial scale (2.0, 2.0, 3.5) still preserves {PLANE:2, CYLINDER:1}.
    let radial_axial_xform = Transform4x4::rotation_z(0.5)
        .unwrap()
        .compose(&Transform4x4::scale(2.0, 2.0, 3.5).unwrap())
        .unwrap();
    let inst_ra = obj_id(21);
    table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: inst_ra,
            block_def_id: cyl_def,
            transform: radial_axial_xform,
            layer_id: None,
            name: None,
        }))
        .unwrap();

    for (inst, xform) in [(inst_sim, sim_xform), (inst_ra, radial_axial_xform)] {
        let res = table
            .explode_block(inst, ExplodeOptions::default())
            .unwrap();
        let ExplodedItem::Geometry(g) = &res.items[0] else {
            panic!("expected geometry");
        };
        assert!(!g.geometry.is_mesh());
        assert!(g.geometry.is_airtight());

        let counts = g.geometry.face_counts().unwrap();
        assert_eq!(counts.get(&SurfaceKind::Plane).copied(), Some(2));
        assert_eq!(counts.get(&SurfaceKind::Cylinder).copied(), Some(1));
        assert_eq!(counts.len(), 2);

        let det = xform.determinant().unwrap().abs();
        let expected_vol = PI * r * r * h * det;
        let actual_vol = g.geometry.volume().unwrap();
        let rel_err = (actual_vol - expected_vol).abs() / expected_vol;
        assert!(
            rel_err <= 1e-9,
            "volume relative error {rel_err} exceeded 1e-9"
        );
    }
}

#[test]
fn non_instances_are_ignored_and_counted_and_zero_instances_produces_noop() {
    let mut table = BlockTable::new();
    let plain_a = obj_id(1);
    let plain_b = obj_id(2);
    table
        .insert_object(DocumentObject::Geometry {
            id: plain_a,
            geometry: BlockGeometry::Point([1.0, 2.0, 3.0]),
            layer_id: None,
            name: None,
        })
        .unwrap();
    table
        .insert_object(DocumentObject::Geometry {
            id: plain_b,
            geometry: BlockGeometry::Line {
                start: [0.0; 3],
                end: [1.0, 0.0, 0.0],
            },
            layer_id: None,
            name: None,
        })
        .unwrap();

    let mut seq = 100u32;
    let before = table.clone();
    let applied = table
        .apply_explode(
            &[plain_a, plain_b, plain_a],
            ExplodeOptions::default(),
            || {
                seq += 1;
                obj_id(seq)
            },
        )
        .unwrap();

    assert!(applied.consumed_instance_ids.is_empty());
    assert!(applied.created_object_ids.is_empty());
    assert!(applied.created_groups.is_empty());
    assert_eq!(applied.ignored_non_instance_count, 2);
    assert_eq!(table, before);
}

#[test]
fn cycle_excessive_depth_and_non_finite_transforms_are_refused_without_mutation() {
    // 1. Cycle A -> B -> A
    let mut table = BlockTable::new();
    let def_a = def_id(1);
    let def_b = def_id(2);
    table
        .define_block(BlockDefinition {
            id: def_a,
            name: "A".to_string(),
            base_point: [0.0; 3],
            members: vec![BlockMember::Instance {
                id: mem_id(1),
                block_def_id: def_b,
                transform: Transform4x4::identity(),
                layer_id: None,
                name: None,
            }],
        })
        .unwrap();
    table
        .define_block(BlockDefinition {
            id: def_b,
            name: "B".to_string(),
            base_point: [0.0; 3],
            members: vec![BlockMember::Instance {
                id: mem_id(2),
                block_def_id: def_a,
                transform: Transform4x4::identity(),
                layer_id: None,
                name: None,
            }],
        })
        .unwrap();
    let inst_a = obj_id(1);
    table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: inst_a,
            block_def_id: def_a,
            transform: Transform4x4::identity(),
            layer_id: None,
            name: None,
        }))
        .unwrap();

    let snapshot = table.clone();
    let mut seq = 500u32;
    let err = table
        .apply_explode(&[inst_a], ExplodeOptions::default(), || {
            seq += 1;
            obj_id(seq)
        })
        .unwrap_err();
    assert!(matches!(err, BlockError::CycleDetected(_)));
    assert_eq!(table, snapshot);

    // 2. Excessive depth
    let mut deep_table = BlockTable::new();
    let leaf = def_id(10);
    deep_table
        .define_block(BlockDefinition {
            id: leaf,
            name: "Leaf".to_string(),
            base_point: [0.0; 3],
            members: vec![BlockMember::Geometry {
                id: mem_id(1),
                geometry: BlockGeometry::Point([0.0; 3]),
                layer_id: None,
                name: None,
            }],
        })
        .unwrap();
    let mut prev_def = leaf;
    for level in 11..=15u32 {
        let d = def_id(level);
        deep_table
            .define_block(BlockDefinition {
                id: d,
                name: format!("L{level}"),
                base_point: [0.0; 3],
                members: vec![BlockMember::Instance {
                    id: mem_id(level),
                    block_def_id: prev_def,
                    transform: Transform4x4::identity(),
                    layer_id: None,
                    name: None,
                }],
            })
            .unwrap();
        prev_def = d;
    }
    let deep_inst = obj_id(99);
    deep_table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: deep_inst,
            block_def_id: prev_def,
            transform: Transform4x4::identity(),
            layer_id: None,
            name: None,
        }))
        .unwrap();
    let depth_err = deep_table
        .explode_block(
            deep_inst,
            ExplodeOptions {
                mode: ExplodeMode::Recursive,
                group_output: false,
                max_depth: 3,
            },
        )
        .unwrap_err();
    assert!(matches!(depth_err, BlockError::MaxDepthExceeded { .. }));

    // 3. NaN / Inf / Singular transforms refused cleanly
    let mut nan_m = Transform4x4::identity().0;
    nan_m[3] = f64::NAN;
    assert!(matches!(
        Transform4x4::from_row_major(nan_m),
        Err(BlockError::NonFiniteValue(_))
    ));

    let mut inf_m = Transform4x4::identity().0;
    inf_m[7] = f64::INFINITY;
    assert!(matches!(
        Transform4x4::from_row_major(inf_m),
        Err(BlockError::NonFiniteValue(_))
    ));

    assert!(matches!(
        Transform4x4::scale(1.0, 0.0, 1.0),
        Err(BlockError::SingularTransform)
    ));
}

#[test]
fn circle_with_planar_uniform_and_normal_scale_stays_circle_and_dag_blowup_is_bounded() {
    let mut table = BlockTable::new();
    let circle_def = def_id(80);
    table
        .define_block(BlockDefinition {
            id: circle_def,
            name: "PlanarCircle".to_string(),
            base_point: [0.0; 3],
            members: vec![BlockMember::Geometry {
                id: mem_id(1),
                geometry: BlockGeometry::Circle(CircleGeometry::world_xy([0.0; 3], 3.0).unwrap()),
                layer_id: None,
                name: None,
            }],
        })
        .unwrap();
    let inst = obj_id(80);
    table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: inst,
            block_def_id: circle_def,
            transform: Transform4x4::scale(2.0, 2.0, 5.0).unwrap(),
            layer_id: None,
            name: None,
        }))
        .unwrap();
    let res = table
        .explode_block(inst, ExplodeOptions::default())
        .unwrap();
    match &res.items[0] {
        ExplodedItem::Geometry(g) => match &g.geometry {
            BlockGeometry::Circle(c) => assert!((c.radius - 6.0).abs() <= 1e-12),
            other => panic!("expected Circle for (2,2,5) scale on XY circle, got {other:?}"),
        },
        ExplodedItem::Instance(_) => panic!("expected geometry"),
    }

    // Exponential DAG with empty leaf must hit MAX_TRAVERSAL_VISITS without hanging.
    let mut dag = BlockTable::new();
    let empty_leaf = def_id(100);
    dag.define_block(BlockDefinition {
        id: empty_leaf,
        name: "Empty".to_string(),
        base_point: [0.0; 3],
        members: Vec::new(),
    })
    .unwrap();
    let mut child = empty_leaf;
    for lvl in 101..=125u32 {
        let d = def_id(lvl);
        dag.define_block(BlockDefinition {
            id: d,
            name: format!("Dag{lvl}"),
            base_point: [0.0; 3],
            members: vec![
                BlockMember::Instance {
                    id: mem_id(1),
                    block_def_id: child,
                    transform: Transform4x4::identity(),
                    layer_id: None,
                    name: None,
                },
                BlockMember::Instance {
                    id: mem_id(2),
                    block_def_id: child,
                    transform: Transform4x4::identity(),
                    layer_id: None,
                    name: None,
                },
            ],
        })
        .unwrap();
        child = d;
    }
    let dag_inst = obj_id(100);
    dag.insert_object(DocumentObject::Instance(BlockInstance {
        id: dag_inst,
        block_def_id: child,
        transform: Transform4x4::identity(),
        layer_id: None,
        name: None,
    }))
    .unwrap();
    let err = dag
        .explode_block(dag_inst, ExplodeOptions::default())
        .unwrap_err();
    assert!(matches!(err, BlockError::LimitExceeded(_)));
}

#[test]
fn second_explode_prunes_consumed_instance_from_existing_groups() {
    let mut table = BlockTable::new();
    let leaf = def_id(1);
    let mid = def_id(2);
    table
        .define_block(BlockDefinition {
            id: leaf,
            name: "Leaf".to_string(),
            base_point: [0.0; 3],
            members: vec![BlockMember::Geometry {
                id: mem_id(1),
                geometry: BlockGeometry::Point([1.0, 0.0, 0.0]),
                layer_id: None,
                name: None,
            }],
        })
        .unwrap();
    table
        .define_block(BlockDefinition {
            id: mid,
            name: "Mid".to_string(),
            base_point: [0.0; 3],
            members: vec![
                BlockMember::Geometry {
                    id: mem_id(2),
                    geometry: BlockGeometry::Point([2.0, 0.0, 0.0]),
                    layer_id: None,
                    name: None,
                },
                BlockMember::Instance {
                    id: mem_id(3),
                    block_def_id: leaf,
                    transform: Transform4x4::identity(),
                    layer_id: None,
                    name: None,
                },
            ],
        })
        .unwrap();
    let top = obj_id(1);
    table
        .insert_object(DocumentObject::Instance(BlockInstance {
            id: top,
            block_def_id: mid,
            transform: Transform4x4::identity(),
            layer_id: None,
            name: None,
        }))
        .unwrap();

    let mut seq = 500u32;
    let first = table
        .apply_explode(&[top], ExplodeOptions::from_all_blocks(false, true), || {
            seq += 1;
            obj_id(seq)
        })
        .unwrap();
    let child_inst_id = first
        .created_object_ids
        .iter()
        .copied()
        .find(|id| matches!(table.object(id), Some(DocumentObject::Instance(_))))
        .unwrap();
    let group_id = *first.created_groups.keys().next().unwrap();
    assert_eq!(table.groups().get(&group_id).unwrap().len(), 2);

    // Explode the nested instance that was placed into group_id.
    table
        .apply_explode(
            &[child_inst_id],
            ExplodeOptions::from_all_blocks(true, false),
            || {
                seq += 1;
                obj_id(seq)
            },
        )
        .unwrap();

    // Every member remaining in existing groups must resolve to a live object.
    for members in table.groups().values() {
        for member_id in members {
            assert!(table.object(member_id).is_some());
        }
    }
    assert_eq!(table.groups().get(&group_id).unwrap().len(), 1);
}
