// SPDX-License-Identifier: GPL-3.0-or-later
//! Acceptance tests for Issue #1049:
//! - Read-only `narwhal.ui_state`: known/bounded open panels and active tab IDs,
//!   bounded/redacted command prompt & options, and <= 16 command history entries
//!   with filesystem paths, URLs, and clipboard contents redacted/rejected.
//! - View-only `narwhal_show_panel` / `narwhal.show_panel`: brings existing
//!   panel/tab forward without rearranging layout, splitting viewports, adding
//!   Undo records, or changing document revision; refuses unknown panel/tab IDs
//!   and unknown keys by name.
//! - Capability manifest truthful blockers, TurnIntent::Inspect gating, and
//!   subset discovery.

use narwhal_automation::{
    capability_manifest::{self, HostHooks, ManifestRequest},
    catalog,
    conversation::{Binding, Config, Conversation, Token},
    inspection_requests::{ToolEffectClass, TurnIntent, classify_tool},
    modeling, narwhal_workflow_json,
    provider::{Provider, ToolCall},
    schema_sessions, ui_state,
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

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "test-model".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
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
                        "arguments": serde_json::to_string(args).unwrap()
                    }
                }]
            }
        }]
    })
    .to_string()
}

fn manifest_entry<'a>(manifest: &'a Value, name: &str) -> &'a Value {
    manifest["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == name)
        .unwrap_or_else(|| panic!("missing manifest entry {name}"))
}

#[test]
fn ui_state_ffi_redacts_paths_urls_clipboard_and_bounds_history_to_16() {
    let mut history: Vec<String> = (1..=14).map(|i| format!("Cmd{i}")).collect();
    history.extend([
        "CopyToClipboard".into(),
        "Open /home/alice/projects/secret_hull.3dm".into(),
        "Import \"C:\\Users\\Bob Smith\\My Documents\\propeller.step\"".into(),
        "Attach \\\\fileserver\\eng\\private\\frame.3dm".into(),
        "Load file:///Users/alice/Downloads/design.3dm".into(),
        "Fetch https://internal.corp/api?secret=12345".into(),
        "Paste clipboard: hunter2-private-token".into(),
        "Open ~/local_work/test.3dm".into(),
    ]);

    let resp = call_ffi(
        0,
        &json!({
            "op": "ui_state_read",
            "snapshot": {
                "open_panels": [
                    {"panel_id": "right_dock", "active_tab_id": "layers"},
                    {"panel_id": "toolbar", "active_tab_id": "curve_tools"},
                    {"panel_id": "command_bar", "active_tab_id": null}
                ],
                "command_prompt": {
                    "active_command": "ExtrudeCrv",
                    "prompt_text": "Extrude distance (/tmp/leak.3dm) or Scale=1/2:",
                    "options": ["BothSides=No", "Yes/No", "C:\\Windows\\System32\\cmd.exe"]
                },
                "command_history": history
            }
        }),
    );
    assert_eq!(resp["status"], "ui_state", "{resp}");
    let ui = &resp["ui_state"];
    assert_eq!(ui["schema"], ui_state::UI_STATE_SCHEMA);
    assert_eq!(ui["read_only"], true);
    assert_eq!(ui["document_mutated"], false);
    assert_eq!(ui["undo_records_added"], 0);
    assert_eq!(ui["history_limit"], 16);
    assert_eq!(ui["history_truncated"], true);
    assert_eq!(ui["omitted_history_count"], 6);

    let entries = ui["command_history"].as_array().unwrap();
    assert_eq!(entries.len(), 16);
    assert_eq!(entries[0], "Cmd7");
    assert_eq!(entries[8], "CopyToClipboard");

    let serialized = ui.to_string();
    for leaked in [
        "/home/alice",
        "secret_hull.3dm",
        "C:\\Users",
        "Bob Smith",
        "propeller.step",
        "\\\\fileserver",
        "frame.3dm",
        "file://",
        "design.3dm",
        "https://",
        "internal.corp",
        "hunter2-private-token",
        "~/local_work",
        "/tmp/leak.3dm",
        "System32",
    ] {
        assert!(
            !serialized.contains(leaked),
            "sensitive value `{leaked}` leaked in {serialized}"
        );
    }

    assert_eq!(ui["command_prompt"]["options"][0], "BothSides=No");
    assert_eq!(ui["command_prompt"]["options"][1], "Yes/No");
    assert_eq!(ui["command_prompt"]["redacted"], true);
    assert!(ui["redacted_count"].as_u64().unwrap() >= 8);

    // Extra clipboard field on snapshot must be rejected fail-closed.
    let clipboard_field = call_ffi(
        0,
        &json!({
            "op": "ui_state_read",
            "snapshot": {
                "open_panels": [],
                "clipboard": "secret"
            }
        }),
    );
    assert_eq!(clipboard_field["status"], "failed");
    assert_eq!(clipboard_field["code"], "invalid_request");

    // Unknown panel or tab ID in snapshot must be refused.
    let bad_panel = call_ffi(
        0,
        &json!({
            "op": "ui_state_read",
            "snapshot": {
                "open_panels": [{"panel_id": "secret_admin_panel", "active_tab_id": null}]
            }
        }),
    );
    assert_eq!(bad_panel["status"], "failed");
    assert_eq!(bad_panel["code"], "unknown_panel_id");

    let bad_tab = call_ffi(
        0,
        &json!({
            "op": "ui_state_read",
            "snapshot": {
                "open_panels": [{"panel_id": "right_dock", "active_tab_id": "secret_tab"}]
            }
        }),
    );
    assert_eq!(bad_tab["status"], "failed");
    assert_eq!(bad_tab["code"], "unknown_tab_id");
}

#[test]
fn show_panel_ffi_validates_known_ids_preserves_revision_and_refuses_unknown() {
    // Valid dock panel + tab switch preserves document_revision and never rearranges/splits.
    let doc_rev = 42u64;
    let plan = call_ffi(
        0,
        &json!({
            "op": "plan_show_panel",
            "request": {"panel_id": "right_dock", "tab_id": "properties"},
            "open_panels": [
                {"panel_id": "right_dock", "active_tab_id": "layers"},
                {"panel_id": "command_bar", "active_tab_id": null}
            ],
            "document_revision": doc_rev
        }),
    );
    assert_eq!(plan["status"], "show_panel_plan", "{plan}");
    assert_eq!(plan["plan"]["applied"], true);
    assert_eq!(plan["plan"]["panel_id"], "right_dock");
    assert_eq!(plan["plan"]["tab_id"], "properties");
    assert_eq!(plan["plan"]["view_only"], true);
    assert_eq!(plan["plan"]["layout_rearranged"], false);
    assert_eq!(plan["plan"]["viewport_split"], false);
    assert_eq!(plan["plan"]["document_mutated"], false);
    assert_eq!(plan["plan"]["undo_records_added"], 0);
    assert_eq!(plan["plan"]["document_revision"], doc_rev);

    // Direct dock tab panel ID works when right_dock is open.
    let direct = call_ffi(
        0,
        &json!({
            "op": "plan_show_panel",
            "request": {"panel_id": "display"},
            "open_panels": [{"panel_id": "right_dock", "active_tab_id": "layers"}],
            "document_revision": doc_rev
        }),
    );
    assert_eq!(direct["status"], "show_panel_plan");
    assert_eq!(direct["plan"]["document_revision"], doc_rev);

    // Unknown panel ID refused by name.
    let unknown_panel = call_ffi(
        0,
        &json!({
            "op": "validate_show_panel",
            "arguments": {"panel_id": "mystery_panel"}
        }),
    );
    assert_eq!(unknown_panel["status"], "failed");
    assert_eq!(unknown_panel["code"], "unknown_panel_id");

    // Unknown tab ID (and tab on tabless panel) refused by name.
    let unknown_tab = call_ffi(
        0,
        &json!({
            "op": "validate_show_panel",
            "arguments": {"panel_id": "right_dock", "tab_id": "nonexistent_tab"}
        }),
    );
    assert_eq!(unknown_tab["status"], "failed");
    assert_eq!(unknown_tab["code"], "unknown_tab_id");

    let tab_on_tabless = call_ffi(
        0,
        &json!({
            "op": "validate_show_panel",
            "arguments": {"panel_id": "command_bar", "tab_id": "layers"}
        }),
    );
    assert_eq!(tab_on_tabless["status"], "failed");
    assert_eq!(tab_on_tabless["code"], "unknown_tab_id");

    // Extra unknown keys (like layout/viewport splitting) refused.
    let extra_keys = call_ffi(
        0,
        &json!({
            "op": "validate_show_panel",
            "arguments": {"panel_id": "right_dock", "tab_id": "layers", "split_viewport": true}
        }),
    );
    assert_eq!(extra_keys["status"], "failed");
    assert_eq!(extra_keys["code"], "invalid_show_panel_arguments");

    // Closed panel cannot be created/opened by show_panel (no layout rearrangement).
    let closed_panel = call_ffi(
        0,
        &json!({
            "op": "plan_show_panel",
            "request": {"panel_id": "right_dock", "tab_id": "layers"},
            "open_panels": [{"panel_id": "command_bar", "active_tab_id": null}],
            "document_revision": doc_rev
        }),
    );
    assert_eq!(closed_panel["status"], "failed");
    assert_eq!(closed_panel["code"], "panel_not_open");
}

#[test]
fn capability_manifest_reports_truthful_blockers_for_ui_state_and_show_panel() {
    // 1. Metadata-only without hooks: ui_state blocked on missing hook, show_panel blocked on scope.
    let meta_no_hooks = capability_manifest::manifest(&ManifestRequest::metadata_only()).unwrap();
    let ui_entry = manifest_entry(&meta_no_hooks, "narwhal_ui_state");
    assert_eq!(ui_entry["executable"], false);
    assert_eq!(
        ui_entry["blockers"],
        json!(["host_ui_state_hook_unavailable"])
    );
    let show_entry = manifest_entry(&meta_no_hooks, "narwhal_show_panel");
    assert_eq!(show_entry["executable"], false);
    assert_eq!(
        show_entry["blockers"],
        json!(["modeling_reader_not_opted_in"])
    );

    // 2. Metadata-only WITH ui_state hook observed: ui_state becomes executable, show_panel stays blocked.
    let mut meta_with_ui = ManifestRequest::metadata_only();
    meta_with_ui.hooks.ui_state = true;
    let meta_ui_ok = capability_manifest::manifest(&meta_with_ui).unwrap();
    assert_eq!(
        manifest_entry(&meta_ui_ok, "narwhal_ui_state")["executable"],
        true
    );
    assert_eq!(
        manifest_entry(&meta_ui_ok, "narwhal_show_panel")["executable"],
        false
    );
    assert_eq!(
        manifest_entry(&meta_ui_ok, "narwhal_show_panel")["blockers"],
        json!(["modeling_reader_not_opted_in"])
    );

    // 3. Modeling scope without hooks: both report specific missing host hook blockers.
    let mod_no_hooks = capability_manifest::manifest(&ManifestRequest::modeling_review(
        HostHooks::metadata_only(),
    ))
    .unwrap();
    assert_eq!(
        manifest_entry(&mod_no_hooks, "narwhal_ui_state")["blockers"],
        json!(["host_ui_state_hook_unavailable"])
    );
    assert_eq!(
        manifest_entry(&mod_no_hooks, "narwhal_show_panel")["blockers"],
        json!(["host_show_panel_hook_unavailable"])
    );

    // 4. Modeling scope with present hooks: both executable, zero local review, no kernel refusal.
    let mod_ok =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    for name in ["narwhal_ui_state", "narwhal_show_panel"] {
        let e = manifest_entry(&mod_ok, name);
        assert_eq!(e["host_admitted"], true, "{name}");
        assert_eq!(e["executable"], true, "{name}");
        assert_eq!(e["requires_local_review"], false, "{name}");
        assert_eq!(e["kernel_refusal_possible"], false, "{name}");
        assert!(e["blockers"].as_array().unwrap().is_empty(), "{name}");
    }
}

#[test]
fn mcp_validation_turn_intent_and_conversation_routing_enforce_gates() {
    assert_eq!(
        classify_tool("narwhal_ui_state"),
        Some(ToolEffectClass::MetadataRead)
    );
    assert_eq!(
        classify_tool("narwhal_show_panel"),
        Some(ToolEffectClass::ViewportEffect)
    );

    // MCP schema & argument validation.
    assert_eq!(
        modeling::mcp_schema("narwhal.ui_state"),
        ui_state::ui_state_schema()
    );
    assert_eq!(
        modeling::mcp_schema("narwhal.show_panel"),
        ui_state::show_panel_schema()
    );
    assert_eq!(
        modeling::validate_mcp("narwhal.ui_state", &Map::new()),
        Ok(())
    );
    let extra_ui: Map<String, Value> =
        serde_json::from_value(json!({"include_clipboard": true})).unwrap();
    assert_eq!(
        modeling::validate_mcp("narwhal.ui_state", &extra_ui),
        Err("invalid_arguments")
    );

    let ok_show: Map<String, Value> =
        serde_json::from_value(json!({"panel_id": "toolbar", "tab_id": "solid_tools"})).unwrap();
    assert_eq!(
        modeling::validate_mcp("narwhal.show_panel", &ok_show),
        Ok(())
    );
    let bad_show: Map<String, Value> =
        serde_json::from_value(json!({"panel_id": "unknown"})).unwrap();
    assert_eq!(
        modeling::validate_mcp("narwhal.show_panel", &bad_show),
        Err("unknown_panel_id")
    );

    // Catalog read validation rejects narwhal.show_panel from metadata-only reads.
    assert_eq!(
        catalog::validate_read("narwhal.show_panel", &ok_show),
        Err("tool_not_allowed")
    );
    assert_eq!(
        catalog::validate_read("narwhal.ui_state", &Map::new()),
        Ok(())
    );
    assert!(
        catalog::validate(&ToolCall {
            id: "t1".into(),
            name: "narwhal_show_panel".into(),
            arguments: ok_show,
        })
        .is_ok()
    );

    // Both tools are discoverable via compact_discovery & explicit subset negotiation.
    let disc = schema_sessions::compact_discovery();
    for name in ["narwhal_ui_state", "narwhal_show_panel"] {
        assert!(disc.tools.iter().any(|t| t.name == name), "{name}");
    }

    // TurnIntent::Inspect allows narwhal_ui_state and refuses narwhal_show_panel.
    // 1) Under FullCatalog, narwhal_show_panel is refused at resolve_call with inspection_only.
    let b = binding("doc-1049");
    let mut conv = Conversation::new(1, b.clone()).unwrap();
    let ready_inspect = conv
        .begin_with_intent(
            b.clone(),
            Some("Check UI state".into()),
            Value::Null,
            30_000,
            1024,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let tok_inspect: Token = serde_json::from_value(ready_inspect["token"].clone()).unwrap();
    let completed = conv.complete(
        tok_inspect.clone(),
        b.clone(),
        Some(raw_tool_reply(
            "c1",
            "narwhal_show_panel",
            &json!({"panel_id": "right_dock", "tab_id": "layers"}),
        )),
        None,
    );
    assert_eq!(completed["status"], "tool_calls", "{completed}");
    let refused = conv.resolve_call(&tok_inspect, b.clone(), "c1").unwrap();
    assert_eq!(refused["is_error"], true);
    assert_eq!(refused["output"]["code"], "inspection_only");
    assert_eq!(refused["output"]["refused_effect"], "viewport_effect");
    conv.cancel();

    // 2) Under ExplicitSubset + TurnIntent::Inspect, narrow_envelope strips narwhal_show_panel,
    // leaving only narwhal_ui_state offered and failing closed with tool_not_negotiated.
    let mut conv_sub = Conversation::new(2, b.clone()).unwrap();
    conv_sub
        .set_tool_subset(
            b.clone(),
            Some(vec!["narwhal_ui_state".into(), "narwhal_show_panel".into()]),
            None,
        )
        .unwrap();
    let ready_sub_inspect = conv_sub
        .begin_with_intent(
            b.clone(),
            Some("Read UI state only".into()),
            Value::Null,
            30_000,
            1024,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let offered_sub = ready_sub_inspect["body"]["tools"].as_array().unwrap();
    assert_eq!(offered_sub.len(), 1);
    assert_eq!(offered_sub[0]["function"]["name"], "narwhal_ui_state");
    let tok_sub_inspect: Token =
        serde_json::from_value(ready_sub_inspect["token"].clone()).unwrap();
    let rejected_sub = conv_sub.complete(
        tok_sub_inspect,
        b.clone(),
        Some(raw_tool_reply(
            "c1_sub",
            "narwhal_show_panel",
            &json!({"panel_id": "right_dock", "tab_id": "layers"}),
        )),
        None,
    );
    assert_eq!(rejected_sub["status"], "failed");
    assert_eq!(rejected_sub["code"], "tool_not_negotiated");
    conv_sub.cancel();

    // 3) Under ExplicitSubset + TurnIntent::Normal, both narwhal_ui_state and narwhal_show_panel resolve.
    let mut conv2 = Conversation::new(3, b.clone()).unwrap();
    conv2
        .set_tool_subset(
            b.clone(),
            Some(vec!["narwhal_ui_state".into(), "narwhal_show_panel".into()]),
            None,
        )
        .unwrap();
    let ready_norm = conv2
        .begin(
            b.clone(),
            Some("Switch panel tab".into()),
            Value::Null,
            30_000,
            1024,
        )
        .unwrap();
    let tok_norm: Token = serde_json::from_value(ready_norm["token"].clone()).unwrap();
    let completed2 = conv2.complete(
        tok_norm.clone(),
        b.clone(),
        Some(raw_tool_reply(
            "c2",
            "narwhal_show_panel",
            &json!({"panel_id": "right_dock", "tab_id": "ai_assistant"}),
        )),
        None,
    );
    assert_eq!(completed2["status"], "tool_calls", "{completed2}");
    let resolved = conv2.resolve_call(&tok_norm, b, "c2").unwrap();
    assert_eq!(resolved["kind"], "show_panel");
    assert_eq!(resolved["arguments"]["panel_id"], "right_dock");
    assert_eq!(resolved["arguments"]["tab_id"], "ai_assistant");
    conv2.cancel();

    // 4) Provider-bound Conversation::results() redacts raw host ui_state outputs
    // (paths, URLs, clipboard keys/text) before storing into conversation history.
    let mut conv3 = Conversation::new(4, binding("doc-1049")).unwrap();
    let b3 = binding("doc-1049");
    conv3
        .set_tool_subset(b3.clone(), Some(vec!["narwhal_ui_state".into()]), None)
        .unwrap();
    let ready3 = conv3
        .begin(
            b3.clone(),
            Some("Read UI state".into()),
            Value::Null,
            30_000,
            1024,
        )
        .unwrap();
    let tok3: Token = serde_json::from_value(ready3["token"].clone()).unwrap();
    let completed3 = conv3.complete(
        tok3.clone(),
        b3.clone(),
        Some(raw_tool_reply("c_ui", "narwhal_ui_state", &json!({}))),
        None,
    );
    assert_eq!(completed3["status"], "tool_calls");
    let resolved_ui = conv3.resolve_call(&tok3, b3.clone(), "c_ui").unwrap();
    assert_eq!(resolved_ui["kind"], "application_read");
    assert_eq!(resolved_ui["tool"], "narwhal.ui_state");

    let recorded = conv3
        .results(
            tok3,
            b3.clone(),
            vec![narwhal_automation::provider::ToolResult {
                call_id: "c_ui".into(),
                is_error: false,
                output: json!({
                    "open_panels": [{"panel_id": "right_dock", "active_tab_id": "layers"}],
                    "command_prompt": {
                        "active_command": "Open",
                        "prompt_text": "Open /home/alice/private.3dm",
                        "options": ["Browse"]
                    },
                    "command_history": [
                        "Box",
                        "https://example.test/private?token=secret",
                        "Paste clipboard: secret-clipboard-data"
                    ],
                    "clipboard": "must-never-reach-provider"
                }),
            }],
        )
        .unwrap();
    assert_eq!(recorded["status"], "tool_results_recorded");

    let next_ready = conv3.begin(b3, None, Value::Null, 30_000, 1024).unwrap();
    let wire = next_ready["body"].to_string();
    for forbidden in [
        "/home/alice/private.3dm",
        "https://example.test/private",
        "secret-clipboard-data",
        "must-never-reach-provider",
    ] {
        assert!(!wire.contains(forbidden), "leaked `{forbidden}` in {wire}");
    }
}
