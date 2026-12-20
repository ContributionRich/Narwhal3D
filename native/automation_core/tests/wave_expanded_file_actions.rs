// SPDX-License-Identifier: GPL-3.0-or-later
//! Wave expanded file actions: per-call local consent, strict path-key rejection,
//! untitled-save refusal, unsaved-changes guard for open, redacted result polling,
//! capability manifest blockers, and TurnIntent::Inspect enforcement.

use narwhal_automation::capability_manifest::{self, HostHooks, ManifestRequest};
use narwhal_automation::catalog;
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::file_action::{
    self, DocumentState, ExternalGate, FileActionKind, Gate, Outcome,
};
use narwhal_automation::inspection_requests::TurnIntent;
use narwhal_automation::modeling::{self, Context as ModelingContext, Mode};
use narwhal_automation::provider::{Provider, ToolCall, ToolResult};
use narwhal_automation::schema_sessions::{TurnSchemaRequest, compact_discovery, tool_schema};
use serde_json::{Map, Value, json};

const DOC_A: &str = "0000000000000000000000000000000a";
const DOC_B: &str = "0000000000000000000000000000000b";

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn ctx(doc: &str, fp_char: char, serial: u64) -> ModelingContext {
    ModelingContext {
        document_session: doc.into(),
        fingerprint: fp_char.to_string().repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: serial,
    }
}

fn raw_tool_call(call_id: &str, name: &str, args: &Value) -> String {
    serde_json::to_string(&json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}
                }]
            }
        }],
        "usage": {"completion_tokens": 12}
    }))
    .unwrap()
}

fn ffi(handle: u64, payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut output = vec![0u8; 524_288];
    let size = unsafe {
        narwhal_automation::narwhal_workflow_json(
            handle,
            raw.as_ptr(),
            raw.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(size > 0 && (size as usize) <= output.len());
    serde_json::from_slice(&output[..size as usize]).unwrap()
}

#[test]
fn strict_schema_and_path_key_rejection_for_all_file_tools() {
    let forbidden_keys = [
        "path",
        "filepath",
        "file_path",
        "file",
        "filename",
        "file_name",
        "dir",
        "directory",
        "folder",
        "url",
        "uri",
    ];
    for tool_name in [
        "narwhal_save",
        "narwhal_save_as",
        "narwhal_open",
        "narwhal_import",
    ] {
        let def = catalog::agent_definition(tool_name).expect(tool_name);
        assert_eq!(def.parameters["additionalProperties"], json!(false));
        assert_eq!(def.parameters["properties"], json!({}));
        assert!(
            catalog::validate(&ToolCall {
                id: "ok".into(),
                name: tool_name.into(),
                arguments: Map::new(),
            })
            .is_ok()
        );
        for key in forbidden_keys {
            let mut args = Map::new();
            args.insert(key.into(), json!("/tmp/secret.narwhal"));
            assert_eq!(
                catalog::validate(&ToolCall {
                    id: "bad".into(),
                    name: tool_name.into(),
                    arguments: args,
                }),
                Err("path_arguments_not_allowed"),
                "{tool_name} key={key}"
            );
        }
    }

    for mcp_name in [
        "narwhal.save",
        "narwhal.save_as",
        "narwhal.open",
        "narwhal.import",
        "narwhal.file_action_result",
    ] {
        let schema = modeling::mcp_schema(mcp_name);
        assert_eq!(schema["additionalProperties"], json!(false));
        let ok = json!({"request_id": "req_1"});
        assert!(modeling::validate_mcp(mcp_name, ok.as_object().unwrap()).is_ok());
        for key in forbidden_keys {
            let mut bad = Map::new();
            bad.insert("request_id".into(), json!("req_1"));
            bad.insert(key.into(), json!("C:\\secret\\model.narwhal"));
            assert_eq!(
                modeling::validate_mcp(mcp_name, &bad),
                Err("path_arguments_not_allowed"),
                "{mcp_name} key={key}"
            );
        }
    }

    // Provider reply containing a path key is rejected before tool_calls are issued.
    let b = binding(DOC_A);
    let mut conv = Conversation::new(10, b.clone()).unwrap();
    let ready = conv
        .begin(
            b.clone(),
            Some("Open file".into()),
            Value::Null,
            30_000,
            512,
        )
        .unwrap();
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let completed = conv.complete(
        token,
        b,
        Some(raw_tool_call(
            "open_path",
            "narwhal_open",
            &json!({"path": "/etc/passwd"}),
        )),
        None,
    );
    assert_eq!(completed["status"], "failed");
    assert_eq!(completed["code"], "path_arguments_not_allowed");
}

#[test]
fn per_call_local_consent_cannot_be_skipped_even_in_build_mode() {
    let b = binding(DOC_A);
    let mut conv = Conversation::new(11, b.clone()).unwrap();
    conv.modeling_mode(Mode::Build).unwrap();

    for (call_id, tool_name, expected_picker) in [
        ("c_save", "narwhal_save", false),
        ("c_save_as", "narwhal_save_as", true),
        ("c_open", "narwhal_open", true),
        ("c_import", "narwhal_import", true),
    ] {
        let ready = conv
            .begin_with_tool_subset(
                b.clone(),
                Some("Run file action".into()),
                Value::Null,
                30_000,
                512,
                TurnSchemaRequest {
                    tool_subset: Some(vec![tool_name.into()]),
                    expected_catalog_digest: None,
                },
            )
            .unwrap();
        let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
        let done = conv.complete(
            token.clone(),
            b.clone(),
            Some(raw_tool_call(call_id, tool_name, &json!({}))),
            None,
        );
        assert_eq!(done["status"], "tool_calls");

        let cur = ctx(DOC_A, 'a', 1);
        let staged = conv
            .stage_file_action(
                token.clone(),
                b.clone(),
                call_id.into(),
                cur.clone(),
                DocumentState {
                    has_path: true,
                    has_unsaved_changes: false,
                },
            )
            .unwrap();
        assert_eq!(staged["status"], "awaiting_local_consent");
        assert_eq!(staged["requires_local_picker"], json!(expected_picker));
        assert_eq!(
            staged["requires_local_confirmation"],
            json!(!expected_picker)
        );

        // CONSENT ENFORCEMENT: finishing as Completed without decide_file_action MUST fail!
        let (bytes, count) = if matches!(tool_name, "narwhal_save" | "narwhal_save_as") {
            (256, 0)
        } else {
            (0, 2)
        };
        assert_eq!(
            conv.finish_file_action(
                token.clone(),
                b.clone(),
                call_id.into(),
                cur.clone(),
                Outcome::Completed,
                bytes,
                count,
            ),
            Err("file_action_consent_required"),
            "{tool_name} must refuse completion before local consent"
        );

        // Grant per-call local consent, then finish.
        let consented = conv
            .decide_file_action(token.clone(), b.clone(), call_id.into(), cur.clone(), true)
            .unwrap();
        assert_eq!(consented["status"], "consented");

        let finished = conv
            .finish_file_action(
                token.clone(),
                b.clone(),
                call_id.into(),
                if tool_name == "narwhal_open" {
                    ctx(DOC_B, 'b', 0)
                } else {
                    cur
                },
                Outcome::Completed,
                bytes,
                count,
            )
            .unwrap();
        let result: ToolResult = serde_json::from_value(finished["result"].clone()).unwrap();
        assert!(!result.is_error);
        assert_eq!(result.output["completed"], json!(true));
        assert_eq!(result.output["outcome"], json!("completed"));
        assert_eq!(result.output["path_disclosed"], json!(false));

        // Forging file_bytes or completed fails canonical verification.
        let mut forged = result.clone();
        forged.output["completed"] = json!(false);
        assert_eq!(
            conv.results(token.clone(), b.clone(), vec![forged]),
            Err("file_action_result_not_canonical")
        );
        let recorded = conv.results(token, b.clone(), vec![result]).unwrap();
        assert_eq!(recorded["status"], "tool_results_recorded");
    }
}

#[test]
fn untitled_save_refused_and_open_unsaved_guard_and_cancel_apply_nothing() {
    let b = binding(DOC_A);
    let mut conv = Conversation::new(12, b.clone()).unwrap();

    // 1. Untitled save is refused by name immediately.
    let ready = conv
        .begin_with_tool_subset(
            b.clone(),
            Some("Save".into()),
            Value::Null,
            30_000,
            512,
            TurnSchemaRequest {
                tool_subset: Some(vec!["narwhal_save".into()]),
                expected_catalog_digest: None,
            },
        )
        .unwrap();
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    assert_eq!(
        conv.complete(
            token.clone(),
            b.clone(),
            Some(raw_tool_call("s_untitled", "narwhal_save", &json!({}))),
            None,
        )["status"],
        "tool_calls"
    );
    let cur = ctx(DOC_A, 'a', 1);
    let refused = conv
        .stage_file_action(
            token.clone(),
            b.clone(),
            "s_untitled".into(),
            cur.clone(),
            DocumentState {
                has_path: false,
                has_unsaved_changes: true,
            },
        )
        .unwrap();
    assert_eq!(refused["status"], "refused");
    assert_eq!(refused["code"], "untitled_document");
    let res: ToolResult = serde_json::from_value(refused["result"].clone()).unwrap();
    assert!(res.is_error);
    assert_eq!(res.output["outcome"], "untitled_document");
    assert_eq!(res.output["path_disclosed"], false);
    assert_eq!(
        conv.results(token, b.clone(), vec![res]).unwrap()["status"],
        "tool_results_recorded"
    );

    // 2. Open with unsaved changes cannot consent or complete before unsaved prompt is settled.
    let ready2 = conv
        .begin_with_tool_subset(
            b.clone(),
            Some("Open".into()),
            Value::Null,
            30_000,
            512,
            TurnSchemaRequest {
                tool_subset: Some(vec!["narwhal_open".into()]),
                expected_catalog_digest: None,
            },
        )
        .unwrap();
    let token2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    assert_eq!(
        conv.complete(
            token2.clone(),
            b.clone(),
            Some(raw_tool_call("o_dirty", "narwhal_open", &json!({}))),
            None,
        )["status"],
        "tool_calls"
    );
    let staged_open = conv
        .stage_file_action(
            token2.clone(),
            b.clone(),
            "o_dirty".into(),
            cur.clone(),
            DocumentState {
                has_path: true,
                has_unsaved_changes: true,
            },
        )
        .unwrap();
    assert_eq!(staged_open["requires_unsaved_prompt"], json!(true));
    assert_eq!(
        conv.decide_file_action(
            token2.clone(),
            b.clone(),
            "o_dirty".into(),
            cur.clone(),
            true
        ),
        Err("unsaved_changes_prompt_required")
    );
    assert_eq!(
        conv.finish_file_action(
            token2.clone(),
            b.clone(),
            "o_dirty".into(),
            cur.clone(),
            Outcome::Completed,
            0,
            2,
        ),
        Err("file_action_consent_required")
    );
    // Cancel at unsaved-changes prompt records canceled and applies nothing.
    let stopped = conv
        .settle_file_action_unsaved(
            token2.clone(),
            b.clone(),
            "o_dirty".into(),
            cur,
            false,
            Some(Outcome::Canceled),
        )
        .unwrap();
    assert_eq!(stopped["status"], "canceled");
    let cancel_res: ToolResult = serde_json::from_value(stopped["result"].clone()).unwrap();
    assert!(cancel_res.is_error);
    assert_eq!(cancel_res.output["outcome"], "canceled");
    assert_eq!(cancel_res.output["document_replaced"], false);
    assert_eq!(
        conv.results(token2, b, vec![cancel_res]).unwrap()["status"],
        "tool_results_recorded"
    );
}

#[test]
fn external_mcp_ffi_consent_polling_redaction_and_replay_refusal() {
    let b = binding(DOC_A);
    let created = ffi(0, json!({"op": "create", "binding": b}));
    let handle = created["handle"].as_u64().unwrap();
    let cur = ctx(DOC_A, 'a', 3);

    // 1. Stage external save_as.
    let staged = ffi(
        handle,
        json!({
            "op": "external_file_action",
            "binding": b,
            "request_id": "mcp_sa_1",
            "kind": "save_as",
            "context": cur,
            "doc_state": {"has_path": false, "has_unsaved_changes": true}
        }),
    );
    assert_eq!(staged["status"], "awaiting_local_consent");
    assert_eq!(staged["poll_tool"], "narwhal.file_action_result");

    // Polling before consent shows awaiting_local_consent with recovery_advice.
    let pending = ffi(
        handle,
        json!({
            "op": "external_file_action_result",
            "binding": b,
            "request_id": "mcp_sa_1"
        }),
    );
    assert_eq!(pending["status"], "awaiting_local_consent");
    assert_eq!(pending["completed"], false);
    assert_eq!(pending["recovery_advice"]["action"], "poll_original");
    assert_eq!(
        pending["recovery_advice"]["poll_tool"],
        "narwhal.file_action_result"
    );

    // Completing directly without decide_external_file_action MUST fail!
    let skipped = ffi(
        handle,
        json!({
            "op": "finish_external_file_action",
            "binding": b,
            "request_id": "mcp_sa_1",
            "current": cur,
            "outcome": "completed",
            "file_bytes": 1024,
            "object_count": 0
        }),
    );
    assert_eq!(skipped["status"], "failed");
    assert_eq!(skipped["code"], "file_action_consent_required");

    // Replay of same request_id is refused.
    let replay = ffi(
        handle,
        json!({
            "op": "external_file_action",
            "binding": b,
            "request_id": "mcp_sa_1",
            "kind": "save_as",
            "context": cur,
            "doc_state": {"has_path": false, "has_unsaved_changes": true}
        }),
    );
    assert_eq!(replay["status"], "failed");
    assert_eq!(replay["code"], "file_action_replayed_or_budget");

    // Grant local picker consent and finish.
    let consented = ffi(
        handle,
        json!({
            "op": "decide_external_file_action",
            "binding": b,
            "request_id": "mcp_sa_1",
            "current": cur,
            "allow": true
        }),
    );
    assert_eq!(consented["status"], "consented");

    let finished = ffi(
        handle,
        json!({
            "op": "finish_external_file_action",
            "binding": b,
            "request_id": "mcp_sa_1",
            "current": cur,
            "outcome": "completed",
            "file_bytes": 1024,
            "object_count": 0
        }),
    );
    assert_eq!(finished["result"]["is_error"], false);
    assert_eq!(finished["result"]["output"]["completed"], true);
    assert_eq!(finished["result"]["output"]["file_bytes"], 1024);
    assert_eq!(finished["result"]["output"]["path_disclosed"], false);

    let polled = ffi(
        handle,
        json!({
            "op": "external_file_action_result",
            "binding": b,
            "request_id": "mcp_sa_1"
        }),
    );
    assert_eq!(polled["status"], "finished");
    assert_eq!(polled["result"]["output"]["outcome"], "completed");
    assert_eq!(polled["recovery_advice"]["action"], "done");
    assert_eq!(polled["recovery_advice"]["may_resubmit"], false);

    // 2. Stale context on consent yields stale_context without completing.
    ffi(
        handle,
        json!({
            "op": "external_file_action",
            "binding": b,
            "request_id": "mcp_imp_stale",
            "kind": "import",
            "context": cur,
            "doc_state": {"has_path": true, "has_unsaved_changes": false}
        }),
    );
    let mut changed = cur.clone();
    changed.fingerprint = "b".repeat(64);
    let stale_decide = ffi(
        handle,
        json!({
            "op": "decide_external_file_action",
            "binding": b,
            "request_id": "mcp_imp_stale",
            "current": changed,
            "allow": true
        }),
    );
    assert_eq!(stale_decide["status"], "finished");
    assert_eq!(stale_decide["result"]["output"]["outcome"], "stale_context");
    assert_eq!(stale_decide["result"]["output"]["completed"], false);

    // 3. Cross-document binding is refused.
    let stale_poll = ffi(
        handle,
        json!({
            "op": "external_file_action_result",
            "binding": binding(DOC_B),
            "request_id": "mcp_sa_1"
        }),
    );
    assert_eq!(stale_poll["status"], "failed");
    assert_eq!(stale_poll["code"], "file_action_context_stale");

    ffi(handle, json!({"op": "close"}));
}

#[test]
fn inspect_turn_and_capability_manifest_and_discovery_enforce_file_action_gates() {
    // 1. Discovery includes all 4 tools without enabling them or overflowing default envelope.
    let disc = compact_discovery();
    assert_eq!(disc.tool_count, 46);
    for name in [
        "narwhal_save",
        "narwhal_save_as",
        "narwhal_open",
        "narwhal_import",
    ] {
        assert!(disc.tools.iter().any(|t| t.name == name), "{name}");
        let rec = tool_schema(name, Some(&disc.catalog_digest)).unwrap();
        assert!(!rec.enables_tool);
    }

    // 2. Capability manifest marks requires_local_review=true even in Build mode,
    //    and reports host_file_action_hook_unavailable when file_actions=false.
    let build_present =
        capability_manifest::manifest(&ManifestRequest::modeling_build(HostHooks::present()))
            .unwrap();
    let mut hooks = HostHooks::present();
    hooks.file_actions = false;
    let build_missing =
        capability_manifest::manifest(&ManifestRequest::modeling_build(hooks)).unwrap();
    for name in [
        "narwhal_save",
        "narwhal_save_as",
        "narwhal_open",
        "narwhal_import",
    ] {
        let e = build_present["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == name)
            .unwrap();
        assert_eq!(e["executable"], true, "{name}");
        assert_eq!(e["requires_local_review"], true, "{name}");

        let m = build_missing["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == name)
            .unwrap();
        assert_eq!(m["executable"], false, "{name}");
        assert!(
            m["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b == "host_file_action_hook_unavailable"),
            "{name}"
        );
    }

    // 3. TurnIntent::Inspect refuses all 4 file-action tools even in Build mode.
    let b = binding(DOC_A);
    let mut conv = Conversation::new(13, b.clone()).unwrap();
    conv.modeling_mode(Mode::Build).unwrap();
    let ready = conv
        .begin_with_intent(
            b.clone(),
            Some("Inspect only".into()),
            Value::Null,
            30_000,
            512,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let calls_raw = serde_json::to_string(&json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [
                    {"id": "i_save", "type": "function", "function": {"name": "narwhal_save", "arguments": "{}"}},
                    {"id": "i_save_as", "type": "function", "function": {"name": "narwhal_save_as", "arguments": "{}"}},
                    {"id": "i_open", "type": "function", "function": {"name": "narwhal_open", "arguments": "{}"}},
                    {"id": "i_import", "type": "function", "function": {"name": "narwhal_import", "arguments": "{}"}}
                ]
            }
        }],
        "usage": {"completion_tokens": 12}
    }))
    .unwrap();
    let completed = conv.complete(token.clone(), b.clone(), Some(calls_raw), None);
    assert_eq!(completed["status"], "tool_calls");
    for cid in ["i_save", "i_save_as", "i_open", "i_import"] {
        let resolved = conv.resolve_call(&token, b.clone(), cid).unwrap();
        assert_eq!(resolved["kind"], "result");
        assert_eq!(resolved["is_error"], true);
        assert_eq!(resolved["output"]["code"], "inspection_only");
        assert_eq!(
            conv.stage_file_action(
                token.clone(),
                b.clone(),
                cid.into(),
                ctx(DOC_A, 'a', 1),
                DocumentState {
                    has_path: true,
                    has_unsaved_changes: false,
                },
            ),
            Err("inspection_only")
        );
    }

    // Keep unused imports suppressed cleanly.
    let _ = (
        Gate::default(),
        ExternalGate::default(),
        FileActionKind::Save,
        Outcome::Canceled,
        file_action::schema(),
    );
}

#[test]
fn open_rejects_pre_prompt_edits_supports_provider_dotted_ids_and_caps_counts() {
    let b = binding(DOC_A);
    let mut conv = Conversation::new(14, b.clone()).unwrap();
    let cur = ctx(DOC_A, 'a', 1);

    // 1. Provider dotted call ID (call.1) stages cleanly and caps > 1 GiB save_bytes without failing.
    let ready = conv
        .begin_with_tool_subset(
            b.clone(),
            Some("Save".into()),
            Value::Null,
            30_000,
            512,
            TurnSchemaRequest {
                tool_subset: Some(vec!["narwhal_save".into()]),
                expected_catalog_digest: None,
            },
        )
        .unwrap();
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    assert_eq!(
        conv.complete(
            token.clone(),
            b.clone(),
            Some(raw_tool_call("call.1", "narwhal_save", &json!({}))),
            None,
        )["status"],
        "tool_calls"
    );
    assert_eq!(
        conv.stage_file_action(
            token.clone(),
            b.clone(),
            "call.1".into(),
            cur.clone(),
            DocumentState {
                has_path: true,
                has_unsaved_changes: true,
            },
        )
        .unwrap()["status"],
        "awaiting_local_consent"
    );
    assert_eq!(
        conv.decide_file_action(token.clone(), b.clone(), "call.1".into(), cur.clone(), true)
            .unwrap()["status"],
        "consented"
    );
    let finished = conv
        .finish_file_action(
            token.clone(),
            b.clone(),
            "call.1".into(),
            ctx(DOC_A, 'b', 1),
            Outcome::Completed,
            2_000_000_000,
            0,
        )
        .unwrap();
    let res: ToolResult = serde_json::from_value(finished["result"].clone()).unwrap();
    assert!(!res.is_error);
    assert_eq!(res.output["completed"], json!(true));
    assert_eq!(res.output["count_capped"], json!(true));
    assert_eq!(res.output["file_bytes"], json!(1_073_741_824));
    assert_eq!(
        conv.results(token, b.clone(), vec![res]).unwrap()["status"],
        "tool_results_recorded"
    );

    // 2. External Open edited between staging and unsaved prompt is rejected as stale_context.
    let created = ffi(0, json!({"op": "create", "binding": b}));
    let handle = created["handle"].as_u64().unwrap();
    ffi(
        handle,
        json!({
            "op": "external_file_action",
            "binding": b,
            "request_id": "open_edited",
            "kind": "open",
            "context": cur,
            "doc_state": {"has_path": false, "has_unsaved_changes": true}
        }),
    );
    let mut edited = cur.clone();
    edited.fingerprint = "c".repeat(64);
    let stale = ffi(
        handle,
        json!({
            "op": "check_external_file_action_context",
            "binding": b,
            "request_id": "open_edited",
            "current": edited
        }),
    );
    assert_eq!(stale["status"], "finished");
    assert_eq!(stale["result"]["output"]["outcome"], "stale_context");
    assert_eq!(stale["result"]["output"]["document_replaced"], false);
    ffi(handle, json!({"op": "close"}));
}
