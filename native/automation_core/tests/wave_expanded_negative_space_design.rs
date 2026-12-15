use narwhal_automation::{
    catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling::{Action, Batch, BooleanKind, Context, Mode, Ticket},
    narwhal_workflow_json,
    negative_space_design::{
        CutterSpec, MAX_CUTTERS, MAX_EXPANDED_STEPS, MCP_TOOL_NAME, NegativeSpaceDesign,
        OutputMode, TOOL_NAME, verify_subtraction_receipt,
    },
    provider::{Provider, ToolCall, ToolResult},
    resume_capsule::{ResumeCapsule, ResumeDocumentState},
};
use serde_json::{Map, Value, json};
use std::f64::consts::PI;

const BLOCK_UUID: &str = "11111111-1111-4111-8111-111111111111";
const OUTPUT_UUID: &str = "22222222-2222-4222-8222-222222222222";

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fake-local".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn context(doc: &str, fp_char: char, undo_top_serial: u64) -> Context {
    Context {
        document_session: doc.into(),
        fingerprint: std::iter::repeat_n(fp_char, 64).collect(),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial,
    }
}

fn two_hole_design(mode: OutputMode) -> NegativeSpaceDesign {
    NegativeSpaceDesign {
        label: "Two through holes".into(),
        source_id: BLOCK_UUID.into(),
        output_name: "Drilled Block".into(),
        output_mode: mode,
        cutters: vec![
            CutterSpec {
                kind: "cylinder".into(),
                name: None,
                center: [3.0, 5.0, 0.0],
                axis: [0.0, 0.0, 1.0],
                radius: 1.0,
                height: 4.0,
                translation: [0.0, 0.0, 0.0],
            },
            CutterSpec {
                kind: "cylinder".into(),
                name: None,
                center: [7.0, 5.0, 0.0],
                axis: [0.0, 0.0, 1.0],
                radius: 1.0,
                height: 4.0,
                translation: [0.0, 0.0, 0.0],
            },
        ],
    }
}

fn raw_tool_reply(call_id: &str, name: &str, args: &Value) -> String {
    json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string()
                    }
                }]
            }
        }],
        "usage": {"completion_tokens": 32}
    })
    .to_string()
}

fn workflow_json(handle: u64, request: Value) -> Result<Value, String> {
    let raw = request.to_string();
    let mut out = vec![0u8; 524_288];
    let n = unsafe {
        narwhal_workflow_json(handle, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
    };
    assert!(n != 0, "empty FFI response");
    let text = String::from_utf8(out[..n.unsigned_abs()].to_vec()).unwrap();
    if n > 0 {
        Ok(serde_json::from_str(&text).unwrap())
    } else {
        Err(text)
    }
}

/// Independent closed-form volume of two vertical cylinders of radius `r` and
/// height `h` subtracted from a `[0,10]x[0,10]x[0,4]` block (assuming both
/// cylinders lie strictly inside the block and span `z in [0, 4]`).
fn independent_two_cylinder_cut_volume(c1: [f64; 3], c2: [f64; 3], r: f64, h: f64) -> f64 {
    let dx = c2[0] - c1[0];
    let dy = c2[1] - c1[1];
    let d = (dx * dx + dy * dy).sqrt();
    let overlap_area = if d >= 2.0 * r {
        0.0
    } else if d <= 1e-12 {
        PI * r * r
    } else {
        2.0 * r * r * (d / (2.0 * r)).acos() - 0.5 * d * (4.0 * r * r - d * d).sqrt()
    };
    let union_cut_volume = (2.0 * PI * r * r - overlap_area) * h;
    400.0 - union_cut_volume
}

#[test]
fn two_through_cutters_compile_literal_recipe_tree_copy_and_replace() {
    let expected_volume = 400.0 - 8.0 * PI;

    for mode in [OutputMode::Copy, OutputMode::Replace] {
        let batch = two_hole_design(mode).compile(0.001).unwrap();
        assert_eq!(batch.label, "Two through holes");
        assert_eq!(batch.targets(), vec![BLOCK_UUID.to_string()]);
        assert_eq!(batch.steps.len(), 4);

        // Literal step IDs and publication flags: unpublished cutters and intermediate diff.
        let ids: Vec<&str> = batch.steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["cutter_1", "diff_1", "cutter_2", "diff_2"]);
        let publish_flags: Vec<bool> = batch.steps.iter().map(|s| s.publish).collect();
        assert_eq!(publish_flags, vec![false, false, false, true]);

        // Literal replacement semantics: copy uses replace=None; replace uses Some(source_id).
        assert_eq!(batch.steps[0].replace, None);
        assert_eq!(batch.steps[1].replace, None);
        assert_eq!(batch.steps[2].replace, None);
        assert_eq!(
            batch.steps[3].replace,
            match mode {
                OutputMode::Copy => None,
                OutputMode::Replace => Some(BLOCK_UUID.to_string()),
            }
        );
        assert_eq!(batch.steps[3].name, "Drilled Block");

        // Literal center sequence + independent two-distinct-hole volume check.
        let mut centers = Vec::new();
        for step in &batch.steps {
            if let Action::Cylinder {
                center,
                radius,
                height,
            } = &step.action
            {
                assert_eq!(*radius, 1.0);
                assert_eq!(*height, 4.0);
                centers.push(*center);
            }
        }
        assert_eq!(centers, vec![[3.0, 5.0, 0.0], [7.0, 5.0, 0.0]]);
        let analytic_volume = independent_two_cylinder_cut_volume(centers[0], centers[1], 1.0, 4.0);
        assert!(
            (analytic_volume - expected_volume).abs() < 1e-9,
            "expected two distinct holes volume {expected_volume}, got {analytic_volume}"
        );

        // Exact Boolean Difference dependency chain via Action::references().
        assert_eq!(
            batch.steps[1].action,
            Action::Boolean {
                left: BLOCK_UUID.into(),
                right: "cutter_1".into(),
                kind: BooleanKind::Difference,
            }
        );
        assert_eq!(
            batch.steps[1].action.references(),
            vec![BLOCK_UUID, "cutter_1"]
        );
        assert_eq!(
            batch.steps[3].action,
            Action::Boolean {
                left: "diff_1".into(),
                right: "cutter_2".into(),
                kind: BooleanKind::Difference,
            }
        );
        assert_eq!(
            batch.steps[3].action.references(),
            vec!["diff_1", "cutter_2"]
        );
    }
}

#[test]
fn nonzero_translation_emits_unpublished_transform_step_before_boolean() {
    let design = NegativeSpaceDesign {
        label: "Translated hole".into(),
        source_id: BLOCK_UUID.into(),
        output_name: "Shifted Drilled Block".into(),
        output_mode: OutputMode::Copy,
        cutters: vec![
            CutterSpec {
                kind: "cylinder".into(),
                name: Some("Primary Bore".into()),
                center: [1.0, 5.0, 0.0],
                axis: [0.0, 0.0, 1.0],
                radius: 1.0,
                height: 4.0,
                translation: [2.0, 0.0, 0.0],
            },
            CutterSpec {
                kind: "cylinder".into(),
                name: None,
                center: [7.0, 5.0, 0.0],
                axis: [0.0, 0.0, 1.0],
                radius: 1.0,
                height: 4.0,
                translation: [0.0, 0.0, 0.0],
            },
        ],
    };

    let batch = design.compile(0.001).unwrap();
    let ids: Vec<&str> = batch.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["cutter_1", "cutter_1_xform", "diff_1", "cutter_2", "diff_2"]
    );
    assert_eq!(batch.steps[0].name, "Primary Bore");
    assert!(!batch.steps[1].publish);
    assert_eq!(batch.steps[1].replace, None);
    assert_eq!(
        batch.steps[1].action,
        Action::Transform {
            source: "cutter_1".into(),
            translation: [2.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            center: [1.0, 5.0, 0.0],
            rotation_degrees: 0.0,
            axis: [0.0, 0.0, 1.0],
        }
    );
    assert_eq!(
        batch.steps[2].action,
        Action::Boolean {
            left: BLOCK_UUID.into(),
            right: "cutter_1_xform".into(),
            kind: BooleanKind::Difference,
        }
    );
    assert!(batch.steps[4].publish);
}

#[test]
fn absent_subtraction_is_refused_and_valid_two_hole_receipt_passes() {
    let batch = two_hole_design(OutputMode::Copy).compile(0.001).unwrap();
    let expected_volume = 400.0 - 8.0 * PI;

    let valid_receipt = json!({
        "applied": true,
        "label": "Two through holes",
        "objects": [{
            "step": "diff_2",
            "object_id": OUTPUT_UUID,
            "name": "Drilled Block",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 4.0]],
            "volume": expected_volume,
            "faces": {"PLANE": 6, "CYLINDER": 2}
        }]
    });
    let verified = verify_subtraction_receipt(&batch, 400.0, &valid_receipt, 0.001).unwrap();
    assert_eq!(verified["verified"], true);
    assert_eq!(verified["airtight"], true);
    assert!((verified["removed_volume"].as_f64().unwrap() - 8.0 * PI).abs() < 1e-9);

    // Absent subtraction: cutter missed the solid, volume unchanged (400.0) -> MUST refuse.
    let absent_receipt = json!({
        "applied": true,
        "label": "Two through holes",
        "objects": [{
            "step": "diff_2",
            "object_id": OUTPUT_UUID,
            "name": "Drilled Block",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 4.0]],
            "volume": 400.0
        }]
    });
    assert_eq!(
        verify_subtraction_receipt(&batch, 400.0, &absent_receipt, 0.001).unwrap_err(),
        "absent_subtraction_not_reported_as_hole"
    );

    // Non-airtight shell -> refused.
    let open_receipt = json!({
        "applied": true,
        "label": "Two through holes",
        "objects": [{
            "step": "diff_2",
            "object_id": OUTPUT_UUID,
            "name": "Drilled Block",
            "valid": true,
            "solid": true,
            "airtight": false,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 4.0]],
            "volume": expected_volume
        }]
    });
    assert_eq!(
        verify_subtraction_receipt(&batch, 400.0, &open_receipt, 0.001).unwrap_err(),
        "solid_validation_failed"
    );

    // Live check_modeling_receipt & Gate::publication path: box [0,10]^3 with non-intersecting
    // cutter at [20,20,-1] (0 CYLINDER faces) must be refused BEFORE commit; intersecting cutter
    // at [5,5,-1] (1 CYLINDER face, volume 1000 - 10*PI) must succeed.
    let miss_design = NegativeSpaceDesign {
        label: "Non-intersecting cutter".into(),
        source_id: BLOCK_UUID.into(),
        output_name: "Missed Box".into(),
        output_mode: OutputMode::Copy,
        cutters: vec![CutterSpec {
            kind: "cylinder".into(),
            name: None,
            center: [20.0, 20.0, -1.0],
            axis: [0.0, 0.0, 1.0],
            radius: 1.0,
            height: 12.0,
            translation: [0.0, 0.0, 0.0],
        }],
    };
    let miss_batch = miss_design.compile(0.001).unwrap();
    let unchanged_box_receipt = json!({
        "applied": true,
        "label": "Non-intersecting cutter",
        "objects": [{
            "step": "diff_1",
            "object_id": OUTPUT_UUID,
            "name": "Missed Box",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]],
            "source_volume": 1000.0,
            "volume": 1000.0,
            "face_types": {"PLANE": 6}
        }]
    });
    assert_eq!(
        miss_batch
            .check_output(&unchanged_box_receipt, 0.001)
            .unwrap_err(),
        "absent_subtraction_not_reported_as_hole"
    );
    let miss_ffi = workflow_json(
        0,
        json!({
            "op": "check_modeling_receipt",
            "batch": miss_batch,
            "output": unchanged_box_receipt,
            "tolerance": 0.001,
            "require_planar": false
        }),
    )
    .unwrap();
    assert_eq!(miss_ffi["status"], "failed");
    assert_eq!(miss_ffi["code"], "absent_subtraction_not_reported_as_hole");

    let box_missing_source_vol_receipt = json!({
        "applied": true,
        "label": "Non-intersecting cutter",
        "objects": [{
            "step": "diff_1",
            "object_id": OUTPUT_UUID,
            "name": "Missed Box",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]],
            "volume": 1000.0,
            "face_types": {"PLANE": 6}
        }]
    });
    assert_eq!(
        miss_batch
            .check_output(&box_missing_source_vol_receipt, 0.001)
            .unwrap_err(),
        "subtraction_evidence_unavailable"
    );

    let hit_design = NegativeSpaceDesign {
        label: "Intersecting cutter".into(),
        source_id: BLOCK_UUID.into(),
        output_name: "Drilled Cube".into(),
        output_mode: OutputMode::Copy,
        cutters: vec![CutterSpec {
            kind: "cylinder".into(),
            name: None,
            center: [5.0, 5.0, -1.0],
            axis: [0.0, 0.0, 1.0],
            radius: 1.0,
            height: 12.0,
            translation: [0.0, 0.0, 0.0],
        }],
    };
    let hit_batch = hit_design.compile(0.001).unwrap();
    let drilled_cube_receipt = json!({
        "applied": true,
        "label": "Intersecting cutter",
        "source_volume": 1000.0,
        "objects": [{
            "step": "diff_1",
            "object_id": OUTPUT_UUID,
            "name": "Drilled Cube",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]],
            "volume": 1000.0 - 10.0 * PI,
            "face_types": {"PLANE": 6, "CYLINDER": 1}
        }]
    });
    assert!(hit_batch.check_output(&drilled_cube_receipt, 0.001).is_ok());
    assert_eq!(
        workflow_json(
            0,
            json!({
                "op": "check_modeling_receipt",
                "batch": hit_batch,
                "output": drilled_cube_receipt,
                "tolerance": 0.001,
                "require_planar": false
            }),
        )
        .unwrap()["status"],
        "modeling_geometry_checked"
    );

    // Regression (a): cylindrical stock (already has CYLINDER:1) with a non-intersecting cutter
    // (volume unchanged relative to source_volume) must still be refused.
    let cyl_stock_miss_receipt = json!({
        "applied": true,
        "label": "Non-intersecting cutter",
        "objects": [{
            "step": "diff_1",
            "object_id": OUTPUT_UUID,
            "name": "Missed Cylinder Stock",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[-5.0, -5.0, 0.0], [5.0, 5.0, 4.0]],
            "source_volume": 100.0 * PI,
            "volume": 100.0 * PI,
            "face_types": {"PLANE": 2, "CYLINDER": 1}
        }]
    });
    assert_eq!(
        miss_batch
            .check_output(&cyl_stock_miss_receipt, 0.001)
            .unwrap_err(),
        "absent_subtraction_not_reported_as_hole"
    );

    // Regression (b): legitimate planar-cap cylinder trim removes real volume and leaves
    // face_types: {"PLANE": 6} (0 CYLINDER faces) -> must be accepted when source_volume decreased.
    let planar_cap_trim_receipt = json!({
        "applied": true,
        "label": "Intersecting cutter",
        "objects": [{
            "step": "diff_1",
            "object_id": OUTPUT_UUID,
            "name": "Planar-Cap Trimmed Box",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 6.0]],
            "source_volume": 1000.0,
            "volume": 600.0,
            "face_types": {"PLANE": 6}
        }]
    });
    assert!(
        hit_batch
            .check_output(&planar_cap_trim_receipt, 0.001)
            .is_ok()
    );

    let run_gate_publication = |id_base: u64, design: NegativeSpaceDesign, receipt: Value| {
        let b = binding("doc-sub-gate");
        let ctx = context("doc-sub-gate", 'c', id_base);
        let mut conv = Conversation::new(id_base, b.clone()).unwrap();
        let staged = conv
            .external_negative_space_design(
                b.clone(),
                format!("req_sub_{id_base}"),
                design,
                ctx.clone(),
            )
            .unwrap();
        let tk: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
        conv.decide_modeling(tk.clone(), b.clone(), ctx.clone(), true)
            .unwrap();
        conv.consume_modeling(tk.clone(), b.clone(), ctx).unwrap();
        conv.modeling_publication(tk, b, receipt, false)
    };

    // Regression (c): cylindrical stock (already has CYLINDER:1) + disjoint cutter with
    // missing source_volume MUST fail closed across check_output, FFI, and Gate::publication.
    let cyl_stock_missing_source_vol = json!({
        "applied": true,
        "label": "Non-intersecting cutter",
        "objects": [{
            "step": "diff_1",
            "object_id": OUTPUT_UUID,
            "name": "Missed Cylinder Stock",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[-5.0, -5.0, 0.0], [5.0, 5.0, 4.0]],
            "volume": 100.0 * PI,
            "face_types": {"PLANE": 2, "CYLINDER": 1}
        }]
    });
    assert_eq!(
        miss_batch
            .check_output(&cyl_stock_missing_source_vol, 0.001)
            .unwrap_err(),
        "subtraction_evidence_unavailable"
    );
    let cyl_missing_sv_ffi = workflow_json(
        0,
        json!({
            "op": "check_modeling_receipt",
            "batch": miss_batch,
            "output": cyl_stock_missing_source_vol,
            "tolerance": 0.001,
            "require_planar": false
        }),
    )
    .unwrap();
    assert_eq!(cyl_missing_sv_ffi["status"], "failed");
    assert_eq!(
        cyl_missing_sv_ffi["code"],
        "subtraction_evidence_unavailable"
    );
    assert_eq!(
        run_gate_publication(101, miss_design.clone(), cyl_stock_missing_source_vol).unwrap_err(),
        "subtraction_evidence_unavailable"
    );

    // Regression (d): cylindrical stock + disjoint cutter with missing source_volume AND
    // missing face_types MUST fail closed across check_output, FFI, and Gate::publication.
    let cyl_stock_missing_all_evidence = json!({
        "applied": true,
        "label": "Non-intersecting cutter",
        "objects": [{
            "step": "diff_1",
            "object_id": OUTPUT_UUID,
            "name": "Missed Cylinder Stock No Faces",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[-5.0, -5.0, 0.0], [5.0, 5.0, 4.0]],
            "volume": 100.0 * PI
        }]
    });
    assert_eq!(
        miss_batch
            .check_output(&cyl_stock_missing_all_evidence, 0.001)
            .unwrap_err(),
        "subtraction_evidence_unavailable"
    );
    let cyl_missing_all_ffi = workflow_json(
        0,
        json!({
            "op": "check_modeling_receipt",
            "batch": miss_batch,
            "output": cyl_stock_missing_all_evidence,
            "tolerance": 0.001,
            "require_planar": false
        }),
    )
    .unwrap();
    assert_eq!(cyl_missing_all_ffi["status"], "failed");
    assert_eq!(
        cyl_missing_all_ffi["code"],
        "subtraction_evidence_unavailable"
    );
    assert_eq!(
        run_gate_publication(102, miss_design, cyl_stock_missing_all_evidence).unwrap_err(),
        "subtraction_evidence_unavailable"
    );

    // Genuine material-removal controls on cylindrical stock (with and without face_types):
    let cyl_stock_genuine_removal = json!({
        "applied": true,
        "label": "Intersecting cutter",
        "objects": [{
            "step": "diff_1",
            "object_id": OUTPUT_UUID,
            "name": "Drilled Cylinder Stock",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[-5.0, -5.0, 0.0], [5.0, 5.0, 4.0]],
            "source_volume": 100.0 * PI,
            "volume": 90.0 * PI,
            "face_types": {"PLANE": 2, "CYLINDER": 2}
        }]
    });
    assert!(
        hit_batch
            .check_output(&cyl_stock_genuine_removal, 0.001)
            .is_ok()
    );
    assert_eq!(
        workflow_json(
            0,
            json!({
                "op": "check_modeling_receipt",
                "batch": hit_batch,
                "output": cyl_stock_genuine_removal,
                "tolerance": 0.001,
                "require_planar": false
            }),
        )
        .unwrap()["status"],
        "modeling_geometry_checked"
    );
    assert!(run_gate_publication(103, hit_design, cyl_stock_genuine_removal).is_ok());

    let cyl_stock_genuine_removal_no_faces = json!({
        "applied": true,
        "label": "Intersecting cutter",
        "objects": [{
            "step": "diff_1",
            "object_id": OUTPUT_UUID,
            "name": "Drilled Cylinder Stock No Faces",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[-5.0, -5.0, 0.0], [5.0, 5.0, 4.0]],
            "source_volume": 100.0 * PI,
            "volume": 90.0 * PI
        }]
    });
    assert!(
        hit_batch
            .check_output(&cyl_stock_genuine_removal_no_faces, 0.001)
            .is_ok()
    );
}

#[test]
fn strict_refusals_for_unknown_fields_cutter_type_axis_and_step_limits() {
    // Unknown field at top level and inside cutter must fail deserialization.
    let unknown_top = json!({
        "label": "bad",
        "source_id": BLOCK_UUID,
        "output_name": "Out",
        "output_mode": "copy",
        "collision_solver": true,
        "cutters": [{"kind": "cylinder", "center": [3,5,0], "radius": 1, "height": 4}]
    });
    assert!(serde_json::from_value::<NegativeSpaceDesign>(unknown_top).is_err());

    let unknown_cutter_field = json!({
        "label": "bad",
        "source_id": BLOCK_UUID,
        "output_name": "Out",
        "output_mode": "copy",
        "cutters": [{"kind": "cylinder", "center": [3,5,0], "radius": 1, "height": 4, "array_count": 10}]
    });
    assert!(serde_json::from_value::<NegativeSpaceDesign>(unknown_cutter_field).is_err());

    // Unknown cutter types refused by name.
    for kind in ["cone", "sphere", "box", "extrusion", ""] {
        let mut d = two_hole_design(OutputMode::Copy);
        d.cutters[1].kind = kind.into();
        assert_eq!(d.compile(0.001).unwrap_err(), "unsupported_cutter_type");
    }

    // Unsupported axes refused by name (world +Z only).
    for axis in [
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, -1.0],
        [0.0, 0.0, 0.0],
        [0.1, 0.0, 1.0],
        [0.0, 0.0, 2.0],
    ] {
        let mut d = two_hole_design(OutputMode::Copy);
        d.cutters[0].axis = axis;
        assert_eq!(d.compile(0.001).unwrap_err(), "unsupported_cutter_axis");
    }

    // Empty cutters refused.
    let mut empty = two_hole_design(OutputMode::Copy);
    empty.cutters.clear();
    assert_eq!(empty.compile(0.001).unwrap_err(), "empty_cutter_motif");

    // 9 cutters (above 1..=8 cap) refused.
    let mut nine = two_hole_design(OutputMode::Copy);
    nine.cutters = (0..=MAX_CUTTERS)
        .map(|i| CutterSpec {
            kind: "cylinder".into(),
            name: None,
            center: [f64::from(i as u32) + 1.0, 5.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            radius: 0.25,
            height: 4.0,
            translation: [0.0, 0.0, 0.0],
        })
        .collect();
    assert_eq!(
        nine.compile(0.001).unwrap_err(),
        "cutter_count_out_of_bounds"
    );

    // >48-step expansion refused explicitly.
    let mut over_48 = two_hole_design(OutputMode::Copy);
    over_48.cutters = (0..25)
        .map(|i| CutterSpec {
            kind: "cylinder".into(),
            name: None,
            center: [f64::from(i as u32), 5.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            radius: 0.25,
            height: 4.0,
            translation: [0.0, 0.0, 0.0],
        })
        .collect();
    assert_eq!(
        over_48.compile(0.001).unwrap_err(),
        "negative_space_step_limit_exceeded"
    );
    assert_eq!(MAX_EXPANDED_STEPS, 48);

    // Explicit step-cap refusal on compile_with_step_limit.
    assert_eq!(
        two_hole_design(OutputMode::Copy)
            .compile_with_step_limit(0.001, 3)
            .unwrap_err(),
        "negative_space_step_limit_exceeded"
    );

    // Nil UUID and non-UUID source refused.
    let mut nil_source = two_hole_design(OutputMode::Copy);
    nil_source.source_id = "00000000-0000-0000-0000-000000000000".into();
    assert_eq!(
        nil_source.compile(0.001).unwrap_err(),
        "invalid_source_uuid"
    );

    let mut bad_dim = two_hole_design(OutputMode::Copy);
    bad_dim.cutters[0].radius = 0.0;
    assert_eq!(
        bad_dim.compile(0.001).unwrap_err(),
        "invalid_cutter_dimensions"
    );
}

#[test]
fn catalog_mcp_and_ffi_dispatch_compile_and_stage_cleanly() {
    assert!(
        catalog::agent_definitions()
            .iter()
            .any(|t| t.name == TOOL_NAME && t.parameters["additionalProperties"] == false)
    );
    assert!(catalog::definitions().iter().any(|t| t.name == TOOL_NAME));

    let design_json = serde_json::to_value(two_hole_design(OutputMode::Copy)).unwrap();
    let call = ToolCall {
        id: "call_ok".into(),
        name: TOOL_NAME.into(),
        arguments: design_json.as_object().unwrap().clone(),
    };
    assert!(catalog::validate(&call).is_ok());

    // MCP schema + validate_mcp
    let mcp_args: Map<String, Value> = serde_json::from_value(json!({
        "request_id": "req_ns_1",
        "design": design_json
    }))
    .unwrap();
    assert!(narwhal_automation::modeling::validate_mcp(MCP_TOOL_NAME, &mcp_args).is_ok());

    let bad_mcp_args: Map<String, Value> = serde_json::from_value(json!({
        "request_id": "req_ns_1",
        "design": design_json,
        "extra": true
    }))
    .unwrap();
    assert!(narwhal_automation::modeling::validate_mcp(MCP_TOOL_NAME, &bad_mcp_args).is_err());

    // Stateless FFI compile_negative_space_design
    let compiled = workflow_json(
        0,
        json!({
            "op": "compile_negative_space_design",
            "design": design_json,
            "tolerance": 0.001
        }),
    )
    .unwrap();
    assert_eq!(compiled["status"], "negative_space_compiled");
    assert_eq!(compiled["targets"], json!([BLOCK_UUID]));
    let batch: Batch = serde_json::from_value(compiled["batch"].clone()).unwrap();
    assert_eq!(batch.steps.len(), 4);

    // Stateless FFI verify_negative_space_receipt
    let receipt = json!({
        "applied": true,
        "label": "Two through holes",
        "objects": [{
            "step": "diff_2",
            "object_id": OUTPUT_UUID,
            "name": "Drilled Block",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 4.0]],
            "volume": 400.0 - 8.0 * PI
        }]
    });
    let verified = workflow_json(
        0,
        json!({
            "op": "verify_negative_space_receipt",
            "batch": compiled["batch"],
            "source_volume": 400.0,
            "output": receipt,
            "tolerance": 0.001
        }),
    )
    .unwrap();
    assert_eq!(verified["verified"], true);
}

#[test]
fn accepted_call_lifecycle_stale_cancel_replay_failure_and_capsule_controls() {
    let b = binding("doc-ns");
    let ctx_r1 = context("doc-ns", 'a', 1);
    let ctx_r2 = context("doc-ns", 'b', 2);
    let design_val = serde_json::to_value(two_hole_design(OutputMode::Replace)).unwrap();
    let expected_volume = 400.0 - 8.0 * PI;

    // 1. Happy path through Conversation -> stage_modeling -> decide -> consume -> publication -> results.
    let mut c = Conversation::new(1, b.clone()).unwrap();
    let ready = c
        .begin(
            b.clone(),
            Some("Drill two through holes in the block".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let completed = c.complete(
        tok.clone(),
        b.clone(),
        Some(raw_tool_reply("ns_call_1", TOOL_NAME, &design_val)),
        None,
    );
    assert_eq!(completed["status"], "tool_calls");

    let resolved = c.resolve_call(&tok, b.clone(), "ns_call_1").unwrap();
    assert_eq!(resolved["kind"], "negative_space_design");

    let staged = c
        .stage_modeling(tok.clone(), b.clone(), "ns_call_1".into(), ctx_r1.clone())
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let staged_batch: Batch = serde_json::from_value(staged["batch"].clone()).unwrap();
    assert_eq!(staged_batch.steps.len(), 4);
    assert_eq!(staged_batch.steps[3].replace, Some(BLOCK_UUID.to_string()));

    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();

    // Approve at R1, consume at R1, verify duplicate consume fails (no second drill).
    c.decide_modeling(ticket.clone(), b.clone(), ctx_r1.clone(), true)
        .unwrap();
    let consumed = c
        .consume_modeling(ticket.clone(), b.clone(), ctx_r1.clone())
        .unwrap();
    assert_eq!(consumed["status"], "modeling_consumed");
    assert!(
        c.consume_modeling(ticket.clone(), b.clone(), ctx_r1.clone())
            .is_err()
    );

    // Separate stale-context checks: R1 -> R2 refuses decide_modeling and consume_modeling.
    let mut stale_decide_conv = Conversation::new(11, b.clone()).unwrap();
    let sd_ready = stale_decide_conv
        .begin(b.clone(), Some("Drill".into()), Value::Null, 60_000, 2048)
        .unwrap();
    let sd_tok: Token = serde_json::from_value(sd_ready["token"].clone()).unwrap();
    let _ = stale_decide_conv.complete(
        sd_tok.clone(),
        b.clone(),
        Some(raw_tool_reply("ns_stale_decide", TOOL_NAME, &design_val)),
        None,
    );
    let sd_staged = stale_decide_conv
        .stage_modeling(sd_tok, b.clone(), "ns_stale_decide".into(), ctx_r1.clone())
        .unwrap();
    let sd_ticket: Ticket = serde_json::from_value(sd_staged["ticket"].clone()).unwrap();
    assert_eq!(
        stale_decide_conv
            .decide_modeling(sd_ticket, b.clone(), ctx_r2.clone(), true)
            .unwrap_err(),
        "modeling_context_stale"
    );

    let mut stale_consume_conv = Conversation::new(12, b.clone()).unwrap();
    let sc_ready = stale_consume_conv
        .begin(b.clone(), Some("Drill".into()), Value::Null, 60_000, 2048)
        .unwrap();
    let sc_tok: Token = serde_json::from_value(sc_ready["token"].clone()).unwrap();
    let _ = stale_consume_conv.complete(
        sc_tok.clone(),
        b.clone(),
        Some(raw_tool_reply("ns_stale_consume", TOOL_NAME, &design_val)),
        None,
    );
    let sc_staged = stale_consume_conv
        .stage_modeling(sc_tok, b.clone(), "ns_stale_consume".into(), ctx_r1.clone())
        .unwrap();
    let sc_ticket: Ticket = serde_json::from_value(sc_staged["ticket"].clone()).unwrap();
    stale_consume_conv
        .decide_modeling(sc_ticket.clone(), b.clone(), ctx_r1.clone(), true)
        .unwrap();
    assert_eq!(
        stale_consume_conv
            .consume_modeling(sc_ticket, b.clone(), ctx_r2.clone())
            .unwrap_err(),
        "modeling_context_stale"
    );

    // Record exact host publication receipt (replace keeps BLOCK_UUID).
    let pub_output = json!({
        "applied": true,
        "label": "Two through holes",
        "undo_serial": 2,
        "objects": [{
            "step": "diff_2",
            "object_id": BLOCK_UUID,
            "name": "Drilled Block",
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 4.0]],
            "source_volume": 400.0 - 4.0 * PI,
            "volume": expected_volume
        }]
    });
    c.modeling_publication(ticket.clone(), b.clone(), pub_output, false)
        .unwrap();
    let result_envelope = c.modeling_result(ticket).unwrap();
    let tool_result: ToolResult =
        serde_json::from_value(result_envelope["result"].clone()).unwrap();
    assert!(!tool_result.is_error);
    assert_eq!(tool_result.output["applied"], true);

    // Submitting tool results advances conversation; replaying same call_id later is refused.
    c.results(tok, b.clone(), vec![tool_result]).unwrap();

    // 2. Duplicate / replayed call_id in next turn must refuse (no second drill).
    let ready2 = c.begin(b.clone(), None, Value::Null, 60_000, 2048).unwrap();
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    let replay_out = c.complete(
        tok2,
        b.clone(),
        Some(raw_tool_reply("ns_call_1", TOOL_NAME, &design_val)),
        None,
    );
    assert_eq!(replay_out["status"], "failed");
    assert_eq!(replay_out["code"], "replayed_tool_call");

    // 3. Failed second cutter/boolean publication -> applied:false, no partial publication.
    let ready3 = c
        .begin(
            b.clone(),
            Some("Retry with different call id".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok3: Token = serde_json::from_value(ready3["token"].clone()).unwrap();
    let _ = c.complete(
        tok3.clone(),
        b.clone(),
        Some(raw_tool_reply("ns_call_fail", TOOL_NAME, &design_val)),
        None,
    );
    let staged_fail = c
        .stage_modeling(
            tok3.clone(),
            b.clone(),
            "ns_call_fail".into(),
            ctx_r1.clone(),
        )
        .unwrap();
    let ticket_fail: Ticket = serde_json::from_value(staged_fail["ticket"].clone()).unwrap();
    c.decide_modeling(ticket_fail.clone(), b.clone(), ctx_r1.clone(), true)
        .unwrap();
    c.consume_modeling(ticket_fail.clone(), b.clone(), ctx_r1.clone())
        .unwrap();
    c.modeling_publication(
        ticket_fail.clone(),
        b.clone(),
        json!({"code": "analytic_boolean_unavailable", "applied": false, "failed_step": "diff_2", "phase":"preparing", "rollback_confirmed":true}),
        true,
    )
    .unwrap();
    let fail_res: ToolResult =
        serde_json::from_value(c.modeling_result(ticket_fail).unwrap()["result"].clone()).unwrap();
    assert!(fail_res.is_error);
    assert_eq!(fail_res.output["applied"], false);
    assert_eq!(fail_res.output["code"], "analytic_boolean_unavailable");
    c.results(tok3, b.clone(), vec![fail_res]).unwrap();

    // 4. Cancel / session replacement (rebind) invalidates pending ticket.
    let ready4 = c
        .begin(
            b.clone(),
            Some("Stage then replace session".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok4: Token = serde_json::from_value(ready4["token"].clone()).unwrap();
    let _ = c.complete(
        tok4.clone(),
        b.clone(),
        Some(raw_tool_reply("ns_call_rebind", TOOL_NAME, &design_val)),
        None,
    );
    let staged4 = c
        .stage_modeling(tok4, b.clone(), "ns_call_rebind".into(), ctx_r1.clone())
        .unwrap();
    let ticket4: Ticket = serde_json::from_value(staged4["ticket"].clone()).unwrap();
    let b_new = binding("doc-ns-replaced");
    c.rebind(b_new.clone()).unwrap();
    assert_eq!(
        c.decide_modeling(ticket4, b_new, ctx_r1.clone(), true)
            .unwrap_err(),
        "stale_modeling_ticket"
    );

    // 5. External MCP dispatch + duplicate request_id refusal.
    let mut mcp_conv = Conversation::new(2, b.clone()).unwrap();
    let ext = mcp_conv
        .external_negative_space_design(
            b.clone(),
            "mcp_req_1".into(),
            two_hole_design(OutputMode::Copy),
            ctx_r1.clone(),
        )
        .unwrap();
    assert_eq!(ext["status"], "modeling_review_required");
    let ext_ticket: Ticket = serde_json::from_value(ext["ticket"].clone()).unwrap();
    mcp_conv
        .decide_modeling(ext_ticket, b.clone(), ctx_r1.clone(), false)
        .unwrap();
    let ext_polled = mcp_conv
        .external_modeling_result(b.clone(), "mcp_req_1".into())
        .unwrap();
    assert_eq!(ext_polled["status"], "finished");
    assert_eq!(ext_polled["result"]["output"]["applied"], false);
    assert_eq!(
        mcp_conv
            .external_negative_space_design(
                b.clone(),
                "mcp_req_1".into(),
                two_hole_design(OutputMode::Copy),
                ctx_r1.clone(),
            )
            .unwrap_err(),
        "modeling_call_replayed"
    );

    // 6. Exported/imported resume capsule carries zero tickets, approval, or Build consent.
    let mut build_conv = Conversation::new(3, b.clone()).unwrap();
    build_conv.modeling_mode(Mode::Build).unwrap();
    let capsule = build_conv
        .export_resume_capsule(
            Some(ctx_r1.fingerprint.clone()),
            Some("Millimeters".into()),
            Some(1),
            vec![],
        )
        .unwrap();
    let capsule_json = capsule.to_json().unwrap();
    let parsed = ResumeCapsule::parse_json(&capsule_json).unwrap();
    let mut fresh = Conversation::new(4, b.clone()).unwrap();
    let resumed = fresh
        .resume_from_capsule(
            b.clone(),
            parsed,
            ResumeDocumentState {
                document_context: "doc-ns".into(),
                document_fingerprint: ctx_r1.fingerprint.clone(),
                units: "Millimeters".into(),
                undo_top_serial: Some(1),
                existing_object_ids: vec![BLOCK_UUID.into()],
                existing_object_ids_complete: Some(true),
                current_read_verified: true,
            },
        )
        .unwrap();
    assert_eq!(resumed["authority_carried"], false);
    assert_eq!(resumed["requires_fresh_authority"], true);
    // Staging a negative-space design on the resumed session must still require human review (never Build).
    let resumed_ext = fresh
        .external_negative_space_design(
            b.clone(),
            "mcp_after_capsule".into(),
            two_hole_design(OutputMode::Copy),
            ctx_r1,
        )
        .unwrap();
    assert_eq!(resumed_ext["status"], "modeling_review_required");
    assert_eq!(resumed_ext["mode"], "review");
}

#[test]
fn unpublished_boolean_step_requires_its_own_material_removal_evidence() {
    let batch = two_hole_design(OutputMode::Copy).compile(0.001).unwrap();
    assert!(
        !batch
            .steps
            .iter()
            .find(|s| s.id == "diff_1")
            .unwrap()
            .publish
    );
    let check = |step_id: &str, fact: Value, tolerance: f64| {
        workflow_json(
            0,
            json!({"op":"check_modeling_step", "batch":batch,
            "step_id":step_id, "fact":fact, "tolerance":tolerance}),
        )
        .unwrap()
    };
    assert_eq!(
        check(
            "diff_1",
            json!({"source_volume":1000.0,"volume":1000.0}),
            0.001
        )["code"],
        "absent_subtraction_not_reported_as_hole"
    );
    assert_eq!(
        check("diff_1", json!({"volume":990.0}), 0.001)["code"],
        "subtraction_evidence_unavailable"
    );
    assert_eq!(
        check(
            "diff_1",
            json!({"source_volume":1000.0,"volume":990.0}),
            0.001
        )["status"],
        "modeling_step_checked"
    );
    assert_eq!(
        check("unknown", json!({}), 0.001)["code"],
        "unknown_modeling_step"
    );
    assert_eq!(check("diff_1", json!({}), 0.0)["code"], "invalid_tolerance");
}
