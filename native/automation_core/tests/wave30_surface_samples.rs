//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline deterministic Rust integration tests for Issue #637:
//! bounded parameter samples of a single untrimmed exact surface
//! (`narwhal_surface_samples` / `narwhal.surface_samples`).

use narwhal_automation::{
    actions, catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling, narwhal_workflow_json,
    provider::{Provider, ToolResult},
    surface_inspection,
};
use serde_json::{Map, Value, json};

const SURFACE_UUID: &str = "123e4567-e89b-12d3-a456-426614174000";

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "test-model".into(),
            endpoint: "http://localhost:11434/v1".into(),
            credential_env: "TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn binding_json(doc: &str) -> Value {
    json!({
        "config": {
            "provider_id": "openai_compatible",
            "model": "test-model",
            "endpoint": "http://localhost:11434/v1",
            "credential_env": "TEST_KEY",
            "allow_insecure_remote": false,
            "include_selection": true
        },
        "document_context": doc,
        "allow_reads": true
    })
}

fn call_ffi(handle: u64, request: Value) -> Result<Value, String> {
    let raw = serde_json::to_vec(&request).unwrap();
    let mut out = vec![0u8; 524_288];
    let n = unsafe {
        narwhal_workflow_json(handle, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
    };
    if n < 0 {
        return Err(format!("ffi_status_{n}"));
    }
    let slice = out.get(..n as usize).ok_or("bad_output_len")?;
    serde_json::from_slice(slice).map_err(|e| e.to_string())
}

fn assert_vec3_close(actual: &Value, expected: [f64; 3], tol: f64, label: &str) {
    let arr = actual.as_array().expect("expected 3-element array");
    assert_eq!(arr.len(), 3, "{label}: expected 3 elements");
    for (i, (v, &e)) in arr.iter().zip(expected.iter()).enumerate() {
        let a = v.as_f64().expect("expected finite f64");
        assert!(
            (a - e).abs() <= tol,
            "{label}[{i}]: expected {e:.16}, got {a:.16}"
        );
    }
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

#[test]
fn catalog_and_mcp_registration_enforce_strict_boundaries() {
    let agent = catalog::agent_definitions();
    let tool = agent
        .iter()
        .find(|t| t.name == "narwhal_surface_samples")
        .expect("narwhal_surface_samples must be in agent_definitions");
    assert_eq!(tool.parameters, surface_inspection::samples_schema());
    assert_eq!(tool.parameters["additionalProperties"], json!(false));

    let ops = actions::agent_operations();
    assert!(
        ops["inspection_tools"]
            .as_array()
            .unwrap()
            .contains(&json!("narwhal_surface_samples"))
    );

    assert_eq!(
        modeling::mcp_schema("narwhal.surface_samples"),
        surface_inspection::samples_schema()
    );
    let valid_args = map(json!({"object_id": SURFACE_UUID, "uv_pairs": [[0.25, 0.5]]}));
    assert_eq!(
        modeling::validate_mcp("narwhal.surface_samples", &valid_args),
        Ok(())
    );
    // Metadata-only reader must refuse modeling/surface-sampling tools.
    assert_eq!(
        catalog::validate_read("narwhal.surface_samples", &valid_args),
        Err("tool_not_allowed")
    );
}

#[test]
fn literal_asymmetric_domain_plane_mapping_and_assembly() {
    // P(u, v) = (u, 2v, 1), u in [0, 2], v in [0, 3].
    // Normalized (0.25, 0.5) -> raw (0.5, 1.5).
    let args = json!({
        "object_id": SURFACE_UUID,
        "uv_pairs": [[0.25, 0.5]]
    });
    let plan = call_ffi(
        0,
        json!({
            "op": "surface_sample_plan",
            "arguments": args,
            "domain_u": [0.0, 2.0],
            "domain_v": [0.0, 3.0]
        }),
    )
    .expect("plan must succeed");
    assert_eq!(plan["status"], "surface_sample_plan");
    let raw_uvs: Vec<f64> = plan["raw_uvs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert_eq!(raw_uvs, vec![0.5, 1.5]);

    let assembled = call_ffi(
        0,
        json!({
            "op": "surface_samples_assemble",
            "object_id": SURFACE_UUID,
            "domain_u": [0.0, 2.0],
            "domain_v": [0.0, 3.0],
            "normalized_uvs": [[0.25, 0.5]],
            "raw_samples": [
                0.5, 3.0, 1.0,
                1.0, 0.0, 0.0,
                0.0, 2.0, 0.0,
                0.0, 0.0, 1.0
            ],
            "units": "millimeters"
        }),
    )
    .expect("assembly must succeed");
    assert_eq!(assembled["available"], true);
    assert_eq!(assembled["geometry_changed"], false);
    assert_eq!(assembled["sample_count"], 1);
    assert_eq!(assembled["domain_u"], json!([0.0, 2.0]));
    assert_eq!(assembled["domain_v"], json!([0.0, 3.0]));
    let s = &assembled["samples"][0];
    assert_eq!(s["normalized_uv"], json!([0.25, 0.5]));
    assert_eq!(s["raw_uv"], json!([0.5, 1.5]));
    assert_vec3_close(&s["point"], [0.5, 3.0, 1.0], 1e-14, "plane point");
    assert_vec3_close(&s["derivative_u"], [1.0, 0.0, 0.0], 1e-14, "plane dP/du");
    // Raw derivative_v is [0, 2, 0], NOT unit [0, 1, 0] and NOT normalized-domain [0, 6, 0].
    assert_vec3_close(&s["derivative_v"], [0.0, 2.0, 0.0], 1e-14, "plane dP/dv");
    assert_vec3_close(&s["unit_tangent_u"], [1.0, 0.0, 0.0], 1e-14, "plane Tu");
    assert_vec3_close(&s["unit_tangent_v"], [0.0, 1.0, 0.0], 1e-14, "plane Tv");
    assert_vec3_close(&s["normal"], [0.0, 0.0, 1.0], 1e-14, "plane normal");
}

#[test]
fn literal_rational_curved_patch_mapping_and_assembly() {
    // S(u, v) = (2u/(1+u), v, (2u/(1+u))^2), u, v in [0, 1], at (0.5, 0.25).
    let plan = surface_inspection::plan_raw_uvs(
        &map(json!({"object_id": SURFACE_UUID, "uv_pairs": [[0.5, 0.25]]})),
        [0.0, 1.0],
        [0.0, 1.0],
    )
    .expect("plan must succeed");
    assert_eq!(plan["raw_uvs"], json!([0.5, 0.25]));

    let assembled = surface_inspection::assemble_samples(
        SURFACE_UUID,
        [0.0, 1.0],
        [0.0, 1.0],
        &[[0.5, 0.25]],
        &[
            2.0 / 3.0,
            0.25,
            4.0 / 9.0,
            8.0 / 9.0,
            0.0,
            32.0 / 27.0,
            0.0,
            1.0,
            0.0,
            -0.8,
            0.0,
            0.6,
        ],
        "millimeters",
    )
    .expect("rational assembly must succeed");

    let s = &assembled["samples"][0];
    assert_vec3_close(&s["point"], [2.0 / 3.0, 0.25, 4.0 / 9.0], 1e-14, "point");
    assert_vec3_close(
        &s["derivative_u"],
        [8.0 / 9.0, 0.0, 32.0 / 27.0],
        1e-14,
        "dP/du",
    );
    assert_vec3_close(&s["derivative_v"], [0.0, 1.0, 0.0], 1e-14, "dP/dv");
    assert_vec3_close(&s["unit_tangent_u"], [0.6, 0.0, 0.8], 1e-14, "Tu");
    assert_vec3_close(&s["unit_tangent_v"], [0.0, 1.0, 0.0], 1e-14, "Tv");
    assert_vec3_close(&s["normal"], [-0.8, 0.0, 0.6], 1e-14, "normal");
}

#[test]
fn singular_parallel_inverted_and_bad_domain_inputs_refuse_by_name() {
    // Bad domains
    assert_eq!(
        surface_inspection::plan_raw_uvs(
            &map(json!({"object_id": SURFACE_UUID, "uv_pairs": [[0.5, 0.5]]})),
            [2.0, 2.0],
            [0.0, 1.0],
        ),
        Err("invalid_surface_domain")
    );
    assert_eq!(
        surface_inspection::plan_raw_uvs(
            &map(json!({"object_id": SURFACE_UUID, "uv_pairs": [[0.5, 0.5]]})),
            [0.0, 1.0],
            [3.0, 1.0],
        ),
        Err("invalid_surface_domain")
    );

    // Zero derivative_u
    assert_eq!(
        surface_inspection::assemble_samples(
            SURFACE_UUID,
            [0.0, 1.0],
            [0.0, 1.0],
            &[[0.5, 0.5]],
            &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            "millimeters",
        ),
        Err("singular_surface_derivative")
    );

    // Parallel derivatives
    assert_eq!(
        surface_inspection::assemble_samples(
            SURFACE_UUID,
            [0.0, 1.0],
            [0.0, 1.0],
            &[[0.5, 0.5]],
            &[0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 5.0, 0.0, 0.0, 0.0, 0.0, 1.0],
            "millimeters",
        ),
        Err("singular_surface_normal")
    );

    // Inverted normal (disagrees with dP/du x dP/dv orientation)
    assert_eq!(
        surface_inspection::assemble_samples(
            SURFACE_UUID,
            [0.0, 1.0],
            [0.0, 1.0],
            &[[0.5, 0.5]],
            &[0.5, 3.0, 1.0, 1.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, -1.0],
            "millimeters",
        ),
        Err("inconsistent_surface_normal")
    );

    // Non-finite raw sample
    assert_eq!(
        surface_inspection::assemble_samples(
            SURFACE_UUID,
            [0.0, 1.0],
            [0.0, 1.0],
            &[[0.5, 0.5]],
            &[
                f64::NAN,
                3.0,
                1.0,
                1.0,
                0.0,
                0.0,
                0.0,
                2.0,
                0.0,
                0.0,
                0.0,
                1.0
            ],
            "millimeters",
        ),
        Err("invalid_surface_samples")
    );

    // Incomplete raw sample buffer
    assert_eq!(
        surface_inspection::assemble_samples(
            SURFACE_UUID,
            [0.0, 1.0],
            [0.0, 1.0],
            &[[0.5, 0.5]],
            &[0.5, 3.0, 1.0, 1.0, 0.0, 0.0],
            "millimeters",
        ),
        Err("invalid_surface_samples")
    );
}

#[test]
fn accepted_call_lifecycle_stale_cancel_replace_and_replay_controls() {
    let b1 = binding("doc-D-rev-R1");
    let b2 = binding("doc-D-rev-R2");

    // 1. Happy accepted-call route with zero publications / zero Undo.
    let mut conv = Conversation::new(1, b1.clone()).unwrap();
    let ready = conv
        .begin(
            b1.clone(),
            Some("Sample the surface".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let reply = json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_srf_1",
                    "type": "function",
                    "function": {
                        "name": "narwhal_surface_samples",
                        "arguments": serde_json::to_string(&json!({
                            "object_id": SURFACE_UUID,
                            "uv_pairs": [[0.25, 0.5]]
                        })).unwrap()
                    }
                }]
            }
        }]
    });
    let completed = conv.complete(tok.clone(), b1.clone(), Some(reply.to_string()), None);
    assert_eq!(completed["status"], "tool_calls");

    // Current context R1 resolves to surface_samples read-only plan.
    let resolved = conv.resolve_call(&tok, b1.clone(), "call_srf_1").unwrap();
    assert_eq!(resolved["kind"], "surface_samples");
    assert_eq!(resolved["arguments"]["object_id"], SURFACE_UUID);

    let assembled = surface_inspection::assemble_samples(
        SURFACE_UUID,
        [0.0, 2.0],
        [0.0, 3.0],
        &[[0.25, 0.5]],
        &[0.5, 3.0, 1.0, 1.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 1.0],
        "millimeters",
    )
    .unwrap();
    let result_item = ToolResult {
        call_id: "call_srf_1".into(),
        output: assembled,
        is_error: false,
    };

    // Valid context R1 accepts results once.
    let next = conv
        .results(tok.clone(), b1.clone(), vec![result_item.clone()])
        .unwrap();
    assert_eq!(next["status"], "tool_results_recorded");

    // Duplicate / replayed result with the same token is refused (zero second effects).
    assert!(
        conv.results(tok, b1.clone(), vec![result_item.clone()])
            .is_err()
    );

    // 1b. Stale context D at R1 -> R2 refuses resolve_call and results.
    let mut conv_stale = Conversation::new(10, b1.clone()).unwrap();
    let ready_stale = conv_stale
        .begin(b1.clone(), Some("Sample".into()), Value::Null, 60_000, 2048)
        .unwrap();
    let tok_stale: Token = serde_json::from_value(ready_stale["token"].clone()).unwrap();
    assert_eq!(
        conv_stale.complete(tok_stale.clone(), b1.clone(), Some(reply.to_string()), None)["status"],
        "tool_calls"
    );
    assert!(
        conv_stale
            .resolve_call(&tok_stale, b2.clone(), "call_srf_1")
            .is_err()
    );
    assert!(
        conv_stale
            .results(tok_stale, b2, vec![result_item])
            .is_err()
    );

    // 2. Cancellation refuses queued resolve_call and results.
    let mut conv_cancel = Conversation::new(2, b1.clone()).unwrap();
    let ready2 = conv_cancel
        .begin(b1.clone(), Some("Sample".into()), Value::Null, 60_000, 2048)
        .unwrap();
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    let reply2 = json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_srf_2",
                    "type": "function",
                    "function": {
                        "name": "narwhal_surface_samples",
                        "arguments": serde_json::to_string(&json!({
                            "object_id": SURFACE_UUID,
                            "uv_pairs": [[0.5, 0.25]]
                        })).unwrap()
                    }
                }]
            }
        }]
    });
    let completed2 = conv_cancel.complete(tok2.clone(), b1.clone(), Some(reply2.to_string()), None);
    assert_eq!(completed2["status"], "tool_calls");
    conv_cancel.cancel();
    assert!(
        conv_cancel
            .resolve_call(&tok2, b1.clone(), "call_srf_2")
            .is_err()
    );

    // 3. Replaced / closed session via FFI rejects old handle.
    let created = call_ffi(
        0,
        json!({"op": "create", "binding": binding_json("doc-D-rev-R1")}),
    )
    .unwrap();
    let handle = created["handle"].as_u64().unwrap();
    let closed = call_ffi(handle, json!({"op": "close"})).unwrap();
    assert_eq!(closed["status"], "closed");
    let stale_state = call_ffi(handle, json!({"op": "state"})).unwrap();
    assert_eq!(stale_state["status"], "failed");
    assert_eq!(stale_state["code"], "unknown_session");
}
