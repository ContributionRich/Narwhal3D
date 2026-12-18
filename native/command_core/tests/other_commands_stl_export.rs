//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `STLExport` V1 session (#973).

use narwhal_command_core::other_commands::stl_export::v1::*;
use narwhal_pure_core::stl_export::{
    extract_stl_header_comment, measure_exact_deviation, round_trip_read_stl, ExactGeometry,
    TriangleMesh,
};

const SESSION: u64 = 973;
const DOCUMENT: [u8; 16] = [0x97; 16];
const REVISION: u64 = 12;

fn corr(request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: SESSION,
        request_id,
        document_id: DOCUMENT,
        document_revision: REVISION,
    }
}

fn op(id_byte: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: [id_byte; 16],
        revision: 1,
        component: None,
    }
}

fn coarse_octahedron(radius: f64) -> TriangleMesh {
    TriangleMesh {
        vertices: vec![
            [radius, 0.0, 0.0],
            [-radius, 0.0, 0.0],
            [0.0, radius, 0.0],
            [0.0, -radius, 0.0],
            [0.0, 0.0, radius],
            [0.0, 0.0, -radius],
        ],
        triangles: vec![
            [0, 2, 4],
            [2, 1, 4],
            [1, 3, 4],
            [3, 0, 4],
            [2, 0, 5],
            [1, 2, 5],
            [3, 1, 5],
            [0, 3, 5],
        ],
    }
}

struct Driver {
    session: Session,
    next_request: u64,
}

impl Driver {
    fn begin(objects: Vec<ExportObjectInputV1>, options: StlExportOptionsV1) -> (Self, StepV1) {
        let (session, step) = Session::begin(InputV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(1),
            operands: objects.iter().map(|o| o.operand.clone()).collect(),
            family: FamilyInputV1 {
                operation: StlExportOperationV1::StlExport,
                objects,
                options,
            },
        })
        .expect("valid begin");
        (
            Self {
                session,
                next_request: 2,
            },
            step,
        )
    }

    fn try_feed(&mut self, value: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(self.next_request),
            value,
        });
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, value: ParsedInputV1) -> StepV1 {
        self.try_feed(value).expect("accepted event")
    }
}

#[test]
fn sphere_r10_tol_0_01_session_ignores_coarse_viewport_mesh_and_round_trips() {
    let sphere_geom = ExactGeometry::Sphere {
        center: [0.0, 0.0, 0.0],
        radius: 10.0,
    };
    let sphere_obj = ExportObjectInputV1 {
        operand: op(1),
        name: String::from("sphere_exact"),
        geometry: sphere_geom.clone(),
        viewport_mesh: Some(coarse_octahedron(10.0)),
    };

    let (mut drv, begin_step) = Driver::begin(Vec::new(), StlExportOptionsV1::default());
    assert!(matches!(
        begin_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjects,
            ..
        }
    ));

    let step = drv.feed(ParsedInputV1::SelectObjects(vec![sphere_obj]));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfigureOptions,
            ..
        }
    ));

    drv.feed(ParsedInputV1::SetTolerance(0.01));
    drv.feed(ParsedInputV1::SetFileType(StlFileTypeV1::Binary));
    drv.feed(ParsedInputV1::SetUnitsLabel(String::from("inches")));
    let done = drv.feed(ParsedInputV1::ConfirmExport);

    let plan = match done.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.consume_ids.is_empty());
    assert!(!plan.has_open_meshes);
    assert_eq!(plan.total_open_edge_count, 0);
    assert_eq!(plan.file_type, StlFileTypeV1::Binary);
    assert_eq!(plan.units_label, "inches");
    assert!(plan.header_comment.contains("units=inches"));
    assert!(plan.total_triangles > 8);

    let hdr = extract_stl_header_comment(&plan.stl_bytes).expect("binary header");
    assert!(hdr.contains("units=inches"));

    let decoded = round_trip_read_stl(&plan.stl_bytes).expect("round trip binary STL");
    assert_eq!(decoded.len(), plan.total_triangles);
    let dev = measure_exact_deviation(&sphere_geom, &decoded).expect("sphere deviation");
    assert!(dev.max_vertex_error <= 1e-5);
    assert!(
        dev.max_chord_deviation <= 0.01,
        "sphere chord deviation {} > 0.01",
        dev.max_chord_deviation
    );
}

#[test]
fn box_exports_12_triangles_closed_without_open_warning() {
    let box_obj = ExportObjectInputV1 {
        operand: op(2),
        name: String::from("box_solid"),
        geometry: ExactGeometry::axis_aligned_box([0.0, 0.0, 0.0], [4.0, 5.0, 6.0]),
        viewport_mesh: None,
    };
    let (mut drv, begin_step) = Driver::begin(vec![box_obj], StlExportOptionsV1::default());
    assert!(matches!(
        begin_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfigureOptions,
            ..
        }
    ));
    let done = drv.feed(ParsedInputV1::Enter);
    let plan = match done.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(plan.total_triangles, 12);
    assert!(!plan.has_open_meshes);
    assert_eq!(plan.total_open_edge_count, 0);
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
}

#[test]
fn open_surface_warns_cancel_writes_nothing_and_export_anyway_writes_stl() {
    let open_obj = ExportObjectInputV1 {
        operand: op(3),
        name: String::from("open_patch"),
        geometry: ExactGeometry::PlanePatch {
            origin: [0.0, 0.0, 0.0],
            u_axis: [2.0, 0.0, 0.0],
            v_axis: [0.0, 3.0, 0.0],
        },
        viewport_mesh: None,
    };

    // Case 1: Cancel at open-mesh warning -> Cancelled, nothing written, options persisted.
    let (mut drv_cancel, _) = Driver::begin(
        vec![open_obj.clone()],
        StlExportOptionsV1 {
            export_open_objects: false,
            ..StlExportOptionsV1::default()
        },
    );
    drv_cancel.feed(ParsedInputV1::SetFileType(StlFileTypeV1::Ascii));
    drv_cancel.feed(ParsedInputV1::SetUnitsLabel(String::from("centimeters")));
    let warn_step = drv_cancel.feed(ParsedInputV1::ConfirmExport);
    match &warn_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert_eq!(*prompt, FamilyPromptV1::ConfirmOpenMesh);
            assert_eq!(
                diagnostic.as_ref().map(|d| d.code),
                Some(ErrorCodeV1::OpenMeshWarning)
            );
            assert_eq!(actions, &vec![ActionV1::ExportAnyway, ActionV1::Cancel]);
        }
        other => panic!("expected ConfirmOpenMesh, got {other:?}"),
    }
    let cancel_step = drv_cancel.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel_step.outcome, StepOutcomeV1::Cancelled);
    assert!(drv_cancel.session.is_closed());
    assert_eq!(drv_cancel.session.options().file_type, StlFileTypeV1::Ascii);
    assert_eq!(drv_cancel.session.options().units_label, "centimeters");

    // Case 2: Choose ExportAnyway -> Ready with STL bytes and open-mesh metadata.
    let (mut drv_anyway, _) = Driver::begin(
        vec![open_obj.clone()],
        StlExportOptionsV1 {
            export_open_objects: false,
            ..StlExportOptionsV1::default()
        },
    );
    drv_anyway.feed(ParsedInputV1::Text(String::from("FileType=Ascii")));
    let warn_step = drv_anyway.feed(ParsedInputV1::ConfirmExport);
    assert!(matches!(
        warn_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfirmOpenMesh,
            ..
        }
    ));
    let done = drv_anyway.feed(ParsedInputV1::ExportAnyway);
    let plan = match done.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert!(plan.has_open_meshes);
    assert_eq!(plan.total_open_edge_count, 4);
    assert_eq!(plan.total_triangles, 2);
    assert_eq!(plan.file_type, StlFileTypeV1::Ascii);
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(!plan.stl_bytes.is_empty());

    // Case 3: ExportOpenObjects=true skips the confirmation warning.
    let (mut drv_direct, _) = Driver::begin(vec![open_obj], StlExportOptionsV1::default());
    drv_direct.feed(ParsedInputV1::SetExportOpenObjects(true));
    let direct_done = drv_direct.feed(ParsedInputV1::ConfirmExport);
    assert!(matches!(direct_done.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn cancel_at_any_prompt_leaves_document_unchanged_and_persists_options() {
    // Cancel at SelectObjects.
    let (mut drv1, _) = Driver::begin(Vec::new(), StlExportOptionsV1::default());
    drv1.feed(ParsedInputV1::SetTolerance(0.005));
    drv1.feed(ParsedInputV1::SetMaxAngleDeg(Some(7.5)));
    drv1.feed(ParsedInputV1::SetMaxAspectRatio(Some(3.0)));
    drv1.feed(ParsedInputV1::SetMinEdgeLength(Some(0.02)));
    drv1.feed(ParsedInputV1::SetMaxEdgeLength(Some(2.0)));
    let s1 = drv1.feed(ParsedInputV1::Cancel);
    assert_eq!(s1.outcome, StepOutcomeV1::Cancelled);
    assert!(drv1.session.is_closed());
    assert_eq!(drv1.session.options().tolerance, 0.005);
    assert_eq!(drv1.session.options().max_angle_deg, Some(7.5));
    assert_eq!(drv1.session.options().max_aspect_ratio, Some(3.0));
    assert_eq!(drv1.session.options().min_edge_length, Some(0.02));
    assert_eq!(drv1.session.options().max_edge_length, Some(2.0));

    // Cancel at ConfigureOptions (also check persisted options carry across sessions).
    let persisted = drv1.session.options().clone();
    let box_obj = ExportObjectInputV1 {
        operand: op(4),
        name: String::from("b"),
        geometry: ExactGeometry::axis_aligned_box([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]),
        viewport_mesh: None,
    };
    let (mut drv2, _) = Driver::begin(vec![box_obj], persisted.clone());
    assert_eq!(drv2.session.options(), &persisted);
    let s2 = drv2.feed(ParsedInputV1::Cancel);
    assert_eq!(s2.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(drv2.session.options(), &persisted);
}

#[test]
fn non_finite_and_invalid_options_preserve_session_and_watermark() {
    let box_obj = ExportObjectInputV1 {
        operand: op(5),
        name: String::from("b"),
        geometry: ExactGeometry::axis_aligned_box([0.0, 0.0, 0.0], [2.0, 2.0, 2.0]),
        viewport_mesh: None,
    };
    let (mut drv, _) = Driver::begin(vec![box_obj], StlExportOptionsV1::default());

    // Non-finite scalar is rejected without advancing request_id watermark.
    let err = drv
        .try_feed(ParsedInputV1::SetTolerance(f64::NAN))
        .expect_err("NaN tolerance must fail");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(drv.session.correlation().request_id, 1);

    // Retryable out-of-range tolerance keeps session open at ConfigureOptions.
    let retry_step = drv.feed(ParsedInputV1::SetTolerance(-1.0));
    match retry_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::ConfigureOptions);
            assert_eq!(diag.code, ErrorCodeV1::InvalidOption);
            assert!(diag.retryable);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }
    assert_eq!(drv.session.options().tolerance, 0.01);

    // Valid tolerance succeeds right after.
    drv.feed(ParsedInputV1::SetTolerance(0.02));
    assert_eq!(drv.session.options().tolerance, 0.02);
}

#[test]
fn export_anyway_rejects_stale_revision_and_bounds_warning_diagnostic() {
    let open_a = ExportObjectInputV1 {
        operand: op(10),
        name: "A".repeat(10_000),
        geometry: ExactGeometry::PlanePatch {
            origin: [0.0, 0.0, 0.0],
            u_axis: [1.0, 0.0, 0.0],
            v_axis: [0.0, 1.0, 0.0],
        },
        viewport_mesh: None,
    };
    let open_b = ExportObjectInputV1 {
        operand: op(11),
        name: "B".repeat(10_000),
        geometry: ExactGeometry::PlanePatch {
            origin: [2.0, 0.0, 0.0],
            u_axis: [1.0, 0.0, 0.0],
            v_axis: [0.0, 1.0, 0.0],
        },
        viewport_mesh: None,
    };

    let (mut drv, _) = Driver::begin(vec![open_a, open_b], StlExportOptionsV1::default());
    let warn = drv.feed(ParsedInputV1::ConfirmExport);
    match &warn.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfirmOpenMesh,
            diagnostic: Some(diag),
            actions,
        } => {
            assert!(diag.diagnostic.len() <= MAX_TEXT_BYTES);
            assert_eq!(actions, &vec![ActionV1::ExportAnyway, ActionV1::Cancel]);
        }
        other => panic!("expected ConfirmOpenMesh, got {other:?}"),
    }

    // Feed ExportAnyway with an incremented document_revision -> must refuse StaleRevision.
    let stale_err = drv
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: CorrelationV1 {
                session_id: SESSION,
                request_id: drv.next_request,
                document_id: DOCUMENT,
                document_revision: REVISION + 1,
            },
            value: ParsedInputV1::ExportAnyway,
        })
        .expect_err("document revision advance before ExportAnyway must be rejected");
    assert_eq!(stale_err.code, ErrorCodeV1::StaleRevision);
}
