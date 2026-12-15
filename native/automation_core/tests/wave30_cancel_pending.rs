//! Wave 30 / Issue #642: explicit typed cancel for the calling MCP session's
//! pending modeling review by request ID with truthful outcomes.

use narwhal_automation::{
    catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling::{self, Batch, Context, Ticket},
    modeling_cancel::{self, CancelOutcome, MAX_REQUEST_ID_LEN, MCP_TOOL_NAME},
    narwhal_workflow_json,
    provider::Provider,
};
use serde_json::{Map, Value, json};

const FP_R1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const FP_R2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const OBJ_UUID: &str = "00000000-0000-0000-0000-000000000042";

fn binding(doc: &str, allow_reads: bool) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "mcp-local-reviewed".into(),
            endpoint: "http://localhost/v1".into(),
            credential_env: "NARWHAL_TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection: false,
        },
        document_context: doc.into(),
        allow_reads,
    }
}

fn context(doc: &str, fingerprint: &str, undo_top_serial: u64) -> Context {
    Context {
        document_session: doc.into(),
        fingerprint: fingerprint.into(),
        units: "mm".into(),
        tolerance: 0.01,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial,
    }
}

fn box_batch() -> Batch {
    serde_json::from_value(json!({
        "label": "Create 10x10x10 reference box",
        "steps": [
            {
                "id": "s1",
                "name": "Box1",
                "publish": true,
                "action": {
                    "op": "box",
                    "origin": [0.0, 0.0, 0.0],
                    "size": [10.0, 10.0, 10.0]
                }
            }
        ]
    }))
    .expect("valid box batch")
}

fn valid_box_receipt() -> Value {
    json!({
        "applied": true,
        "undo_serial": 101,
        "objects": [
            {
                "step": "s1",
                "object_id": OBJ_UUID,
                "valid": true,
                "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]],
                "solid": true,
                "airtight": true,
                "volume": 1000.0
            }
        ]
    })
}

fn abi_exchange(handle: u64, request: &Value) -> Value {
    let input = serde_json::to_vec(request).expect("serialize request");
    let mut output = vec![0u8; 524_288];
    let written = unsafe {
        narwhal_workflow_json(
            handle,
            input.as_ptr(),
            input.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(written > 0, "narwhal_workflow_json failed with {written}");
    serde_json::from_slice(&output[..written as usize]).expect("valid response json")
}

#[test]
fn cancel_awaiting_review_blocks_approve_consume_publish_and_is_idempotent() {
    let b = binding("doc-cancel-1", true);
    let ctx = context("doc-cancel-1", FP_R1, 10);
    let mut conv = Conversation::new(1, b.clone()).expect("create conversation");

    let staged = conv
        .external_modeling(b.clone(), "req-cancel-1".into(), box_batch(), ctx.clone())
        .expect("stage pending review");
    assert_eq!(staged["status"], "modeling_review_required");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).expect("ticket");
    assert_eq!(ticket.call_id, "req-cancel-1");

    // Cancel before approve/consume.
    let first = conv
        .cancel_external_modeling(b.clone(), "req-cancel-1".into())
        .expect("cancel pending review");
    assert_eq!(first["status"], "cancelled");
    assert_eq!(first["code"], "modeling_cancelled");
    assert_eq!(first["request_id"], "req-cancel-1");
    assert_eq!(first["cancelled"], true);
    assert_eq!(first["already_cancelled"], false);
    assert_eq!(first["applied"], false);
    assert_eq!(first["poll_tool"], "narwhal.model_result");
    assert_eq!(first["physical_interruption"], false);
    assert_eq!(first["rollback_claimed"], false);
    let timeline = conv.receipt_timeline();
    assert_eq!(timeline["last_state"], "refused");
    let event = timeline["events"].as_array().unwrap().last().unwrap();
    assert_eq!(event["code"], "modeling_cancelled");
    assert_eq!(event["document_mutated"], false);
    assert_eq!(event["undo_performed"], false);

    // Approve with old ticket MUST fail with named cancelled refusal; no geometry, no Undo.
    assert_eq!(
        conv.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true),
        Err("modeling_ticket_cancelled")
    );
    // Reject with old ticket MUST also fail with named cancelled refusal.
    assert_eq!(
        conv.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), false),
        Err("modeling_ticket_cancelled")
    );
    // Consume with old ticket MUST fail with named cancelled refusal.
    assert_eq!(
        conv.consume_modeling(ticket.clone(), b.clone(), ctx.clone()),
        Err("modeling_ticket_cancelled")
    );
    // Publication with old ticket MUST fail as spent.
    assert_eq!(
        conv.modeling_publication(ticket.clone(), b.clone(), valid_box_receipt(), false),
        Err("modeling_publication_spent")
    );

    // Repeated cancel is idempotent outcome, not a new ticket.
    let second = conv
        .cancel_external_modeling(b.clone(), "req-cancel-1".into())
        .expect("repeated cancel is idempotent");
    assert_eq!(second["status"], "cancelled");
    assert_eq!(second["code"], "modeling_cancelled");
    assert_eq!(second["request_id"], "req-cancel-1");
    assert_eq!(second["cancelled"], true);
    assert_eq!(second["already_cancelled"], true);
    assert_eq!(second["applied"], false);

    // Polling model_result returns the canonical cancelled error with applied:false.
    let polled = conv
        .external_modeling_result(b.clone(), "req-cancel-1".into())
        .expect("poll cancelled result");
    assert_eq!(polled["status"], "finished");
    assert_eq!(polled["result"]["call_id"], "req-cancel-1");
    assert_eq!(polled["result"]["is_error"], true);
    assert_eq!(polled["result"]["output"]["code"], "modeling_cancelled");
    assert_eq!(polled["result"]["output"]["applied"], false);
    assert_eq!(polled["result"]["output"]["cancelled"], true);

    // Replaying the cancelled request_id is refused; a fresh request_id is unblocked.
    assert_eq!(
        conv.external_modeling(b.clone(), "req-cancel-1".into(), box_batch(), ctx.clone()),
        Err("modeling_call_replayed")
    );
    let next = conv
        .external_modeling(b.clone(), "req-fresh-2".into(), box_batch(), ctx)
        .expect("session unblocked for fresh request_id");
    assert_eq!(next["status"], "modeling_review_required");
    let next_ticket: Ticket = serde_json::from_value(next["ticket"].clone()).expect("next ticket");
    assert_eq!(next_ticket.serial, ticket.serial + 1);
}

#[test]
fn cancel_after_approve_but_before_consume_still_prevents_publication() {
    let b = binding("doc-pre-consume", true);
    let ctx = context("doc-pre-consume", FP_R1, 1);
    let mut conv = Conversation::new(2, b.clone()).expect("create conversation");

    let staged = conv
        .external_modeling(b.clone(), "req-approved".into(), box_batch(), ctx.clone())
        .expect("stage");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).expect("ticket");

    assert_eq!(
        conv.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
            .expect("approve")["status"],
        "modeling_approved"
    );

    // Cancel before consume MUST still prevent publication.
    let cancelled = conv
        .cancel_external_modeling(b.clone(), "req-approved".into())
        .expect("cancel before consume");
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["already_cancelled"], false);
    assert_eq!(cancelled["applied"], false);

    assert_eq!(
        conv.consume_modeling(ticket.clone(), b.clone(), ctx),
        Err("modeling_ticket_cancelled")
    );
    assert_eq!(
        conv.modeling_publication(ticket, b, valid_box_receipt(), false),
        Err("modeling_publication_spent")
    );
}

#[test]
fn cancel_after_consume_reports_too_late_and_preserves_partial_failure_rollback() {
    // Case A: consumed -> cancel reports too_late/poll_result -> publication succeeds truthfully.
    let b = binding("doc-consumed", true);
    let ctx = context("doc-consumed", FP_R1, 5);
    let mut conv = Conversation::new(3, b.clone()).expect("create conversation");

    let staged = conv
        .external_modeling(b.clone(), "req-consumed".into(), box_batch(), ctx.clone())
        .expect("stage");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).expect("ticket");
    conv.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
        .expect("approve");
    conv.consume_modeling(ticket.clone(), b.clone(), ctx.clone())
        .expect("consume");

    let late = conv
        .cancel_external_modeling(b.clone(), "req-consumed".into())
        .expect("too_late outcome");
    assert_eq!(late["status"], "too_late");
    assert_eq!(late["code"], "modeling_already_consumed");
    assert_eq!(late["cancelled"], false);
    assert_eq!(late["applied"], Value::Null);
    assert_eq!(late["action"], "poll_result");
    assert_eq!(late["poll_tool"], "narwhal.model_result");
    assert_eq!(late["physical_interruption"], false);
    assert_eq!(late["rollback_claimed"], false);

    // Publisher can still record the real host publication outcome.
    assert_eq!(
        conv.modeling_publication(ticket, b.clone(), valid_box_receipt(), false)
            .expect("record publication")["status"],
        "modeling_recorded"
    );
    let after_pub = conv
        .cancel_external_modeling(b.clone(), "req-consumed".into())
        .expect("too_late finished outcome");
    assert_eq!(after_pub["status"], "too_late");
    assert_eq!(after_pub["code"], "modeling_already_finished");
    assert_eq!(after_pub["cancelled"], false);
    assert_eq!(after_pub["applied"], true);
    assert_eq!(after_pub["action"], "poll_result");
    assert_eq!(after_pub["rollback_claimed"], false);

    // Case B: partial host publication failure remains a failure rolled back by publisher,
    // never described as cancelled successfully.
    let staged_fail = conv
        .external_modeling(
            b.clone(),
            "req-partial-fail".into(),
            box_batch(),
            ctx.clone(),
        )
        .expect("stage partial fail");
    let fail_ticket: Ticket =
        serde_json::from_value(staged_fail["ticket"].clone()).expect("fail ticket");
    conv.decide_modeling(fail_ticket.clone(), b.clone(), ctx.clone(), true)
        .expect("approve fail");
    conv.consume_modeling(fail_ticket.clone(), b.clone(), ctx)
        .expect("consume fail");

    let late_fail = conv
        .cancel_external_modeling(b.clone(), "req-partial-fail".into())
        .expect("too_late before partial failure receipt");
    assert_eq!(late_fail["status"], "too_late");
    assert_eq!(late_fail["cancelled"], false);
    assert_eq!(late_fail["rollback_claimed"], false);

    let partial_failure_output = json!({
        "code": "modeling_partial_publication_failed",
        "applied": false,
        "rolled_back": true,
        "failed_step": "s1"
    });
    conv.modeling_publication(fail_ticket, b.clone(), partial_failure_output.clone(), true)
        .expect("record partial failure");

    let cancel_after_failure = conv
        .cancel_external_modeling(b.clone(), "req-partial-fail".into())
        .expect("too_late after failure");
    assert_eq!(cancel_after_failure["status"], "too_late");
    assert_eq!(cancel_after_failure["code"], "modeling_already_finished");
    assert_eq!(cancel_after_failure["cancelled"], false);
    assert_eq!(cancel_after_failure["applied"], false);
    assert_eq!(
        cancel_after_failure["result_code"],
        "modeling_partial_publication_failed"
    );
    assert_eq!(cancel_after_failure["action"], "poll_result");
    assert_eq!(cancel_after_failure["rollback_claimed"], false);

    let polled = conv
        .external_modeling_result(b.clone(), "req-partial-fail".into())
        .expect("poll partial failure");
    assert_eq!(polled["status"], "finished");
    assert_eq!(polled["result"]["is_error"], true);
    // The raw publisher spelling is projected into the strict canonical receipt.
    assert_eq!(
        polled["result"]["output"],
        json!({
            "code": "modeling_partial_publication_failed",
            "applied": false, "failed_step": "s1", "phase": "publishing",
            "rollback_confirmed": true, "rollback_state": "rollback_confirmed", "retry_safe": false,
            "step_report": {
                "failed_step": "s1", "phase": "publishing", "rollback_state": "rollback_confirmed",
                "untouched_descendants": [], "not_executed_steps": [],
                "steps": [{"step_id": "s1", "name": "Box1", "publish": true,
                           "status": "failed", "blocked_by": null, "direct_dependencies": []}]
            }
        })
    );

    // Case C: finished error receipt with unknown applied status (applied: null)
    // must preserve applied: null rather than fabricating applied: false.
    let ctx_c = context("doc-consumed", FP_R1, 5);
    let staged_unknown = conv
        .external_modeling(
            b.clone(),
            "req-unknown-applied".into(),
            box_batch(),
            ctx_c.clone(),
        )
        .expect("stage unknown applied");
    let unknown_ticket: Ticket =
        serde_json::from_value(staged_unknown["ticket"].clone()).expect("unknown ticket");
    conv.decide_modeling(unknown_ticket.clone(), b.clone(), ctx_c.clone(), true)
        .expect("approve unknown");
    conv.consume_modeling(unknown_ticket.clone(), b.clone(), ctx_c)
        .expect("consume unknown");
    conv.modeling_publication(
        unknown_ticket,
        b.clone(),
        json!({"code": "modeling_rollback_unconfirmed", "applied": Value::Null}),
        true,
    )
    .expect("record unknown applied failure");
    let cancel_unknown = conv
        .cancel_external_modeling(b, "req-unknown-applied".into())
        .expect("too_late unknown applied");
    assert_eq!(cancel_unknown["status"], "too_late");
    assert_eq!(cancel_unknown["code"], "modeling_already_finished");
    assert_eq!(cancel_unknown["applied"], Value::Null);
    assert_eq!(
        cancel_unknown["result_code"],
        "modeling_rollback_unconfirmed"
    );
    assert_eq!(cancel_unknown["cancelled"], false);
    assert_eq!(cancel_unknown["rollback_claimed"], false);
}

#[test]
fn session_isolation_and_wrong_owner_or_binding_refuse() {
    let b1 = binding("doc-shared", true);
    let b2 = binding("doc-shared", true);
    let ctx = context("doc-shared", FP_R1, 7);

    let mut s1 = Conversation::new(10, b1.clone()).expect("session 1");
    let mut s2 = Conversation::new(20, b2.clone()).expect("session 2");

    s1.external_modeling(b1.clone(), "r1".into(), box_batch(), ctx.clone())
        .expect("s1 stage r1");
    let s2_staged = s2
        .external_modeling(b2.clone(), "r2".into(), box_batch(), ctx.clone())
        .expect("s2 stage r2");
    let t2: Ticket = serde_json::from_value(s2_staged["ticket"].clone()).expect("t2");

    // Cross-session cancellation refuses and leaves other session untouched.
    assert_eq!(
        s1.cancel_external_modeling(b1.clone(), "r2".into()),
        Err("unknown_modeling_ticket")
    );
    assert_eq!(
        s2.cancel_external_modeling(b2.clone(), "r1".into()),
        Err("unknown_modeling_ticket")
    );

    // Wrong binding / read consent refuses and leaves pending review intact.
    assert_eq!(
        s1.cancel_external_modeling(binding("doc-other", true), "r1".into()),
        Err("modeling_context_stale")
    );
    assert_eq!(
        s1.cancel_external_modeling(binding("doc-shared", false), "r1".into()),
        Err("modeling_context_stale")
    );

    // Direct Gate owner-token enforcement refuses wrong conversation or generation.
    let mut gate = modeling::Gate::default();
    gate.stage(
        Token {
            conversation: 10,
            generation: 1,
            request: 1,
        },
        "r-owner".into(),
        box_batch(),
        ctx.clone(),
    )
    .expect("stage direct gate");
    assert_eq!(
        gate.cancel_pending(20, 1, "r-owner"),
        Err("stale_modeling_ticket")
    );
    assert_eq!(
        gate.cancel_pending(10, 2, "r-owner"),
        Err("stale_modeling_ticket")
    );
    assert_eq!(
        gate.cancel_pending(10, 1, "r-owner"),
        Ok(CancelOutcome::Cancelled {
            request_id: "r-owner".into(),
            already_cancelled: false,
        })
    );

    // Cancelling r1 in S1 does not affect r2 in S2; S2 can still approve, consume, publish.
    assert_eq!(
        s1.cancel_external_modeling(b1, "r1".into())
            .expect("cancel s1 r1")["status"],
        "cancelled"
    );
    s2.decide_modeling(t2.clone(), b2.clone(), ctx.clone(), true)
        .expect("s2 approve r2");
    s2.consume_modeling(t2.clone(), b2.clone(), ctx)
        .expect("s2 consume r2");
    s2.modeling_publication(t2, b2, valid_box_receipt(), false)
        .expect("s2 publish r2");
}

#[test]
fn stale_document_and_replaced_session_never_fabricate_cancellation() {
    let b = binding("doc-stale", true);
    let ctx_r1 = context("doc-stale", FP_R1, 2);
    let ctx_r2 = context("doc-stale", FP_R2, 3);
    let mut conv = Conversation::new(30, b.clone()).expect("create conversation");

    let staged = conv
        .external_modeling(b.clone(), "req-stale".into(), box_batch(), ctx_r1)
        .expect("stage at R1");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).expect("ticket");

    // Approving at R2 refuses stale and finishes the record as modeling_context_stale.
    assert_eq!(
        conv.decide_modeling(ticket, b.clone(), ctx_r2, true),
        Err("modeling_context_stale")
    );
    let late = conv
        .cancel_external_modeling(b.clone(), "req-stale".into())
        .expect("cancel after stale refusal");
    assert_eq!(late["status"], "too_late");
    assert_eq!(late["code"], "modeling_already_finished");
    assert_eq!(late["result_code"], "modeling_context_stale");
    assert_eq!(late["cancelled"], false);
    assert_eq!(late["applied"], false);

    // Whole-conversation cancel/reset increments generation and clears records.
    let staged2 = conv
        .external_modeling(
            b.clone(),
            "req-before-reset".into(),
            box_batch(),
            context("doc-stale", FP_R2, 3),
        )
        .expect("stage before reset");
    let old_ticket: Ticket = serde_json::from_value(staged2["ticket"].clone()).expect("old ticket");
    let _ = conv.cancel();

    assert_eq!(
        conv.cancel_external_modeling(b.clone(), "req-before-reset".into()),
        Err("unknown_modeling_ticket")
    );
    assert_eq!(
        conv.decide_modeling(old_ticket, b, context("doc-stale", FP_R2, 3), true),
        Err("stale_modeling_ticket")
    );
}

#[test]
fn schema_validation_metadata_refusal_and_c_abi_dispatch_work_end_to_end() {
    // Schema matches between catalog and modeling MCP dispatch.
    let schema = modeling::mcp_schema(MCP_TOOL_NAME);
    assert_eq!(schema, catalog::modeling_cancel_schema());
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], json!(["request_id"]));
    assert_eq!(schema["properties"]["request_id"]["minLength"], 1);
    assert_eq!(
        schema["properties"]["request_id"]["maxLength"],
        MAX_REQUEST_ID_LEN
    );

    // Metadata-only reader refuses modeling cancel by name.
    let valid_map: Map<String, Value> =
        serde_json::from_value(json!({"request_id": "req-abi-1"})).expect("map");
    assert_eq!(
        catalog::validate_read(MCP_TOOL_NAME, &valid_map),
        Err("tool_not_allowed")
    );
    assert_eq!(modeling::validate_mcp(MCP_TOOL_NAME, &valid_map), Ok(()));

    // Strict invalid/unknown fields and size limits fail validation.
    let overlong = "x".repeat(MAX_REQUEST_ID_LEN + 1);
    for bad in [
        json!({}),
        json!({"request_id": ""}),
        json!({"request_id": overlong}),
        json!({"request_id": "bad/id"}),
        json!({"request_id": "req-1", "force": true}),
        json!({"request_id": "req-1", "rollback": true}),
    ] {
        let map: Map<String, Value> = serde_json::from_value(bad).expect("bad map");
        assert_eq!(
            modeling::validate_mcp(MCP_TOOL_NAME, &map),
            Err("invalid_arguments")
        );
    }

    // End-to-end through narwhal_workflow_json C ABI boundary.
    let b = binding("doc-abi", true);
    let ctx = context("doc-abi", FP_R1, 11);

    let v_ok = abi_exchange(
        0,
        &json!({
            "op": "validate_modeling_mcp",
            "name": MCP_TOOL_NAME,
            "arguments": {"request_id": "req-abi-1"}
        }),
    );
    assert_eq!(v_ok["status"], "valid_modeling_mcp");

    let v_bad = abi_exchange(
        0,
        &json!({
            "op": "validate_modeling_mcp",
            "name": MCP_TOOL_NAME,
            "arguments": {"request_id": "req-abi-1", "extra": 1}
        }),
    );
    assert_eq!(v_bad["status"], "failed");
    assert_eq!(v_bad["code"], "invalid_arguments");

    let created = abi_exchange(0, &json!({"op": "create", "binding": b}));
    assert_eq!(created["status"], "created");
    let handle = created["handle"].as_u64().expect("session handle");

    let staged = abi_exchange(
        handle,
        &json!({
            "op": "external_modeling",
            "binding": b,
            "request_id": "req-abi-1",
            "batch": box_batch(),
            "context": ctx
        }),
    );
    assert_eq!(staged["status"], "modeling_review_required");
    let ticket = staged["ticket"].clone();

    let cancelled = abi_exchange(
        handle,
        &json!({
            "op": "cancel_external_modeling",
            "binding": b,
            "request_id": "req-abi-1"
        }),
    );
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["code"], "modeling_cancelled");
    assert_eq!(cancelled["cancelled"], true);
    assert_eq!(cancelled["already_cancelled"], false);
    assert_eq!(cancelled["applied"], false);

    // Attempt approve through ABI -> refused with modeling_ticket_cancelled.
    let approve = abi_exchange(
        handle,
        &json!({
            "op": "decide_modeling",
            "ticket": ticket,
            "binding": b,
            "current": ctx,
            "allow": true
        }),
    );
    assert_eq!(approve["status"], "failed");
    assert_eq!(approve["code"], "modeling_ticket_cancelled");

    // Cleanup session.
    let closed = abi_exchange(handle, &json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
}

#[test]
fn invalid_request_id_refuses_in_conversation_without_side_effects() {
    let b = binding("doc-bad-id", true);
    let mut conv = Conversation::new(40, b.clone()).expect("create conversation");
    assert_eq!(
        conv.cancel_external_modeling(b.clone(), "".into()),
        Err("invalid_modeling_request_id")
    );
    assert_eq!(
        conv.cancel_external_modeling(b.clone(), "bad/id".into()),
        Err("invalid_modeling_request_id")
    );
    assert_eq!(
        conv.cancel_external_modeling(b, "x".repeat(MAX_REQUEST_ID_LEN + 1)),
        Err("invalid_modeling_request_id")
    );
    assert_eq!(modeling_cancel::validate_request_id("ok_id-99"), Ok(()));
}
