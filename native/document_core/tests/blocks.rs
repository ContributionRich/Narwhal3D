// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_document_core::blocks::{
    BlockDocument, BlockError, ExactGeometry, Mat4, MemberContent, ModelObjectKind, SurfaceKind,
};
use std::collections::BTreeMap;

const TOL: f64 = 1e-12;

fn id(tag: u8, n: u8) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[0] = tag;
    bytes[15] = n;
    bytes
}

fn composed_xform(t: [f64; 3], rot_z: f64, rot_x: f64, s: [f64; 3]) -> Mat4 {
    let mt = Mat4::translation(t).expect("translation");
    let mrz = Mat4::rotation_z(rot_z).expect("rot z");
    let mrx = Mat4::rotation_x(rot_x).expect("rot x");
    let ms = Mat4::scaling(s).expect("scaling");
    mt.mul(&mrz)
        .expect("mul")
        .mul(&mrx)
        .expect("mul")
        .mul(&ms)
        .expect("mul")
}

fn assert_pts_approx(a: &[[f64; 3]], b: &[[f64; 3]], tol: f64) {
    assert_eq!(a.len(), b.len(), "point count mismatch");
    for (idx, (pa, pb)) in a.iter().zip(b.iter()).enumerate() {
        for axis in 0..3 {
            let diff = (pa[axis] - pb[axis]).abs();
            assert!(
                diff <= tol,
                "point {idx} axis {axis} diff {diff} > {tol} ({pa:?} vs {pb:?})"
            );
        }
    }
}

#[test]
fn edit_through_rotated_translated_scaled_instance_maps_by_inverse_and_updates_all_instances() {
    let mut doc = BlockDocument::new();
    let def_id = id(b'D', 1);
    let mem_box = id(b'M', 1);
    let mem_cyl = id(b'M', 2);
    let inst_a = id(b'I', 1);
    let inst_b = id(b'I', 2);
    let other_obj = id(b'O', 1);

    doc.add_definition(def_id, "FixtureBlock", false)
        .expect("add def");
    doc.add_definition_member(
        def_id,
        mem_box,
        "BaseBox",
        MemberContent::Geometry(
            ExactGeometry::axis_aligned_box([0.0, 0.0, 0.0], [2.0, 3.0, 4.0]).expect("box"),
        ),
    )
    .expect("add box member");
    doc.add_definition_member(
        def_id,
        mem_cyl,
        "PinCyl",
        MemberContent::Geometry(
            ExactGeometry::vertical_cylinder([1.0, 1.0, 0.0], 0.5, 2.0).expect("cyl"),
        ),
    )
    .expect("add cyl member");

    let xform_a = composed_xform([10.0, -5.0, 3.0], 0.7, -0.35, [2.0, 1.5, 0.75]);
    let xform_b = composed_xform([-4.0, 12.0, 1.0], -1.1, 0.4, [0.5, 2.0, 3.0]);

    doc.add_model_object(
        inst_a,
        "InstA",
        ModelObjectKind::Instance {
            definition_id: def_id,
            transform: xform_a,
        },
    )
    .expect("add inst A");
    doc.add_model_object(
        inst_b,
        "InstB",
        ModelObjectKind::Instance {
            definition_id: def_id,
            transform: xform_b,
        },
    )
    .expect("add inst B");
    doc.add_model_object(
        other_obj,
        "BackgroundCurve",
        ModelObjectKind::Geometry(ExactGeometry::Point([99.0, 0.0, 0.0])),
    )
    .expect("add other");

    let view = doc.begin_block_edit(inst_a).expect("begin block edit");
    assert_eq!(view.edited_instance_id, inst_a);
    assert_eq!(view.edited_definition_id, def_id);
    assert_eq!(view.world_members.len(), 2);
    // Every other model object is locked and dimmed during edit mode.
    assert!(doc.object(&inst_b).expect("inst B").locked);
    assert!(doc.object(&inst_b).expect("inst B").dimmed);
    assert!(doc.object(&other_obj).expect("other").locked);
    assert!(doc.object(&other_obj).expect("other").dimmed);
    assert!(!doc.object(&inst_a).expect("inst A").locked);
    assert!(!doc.object(&inst_a).expect("inst A").dimmed);

    // Edit both the box and the cylinder in world space.
    let edited_box_world =
        ExactGeometry::axis_aligned_box([11.0, -3.0, 4.0], [4.0, 5.0, 6.0]).expect("edited box");
    let edited_cyl_world =
        ExactGeometry::vertical_cylinder([12.0, -4.0, 3.5], 1.25, 3.5).expect("edited cyl");

    doc.edit_member(mem_box, edited_box_world.clone())
        .expect("edit box member");
    doc.edit_member(mem_cyl, edited_cyl_world.clone())
        .expect("edit cyl member");

    let summary = doc.save_block_edit().expect("save");
    assert_eq!(summary.undo_depth, 1);
    assert_eq!(summary.updated_instance_count, 2);

    // Lock and dim flags restored after Save.
    assert!(!doc.object(&inst_b).expect("inst B").locked);
    assert!(!doc.object(&inst_b).expect("inst B").dimmed);
    assert!(!doc.object(&other_obj).expect("other").locked);
    assert!(!doc.object(&other_obj).expect("other").dimmed);

    // Stored member MUST equal inverse(xform_a) * edited_world_geometry to 1e-12.
    let inv_a = xform_a.inverse().expect("inv A");
    let expected_stored_box = edited_box_world.transformed(&inv_a).expect("inv box");
    let expected_stored_cyl = edited_cyl_world.transformed(&inv_a).expect("inv cyl");

    let def = doc.definition(&def_id).expect("def");
    let stored_box = match &def.members.get(&mem_box).expect("box").content {
        MemberContent::Geometry(g) => g,
        _ => panic!("expected geometry"),
    };
    let stored_cyl = match &def.members.get(&mem_cyl).expect("cyl").content {
        MemberContent::Geometry(g) => g,
        _ => panic!("expected geometry"),
    };

    assert!(
        stored_box.approx_eq(&expected_stored_box, TOL),
        "stored box mismatch: {stored_box:?} vs {expected_stored_box:?}"
    );
    assert!(
        stored_cyl.approx_eq(&expected_stored_cyl, TOL),
        "stored cyl mismatch: {stored_cyl:?} vs {expected_stored_cyl:?}"
    );

    // Exact analytic surface checks: never tessellated!
    assert!(!stored_box.is_tessellated());
    assert!(!stored_cyl.is_tessellated());
    assert_eq!(
        stored_box.surface_counts(),
        BTreeMap::from([(SurfaceKind::Plane, 6)])
    );
    assert_eq!(
        stored_cyl.surface_counts(),
        BTreeMap::from([(SurfaceKind::Plane, 2), (SurfaceKind::Cylinder, 1)])
    );

    // Instance A resolves back to the exact edited world geometry, and Instance B updates!
    let world_a = doc
        .resolve_instance_world_geometry(&inst_a)
        .expect("world A");
    assert_pts_approx(
        &world_a[0].1.reference_points(),
        &edited_box_world.reference_points(),
        TOL,
    );
    assert_pts_approx(
        &world_a[1].1.reference_points(),
        &edited_cyl_world.reference_points(),
        TOL,
    );

    let world_b = doc
        .resolve_instance_world_geometry(&inst_b)
        .expect("world B");
    let expected_b_box = expected_stored_box.transformed(&xform_b).expect("b box");
    let expected_b_cyl = expected_stored_cyl.transformed(&xform_b).expect("b cyl");
    assert_pts_approx(
        &world_b[0].1.reference_points(),
        &expected_b_box.reference_points(),
        TOL,
    );
    assert_pts_approx(
        &world_b[1].1.reference_points(),
        &expected_b_cyl.reference_points(),
        TOL,
    );

    // Analytic surface types remain exact in world space too.
    assert_eq!(
        world_b[0].1.surface_counts(),
        BTreeMap::from([(SurfaceKind::Plane, 6)])
    );
    assert_eq!(
        world_b[1].1.surface_counts(),
        BTreeMap::from([(SurfaceKind::Plane, 2), (SurfaceKind::Cylinder, 1)])
    );

    // Single Undo reverts the entire BlockEdit in one step.
    assert_eq!(doc.undo_depth(), 1);
    assert!(doc.undo().expect("undo"));
    assert_eq!(doc.undo_depth(), 0);
    let reverted_a = doc
        .resolve_instance_world_geometry(&inst_a)
        .expect("reverted A");
    let orig_box = ExactGeometry::axis_aligned_box([0.0, 0.0, 0.0], [2.0, 3.0, 4.0])
        .expect("orig box")
        .transformed(&xform_a)
        .expect("orig box world");
    assert_pts_approx(
        &reverted_a[0].1.reference_points(),
        &orig_box.reference_points(),
        TOL,
    );
}

#[test]
fn remove_member_places_object_at_edited_instance_transform_and_drops_member_count() {
    let mut doc = BlockDocument::new();
    let def_id = id(b'D', 1);
    let mem1 = id(b'M', 1);
    let mem2 = id(b'M', 2);
    let inst1 = id(b'I', 1);
    let inst2 = id(b'I', 2);

    doc.add_definition(def_id, "Block", false).expect("def");
    let local_box = ExactGeometry::axis_aligned_box([1.0, 2.0, 3.0], [2.0, 2.0, 2.0]).expect("box");
    let local_cyl = ExactGeometry::vertical_cylinder([0.0, 0.0, 0.0], 1.0, 5.0).expect("cyl");
    doc.add_definition_member(
        def_id,
        mem1,
        "BoxMember",
        MemberContent::Geometry(local_box.clone()),
    )
    .expect("m1");
    doc.add_definition_member(
        def_id,
        mem2,
        "CylMember",
        MemberContent::Geometry(local_cyl),
    )
    .expect("m2");

    let xform1 = composed_xform([5.0, 6.0, 7.0], 0.5, 0.25, [2.0, 3.0, 1.5]);
    let xform2 = composed_xform([-5.0, 0.0, 0.0], 1.0, 0.0, [1.0, 1.0, 1.0]);
    doc.add_model_object(
        inst1,
        "Inst1",
        ModelObjectKind::Instance {
            definition_id: def_id,
            transform: xform1,
        },
    )
    .expect("i1");
    doc.add_model_object(
        inst2,
        "Inst2",
        ModelObjectKind::Instance {
            definition_id: def_id,
            transform: xform2,
        },
    )
    .expect("i2");

    doc.begin_block_edit(inst1).expect("begin");
    let removed_obj_id = doc.remove_member(mem1).expect("remove");
    doc.save_block_edit().expect("save");

    assert_eq!(doc.definition(&def_id).expect("def").members.len(), 1);
    let model_obj = doc.object(&removed_obj_id).expect("removed model object");
    let expected_world = local_box.transformed(&xform1).expect("expected world");
    match &model_obj.kind {
        ModelObjectKind::Geometry(g) => {
            assert!(g.approx_eq(&expected_world, TOL));
            assert_eq!(
                g.surface_counts(),
                BTreeMap::from([(SurfaceKind::Plane, 6)])
            );
            assert!(!g.is_tessellated());
        }
        _ => panic!("expected geometry model object"),
    }

    // Both instances now resolve only the remaining cylinder member.
    assert_eq!(
        doc.resolve_instance_world_geometry(&inst1)
            .expect("w1")
            .len(),
        1
    );
    assert_eq!(
        doc.resolve_instance_world_geometry(&inst2)
            .expect("w2")
            .len(),
        1
    );
}

#[test]
fn base_point_change_keeps_every_instance_world_geometry_fixed_to_1e_12() {
    let mut doc = BlockDocument::new();
    let def_id = id(b'D', 1);
    let outer_def_id = id(b'D', 2);
    let mem_box = id(b'M', 1);
    let mem_cyl = id(b'M', 2);
    let mem_nested = id(b'M', 3);
    let inst1 = id(b'I', 1);
    let inst2 = id(b'I', 2);
    let inst3 = id(b'I', 3);
    let outer_inst = id(b'I', 4);

    doc.add_definition(def_id, "Inner", false).expect("inner");
    doc.add_definition(outer_def_id, "Outer", false)
        .expect("outer");
    doc.add_definition_member(
        def_id,
        mem_box,
        "Box",
        MemberContent::Geometry(
            ExactGeometry::axis_aligned_box([1.0, -2.0, 0.5], [3.0, 2.0, 1.5]).expect("box"),
        ),
    )
    .expect("box");
    doc.add_definition_member(
        def_id,
        mem_cyl,
        "Cyl",
        MemberContent::Geometry(
            ExactGeometry::vertical_cylinder([2.5, 1.0, -1.0], 0.75, 4.0).expect("cyl"),
        ),
    )
    .expect("cyl");
    doc.add_definition_member(
        outer_def_id,
        mem_nested,
        "NestedInner",
        MemberContent::Instance {
            definition_id: def_id,
            transform: composed_xform([1.0, 2.0, 3.0], 0.4, 0.1, [1.5, 0.5, 2.0]),
        },
    )
    .expect("nested");

    let xform1 = composed_xform([10.0, 20.0, -5.0], 0.8, -0.3, [2.0, 0.5, 1.25]);
    let xform2 = composed_xform([-15.0, 4.0, 9.0], -1.7, 0.6, [0.75, 3.0, 0.8]);
    let xform3 = composed_xform([0.0, -11.0, 2.5], 2.3, 0.9, [1.1, 1.2, 1.3]);
    let xform_outer = composed_xform([3.0, -7.0, 8.0], -0.5, 0.25, [1.0, 2.0, 0.5]);

    for (inst_id, def, xf, name) in [
        (inst1, def_id, xform1, "I1"),
        (inst2, def_id, xform2, "I2"),
        (inst3, def_id, xform3, "I3"),
        (outer_inst, outer_def_id, xform_outer, "Outer1"),
    ] {
        doc.add_model_object(
            inst_id,
            name,
            ModelObjectKind::Instance {
                definition_id: def,
                transform: xf,
            },
        )
        .expect("add inst");
    }

    let before_1 = doc.resolve_instance_world_geometry(&inst1).expect("b1");
    let before_2 = doc.resolve_instance_world_geometry(&inst2).expect("b2");
    let before_3 = doc.resolve_instance_world_geometry(&inst3).expect("b3");
    let before_outer = doc
        .resolve_instance_world_geometry(&outer_inst)
        .expect("bo");

    doc.begin_block_edit(inst1).expect("begin");
    doc.set_base_point([14.25, 18.5, -2.75])
        .expect("base point 1");
    // Chained second BasePoint must compose cleanly.
    doc.set_base_point([9.0, 22.0, -6.0]).expect("base point 2");
    doc.save_block_edit().expect("save");

    let after_1 = doc.resolve_instance_world_geometry(&inst1).expect("a1");
    let after_2 = doc.resolve_instance_world_geometry(&inst2).expect("a2");
    let after_3 = doc.resolve_instance_world_geometry(&inst3).expect("a3");
    let after_outer = doc
        .resolve_instance_world_geometry(&outer_inst)
        .expect("ao");

    for (before, after) in [
        (&before_1, &after_1),
        (&before_2, &after_2),
        (&before_3, &after_3),
        (&before_outer, &after_outer),
    ] {
        assert_eq!(before.len(), after.len());
        for (b, a) in before.iter().zip(after.iter()) {
            assert_pts_approx(&b.1.reference_points(), &a.1.reference_points(), TOL);
            assert_eq!(b.1.surface_counts(), a.1.surface_counts());
        }
    }

    // The edited instance's new origin in world space is the second base point.
    let new_xform1 = match doc.object(&inst1).expect("inst1").kind {
        ModelObjectKind::Instance { transform, .. } => transform,
        _ => panic!("expected instance"),
    };
    let origin_world = new_xform1.transform_point([0.0, 0.0, 0.0]).expect("origin");
    assert_pts_approx(&[origin_world], &[[9.0, 22.0, -6.0]], TOL);
}

#[test]
fn discard_leaves_serialized_bytes_identical_and_creates_no_undo_record() {
    let mut doc = BlockDocument::new();
    let def_id = id(b'D', 1);
    let mem_id = id(b'M', 1);
    let inst_id = id(b'I', 1);
    let extra_id = id(b'O', 1);

    doc.add_definition(def_id, "Block", false).expect("def");
    doc.add_definition_member(
        def_id,
        mem_id,
        "Box",
        MemberContent::Geometry(
            ExactGeometry::axis_aligned_box([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]).expect("box"),
        ),
    )
    .expect("mem");
    doc.add_model_object(
        inst_id,
        "Inst",
        ModelObjectKind::Instance {
            definition_id: def_id,
            transform: composed_xform([1.0, 2.0, 3.0], 0.3, 0.2, [1.5, 2.0, 0.5]),
        },
    )
    .expect("inst");
    doc.add_model_object(
        extra_id,
        "Extra",
        ModelObjectKind::Geometry(ExactGeometry::Point([5.0, 6.0, 7.0])),
    )
    .expect("extra");

    let bytes_before = doc.serialize().expect("serialize");
    assert_eq!(doc.undo_depth(), 0);

    doc.begin_block_edit(inst_id).expect("begin");
    assert!(doc.object(&extra_id).expect("extra").locked);
    assert!(doc.object(&extra_id).expect("extra").dimmed);

    doc.edit_member(
        mem_id,
        ExactGeometry::axis_aligned_box([9.0, 9.0, 9.0], [3.0, 3.0, 3.0]).expect("edited"),
    )
    .expect("edit");
    doc.add_object(extra_id).expect("add");
    doc.set_base_point([4.0, 5.0, 6.0]).expect("base");
    doc.remove_member(mem_id).expect("remove");

    // Even while editing, committed serialize matches before.
    assert_eq!(doc.serialize().expect("serialize"), bytes_before);

    doc.discard_block_edit().expect("discard");
    assert!(!doc.is_editing());
    assert_eq!(doc.undo_depth(), 0);
    assert!(!doc.object(&extra_id).expect("extra").locked);
    assert!(!doc.object(&extra_id).expect("extra").dimmed);
    assert_eq!(doc.serialize().expect("serialize"), bytes_before);

    let round_trip = BlockDocument::deserialize(&bytes_before).expect("deserialize");
    assert_eq!(round_trip.serialize().expect("serialize"), bytes_before);
}

#[test]
fn refusals_non_instance_linked_definition_and_cycles() {
    let mut doc = BlockDocument::new();
    let def_a = id(b'D', 1);
    let def_b = id(b'D', 2);
    let def_c = id(b'D', 3);
    let def_linked = id(b'D', 4);
    let mem_a = id(b'M', 1);
    let mem_b = id(b'M', 2);
    let mem_c = id(b'M', 3);
    let mem_l = id(b'M', 4);
    let inst_a = id(b'I', 1);
    let inst_a2 = id(b'I', 2);
    let inst_c = id(b'I', 3);
    let inst_linked = id(b'I', 4);
    let plain_geom = id(b'O', 1);

    doc.add_definition(def_a, "A", false).expect("A");
    doc.add_definition(def_b, "B", false).expect("B");
    doc.add_definition(def_c, "C", false).expect("C");
    doc.add_definition(def_linked, "Linked", true)
        .expect("Linked");

    doc.add_definition_member(
        def_a,
        mem_a,
        "APoint",
        MemberContent::Geometry(ExactGeometry::Point([1.0, 0.0, 0.0])),
    )
    .expect("ma");
    // B contains an instance of A; C contains an instance of B (so C -> B -> A).
    doc.add_definition_member(
        def_b,
        mem_b,
        "B_of_A",
        MemberContent::Instance {
            definition_id: def_a,
            transform: Mat4::IDENTITY,
        },
    )
    .expect("mb");
    doc.add_definition_member(
        def_c,
        mem_c,
        "C_of_B",
        MemberContent::Instance {
            definition_id: def_b,
            transform: Mat4::IDENTITY,
        },
    )
    .expect("mc");
    doc.add_definition_member(
        def_linked,
        mem_l,
        "LPoint",
        MemberContent::Geometry(ExactGeometry::Point([2.0, 0.0, 0.0])),
    )
    .expect("ml");

    doc.add_model_object(
        inst_a,
        "InstA",
        ModelObjectKind::Instance {
            definition_id: def_a,
            transform: Mat4::IDENTITY,
        },
    )
    .expect("ia");
    doc.add_model_object(
        inst_a2,
        "InstA2",
        ModelObjectKind::Instance {
            definition_id: def_a,
            transform: Mat4::translation([5.0, 0.0, 0.0]).expect("t"),
        },
    )
    .expect("ia2");
    doc.add_model_object(
        inst_c,
        "InstC",
        ModelObjectKind::Instance {
            definition_id: def_c,
            transform: Mat4::IDENTITY,
        },
    )
    .expect("ic");
    doc.add_model_object(
        inst_linked,
        "InstLinked",
        ModelObjectKind::Instance {
            definition_id: def_linked,
            transform: Mat4::IDENTITY,
        },
    )
    .expect("il");
    doc.add_model_object(
        plain_geom,
        "PlainBox",
        ModelObjectKind::Geometry(
            ExactGeometry::axis_aligned_box([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]).expect("box"),
        ),
    )
    .expect("plain");

    // Non-instance pick is rejected cleanly without starting edit mode.
    assert_eq!(
        doc.begin_block_edit(plain_geom),
        Err(BlockError::NotBlockInstance)
    );
    assert!(!doc.is_editing());

    // Linked definition is refused cleanly.
    assert_eq!(
        doc.begin_block_edit(inst_linked),
        Err(BlockError::LinkedDefinitionReadOnly)
    );
    assert!(!doc.is_editing());

    // Direct and transitive cycles on Add are refused.
    doc.begin_block_edit(inst_a).expect("begin A");
    assert_eq!(doc.add_object(inst_a), Err(BlockError::CycleDetected));
    assert_eq!(doc.add_object(inst_a2), Err(BlockError::CycleDetected));
    assert_eq!(doc.add_object(inst_c), Err(BlockError::CycleDetected));

    // Adding non-cyclic geometry succeeds.
    doc.add_object(plain_geom).expect("add plain box");
    doc.save_block_edit().expect("save");
    assert_eq!(doc.definition(&def_a).expect("def A").members.len(), 2);
    assert!(doc.object(&plain_geom).is_none());
}
