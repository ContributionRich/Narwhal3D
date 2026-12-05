//! Cross-provider truncation and context-limit recovery fixtures:
//! - Deterministic wire envelopes across OpenAI Chat, OpenAI Responses,
//!   OpenAI-compatible, and Anthropic Messages protocols.
//! - Preserves committed modeling receipts, rejects replayed calls, retains
//!   local review authority, and never reapplies accepted mutations.
//! - Enforces context-limit and retry-budget bounds without truncating or
//!   dropping replay history.
//! - Refuses unsupported envelopes by explicit error code rather than relaxed
//!   parsing or implicit fallback.

use narwhal_automation::conversation::{Binding, Config, Conversation, MAX_CONTEXT, Token};
use narwhal_automation::modeling::{Context, Mode, Ticket};
use narwhal_automation::provider::{
    MAX_TOOL_CALLS_PER_REPLY, Provider, ToolResult, assistant_messages, parse,
};
use serde_json::{Value, json};

const UUID_A: &str = "00000000-0000-0000-0000-000000000001";
const UUID_B: &str = "00000000-0000-0000-0000-000000000002";

const ALL_PROVIDERS: [Provider; 4] = [
    Provider::Openai,
    Provider::OpenaiCompatible,
    Provider::OpenaiResponses,
    Provider::Anthropic,
];

fn binding_for(provider: Provider) -> Binding {
    Binding {
        config: Config {
            provider_id: provider,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: "doc".into(),
        allow_reads: true,
    }
}

fn ctx(undo_top_serial: u64) -> Context {
    Context {
        document_session: "doc".into(),
        fingerprint: "a".repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial,
    }
}

fn box_args(origin: [i64; 3], size: [i64; 3]) -> Value {
    json!({
        "label": "part",
        "steps": [{
            "id": "part",
            "name": "Part",
            "publish": true,
            "replace": null,
            "action": { "op": "box", "origin": origin, "size": size }
        }]
    })
}

fn bad_box_args() -> Value {
    box_args([0, 0, 0], [4, 8, -12])
}

fn box_receipt(uuid: &str, undo_serial: u64, origin: [i64; 3], size: [i64; 3]) -> Value {
    let max = [
        origin[0] + size[0],
        origin[1] + size[1],
        origin[2] + size[2],
    ];
    let volume = (size[0] * size[1] * size[2]) as f64;
    json!({
        "applied": true,
        "undo_serial": undo_serial,
        "objects": [{
            "step": "part",
            "object_id": uuid,
            "valid": true,
            "solid": true,
            "airtight": true,
            "volume": volume,
            "bounds": [origin, max]
        }]
    })
}

fn raw_tool_call(provider: Provider, id: &str, name: &str, args: &Value, tokens: u64) -> String {
    match provider {
        Provider::Openai | Provider::OpenaiCompatible => serde_json::to_string(&json!({
            "choices": [{
                "finish_reason": "tool_calls",
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": args.to_string() }
                    }]
                }
            }],
            "usage": { "completion_tokens": tokens }
        }))
        .unwrap(),
        Provider::OpenaiResponses => serde_json::to_string(&json!({
            "id": format!("resp_{id}"),
            "object": "response",
            "status": "completed",
            "output": [
                {
                    "id": format!("rs_{id}"),
                    "type": "reasoning",
                    "status": "completed",
                    "summary": [{ "type": "summary_text", "text": "PRIVATE_REASONING_SUMMARY" }],
                    "content": [{ "type": "reasoning_text", "text": "PRIVATE_REASONING_BODY" }],
                    "encrypted_content": format!("opaque-encrypted-{id}")
                },
                {
                    "id": format!("fc_{id}"),
                    "type": "function_call",
                    "status": "completed",
                    "call_id": id,
                    "name": name,
                    "arguments": args.to_string()
                }
            ],
            "usage": {
                "input_tokens": 20,
                "output_tokens": tokens,
                "total_tokens": 20 + tokens
            }
        }))
        .unwrap(),
        Provider::Anthropic => serde_json::to_string(&json!({
            "type": "message",
            "role": "assistant",
            "stop_reason": "tool_use",
            "content": [{
                "type": "tool_use",
                "id": id,
                "name": name,
                "input": args
            }],
            "usage": { "output_tokens": tokens }
        }))
        .unwrap(),
    }
}

/// Deterministic truncated envelope per provider, carrying an unaccepted partial
/// tool call (`partial_call_id`) that must NEVER be accepted or executed.
fn raw_truncated_with_partial_call(
    provider: Provider,
    partial_call_id: &str,
    tokens: u64,
) -> String {
    let args = box_args([100, 0, 0], [2, 2, 2]);
    match provider {
        Provider::Openai | Provider::OpenaiCompatible => serde_json::to_string(&json!({
            "choices": [{
                "finish_reason": "length",
                "message": {
                    "role": "assistant",
                    "content": "partial output before cut",
                    "tool_calls": [{
                        "id": partial_call_id,
                        "type": "function",
                        "function": { "name": "narwhal_model", "arguments": args.to_string() }
                    }]
                }
            }],
            "usage": { "completion_tokens": tokens }
        }))
        .unwrap(),
        Provider::OpenaiResponses => serde_json::to_string(&json!({
            "id": format!("resp_trunc_{partial_call_id}"),
            "object": "response",
            "status": "incomplete",
            "incomplete_details": { "reason": "max_output_tokens" },
            "output": [
                {
                    "id": format!("rs_trunc_{partial_call_id}"),
                    "type": "reasoning",
                    "status": "completed",
                    "summary": [],
                    "encrypted_content": "opaque-truncated-state"
                },
                {
                    "id": format!("fc_trunc_{partial_call_id}"),
                    "type": "function_call",
                    "status": "in_progress",
                    "call_id": partial_call_id,
                    "name": "narwhal_model",
                    "arguments": args.to_string()
                }
            ],
            "usage": { "output_tokens": tokens }
        }))
        .unwrap(),
        Provider::Anthropic => serde_json::to_string(&json!({
            "type": "message",
            "role": "assistant",
            "stop_reason": "max_tokens",
            "content": [
                { "type": "text", "text": "partial output before cut" },
                {
                    "type": "tool_use",
                    "id": partial_call_id,
                    "name": "narwhal_model",
                    "input": args
                }
            ],
            "usage": { "output_tokens": tokens }
        }))
        .unwrap(),
    }
}

fn raw_text(provider: Provider, text: &str, tokens: u64) -> String {
    match provider {
        Provider::Openai | Provider::OpenaiCompatible => serde_json::to_string(&json!({
            "choices": [{
                "finish_reason": "stop",
                "message": { "role": "assistant", "content": text }
            }],
            "usage": { "completion_tokens": tokens }
        }))
        .unwrap(),
        Provider::OpenaiResponses => serde_json::to_string(&json!({
            "id": "resp_text",
            "object": "response",
            "status": "completed",
            "output": [{
                "id": "msg_text",
                "type": "message",
                "role": "assistant",
                "status": "completed",
                "phase": "final_answer",
                "content": [{ "type": "output_text", "text": text, "annotations": [] }]
            }],
            "usage": { "output_tokens": tokens }
        }))
        .unwrap(),
        Provider::Anthropic => serde_json::to_string(&json!({
            "type": "message",
            "role": "assistant",
            "stop_reason": "end_turn",
            "content": [{ "type": "text", "text": text }],
            "usage": { "output_tokens": tokens }
        }))
        .unwrap(),
    }
}

fn raw_too_many_reads(provider: Provider, prefix: &str, count: usize) -> String {
    match provider {
        Provider::Openai | Provider::OpenaiCompatible => {
            let calls: Vec<Value> = (0..count)
                .map(|i| {
                    json!({
                        "id": format!("{prefix}_{i}"),
                        "type": "function",
                        "function": { "name": "narwhal_document_summary", "arguments": "{}" }
                    })
                })
                .collect();
            serde_json::to_string(&json!({
                "choices": [{
                    "finish_reason": "tool_calls",
                    "message": { "role": "assistant", "content": null, "tool_calls": calls }
                }],
                "usage": { "completion_tokens": 10 }
            }))
            .unwrap()
        }
        Provider::OpenaiResponses => {
            let output: Vec<Value> = (0..count)
                .map(|i| {
                    json!({
                        "id": format!("fc_{prefix}_{i}"),
                        "type": "function_call",
                        "status": "completed",
                        "call_id": format!("{prefix}_{i}"),
                        "name": "narwhal_document_summary",
                        "arguments": "{}"
                    })
                })
                .collect();
            serde_json::to_string(&json!({
                "id": format!("resp_{prefix}"),
                "object": "response",
                "status": "completed",
                "output": output,
                "usage": { "output_tokens": 10 }
            }))
            .unwrap()
        }
        Provider::Anthropic => {
            let blocks: Vec<Value> = (0..count)
                .map(|i| {
                    json!({
                        "type": "tool_use",
                        "id": format!("{prefix}_{i}"),
                        "name": "narwhal_document_summary",
                        "input": {}
                    })
                })
                .collect();
            serde_json::to_string(&json!({
                "type": "message",
                "role": "assistant",
                "stop_reason": "tool_use",
                "content": blocks,
                "usage": { "output_tokens": 10 }
            }))
            .unwrap()
        }
    }
}

fn turn(
    c: &mut Conversation,
    b: &Binding,
    text: Option<&str>,
    raw: String,
) -> (Token, Value, Value) {
    let ready = c
        .begin(
            b.clone(),
            text.map(str::to_string),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let outcome = c.complete(token.clone(), b.clone(), Some(raw), None);
    (token, ready, outcome)
}

fn commit_review_box(
    c: &mut Conversation,
    b: &Binding,
    token: &Token,
    call_id: &str,
    uuid: &str,
    undo_serial: u64,
    (origin, size): ([i64; 3], [i64; 3]),
) -> Ticket {
    let current_ctx = ctx(undo_serial.saturating_sub(1));
    let staged = c
        .stage_modeling(
            token.clone(),
            b.clone(),
            call_id.into(),
            current_ctx.clone(),
        )
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    assert_eq!(
        c.consume_modeling(ticket.clone(), b.clone(), current_ctx.clone())
            .unwrap_err(),
        "modeling_approval_required"
    );
    c.decide_modeling(ticket.clone(), b.clone(), current_ctx.clone(), true)
        .unwrap();
    c.consume_modeling(ticket.clone(), b.clone(), current_ctx)
        .unwrap();
    let rec = box_receipt(uuid, undo_serial, origin, size);
    c.modeling_publication(ticket.clone(), b.clone(), rec.clone(), false)
        .unwrap();
    c.results(
        token.clone(),
        b.clone(),
        vec![ToolResult {
            call_id: call_id.into(),
            is_error: false,
            output: rec,
        }],
    )
    .unwrap();
    ticket
}

#[test]
fn all_supported_providers_recover_from_truncation_preserving_receipts_and_local_review() {
    for provider in ALL_PROVIDERS {
        let b = binding_for(provider);

        // Default strict mode refuses truncated responses across every provider.
        let mut strict = Conversation::new(1, b.clone()).unwrap();
        let (_, _, o_strict) = turn(
            &mut strict,
            &b,
            Some("make a box"),
            raw_truncated_with_partial_call(provider, "c_strict", 128),
        );
        assert_eq!(o_strict["status"], "failed", "{provider:?}");
        assert_eq!(o_strict["code"], "truncated_response", "{provider:?}");
        assert!(o_strict.get("automatic_retry").is_none(), "{provider:?}");

        // Responses also refuses status=completed with non-null incomplete_details.
        if provider == Provider::OpenaiResponses {
            let mut completed_incomplete = Conversation::new(2, b.clone()).unwrap();
            let raw = serde_json::to_string(&json!({
                "id": "resp_inc",
                "object": "response",
                "status": "completed",
                "incomplete_details": { "reason": "max_output_tokens" },
                "output": [{
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "status": "completed",
                    "content": [{ "type": "output_text", "text": "partial", "annotations": [] }]
                }]
            }))
            .unwrap();
            let (_, _, o) = turn(&mut completed_incomplete, &b, Some("make a box"), raw);
            assert_eq!(o["status"], "failed");
            assert_eq!(o["code"], "truncated_response");
        }

        // Enabled recovery: commit batch 1, truncate turn 2, recover on turn 3,
        // retain local review, preserve receipts, and reject replayed call IDs.
        let mut c = Conversation::new(10, b.clone()).unwrap();
        c.provider_limit_recovery(true).unwrap();

        let (t1, _, o1) = turn(
            &mut c,
            &b,
            Some("make two boxes"),
            raw_tool_call(
                provider,
                "c1",
                "narwhal_model",
                &box_args([0, 0, 0], [4, 8, 12]),
                18,
            ),
        );
        assert_eq!(o1["status"], "tool_calls", "{provider:?}");
        let tk1 = commit_review_box(&mut c, &b, &t1, "c1", UUID_A, 1, ([0, 0, 0], [4, 8, 12]));
        assert_eq!(
            c.public_state()["cad_state"]["modeling"]["applied_batches"],
            1,
            "{provider:?}"
        );
        assert_eq!(
            c.public_state()["cad_state"]["modeling"]["object_results"],
            1,
            "{provider:?}"
        );

        // Turn 2: truncated continuation carrying an unaccepted partial tool call
        // (and even if its ID collided or was fresh, no calls may be accepted).
        let (_, _, o2) = turn(
            &mut c,
            &b,
            None,
            raw_truncated_with_partial_call(provider, "c_trunc", 512),
        );
        assert_eq!(o2["status"], "retryable_provider_limit", "{provider:?}");
        assert_eq!(o2["code"], "truncated_response", "{provider:?}");
        assert_eq!(o2["automatic_retry"], true, "{provider:?}");
        assert_eq!(o2["retry"], 1, "{provider:?}");
        assert_eq!(o2["current_reply_calls_accepted"], false, "{provider:?}");
        assert_eq!(
            o2["previous_confirmed_work_preserved"], true,
            "{provider:?}"
        );

        let s2 = c.public_state();
        assert_eq!(s2["request_pending"], false, "{provider:?}");
        assert_eq!(s2["pending_tool_count"], 0, "{provider:?}");
        assert_eq!(s2["calls_spent"], 1, "{provider:?}");
        assert_eq!(s2["used_call_ids"], 1, "{provider:?}");
        assert_eq!(
            s2["cad_state"]["modeling"]["applied_batches"], 1,
            "{provider:?}"
        );
        assert_eq!(
            s2["cad_state"]["modeling"]["object_results"], 1,
            "{provider:?}"
        );
        assert_eq!(
            c.modeling_result(tk1.clone()).unwrap()["result"]["output"]["objects"][0]["object_id"],
            UUID_A,
            "{provider:?}"
        );
        if provider == Provider::OpenaiResponses {
            let state_text = s2.to_string();
            for secret in ["opaque-encrypted-c1", "PRIVATE_REASONING"] {
                assert!(!state_text.contains(secret), "leaked replay secret");
            }
        }

        // Turn 3: continuation preserves prior receipt, opaque replay, and native
        // recovery hint; follow-up modeling call still enforces local Review.
        let (t3, ready3, o3) = turn(
            &mut c,
            &b,
            None,
            raw_tool_call(
                provider,
                "c2",
                "narwhal_model",
                &box_args([10, 0, 0], [2, 3, 4]),
                22,
            ),
        );
        let body = &ready3["body"];
        match provider {
            Provider::Openai => assert_eq!(body["max_completion_tokens"], 2048),
            Provider::OpenaiCompatible | Provider::Anthropic => {
                assert_eq!(body["max_tokens"], 2048)
            }
            Provider::OpenaiResponses => assert_eq!(body["max_output_tokens"], 2048),
        }
        let body_text = body.to_string();
        assert!(
            body_text.contains("do not repeat already-applied mutations"),
            "{provider:?}: missing recovery hint"
        );
        assert!(
            body_text.contains(UUID_A),
            "{provider:?}: missing committed receipt in outgoing history"
        );
        if provider == Provider::OpenaiResponses {
            let input = body["input"].as_array().unwrap();
            assert!(
                input
                    .iter()
                    .any(|item| item["encrypted_content"] == "opaque-encrypted-c1"),
                "Responses replay must retain opaque reasoning state across recovery"
            );
            assert!(
                input
                    .iter()
                    .any(|item| item["type"] == "function_call_output" && item["call_id"] == "c1"),
                "Responses replay must retain prior function_call_output"
            );
        }

        assert_eq!(o3["status"], "tool_calls", "{provider:?}");
        let _tk2 = commit_review_box(&mut c, &b, &t3, "c2", UUID_B, 2, ([10, 0, 0], [2, 3, 4]));
        assert_eq!(
            c.public_state()["cad_state"]["modeling"]["applied_batches"],
            2,
            "{provider:?}"
        );
        assert_eq!(
            c.public_state()["cad_state"]["modeling"]["object_results"],
            2,
            "{provider:?}"
        );

        // Spent ticket tk1 cannot be re-consumed or re-published after recovery.
        assert_eq!(
            c.consume_modeling(tk1.clone(), b.clone(), ctx(2))
                .unwrap_err(),
            "modeling_ticket_spent",
            "{provider:?}"
        );
        assert_eq!(
            c.modeling_publication(
                tk1,
                b.clone(),
                box_receipt(UUID_A, 9, [0, 0, 0], [4, 8, 12]),
                false
            )
            .unwrap_err(),
            "modeling_publication_spent",
            "{provider:?}"
        );

        // Turn 4: replay of committed call ID `c1` is rejected and never retried.
        let (_, _, o_replay) = turn(
            &mut c,
            &b,
            None,
            raw_tool_call(
                provider,
                "c1",
                "narwhal_model",
                &box_args([0, 0, 0], [4, 8, 12]),
                10,
            ),
        );
        assert_eq!(o_replay["status"], "failed", "{provider:?}");
        assert_eq!(o_replay["code"], "replayed_tool_call", "{provider:?}");
        assert!(o_replay.get("automatic_retry").is_none(), "{provider:?}");
    }
}

#[test]
fn build_mode_receipts_and_non_reapplication_survive_truncation_recovery() {
    for provider in ALL_PROVIDERS {
        let b = binding_for(provider);
        let mut c = Conversation::new(20, b.clone()).unwrap();
        c.provider_limit_recovery(true).unwrap();
        c.modeling_mode(Mode::Build).unwrap();

        let (t1, _, o1) = turn(
            &mut c,
            &b,
            Some("build box"),
            raw_tool_call(
                provider,
                "b1",
                "narwhal_model",
                &box_args([0, 0, 0], [5, 5, 5]),
                15,
            ),
        );
        assert_eq!(o1["status"], "tool_calls", "{provider:?}");
        let staged = c
            .stage_modeling(t1.clone(), b.clone(), "b1".into(), ctx(0))
            .unwrap();
        assert_eq!(staged["status"], "modeling_approved", "{provider:?}");
        let tk: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
        c.consume_modeling(tk.clone(), b.clone(), ctx(0)).unwrap();
        let rec = box_receipt(UUID_A, 1, [0, 0, 0], [5, 5, 5]);
        c.modeling_publication(tk.clone(), b.clone(), rec.clone(), false)
            .unwrap();
        c.results(
            t1,
            b.clone(),
            vec![ToolResult {
                call_id: "b1".into(),
                is_error: false,
                output: rec,
            }],
        )
        .unwrap();

        // Truncated reply preserves Build-mode receipt without reapplying anything.
        let (_, _, o2) = turn(
            &mut c,
            &b,
            None,
            raw_truncated_with_partial_call(provider, "b1", 256),
        );
        assert_eq!(o2["status"], "retryable_provider_limit", "{provider:?}");
        assert_eq!(o2["current_reply_calls_accepted"], false, "{provider:?}");
        assert_eq!(
            c.public_state()["cad_state"]["modeling"]["applied_batches"],
            1,
            "{provider:?}"
        );
        assert_eq!(
            c.modeling_result(tk).unwrap()["result"]["output"]["undo_serial"],
            1,
            "{provider:?}"
        );

        // Continuation finishes cleanly; replaying `b1` fails closed and abandons
        // Build mode back to Review on failure.
        let (_, _, o3) = turn(&mut c, &b, None, raw_text(provider, "Built once.", 8));
        assert_eq!(o3["status"], "completed", "{provider:?}");

        let (_, _, o_replay) = turn(
            &mut c,
            &b,
            None,
            raw_tool_call(
                provider,
                "b1",
                "narwhal_model",
                &box_args([0, 0, 0], [5, 5, 5]),
                10,
            ),
        );
        assert_eq!(o_replay["status"], "failed", "{provider:?}");
        assert_eq!(o_replay["code"], "replayed_tool_call", "{provider:?}");

        // After fail-closed abandonment, local Review is restored on fresh turn.
        let (t5, _, o5) = turn(
            &mut c,
            &b,
            Some("build another box"),
            raw_tool_call(
                provider,
                "b2",
                "narwhal_model",
                &box_args([20, 0, 0], [2, 2, 2]),
                12,
            ),
        );
        assert_eq!(o5["status"], "tool_calls", "{provider:?}");
        let staged_after = c.stage_modeling(t5, b, "b2".into(), ctx(1)).unwrap();
        assert_eq!(
            staged_after["status"], "modeling_review_required",
            "{provider:?}"
        );
    }
}

#[test]
fn rejected_and_declined_modeling_attempts_stay_preserved_across_truncation_recovery() {
    for provider in ALL_PROVIDERS {
        let b = binding_for(provider);
        let mut c = Conversation::new(30, b.clone()).unwrap();
        c.provider_limit_recovery(true).unwrap();

        // Turn 1: malformed modeling batch yields canonical error receipt.
        let (t1, _, o1) = turn(
            &mut c,
            &b,
            Some("make a box"),
            raw_tool_call(provider, "bad1", "narwhal_model", &bad_box_args(), 10),
        );
        assert_eq!(o1["status"], "tool_calls", "{provider:?}");
        let staged_bad = c
            .stage_modeling(t1.clone(), b.clone(), "bad1".into(), ctx(0))
            .unwrap();
        assert_eq!(staged_bad["status"], "modeling_rejected", "{provider:?}");
        let bad_res: ToolResult = serde_json::from_value(staged_bad["result"].clone()).unwrap();
        c.results(t1, b.clone(), vec![bad_res]).unwrap();

        // Turn 2: user declines local review -> canonical rejection recorded.
        let (t2, _, o2) = turn(
            &mut c,
            &b,
            None,
            raw_tool_call(
                provider,
                "decl1",
                "narwhal_model",
                &box_args([0, 0, 0], [4, 4, 4]),
                10,
            ),
        );
        assert_eq!(o2["status"], "tool_calls", "{provider:?}");
        let staged_decl = c
            .stage_modeling(t2.clone(), b.clone(), "decl1".into(), ctx(0))
            .unwrap();
        let tk_decl: Ticket = serde_json::from_value(staged_decl["ticket"].clone()).unwrap();
        assert_eq!(
            c.decide_modeling(tk_decl.clone(), b.clone(), ctx(0), false)
                .unwrap()["status"],
            "modeling_rejected",
            "{provider:?}"
        );
        let decl_res: ToolResult =
            serde_json::from_value(c.modeling_result(tk_decl.clone()).unwrap()["result"].clone())
                .unwrap();
        c.results(t2, b.clone(), vec![decl_res]).unwrap();

        // Turn 3: truncated continuation -> retryable, zero applied batches,
        // prior known batch preserved, spent call IDs preserved.
        let (_, _, o3) = turn(
            &mut c,
            &b,
            None,
            raw_truncated_with_partial_call(provider, "c_trunc", 128),
        );
        assert_eq!(o3["status"], "retryable_provider_limit", "{provider:?}");
        let state = c.public_state();
        assert_eq!(state["cad_state"]["modeling"]["applied_batches"], 0);
        assert_eq!(state["cad_state"]["modeling"]["known_batches"], 1);
        assert_eq!(state["cad_state"]["modeling"]["last_applied"], false);
        assert_eq!(state["used_call_ids"], 2);

        // Declined ticket remains spent, and replaying either spent ID fails.
        assert_eq!(
            c.decide_modeling(tk_decl, b.clone(), ctx(0), true)
                .unwrap_err(),
            "modeling_ticket_spent",
            "{provider:?}"
        );
        for replay_id in ["bad1", "decl1"] {
            let (_, _, o_rep) = turn(
                &mut c,
                &b,
                Some("replay attempt"),
                raw_tool_call(
                    provider,
                    replay_id,
                    "narwhal_model",
                    &box_args([0, 0, 0], [4, 4, 4]),
                    10,
                ),
            );
            assert_eq!(o_rep["status"], "failed", "{provider:?}/{replay_id}");
            assert_eq!(
                o_rep["code"], "replayed_tool_call",
                "{provider:?}/{replay_id}"
            );
        }
    }
}

#[test]
fn context_limit_and_retry_budget_boundaries_fail_closed_across_providers() {
    // 1. Exact MAX_CONTEXT boundary on recovery hint: when history + comma + hint
    // exceeds MAX_CONTEXT by 1 byte, recovery MUST refuse rather than overflow `begin(None)`.
    let trunc_hint = json!({
        "role": "user",
        "content": "Native execution feedback: your previous response exceeded the output limit and was rejected before any of its calls were accepted or executed. Previously confirmed work, if any, is still present. Continue from actual document/tool results; do not repeat already-applied mutations. Use a small tool call immediately and split the design into small batches instead of planning the whole design in one response."
    });
    let hint_len = trunc_hint.to_string().len();

    for provider in ALL_PROVIDERS {
        let b = binding_for(provider);
        let min_raw = match provider {
            Provider::Openai | Provider::OpenaiCompatible => {
                r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"a"}}]}"#
            }
            Provider::Anthropic => {
                r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"a"}]}"#
            }
            Provider::OpenaiResponses => {
                r#"{"id":"a","object":"response","status":"completed","output":[{"id":"b","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"a","annotations":[]}]}]}"#
            }
        };
        let min_reply = parse(provider, min_raw, 1).unwrap();
        let min_reply_bytes = serde_json::to_vec(&assistant_messages(provider, &min_reply))
            .unwrap()
            .len();

        // Fill history close to MAX_CONTEXT using bounded user turns + assistant text replies.
        let build_near_limit = |target_history_bytes: usize| -> Conversation {
            let mut c = Conversation::new(40, b.clone()).unwrap();
            c.provider_limit_recovery(true).unwrap();
            while (c.public_state()["history_bytes"].as_u64().unwrap() as usize) + 8000
                < target_history_bytes
            {
                let (_, _, o) = turn(
                    &mut c,
                    &b,
                    Some(&"u".repeat(6000)),
                    raw_text(provider, &"a".repeat(2000), 10),
                );
                assert_eq!(o["status"], "completed");
            }
            let current = c.public_state()["history_bytes"].as_u64().unwrap() as usize;
            let remaining = target_history_bytes - current;
            // Adding a user message of length `U` adds `1 + {"role":"user","content":"..."}` bytes.
            let wrapper = json!({"role":"user","content":""}).to_string().len() + 1;
            let prompt = "p".repeat(remaining - wrapper);
            c.begin(b.clone(), Some(prompt), Value::Null, 60_000, 2048)
                .unwrap();
            assert_eq!(
                c.public_state()["history_bytes"].as_u64().unwrap() as usize,
                target_history_bytes
            );
            c
        };

        // Case 1a: room for `comma + hint + minimal reply` -> retry is granted,
        // `begin(None)` succeeds, AND completing the retry through `accept_reply` succeeds!
        let exact_fit_target = MAX_CONTEXT - 1 - hint_len - min_reply_bytes;
        let mut fit_conv = build_near_limit(exact_fit_target);
        let fit_token = Token {
            conversation: 40,
            generation: 1,
            request: fit_conv.public_state()["request_sequence"]
                .as_u64()
                .unwrap(),
        };
        let o_fit = fit_conv.complete(
            fit_token,
            b.clone(),
            Some(raw_truncated_with_partial_call(provider, "c_fit", 10)),
            None,
        );
        assert_eq!(o_fit["status"], "retryable_provider_limit", "{provider:?}");
        let (_, _, o_retry_done) = turn(&mut fit_conv, &b, None, min_raw.to_string());
        assert_eq!(
            o_retry_done["status"], "completed",
            "{provider:?}: promised retry must complete through accept_reply"
        );

        // Case 1b: 1 byte over the hint + minimal reply reserve -> MUST fail closed
        // at `complete()` rather than promising a retry that cannot complete.
        let over_target = MAX_CONTEXT - hint_len - min_reply_bytes;
        let mut over_conv = build_near_limit(over_target);
        let over_token = Token {
            conversation: 40,
            generation: 1,
            request: over_conv.public_state()["request_sequence"]
                .as_u64()
                .unwrap(),
        };
        let o_over = over_conv.complete(
            over_token,
            b.clone(),
            Some(raw_truncated_with_partial_call(provider, "c_over", 10)),
            None,
        );
        assert_eq!(o_over["status"], "failed", "{provider:?}");
        assert_eq!(o_over["code"], "truncated_response", "{provider:?}");
    }

    // 2. `begin()` `context_budget` preserves committed receipts and allows clean continuation.
    for provider in ALL_PROVIDERS {
        let b = binding_for(provider);
        let mut c = Conversation::new(50, b.clone()).unwrap();
        c.provider_limit_recovery(true).unwrap();

        let (t1, _, o1) = turn(
            &mut c,
            &b,
            Some("make a box"),
            raw_tool_call(
                provider,
                "c1",
                "narwhal_model",
                &box_args([0, 0, 0], [4, 8, 12]),
                12,
            ),
        );
        assert_eq!(o1["status"], "tool_calls");
        let tk1 = commit_review_box(&mut c, &b, &t1, "c1", UUID_A, 1, ([0, 0, 0], [4, 8, 12]));

        let (_, _, o2) = turn(
            &mut c,
            &b,
            None,
            raw_truncated_with_partial_call(provider, "c_trunc", 32),
        );
        assert_eq!(o2["status"], "retryable_provider_limit");

        // Oversized workspace context triggers `context_budget` without discarding receipts.
        assert_eq!(
            c.begin(
                b.clone(),
                None,
                json!({ "selection_blob": "x".repeat(33_000) }),
                60_000,
                2048
            )
            .unwrap_err(),
            "context_budget",
            "{provider:?}"
        );
        assert_eq!(
            c.public_state()["cad_state"]["modeling"]["applied_batches"],
            1
        );
        assert_eq!(
            c.modeling_result(tk1).unwrap()["result"]["output"]["objects"][0]["object_id"],
            UUID_A
        );
        // Clean continuation without oversized context still succeeds.
        let (_, _, o3) = turn(&mut c, &b, None, raw_text(provider, "recovered", 5));
        assert_eq!(o3["status"], "completed", "{provider:?}");
    }

    // 3. Cross-limit shared retry budget + output_token_limit fail-closed across providers.
    for provider in ALL_PROVIDERS {
        let b = binding_for(provider);

        // Truncated first (consumes single retry) -> tool_call_limit second fails closed.
        let mut c = Conversation::new(60, b.clone()).unwrap();
        c.provider_limit_recovery(true).unwrap();
        let (_, _, o1) = turn(
            &mut c,
            &b,
            Some("inspect"),
            raw_truncated_with_partial_call(provider, "p1", 10),
        );
        assert_eq!(o1["status"], "retryable_provider_limit");
        let (_, _, o2) = turn(
            &mut c,
            &b,
            None,
            raw_too_many_reads(provider, "r", MAX_TOOL_CALLS_PER_REPLY + 1),
        );
        assert_eq!(o2["status"], "failed", "{provider:?}");
        assert_eq!(o2["code"], "tool_call_limit", "{provider:?}");

        // tool_call_limit first (consumes single retry) -> truncated second fails closed.
        let mut c2 = Conversation::new(61, b.clone()).unwrap();
        c2.provider_limit_recovery(true).unwrap();
        let (_, _, o1) = turn(
            &mut c2,
            &b,
            Some("inspect"),
            raw_too_many_reads(provider, "r", MAX_TOOL_CALLS_PER_REPLY + 1),
        );
        assert_eq!(o1["status"], "retryable_provider_limit");
        assert_eq!(o1["code"], "tool_call_limit");
        let (_, _, o2) = turn(
            &mut c2,
            &b,
            None,
            raw_truncated_with_partial_call(provider, "p2", 10),
        );
        assert_eq!(o2["status"], "failed", "{provider:?}");
        assert_eq!(o2["code"], "truncated_response", "{provider:?}");

        // output_token_limit (> max_tokens) never retries even when recovery is enabled.
        let mut c3 = Conversation::new(62, b.clone()).unwrap();
        c3.provider_limit_recovery(true).unwrap();
        let (_, _, o_tok) = turn(&mut c3, &b, Some("inspect"), raw_text(provider, "hi", 2049));
        assert_eq!(o_tok["status"], "failed", "{provider:?}");
        assert_eq!(o_tok["code"], "output_token_limit", "{provider:?}");
        assert!(o_tok.get("automatic_retry").is_none());
    }
}

#[test]
fn unsupported_envelopes_refuse_by_name_across_all_providers() {
    for provider in ALL_PROVIDERS {
        let b = binding_for(provider);

        let mut cases: Vec<(&str, String, &str)> = Vec::new();
        match provider {
            Provider::Openai | Provider::OpenaiCompatible => {
                for reason in [
                    "context_length_exceeded",
                    "function_call",
                    "pause",
                    "future_reason",
                ] {
                    cases.push((
                        reason,
                        json!({
                            "choices": [{
                                "finish_reason": reason,
                                "message": { "role": "assistant", "content": "x" }
                            }]
                        })
                        .to_string(),
                        "unsupported_finish_reason",
                    ));
                }
                cases.push((
                    "content_filter",
                    json!({
                        "choices": [{
                            "finish_reason": "content_filter",
                            "message": { "role": "assistant", "content": "x" }
                        }]
                    })
                    .to_string(),
                    "refused_response",
                ));
                cases.push((
                    "custom_tool_type",
                    json!({
                        "choices": [{
                            "finish_reason": "tool_calls",
                            "message": {
                                "role": "assistant",
                                "content": null,
                                "tool_calls": [{
                                    "id": "c_custom",
                                    "type": "custom",
                                    "function": { "name": "narwhal_document_summary", "arguments": "{}" }
                                }]
                            }
                        }]
                    })
                    .to_string(),
                    "unsupported_response_block",
                ));
                cases.push((
                    "audio_field",
                    json!({
                        "choices": [{
                            "finish_reason": "stop",
                            "message": { "role": "assistant", "content": "ok", "audio": {} }
                        }]
                    })
                    .to_string(),
                    "unsupported_response_block",
                ));
                // Cross-protocol Anthropic / Responses envelopes must refuse as invalid_response.
                cases.push((
                    "wrong_anthropic_envelope",
                    raw_text(Provider::Anthropic, "ok", 5),
                    "invalid_response",
                ));
                cases.push((
                    "wrong_responses_envelope",
                    raw_text(Provider::OpenaiResponses, "ok", 5),
                    "invalid_response",
                ));
            }
            Provider::Anthropic => {
                for reason in [
                    "model_context_window_exceeded",
                    "pause_turn",
                    "compaction",
                    "future_stop",
                ] {
                    cases.push((
                        reason,
                        json!({
                            "type": "message",
                            "role": "assistant",
                            "stop_reason": reason,
                            "content": [{ "type": "text", "text": "x" }]
                        })
                        .to_string(),
                        "unsupported_finish_reason",
                    ));
                }
                cases.push((
                    "refusal_stop_reason",
                    json!({
                        "type": "message",
                        "role": "assistant",
                        "stop_reason": "refusal",
                        "content": [{ "type": "text", "text": "no" }]
                    })
                    .to_string(),
                    "refused_response",
                ));
                for block in [
                    json!({ "type": "thinking", "thinking": "..." }),
                    json!({ "type": "server_tool_use", "id": "s1", "name": "web_search", "input": {} }),
                    json!({ "type": "mcp_tool_use", "id": "m1", "name": "x", "input": {} }),
                ] {
                    cases.push((
                        "unsupported_block",
                        json!({
                            "type": "message",
                            "role": "assistant",
                            "stop_reason": "end_turn",
                            "content": [block]
                        })
                        .to_string(),
                        "unsupported_response_block",
                    ));
                }
                cases.push((
                    "wrong_chat_envelope",
                    raw_text(Provider::Openai, "ok", 5),
                    "invalid_response",
                ));
                cases.push((
                    "wrong_responses_envelope",
                    raw_text(Provider::OpenaiResponses, "ok", 5),
                    "invalid_response",
                ));
            }
            Provider::OpenaiResponses => {
                for status in [
                    "failed",
                    "cancelled",
                    "queued",
                    "in_progress",
                    "unknown_status",
                ] {
                    cases.push((
                        status,
                        json!({
                            "id": "resp_nonfinal",
                            "object": "response",
                            "status": status,
                            "output": [{
                                "id": "msg_1",
                                "type": "message",
                                "role": "assistant",
                                "status": "completed",
                                "content": [{ "type": "output_text", "text": "x", "annotations": [] }]
                            }]
                        })
                        .to_string(),
                        "nonfinal_response",
                    ));
                }
                for (label, field, value) in [
                    (
                        "previous_response_id",
                        "previous_response_id",
                        json!("resp_prev"),
                    ),
                    ("conversation", "conversation", json!({ "id": "conv_1" })),
                    ("store_true", "store", json!(true)),
                    ("background_true", "background", json!(true)),
                    ("truncation_auto", "truncation", json!("auto")),
                    (
                        "unknown_envelope_field",
                        "future_envelope_field",
                        json!(null),
                    ),
                ] {
                    cases.push((
                        label,
                        json!({
                            "id": "resp_field",
                            "object": "response",
                            "status": "completed",
                            field: value,
                            "output": [{
                                "id": "msg_1",
                                "type": "message",
                                "role": "assistant",
                                "status": "completed",
                                "content": [{ "type": "output_text", "text": "x", "annotations": [] }]
                            }]
                        })
                        .to_string(),
                        "unsupported_response_field",
                    ));
                }
                for kind in ["web_search_call", "mcp_call", "computer_call", "shell_call"] {
                    cases.push((
                        kind,
                        json!({
                            "id": "resp_item",
                            "object": "response",
                            "status": "completed",
                            "output": [{ "id": "item_1", "type": kind, "status": "completed" }]
                        })
                        .to_string(),
                        "unsupported_response_block",
                    ));
                }
                cases.push((
                    "missing_encrypted_reasoning",
                    json!({
                        "id": "resp_no_enc",
                        "object": "response",
                        "status": "completed",
                        "output": [
                            { "id": "rs_1", "type": "reasoning", "status": "completed", "summary": [] },
                            {
                                "id": "msg_1",
                                "type": "message",
                                "role": "assistant",
                                "status": "completed",
                                "content": [{ "type": "output_text", "text": "ok", "annotations": [] }]
                            }
                        ]
                    })
                    .to_string(),
                    "missing_reasoning_state",
                ));
                cases.push((
                    "refusal_block",
                    json!({
                        "id": "resp_refuse",
                        "object": "response",
                        "status": "completed",
                        "output": [{
                            "id": "msg_1",
                            "type": "message",
                            "role": "assistant",
                            "status": "completed",
                            "content": [{ "type": "refusal", "refusal": "Refused." }]
                        }]
                    })
                    .to_string(),
                    "refused_response",
                ));
                cases.push((
                    "wrong_chat_envelope",
                    raw_text(Provider::Openai, "ok", 5),
                    "unsupported_response_field",
                ));
                cases.push((
                    "wrong_anthropic_envelope",
                    raw_text(Provider::Anthropic, "ok", 5),
                    "unsupported_response_field",
                ));
            }
        }

        for (label, raw, expected_code) in cases {
            let mut c = Conversation::new(70, b.clone()).unwrap();
            c.provider_limit_recovery(true).unwrap();

            // Commit a modeling call first so we verify spent call IDs survive fail-closed refusal.
            let (t1, _, o1) = turn(
                &mut c,
                &b,
                Some("make box"),
                raw_tool_call(
                    provider,
                    "c1",
                    "narwhal_model",
                    &box_args([0, 0, 0], [1, 2, 3]),
                    10,
                ),
            );
            assert_eq!(o1["status"], "tool_calls", "{provider:?}/{label}");
            commit_review_box(&mut c, &b, &t1, "c1", UUID_A, 1, ([0, 0, 0], [1, 2, 3]));

            // Unsupported envelope refuses by explicit error name with NO retry.
            let (_, _, o_bad) = turn(&mut c, &b, None, raw);
            assert_eq!(o_bad["status"], "failed", "{provider:?}/{label}");
            assert_eq!(o_bad["code"], expected_code, "{provider:?}/{label}");
            assert!(
                o_bad.get("automatic_retry").is_none(),
                "{provider:?}/{label}"
            );

            // Replaying `c1` after the fail-closed refusal is still rejected.
            let (_, _, o_replay) = turn(
                &mut c,
                &b,
                Some("retry"),
                raw_tool_call(
                    provider,
                    "c1",
                    "narwhal_model",
                    &box_args([0, 0, 0], [1, 2, 3]),
                    10,
                ),
            );
            assert_eq!(o_replay["status"], "failed", "{provider:?}/{label}");
            assert_eq!(
                o_replay["code"], "replayed_tool_call",
                "{provider:?}/{label}"
            );
        }
    }
}
