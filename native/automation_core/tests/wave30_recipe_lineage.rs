// SPDX-License-Identifier: GPL-3.0-or-later
//! Wave 30 integration tests for bounded, redacted exact recipe lineage inspection (#638).

use narwhal_automation::{
    actions, catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling, narwhal_workflow_json,
    provider::{Provider, ToolCall},
    recipe_lineage::{self, LineageInput, MAX_DEPTH, MAX_NODES},
};
use serde_json::{Map, Value, json};

const OBJ_ID: &str = "123e4567-e89b-12d3-a456-426614174000";

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::Openai,
            model: "local-test-model".into(),
            endpoint: "http://127.0.0.1:8080/v1".into(),
            credential_env: "TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn ffi(handle: u64, payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut out = vec![0u8; 524_288];
    let size = unsafe {
        narwhal_workflow_json(handle, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
    };
    assert!(size > 0 && size as usize <= out.len(), "ffi failed: {size}");
    serde_json::from_slice(&out[..size as usize]).unwrap()
}

fn raw_tool_call(call_id: &str, name: &str, args: &Value) -> String {
    serde_json::to_string(&json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": serde_json::to_string(args).unwrap()
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }]
    }))
    .unwrap()
}

fn box_recipe(dx: f64, dy: f64, dz: f64) -> Value {
    json!({"kind": "box", "dx": dx, "dy": dy, "dz": dz})
}

fn cylinder_recipe(radius: f64, height: f64) -> Value {
    json!({"kind": "cylinder", "radius": radius, "height": height})
}

#[test]
fn transformed_box_minus_cylinder_emits_normalized_xform_and_deterministic_children() {
    // Transformed Difference has a persisted xform on the boolean node itself,
    // NOT a separate kind="transform" node.
    let recipe = json!({
        "kind": "boolean",
        "op": "DIFFERENCE",
        "merge_coplanar": true,
        "xform": [
            1.0, 0.0, 0.0, 25.0,
            0.0, 1.0, 0.0, -10.0,
            0.0, 0.0, 1.0, 5.0,
            0.0, 0.0, 0.0, 1.0
        ],
        "a": box_recipe(40.0, 30.0, 20.0),
        "b": cylinder_recipe(6.0, 24.0)
    });

    let out = ffi(
        0,
        json!({
            "op": "summarize_recipe_lineage",
            "object_id": OBJ_ID,
            "object_found": true,
            "geometry_valid": true,
            "has_exact_master": true,
            "honesty_problem_present": false,
            "recipe": recipe
        }),
    );

    assert_eq!(out["available"], json!(true));
    assert_eq!(out["status"], json!("complete"));
    assert_eq!(out["exactness_status"], json!("exact_master_present"));
    assert_eq!(out["explanatory_provenance_only"], json!(true));
    assert_eq!(out["proof_of_replayability"], json!(false));
    assert_eq!(out["geometry_changed"], json!(false));
    assert_eq!(out["truncated"], json!(false));
    assert_eq!(out["truncation_reason"], Value::Null);
    assert_eq!(out["node_count"], json!(3));
    assert_eq!(out["max_depth_observed"], json!(1));
    assert_eq!(out["contains_unknown_kind"], json!(false));
    assert_eq!(out["redacted_key_count"], json!(0));

    let root = &out["lineage"];
    assert_eq!(root["kind"], json!("boolean"));
    assert_eq!(root["known_kind"], json!(true));
    assert_eq!(root["operation"], json!("difference"));
    assert_eq!(root["parameters"]["merge_coplanar"], json!(true));

    // Normalized transform annotation derived from persisted node xform, never a synthetic recipe node.
    assert_eq!(root["transform"]["derived_from"], json!("node_xform"));
    assert_eq!(root["transform"]["synthetic_recipe_node"], json!(false));
    assert_eq!(root["transform"]["classification"], json!("translation"));
    assert_eq!(root["transform"]["has_translation"], json!(true));
    assert_eq!(root["transform"]["translation"], json!([25.0, -10.0, 5.0]));
    assert_eq!(root["transform"]["has_rotation_or_scale"], json!(false));
    assert_eq!(root["transform"]["uniform_scale"], json!(1.0));
    assert_eq!(root["transform"]["determinant"], json!(1.0));

    // Deterministic child ordering: left (box) then right (cylinder).
    let children = root["children"].as_array().unwrap();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0]["role"], json!("left"));
    assert_eq!(children[0]["node"]["kind"], json!("box"));
    assert_eq!(
        children[0]["node"]["parameters"],
        json!({"dx": 40.0, "dy": 30.0, "dz": 20.0})
    );
    assert_eq!(children[1]["role"], json!("right"));
    assert_eq!(children[1]["node"]["kind"], json!("cylinder"));
    assert_eq!(
        children[1]["node"]["parameters"],
        json!({"radius": 6.0, "height": 24.0})
    );
}

#[test]
fn depth_limit_exceeded_produces_named_bounded_incomplete_status() {
    // Build a chain of depth 10 (> MAX_DEPTH = 8): 10 nested fillets wrapping a box.
    let mut node = box_recipe(10.0, 10.0, 10.0);
    for _ in 0..10 {
        node = json!({"kind": "fillet", "size": 0.5, "a": node});
    }

    let out = recipe_lineage::summarize(&LineageInput {
        object_id: OBJ_ID.into(),
        object_found: true,
        geometry_valid: true,
        has_exact_master: true,
        honesty_problem_present: false,
        recipe: Some(node),
    })
    .unwrap();

    assert_eq!(out["available"], json!(true));
    assert_eq!(out["status"], json!("bounded_incomplete"));
    assert_eq!(out["truncated"], json!(true));
    assert_eq!(out["truncation_reason"], json!("max_depth_exceeded"));
    assert_eq!(out["max_depth_observed"], json!(MAX_DEPTH));
    assert_eq!(out["limits"], json!({"max_depth": 8, "max_nodes": 128}));

    // Walk down 8 edges to verify depth 9 is a truncation marker.
    let mut cursor = &out["lineage"];
    for _ in 0..=MAX_DEPTH {
        cursor = &cursor["children"][0]["node"];
    }
    assert_eq!(cursor["kind"], json!("truncated"));
    assert_eq!(cursor["truncated"], json!(true));
    assert_eq!(cursor["reason"], json!("max_depth_exceeded"));
    assert_eq!(cursor["depth"], json!(MAX_DEPTH + 1));
}

#[test]
fn node_limit_exceeded_produces_named_bounded_incomplete_status() {
    // Wide join_exact with 140 box operands (> MAX_NODES = 128) at depth 1.
    let operands: Vec<Value> = (0..140).map(|_| box_recipe(1.0, 1.0, 1.0)).collect();
    let recipe = json!({
        "kind": "join_exact",
        "version": 1,
        "tolerance": 0.001,
        "operands": operands,
        "result": {"opaque_brep": "SECRET_RESULT_BYTES"}
    });

    let out = recipe_lineage::summarize(&LineageInput {
        object_id: OBJ_ID.into(),
        object_found: true,
        geometry_valid: true,
        has_exact_master: true,
        honesty_problem_present: false,
        recipe: Some(recipe),
    })
    .unwrap();

    assert_eq!(out["available"], json!(true));
    assert_eq!(out["status"], json!("bounded_incomplete"));
    assert_eq!(out["truncated"], json!(true));
    assert_eq!(out["truncation_reason"], json!("max_nodes_exceeded"));
    assert_eq!(out["node_count"], json!(MAX_NODES));
    assert_eq!(out["lineage"]["opaque_payload_redacted"], json!(true));
    let serialized = serde_json::to_string(&out).unwrap();
    assert!(!serialized.contains("SECRET_RESULT_BYTES"));
}

#[test]
fn missing_recipe_and_missing_object_report_unavailable_never_mesh_derived() {
    let missing_recipe = recipe_lineage::summarize(&LineageInput {
        object_id: OBJ_ID.into(),
        object_found: true,
        geometry_valid: true,
        has_exact_master: false,
        honesty_problem_present: false,
        recipe: None,
    })
    .unwrap();
    assert_eq!(missing_recipe["available"], json!(false));
    assert_eq!(missing_recipe["status"], json!("unavailable"));
    assert_eq!(missing_recipe["code"], json!("recipe_unavailable"));
    assert_eq!(missing_recipe["exactness_status"], json!("missing_recipe"));
    assert!(missing_recipe.get("lineage").is_none());

    let missing_obj = recipe_lineage::summarize(&LineageInput {
        object_id: OBJ_ID.into(),
        object_found: false,
        geometry_valid: false,
        has_exact_master: false,
        honesty_problem_present: false,
        recipe: None,
    })
    .unwrap();
    assert_eq!(missing_obj["available"], json!(false));
    assert_eq!(missing_obj["status"], json!("unavailable"));
    assert_eq!(missing_obj["code"], json!("object_not_found"));
}

#[test]
fn unknown_kind_is_preserved_as_unknown_refused_and_never_leaks_malicious_kind_text() {
    let malicious_kind = "C:\\Users\\alice\\secrets\\custom_eval_kind";
    let recipe = json!({
        "kind": "boolean",
        "op": "UNION",
        "a": box_recipe(5.0, 5.0, 5.0),
        "b": {
            "kind": malicious_kind,
            "face_types": ["Plane", "Cylinder"],
            "secret_key": "TOP_SECRET_VALUE"
        }
    });

    let out = recipe_lineage::summarize(&LineageInput {
        object_id: OBJ_ID.into(),
        object_found: true,
        geometry_valid: true,
        has_exact_master: true,
        honesty_problem_present: false,
        recipe: Some(recipe),
    })
    .unwrap();

    assert_eq!(out["available"], json!(true));
    assert_eq!(out["status"], json!("unknown_kind_present"));
    assert_eq!(out["contains_unknown_kind"], json!(true));
    let right = &out["lineage"]["children"][1]["node"];
    assert_eq!(right["kind"], json!("unknown"));
    assert_eq!(right["known_kind"], json!(false));
    assert_eq!(right["refused"], json!(true));
    assert_eq!(right["reason"], json!("unknown_recipe_kind"));

    let serialized = serde_json::to_string(&out).unwrap();
    assert!(!serialized.contains(malicious_kind));
    assert!(!serialized.contains("TOP_SECRET_VALUE"));
    assert!(!serialized.contains("face_types"));
}

#[test]
fn malicious_extra_keys_and_opaque_payloads_never_expose_paths_secrets_or_code() {
    // Primary redaction sentinel fixture for mandatory mutation testing.
    let path_sentinel = "/home/operator/.ssh/id_ed25519_SENTINEL";
    let secret_sentinel = "sk-live-SUPER_SECRET_TOKEN_998877";
    let code_sentinel = "__import__('os').system('echo pwned')";
    let handle_sentinel = "0xDEADBEEF_OPAQUE_MASTER_HANDLE";
    let image_sentinel = "BASE64_SERIALIZED_3DM_DOCUMENT_IMAGE_BYTES";

    let recipe = json!({
        "kind": "boolean",
        "op": "DIFFERENCE",
        "a": {
            "kind": "box",
            "dx": 10.0,
            "dy": 10.0,
            "dz": 10.0,
            "file_path": path_sentinel,
            "api_secret": secret_sentinel,
            "eval_code": code_sentinel,
            "master_handle": handle_sentinel,
            "document_image": image_sentinel
        },
        "b": {
            "kind": "native_master",
            "data": image_sentinel,
            "encoding": "bintools_base64",
            "wrapper_type": "Brep",
            "user_note": secret_sentinel
        }
    });

    let out = recipe_lineage::summarize(&LineageInput {
        object_id: OBJ_ID.into(),
        object_found: true,
        geometry_valid: true,
        has_exact_master: true,
        honesty_problem_present: false,
        recipe: Some(recipe),
    })
    .unwrap();

    assert_eq!(out["available"], json!(true));
    assert_eq!(out["status"], json!("complete"));
    // 5 malicious extra keys on box + 1 extra key on native_master = 6 redacted keys.
    assert_eq!(out["redacted_key_count"], json!(6));
    assert_eq!(
        out["lineage"]["children"][1]["node"]["opaque_payload_redacted"],
        json!(true)
    );

    let serialized = serde_json::to_string(&out).unwrap();
    for forbidden in [
        path_sentinel,
        secret_sentinel,
        code_sentinel,
        handle_sentinel,
        image_sentinel,
        "file_path",
        "api_secret",
        "eval_code",
        "master_handle",
        "document_image",
        "user_note",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "redacted lineage leaked forbidden token {forbidden:?}: {serialized}"
        );
    }
}

#[test]
fn catalog_mcp_and_conversation_accepted_call_route_with_lifecycle_controls() {
    // 1. Registered in catalog::definitions, catalog::agent_definitions, and actions::agent_operations.
    assert!(
        catalog::definitions()
            .iter()
            .any(|t| t.name == "narwhal_recipe_lineage")
    );
    assert!(
        catalog::agent_definitions()
            .iter()
            .any(|t| t.name == "narwhal_recipe_lineage")
    );
    assert!(
        actions::agent_operations()["inspection_tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "narwhal_recipe_lineage")
    );

    // 2. Metadata-only reader refuses modeling lineage tool; opted-in modeling MCP accepts valid UUID only.
    let valid_args: Map<String, Value> =
        serde_json::from_value(json!({"object_id": OBJ_ID})).unwrap();
    assert_eq!(
        catalog::validate_read("narwhal.recipe_lineage", &valid_args),
        Err("tool_not_allowed")
    );
    assert!(modeling::validate_mcp("narwhal.recipe_lineage", &valid_args).is_ok());
    let bad_args: Map<String, Value> =
        serde_json::from_value(json!({"object_id": OBJ_ID, "path": "/etc/passwd"})).unwrap();
    assert_eq!(
        modeling::validate_mcp("narwhal.recipe_lineage", &bad_args),
        Err("invalid_recipe_lineage_arguments")
    );
    assert_eq!(
        catalog::validate(&ToolCall {
            id: "bad1".into(),
            name: "narwhal_recipe_lineage".into(),
            arguments: bad_args,
        }),
        Err("invalid_recipe_lineage_arguments")
    );

    // 3. Full Conversation accepted-call route -> resolve_call returns recipe_lineage plan.
    let b_r1 = binding("doc-D-rev-R1");
    let mut conv = Conversation::new(1, b_r1.clone()).unwrap();
    let ready = conv
        .begin(
            b_r1.clone(),
            Some("Inspect the exact recipe lineage of the part.".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok_r1: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let completed = conv.complete(
        tok_r1.clone(),
        b_r1.clone(),
        Some(raw_tool_call(
            "lin1",
            "narwhal_recipe_lineage",
            &json!({"object_id": OBJ_ID}),
        )),
        None,
    );
    assert_eq!(completed["status"], json!("tool_calls"));
    let plan = conv.resolve_call(&tok_r1, b_r1.clone(), "lin1").unwrap();
    assert_eq!(plan["kind"], json!("recipe_lineage"));
    assert_eq!(plan["arguments"], json!({"object_id": OBJ_ID}));

    // 4. Stale document context (D at R1 vs R2) refuses stale resolution with zero effects.
    let b_r2 = binding("doc-D-rev-R2");
    assert!(conv.resolve_call(&tok_r1, b_r2.clone(), "lin1").is_err());

    // 5. Session replacement (rebind) invalidates old token/completion.
    conv.rebind(b_r2.clone()).unwrap();
    assert!(conv.resolve_call(&tok_r1, b_r1.clone(), "lin1").is_err());
    assert!(conv.resolve_call(&tok_r1, b_r2.clone(), "lin1").is_err());

    // 6. Cancellation prevents resolving a queued tool call.
    let ready2 = conv
        .begin(
            b_r2.clone(),
            Some("Check lineage again.".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok_r2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    conv.cancel();
    let after_cancel = conv.complete(
        tok_r2.clone(),
        b_r2.clone(),
        Some(raw_tool_call(
            "lin2",
            "narwhal_recipe_lineage",
            &json!({"object_id": OBJ_ID}),
        )),
        None,
    );
    assert_ne!(after_cancel["status"], json!("tool_calls"));
    assert!(conv.resolve_call(&tok_r2, b_r2.clone(), "lin2").is_err());

    // 7. Duplicate/replayed call_id across turns is rejected with zero second effects.
    let ready3 = conv
        .begin(
            b_r2.clone(),
            Some("Read lineage once.".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok_r3: Token = serde_json::from_value(ready3["token"].clone()).unwrap();
    let comp3 = conv.complete(
        tok_r3.clone(),
        b_r2.clone(),
        Some(raw_tool_call(
            "dup_lin_1",
            "narwhal_recipe_lineage",
            &json!({"object_id": OBJ_ID}),
        )),
        None,
    );
    assert_eq!(comp3["status"], json!("tool_calls"));
    let lineage_result = ffi(
        0,
        json!({
            "op": "summarize_recipe_lineage",
            "object_id": OBJ_ID,
            "object_found": true,
            "geometry_valid": true,
            "has_exact_master": true,
            "honesty_problem_present": false,
            "recipe": box_recipe(10.0, 20.0, 30.0)
        }),
    );
    assert_eq!(lineage_result["geometry_changed"], json!(false));
    conv.results(
        tok_r3,
        b_r2.clone(),
        vec![narwhal_automation::provider::ToolResult {
            call_id: "dup_lin_1".into(),
            output: lineage_result,
            is_error: false,
        }],
    )
    .unwrap();
    let ready4 = conv
        .begin(b_r2.clone(), None, Value::Null, 30_000, 2048)
        .unwrap();
    let tok_r4: Token = serde_json::from_value(ready4["token"].clone()).unwrap();
    let replayed = conv.complete(
        tok_r4.clone(),
        b_r2.clone(),
        Some(raw_tool_call(
            "dup_lin_1",
            "narwhal_recipe_lineage",
            &json!({"object_id": OBJ_ID}),
        )),
        None,
    );
    assert_eq!(replayed["status"], json!("failed"));
    assert!(conv.resolve_call(&tok_r4, b_r2, "dup_lin_1").is_err());
}

#[test]
fn degree_and_reverse_retain_redacted_unary_lineage() {
    let out = recipe_lineage::summarize(&LineageInput {
        object_id: OBJ_ID.into(),
        object_found: true,
        geometry_valid: true,
        has_exact_master: true,
        honesty_problem_present: false,
        recipe: Some(json!({"kind":"degree", "degree":5, "secret":"never-emit",
            "a":{"kind":"reverse","a":{"kind":"native_master","data":"opaque-secret"}}})),
    })
    .unwrap();
    assert_eq!(out["status"], "complete");
    assert_eq!(out["node_count"], 3);
    assert_eq!(out["lineage"]["parameters"]["degree"], 5);
    assert_eq!(out["lineage"]["children"][0]["node"]["kind"], "reverse");
    assert_eq!(
        out["lineage"]["children"][0]["node"]["children"][0]["node"]["kind"],
        "native_master"
    );
    assert!(!out.to_string().contains("never-emit"));
    assert!(!out.to_string().contains("opaque-secret"));
}
