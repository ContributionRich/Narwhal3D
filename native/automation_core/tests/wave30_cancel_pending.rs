//! Wave 30 -- MCP cancellation of a pending modeling review by request id.
//!
//! Acceptance under test (independent literal expectations, public API only):
//! - cancelling an awaiting review, then approving/consuming with the old
//!   ticket, is refused by name (`modeling_ticket_cancelled`); nothing is
//!   published and the canonical result is the cancelled error, never a
//!   success and never geometry;
//! - a repeated cancel is the same idempotent outcome, not a new ticket;
//! - a wrong session/generation/request cannot cancel another reader's
//!   ticket, and the ticket survives those refusals untouched;
//! - cancelling after consumption answers `too_late` with a
//!   `narwhal.model_result` poll pointer, claims neither rollback nor a
//!   cancellation, and a partial host publication failure recorded by the
//!   existing publisher remains that failure;
//! - `narwhal.model_cancel` MCP arguments are strict (one bounded
//!   `request_id`, unknown fields refused).

use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::modeling::{Batch, Context, Gate, Mode, Ticket};
use narwhal_automation::modeling_cancel;
use narwhal_automation::provider::Provider;
use serde_json::{Map, Value, json};

const UUID: &str = "00000000-0000-0000-0000-000000000001";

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

fn box_batch() -> Batch {
    serde_json::from_value(json!({"label": "part", "steps": [
        {"id": "part", "name": "Part", "publish": true, "replace": null,
         "action": {"op": "box", "origin": [10, 20, 0], "size": [4, 8, 12]}}]}))
    .unwrap()
}

/// Host receipt for `box_batch()`: exact bounds/volume, undo serial 7.
fn box_output() -> Value {
    json!({"applied": true, "undo_serial": 7, "objects": [
        {"step": "part", "object_id": UUID, "valid": true, "solid": true, "airtight": true,
         "volume": 384.0, "bounds": [[10, 20, 0], [14, 28, 12]]}]})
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

fn binding() -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::Openai,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: false,
        },
        document_context: "doc".into(),
        allow_reads: true,
    }
}

#[test]
fn cancel_awaiting_review_blocks_approval_consume_and_publication() {
    // Gate boundary.
    let mut gate = Gate::default();
    let staged = gate
        .stage(owner(), "req-cancel".into(), box_batch(), context())
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let t = ticket(&staged);

    let out = gate.cancel_pending(&owner(), "req-cancel").unwrap();
    assert_eq!(out["status"], "modeling_cancelled");
    assert_eq!(out["code"], "modeling_cancelled");
    assert_eq!(out["request_id"], "req-cancel");
    assert_eq!(out["applied"], false);
    assert_eq!(out["cancelled"], true);
    assert_eq!(out["already_cancelled"], false);

    // Approve/consume with the old ticket: named spent/cancelled refusal.
    assert_eq!(
        gate.decide(&t, &context(), true).unwrap_err(),
        "modeling_ticket_cancelled"
    );
    assert_eq!(
        gate.consume(&t, &context()).unwrap_err(),
        "modeling_ticket_cancelled"
    );
    assert_eq!(
        gate.publication(&t, box_output(), false).unwrap_err(),
        "modeling_publication_spent"
    );
    // Polling reports the canonical cancelled error, never a success.
    let result = gate.result(&t).unwrap();
    assert!(result.is_error);
    assert_eq!(result.output["code"], "modeling_cancelled");
    assert_eq!(result.output["applied"], false);
    assert_eq!(gate.lookup("req-cancel").unwrap()["status"], "finished");
    assert_eq!(gate.evidence()["applied_batches"], 0);
    assert_eq!(gate.evidence()["last_applied"], false);

    // External MCP lifecycle boundary (Conversation).
    let binding = binding();
    let mut conv = Conversation::new(1, binding.clone()).unwrap();
    let staged = conv
        .external_modeling(binding.clone(), "req-ext".into(), box_batch(), context())
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let t = ticket(&staged);
    let out = conv
        .external_modeling_cancel(binding.clone(), "req-ext".into())
        .unwrap();
    assert_eq!(out["status"], "modeling_cancelled");
    assert_eq!(out["applied"], false);
    assert_eq!(
        conv.decide_modeling(t.clone(), binding.clone(), context(), true)
            .unwrap_err(),
        "modeling_ticket_cancelled"
    );
    assert_eq!(
        conv.consume_modeling(t, binding.clone(), context())
            .unwrap_err(),
        "modeling_ticket_cancelled"
    );
    let polled = conv
        .external_modeling_result(binding.clone(), "req-ext".into())
        .unwrap();
    assert_eq!(polled["status"], "finished");
    assert_eq!(polled["result"]["is_error"], true);
    assert_eq!(polled["result"]["output"]["code"], "modeling_cancelled");
    assert_eq!(polled["result"]["output"]["applied"], false);
    assert_eq!(
        conv.public_state()["cad_state"]["modeling"]["applied_batches"],
        0
    );
}

#[test]
fn repeated_cancel_is_idempotent_and_creates_no_new_ticket() {
    let mut gate = Gate::default();
    let staged = gate
        .stage(owner(), "req-twice".into(), box_batch(), context())
        .unwrap();
    let t = ticket(&staged);
    gate.cancel_pending(&owner(), "req-twice").unwrap();
    let again = gate.cancel_pending(&owner(), "req-twice").unwrap();
    assert_eq!(again["status"], "modeling_cancelled");
    assert_eq!(again["code"], "modeling_cancelled");
    assert_eq!(again["request_id"], "req-twice");
    assert_eq!(again["already_cancelled"], true);
    assert_eq!(again["applied"], false);
    // Same ticket, same canonical result: no new serial was issued.
    let result = gate.result(&t).unwrap();
    assert_eq!(result.call_id, "req-twice");
    assert_eq!(result.output["code"], "modeling_cancelled");
    // The ticket remains spent for the original holder too.
    assert_eq!(
        gate.decide(&t, &context(), true).unwrap_err(),
        "modeling_ticket_cancelled"
    );
    // A cancelled ticket is terminal, so a fresh request id may stage.
    let next = gate
        .stage(owner(), "req-next".into(), box_batch(), context())
        .unwrap();
    assert_eq!(next["status"], "modeling_review_required");
    assert_ne!(ticket(&next).serial, t.serial);

    // The cancelled request id itself can never be replayed.
    let binding = binding();
    let mut conv = Conversation::new(1, binding.clone()).unwrap();
    conv.external_modeling(binding.clone(), "req-once".into(), box_batch(), context())
        .unwrap();
    conv.external_modeling_cancel(binding.clone(), "req-once".into())
        .unwrap();
    assert_eq!(
        conv.external_modeling(binding.clone(), "req-once".into(), box_batch(), context())
            .unwrap_err(),
        "modeling_call_replayed"
    );
    let fresh = conv
        .external_modeling(binding.clone(), "req-fresh".into(), box_batch(), context())
        .unwrap();
    assert_eq!(fresh["status"], "modeling_review_required");
}

#[test]
fn wrong_session_generation_or_request_cannot_cancel() {
    let mut gate = Gate::default();
    let staged = gate
        .stage(owner(), "req-owner".into(), box_batch(), context())
        .unwrap();
    let t = ticket(&staged);
    // Another conversation, and the same conversation at a later
    // generation, are both foreign to this ticket.
    assert_eq!(
        gate.cancel_pending(
            &Token {
                conversation: 2,
                ..owner()
            },
            "req-owner"
        )
        .unwrap_err(),
        "stale_modeling_ticket"
    );
    assert_eq!(
        gate.cancel_pending(
            &Token {
                generation: 2,
                ..owner()
            },
            "req-owner"
        )
        .unwrap_err(),
        "stale_modeling_ticket"
    );
    assert_eq!(
        gate.cancel_pending(&owner(), "req-other").unwrap_err(),
        "unknown_modeling_ticket"
    );
    // None of the refusals touched the ticket: it still approves/consumes.
    gate.decide(&t, &context(), true).unwrap();
    gate.consume(&t, &context()).unwrap();

    // External lifecycle: a second MCP session has its own (empty) gate, and
    // a foreign binding is refused before the ticket is even looked up.
    let binding = binding();
    let mut conv = Conversation::new(1, binding.clone()).unwrap();
    conv.external_modeling(binding.clone(), "req-mine".into(), box_batch(), context())
        .unwrap();
    let mut other_session = Conversation::new(2, binding.clone()).unwrap();
    assert_eq!(
        other_session
            .external_modeling_cancel(binding.clone(), "req-mine".into())
            .unwrap_err(),
        "unknown_modeling_ticket"
    );
    let mut foreign = binding.clone();
    foreign.document_context = "other-doc".into();
    assert_eq!(
        conv.external_modeling_cancel(foreign, "req-mine".into())
            .unwrap_err(),
        "modeling_context_stale"
    );
    // Still pending and cancellable by its owner afterwards.
    let out = conv
        .external_modeling_cancel(binding.clone(), "req-mine".into())
        .unwrap();
    assert_eq!(out["status"], "modeling_cancelled");
}

#[test]
fn cancel_after_consume_is_too_late_and_publication_failure_stays_failure() {
    let mut gate = Gate::default();
    let staged = gate
        .stage(owner(), "req-late".into(), box_batch(), context())
        .unwrap();
    let t = ticket(&staged);
    gate.decide(&t, &context(), true).unwrap();
    gate.consume(&t, &context()).unwrap();

    let out = gate.cancel_pending(&owner(), "req-late").unwrap();
    assert_eq!(out["status"], "too_late");
    assert_eq!(out["code"], "modeling_cancel_too_late");
    assert_eq!(out["request_id"], "req-late");
    assert_eq!(out["cancelled"], false);
    assert_eq!(out["poll_tool"], "narwhal.model_result");
    assert!(out["applied"].is_null());

    // The existing publisher answers a partial-publication failure as an
    // error receipt; that failure is canonical, not a cancellation.
    gate.publication(
        &t,
        json!({"code": "modeling_preparation_failed", "applied": false, "rollback_confirmed": true}),
        true,
    )
    .unwrap();
    let result = gate.result(&t).unwrap();
    assert!(result.is_error);
    assert_eq!(result.output["code"], "modeling_preparation_failed");
    assert_eq!(result.output["applied"], false);
    assert_eq!(result.output["rollback_confirmed"], true);

    // A late cancel after finishing still refuses to relabel the outcome.
    let late = gate.cancel_pending(&owner(), "req-late").unwrap();
    assert_eq!(late["status"], "too_late");
    assert_eq!(
        gate.result(&t).unwrap().output["code"],
        "modeling_preparation_failed"
    );
    assert_eq!(
        gate.publication(&t, box_output(), false).unwrap_err(),
        "modeling_publication_spent"
    );
}

#[test]
fn cancel_after_successful_publication_leaves_result_unchanged() {
    let mut gate = Gate::default();
    let staged = gate
        .stage(owner(), "req-done".into(), box_batch(), context())
        .unwrap();
    let t = ticket(&staged);
    gate.decide(&t, &context(), true).unwrap();
    gate.consume(&t, &context()).unwrap();
    gate.publication(&t, box_output(), false).unwrap();
    let before = gate.result(&t).unwrap();
    assert!(!before.is_error);
    assert_eq!(before.output["applied"], true);

    let out = gate.cancel_pending(&owner(), "req-done").unwrap();
    assert_eq!(out["status"], "too_late");
    assert_eq!(out["poll_tool"], "narwhal.model_result");
    let after = gate.result(&t).unwrap();
    assert_eq!(after.output, before.output);
    assert_eq!(after.is_error, before.is_error);
}

#[test]
fn cancel_approved_but_unconsumed_build_ticket_prevents_consume() {
    let mut gate = Gate::default();
    gate.set_mode(Mode::Build).unwrap();
    let staged = gate
        .stage(owner(), "req-build".into(), box_batch(), context())
        .unwrap();
    assert_eq!(staged["status"], "modeling_approved");
    let t = ticket(&staged);
    let out = gate.cancel_pending(&owner(), "req-build").unwrap();
    assert_eq!(out["status"], "modeling_cancelled");
    assert_eq!(out["applied"], false);
    assert_eq!(
        gate.consume(&t, &context()).unwrap_err(),
        "modeling_ticket_cancelled"
    );
    assert_eq!(
        gate.result(&t).unwrap().output["code"],
        "modeling_cancelled"
    );
}

#[test]
fn model_cancel_mcp_schema_and_arguments_are_strict() {
    let schema = narwhal_automation::modeling::mcp_schema("narwhal.model_cancel");
    assert_eq!(schema, modeling_cancel::mcp_schema());
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["required"], json!(["request_id"]));
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["properties"]["request_id"]["type"], "string");
    assert_eq!(schema["properties"]["request_id"]["maxLength"], 96);

    let valid: Map<String, Value> = serde_json::from_value(json!({"request_id": "req-1"})).unwrap();
    assert!(modeling_cancel::validate_mcp(&valid).is_ok());
    assert!(narwhal_automation::modeling::validate_mcp("narwhal.model_cancel", &valid).is_ok());

    for bad in [
        json!({}),
        json!({"request_id": ""}),
        json!({"request_id": "a".repeat(97)}),
        json!({"request_id": "has/slash"}),
        json!({"request_id": "has.dot"}),
        json!({"request_id": "has space"}),
        json!({"request_id": 7}),
        json!({"request_id": null}),
        json!({"request_id": "req-1", "mode": "build"}),
        json!({"request_id": "req-1", "force": true}),
        // A cancel must name the original request; a batch is not a cancel.
        json!({"request_id": "req-1", "batch": {}}),
    ] {
        let args = bad.as_object().unwrap();
        assert_eq!(
            modeling_cancel::validate_mcp(args),
            Err("invalid_arguments"),
            "{bad}"
        );
        assert_eq!(
            narwhal_automation::modeling::validate_mcp("narwhal.model_cancel", args),
            Err("invalid_arguments"),
            "{bad}"
        );
    }
    assert_eq!(
        narwhal_automation::modeling::validate_mcp("narwhal.model_cancelx", &valid),
        Err("tool_not_allowed")
    );
}
