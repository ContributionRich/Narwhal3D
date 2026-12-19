// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_document_core::blocks::{
    BlockDocument, BlockError, BlockInstance, BlockMetadata, CreateBlockRequest, DocumentObject,
    ExactBrep, ExactFaceBoundary, ExactGeometry, ObjectId, RedefineBlockRequest, SurfaceKind,
    Transform4x4, NIL_ID, WORLD_RECONSTRUCTION_TOLERANCE,
};
use std::collections::BTreeMap;

fn oid(tag: u8) -> ObjectId {
    [
        0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0, 0, 0, 0, 0, 0, 0, tag,
    ]
}

fn assert_point_close(actual: [f64; 3], expected: [f64; 3]) {
    for i in 0..3 {
        let diff = (actual[i] - expected[i]).abs();
        assert!(
            diff <= WORLD_RECONSTRUCTION_TOLERANCE,
            "coordinate {i} differed by {diff}: actual={actual:?}, expected={expected:?}"
        );
    }
}

fn assert_geometry_close(actual: &ExactGeometry, expected: &ExactGeometry) {
    match (actual, expected) {
        (ExactGeometry::Point(a), ExactGeometry::Point(b)) => assert_point_close(*a, *b),
        (
            ExactGeometry::Line { start: a0, end: a1 },
            ExactGeometry::Line { start: b0, end: b1 },
        ) => {
            assert_point_close(*a0, *b0);
            assert_point_close(*a1, *b1);
        }
        (ExactGeometry::Brep(a), ExactGeometry::Brep(b)) => {
            assert_eq!(a.face_kind_counts(), b.face_kind_counts());
            let anchors_a = ExactGeometry::Brep(a.clone()).anchor_points();
            let anchors_b = ExactGeometry::Brep(b.clone()).anchor_points();
            assert_eq!(anchors_a.len(), anchors_b.len());
            for (pa, pb) in anchors_a.into_iter().zip(anchors_b) {
                assert_point_close(pa, pb);
            }
        }
        (ExactGeometry::InstanceRef(a), ExactGeometry::InstanceRef(b)) => {
            assert_eq!(a.definition_id, b.definition_id);
            assert!(
                a.transform
                    .approx_eq(&b.transform, WORLD_RECONSTRUCTION_TOLERANCE),
                "instance transform mismatch: actual={:?}, expected={:?}",
                a.transform,
                b.transform
            );
        }
        _ => panic!("geometry variant mismatch: actual={actual:?}, expected={expected:?}"),
    }
}

#[test]
fn create_block_from_three_members_updates_table_and_use_count() {
    let mut doc = BlockDocument::new();
    let p1 = DocumentObject {
        id: oid(1),
        name: Some("P1".into()),
        layer_index: 0,
        geometry: ExactGeometry::Point([1.0, 2.0, 3.0]),
    };
    let l1 = DocumentObject {
        id: oid(2),
        name: Some("L1".into()),
        layer_index: 1,
        geometry: ExactGeometry::Line {
            start: [0.0, 0.0, 0.0],
            end: [4.0, 0.0, 0.0],
        },
    };
    let b1 = DocumentObject {
        id: oid(3),
        name: Some("B1".into()),
        layer_index: 2,
        geometry: ExactGeometry::Brep(
            ExactBrep::analytic_box([0.0, 0.0, 0.0], [2.0, 3.0, 4.0]).unwrap(),
        ),
    };
    doc.add_object(p1).unwrap();
    doc.add_object(l1).unwrap();
    doc.add_object(b1).unwrap();

    assert_eq!(doc.next_free_name(), "Block 01");

    let outcome = doc
        .create_block(CreateBlockRequest {
            selected_ids: vec![oid(1), oid(2), oid(3)],
            base_point: [0.0, 0.0, 0.0],
            name: doc.next_free_name(),
            metadata: BlockMetadata {
                description: "Three-part assembly".into(),
                url: "https://example.invalid/part".into(),
                url_description: "Part spec".into(),
            },
        })
        .unwrap();

    assert_eq!(doc.definitions().len(), 1);
    let def = doc.definition(&outcome.definition_id).unwrap();
    assert_eq!(def.name, "Block 01");
    assert_eq!(def.members.len(), 3);
    assert_eq!(def.metadata.description, "Three-part assembly");
    assert_eq!(def.metadata.url, "https://example.invalid/part");
    assert_eq!(def.metadata.url_description, "Part spec");

    assert_eq!(doc.objects().len(), 1);
    assert_eq!(doc.model_instance_count(&outcome.definition_id), 1);
    assert_eq!(doc.use_count(&outcome.definition_id), 1);
    assert!(doc.object(&oid(1)).is_none());
    assert!(doc.object(&oid(2)).is_none());
    assert!(doc.object(&oid(3)).is_none());
    assert!(doc.object(&outcome.instance_id).is_some());

    assert_eq!(doc.next_free_name(), "Block 02");
}

#[test]
fn base_point_translation_stores_relative_members_and_reconstructs_world_within_1e12() {
    let mut doc = BlockDocument::new();
    let orig_point = ExactGeometry::Point([8.5, -2.25, 4.75]);
    let orig_line = ExactGeometry::Line {
        start: [5.0, 1.0, 0.0],
        end: [9.0, 3.0, 2.0],
    };
    let orig_box =
        ExactGeometry::Brep(ExactBrep::analytic_box([6.0, 2.0, 1.0], [10.0, 5.0, 4.0]).unwrap());

    doc.add_object(DocumentObject {
        id: oid(1),
        name: None,
        layer_index: 0,
        geometry: orig_point.clone(),
    })
    .unwrap();
    doc.add_object(DocumentObject {
        id: oid(2),
        name: None,
        layer_index: 0,
        geometry: orig_line.clone(),
    })
    .unwrap();
    doc.add_object(DocumentObject {
        id: oid(3),
        name: None,
        layer_index: 0,
        geometry: orig_box.clone(),
    })
    .unwrap();

    let base_point = [5.0, 0.0, 0.0];
    let outcome = doc
        .create_block(CreateBlockRequest {
            selected_ids: vec![oid(1), oid(2), oid(3)],
            base_point,
            name: "OffsetBlock".into(),
            metadata: BlockMetadata::default(),
        })
        .unwrap();

    let inst_obj = doc.object(&outcome.instance_id).unwrap();
    let ExactGeometry::InstanceRef(inst) = &inst_obj.geometry else {
        panic!("expected InstanceRef");
    };
    let expected_xf = Transform4x4::translation(base_point).unwrap();
    assert!(
        inst.transform
            .approx_eq(&expected_xf, WORLD_RECONSTRUCTION_TOLERANCE),
        "expected translation (5, 0, 0), got {:?}",
        inst.transform
    );

    // Check member coordinates are shifted by T(-5, 0, 0).
    let def = doc.definition(&outcome.definition_id).unwrap();
    assert_geometry_close(
        &def.members[0].geometry,
        &ExactGeometry::Point([3.5, -2.25, 4.75]),
    );
    assert_geometry_close(
        &def.members[1].geometry,
        &ExactGeometry::Line {
            start: [0.0, 1.0, 0.0],
            end: [4.0, 3.0, 2.0],
        },
    );

    // Verify T(+base_point) * member reconstructs original world positions within 1e-12.
    let world = doc
        .resolve_instance_world_geometry(&outcome.instance_id)
        .unwrap();
    assert_eq!(world.len(), 3);
    assert_geometry_close(&world[0], &orig_point);
    assert_geometry_close(&world[1], &orig_line);
    assert_geometry_close(&world[2], &orig_box);
}

#[test]
fn name_collision_and_explicit_redefine_with_cycle_detection() {
    let mut doc = BlockDocument::new();
    doc.add_object(DocumentObject {
        id: oid(1),
        name: None,
        layer_index: 0,
        geometry: ExactGeometry::Point([1.0, 0.0, 0.0]),
    })
    .unwrap();
    let d_out = doc
        .create_block(CreateBlockRequest {
            selected_ids: vec![oid(1)],
            base_point: [0.0, 0.0, 0.0],
            name: "D".into(),
            metadata: BlockMetadata::default(),
        })
        .unwrap();

    // Case-insensitive name collision in create_block must fail without mutating.
    doc.add_object(DocumentObject {
        id: oid(2),
        name: None,
        layer_index: 0,
        geometry: ExactGeometry::Point([2.0, 0.0, 0.0]),
    })
    .unwrap();
    let before = doc.clone();
    let err = doc
        .create_block(CreateBlockRequest {
            selected_ids: vec![oid(2)],
            base_point: [0.0, 0.0, 0.0],
            name: "d".into(),
            metadata: BlockMetadata::default(),
        })
        .unwrap_err();
    assert!(
        matches!(err, BlockError::NameAlreadyExists { existing_id, .. } if existing_id == d_out.definition_id)
    );
    assert_eq!(doc, before);

    // Direct self-nesting cycle: redefining D with an instance of D must refuse cleanly.
    let before_direct_cycle = doc.clone();
    let direct_err = doc
        .redefine_block(RedefineBlockRequest {
            target_definition_id: Some(d_out.definition_id),
            name: "D".into(),
            selected_ids: vec![d_out.instance_id, oid(2)],
            base_point: [0.0, 0.0, 0.0],
            metadata: BlockMetadata::default(),
        })
        .unwrap_err();
    assert!(matches!(direct_err, BlockError::CyclicReference { .. }));
    assert_eq!(doc, before_direct_cycle);

    // Create C containing D's instance (valid nesting: C -> D).
    let c_out = doc
        .create_block(CreateBlockRequest {
            selected_ids: vec![d_out.instance_id],
            base_point: [1.0, 0.0, 0.0],
            name: "C".into(),
            metadata: BlockMetadata::default(),
        })
        .unwrap();
    assert_eq!(doc.use_count(&d_out.definition_id), 1);
    assert_eq!(doc.model_instance_count(&d_out.definition_id), 0);
    assert_eq!(doc.model_instance_count(&c_out.definition_id), 1);

    // Transitive cycle: redefining D with an instance of C (where C -> D) must refuse cleanly.
    let before_transitive_cycle = doc.clone();
    let trans_err = doc
        .redefine_block(RedefineBlockRequest {
            target_definition_id: Some(d_out.definition_id),
            name: "D".into(),
            selected_ids: vec![c_out.instance_id, oid(2)],
            base_point: [0.0, 0.0, 0.0],
            metadata: BlockMetadata::default(),
        })
        .unwrap_err();
    assert!(matches!(trans_err, BlockError::CyclicReference { .. }));
    assert_eq!(doc, before_transitive_cycle);

    // Valid explicit redefine of D using oid(2) succeeds and updates metadata & members.
    let redef = doc
        .redefine_block(RedefineBlockRequest {
            target_definition_id: Some(d_out.definition_id),
            name: "D".into(),
            selected_ids: vec![oid(2)],
            base_point: [2.0, 0.0, 0.0],
            metadata: BlockMetadata {
                description: "Updated D".into(),
                url: String::new(),
                url_description: String::new(),
            },
        })
        .unwrap();
    assert_eq!(redef.definition_id, d_out.definition_id);
    let updated_d = doc.definition(&d_out.definition_id).unwrap();
    assert_eq!(updated_d.metadata.description, "Updated D");
    assert_eq!(updated_d.members.len(), 1);
    assert_geometry_close(
        &updated_d.members[0].geometry,
        &ExactGeometry::Point([0.0, 0.0, 0.0]),
    );
}

#[test]
fn undo_restores_original_object_ids_and_removes_created_definition() {
    let mut doc = BlockDocument::new();
    let obj_a = DocumentObject {
        id: oid(10),
        name: Some("Alpha".into()),
        layer_index: 3,
        geometry: ExactGeometry::Point([1.0, 2.0, 3.0]),
    };
    let obj_b = DocumentObject {
        id: oid(20),
        name: Some("Beta".into()),
        layer_index: 4,
        geometry: ExactGeometry::Brep(
            ExactBrep::analytic_cylinder([1.0, 1.0, 0.0], 2.5, 6.0).unwrap(),
        ),
    };
    doc.add_object(obj_a.clone()).unwrap();
    doc.add_object(obj_b.clone()).unwrap();
    let snapshot_before = doc.clone();

    let outcome = doc
        .create_block(CreateBlockRequest {
            selected_ids: vec![oid(10), oid(20)],
            base_point: [5.0, 0.0, 0.0],
            name: "UndoTest".into(),
            metadata: BlockMetadata::default(),
        })
        .unwrap();
    assert_eq!(doc.definitions().len(), 1);
    assert_eq!(doc.objects().len(), 1);

    doc.undo_block(&outcome.undo).unwrap();
    assert_eq!(doc.definitions().len(), 0);
    assert_eq!(doc.objects().len(), 2);
    assert_eq!(doc.object(&oid(10)), Some(&obj_a));
    assert_eq!(doc.object(&oid(20)), Some(&obj_b));
    assert!(doc.object(&outcome.instance_id).is_none());
    assert_eq!(doc.objects(), snapshot_before.objects());
    assert_eq!(doc.definitions(), snapshot_before.definitions());
    assert_eq!(doc.next_free_name(), "Block 01");
}

#[test]
fn exact_analytic_preservation_and_deterministic_serialization_roundtrip() {
    let mut doc = BlockDocument::new();
    let box_brep = ExactBrep::analytic_box([5.0, 1.0, 2.0], [8.0, 5.0, 6.0]).unwrap();
    let cyl_brep = ExactBrep::analytic_cylinder([7.0, 3.0, 0.0], 1.5, 9.0).unwrap();

    doc.add_object(DocumentObject {
        id: oid(1),
        name: Some("ExactBox".into()),
        layer_index: 0,
        geometry: ExactGeometry::Brep(box_brep.clone()),
    })
    .unwrap();
    doc.add_object(DocumentObject {
        id: oid(2),
        name: Some("ExactCylinder".into()),
        layer_index: 1,
        geometry: ExactGeometry::Brep(cyl_brep.clone()),
    })
    .unwrap();

    let outcome = doc
        .create_block(CreateBlockRequest {
            selected_ids: vec![oid(1), oid(2)],
            base_point: [5.0, 0.0, 0.0],
            name: "AnalyticAssembly".into(),
            metadata: BlockMetadata {
                description: "Box + Cylinder".into(),
                url: "https://narwhal3d.org/spec".into(),
                url_description: "Spec".into(),
            },
        })
        .unwrap();

    let def = doc.definition(&outcome.definition_id).unwrap();
    let ExactGeometry::Brep(member_box) = &def.members[0].geometry else {
        panic!("expected analytic box Brep");
    };
    let ExactGeometry::Brep(member_cyl) = &def.members[1].geometry else {
        panic!("expected analytic cylinder Brep");
    };

    let expected_box_counts = BTreeMap::from([(SurfaceKind::Plane, 6)]);
    let expected_cyl_counts = BTreeMap::from([(SurfaceKind::Plane, 2), (SurfaceKind::Cylinder, 1)]);
    assert_eq!(member_box.face_kind_counts(), expected_box_counts);
    assert_eq!(member_cyl.face_kind_counts(), expected_cyl_counts);
    assert!(matches!(
        member_box.faces[0].boundary,
        ExactFaceBoundary::PlanarRect { .. }
    ));
    assert!(matches!(
        member_cyl.faces[0].boundary,
        ExactFaceBoundary::PlanarCircle { radius, .. } if (radius - 1.5).abs() <= 1e-12
    ));
    assert!(matches!(
        member_cyl.faces[2].boundary,
        ExactFaceBoundary::CylinderBand { radius, height } if (radius - 1.5).abs() <= 1e-12 && (height - 9.0).abs() <= 1e-12
    ));

    let bytes_a = doc.to_bytes().unwrap();
    let bytes_b = doc.to_bytes().unwrap();
    assert_eq!(bytes_a, bytes_b, "serialization must be byte-deterministic");

    let reopened = BlockDocument::from_bytes(&bytes_a).unwrap();
    assert_eq!(reopened, doc);

    let reopened_inst = match &reopened.object(&outcome.instance_id).unwrap().geometry {
        ExactGeometry::InstanceRef(inst) => inst,
        other => panic!("expected InstanceRef, got {other:?}"),
    };
    assert!(reopened_inst.transform.approx_eq(
        &Transform4x4::translation([5.0, 0.0, 0.0]).unwrap(),
        WORLD_RECONSTRUCTION_TOLERANCE
    ));

    let world = reopened
        .resolve_instance_world_geometry(&outcome.instance_id)
        .unwrap();
    assert_geometry_close(&world[0], &ExactGeometry::Brep(box_brep));
    assert_geometry_close(&world[1], &ExactGeometry::Brep(cyl_brep));

    // Tampered stream must fail CRC check.
    let mut tampered = bytes_a;
    let last_idx = tampered.len() - 1;
    tampered[last_idx] ^= 0xFF;
    assert!(matches!(
        BlockDocument::from_bytes(&tampered),
        Err(BlockError::CorruptStream(_))
    ));
}

#[test]
fn invalid_inputs_refuse_without_mutating_document() {
    let mut doc = BlockDocument::new();
    doc.add_object(DocumentObject {
        id: oid(1),
        name: None,
        layer_index: 0,
        geometry: ExactGeometry::Point([1.0, 2.0, 3.0]),
    })
    .unwrap();
    let snapshot = doc.clone();

    assert!(matches!(
        doc.create_block(CreateBlockRequest {
            selected_ids: vec![],
            base_point: [0.0, 0.0, 0.0],
            name: "Block 01".into(),
            metadata: BlockMetadata::default(),
        }),
        Err(BlockError::EmptySelection)
    ));
    assert!(matches!(
        doc.create_block(CreateBlockRequest {
            selected_ids: vec![NIL_ID],
            base_point: [0.0, 0.0, 0.0],
            name: "Block 01".into(),
            metadata: BlockMetadata::default(),
        }),
        Err(BlockError::InvalidIdentity(_))
    ));
    assert!(matches!(
        doc.create_block(CreateBlockRequest {
            selected_ids: vec![oid(1)],
            base_point: [f64::NAN, 0.0, 0.0],
            name: "Block 01".into(),
            metadata: BlockMetadata::default(),
        }),
        Err(BlockError::NonFiniteGeometry(_))
    ));
    assert!(matches!(
        doc.create_block(CreateBlockRequest {
            selected_ids: vec![oid(1)],
            base_point: [f64::INFINITY, 0.0, 0.0],
            name: "Block 01".into(),
            metadata: BlockMetadata::default(),
        }),
        Err(BlockError::NonFiniteGeometry(_))
    ));
    assert!(matches!(
        doc.create_block(CreateBlockRequest {
            selected_ids: vec![oid(1)],
            base_point: [0.0, 0.0, 0.0],
            name: "   \t ".into(),
            metadata: BlockMetadata::default(),
        }),
        Err(BlockError::EmptyDefinitionName)
    ));
    assert_eq!(doc, snapshot);
}

#[test]
fn stale_undo_and_referenced_creation_undo_and_non_affine_and_precision_checks() {
    let mut doc = BlockDocument::new();
    doc.add_object(DocumentObject {
        id: oid(1),
        name: None,
        layer_index: 0,
        geometry: ExactGeometry::Point([1.0, 0.0, 0.0]),
    })
    .unwrap();
    let d1 = doc
        .create_block(CreateBlockRequest {
            selected_ids: vec![oid(1)],
            base_point: [0.0, 0.0, 0.0],
            name: "A".into(),
            metadata: BlockMetadata::default(),
        })
        .unwrap();

    // Non-affine instance transform (bottom-right entry = 2.0) must be rejected.
    assert!(matches!(
        doc.add_object(DocumentObject {
            id: oid(99),
            name: None,
            layer_index: 0,
            geometry: ExactGeometry::InstanceRef(BlockInstance {
                definition_id: d1.definition_id,
                transform: Transform4x4 {
                    rows: [
                        [1.0, 0.0, 0.0, 0.0],
                        [0.0, 1.0, 0.0, 0.0],
                        [0.0, 0.0, 1.0, 0.0],
                        [0.0, 0.0, 0.0, 2.0],
                    ],
                },
            }),
        }),
        Err(BlockError::NonFiniteGeometry(_))
    ));

    // Adding a second instance prevents undoing creation of A.
    doc.add_object(DocumentObject {
        id: oid(50),
        name: None,
        layer_index: 0,
        geometry: ExactGeometry::InstanceRef(BlockInstance {
            definition_id: d1.definition_id,
            transform: Transform4x4::IDENTITY,
        }),
    })
    .unwrap();
    let before_ref_undo = doc.clone();
    assert!(matches!(
        doc.undo_block(&d1.undo),
        Err(BlockError::UndoConflict(_))
    ));
    assert_eq!(doc, before_ref_undo);

    // Redefining A makes the original creation undo stale as well.
    doc.add_object(DocumentObject {
        id: oid(2),
        name: None,
        layer_index: 0,
        geometry: ExactGeometry::Point([2.0, 0.0, 0.0]),
    })
    .unwrap();
    let redef_a = doc
        .redefine_block(RedefineBlockRequest {
            target_definition_id: Some(d1.definition_id),
            name: "A".into(),
            selected_ids: vec![oid(2)],
            base_point: [0.0, 0.0, 0.0],
            metadata: BlockMetadata::default(),
        })
        .unwrap();
    // Immediate Redefine Undo succeeds.
    doc.undo_block(&redef_a.undo).unwrap();
    assert!(doc.object(&oid(2)).is_some());

    // Catastrophic cancellation exceeding 1e-12 must be rejected before consuming objects.
    doc.add_object(DocumentObject {
        id: oid(3),
        name: None,
        layer_index: 0,
        geometry: ExactGeometry::Point([0.1, 0.0, 0.0]),
    })
    .unwrap();
    let before_prec = doc.clone();
    assert!(matches!(
        doc.create_block(CreateBlockRequest {
            selected_ids: vec![oid(3)],
            base_point: [1_000_000.0, 0.0, 0.0],
            name: "FarBlock".into(),
            metadata: BlockMetadata::default(),
        }),
        Err(BlockError::InvalidGeometry(_))
    ));
    assert_eq!(doc, before_prec);
}
