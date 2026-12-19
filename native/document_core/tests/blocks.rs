// SPDX-License-Identifier: GPL-3.0-or-later

use narwhal_document_core::blocks::{
    build_insert_transform, encode_external_model, transform_point, AnalyticFaceKind,
    BlockDocument, BlockError, BlockMemberSpec, CPlaneFrame, ConflictResolution,
    DefinitionLinkMode, ExactGeometry, InsertMode, InsertRequest, InsertSource, Matrix4, Point3,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "narwhal-doc-blocks-{}-{label}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Independent reference builder for `T(insertion) * R(angle about CPlane Z) * S(sx, sy, sz) * T(-base)`.
fn reference_transform(
    base: Point3,
    insertion: Point3,
    scale: [f64; 3],
    angle_radians: f64,
    cplane_z: Point3,
) -> Matrix4 {
    let norm =
        (cplane_z[0] * cplane_z[0] + cplane_z[1] * cplane_z[1] + cplane_z[2] * cplane_z[2]).sqrt();
    let ux = cplane_z[0] / norm;
    let uy = cplane_z[1] / norm;
    let uz = cplane_z[2] / norm;

    let c = angle_radians.cos();
    let s = angle_radians.sin();
    let t = 1.0 - c;

    let r = [
        [
            c + ux * ux * t,
            ux * uy * t - uz * s,
            ux * uz * t + uy * s,
            0.0,
        ],
        [
            uy * ux * t + uz * s,
            c + uy * uy * t,
            uy * uz * t - ux * s,
            0.0,
        ],
        [
            uz * ux * t - uy * s,
            uz * uy * t + ux * s,
            c + uz * uz * t,
            0.0,
        ],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let s_mat = [
        [scale[0], 0.0, 0.0, 0.0],
        [0.0, scale[1], 0.0, 0.0],
        [0.0, 0.0, scale[2], 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let t_neg_base = [
        [1.0, 0.0, 0.0, -base[0]],
        [0.0, 1.0, 0.0, -base[1]],
        [0.0, 0.0, 1.0, -base[2]],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let t_ins = [
        [1.0, 0.0, 0.0, insertion[0]],
        [0.0, 1.0, 0.0, insertion[1]],
        [0.0, 0.0, 1.0, insertion[2]],
        [0.0, 0.0, 0.0, 1.0],
    ];

    fn mul(a: Matrix4, b: Matrix4) -> Matrix4 {
        let mut out = [[0.0; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                out[i][j] =
                    a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j] + a[i][3] * b[3][j];
            }
        }
        out
    }

    mul(t_ins, mul(r, mul(s_mat, t_neg_base)))
}

fn assert_matrix_close(actual: &Matrix4, expected: &Matrix4, tol: f64) {
    for r in 0..4 {
        for c in 0..4 {
            let diff = (actual[r][c] - expected[r][c]).abs();
            assert!(
                diff <= tol,
                "matrix mismatch at [{r}][{c}]: actual={}, expected={}, diff={diff}",
                actual[r][c],
                expected[r][c]
            );
        }
    }
}

fn sample_box_and_cylinder_members() -> Vec<BlockMemberSpec> {
    vec![
        BlockMemberSpec {
            name: "Plate".into(),
            geometry: ExactGeometry::box_exact([0.0, 0.0, 0.0], [10.0, 5.0, 2.0])
                .expect("exact box"),
            layer: "Default".into(),
        },
        BlockMemberSpec {
            name: "Pin".into(),
            geometry: ExactGeometry::cylinder_exact([5.0, 2.5, 2.0], [0.0, 0.0, 1.0], 1.25, 4.0)
                .expect("exact cylinder"),
            layer: "Default".into(),
        },
    ]
}

#[test]
fn transform_matches_t_r_s_tnegbase_elementwise_for_world_and_tilted_cplane() {
    // Case 1: World Top CPlane with non-zero base, non-uniform scale, rotation, insertion.
    let base = [1.5, -2.0, 0.5];
    let insertion = [10.0, 20.0, -4.0];
    let scale = [2.0, 0.5, 3.0];
    let angle = 37.5_f64.to_radians();
    let world_z = [0.0, 0.0, 1.0];

    let got_world =
        build_insert_transform(base, insertion, scale, angle, world_z).expect("world transform");
    let want_world = reference_transform(base, insertion, scale, angle, world_z);
    assert_matrix_close(&got_world, &want_world, 1e-12);

    // Base point maps strictly to insertion point.
    let mapped_base = transform_point(&got_world, base);
    for axis in 0..3 {
        assert!((mapped_base[axis] - insertion[axis]).abs() <= 1e-12);
    }

    // Case 2: Tilted non-unit CPlane Z axis.
    let tilted_z = [1.0, 2.0, 3.0];
    let tilted_angle = (-63.25_f64).to_radians();
    let got_tilted = build_insert_transform(base, insertion, scale, tilted_angle, tilted_z)
        .expect("tilted transform");
    let want_tilted = reference_transform(base, insertion, scale, tilted_angle, tilted_z);
    assert_matrix_close(&got_tilted, &want_tilted, 1e-12);

    // Also verify placed instance in BlockDocument stores the exact tilted-CPlane transform.
    let mut doc = BlockDocument::new();
    doc.define_block("Fixture", base, sample_box_and_cylinder_members())
        .expect("define");
    let cplane = CPlaneFrame {
        origin: [4.0, 5.0, 6.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: tilted_z,
    };
    let outcome = doc
        .insert_block(InsertRequest {
            source: InsertSource::DefinitionName("Fixture".into()),
            mode: InsertMode::BlockInstance,
            insertion_point: insertion,
            scale,
            angle_radians: tilted_angle,
            cplane,
        })
        .expect("insert tilted");
    assert_matrix_close(&outcome.transform, &want_tilted, 1e-12);
}

#[test]
fn as_objects_produces_new_ids_no_instance_and_preserves_exact_analytic_faces() {
    let mut doc = BlockDocument::new();
    doc.set_current_layer("Assemblies").expect("layer");
    let def_id = doc
        .define_block(
            "PinAssembly",
            [1.0, 1.0, 0.0],
            sample_box_and_cylinder_members(),
        )
        .expect("define");
    let template_ids: BTreeSet<u64> = doc
        .definition(def_id)
        .expect("def")
        .members
        .iter()
        .map(|m| m.id)
        .collect();

    let outcome = doc
        .insert_block(InsertRequest {
            source: InsertSource::DefinitionName("PinAssembly".into()),
            mode: InsertMode::Objects,
            insertion_point: [5.0, 6.0, 7.0],
            scale: [2.0, 2.0, 2.0],
            angle_radians: 45.0_f64.to_radians(),
            cplane: CPlaneFrame::WORLD_TOP,
        })
        .expect("insert As=Objects");

    assert_eq!(outcome.mode, InsertMode::Objects);
    assert!(outcome.created_instance_id.is_none());
    assert!(outcome.created_group_id.is_none());
    assert_eq!(outcome.created_object_ids.len(), 2);
    assert_eq!(outcome.layer, "Assemblies");
    assert_eq!(doc.instances().len(), 0);
    assert_eq!(doc.groups().len(), 0);
    assert_eq!(doc.use_count("PinAssembly"), Some(0));

    let plate = doc
        .objects()
        .get(&outcome.created_object_ids[0])
        .expect("plate");
    let pin = doc
        .objects()
        .get(&outcome.created_object_ids[1])
        .expect("pin");
    assert!(!template_ids.contains(&plate.id));
    assert!(!template_ids.contains(&pin.id));
    assert_ne!(plate.id, pin.id);
    assert_eq!(plate.layer, "Assemblies");
    assert_eq!(pin.layer, "Assemblies");
    assert!(plate.group_id.is_none());
    assert!(pin.group_id.is_none());

    // Exact analytic faces preserved (never tessellated).
    assert!(!plate.geometry.is_tessellated);
    assert!(!pin.geometry.is_tessellated);
    assert_eq!(
        plate
            .geometry
            .face_type_counts()
            .get(&AnalyticFaceKind::Plane),
        Some(&6)
    );
    assert_eq!(plate.geometry.face_type_counts().len(), 1);
    assert_eq!(
        pin.geometry
            .face_type_counts()
            .get(&AnalyticFaceKind::Plane),
        Some(&2)
    );
    assert_eq!(
        pin.geometry
            .face_type_counts()
            .get(&AnalyticFaceKind::Cylinder),
        Some(&1)
    );
    assert_eq!(pin.geometry.face_type_counts().len(), 2);

    // Second As=Objects insert produces distinct fresh object IDs.
    let second = doc
        .insert_block(InsertRequest {
            source: InsertSource::DefinitionName("PinAssembly".into()),
            mode: InsertMode::Objects,
            insertion_point: [15.0, 6.0, 7.0],
            scale: [1.0, 1.0, 1.0],
            angle_radians: 0.0,
            cplane: CPlaneFrame::WORLD_TOP,
        })
        .expect("second As=Objects");
    assert!(second
        .created_object_ids
        .iter()
        .all(|id| !outcome.created_object_ids.contains(id)));

    // Single Undo removes only the second As=Objects batch.
    doc.undo().expect("undo second");
    assert_eq!(doc.objects().len(), 2);
}

#[test]
fn as_group_places_exact_member_copies_in_one_new_group_with_no_instance() {
    let mut doc = BlockDocument::new();
    doc.set_current_layer("GroupedParts").expect("layer");
    doc.define_block(
        "Fixture",
        [0.0, 0.0, 0.0],
        sample_box_and_cylinder_members(),
    )
    .expect("define");

    let outcome = doc
        .insert_block(InsertRequest {
            source: InsertSource::DefinitionName("Fixture".into()),
            mode: InsertMode::Group,
            insertion_point: [3.0, 4.0, 5.0],
            scale: [1.5, 1.5, 1.5],
            angle_radians: 90.0_f64.to_radians(),
            cplane: CPlaneFrame::WORLD_TOP,
        })
        .expect("insert As=Group");

    assert_eq!(outcome.mode, InsertMode::Group);
    assert!(outcome.created_instance_id.is_none());
    let group_id = outcome.created_group_id.expect("group id");
    assert_eq!(outcome.created_object_ids.len(), 2);
    assert_eq!(doc.instances().len(), 0);
    assert_eq!(doc.use_count("Fixture"), Some(0));
    assert_eq!(doc.groups().len(), 1);

    let group = doc.groups().get(&group_id).expect("group record");
    assert_eq!(group.member_ids, outcome.created_object_ids);

    for obj_id in &outcome.created_object_ids {
        let obj = doc.objects().get(obj_id).expect("member object");
        assert_eq!(obj.group_id, Some(group_id));
        assert_eq!(obj.layer, "GroupedParts");
        assert!(!obj.geometry.is_tessellated);
    }

    let pin = doc
        .objects()
        .get(&outcome.created_object_ids[1])
        .expect("pin");
    assert_eq!(
        pin.geometry
            .face_type_counts()
            .get(&AnalyticFaceKind::Plane),
        Some(&2)
    );
    assert_eq!(
        pin.geometry
            .face_type_counts()
            .get(&AnalyticFaceKind::Cylinder),
        Some(&1)
    );

    // One Undo removes the group and its member copies.
    doc.undo().expect("undo group");
    assert!(doc.groups().is_empty());
    assert!(doc.objects().is_empty());
}

#[test]
fn external_file_conflict_resolution_and_unreadable_file_handling() {
    let dir = TempDir::new("external");

    // Prepare an external model file defining "Bracket" (cylinder + box).
    let mut builder_doc = BlockDocument::new();
    let incoming_id = builder_doc
        .define_block(
            "Bracket",
            [2.0, 0.0, 0.0],
            vec![BlockMemberSpec {
                name: "IncomingPin".into(),
                geometry: ExactGeometry::cylinder_exact(
                    [2.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0],
                    2.5,
                    10.0,
                )
                .expect("cyl"),
                layer: "Default".into(),
            }],
        )
        .expect("define incoming");
    let incoming_def = builder_doc.definition(incoming_id).expect("incoming def");
    let payload = encode_external_model(incoming_def).expect("encode");
    let model_path = dir.path().join("bracket.nwblk");
    fs::write(&model_path, &payload).expect("write model");

    // Document already has "Bracket" with a Box member.
    let mut doc = BlockDocument::new();
    let existing_id = doc
        .define_block(
            "Bracket",
            [0.0, 0.0, 0.0],
            vec![BlockMemberSpec {
                name: "ExistingBox".into(),
                geometry: ExactGeometry::box_exact([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]).expect("box"),
                layer: "Default".into(),
            }],
        )
        .expect("define existing");

    // 1. Unreadable / nonexistent file refuses cleanly without modifying document or undo stack.
    let missing = dir.path().join("does_not_exist.nwblk");
    let err = doc
        .insert_block(InsertRequest {
            source: InsertSource::ExternalFile {
                path: missing,
                conflict_resolution: None,
            },
            mode: InsertMode::BlockInstance,
            insertion_point: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            angle_radians: 0.0,
            cplane: CPlaneFrame::WORLD_TOP,
        })
        .expect_err("missing file must refuse");
    assert!(matches!(err, BlockError::FileReadFailed { .. }));
    assert_eq!(doc.instances().len(), 0);
    assert_eq!(doc.undo_depth(), 0);

    // 2. Conflict without resolution refuses cleanly without mutating document.
    let conflict_err = doc
        .insert_block(InsertRequest {
            source: InsertSource::ExternalFile {
                path: model_path.clone(),
                conflict_resolution: None,
            },
            mode: InsertMode::BlockInstance,
            insertion_point: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            angle_radians: 0.0,
            cplane: CPlaneFrame::WORLD_TOP,
        })
        .expect_err("conflict without resolution must refuse");
    assert_eq!(
        conflict_err,
        BlockError::NameConflict {
            name: "Bracket".into()
        }
    );
    assert_eq!(doc.definitions().len(), 1);
    assert_eq!(doc.undo_depth(), 0);

    // 3. KeepExisting keeps existing definition untouched and inserts an instance of it.
    let keep_existing = doc
        .insert_block(InsertRequest {
            source: InsertSource::ExternalFile {
                path: model_path.clone(),
                conflict_resolution: Some(ConflictResolution::KeepExisting),
            },
            mode: InsertMode::BlockInstance,
            insertion_point: [1.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            angle_radians: 0.0,
            cplane: CPlaneFrame::WORLD_TOP,
        })
        .expect("KeepExisting");
    assert_eq!(keep_existing.definition_id, existing_id);
    assert_eq!(keep_existing.definition_name, "Bracket");
    assert_eq!(
        doc.definition(existing_id).expect("def").members[0].name,
        "ExistingBox"
    );
    assert_eq!(doc.definitions().len(), 1);

    // 4. KeepBoth renames deterministically ("Bracket 01", then "Bracket 02").
    let keep_both_1 = doc
        .insert_block(InsertRequest {
            source: InsertSource::ExternalFile {
                path: model_path.clone(),
                conflict_resolution: Some(ConflictResolution::KeepBoth),
            },
            mode: InsertMode::BlockInstance,
            insertion_point: [2.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            angle_radians: 0.0,
            cplane: CPlaneFrame::WORLD_TOP,
        })
        .expect("KeepBoth 1");
    assert_eq!(keep_both_1.definition_name, "Bracket 01");
    assert_ne!(keep_both_1.definition_id, existing_id);
    assert_eq!(
        doc.definition(keep_both_1.definition_id)
            .expect("def")
            .link_mode,
        DefinitionLinkMode::Embedded
    );
    assert_eq!(
        doc.definition(keep_both_1.definition_id)
            .expect("def")
            .members[0]
            .name,
        "IncomingPin"
    );

    let keep_both_2 = doc
        .insert_block(InsertRequest {
            source: InsertSource::ExternalFile {
                path: model_path.clone(),
                conflict_resolution: Some(ConflictResolution::KeepBoth),
            },
            mode: InsertMode::BlockInstance,
            insertion_point: [3.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            angle_radians: 0.0,
            cplane: CPlaneFrame::WORLD_TOP,
        })
        .expect("KeepBoth 2");
    assert_eq!(keep_both_2.definition_name, "Bracket 02");
    assert_eq!(doc.definitions().len(), 3);

    // 5. Replace overwrites existing definition and Undo restores the prior definition.
    let replace_out = doc
        .insert_block(InsertRequest {
            source: InsertSource::ExternalFile {
                path: model_path,
                conflict_resolution: Some(ConflictResolution::Replace),
            },
            mode: InsertMode::BlockInstance,
            insertion_point: [4.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            angle_radians: 0.0,
            cplane: CPlaneFrame::WORLD_TOP,
        })
        .expect("Replace");
    assert_eq!(replace_out.definition_id, existing_id);
    assert_eq!(
        doc.definition(existing_id).expect("replaced").members[0].name,
        "IncomingPin"
    );

    doc.undo().expect("undo Replace");
    assert_eq!(
        doc.definition(existing_id).expect("restored").members[0].name,
        "ExistingBox"
    );
}

#[test]
fn insert_three_times_yields_use_count_three_and_undo_removes_only_last() {
    let mut doc = BlockDocument::new();
    doc.set_current_layer("Fasteners").expect("layer");
    doc.define_block(
        "M6_Bolt",
        [0.0, 0.0, 0.0],
        sample_box_and_cylinder_members(),
    )
    .expect("define");

    let mut ids = Vec::new();
    for i in 0..3 {
        let out = doc
            .insert_block(InsertRequest {
                source: InsertSource::DefinitionName("M6_Bolt".into()),
                mode: InsertMode::BlockInstance,
                insertion_point: [f64::from(i) * 10.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                angle_radians: 0.0,
                cplane: CPlaneFrame::WORLD_TOP,
            })
            .expect("insert instance");
        assert_eq!(out.layer, "Fasteners");
        ids.push(out.created_instance_id.expect("instance id"));
    }

    assert_eq!(doc.use_count("M6_Bolt"), Some(3));
    assert_eq!(doc.undo_depth(), 3);

    doc.undo().expect("undo 3rd insert");
    assert_eq!(doc.use_count("M6_Bolt"), Some(2));
    assert!(doc.instances().contains_key(&ids[0]));
    assert!(doc.instances().contains_key(&ids[1]));
    assert!(!doc.instances().contains_key(&ids[2]));

    doc.redo().expect("redo 3rd insert");
    assert_eq!(doc.use_count("M6_Bolt"), Some(3));
    assert!(doc.instances().contains_key(&ids[2]));
}

#[test]
fn unknown_definition_lists_close_matches_and_zero_or_nonfinite_scale_refused() {
    let mut doc = BlockDocument::new();
    doc.define_block(
        "Bracket_M6",
        [0.0, 0.0, 0.0],
        sample_box_and_cylinder_members(),
    )
    .expect("define");
    doc.define_block(
        "Bracket_M8",
        [0.0, 0.0, 0.0],
        sample_box_and_cylinder_members(),
    )
    .expect("define");
    doc.define_block(
        "Washer_Flat",
        [0.0, 0.0, 0.0],
        sample_box_and_cylinder_members(),
    )
    .expect("define");

    let unknown_err = doc
        .insert_block(InsertRequest {
            source: InsertSource::DefinitionName("Braket_M6".into()),
            mode: InsertMode::BlockInstance,
            insertion_point: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            angle_radians: 0.0,
            cplane: CPlaneFrame::WORLD_TOP,
        })
        .expect_err("unknown definition must refuse");
    match unknown_err {
        BlockError::UnknownDefinition {
            requested,
            suggestions,
        } => {
            assert_eq!(requested, "Braket_M6");
            assert!(suggestions.contains(&"Bracket_M6".to_string()));
            assert!(suggestions.contains(&"Bracket_M8".to_string()));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(doc.undo_depth(), 0);
    assert_eq!(doc.instances().len(), 0);

    for bad_scale in [
        [0.0, 1.0, 1.0],
        [1.0, 0.0, 1.0],
        [1.0, 1.0, -0.0],
        [f64::NAN, 1.0, 1.0],
        [1.0, f64::INFINITY, 1.0],
    ] {
        let scale_err = doc
            .insert_block(InsertRequest {
                source: InsertSource::DefinitionName("Bracket_M6".into()),
                mode: InsertMode::BlockInstance,
                insertion_point: [0.0, 0.0, 0.0],
                scale: bad_scale,
                angle_radians: 0.0,
                cplane: CPlaneFrame::WORLD_TOP,
            })
            .expect_err("bad scale must refuse");
        assert!(
            matches!(scale_err, BlockError::InvalidScale { .. }),
            "expected InvalidScale for {bad_scale:?}, got {scale_err:?}"
        );
    }
    assert_eq!(doc.undo_depth(), 0);
    assert_eq!(doc.instances().len(), 0);
}
