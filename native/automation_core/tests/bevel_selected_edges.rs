// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for Issue #1042: selected-edge bevel (fillet/chamfer)
//! schema, revision-pinned validation, named refusal codes, capability manifest,
//! Review/Build approval gating, FFI planning, and exact `{PLANE:6, CYLINDER:4}`
//! receipt verification.

use narwhal_automation::candidate_diff;
use narwhal_automation::capability_manifest::{self, HostHooks, ManifestRequest};
use narwhal_automation::catalog;
use narwhal_automation::conversation::Token;
use narwhal_automation::modeling::{
    self, Action, Batch, BevelEdgeRef, Context, Gate, MAX_BEVEL_EDGES, Mode, Step, Ticket,
};
use narwhal_automation::provider::ToolCall;
use narwhal_automation::retry_guidance::{
    self, AdviceInput, Domain, PublicationState, RecoveryAction,
};
use narwhal_automation::{bevel_edges, narwhal_workflow_json};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const BOX_UUID: &str = "11111111-1111-4111-8111-111111111111";
const OUT_UUID: &str = "22222222-2222-4222-8222-222222222222";
const REV_1: &str = "docobs:1:4:0123456789abcdef0123456789abcdef";
const REV_2: &str = "docobs:1:5:fedcba9876543210fedcba9876543210";

fn context() -> Context {
    Context {
        document_session: "doc".into(),
        fingerprint: "a".repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: 0,
    }
}

fn owner() -> Token {
    Token {
        conversation: 1,
        generation: 1,
        request: 1,
    }
}

fn ticket(v: &Value) -> Ticket {
    serde_json::from_value(v["ticket"].clone()).unwrap()
}

fn edge_ref(index: u32, rev: &str) -> BevelEdgeRef {
    BevelEdgeRef {
        edge_index: index,
        source_revision: rev.into(),
    }
}

fn selected_bevel_batch(edges: Option<Vec<BevelEdgeRef>>, chamfer: bool, size: f64) -> Batch {
    Batch {
        label: if chamfer {
            "Chamfer selected"
        } else {
            "Fillet selected"
        }
        .into(),
        steps: vec![Step {
            id: "bevel_step".into(),
            name: "Beveled Box".into(),
            publish: true,
            replace: Some(BOX_UUID.into()),
            action: Action::Bevel {
                source: BOX_UUID.into(),
                size,
                chamfer,
                edges,
            },
        }],
    }
}

fn ffi_exchange(payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut buffer = vec![0u8; 524_288];
    let n = unsafe {
        narwhal_workflow_json(
            0,
            raw.as_ptr(),
            raw.len(),
            buffer.as_mut_ptr(),
            buffer.len(),
        )
    };
    assert!(n > 0, "ffi exchange failed with code {n}");
    serde_json::from_slice(&buffer[..n as usize]).unwrap()
}

#[test]
fn schema_and_capability_manifest_expose_optional_revision_pinned_edges() {
    let s = modeling::schema();
    let one_of = s["properties"]["steps"]["items"]["properties"]["action"]["oneOf"]
        .as_array()
        .unwrap();
    let bevel = one_of
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "bevel")
        .unwrap();

    let required: Vec<&str> = bevel["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!required.contains(&"edges"), "edges must remain optional");
    for req in ["op", "source", "size", "chamfer"] {
        assert!(required.contains(&req), "missing required {req}");
    }

    let edges_schema = &bevel["properties"]["edges"];
    assert_eq!(edges_schema["type"], "array");
    assert_eq!(edges_schema["minItems"], 1);
    assert_eq!(edges_schema["maxItems"], MAX_BEVEL_EDGES);
    assert_eq!(edges_schema["uniqueItems"], true);
    assert_eq!(edges_schema["items"]["additionalProperties"], false);
    assert_eq!(
        edges_schema["items"]["required"],
        json!(["edge_index", "source_revision"])
    );
    assert_eq!(
        edges_schema["items"]["properties"]["edge_index"]["minimum"],
        1
    );

    // Metadata-only manifest blocks modeling by name.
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

    // Modeling review with missing review hook reports truthful blocker.
    let mut hooks = HostHooks::present();
    hooks.modeling_review = false;
    let blocked = capability_manifest::manifest(&ManifestRequest::modeling_review(hooks)).unwrap();
    let blocked_model = blocked["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    assert_eq!(blocked_model["executable"], false);
    assert!(
        blocked_model["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "host_modeling_review_hook_unavailable")
    );

    // Modeling review with hooks present exposes bevel edges field & limits.
    let ready =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    assert_eq!(
        ready["resource_limits"]["bevel_edges"],
        json!({"minItems": 1, "maxItems": MAX_BEVEL_EDGES})
    );
    let model_entry = ready["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    assert_eq!(model_entry["executable"], true);
    let bevel_variant = model_entry["action_variants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["op"] == "bevel")
        .unwrap();
    assert_eq!(
        bevel_variant["fields"],
        json!(["chamfer", "edges", "size", "source"])
    );
}

#[test]
fn absent_edges_keeps_all_edge_behavior_and_rejects_null_and_invalid_inputs() {
    // Absent edges works on both earlier step IDs and existing UUIDs.
    let step_ref_batch: Batch = serde_json::from_value(json!({
        "label": "all-edge box bevel",
        "steps": [
            {"id": "box1", "name": "Box", "publish": false, "replace": null,
             "action": {"op": "box", "origin": [0, 0, 0], "size": [10, 10, 10]}},
            {"id": "bevel1", "name": "Rounded", "publish": true, "replace": null,
             "action": {"op": "bevel", "source": "box1", "size": 1.0, "chamfer": false}}
        ]
    }))
    .unwrap();
    assert_eq!(step_ref_batch.validate(0.001), Ok(()));

    // Explicit `"edges": null` is refused (must never silently trigger all-edges).
    let null_edges = json!({
        "label": "null edges",
        "steps": [{
            "id": "b1", "name": "B", "publish": true, "replace": null,
            "action": {"op": "bevel", "source": BOX_UUID, "size": 1.0, "chamfer": false, "edges": null}
        }]
    });
    assert!(serde_json::from_value::<Batch>(null_edges).is_err());

    // Empty edges array [] is refused by name.
    let empty_batch = selected_bevel_batch(Some(vec![]), false, 1.0);
    assert_eq!(empty_batch.validate(0.001), Err("bevel_edges_empty"));

    // >256 edges refused by name; exactly 256 accepted.
    let at_cap: Vec<BevelEdgeRef> = (1..=MAX_BEVEL_EDGES as u32)
        .map(|i| edge_ref(i, REV_1))
        .collect();
    assert_eq!(
        selected_bevel_batch(Some(at_cap), false, 1.0).validate(0.001),
        Ok(())
    );
    let over_cap: Vec<BevelEdgeRef> = (1..=(MAX_BEVEL_EDGES as u32 + 1))
        .map(|i| edge_ref(i, REV_1))
        .collect();
    assert_eq!(
        selected_bevel_batch(Some(over_cap), false, 1.0).validate(0.001),
        Err("bevel_edges_limit")
    );

    // Duplicate edge reference refused by name.
    assert_eq!(
        selected_bevel_batch(
            Some(vec![edge_ref(3, REV_1), edge_ref(3, REV_1)]),
            false,
            1.0
        )
        .validate(0.001),
        Err("duplicate_bevel_edge")
    );

    // Zero edge index refused by name.
    assert_eq!(
        selected_bevel_batch(Some(vec![edge_ref(0, REV_1)]), false, 1.0).validate(0.001),
        Err("unknown_bevel_edge_index")
    );

    // Invalid/non-positive/NaN/Inf size refused by name.
    for bad_size in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e9] {
        assert_eq!(
            selected_bevel_batch(Some(vec![edge_ref(1, REV_1)]), false, bad_size).validate(0.001),
            Err("invalid_bevel_size")
        );
    }

    // Same named refusals propagate through catalog::validate and MCP validate_mcp.
    let empty_val = serde_json::to_value(&empty_batch).unwrap();
    let call = ToolCall {
        id: "c_empty".into(),
        name: "narwhal_model".into(),
        arguments: serde_json::from_value(empty_val.clone()).unwrap(),
    };
    assert_eq!(catalog::validate(&call), Err("bevel_edges_empty"));

    let mcp_args = Map::from_iter([
        ("request_id".into(), json!("req-empty")),
        ("batch".into(), empty_val),
    ]);
    assert_eq!(
        modeling::validate_mcp("narwhal.model", &mcp_args),
        Err("bevel_edges_empty")
    );
}

#[test]
fn ffi_plan_bevel_edges_refuses_stale_revision_and_out_of_range_edges_without_widening() {
    let valid_reply = ffi_exchange(json!({
        "op": "plan_bevel_edges",
        "source_id": BOX_UUID,
        "size": 1.0,
        "chamfer": false,
        "tolerance": 0.001,
        "current_revision": REV_1,
        "edge_count": 12,
        "edges": [
            {"edge_index": 9, "source_revision": REV_1},
            {"edge_index": 3, "source_revision": REV_1},
            {"edge_index": 6, "source_revision": REV_1},
            {"edge_index": 1, "source_revision": REV_1}
        ]
    }));
    assert_eq!(valid_reply["status"], "bevel_plan");
    assert_eq!(valid_reply["mode"], "selected_edges");
    assert_eq!(valid_reply["edge_indices"], json!([1, 3, 6, 9]));

    let stale_reply = ffi_exchange(json!({
        "op": "plan_bevel_edges",
        "source_id": BOX_UUID,
        "size": 1.0,
        "chamfer": false,
        "tolerance": 0.001,
        "current_revision": REV_2,
        "edge_count": 12,
        "edges": [{"edge_index": 1, "source_revision": REV_1}]
    }));
    assert_eq!(stale_reply["status"], "failed");
    assert_eq!(stale_reply["code"], "stale_bevel_source_revision");

    let oob_reply = ffi_exchange(json!({
        "op": "plan_bevel_edges",
        "source_id": BOX_UUID,
        "size": 1.0,
        "chamfer": false,
        "tolerance": 0.001,
        "current_revision": REV_1,
        "edge_count": 12,
        "edges": [{"edge_index": 13, "source_revision": REV_1}]
    }));
    assert_eq!(oob_reply["status"], "failed");
    assert_eq!(oob_reply["code"], "unknown_bevel_edge_index");

    // Sparse non-degenerate edge indices (e.g. skipped degenerate edge 3) keep exact
    // 1-based topology indices above len(raw_edges) and reject omitted gap indices.
    let sparse_ok = ffi_exchange(json!({
        "op": "plan_bevel_edges",
        "source_id": BOX_UUID,
        "size": 1.0,
        "chamfer": false,
        "tolerance": 0.001,
        "current_revision": REV_1,
        "edge_count": 4,
        "available_indices": [1, 2, 4, 5],
        "edges": [{"edge_index": 5, "source_revision": REV_1}]
    }));
    assert_eq!(sparse_ok["status"], "bevel_plan");
    assert_eq!(sparse_ok["edge_indices"], json!([5]));

    let sparse_gap = ffi_exchange(json!({
        "op": "plan_bevel_edges",
        "source_id": BOX_UUID,
        "size": 1.0,
        "chamfer": false,
        "tolerance": 0.001,
        "current_revision": REV_1,
        "edge_count": 4,
        "available_indices": [1, 2, 4, 5],
        "edges": [{"edge_index": 3, "source_revision": REV_1}]
    }));
    assert_eq!(sparse_gap["status"], "failed");
    assert_eq!(sparse_gap["code"], "unknown_bevel_edge_index");
}

#[test]
fn four_vertical_edges_fillet_and_chamfer_gate_and_verify_exact_analytic_receipts() {
    // Request in unsorted order [9, 3, 6, 1]; receipt canonicalizes to [1, 3, 6, 9].
    let edges = vec![
        edge_ref(9, REV_1),
        edge_ref(3, REV_1),
        edge_ref(6, REV_1),
        edge_ref(1, REV_1),
    ];
    let fillet_batch = selected_bevel_batch(Some(edges.clone()), false, 1.0);
    assert_eq!(fillet_batch.validate(0.001), Ok(()));

    // MCP validation accepts valid selected-edge bevel.
    let batch_val = serde_json::to_value(&fillet_batch).unwrap();
    let mcp_args = Map::from_iter([
        ("request_id".into(), json!("req-bevel-4")),
        ("batch".into(), batch_val),
    ]);
    assert_eq!(modeling::validate_mcp("narwhal.model", &mcp_args), Ok(()));

    // Review mode requires explicit owner approval before consume.
    let mut gate = Gate::default();
    assert_eq!(gate.mode(), Mode::Review);
    let staged = gate
        .stage(
            owner(),
            "call-fillet-4".into(),
            fillet_batch.clone(),
            context(),
        )
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let t = ticket(&staged);
    assert_eq!(
        gate.consume(&t, &context()),
        Err("modeling_approval_required")
    );
    gate.decide(&t, &context(), true).unwrap();
    gate.consume(&t, &context()).unwrap();

    // 4 vertical edges of a 10x10x10 box filleted with r=1.0 -> {PLANE: 6, CYLINDER: 4}.
    let four_edge_fillet_receipt = json!({
        "applied": true,
        "label": "Fillet selected",
        "undo_serial": 5,
        "objects": [{
            "step": "bevel_step",
            "object_id": BOX_UUID,
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]],
            "volume": 1000.0 - 4.0 * (4.0 - std::f64::consts::PI) * 1.0 * 1.0 * 10.0,
            "recipe_kind": "fillet",
            "bevel_edges": [1, 3, 6, 9],
            "face_types": {"PLANE": 6, "CYLINDER": 4}
        }]
    });
    assert_eq!(
        bevel_edges::verify_face_types_match(
            &four_edge_fillet_receipt["objects"][0],
            &BTreeMap::from([("PLANE".into(), 6), ("CYLINDER".into(), 4)]),
        ),
        Ok(())
    );
    assert_eq!(
        gate.publication(&t, four_edge_fillet_receipt, false),
        Ok(json!({"status": "modeling_recorded"}))
    );

    // Build mode executes selected-edge chamfer after explicit Build authorization.
    gate.set_mode(Mode::Build).unwrap();
    let chamfer_batch = selected_bevel_batch(Some(edges), true, 1.0);
    let staged_chamfer = gate
        .stage(owner(), "call-chamfer-4".into(), chamfer_batch, context())
        .unwrap();
    assert_eq!(staged_chamfer["status"], "modeling_approved");
    let tc = ticket(&staged_chamfer);
    gate.consume(&tc, &context()).unwrap();
    let four_edge_chamfer_receipt = json!({
        "applied": true,
        "label": "Chamfer selected",
        "undo_serial": 6,
        "objects": [{
            "step": "bevel_step",
            "object_id": BOX_UUID,
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]],
            "volume": 980.0,
            "recipe_kind": "chamfer",
            "bevel_edges": [1, 3, 6, 9],
            "face_types": {"PLANE": 10}
        }]
    });
    assert_eq!(
        gate.publication(&tc, four_edge_chamfer_receipt, false),
        Ok(json!({"status": "modeling_recorded"}))
    );

    // If an implementation silently widens selected-edge bevel to all 12 edges
    // ({PLANE:6, CYLINDER:12, SPHERE:8} and no selected bevel_edges), receipt
    // verification MUST reject it by name!
    let staged_bad = gate
        .stage(owner(), "call-widened".into(), fillet_batch, context())
        .unwrap();
    let tb = ticket(&staged_bad);
    gate.consume(&tb, &context()).unwrap();
    let widened_receipt = json!({
        "applied": true,
        "label": "Fillet selected",
        "undo_serial": 7,
        "objects": [{
            "step": "bevel_step",
            "object_id": BOX_UUID,
            "valid": true,
            "solid": true,
            "airtight": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]],
            "volume": 970.0,
            "recipe_kind": "fillet",
            "face_types": {"PLANE": 6, "CYLINDER": 12, "SPHERE": 8}
        }]
    });
    assert_eq!(
        gate.publication(&tb, widened_receipt, false),
        Err("modeling_bevel_edges_unverified")
    );
}

#[test]
fn retry_guidance_and_candidate_diff_handle_selected_edge_bevel() {
    let stale_advice = retry_guidance::classify(&AdviceInput {
        domain: Domain::Modeling,
        request_id: Some("req_1".into()),
        publication: PublicationState::NotApplied,
        status: Some("refused".into()),
        code: Some("stale_bevel_source_revision".into()),
        outcome: None,
        is_error: true,
        provider_hint: None,
    })
    .unwrap();
    assert_eq!(stale_advice.action, RecoveryAction::RefreshThenNewReview);
    assert!(stale_advice.requires_fresh_reads);

    for code in [
        "bevel_edges_empty",
        "bevel_edges_limit",
        "duplicate_bevel_edge",
        "unknown_bevel_edge_index",
        "invalid_bevel_size",
    ] {
        let advice = retry_guidance::classify(&AdviceInput {
            domain: Domain::Modeling,
            request_id: Some("req_2".into()),
            publication: PublicationState::NotApplied,
            status: Some("refused".into()),
            code: Some(code.into()),
            outcome: None,
            is_error: true,
            provider_hint: None,
        })
        .unwrap();
        assert_eq!(advice.action, RecoveryAction::CorrectArguments, "{code}");
    }

    let b1 = selected_bevel_batch(
        Some(vec![edge_ref(1, REV_1), edge_ref(3, REV_1)]),
        false,
        1.0,
    );
    let b2 = selected_bevel_batch(
        Some(vec![edge_ref(1, REV_1), edge_ref(6, REV_1)]),
        false,
        1.0,
    );
    let diff = candidate_diff::compare(&b1, &b2).unwrap();
    assert_eq!(diff["identical_syntax"], false);
    assert_eq!(diff["paths"], json!(["steps.bevel_step.action.edges[1]"]));
    let _ = OUT_UUID;
}
