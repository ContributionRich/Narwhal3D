//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration acceptance tests for Issue #1048 (`document_settings` action,
//! tolerance/unit validation, scaling-factor planning, approval-card summary,
//! ImpactReport, capability manifest, external MCP validation, and receipt
//! verification).
//!
//! Public crate API & `narwhal_workflow_json` C ABI only; no host or kernel mocks.

use narwhal_automation::{
    capability_manifest::{self, HostHooks, ManifestRequest},
    conversation::{Binding, Config, Conversation, Token},
    document_settings::{
        CurrentDocumentSettings, approval_summary, canonical_unit_system, check_receipt,
        plan_settings, scale_factor,
    },
    impact_report::{self, ImpactKind},
    modeling::{self, Action, Batch, Context, Gate, Mode, Step, Ticket},
    narwhal_workflow_json,
    provider::Provider,
    scoped_authority::{ScopeGrantSpec, ScopeState},
};
use serde_json::{Value, json};

const UUID_A: &str = "00000000-0000-0000-0000-00000000000a";

fn ffi(handle: u64, payload: Value) -> Value {
    let input = serde_json::to_vec(&payload).expect("serialize ffi payload");
    let mut output = vec![0u8; 524_288];
    let written = unsafe {
        narwhal_workflow_json(
            handle,
            input.as_ptr(),
            input.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(written > 0, "narwhal_workflow_json returned {written}");
    serde_json::from_slice(&output[..written as usize]).expect("valid json response")
}

fn context(units: &str, tolerance: f64, undo_top_serial: u64) -> Context {
    Context {
        document_session: "doc-1048".into(),
        fingerprint: "f".repeat(64),
        units: units.into(),
        tolerance,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial,
    }
}

fn owner() -> Token {
    Token {
        conversation: 1,
        generation: 1,
        request: 1,
    }
}

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture-model".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn settings_batch(
    label: &str,
    unit_system: Option<&str>,
    scale_geometry: Option<bool>,
    absolute_tolerance: Option<f64>,
    angle_tolerance_degrees: Option<f64>,
    relative_tolerance: Option<f64>,
) -> Batch {
    Batch {
        label: label.into(),
        steps: vec![Step {
            id: "doc_settings".into(),
            name: "Document settings".into(),
            publish: true,
            replace: None,
            action: Action::DocumentSettings {
                unit_system: unit_system.map(str::to_string),
                scale_geometry,
                absolute_tolerance,
                angle_tolerance_degrees,
                relative_tolerance,
            },
        }],
    }
}

#[test]
fn validation_refuses_out_of_range_tolerances_and_unknown_units_by_name() {
    for bad_abs in [0.0, -0.01, f64::NAN, f64::INFINITY, 1e-13, 1.1e6] {
        let batch = settings_batch("Bad abs", None, None, Some(bad_abs), None, None);
        assert_eq!(
            batch.validate(0.01),
            Err("invalid_absolute_tolerance"),
            "abs={bad_abs:?}"
        );
    }
    for bad_angle in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e-7, 90.5, 180.0] {
        let batch = settings_batch("Bad angle", None, None, None, Some(bad_angle), None);
        assert_eq!(
            batch.validate(0.01),
            Err("invalid_angle_tolerance"),
            "angle={bad_angle:?}"
        );
    }
    for bad_rel in [0.0, -0.1, f64::NAN, f64::INFINITY, 1e-10, 1.05] {
        let batch = settings_batch("Bad rel", None, None, None, None, Some(bad_rel));
        assert_eq!(
            batch.validate(0.01),
            Err("invalid_relative_tolerance"),
            "rel={bad_rel:?}"
        );
    }

    assert_eq!(
        settings_batch(
            "Unknown unit",
            Some("Furlongs"),
            Some(true),
            None,
            None,
            None
        )
        .validate(0.01),
        Err("unknown_unit_system")
    );
    assert_eq!(
        settings_batch(
            "None placeholder",
            Some("None"),
            Some(false),
            None,
            None,
            None
        )
        .validate(0.01),
        Err("non_unit_placeholder")
    );
    assert_eq!(
        settings_batch(
            "Unset placeholder",
            Some("Unset"),
            Some(false),
            None,
            None,
            None
        )
        .validate(0.01),
        Err("non_unit_placeholder")
    );
    assert_eq!(
        settings_batch(
            "Custom unit",
            Some("CustomUnits"),
            Some(false),
            None,
            None,
            None
        )
        .validate(0.01),
        Err("custom_units_unsupported")
    );
    assert_eq!(
        settings_batch("Empty", None, None, None, None, None).validate(0.01),
        Err("empty_document_settings_update")
    );
    assert_eq!(
        settings_batch(
            "Scale without unit",
            None,
            Some(true),
            Some(0.001),
            None,
            None
        )
        .validate(0.01),
        Err("scale_geometry_requires_unit_system")
    );
    assert_eq!(
        settings_batch("Missing scale flag", Some("Inches"), None, None, None, None).validate(0.01),
        Err("scale_geometry_required_on_unit_change")
    );

    assert_eq!(canonical_unit_system("mm"), Ok("Millimeters"));
    assert_eq!(canonical_unit_system("inches"), Ok("Inches"));
    assert_eq!(canonical_unit_system("Millimeters"), Ok("Millimeters"));
}

#[test]
fn separate_batch_rule_and_mcp_validation_enforce_gate() {
    let mixed: Batch = serde_json::from_value(json!({
        "label": "Mixed",
        "steps": [
            {
                "id": "b1",
                "name": "Box",
                "publish": true,
                "replace": null,
                "action": {"op": "box", "origin": [0, 0, 0], "size": [10, 10, 10]}
            },
            {
                "id": "ds",
                "name": "Units",
                "publish": true,
                "replace": null,
                "action": {
                    "op": "document_settings",
                    "unit_system": "Inches",
                    "scale_geometry": true,
                    "absolute_tolerance": null,
                    "angle_tolerance_degrees": null,
                    "relative_tolerance": null
                }
            }
        ]
    }))
    .unwrap();
    assert_eq!(
        mixed.validate(0.01),
        Err("document_settings_must_be_separate_batch")
    );

    let unpub: Batch = serde_json::from_value(json!({
        "label": "Unpublished",
        "steps": [{
            "id": "ds",
            "name": "Units",
            "publish": false,
            "replace": null,
            "action": {
                "op": "document_settings",
                "unit_system": "Millimeters",
                "scale_geometry": false,
                "absolute_tolerance": 0.001,
                "angle_tolerance_degrees": null,
                "relative_tolerance": null
            }
        }]
    }))
    .unwrap();
    assert_eq!(
        unpub.validate(0.01),
        Err("document_settings_must_be_separate_batch")
    );

    let replace_target: Batch = serde_json::from_value(json!({
        "label": "WithReplace",
        "steps": [{
            "id": "ds",
            "name": "Units",
            "publish": true,
            "replace": UUID_A,
            "action": {
                "op": "document_settings",
                "unit_system": "Millimeters",
                "scale_geometry": false,
                "absolute_tolerance": 0.001,
                "angle_tolerance_degrees": null,
                "relative_tolerance": null
            }
        }]
    }))
    .unwrap();
    assert_eq!(
        replace_target.validate(0.01),
        Err("document_settings_must_be_separate_batch")
    );

    // MCP schema & validator admit valid document_settings and refuse bad values by name.
    let model_schema = modeling::mcp_schema("narwhal.model");
    let variants =
        model_schema["properties"]["batch"]["properties"]["steps"]["items"]["properties"]["action"]
            ["oneOf"]
            .as_array()
            .unwrap();
    assert!(
        variants
            .iter()
            .any(|v| v["properties"]["op"]["const"] == "document_settings")
    );

    let ok_args = json!({
        "request_id": "req-ds-1",
        "batch": {
            "label": "Set mm",
            "steps": [{
                "id": "ds",
                "name": "Millimeters",
                "publish": true,
                "replace": null,
                "action": {
                    "op": "document_settings",
                    "unit_system": "Millimeters",
                    "scale_geometry": true,
                    "absolute_tolerance": 0.001,
                    "angle_tolerance_degrees": 0.5,
                    "relative_tolerance": 0.005
                }
            }]
        }
    });
    assert_eq!(
        modeling::validate_mcp("narwhal.model", ok_args.as_object().unwrap()),
        Ok(())
    );

    let bad_args = json!({
        "request_id": "req-ds-bad",
        "batch": {
            "label": "Bad unit",
            "steps": [{
                "id": "ds",
                "name": "Bad",
                "publish": true,
                "replace": null,
                "action": {
                    "op": "document_settings",
                    "unit_system": "Furlongs",
                    "scale_geometry": true,
                    "absolute_tolerance": null,
                    "angle_tolerance_degrees": null,
                    "relative_tolerance": null
                }
            }]
        }
    });
    assert_eq!(
        modeling::validate_mcp("narwhal.model", bad_args.as_object().unwrap()),
        Err("unknown_unit_system")
    );
}

#[test]
fn capability_manifest_exposes_document_settings_and_truthful_blockers() {
    let meta = capability_manifest::manifest(&ManifestRequest::metadata_only()).unwrap();
    let meta_model = meta["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    assert_eq!(meta_model["executable"], false);
    assert!(
        meta_model["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "modeling_reader_not_opted_in")
    );

    let no_hook = capability_manifest::manifest(&ManifestRequest::modeling_review(
        HostHooks::metadata_only(),
    ))
    .unwrap();
    let no_hook_model = no_hook["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    assert_eq!(no_hook_model["executable"], false);
    assert!(
        no_hook_model["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "host_modeling_review_hook_unavailable")
    );

    let ready =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    let ready_model = ready["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    assert_eq!(ready_model["executable"], true);
    let ds_variant = ready_model["action_variants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["op"] == "document_settings")
        .expect("document_settings manifest variant");
    assert_eq!(ds_variant["separate_batch_only"], true);
}

#[test]
fn ffi_plan_document_settings_covers_scaled_and_unscaled_math() {
    let reply = ffi(
        0,
        json!({
            "op": "plan_document_settings",
            "action": {
                "op": "document_settings",
                "unit_system": "Inches",
                "scale_geometry": true,
                "absolute_tolerance": null,
                "angle_tolerance_degrees": 0.5,
                "relative_tolerance": null
            },
            "current": {
                "unit_system": "Millimeters",
                "absolute_tolerance": 0.01,
                "angle_tolerance_degrees": 1.0,
                "relative_tolerance": 0.01
            }
        }),
    );
    assert_eq!(reply["status"], "document_settings_plan");
    let plan = &reply["plan"];
    assert_eq!(plan["current_unit_system"], "Millimeters");
    assert_eq!(plan["target_unit_system"], "Inches");
    assert_eq!(plan["unit_changed"], true);
    assert_eq!(plan["will_scale_geometry"], true);
    let factor = plan["scale_factor"].as_f64().unwrap();
    assert!((factor - (1.0 / 25.4)).abs() < 1e-12);
    assert!((plan["expected_absolute_tolerance"].as_f64().unwrap() - (0.01 / 25.4)).abs() < 1e-12);
    assert_eq!(plan["expected_angle_tolerance_degrees"], 0.5);
    assert_eq!(plan["expected_relative_tolerance"], 0.01);

    // Explicit target absolute_tolerance is preserved even when unit scaling is enabled.
    let explicit_reply = ffi(
        0,
        json!({
            "op": "plan_document_settings",
            "action": {
                "op": "document_settings",
                "unit_system": "Inches",
                "scale_geometry": true,
                "absolute_tolerance": 0.002,
                "angle_tolerance_degrees": null,
                "relative_tolerance": null
            },
            "current": {
                "unit_system": "Millimeters",
                "absolute_tolerance": 0.01,
                "angle_tolerance_degrees": 1.0,
                "relative_tolerance": 0.01
            }
        }),
    );
    assert_eq!(explicit_reply["status"], "document_settings_plan");
    assert_eq!(explicit_reply["plan"]["expected_absolute_tolerance"], 0.002);

    // Small tolerance comparison rejects 1e-11 when 1e-12 was requested.
    let tiny_batch = settings_batch("Tiny tol", None, None, Some(1e-12), None, None);
    let tiny_ctx = context("Millimeters", 0.01, 0);
    let forged_tiny = json!({
        "applied": true,
        "label": "Tiny tol",
        "objects": [],
        "document_settings": {
            "step": "doc_settings",
            "unit_system": "Millimeters",
            "previous_unit_system": "Millimeters",
            "unit_changed": false,
            "scale_geometry": null,
            "geometry_scaled": false,
            "scale_factor": 1.0,
            "scaled_object_count": 0,
            "scaled_master_count": 0,
            "absolute_tolerance": 1e-11,
            "angle_tolerance_degrees": 1.0,
            "relative_tolerance": 0.01,
        }
    });
    assert_eq!(
        tiny_batch.check_output(&forged_tiny, 0.01),
        Err("modeling_document_settings_unverified")
    );
    assert_eq!(
        check_receipt(
            "doc_settings",
            &tiny_batch.steps[0].action,
            &forged_tiny,
            &tiny_ctx
        ),
        Err("modeling_document_settings_unverified")
    );

    // Refuses scaling from CustomUnits/None by name.
    let err = ffi(
        0,
        json!({
            "op": "plan_document_settings",
            "action": {
                "op": "document_settings",
                "unit_system": "Millimeters",
                "scale_geometry": true,
                "absolute_tolerance": null,
                "angle_tolerance_degrees": null,
                "relative_tolerance": null
            },
            "current": {
                "unit_system": "CustomUnits",
                "absolute_tolerance": 0.01,
                "angle_tolerance_degrees": 1.0,
                "relative_tolerance": 0.01
            }
        }),
    );
    assert_eq!(err["status"], "failed");
    assert_eq!(err["code"], "current_unit_scale_unavailable_for_scaling");

    // Same action with scale_geometry=false succeeds from CustomUnits.
    let current = CurrentDocumentSettings {
        unit_system: "CustomUnits".into(),
        absolute_tolerance: 0.01,
        angle_tolerance_degrees: 1.0,
        relative_tolerance: 0.01,
    };
    let unscaled = plan_settings(
        &Action::DocumentSettings {
            unit_system: Some("Millimeters".into()),
            scale_geometry: Some(false),
            absolute_tolerance: None,
            angle_tolerance_degrees: None,
            relative_tolerance: None,
        },
        &current,
    )
    .expect("unscaled switch from CustomUnits succeeds");
    assert!(!unscaled.will_scale_geometry);
    assert_eq!(unscaled.scale_factor, 1.0);
}

#[test]
fn gate_approval_summary_impact_report_and_receipt_checks_cover_both_scaling_modes() {
    for scale_geometry in [true, false] {
        let mut gate = Gate::default();
        let ctx = context("Millimeters", 0.01, 0);
        let batch = settings_batch(
            "Switch to Inches",
            Some("Inches"),
            Some(scale_geometry),
            if scale_geometry { None } else { Some(0.001) },
            Some(0.5),
            Some(0.005),
        );
        let staged = gate
            .stage(
                owner(),
                format!("call-{scale_geometry}"),
                batch.clone(),
                ctx.clone(),
            )
            .expect("stage document_settings");
        assert_eq!(staged["status"], "modeling_review_required");
        let summary = &staged["document_settings_summary"];
        assert_eq!(summary["will_scale_geometry"], scale_geometry);
        let lines = summary["lines"].as_array().unwrap();
        if scale_geometry {
            assert!(lines.iter().any(|l| l.as_str().unwrap().contains("SCALED")));
        } else {
            assert!(
                lines
                    .iter()
                    .any(|l| l.as_str().unwrap().contains("NOT scaled"))
            );
        }

        let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
        let impact_val = gate
            .impact_report(&ticket, &ctx, Vec::new())
            .expect("impact report");
        let report = &impact_val["report"];
        assert_eq!(report["geometry_impact_present"], scale_geometry);
        assert_eq!(
            report["proposed_outputs"][0]["impact_kind"],
            serde_json::to_value(ImpactKind::DocumentSettings).unwrap()
        );
        assert_eq!(report["proposed_outputs"][0]["creates_new_object"], false);
        assert_eq!(
            report["document_settings"]["will_scale_geometry"],
            scale_geometry
        );
        let _typed_report: impact_report::ImpactReport =
            serde_json::from_value(report.clone()).unwrap();

        gate.decide(&ticket, &ctx, true).unwrap();
        gate.consume(&ticket, &ctx).unwrap();

        let expected_factor = if scale_geometry {
            scale_factor("Millimeters", "Inches").unwrap()
        } else {
            1.0
        };
        let expected_abs = if scale_geometry {
            0.01 * expected_factor
        } else {
            0.001
        };

        // Receipt lying about scaling must fail.
        let forged = json!({
            "applied": true,
            "label": "Switch to Inches",
            "objects": [],
            "document_settings": {
                "step": "doc_settings",
                "unit_system": "Inches",
                "previous_unit_system": "Millimeters",
                "unit_changed": true,
                "scale_geometry": scale_geometry,
                "geometry_scaled": !scale_geometry,
                "scale_factor": expected_factor,
                "scaled_object_count": 0,
                "scaled_master_count": 0,
                "absolute_tolerance": expected_abs,
                "angle_tolerance_degrees": 0.5,
                "relative_tolerance": 0.005,
            }
        });
        assert_eq!(
            check_receipt("doc_settings", &batch.steps[0].action, &forged, &ctx),
            Err("modeling_document_settings_unverified")
        );

        let valid_receipt = json!({
            "applied": true,
            "label": "Switch to Inches",
            "objects": [],
            "document_settings": {
                "step": "doc_settings",
                "unit_system": "Inches",
                "previous_unit_system": "Millimeters",
                "unit_changed": true,
                "scale_geometry": scale_geometry,
                "geometry_scaled": scale_geometry,
                "scale_factor": expected_factor,
                "scaled_object_count": if scale_geometry { 2 } else { 0 },
                "scaled_master_count": if scale_geometry { 2 } else { 0 },
                "absolute_tolerance": expected_abs,
                "angle_tolerance_degrees": 0.5,
                "relative_tolerance": 0.005,
            },
            "units": "Inches",
            "undo": "AI Switch to Inches",
            "undo_serial": 42,
            "visual_quality_evaluated": false,
        });
        gate.publication(&ticket, valid_receipt, false)
            .expect("valid receipt accepted");
        assert!(
            gate.evidence()["status_text"]
                .as_str()
                .unwrap()
                .contains("document settings")
        );
    }

    // Approval summary helper itself should expose both scaled & unscaled messaging clearly.
    let summary = approval_summary(
        &Action::DocumentSettings {
            unit_system: Some("Meters".into()),
            scale_geometry: Some(true),
            absolute_tolerance: None,
            angle_tolerance_degrees: None,
            relative_tolerance: None,
        },
        &context("Millimeters", 0.01, 0),
    )
    .unwrap()
    .unwrap();
    assert!((summary.scale_factor.unwrap() - 0.001).abs() < 1e-12);

    // Scoped authority excludes document_settings.
    let mut scope = ScopeState::default();
    scope
        .set(ScopeGrantSpec {
            sources: vec![],
            replacements: vec![],
            operations: vec!["box".into()],
            max_outputs: 4,
            context: context("Millimeters", 0.01, 0),
        })
        .unwrap();
    let denied = scope.check_stage(
        &settings_batch(
            "Set mm",
            Some("Millimeters"),
            Some(false),
            Some(0.01),
            None,
            None,
        ),
        &context("Millimeters", 0.01, 0),
        Mode::Review,
    );
    assert_eq!(denied.unwrap_err().code, "modeling_scope_operation_denied");

    // Conversation external_modeling accepts document_settings under Review gate.
    let mut conv = Conversation::new(1, binding("doc-1048")).unwrap();
    let ext = conv
        .external_modeling(
            binding("doc-1048"),
            "ext-ds-1".into(),
            settings_batch(
                "Tighten tolerances",
                None,
                None,
                Some(0.0005),
                Some(0.25),
                None,
            ),
            context("Millimeters", 0.01, 0),
        )
        .expect("stage external document_settings");
    assert_eq!(ext["status"], "modeling_review_required");
    assert!(ext["document_settings_summary"].is_object());
}

#[test]
fn tolerance_only_receipt_succeeds_on_custom_units_none_and_unset_documents() {
    for doc_units in ["CustomUnits", "None", "Unset"] {
        let mut gate = Gate::default();
        let ctx = context(doc_units, 0.01, 0);
        let batch = settings_batch(
            "Tighten tolerance only",
            None,
            None,
            Some(0.002),
            Some(0.5),
            Some(0.005),
        );
        let staged = gate
            .stage(
                owner(),
                format!("tol-only-{doc_units}"),
                batch.clone(),
                ctx.clone(),
            )
            .expect("stage tolerance-only batch");
        let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
        gate.decide(&ticket, &ctx, true).unwrap();
        gate.consume(&ticket, &ctx).unwrap();

        let receipt = json!({
            "applied": true,
            "label": "Tighten tolerance only",
            "objects": [],
            "document_settings": {
                "step": "doc_settings",
                "unit_system": doc_units,
                "previous_unit_system": doc_units,
                "unit_changed": false,
                "scale_geometry": null,
                "geometry_scaled": false,
                "scale_factor": 1.0,
                "scaled_object_count": 0,
                "scaled_master_count": 0,
                "absolute_tolerance": 0.002,
                "angle_tolerance_degrees": 0.5,
                "relative_tolerance": 0.005,
            },
            "units": doc_units,
            "undo": "AI Tighten tolerance only",
            "undo_serial": 11,
            "visual_quality_evaluated": false,
        });
        assert_eq!(batch.check_output(&receipt, 0.01), Ok(()));
        gate.publication(&ticket, receipt, false)
            .expect("Gate::publication accepts tolerance-only receipt");
    }
}
