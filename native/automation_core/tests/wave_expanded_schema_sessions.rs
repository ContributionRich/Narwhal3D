//! Wave expanded schema sessions: bounded per-turn tool-schema subset negotiation,
//! deterministic catalog/subset pinning, data-only discovery/schema retrieval,
//! and fail-closed `tool_not_negotiated` enforcement without changing capability authority.

use narwhal_automation::catalog;
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::provider::{Provider, ToolResult};
use narwhal_automation::schema_sessions::{
    SubsetPinMode, TurnSchemaPin, TurnSchemaRequest, catalog_digest, catalog_digest_for,
    compact_discovery, tool_schema_from,
};
use serde_json::{Value, json};

const UUID_A: &str = "00000000-0000-0000-0000-00000000000a";
const DOC_A: &str = "0000000000000000000000000000000a";
const DOC_B: &str = "0000000000000000000000000000000b";

fn binding_for(
    provider: Provider,
    doc: &str,
    allow_reads: bool,
    include_selection: bool,
) -> Binding {
    Binding {
        config: Config {
            provider_id: provider,
            model: "fixture-model".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection,
        },
        document_context: doc.into(),
        allow_reads,
    }
}

fn binding(doc: &str) -> Binding {
    binding_for(Provider::Openai, doc, true, true)
}

fn valid_box_batch() -> Value {
    json!({
        "label": "box_part",
        "steps": [{
            "id": "b1",
            "name": "BoxPart",
            "publish": true,
            "replace": null,
            "action": {"op": "box", "origin": [0, 0, 0], "size": [10, 20, 30]}
        }]
    })
}

fn raw_tool_reply(provider: Provider, call_id: &str, name: &str, args: &Value) -> String {
    match provider {
        Provider::Openai | Provider::OpenaiCompatible => serde_json::to_string(&json!({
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
        .unwrap(),
        Provider::Anthropic => serde_json::to_string(&json!({
            "stop_reason": "tool_use",
            "content": [{
                "type": "tool_use",
                "id": call_id,
                "name": name,
                "input": args
            }],
            "usage": {"output_tokens": 12}
        }))
        .unwrap(),
        Provider::OpenaiResponses => serde_json::to_string(&json!({
            "id": "resp_schema_1",
            "object": "response",
            "status": "completed",
            "output": [{
                "id": "fc_item_1",
                "type": "function_call",
                "status": "completed",
                "call_id": call_id,
                "name": name,
                "arguments": args.to_string()
            }],
            "usage": {"output_tokens": 12}
        }))
        .unwrap(),
    }
}

fn ffi_call(handle: u64, payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut output = vec![0u8; 524_288];
    let n = unsafe {
        narwhal_automation::narwhal_workflow_json(
            handle,
            raw.as_ptr(),
            raw.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(n > 0, "ffi returned {n}");
    serde_json::from_slice(&output[..n as usize]).unwrap()
}

#[test]
fn subset_sends_two_tools_in_deterministic_order_and_rejects_unnegotiated_model_call() {
    let b = binding(DOC_A);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // Unsorted input order must still emit deterministic ascending name order.
    let updated = conv
        .set_tool_subset(
            b.clone(),
            Some(vec![
                "narwhal_inspect".into(),
                "narwhal_curve_samples".into(),
            ]),
            None,
        )
        .unwrap();
    assert_eq!(updated["status"], json!("tool_subset_updated"));
    assert_eq!(updated["mode"], json!("explicit_subset"));
    assert_eq!(updated["subset_revision"], json!(2));
    assert_eq!(
        updated["tools"],
        json!(["narwhal_curve_samples", "narwhal_inspect"])
    );

    let ready = conv
        .begin(
            b.clone(),
            Some("Inspect curve and object".into()),
            Value::Null,
            30_000,
            512,
        )
        .unwrap();
    let tools = ready["body"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    let names: Vec<&str> = tools
        .iter()
        .map(|entry| entry["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["narwhal_curve_samples", "narwhal_inspect"]);
    assert_eq!(
        ready["schema_session"]["allowed_tools"],
        json!(["narwhal_curve_samples", "narwhal_inspect"])
    );
    assert_eq!(ready["schema_session"]["subset_revision"], json!(2));
    assert_eq!(
        ready["schema_session"]["catalog_digest"],
        json!(catalog_digest())
    );

    // Provider returns a valid narwhal_model batch, which was NOT negotiated.
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let reply = conv.complete(
        token.clone(),
        b.clone(),
        Some(raw_tool_reply(
            Provider::Openai,
            "call_model_1",
            "narwhal_model",
            &valid_box_batch(),
        )),
        None,
    );
    assert_eq!(reply["status"], json!("failed"));
    assert_eq!(reply["code"], json!("tool_not_negotiated"));

    // No call accepted, no dispatch possible, zero unauthorized modeling effects.
    assert_eq!(
        conv.resolve_call(&token, b.clone(), "call_model_1")
            .unwrap_err(),
        "no_pending_tools"
    );
    let state = conv.public_state();
    assert_eq!(state["calls_spent"], json!(0));
    assert_eq!(state["pending_tool_count"], json!(0));
    assert_eq!(state["cad_state"]["modeling"]["known_batches"], json!(0));
    assert_eq!(state["cad_state"]["modeling"]["applied_batches"], json!(0));

    // A negotiated read tool (narwhal_inspect) succeeds cleanly on the next turn.
    let ready2 = conv
        .begin(
            b.clone(),
            Some("Inspect object".into()),
            Value::Null,
            30_000,
            512,
        )
        .unwrap();
    let token2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    let ok_reply = conv.complete(
        token2.clone(),
        b.clone(),
        Some(raw_tool_reply(
            Provider::Openai,
            "call_inspect_1",
            "narwhal_inspect",
            &json!({"object_id": UUID_A}),
        )),
        None,
    );
    assert_eq!(ok_reply["status"], json!("tool_calls"));
    let resolved = conv
        .resolve_call(&token2, b.clone(), "call_inspect_1")
        .unwrap();
    assert_eq!(resolved["kind"], json!("geometry_inspection"));
    assert_eq!(resolved["arguments"]["object_id"], json!(UUID_A));

    let recorded = conv
        .results(
            token2,
            b,
            vec![ToolResult {
                call_id: "call_inspect_1".into(),
                is_error: false,
                output: json!({"valid": true, "object_id": UUID_A}),
            }],
        )
        .unwrap();
    assert_eq!(recorded["status"], json!("tool_results_recorded"));
    assert_eq!(recorded["count"], json!(1));
}

#[test]
fn three_provider_formats_receive_same_two_declared_tools_literal_json() {
    let subset = vec![
        "narwhal_inspect".to_string(),
        "narwhal_curve_samples".to_string(),
    ];
    let expected_curve_samples = catalog::agent_definition("narwhal_curve_samples").unwrap();
    let expected_inspect = catalog::agent_definition("narwhal_inspect").unwrap();

    // 1. OpenAI chat completions format
    let b_openai = binding_for(Provider::Openai, DOC_A, true, true);
    let mut c_openai = Conversation::new(10, b_openai.clone()).unwrap();
    let r_openai = c_openai
        .begin_with_tool_subset(
            b_openai.clone(),
            Some("Inspect".into()),
            Value::Null,
            30_000,
            512,
            TurnSchemaRequest {
                tool_subset: Some(subset.clone()),
                expected_catalog_digest: None,
            },
        )
        .unwrap();
    assert_eq!(
        r_openai["body"]["tools"],
        json!([
            {
                "type": "function",
                "function": {
                    "name": "narwhal_curve_samples",
                    "description": expected_curve_samples.description,
                    "parameters": expected_curve_samples.parameters
                }
            },
            {
                "type": "function",
                "function": {
                    "name": "narwhal_inspect",
                    "description": expected_inspect.description,
                    "parameters": expected_inspect.parameters
                }
            }
        ])
    );

    // 2. Anthropic messages format
    let b_anthropic = binding_for(Provider::Anthropic, DOC_A, true, true);
    let mut c_anthropic = Conversation::new(11, b_anthropic.clone()).unwrap();
    let r_anthropic = c_anthropic
        .begin_with_tool_subset(
            b_anthropic.clone(),
            Some("Inspect".into()),
            Value::Null,
            30_000,
            512,
            TurnSchemaRequest {
                tool_subset: Some(subset.clone()),
                expected_catalog_digest: None,
            },
        )
        .unwrap();
    assert_eq!(
        r_anthropic["body"]["tools"],
        json!([
            {
                "name": "narwhal_curve_samples",
                "description": expected_curve_samples.description,
                "input_schema": expected_curve_samples.parameters
            },
            {
                "name": "narwhal_inspect",
                "description": expected_inspect.description,
                "input_schema": expected_inspect.parameters
            }
        ])
    );

    // 3. OpenAI Responses format
    let b_responses = binding_for(Provider::OpenaiResponses, DOC_A, true, true);
    let mut c_responses = Conversation::new(12, b_responses.clone()).unwrap();
    let r_responses = c_responses
        .begin_with_tool_subset(
            b_responses.clone(),
            Some("Inspect".into()),
            Value::Null,
            30_000,
            512,
            TurnSchemaRequest {
                tool_subset: Some(subset),
                expected_catalog_digest: None,
            },
        )
        .unwrap();
    assert_eq!(
        r_responses["body"]["tools"],
        json!([
            {
                "type": "function",
                "name": "narwhal_curve_samples",
                "description": expected_curve_samples.description,
                "parameters": expected_curve_samples.parameters,
                "strict": false
            },
            {
                "type": "function",
                "name": "narwhal_inspect",
                "description": expected_inspect.description,
                "parameters": expected_inspect.parameters,
                "strict": false
            }
        ])
    );

    // All three providers reject an unnegotiated narwhal_model call with tool_not_negotiated.
    for (provider, conv, b, ready) in [
        (Provider::Openai, &mut c_openai, b_openai, r_openai),
        (
            Provider::Anthropic,
            &mut c_anthropic,
            b_anthropic,
            r_anthropic,
        ),
        (
            Provider::OpenaiResponses,
            &mut c_responses,
            b_responses,
            r_responses,
        ),
    ] {
        let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
        let failed = conv.complete(
            tok,
            b,
            Some(raw_tool_reply(
                provider,
                "call_unneg_1",
                "narwhal_model",
                &valid_box_batch(),
            )),
            None,
        );
        assert_eq!(failed["status"], json!("failed"));
        assert_eq!(failed["code"], json!("tool_not_negotiated"));
    }
}

#[test]
fn unknown_duplicate_and_overlimit_tool_names_refuse_without_mutating_session() {
    let b = binding(DOC_A);
    let mut conv = Conversation::new(20, b.clone()).unwrap();
    let initial_rev = conv.public_state()["schema_session"]["subset_revision"]
        .as_u64()
        .unwrap();

    assert_eq!(
        conv.set_tool_subset(
            b.clone(),
            Some(vec![
                "narwhal_inspect".into(),
                "narwhal_does_not_exist".into()
            ]),
            None,
        )
        .unwrap_err(),
        "unknown_tool_name"
    );
    assert_eq!(
        conv.set_tool_subset(
            b.clone(),
            Some(vec!["narwhal_inspect".into(), "narwhal_inspect".into()]),
            None,
        )
        .unwrap_err(),
        "duplicate_tool_name"
    );
    assert_eq!(
        conv.set_tool_subset(b.clone(), Some(vec!["narwhal_inspect".into(); 25]), None)
            .unwrap_err(),
        "tool_subset_limit"
    );
    assert_eq!(
        conv.set_tool_subset(b.clone(), Some(vec!["narwhal_create_box".into()]), None)
            .unwrap_err(),
        "unknown_tool_name"
    );

    // Per-turn override also refuses unknown names rather than silently dropping them.
    assert_eq!(
        conv.begin_with_tool_subset(
            b.clone(),
            Some("Inspect".into()),
            Value::Null,
            30_000,
            512,
            TurnSchemaRequest {
                tool_subset: Some(vec!["narwhal_inspect".into(), "narwhal_fake".into()]),
                expected_catalog_digest: None,
            },
        )
        .unwrap_err(),
        "unknown_tool_name"
    );

    // Session state remained untouched by every refusal.
    let state = conv.public_state();
    assert_eq!(
        state["schema_session"]["subset_revision"],
        json!(initial_rev)
    );
    assert_eq!(state["schema_session"]["mode"], json!("full_catalog"));
    assert_eq!(state["turns_spent"], json!(0));
}

#[test]
fn schema_fetched_at_s1_cannot_enable_call_in_s2_and_schema_fetch_is_data_only() {
    let b = binding(DOC_A);
    let mut conv = Conversation::new(30, b.clone()).unwrap();

    // S2 is the live catalog; construct an independent S1 catalog with one tool omitted.
    let live_tools = catalog::agent_definitions();
    let s2_digest = catalog_digest();
    let s1_tools: Vec<_> = live_tools
        .into_iter()
        .filter(|t| t.name != "narwhal_compare_curves")
        .collect();
    let s1_digest = catalog_digest_for(&s1_tools);
    assert_ne!(s1_digest, s2_digest);

    let s1_model_schema = tool_schema_from(&s1_tools, "narwhal_model", Some(&s1_digest)).unwrap();
    assert_eq!(s1_model_schema.catalog_digest, s1_digest);
    assert!(!s1_model_schema.enables_tool);

    // Restrict the live S2 session to narwhal_inspect only.
    conv.set_tool_subset(
        b.clone(),
        Some(vec!["narwhal_inspect".into()]),
        Some(s2_digest.clone()),
    )
    .unwrap();

    // Fetching narwhal_model schema at S2 returns data only and does NOT enable narwhal_model.
    let fetched = conv.tool_schema("narwhal_model", Some(&s2_digest)).unwrap();
    assert_eq!(fetched["enables_tool"], json!(false));
    assert_eq!(fetched["tool"]["name"], json!("narwhal_model"));
    assert_eq!(
        conv.public_state()["schema_session"]["tools"],
        json!(["narwhal_inspect"])
    );

    // Digest S1 cannot negotiate a subset, fetch a schema, or begin a turn in S2.
    assert_eq!(
        conv.set_tool_subset(
            b.clone(),
            Some(vec!["narwhal_model".into()]),
            Some(s1_digest.clone()),
        )
        .unwrap_err(),
        "stale_catalog_digest"
    );
    assert_eq!(
        conv.tool_schema("narwhal_model", Some(&s1_digest))
            .unwrap_err(),
        "stale_catalog_digest"
    );
    assert_eq!(
        conv.begin_with_tool_subset(
            b.clone(),
            Some("Model".into()),
            Value::Null,
            30_000,
            512,
            TurnSchemaRequest {
                tool_subset: Some(vec!["narwhal_model".into()]),
                expected_catalog_digest: Some(s1_digest.clone()),
            },
        )
        .unwrap_err(),
        "stale_catalog_digest"
    );

    // A TurnSchemaPin pinned to S1 explicitly fails digest verification against S2.
    let s1_pin = TurnSchemaPin {
        catalog_digest: s1_digest,
        subset_revision: 1,
        mode: SubsetPinMode::ExplicitSubset,
        tool_count: 1,
        allowed_tools: vec!["narwhal_model".into()],
    };
    assert_eq!(s1_pin.check_digest(&s2_digest), Err("stale_catalog_digest"));
}

#[test]
fn pending_turn_retains_original_subset_on_local_change_and_invalidates_on_rebind_or_cancel() {
    let b = binding(DOC_A);
    let mut conv = Conversation::new(40, b.clone()).unwrap();

    conv.set_tool_subset(
        b.clone(),
        Some(vec![
            "narwhal_inspect".into(),
            "narwhal_curve_samples".into(),
        ]),
        None,
    )
    .unwrap();
    let ready1 = conv
        .begin(b.clone(), Some("Inspect".into()), Value::Null, 30_000, 512)
        .unwrap();
    assert_eq!(ready1["schema_session"]["subset_revision"], json!(2));

    // Local change while Turn 1 is pending updates future turns but retains Turn 1's pin.
    let widened = conv
        .set_tool_subset(
            b.clone(),
            Some(vec!["narwhal_inspect".into(), "narwhal_model".into()]),
            None,
        )
        .unwrap();
    assert_eq!(widened["subset_revision"], json!(3));
    assert_eq!(widened["pending_turn_retained"], json!(true));

    // Turn 1 still refuses narwhal_model because its pinned subset was revision 2.
    let tok1: Token = serde_json::from_value(ready1["token"].clone()).unwrap();
    let failed1 = conv.complete(
        tok1,
        b.clone(),
        Some(raw_tool_reply(
            Provider::Openai,
            "call_late_model",
            "narwhal_model",
            &valid_box_batch(),
        )),
        None,
    );
    assert_eq!(failed1["status"], json!("failed"));
    assert_eq!(failed1["code"], json!("tool_not_negotiated"));

    // Turn 2 picks up revision 3 where narwhal_model IS negotiated.
    let ready2 = conv
        .begin(
            b.clone(),
            Some("Now model".into()),
            Value::Null,
            30_000,
            512,
        )
        .unwrap();
    assert_eq!(ready2["schema_session"]["subset_revision"], json!(3));
    assert_eq!(
        ready2["schema_session"]["allowed_tools"],
        json!(["narwhal_inspect", "narwhal_model"])
    );
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();

    // Local cancel invalidates the pending turn so late completions are stale.
    let cancelled = conv.cancel();
    assert_eq!(cancelled["status"], json!("cancelled"));
    let stale_after_cancel = conv.complete(
        tok2,
        b.clone(),
        Some(raw_tool_reply(
            Provider::Openai,
            "call_after_cancel",
            "narwhal_model",
            &valid_box_batch(),
        )),
        None,
    );
    assert_eq!(stale_after_cancel["status"], json!("stale"));

    // Also verify the retained pending turn still ACCEPTS its originally negotiated
    // tool after a local session subset update switches future turns to another tool.
    let mut conv_retain = Conversation::new(41, b.clone()).unwrap();
    let ready_app = conv_retain
        .begin_with_tool_subset(
            b.clone(),
            Some("App info only".into()),
            Value::Null,
            30_000,
            512,
            TurnSchemaRequest {
                tool_subset: Some(vec!["narwhal_application_info".into()]),
                expected_catalog_digest: None,
            },
        )
        .unwrap();
    assert_eq!(ready_app["body"]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(
        ready_app["body"]["tools"][0]["function"]["name"],
        json!("narwhal_application_info")
    );
    let updated_later = conv_retain
        .set_tool_subset(
            b.clone(),
            Some(vec!["narwhal_document_summary".into()]),
            None,
        )
        .unwrap();
    assert_eq!(updated_later["pending_turn_retained"], json!(true));
    let tok_app: Token = serde_json::from_value(ready_app["token"].clone()).unwrap();
    let accepted_app = conv_retain.complete(
        tok_app.clone(),
        b.clone(),
        Some(raw_tool_reply(
            Provider::Openai,
            "call_app_info_retained",
            "narwhal_application_info",
            &json!({}),
        )),
        None,
    );
    assert_eq!(accepted_app["status"], json!("tool_calls"));
    let resolved_app = conv_retain
        .resolve_call(&tok_app, b.clone(), "call_app_info_retained")
        .unwrap();
    assert_eq!(resolved_app["tool"], json!("narwhal.application_info"));

    // Document replacement (rebind) invalidates pending work and resets the subset.
    let ready3 = conv
        .begin(
            b.clone(),
            Some("Before doc swap".into()),
            Value::Null,
            30_000,
            512,
        )
        .unwrap();
    let tok3: Token = serde_json::from_value(ready3["token"].clone()).unwrap();
    let b_doc_b = binding(DOC_B);
    let reset = conv.rebind(b_doc_b.clone()).unwrap();
    assert_eq!(reset["status"], json!("reset"));
    assert_eq!(
        conv.public_state()["schema_session"]["mode"],
        json!("full_catalog")
    );
    let stale_after_rebind = conv.complete(
        tok3,
        b,
        Some(raw_tool_reply(
            Provider::Openai,
            "call_after_rebind",
            "narwhal_inspect",
            &json!({"object_id": UUID_A}),
        )),
        None,
    );
    assert_eq!(stale_after_rebind["status"], json!("stale"));
}

#[test]
fn capability_authority_unchanged_and_full_catalog_default_preserved() {
    // Reads disabled: explicit non-empty subset refuses with tools_not_authorized.
    let b_no_reads = binding_for(Provider::Openai, DOC_A, false, true);
    let mut conv_no_reads = Conversation::new(50, b_no_reads.clone()).unwrap();
    assert_eq!(
        conv_no_reads
            .begin_with_tool_subset(
                b_no_reads.clone(),
                Some("Try inspect".into()),
                Value::Null,
                30_000,
                512,
                TurnSchemaRequest {
                    tool_subset: Some(vec!["narwhal_inspect".into()]),
                    expected_catalog_digest: None,
                },
            )
            .unwrap_err(),
        "tools_not_authorized"
    );
    let ready_no_reads = conv_no_reads
        .begin(
            b_no_reads,
            Some("Chat only".into()),
            Value::Null,
            30_000,
            512,
        )
        .unwrap();
    assert!(ready_no_reads["body"].get("tools").is_none());

    // Default session with reads allowed sends full 24-tool compatibility catalog.
    let b = binding(DOC_A);
    let mut conv = Conversation::new(51, b.clone()).unwrap();
    let ready_default = conv
        .begin(
            b.clone(),
            Some("Default catalog".into()),
            Value::Null,
            30_000,
            512,
        )
        .unwrap();
    assert_eq!(
        conv.public_state()["schema_session"]["mode"],
        json!("full_catalog")
    );
    assert_eq!(ready_default["body"]["tools"].as_array().unwrap().len(), 24);

    // Compact discovery matches full catalog count without enabling anything.
    let disc = compact_discovery();
    assert_eq!(disc.tool_count, 46);
    assert!(!disc.enables_tools);
}

#[test]
fn ffi_dispatch_roundtrip_enforces_subset_and_discovery_contracts() {
    let b = binding(DOC_A);

    // Stateless compact discovery & tool schema lookup (handle 0).
    let disc = ffi_call(0, json!({"op": "compact_tool_discovery"}));
    assert_eq!(disc["status"], json!("compact_tool_discovery"));
    assert_eq!(disc["tool_count"], json!(46));
    assert_eq!(disc["enables_tools"], json!(false));
    let digest = disc["catalog_digest"].as_str().unwrap().to_string();

    let schema = ffi_call(
        0,
        json!({"op": "tool_schema", "name": "narwhal_inspect", "expected_catalog_digest": digest}),
    );
    assert_eq!(schema["status"], json!("tool_schema"));
    assert_eq!(schema["enables_tool"], json!(false));
    assert_eq!(schema["tool"]["name"], json!("narwhal_inspect"));

    // Create session, negotiate subset, reject unnegotiated model call, accept inspect call.
    let created = ffi_call(0, json!({"op": "create", "binding": b}));
    assert_eq!(created["status"], json!("created"));
    let handle = created["handle"].as_u64().unwrap();

    let updated = ffi_call(
        handle,
        json!({
            "op": "set_tool_subset",
            "binding": b,
            "tool_names": ["narwhal_inspect", "narwhal_curve_samples"],
            "expected_catalog_digest": digest
        }),
    );
    assert_eq!(updated["status"], json!("tool_subset_updated"));
    assert_eq!(
        updated["tools"],
        json!(["narwhal_curve_samples", "narwhal_inspect"])
    );

    let ready = ffi_call(
        handle,
        json!({
            "op": "begin",
            "binding": b,
            "text": "Inspect via FFI",
            "context": null,
            "timeout_ms": 30_000,
            "max_tokens": 512
        }),
    );
    assert_eq!(ready["status"], json!("ready"));
    assert_eq!(ready["body"]["tools"].as_array().unwrap().len(), 2);

    let rejected = ffi_call(
        handle,
        json!({
            "op": "complete",
            "token": ready["token"],
            "binding": b,
            "raw": raw_tool_reply(Provider::Openai, "ffi_model_1", "narwhal_model", &valid_box_batch()),
            "failure": null
        }),
    );
    assert_eq!(rejected["status"], json!("failed"));
    assert_eq!(rejected["code"], json!("tool_not_negotiated"));

    // Per-turn tool_subset override on begin via FFI.
    let ready_override = ffi_call(
        handle,
        json!({
            "op": "begin",
            "binding": b,
            "text": "Inspect only",
            "context": null,
            "timeout_ms": 30_000,
            "max_tokens": 512,
            "tool_subset": ["narwhal_inspect"],
            "catalog_digest": digest
        }),
    );
    assert_eq!(ready_override["status"], json!("ready"));
    assert_eq!(ready_override["body"]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(
        ready_override["body"]["tools"][0]["function"]["name"],
        json!("narwhal_inspect")
    );

    let closed = ffi_call(handle, json!({"op": "close"}));
    assert_eq!(closed["status"], json!("closed"));
}

#[test]
fn unknown_fields_and_stale_binding_are_rejected() {
    let b = binding(DOC_A);
    let b_stale = binding(DOC_B);

    // Direct deserialization rejects unknown fields on TurnSchemaRequest and TurnSchemaPin.
    assert!(
        serde_json::from_value::<TurnSchemaRequest>(json!({
            "tool_subset": ["narwhal_inspect"],
            "expected_catalog_digest": null,
            "extra_authority": true
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<TurnSchemaPin>(json!({
            "catalog_digest": catalog_digest(),
            "subset_revision": 1,
            "mode": "explicit_subset",
            "tool_count": 1,
            "allowed_tools": ["narwhal_inspect"],
            "extra_field": "forged"
        }))
        .is_err()
    );

    // Direct Conversation::set_tool_subset refuses stale binding without mutating state.
    let mut conv = Conversation::new(60, b.clone()).unwrap();
    assert_eq!(
        conv.set_tool_subset(b_stale.clone(), Some(vec!["narwhal_inspect".into()]), None)
            .unwrap_err(),
        "stale"
    );
    assert_eq!(
        conv.public_state()["schema_session"]["mode"],
        json!("full_catalog")
    );

    // FFI rejects unknown fields on all new ops and stale binding on set_tool_subset.
    let created = ffi_call(0, json!({"op": "create", "binding": b}));
    let handle = created["handle"].as_u64().unwrap();

    for invalid_payload in [
        json!({"op": "compact_tool_discovery", "extra": 1}),
        json!({"op": "tool_schema", "name": "narwhal_inspect", "extra": 1}),
        json!({
            "op": "set_tool_subset",
            "binding": b,
            "tool_names": ["narwhal_inspect"],
            "extra": 1
        }),
        json!({
            "op": "begin",
            "binding": b,
            "text": "Inspect",
            "context": null,
            "timeout_ms": 30_000,
            "max_tokens": 512,
            "tool_subset": ["narwhal_inspect"],
            "extra": 1
        }),
    ] {
        let resp = ffi_call(handle, invalid_payload);
        assert_eq!(resp["status"], json!("failed"));
        assert_eq!(resp["code"], json!("invalid_request"));
    }

    let stale_resp = ffi_call(
        handle,
        json!({
            "op": "set_tool_subset",
            "binding": b_stale,
            "tool_names": ["narwhal_inspect"]
        }),
    );
    assert_eq!(stale_resp["status"], json!("failed"));
    assert_eq!(stale_resp["code"], json!("stale"));

    let closed = ffi_call(handle, json!({"op": "close"}));
    assert_eq!(closed["status"], json!("closed"));
}

#[test]
fn default_envelope_is_bounded_without_hiding_discovery_or_explicit_access() {
    let b = binding(DOC_A);
    let mut conv = Conversation::new(79, b.clone()).unwrap();
    let discovery = compact_discovery();
    assert_eq!(discovery.tool_count, 46);
    let ready = conv
        .begin(b.clone(), Some("inspect".into()), Value::Null, 30_000, 512)
        .unwrap();
    let tools = ready["body"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 24);
    assert!(
        !tools
            .iter()
            .any(|t| t["function"]["name"] == "narwhal_capabilities")
    );
    assert!(
        !tools
            .iter()
            .any(|t| t["function"]["name"] == "narwhal_operations")
    );
    for required in [
        "narwhal_negative_space_design",
        "narwhal_revolved_profile_design",
        "narwhal_model",
    ] {
        assert!(tools.iter().any(|t| t["function"]["name"] == required));
    }
    conv.cancel();
    let ready = conv
        .begin_with_tool_subset(
            b,
            Some("discover".into()),
            Value::Null,
            30_000,
            512,
            narwhal_automation::schema_sessions::TurnSchemaRequest {
                tool_subset: Some(vec![
                    "narwhal_capabilities".into(),
                    "narwhal_operations".into(),
                ]),
                expected_catalog_digest: Some(discovery.catalog_digest),
            },
        )
        .unwrap();
    let mut names: Vec<&str> = ready["body"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["narwhal_capabilities", "narwhal_operations"]);
}
