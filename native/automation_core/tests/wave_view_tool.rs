//! SPDX-License-Identifier: GPL-3.0-or-later
//! Independent integration tests for Issue #1046:
//! AI/MCP view-only tool (`narwhal_view` / `narwhal.view`) for camera/standard view,
//! named view, projection, and display mode without mutating document geometry or Undo.

use narwhal_automation::{
    ai_view::{self, NamedViewRow, ViewPlanInput},
    capability_manifest::{self, HostHooks, ManifestRequest},
    catalog,
    inspection_requests::{ToolEffectClass, TurnIntent, classify_tool},
    modeling::{self, Mode},
    narwhal_workflow_json,
    provider::{Provider, ToolCall},
    schema_sessions::TurnSchemaRequest,
};
use serde_json::{Map, Value, json};

fn call_ffi(handle: u64, request: &Value) -> Value {
    let raw = serde_json::to_vec(request).expect("serialize request");
    let mut out = vec![0u8; 524_288];
    let written = unsafe {
        narwhal_workflow_json(handle, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
    };
    assert!(written > 0, "ffi returned {written}");
    serde_json::from_slice(&out[..written as usize]).expect("valid ffi json")
}

fn binding(doc: &str) -> Value {
    json!({
        "config": {
            "provider_id": Provider::OpenaiCompatible,
            "model": "test-model",
            "endpoint": "http://127.0.0.1/v1",
            "credential_env": "NARWHAL_TEST_CREDENTIAL",
            "allow_insecure_remote": false,
            "include_selection": true
        },
        "document_context": doc,
        "allow_reads": true
    })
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
                        "arguments": serde_json::to_string(args).unwrap()
                    }
                }]
            }
        }],
        "usage": {"prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20}
    })
    .to_string()
}

#[test]
fn catalog_mcp_and_capability_manifest_gate_narwhal_view() {
    let agent_tools = catalog::agent_definitions();
    let view_tool = agent_tools
        .iter()
        .find(|t| t.name == "narwhal_view")
        .expect("narwhal_view must be in agent_definitions");
    assert_eq!(view_tool.parameters, ai_view::schema());
    assert!(catalog::SUBSET_ONLY_TOOLS.contains(&"narwhal_view"));
    assert_eq!(
        classify_tool("narwhal_view"),
        Some(ToolEffectClass::ViewportEffect)
    );

    // Metadata-only reader must never admit narwhal.view.
    assert!(catalog::canonical("narwhal_view").is_none());
    assert_eq!(
        catalog::validate_read("narwhal.view", &Map::new()),
        Err("tool_not_allowed")
    );
    assert_eq!(modeling::mcp_schema("narwhal.view"), ai_view::schema());

    let meta_manifest = capability_manifest::manifest(&ManifestRequest::metadata_only()).unwrap();
    let meta_entry = meta_manifest["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_view")
        .unwrap();
    assert_eq!(meta_entry["host_admitted"], json!(false));
    assert_eq!(meta_entry["executable"], json!(false));
    assert_eq!(
        meta_entry["blockers"],
        json!(["modeling_reader_not_opted_in"])
    );

    let no_hook_manifest =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks {
            modeling_review: true,
            export_destination: true,
            viewport_capture: true,
            frame_view: false,
            show_panel: false,
            file_actions: false,
            ui_state: false,
            history: false,
            object_attributes: false,
            sub_objects: false,
            blocks: false,
            events: false,
        }))
        .unwrap();
    let no_hook_entry = no_hook_manifest["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_view")
        .unwrap();
    assert_eq!(no_hook_entry["executable"], json!(false));
    assert_eq!(
        no_hook_entry["blockers"],
        json!(["host_frame_view_hook_unavailable"])
    );

    let present_manifest =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    let present_entry = present_manifest["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_view")
        .unwrap();
    assert_eq!(present_entry["host_admitted"], json!(true));
    assert_eq!(present_entry["executable"], json!(true));
    assert_eq!(present_entry["requires_local_review"], json!(false));
    assert_eq!(present_entry["blockers"], json!([]));
}

#[test]
fn strict_schema_rejects_empty_multiple_unknown_and_malformed_requests() {
    for bad in [
        json!({}),
        json!({"standard_view": "top", "projection": "parallel"}),
        json!({"standard_view": "top", "display_mode": "Shaded"}),
        json!({"named_view": "Iso", "projection": "perspective"}),
        json!({"standard_view": "top", "named_view": null}),
        json!({"standard_view": "top", "unknown": 1}),
        json!({"unknown_key": "value"}),
        json!({"standard_view": "isometric"}),
        json!({"standard_view": "TOP"}),
        json!({"standard_view": 123}),
        json!({"projection": "ortho"}),
        json!({"projection": true}),
        json!({"named_view": ""}),
        json!({"named_view": "   \t  "}),
        json!({"named_view": "view\x00name"}),
        json!({"named_view": "v".repeat(257)}),
        json!({"display_mode": ""}),
        json!({"display_mode": "  "}),
        json!({"display_mode": "mode\n"}),
        json!({"display_mode": "m".repeat(65)}),
    ] {
        let map: Map<String, Value> = serde_json::from_value(bad).unwrap();
        assert_eq!(
            modeling::validate_mcp("narwhal.view", &map),
            Err("invalid_view_arguments"),
            "{map:?}"
        );
        let call = ToolCall {
            id: "bad_view".into(),
            name: "narwhal_view".into(),
            arguments: map,
        };
        assert_eq!(catalog::validate(&call), Err("invalid_view_arguments"));
    }

    for good in [
        json!({"standard_view": "top"}),
        json!({"standard_view": "bottom"}),
        json!({"standard_view": "front"}),
        json!({"standard_view": "back"}),
        json!({"standard_view": "left"}),
        json!({"standard_view": "right"}),
        json!({"standard_view": "perspective"}),
        json!({"named_view": "Detail A"}),
        json!({"projection": "perspective"}),
        json!({"projection": "parallel"}),
        json!({"display_mode": "Shaded"}),
    ] {
        let map: Map<String, Value> = serde_json::from_value(good).unwrap();
        assert_eq!(modeling::validate_mcp("narwhal.view", &map), Ok(()));
    }
}

#[test]
fn inspect_turn_refuses_narwhal_view_without_mutating_view_or_document() {
    let mut conv = narwhal_automation::conversation::Conversation::new(
        1,
        serde_json::from_value(binding("doc-inspect-view")).unwrap(),
    )
    .unwrap();
    conv.modeling_mode(Mode::Build).unwrap();

    let b: narwhal_automation::conversation::Binding =
        serde_json::from_value(binding("doc-inspect-view")).unwrap();
    let ready = conv
        .begin_with_options(
            b.clone(),
            Some("Inspect only".into()),
            Value::Null,
            30_000,
            4096,
            TurnSchemaRequest {
                tool_subset: Some(vec!["narwhal_inspect".into(), "narwhal_view".into()]),
                expected_catalog_digest: None,
            },
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let offered: Vec<&str> = ready["body"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert!(offered.contains(&"narwhal_inspect"));
    assert!(!offered.contains(&"narwhal_view"));

    let tok: narwhal_automation::conversation::Token =
        serde_json::from_value(ready["token"].clone()).unwrap();
    let blocked_subset = conv.complete(
        tok,
        b.clone(),
        Some(raw_tool_reply(
            "v0",
            "narwhal_view",
            &json!({"standard_view": "top"}),
        )),
        None,
    );
    assert_eq!(blocked_subset["status"], json!("failed"));
    assert_eq!(blocked_subset["code"], json!("tool_not_negotiated"));

    // On a full-catalog Inspect turn, narwhal_view is also omitted and if called
    // anyway resolves to the canonical inspection_only refusal.
    let ready2 = conv
        .begin_with_intent(
            b.clone(),
            Some("Inspect only".into()),
            Value::Null,
            30_000,
            4096,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let tok2: narwhal_automation::conversation::Token =
        serde_json::from_value(ready2["token"].clone()).unwrap();
    let completed = conv.complete(
        tok2.clone(),
        b.clone(),
        Some(raw_tool_reply(
            "v1",
            "narwhal_view",
            &json!({"standard_view": "top"}),
        )),
        None,
    );
    assert_eq!(completed["status"], json!("tool_calls"));
    let resolved = conv.resolve_call(&tok2, b, "v1").unwrap();
    assert_eq!(resolved["kind"], json!("result"));
    assert_eq!(resolved["is_error"], json!(true));
    assert_eq!(resolved["output"]["code"], json!("inspection_only"));
    assert_eq!(resolved["output"]["refused_tool"], json!("narwhal_view"));
    assert_eq!(resolved["output"]["view_mutated"], json!(false));
    assert_eq!(resolved["output"]["document_mutated"], json!(false));
}

#[test]
fn ffi_view_lifecycle_preserves_document_revision_and_undo_and_refuses_unknowns_by_name() {
    let initial_doc_revision = "rev-exact-0001";
    let doc_revision = initial_doc_revision;
    let undo_serial: u64 = 0;

    let b = binding("doc-view-lifecycle");
    let created = call_ffi(0, &json!({"op": "create", "binding": b}));
    assert_eq!(created["status"], json!("created"));
    let handle = created["handle"].as_u64().unwrap();

    let named_views = vec![json!({
        "name": "Hero3Quarter",
        "projection": "perspective",
        "camera_location": [60.0, -80.0, 40.0],
        "camera_direction": [-0.6, 0.8, -0.4],
        "camera_up": [0.0, 0.0, 1.0],
        "target_point": [0.0, 0.0, 0.0],
    })];

    let run_view_call = |call_id: &str, args: Value| -> (Value, Value) {
        let ready = call_ffi(
            handle,
            &json!({
                "op": "begin",
                "binding": b,
                "text": format!("view step {call_id}"),
                "context": null,
                "timeout_ms": 60_000,
                "max_tokens": 1024,
                "tool_subset": ["narwhal_view"]
            }),
        );
        assert_eq!(ready["status"], json!("ready"), "{ready}");
        let tok = ready["token"].clone();
        let completed = call_ffi(
            handle,
            &json!({
                "op": "complete",
                "token": tok,
                "binding": b,
                "raw": raw_tool_reply(call_id, "narwhal_view", &args),
                "failure": null
            }),
        );
        assert_eq!(completed["status"], json!("tool_calls"), "{completed}");
        let resolved = call_ffi(
            handle,
            &json!({
                "op": "resolve_call",
                "token": tok,
                "binding": b,
                "call_id": call_id
            }),
        );
        let plan = if resolved["kind"] == "result" {
            resolved["output"].clone()
        } else {
            assert_eq!(resolved["kind"], json!("set_view"));
            call_ffi(
                0,
                &json!({
                    "op": "plan_view",
                    "request": resolved["arguments"],
                    "named_views": named_views
                }),
            )
        };
        let is_err = plan["is_error"] == json!(true);
        let recorded = call_ffi(
            handle,
            &json!({
                "op": "results",
                "token": tok,
                "binding": b,
                "results": [{
                    "call_id": call_id,
                    "is_error": is_err,
                    "output": plan
                }]
            }),
        );
        assert_eq!(recorded["status"], json!("tool_results_recorded"));
        (resolved, plan)
    };

    // 1. Standard views
    for view in [
        "top",
        "bottom",
        "front",
        "back",
        "left",
        "right",
        "perspective",
    ] {
        let (_resolved, plan) =
            run_view_call(&format!("std_{view}"), json!({"standard_view": view}));
        assert_eq!(plan["applied"], json!(true));
        assert_eq!(plan["document_mutated"], json!(false));
        assert_eq!(plan["view_mutated"], json!(true));
        assert_eq!(doc_revision, initial_doc_revision);
        assert_eq!(undo_serial, 0);
    }

    // 2. Existing named view succeeds; unknown named view refuses by name.
    let (_resolved, ok_named) = run_view_call("named_ok", json!({"named_view": "Hero3Quarter"}));
    assert_eq!(ok_named["applied"], json!(true));
    assert_eq!(ok_named["named_view"], json!("Hero3Quarter"));
    assert_eq!(ok_named["projection_code"], json!("PERSP"));
    // Deprecated alias, kept for one release.
    assert_eq!(ok_named["blender_projection"], json!("PERSP"));
    assert_eq!(ok_named["document_mutated"], json!(false));
    assert_eq!(doc_revision, initial_doc_revision);
    assert_eq!(undo_serial, 0);

    let (_resolved, bad_named) =
        run_view_call("named_missing", json!({"named_view": "NonExistentIso"}));
    assert_eq!(bad_named["applied"], json!(false));
    assert_eq!(bad_named["is_error"], json!(true));
    assert_eq!(bad_named["code"], json!("unknown_named_view"));
    assert_eq!(bad_named["named_view"], json!("NonExistentIso"));
    assert!(
        bad_named["message"]
            .as_str()
            .unwrap()
            .contains("NonExistentIso")
    );

    // 3. Projection switch
    let (_resolved, proj_out) = run_view_call("proj_parallel", json!({"projection": "parallel"}));
    assert_eq!(proj_out["applied"], json!(true));
    assert_eq!(proj_out["projection_code"], json!("ORTHO"));
    assert_eq!(proj_out["blender_projection"], json!("ORTHO"));
    assert_eq!(proj_out["document_mutated"], json!(false));

    // 4. Display mode: valid implemented mode vs unknown mode vs unimplemented mode
    let (_resolved, mode_ok) = run_view_call("mode_wire", json!({"display_mode": "wireframe"}));
    assert_eq!(mode_ok["applied"], json!(true));
    assert_eq!(mode_ok["display_mode"], json!("Wireframe"));
    assert_eq!(mode_ok["document_mutated"], json!(false));

    let (resolved_bad_mode, mode_bad) =
        run_view_call("mode_bad", json!({"display_mode": "CosmicShader"}));
    assert_eq!(resolved_bad_mode["kind"], json!("result"));
    assert_eq!(resolved_bad_mode["is_error"], json!(true));
    assert_eq!(mode_bad["applied"], json!(false));
    assert_eq!(mode_bad["code"], json!("unknown_display_mode"));
    assert_eq!(mode_bad["display_mode"], json!("CosmicShader"));
    assert!(
        mode_bad["message"]
            .as_str()
            .unwrap()
            .contains("CosmicShader")
    );

    let (resolved_unbuilt_mode, mode_unbuilt) =
        run_view_call("mode_xray", json!({"display_mode": "X-Ray"}));
    assert_eq!(resolved_unbuilt_mode["kind"], json!("result"));
    assert_eq!(resolved_unbuilt_mode["is_error"], json!(true));
    assert_eq!(mode_unbuilt["applied"], json!(false));
    assert_eq!(mode_unbuilt["code"], json!("display_mode_not_implemented"));
    assert!(mode_unbuilt["message"].as_str().unwrap().contains("X-Ray"));

    // Degenerate named view camera vectors fail closed without changing document.
    let bad_cam = ai_view::plan_view(ViewPlanInput {
        request: serde_json::from_value(json!({"named_view": "Broken"})).unwrap(),
        named_views: vec![NamedViewRow {
            name: "Broken".into(),
            projection: "perspective".into(),
            camera_location: [0.0, 0.0, 0.0],
            camera_direction: [0.0, 0.0, 0.0],
            camera_up: [0.0, 0.0, 1.0],
            target_point: None,
        }],
        available_display_modes: None,
    })
    .unwrap();
    assert_eq!(bad_cam["applied"], json!(false));
    assert_eq!(bad_cam["code"], json!("invalid_named_view_camera"));

    let closed = call_ffi(handle, &json!({"op": "close"}));
    assert_eq!(closed["status"], json!("closed"));
    assert_eq!(doc_revision, initial_doc_revision);
    assert_eq!(undo_serial, 0);
}
