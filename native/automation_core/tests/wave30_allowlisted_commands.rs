// SPDX-License-Identifier: GPL-3.0-or-later
//! Wave 30 integration tests for Issue #1044:
//! `AI/MCP: run an allowlisted app command with typed options and points`.
//!
//! Proves every allowlisted command exists in `command_registry_final.tsv` and
//! `native/command_core/src/catalog.rs`, tests strict typed option/point/UUID
//! validation, named refusals, exact-representation receipt checks, single-Undo
//! gate lifecycle, capability manifest blockers, scoped authority, and MCP gating.

use narwhal_automation::{
    allowlisted_commands::{ALLOWLIST, plan_command_action, verify_command_receipt},
    capability_manifest::{self, HostHooks, ManifestRequest},
    catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling::{self, Action, Batch, Context, Gate, Mode, Ticket},
    narwhal_workflow_json,
    provider::{Provider, ToolCall},
    retry_guidance::{self, AdviceInput, Domain, PublicationState, RecoveryAction},
    scoped_authority::ScopeGrantSpec,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

const UUID_1: &str = "11111111-1111-4111-8111-111111111111";
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

fn command_batch(name: &str, options: Value, points: Value, objects: Value) -> Batch {
    serde_json::from_value(json!({
        "label": format!("cmd-{name}"),
        "steps": [{
            "id": "cmd_1",
            "name": format!("Cmd {name}"),
            "publish": true,
            "replace": null,
            "action": {
                "op": "command",
                "name": name,
                "options": options,
                "points": points,
                "objects": objects,
            }
        }]
    }))
    .unwrap()
}

fn context(undo_top_serial: u64) -> Context {
    Context {
        document_session: "doc-1044".into(),
        fingerprint: "a".repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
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

fn binding() -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::Openai,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: "doc-1044".into(),
        allow_reads: true,
    }
}

fn ffi_exchange(handle: u64, payload: &Value) -> Value {
    let raw = serde_json::to_vec(payload).unwrap();
    let mut out = vec![0u8; 524_288];
    // SAFETY: test-owned nonoverlapping buffers satisfy the FFI contract.
    let written = unsafe {
        narwhal_workflow_json(handle, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
    };
    assert!(written > 0, "ffi failed for {payload}");
    serde_json::from_slice(&out[..written as usize]).unwrap()
}

#[test]
fn every_allowlisted_command_exists_in_registry_tsv_and_catalog() {
    assert!((3..=5).contains(&ALLOWLIST.len()));
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let tsv_path = manifest_dir.join("../command_core/tests/data/command_registry_final.tsv");
    let tsv_text = std::fs::read_to_string(&tsv_path).expect("read command_registry_final.tsv");

    let mut tsv_entries: BTreeMap<String, (String, String)> = BTreeMap::new();
    for line in tsv_text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 4, "malformed TSV row: {line}");
        tsv_entries.insert(
            cols[1].to_string(),
            (cols[0].to_string(), cols[3].to_string()),
        );
    }

    let catalog_path = manifest_dir.join("../command_core/src/catalog.rs");
    let catalog_text = std::fs::read_to_string(&catalog_path).expect("read catalog.rs");

    let mut seen_names = BTreeSet::new();
    for spec in ALLOWLIST {
        assert!(seen_names.insert(spec.name), "duplicate allowlist entry");
        let (tsv_key, tsv_module) = tsv_entries
            .get(spec.name)
            .unwrap_or_else(|| panic!("{} missing from command_registry_final.tsv", spec.name));
        assert_eq!(tsv_key, spec.registry_key, "key mismatch for {}", spec.name);
        assert_eq!(
            tsv_module, spec.registry_module,
            "module mismatch for {}",
            spec.name
        );
        let quoted = format!("\"{}\"", spec.name);
        assert!(
            catalog_text.contains(&quoted),
            "{} missing from command_core/src/catalog.rs",
            spec.name
        );
    }
}

#[test]
fn valid_allowlisted_commands_pass_validation_and_planning() {
    let cases = [
        (
            "Line",
            json!({"both_sides": true, "label": "Centerline"}),
            json!([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]]),
            json!([]),
        ),
        (
            "Circle",
            json!({"radius": 12.5, "plane": "world_xy", "vertical": false}),
            json!([[5.0, 5.0, 0.0]]),
            json!([]),
        ),
        (
            "Polyline",
            json!({"closed": true}),
            json!([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]]),
            json!([]),
        ),
        (
            "Arc",
            json!({"mode": "center", "clockwise": true}),
            json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [0.0, 5.0, 0.0]]),
            json!([]),
        ),
        (
            "Plane",
            json!({"plane": "world_xz", "label": "FrontPlate"}),
            json!([[0.0, 2.0, 0.0], [20.0, 2.0, 10.0]]),
            json!([]),
        ),
    ];
    for (name, options, points, objects) in cases {
        let batch = command_batch(name, options.clone(), points.clone(), objects.clone());
        assert_eq!(batch.validate(0.001), Ok(()), "{name}");

        let call = ToolCall {
            id: format!("call_{name}"),
            name: "narwhal_model".into(),
            arguments: serde_json::to_value(&batch)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
        };
        assert_eq!(catalog::validate(&call), Ok(()), "{name}");

        let planned = ffi_exchange(
            0,
            &json!({
                "op": "plan_allowlisted_command",
                "command": batch.steps[0].action,
                "tolerance": 0.001,
            }),
        );
        assert_eq!(
            planned["status"], "allowlisted_command_planned",
            "{planned}"
        );
    }

    let line_plan = plan_command_action(
        "Line",
        &serde_json::from_value(json!({"both_sides": true})).unwrap(),
        &[[2.0, 0.0, 0.0], [5.0, 0.0, 0.0]],
        &[],
        0.001,
    )
    .unwrap();
    assert_eq!(line_plan["start"], json!([-1.0, 0.0, 0.0]));
    assert_eq!(line_plan["end"], json!([5.0, 0.0, 0.0]));

    let circle_plan = plan_command_action(
        "Circle",
        &serde_json::from_value(json!({"radius": 4.0, "vertical": true})).unwrap(),
        &[[0.0, 0.0, 0.0]],
        &[],
        0.001,
    )
    .unwrap();
    assert_eq!(circle_plan["plane"], json!("world_xz"));
}

#[test]
fn unlisted_commands_are_refused_by_name_everywhere() {
    for bad_name in [
        "RunPythonScript",
        "Shell",
        "Eval",
        "Export",
        "Box",
        "line",
        "CIRCLE",
        "",
    ] {
        let batch = command_batch(bad_name, json!({}), json!([]), json!([]));
        assert_eq!(
            batch.validate(0.001),
            Err("command_not_allowlisted"),
            "{bad_name}"
        );
        let mcp_args = json!({
            "request_id": "req-unlisted",
            "batch": batch,
        });
        assert_eq!(
            modeling::validate_mcp("narwhal.model", mcp_args.as_object().unwrap()),
            Err("command_not_allowlisted"),
            "{bad_name}"
        );
    }
}

#[test]
fn typed_option_point_and_uuid_refusals_report_exact_names() {
    // Unknown option (including interactive-prompt-inducing CAD options)
    for bad_opt in [
        json!({"Normal": true}),
        json!({"Tangent": true}),
        json!({"unknown_key": 1}),
    ] {
        let b = command_batch(
            "Line",
            bad_opt,
            json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]),
            json!([]),
        );
        assert_eq!(b.validate(0.001), Err("unknown_command_option"));
    }

    // Wrong option types
    assert_eq!(
        command_batch(
            "Line",
            json!({"both_sides": "yes"}),
            json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_option_type")
    );
    assert_eq!(
        command_batch(
            "Circle",
            json!({"radius": "10"}),
            json!([[0.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_option_type")
    );
    assert_eq!(
        command_batch(
            "Circle",
            json!({"radius": true}),
            json!([[0.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_option_type")
    );
    assert_eq!(
        command_batch(
            "Plane",
            json!({"plane": 123}),
            json!([[0.0, 0.0, 0.0], [5.0, 5.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_option_type")
    );
    assert_eq!(
        command_batch(
            "Line",
            json!({"label": 42}),
            json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_option_type")
    );

    // Invalid option values (out of range, unknown enum, path/URL in string, conflicting flags)
    assert_eq!(
        command_batch(
            "Circle",
            json!({"radius": 0.0}),
            json!([[0.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_option_value")
    );
    assert_eq!(
        command_batch(
            "Circle",
            json!({"radius": -5.0}),
            json!([[0.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_option_value")
    );
    assert_eq!(
        command_batch(
            "Circle",
            json!({"radius": 5.0, "plane": "diagonal"}),
            json!([[0.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_option_value")
    );
    assert_eq!(
        command_batch(
            "Circle",
            json!({"radius": 5.0, "vertical": true, "plane": "world_yz"}),
            json!([[0.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_option_value")
    );
    assert_eq!(
        command_batch(
            "Arc",
            json!({"mode": "start_point", "clockwise": true}),
            json!([[0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_option_value")
    );
    for bad_label in ["", "  pad", "a/b", "C:\\tmp", "https://example.com", "a\nb"] {
        assert_eq!(
            command_batch(
                "Line",
                json!({"label": bad_label}),
                json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]),
                json!([]),
            )
            .validate(0.001),
            Err("invalid_command_option_value"),
            "{bad_label:?}"
        );
    }

    // Missing required option
    assert_eq!(
        command_batch("Circle", json!({}), json!([[0.0, 0.0, 0.0]]), json!([])).validate(0.001),
        Err("missing_command_option")
    );

    // Missing points & extra points (unexpected_command_prompt)
    assert_eq!(
        command_batch("Line", json!({}), json!([[0.0, 0.0, 0.0]]), json!([])).validate(0.001),
        Err("missing_command_point")
    );
    assert_eq!(
        command_batch(
            "Polyline",
            json!({"closed": true}),
            json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("missing_command_point")
    );
    assert_eq!(
        command_batch(
            "Line",
            json!({}),
            json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [10.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("unexpected_command_prompt")
    );
    assert_eq!(
        command_batch(
            "Line",
            json!({}),
            json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]),
            json!([UUID_1]),
        )
        .validate(0.001),
        Err("unexpected_command_prompt")
    );

    // NaN / Inf / degenerate points
    for bad_coord in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e9] {
        let mut b = command_batch(
            "Line",
            json!({}),
            json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]),
            json!([]),
        );
        if let Action::Command { points, .. } = &mut b.steps[0].action {
            points[1][0] = bad_coord;
        }
        assert_eq!(b.validate(0.001), Err("invalid_command_point"));
    }
    assert_eq!(
        command_batch(
            "Line",
            json!({}),
            json!([[1.0, 1.0, 0.0], [1.0, 1.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_point")
    );
    assert_eq!(
        command_batch(
            "Arc",
            json!({}),
            json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [10.0, 0.0, 0.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_point")
    );
    assert_eq!(
        command_batch(
            "Plane",
            json!({"plane": "world_xy"}),
            json!([[0.0, 0.0, 0.0], [10.0, 10.0, 5.0]]),
            json!([]),
        )
        .validate(0.001),
        Err("invalid_command_point")
    );

    // Object UUID validation
    for bad_id in ["not-a-uuid", NIL_UUID, "step_0"] {
        assert_eq!(
            command_batch(
                "Line",
                json!({}),
                json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]),
                json!([bad_id]),
            )
            .validate(0.001),
            Err("invalid_command_object_id")
        );
    }
    assert_eq!(
        command_batch(
            "Line",
            json!({}),
            json!([[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]),
            json!([UUID_1, UUID_1.to_ascii_uppercase()]),
        )
        .validate(0.001),
        Err("duplicate_command_object")
    );
}

#[test]
fn receipt_audit_refuses_faceted_mesh_and_prompt_while_accepting_exact_geometry() {
    let line_opts = BTreeMap::new();
    let line_pts = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
    let mesh_fact = json!({
        "step": "cmd_1",
        "object_id": UUID_1,
        "valid": true,
        "type": "Mesh",
        "faceted": true,
        "bounds": [[0, 0, 0], [10, 0, 0]],
    });
    assert_eq!(
        verify_command_receipt("Line", &line_opts, &line_pts, &mesh_fact, 0.001),
        Err("command_exact_representation_required")
    );

    let prompt_fact = json!({
        "step": "cmd_1",
        "object_id": UUID_1,
        "valid": true,
        "type": "NurbsCurve",
        "degree": 1,
        "closed": false,
        "prompt_requested": true,
        "bounds": [[0, 0, 0], [10, 0, 0]],
    });
    assert_eq!(
        verify_command_receipt("Line", &line_opts, &line_pts, &prompt_fact, 0.001),
        Err("unexpected_command_prompt")
    );

    // Translated Line receipt must be refused against requested points.
    let line_batch = command_batch(
        "Line",
        json!({"both_sides": false}),
        json!([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]]),
        json!([]),
    );
    let exact_line_output = json!({
        "applied": true,
        "objects": [{
            "step": "cmd_1",
            "object_id": UUID_1,
            "valid": true,
            "type": "NurbsCurve",
            "degree": 1,
            "closed": false,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
        }]
    });
    assert_eq!(line_batch.check_output(&exact_line_output, 0.001), Ok(()));
    let translated_line_output = json!({
        "applied": true,
        "objects": [{
            "step": "cmd_1",
            "object_id": UUID_1,
            "valid": true,
            "type": "NurbsCurve",
            "degree": 1,
            "closed": false,
            "bounds": [[100.0, 0.0, 0.0], [110.0, 0.0, 0.0]],
        }]
    });
    assert_eq!(
        line_batch.check_output(&translated_line_output, 0.001),
        Err("modeling_dimensions_unverified")
    );

    // Translated Circle / Plane / Arc receipts are also refused.
    let circle_batch = command_batch(
        "Circle",
        json!({"radius": 5.0, "plane": "world_xy"}),
        json!([[1.0, 2.0, 0.0]]),
        json!([]),
    );
    assert_eq!(
        circle_batch.check_output(
            &json!({
                "applied": true,
                "objects": [{
                    "step": "cmd_1",
                    "object_id": UUID_1,
                    "valid": true,
                    "type": "NurbsCurve",
                    "closed": true,
                    "planar": true,
                    "bounds": [[-4.0, -3.0, 0.0], [6.0, 7.0, 0.0]],
                }]
            }),
            0.001
        ),
        Ok(())
    );
    assert_eq!(
        circle_batch.check_output(
            &json!({
                "applied": true,
                "objects": [{
                    "step": "cmd_1",
                    "object_id": UUID_1,
                    "valid": true,
                    "type": "NurbsCurve",
                    "closed": true,
                    "planar": true,
                    "bounds": [[96.0, -3.0, 0.0], [106.0, 7.0, 0.0]],
                }]
            }),
            0.001
        ),
        Err("modeling_dimensions_unverified")
    );

    let arc_batch = command_batch(
        "Arc",
        json!({}),
        json!([[0.0, 0.0, 0.0], [5.0, 5.0, 0.0], [10.0, 0.0, 0.0]]),
        json!([]),
    );
    assert_eq!(
        arc_batch.check_output(
            &json!({
                "applied": true,
                "objects": [{
                    "step": "cmd_1",
                    "object_id": UUID_1,
                    "valid": true,
                    "type": "NurbsCurve",
                    "closed": false,
                    "planar": true,
                    "bounds": [[100.0, 0.0, 0.0], [110.0, 5.0, 0.0]],
                }]
            }),
            0.001
        ),
        Err("modeling_dimensions_unverified")
    );

    let plane_opts = BTreeMap::new();
    let plane_pts = [[0.0, 0.0, 0.0], [10.0, 10.0, 0.0]];
    let unbacked_plane_fact = json!({
        "step": "cmd_1",
        "object_id": UUID_1,
        "valid": true,
        "type": "Brep",
        "solid": false,
        "bounds": [[0, 0, 0], [10, 10, 0]],
    });
    assert_eq!(
        verify_command_receipt(
            "Plane",
            &plane_opts,
            &plane_pts,
            &unbacked_plane_fact,
            0.001
        ),
        Err("command_exact_representation_required")
    );

    // Gate lifecycle: Review -> approve -> consume -> publication (single Undo serial) -> Undo
    let mut gate = Gate::default();
    let batch = command_batch(
        "Plane",
        json!({"plane": "world_xy"}),
        json!([[0.0, 0.0, 0.0], [10.0, 10.0, 0.0]]),
        json!([]),
    );
    let staged = gate
        .stage(owner(), "cmd-plane".into(), batch, context(0))
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    assert_eq!(
        gate.consume(&ticket, &context(0)),
        Err("modeling_approval_required")
    );
    gate.decide(&ticket, &context(0), true).unwrap();
    gate.consume(&ticket, &context(0)).unwrap();

    let exact_plane_output = json!({
        "applied": true,
        "undo_serial": 11,
        "objects": [{
            "step": "cmd_1",
            "object_id": UUID_1,
            "valid": true,
            "type": "Brep",
            "solid": false,
            "airtight": false,
            "planar": true,
            "recipe_kind": "planar_face",
            "face_types": {"PLANE": 1},
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 0.0]],
        }]
    });
    assert_eq!(
        gate.publication(&ticket, exact_plane_output, false),
        Ok(json!({"status": "modeling_recorded"}))
    );
    assert_eq!(gate.evidence()["applied_batches"], 1);
    assert_eq!(gate.evidence()["object_results"], 1);

    // Subsequent Undo targets the exact single Undo record recorded above.
    gate.request_intent("undo");
    let undo_batch: Batch = serde_json::from_value(json!({
        "label": "undo",
        "steps": [{
            "id": "u", "name": "Undo", "publish": true, "replace": null,
            "action": {"op": "undo"}
        }]
    }))
    .unwrap();
    let undo_staged = gate
        .stage(owner(), "cmd-undo".into(), undo_batch, context(11))
        .unwrap();
    let undo_ticket: Ticket = serde_json::from_value(undo_staged["ticket"].clone()).unwrap();
    gate.decide(&undo_ticket, &context(11), true).unwrap();
    gate.consume(&undo_ticket, &context(11)).unwrap();
    gate.publication(
        &undo_ticket,
        json!({"applied": true, "objects": [], "undo_performed": true}),
        false,
    )
    .unwrap();
    assert_eq!(gate.evidence()["last_undo"], true);
}

#[test]
fn capability_manifest_scoped_authority_and_retry_guidance_cover_command() {
    let meta = capability_manifest::manifest(&ManifestRequest::metadata_only()).unwrap();
    assert_eq!(meta["arbitrary_command_support"], false);
    let meta_cmd = meta["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap()["action_variants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["op"] == "command")
        .unwrap()
        .clone();
    assert_eq!(meta_cmd["executable"], false);
    assert_eq!(
        meta_cmd["blockers"],
        json!(["modeling_reader_not_opted_in"])
    );

    let missing_hook = capability_manifest::manifest(&ManifestRequest::modeling_review(
        HostHooks::metadata_only(),
    ))
    .unwrap();
    let missing_cmd = missing_hook["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap()["action_variants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["op"] == "command")
        .unwrap()
        .clone();
    assert_eq!(missing_cmd["executable"], false);
    assert_eq!(
        missing_cmd["blockers"],
        json!(["host_modeling_review_hook_unavailable"])
    );

    let admitted =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    assert_eq!(admitted["arbitrary_command_support"], false);
    let cmd_variant = admitted["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap()["action_variants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["op"] == "command")
        .unwrap()
        .clone();
    assert_eq!(cmd_variant["executable"], true);
    assert_eq!(cmd_variant["requires_local_review"], true);
    assert_eq!(cmd_variant["blockers"], json!([]));
    assert_eq!(
        cmd_variant["allowlisted_commands"]
            .as_array()
            .unwrap()
            .len(),
        ALLOWLIST.len()
    );

    // Scoped authority: allow "command" only when explicitly granted.
    let grant_without = ScopeGrantSpec {
        sources: vec![],
        replacements: vec![],
        operations: vec!["line".into()]
            .into_iter()
            .filter(|op| op != "line")
            .chain(["box".into()])
            .collect(),
        max_outputs: 1,
        context: context(0),
    }
    .validate(1)
    .unwrap();
    let batch = command_batch(
        "Line",
        json!({}),
        json!([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]]),
        json!([]),
    );
    assert_eq!(
        grant_without
            .check_batch(&batch, &context(0), Mode::Build)
            .unwrap_err()
            .code,
        "modeling_scope_operation_denied"
    );

    let grant_with = ScopeGrantSpec {
        sources: vec![],
        replacements: vec![],
        operations: vec!["command".into()],
        max_outputs: 1,
        context: context(0),
    }
    .validate(2)
    .unwrap();
    assert_eq!(
        grant_with.check_batch(&batch, &context(0), Mode::Build),
        Ok(())
    );

    // Retry guidance classification
    let unlisted = retry_guidance::classify(&AdviceInput {
        domain: Domain::Modeling,
        request_id: Some("r1".into()),
        publication: PublicationState::NotStaged,
        status: Some("refused".into()),
        code: Some("command_not_allowlisted".into()),
        outcome: None,
        is_error: true,
        provider_hint: None,
    })
    .unwrap();
    assert_eq!(unlisted.action, RecoveryAction::StopRefused);

    let bad_opt = retry_guidance::classify(&AdviceInput {
        domain: Domain::Modeling,
        request_id: Some("r2".into()),
        publication: PublicationState::NotStaged,
        status: Some("refused".into()),
        code: Some("unknown_command_option".into()),
        outcome: None,
        is_error: true,
        provider_hint: None,
    })
    .unwrap();
    assert_eq!(bad_opt.action, RecoveryAction::CorrectArguments);

    // Conversation Review/Build gating
    let mut conv = Conversation::new(1, binding()).unwrap();
    let ready = conv
        .begin(
            binding(),
            Some("Draw a line".into()),
            json!({"document_summary": {"units": "Millimeters"}}),
            30_000,
            1024,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let raw = json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_line",
                    "type": "function",
                    "function": {
                        "name": "narwhal_model",
                        "arguments": serde_json::to_string(&batch).unwrap(),
                    }
                }]
            }
        }]
    })
    .to_string();
    let completed = conv.complete(tok.clone(), binding(), Some(raw), None);
    assert_eq!(completed["status"], "tool_calls", "{completed}");
    let staged_conv = conv
        .stage_modeling(tok, binding(), "call_line".into(), context(0))
        .unwrap();
    assert_eq!(staged_conv["status"], "modeling_review_required");
    conv.cancel();
}
