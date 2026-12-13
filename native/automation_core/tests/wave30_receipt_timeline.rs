//! Wave 30 — Bounded read-only receipt timeline separating provider intent from
//! publisher-confirmed document effects and historical export outcomes.

use narwhal_automation::catalog;
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::export_action::{
    Format, Outcome as ExportOutcome, Request as ExportRequest,
};
use narwhal_automation::modeling::{self, Batch, Context as ModelingContext, Ticket};
use narwhal_automation::provider::{Provider, ToolCall, ToolResult};
use narwhal_automation::receipt_timeline::{MAX_BYTES, MAX_EVENTS, SCHEMA};
use narwhal_automation::resume_capsule::ResumeDocumentState;
use serde_json::{Map, Value, json};

const DOC_A: &str = "0000000000000000000000000000000a";
const DOC_B: &str = "0000000000000000000000000000000b";
const UUID_1: &str = "00000000-0000-0000-0000-000000000001";
const UUID_2: &str = "00000000-0000-0000-0000-000000000002";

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

fn modeling_ctx(doc: &str, fp_char: char, serial: u64) -> ModelingContext {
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

fn box_batch_value() -> Value {
    json!({
        "label": "box_part",
        "steps": [{
            "id": "part",
            "name": "BoxPart",
            "publish": true,
            "replace": null,
            "action": {"op": "box", "origin": [0, 0, 0], "size": [10, 20, 30]}
        }]
    })
}

fn box_batch() -> Batch {
    serde_json::from_value(box_batch_value()).unwrap()
}

fn box_receipt(uuid: &str, undo_serial: u64) -> Value {
    json!({
        "applied": true,
        "undo_serial": undo_serial,
        "objects": [{
            "step": "part",
            "object_id": uuid,
            "valid": true,
            "solid": true,
            "airtight": true,
            "volume": 6000.0,
            "bounds": [[0, 0, 0], [10, 20, 30]]
        }]
    })
}

fn raw_tool(id: &str, name: &str, args: &Value) -> String {
    serde_json::to_string(&json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}
                }]
            }
        }],
        "usage": {"completion_tokens": 12}
    }))
    .unwrap()
}

fn ffi_rpc(handle: u64, payload: Value) -> Value {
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

/// Core acceptance & mutation fixture:
/// Literal stage -> approve -> consume with lost/invalid publisher reply has
/// committed_count == 0 and last_state == "unconfirmed". Valid publication adds
/// exactly one committed event; duplicate polls add zero events.
#[test]
fn staged_and_lost_publication_remain_unconfirmed_until_valid_publication() {
    let b = binding(DOC_A);
    let ctx = modeling_ctx(DOC_A, 'a', 0);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // Empty timeline starts read-only with zero events and no live authority.
    let empty = conv.receipt_timeline();
    assert_eq!(empty["schema"], SCHEMA);
    assert_eq!(empty["read_only"], true);
    assert_eq!(empty["committed_count"], 0);
    assert_eq!(empty["exported_count"], 0);
    assert_eq!(empty["unconfirmed_count"], 0);
    assert_eq!(empty["event_count"], 0);
    assert_eq!(empty["live_authority"], false);
    assert_eq!(empty["last_state"], Value::Null);

    // Stage a box in Review mode: intent only, never committed.
    let staged = conv
        .external_modeling(b.clone(), "box_1".into(), box_batch(), ctx.clone())
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    let after_stage = conv.receipt_timeline();
    assert_eq!(after_stage["committed_count"], 0);
    assert_eq!(after_stage["unconfirmed_count"], 0);
    assert_eq!(after_stage["live_authority"], true);
    assert_eq!(after_stage["last_state"], "staged");
    assert_eq!(after_stage["event_count"], 1);
    assert_eq!(after_stage["events"][0]["committed"], false);
    assert_eq!(after_stage["events"][0]["document_mutated"], false);

    // Approve: reviewed, still not committed.
    conv.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
        .unwrap();
    let after_approve = conv.receipt_timeline();
    assert_eq!(after_approve["committed_count"], 0);
    assert_eq!(after_approve["unconfirmed_count"], 0);
    assert_eq!(after_approve["live_authority"], true);
    assert_eq!(after_approve["last_state"], "reviewed");
    assert_eq!(after_approve["event_count"], 2);

    // Consume without publication reply (lost publisher reply):
    // MUST have committed_count == 0 and last_state == "unconfirmed".
    conv.consume_modeling(ticket.clone(), b.clone(), ctx.clone())
        .unwrap();
    let after_consume = conv.receipt_timeline();
    assert_eq!(after_consume["committed_count"], 0);
    assert_eq!(after_consume["unconfirmed_count"], 1);
    assert_eq!(after_consume["live_authority"], true);
    assert_eq!(after_consume["last_state"], "unconfirmed");
    assert_eq!(after_consume["event_count"], 3);
    assert_eq!(after_consume["events"][2]["transition"], "consumed");
    assert_eq!(after_consume["events"][2]["committed"], false);

    // Invalid publication reply is rejected and MUST keep the timeline unconfirmed.
    assert!(
        conv.modeling_publication(
            ticket.clone(),
            b.clone(),
            json!({"applied": false, "objects": []}),
            false,
        )
        .is_err()
    );
    let after_invalid_pub = conv.receipt_timeline();
    assert_eq!(after_invalid_pub["committed_count"], 0);
    assert_eq!(after_invalid_pub["unconfirmed_count"], 1);
    assert_eq!(after_invalid_pub["last_state"], "unconfirmed");
    assert_eq!(after_invalid_pub["event_count"], 3);

    // Duplicate polls add zero events.
    let _ = conv
        .external_modeling_result(b.clone(), "box_1".into())
        .unwrap();
    let _ = conv
        .external_modeling_result(b.clone(), "box_1".into())
        .unwrap();
    let poll_repeat = conv.receipt_timeline();
    assert_eq!(poll_repeat, after_invalid_pub);

    // Valid publication confirms commitment ONCE ONLY.
    conv.modeling_publication(ticket.clone(), b.clone(), box_receipt(UUID_1, 1), false)
        .unwrap();
    let after_pub = conv.receipt_timeline();
    assert_eq!(after_pub["committed_count"], 1);
    assert_eq!(after_pub["unconfirmed_count"], 0);
    assert_eq!(after_pub["live_authority"], false);
    assert_eq!(after_pub["last_state"], "publisher_confirmed");
    assert_eq!(after_pub["event_count"], 4);
    assert_eq!(after_pub["events"][3]["committed"], true);
    assert_eq!(after_pub["events"][3]["document_mutated"], true);
    assert_eq!(after_pub["events"][3]["object_ids"], json!([UUID_1]));
    assert_eq!(after_pub["events"][3]["undo_serial"], 1);

    // Replayed publication and duplicate polls add zero events.
    assert!(
        conv.modeling_publication(ticket.clone(), b.clone(), box_receipt(UUID_1, 1), false)
            .is_err()
    );
    let _ = conv.modeling_result(ticket.clone()).unwrap();
    let _ = conv.modeling_result(ticket).unwrap();
    let _ = conv
        .external_modeling_result(b.clone(), "box_1".into())
        .unwrap();
    let _ = conv.external_modeling_result(b, "box_1".into()).unwrap();
    assert_eq!(conv.receipt_timeline(), after_pub);
}

#[test]
fn export_outcomes_distinguish_declined_and_stale_from_exported_without_paths() {
    let b = binding(DOC_A);
    let ctx = modeling_ctx(DOC_A, 'a', 1);
    let mut conv = Conversation::new(1, b.clone()).unwrap();
    let req = ExportRequest {
        object_ids: vec![UUID_1.into()],
        format: Format::Step,
    };

    // Declined export is NOT exported and NOT committed.
    conv.external_export(b.clone(), "exp_declined".into(), req.clone(), ctx.clone())
        .unwrap();
    conv.begin_external_export(b.clone(), "exp_declined".into(), ctx.clone())
        .unwrap();
    conv.finish_external_export(
        b.clone(),
        "exp_declined".into(),
        ctx.clone(),
        ExportOutcome::Declined,
        0,
    )
    .unwrap();
    let tl1 = conv.receipt_timeline();
    assert_eq!(tl1["event_count"], 1);
    assert_eq!(tl1["committed_count"], 0);
    assert_eq!(tl1["exported_count"], 0);
    assert_eq!(tl1["last_state"], "refused");
    assert_eq!(tl1["events"][0]["exported"], false);
    assert_eq!(tl1["events"][0]["committed"], false);
    assert_eq!(tl1["events"][0]["document_mutated"], false);
    assert_eq!(tl1["events"][0]["code"], "declined");

    // Stale context export is NOT exported.
    conv.external_export(b.clone(), "exp_stale".into(), req.clone(), ctx.clone())
        .unwrap();
    let stale_ctx = modeling_ctx(DOC_A, 'b', 2);
    conv.begin_external_export(b.clone(), "exp_stale".into(), stale_ctx)
        .unwrap();
    let tl2 = conv.receipt_timeline();
    assert_eq!(tl2["event_count"], 2);
    assert_eq!(tl2["exported_count"], 0);
    assert_eq!(tl2["last_state"], "refused");
    assert_eq!(tl2["events"][1]["code"], "stale_context");

    // Successful export records exported=true, committed=false, document_mutated=false, no paths.
    conv.external_export(b.clone(), "exp_ok".into(), req, ctx.clone())
        .unwrap();
    conv.begin_external_export(b.clone(), "exp_ok".into(), ctx.clone())
        .unwrap();
    conv.finish_external_export(
        b.clone(),
        "exp_ok".into(),
        ctx,
        ExportOutcome::Exported,
        4096,
    )
    .unwrap();
    let tl3 = conv.receipt_timeline();
    assert_eq!(tl3["event_count"], 3);
    assert_eq!(tl3["committed_count"], 0);
    assert_eq!(tl3["exported_count"], 1);
    assert_eq!(tl3["last_state"], "exported");
    assert_eq!(tl3["events"][2]["exported"], true);
    assert_eq!(tl3["events"][2]["committed"], false);
    assert_eq!(tl3["events"][2]["document_mutated"], false);
    assert_eq!(tl3["events"][2]["export_format"], "step");
    assert_eq!(tl3["events"][2]["file_bytes"], 4096);

    // Polling export result twice adds zero events.
    let _ = conv
        .external_export_result(b.clone(), "exp_ok".into())
        .unwrap();
    let _ = conv.external_export_result(b, "exp_ok".into()).unwrap();
    assert_eq!(conv.receipt_timeline(), tl3);
}

#[test]
fn timeline_is_bounded_to_32_events_and_16kib_with_explicit_dropped_count() {
    let b = binding(DOC_A);
    let ctx = modeling_ctx(DOC_A, 'a', 0);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // 12 complete stage -> decide -> consume -> publish cycles = 48 events (> 32).
    for i in 0..12u64 {
        let req_id = format!("batch_{i:02}");
        let uuid = format!("00000000-0000-0000-0000-{:012x}", i + 1);
        let staged = conv
            .external_modeling(b.clone(), req_id, box_batch(), ctx.clone())
            .unwrap();
        let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
        conv.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
            .unwrap();
        conv.consume_modeling(ticket.clone(), b.clone(), ctx.clone())
            .unwrap();
        conv.modeling_publication(ticket, b.clone(), box_receipt(&uuid, i + 1), false)
            .unwrap();
    }

    let snap = conv.receipt_timeline();
    assert_eq!(snap["max_events"], MAX_EVENTS);
    assert_eq!(snap["max_bytes"], MAX_BYTES);
    assert_eq!(snap["event_count"], 32);
    assert_eq!(snap["dropped_count"], 16);
    assert_eq!(snap["committed_count"], 8);
    assert_eq!(snap["last_state"], "publisher_confirmed");
    let encoded = serde_json::to_vec(&snap).unwrap();
    assert!(encoded.len() <= MAX_BYTES);
}

#[test]
fn cancel_session_clear_and_resume_never_carry_or_reconstruct_live_authority() {
    let b_a = binding(DOC_A);
    let ctx_a = modeling_ctx(DOC_A, 'a', 0);
    let mut conv = Conversation::new(1, b_a.clone()).unwrap();

    // Commit box 1, then stage & consume box 2 without publishing (in-flight).
    let staged1 = conv
        .external_modeling(b_a.clone(), "commit_1".into(), box_batch(), ctx_a.clone())
        .unwrap();
    let t1: Ticket = serde_json::from_value(staged1["ticket"].clone()).unwrap();
    conv.decide_modeling(t1.clone(), b_a.clone(), ctx_a.clone(), true)
        .unwrap();
    conv.consume_modeling(t1.clone(), b_a.clone(), ctx_a.clone())
        .unwrap();
    conv.modeling_publication(t1, b_a.clone(), box_receipt(UUID_1, 1), false)
        .unwrap();

    // Also record a declined export.
    conv.external_export(
        b_a.clone(),
        "exp_1".into(),
        ExportRequest {
            object_ids: vec![UUID_1.into()],
            format: Format::ThreeDm,
        },
        ctx_a.clone(),
    )
    .unwrap();
    conv.begin_external_export(b_a.clone(), "exp_1".into(), ctx_a.clone())
        .unwrap();
    conv.finish_external_export(
        b_a.clone(),
        "exp_1".into(),
        ctx_a.clone(),
        ExportOutcome::Declined,
        0,
    )
    .unwrap();

    // Stage pending box 2 (not committed).
    let staged2 = conv
        .external_modeling(b_a.clone(), "pending_2".into(), box_batch(), ctx_a.clone())
        .unwrap();
    let t2: Ticket = serde_json::from_value(staged2["ticket"].clone()).unwrap();
    conv.decide_modeling(t2.clone(), b_a.clone(), ctx_a.clone(), true)
        .unwrap();
    conv.consume_modeling(t2.clone(), b_a.clone(), ctx_a.clone())
        .unwrap();

    // Export resume capsule while box 2 is pending (appears in unresolved_work, NOT receipts).
    let capsule = conv
        .export_resume_capsule(
            Some("a".repeat(64)),
            Some("Millimeters".into()),
            Some(1),
            vec!["follow up".into()],
        )
        .unwrap();
    assert!(!capsule.unresolved_work.is_empty());

    // Cancel removes all live authority and marks pending_2 cancelled.
    let cancel_out = conv.cancel();
    assert_eq!(cancel_out["status"], "cancelled");
    let after_cancel = conv.receipt_timeline();
    assert_eq!(after_cancel["live_authority"], false);
    assert_eq!(after_cancel["unconfirmed_count"], 0);
    assert_eq!(after_cancel["committed_count"], 1);
    assert_eq!(after_cancel["last_state"], "cancelled");
    // Spent/cancelled ticket can never publish after cancel.
    assert!(
        conv.modeling_publication(t2, b_a.clone(), box_receipt(UUID_2, 2), false)
            .is_err()
    );

    // Session clear (rebind) removes all live timeline state and authority.
    conv.rebind(binding(DOC_B)).unwrap();
    let after_clear = conv.receipt_timeline();
    assert_eq!(after_clear["event_count"], 0);
    assert_eq!(after_clear["committed_count"], 0);
    assert_eq!(after_clear["live_authority"], false);
    assert_eq!(after_clear["last_state"], Value::Null);

    // Resume from capsule shows historical sanitized receipts ONLY, never pending tickets.
    let current = ResumeDocumentState {
        document_context: DOC_A.into(),
        document_fingerprint: "a".repeat(64),
        units: "Millimeters".into(),
        undo_top_serial: Some(1),
        existing_object_ids: vec![UUID_1.into()],
        current_read_verified: true,
        existing_object_ids_complete: None,
    };
    conv.resume_from_capsule(b_a, capsule, current).unwrap();
    let after_resume = conv.receipt_timeline();
    assert_eq!(after_resume["live_authority"], false);
    assert_eq!(after_resume["unconfirmed_count"], 0);
    let events = after_resume["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e["historical"] == true));
    assert!(events.iter().all(|e| e["call_id"] != "pending_2"));
    assert_eq!(after_resume["committed_count"], 1);
    assert_eq!(after_resume["exported_count"], 0);
}

#[test]
fn stale_context_refusal_provider_route_and_ffi_boundary_enforce_strict_contract() {
    let b = binding(DOC_A);
    let ctx_r1 = modeling_ctx(DOC_A, 'a', 0);
    let ctx_r2 = modeling_ctx(DOC_A, 'b', 1);

    // 1. Catalog and MCP validation strictly accept empty {} and refuse extra fields.
    assert!(
        catalog::agent_definitions()
            .iter()
            .any(|t| t.name == "narwhal_receipt_timeline")
    );
    assert!(
        catalog::validate(&ToolCall {
            id: "rt_ok".into(),
            name: "narwhal_receipt_timeline".into(),
            arguments: Map::new(),
        })
        .is_ok()
    );
    let mut bad_args = Map::new();
    bad_args.insert("path".into(), json!("/etc/passwd"));
    assert_eq!(
        catalog::validate(&ToolCall {
            id: "rt_bad".into(),
            name: "narwhal_receipt_timeline".into(),
            arguments: bad_args.clone(),
        }),
        Err("invalid_receipt_timeline_arguments")
    );
    assert!(modeling::validate_mcp("narwhal.receipt_timeline", &Map::new()).is_ok());
    assert_eq!(
        modeling::validate_mcp("narwhal.receipt_timeline", &bad_args),
        Err("invalid_receipt_timeline_arguments")
    );

    // 2. Real accepted-call provider turn route (begin -> complete -> resolve_call -> results)
    //    plus stale-context refusal (R1 -> R2).
    let mut conv = Conversation::new(1, b.clone()).unwrap();
    let staged = conv
        .external_modeling(b.clone(), "stale_box".into(), box_batch(), ctx_r1)
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    assert_eq!(
        conv.decide_modeling(ticket, b.clone(), ctx_r2, true),
        Err("modeling_context_stale")
    );

    let ready = conv
        .begin(
            b.clone(),
            Some("Check receipt timeline".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let completed = conv.complete(
        tok.clone(),
        b.clone(),
        Some(raw_tool(
            "rt_call_1",
            "narwhal_receipt_timeline",
            &json!({}),
        )),
        None,
    );
    assert_eq!(completed["status"], "tool_calls");
    let resolved = conv.resolve_call(&tok, b.clone(), "rt_call_1").unwrap();
    assert_eq!(resolved["kind"], "result");
    let output = resolved["output"].clone();
    assert_eq!(output["schema"], SCHEMA);
    assert_eq!(output["committed_count"], 0);
    assert_eq!(output["last_state"], "refused");
    assert_eq!(output["events"][1]["code"], "modeling_context_stale");
    // Feed the read-only result back through Conversation::results (zero document Undo).
    let recorded = conv
        .results(
            tok,
            b.clone(),
            vec![ToolResult {
                call_id: "rt_call_1".into(),
                is_error: false,
                output,
            }],
        )
        .unwrap();
    assert_eq!(recorded["status"], "tool_results_recorded");

    // 3. Direct C ABI FFI boundary: unknown session fails, valid op succeeds, unknown field rejected.
    let missing = ffi_rpc(999_999, json!({"op": "receipt_timeline"}));
    assert_eq!(missing["status"], "failed");
    assert_eq!(missing["code"], "unknown_session");

    let created = ffi_rpc(0, json!({"op": "create", "binding": b}));
    assert_eq!(created["status"], "created");
    let handle = created["handle"].as_u64().unwrap();

    let bad_ffi = ffi_rpc(
        handle,
        json!({"op": "receipt_timeline", "secret": "do_not_allow"}),
    );
    assert_eq!(bad_ffi["status"], "failed");
    assert_eq!(bad_ffi["code"], "invalid_request");

    let ok_ffi = ffi_rpc(handle, json!({"op": "receipt_timeline"}));
    assert_eq!(ok_ffi["schema"], SCHEMA);
    assert_eq!(ok_ffi["read_only"], true);
    assert_eq!(ok_ffi["committed_count"], 0);
    assert_eq!(ok_ffi["live_authority"], false);
    let raw_text = serde_json::to_string(&ok_ffi).unwrap();
    assert!(!raw_text.contains("NARWHAL_TEST_CREDENTIAL"));
    assert!(!raw_text.contains("/etc/passwd"));

    let closed = ffi_rpc(handle, json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
}

/// Regression check: even after 20 completed 48-UUID exports, the bounded
/// timeline snapshot plus ToolResult framing stays strictly within
/// Conversation::results()'s 16,384-byte tool_result_budget and never
/// abandons the agent turn.
#[test]
fn large_48_uuid_exports_stay_within_tool_result_budget_through_provider_results() {
    let b = binding(DOC_A);
    let ctx = modeling_ctx(DOC_A, 'a', 1);
    let mut conv = Conversation::new(1, b.clone()).unwrap();
    let ids: Vec<String> = (1..=48)
        .map(|n| format!("00000000-0000-0000-0000-{n:012x}"))
        .collect();
    let req = ExportRequest {
        object_ids: ids,
        format: Format::Step,
    };
    for i in 0..20 {
        let req_id = format!("big_export_{i:02}");
        conv.external_export(b.clone(), req_id.clone(), req.clone(), ctx.clone())
            .unwrap();
        conv.begin_external_export(b.clone(), req_id.clone(), ctx.clone())
            .unwrap();
        conv.finish_external_export(
            b.clone(),
            req_id,
            ctx.clone(),
            ExportOutcome::Exported,
            2048,
        )
        .unwrap();
    }

    let ready = conv
        .begin(
            b.clone(),
            Some("Inspect full export timeline".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let completed = conv.complete(
        tok.clone(),
        b.clone(),
        Some(raw_tool(
            "rt_big_call",
            "narwhal_receipt_timeline",
            &json!({}),
        )),
        None,
    );
    assert_eq!(completed["status"], "tool_calls");
    let resolved = conv.resolve_call(&tok, b.clone(), "rt_big_call").unwrap();
    assert_eq!(resolved["kind"], "result");
    let output = resolved["output"].clone();
    assert!(output["dropped_count"].as_u64().unwrap() > 0);
    assert!(serde_json::to_vec(&output).unwrap().len() <= MAX_BYTES);
    let tool_results = vec![ToolResult {
        call_id: "rt_big_call".into(),
        is_error: false,
        output,
    }];
    assert!(serde_json::to_vec(&tool_results).unwrap().len() <= MAX_BYTES);
    let recorded = conv.results(tok, b, tool_results).unwrap();
    assert_eq!(recorded["status"], "tool_results_recorded");
}
