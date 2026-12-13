//! Wave 30 — Structured recovery advice for modeling, export, visual and read results.
//!
//! Independent literal controls:
//! - Consumed request with unknown publication -> poll_original (original ID, may_resubmit=false)
//! - Terminal applied receipt -> done (may_resubmit=false)
//! - Stale unconsumed context -> refresh_then_new_review (may_resubmit=false)
//! - Busy before staging -> retry_after_idle (may_resubmit=true, automatic_retry=false)
//! - Invalid geometry arguments -> correct_arguments (may_resubmit=false, original_code preserved)
//! - Unsupported exact operation / terminal refusal -> stop_refused (original_code preserved;
//!   untrusted provider text claiming "transient" can never override host classification)

use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::export_action::{Format, Outcome, Request as ExportRequest};
use narwhal_automation::modeling::{Context, Ticket};
use narwhal_automation::provider::{Provider, ToolResult};
use narwhal_automation::retry_guidance::{
    AdviceInput, Domain, PublicationState, RecoveryAction, classify, for_tool_result,
};
use serde_json::{Value, json};

fn binding() -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: "doc-1".into(),
        allow_reads: true,
    }
}

fn ctx(fingerprint_char: char) -> Context {
    Context {
        document_session: "doc-1".into(),
        fingerprint: fingerprint_char.to_string().repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: 0,
    }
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
                    "function": { "name": name, "arguments": args.to_string() }
                }]
            }
        }],
        "usage": { "completion_tokens": 12 }
    }))
    .unwrap()
}

fn valid_box_batch() -> Value {
    json!({
        "label": "part",
        "steps": [{
            "id": "part",
            "name": "Part",
            "publish": true,
            "replace": null,
            "action": {"op": "box", "origin": [0, 0, 0], "size": [10, 20, 30]}
        }]
    })
}

fn applied_box_output() -> Value {
    json!({
        "applied": true,
        "undo_serial": 1,
        "objects": [{
            "step": "part",
            "object_id": "11111111-1111-4111-8111-111111111111",
            "valid": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 20.0, 30.0]],
            "solid": true,
            "airtight": true,
            "volume": 6000.0
        }]
    })
}

fn start_turn(conv: &mut Conversation, prompt: &str, id: &str, args: &Value) -> Token {
    let ready = conv
        .begin(binding(), Some(prompt.into()), Value::Null, 60_000, 2048)
        .unwrap();
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let completed = conv.complete(
        token.clone(),
        binding(),
        Some(raw_tool(id, "narwhal_model", args)),
        None,
    );
    assert_eq!(completed["status"], "tool_calls");
    token
}

#[test]
fn consumed_unknown_publication_advises_poll_original_without_resubmit() {
    // Direct independent literal control: consumed unknown r1 must output
    // {action:"poll_original", request_id:"r1", may_resubmit:false}.
    let advice = classify(&AdviceInput {
        domain: Domain::Modeling,
        request_id: Some("r1".into()),
        publication: PublicationState::ConsumedUnknown,
        status: Some("pending".into()),
        code: Some("modeling_expired".into()),
        outcome: None,
        is_error: true,
        provider_hint: Some("transient".into()),
    })
    .unwrap();
    let serialized = serde_json::to_value(&advice).unwrap();
    assert_eq!(serialized["action"], "poll_original");
    assert_eq!(serialized["request_id"], "r1");
    assert_eq!(serialized["may_resubmit"], false);
    assert_eq!(serialized["automatic_retry"], false);
    assert_eq!(serialized["poll_tool"], "narwhal.model_result");

    // Consumed expired ToolResult (applied: null from modeling.rs::lookup) also
    // advises poll_original with original ID and may_resubmit=false.
    let expired_consumed = ToolResult {
        call_id: "r1".into(),
        is_error: true,
        output: json!({"code": "modeling_expired", "applied": null, "retry_safe": false}),
    };
    let tool_advice = for_tool_result("narwhal_model", &expired_consumed);
    assert_eq!(tool_advice.action, RecoveryAction::PollOriginal);
    assert_eq!(tool_advice.request_id.as_deref(), Some("r1"));
    assert!(!tool_advice.may_resubmit);
    assert!(!tool_advice.automatic_retry);

    // End-to-end Conversation external modeling: once consumed and before
    // publication receipt arrives, external_modeling_result advises poll_original
    // on the original request_id and duplicate submission is refused without a second effect.
    let mut conv = Conversation::new(1, binding()).unwrap();
    let batch = serde_json::from_value(valid_box_batch()).unwrap();
    let staged = conv
        .external_modeling(binding(), "r1".into(), batch, ctx('a'))
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    conv.decide_modeling(ticket.clone(), binding(), ctx('a'), true)
        .unwrap();
    conv.consume_modeling(ticket, binding(), ctx('a')).unwrap();

    // Replay of the same request ID must fail closed.
    let batch2 = serde_json::from_value(valid_box_batch()).unwrap();
    assert!(
        conv.external_modeling(binding(), "r1".into(), batch2, ctx('a'))
            .is_err()
    );

    let lookup = conv
        .external_modeling_result(binding(), "r1".into())
        .unwrap();
    assert_eq!(lookup["status"], "pending");
    assert_eq!(lookup["recovery_advice"]["action"], "poll_original");
    assert_eq!(lookup["recovery_advice"]["request_id"], "r1");
    assert_eq!(lookup["recovery_advice"]["may_resubmit"], false);
    assert_eq!(lookup["recovery_advice"]["automatic_retry"], false);
    assert_eq!(
        lookup["recovery_advice"]["poll_tool"],
        "narwhal.model_result"
    );

    // Replay refusal codes even with publication=NotStaged (as passed by
    // ModelingReader on native replay rejection) must still advise poll_original
    // with may_resubmit=false rather than permitting repetition under a new ID.
    for (domain, code, expected_poll) in [
        (
            Domain::Modeling,
            "modeling_call_replayed",
            "narwhal.model_result",
        ),
        (
            Domain::Export,
            "export_replayed_or_budget",
            "narwhal.export_result",
        ),
        (
            Domain::Visual,
            "visual_replayed_or_budget",
            "narwhal.capture_view_result",
        ),
    ] {
        let replay = classify(&AdviceInput {
            domain,
            request_id: Some("job1".into()),
            publication: PublicationState::NotStaged,
            status: Some("refused".into()),
            code: Some(code.into()),
            outcome: None,
            is_error: true,
            provider_hint: Some("transient".into()),
        })
        .unwrap();
        assert_eq!(replay.action, RecoveryAction::PollOriginal, "code={code}");
        assert_eq!(replay.request_id.as_deref(), Some("job1"));
        assert!(!replay.may_resubmit);
        assert!(!replay.automatic_retry);
        assert_eq!(replay.poll_tool, Some(expected_poll));
    }
}

#[test]
fn terminal_applied_receipt_advises_done_and_never_resubmit() {
    let advice = classify(&AdviceInput {
        domain: Domain::Modeling,
        request_id: Some("r1".into()),
        publication: PublicationState::Applied,
        status: Some("finished".into()),
        code: None,
        outcome: None,
        is_error: false,
        provider_hint: Some("transient".into()),
    })
    .unwrap();
    assert_eq!(advice.action, RecoveryAction::Done);
    assert_eq!(advice.request_id.as_deref(), Some("r1"));
    assert!(!advice.may_resubmit);
    assert!(!advice.automatic_retry);

    // End-to-end Conversation: applied modeling receipt -> done, may_resubmit=false,
    // and duplicate publication is refused with zero second effects.
    let mut conv = Conversation::new(2, binding()).unwrap();
    let token = start_turn(&mut conv, "Build box", "r1", &valid_box_batch());
    let staged = conv
        .stage_modeling(token.clone(), binding(), "r1".into(), ctx('a'))
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    conv.decide_modeling(ticket.clone(), binding(), ctx('a'), true)
        .unwrap();
    conv.consume_modeling(ticket.clone(), binding(), ctx('a'))
        .unwrap();
    conv.modeling_publication(ticket.clone(), binding(), applied_box_output(), false)
        .unwrap();
    // Duplicate publication must be refused.
    assert_eq!(
        conv.modeling_publication(ticket.clone(), binding(), applied_box_output(), false),
        Err("modeling_publication_spent")
    );

    let result_env = conv.modeling_result(ticket).unwrap();
    assert_eq!(result_env["recovery_advice"]["action"], "done");
    assert_eq!(result_env["recovery_advice"]["request_id"], "r1");
    assert_eq!(result_env["recovery_advice"]["may_resubmit"], false);
    assert_eq!(result_env["recovery_advice"]["automatic_retry"], false);

    let tool_res: ToolResult = serde_json::from_value(result_env["result"].clone()).unwrap();
    let recorded = conv.results(token, binding(), vec![tool_res]).unwrap();
    assert_eq!(recorded["status"], "tool_results_recorded");
    assert_eq!(recorded["recovery_advice"][0]["action"], "done");
    assert_eq!(recorded["recovery_advice"][0]["request_id"], "r1");
    assert_eq!(recorded["recovery_advice"][0]["may_resubmit"], false);
}

#[test]
fn stale_document_unconsumed_advises_refresh_then_new_review() {
    let advice = classify(&AdviceInput {
        domain: Domain::Modeling,
        request_id: Some("r2".into()),
        publication: PublicationState::NotApplied,
        status: Some("finished".into()),
        code: Some("modeling_context_stale".into()),
        outcome: None,
        is_error: true,
        provider_hint: None,
    })
    .unwrap();
    assert_eq!(advice.action, RecoveryAction::RefreshThenNewReview);
    assert_eq!(advice.request_id.as_deref(), Some("r2"));
    assert!(!advice.may_resubmit);
    assert!(advice.requires_fresh_reads);
    assert!(advice.requires_new_review);
    assert!(!advice.automatic_retry);

    // End-to-end Conversation: context D at fingerprint R1 ('a'), then R2 ('b')
    // refuses stale and advises refresh_then_new_review with may_resubmit=false.
    let mut conv = Conversation::new(3, binding()).unwrap();
    let batch = serde_json::from_value(valid_box_batch()).unwrap();
    let staged = conv
        .external_modeling(binding(), "r2".into(), batch, ctx('a'))
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    assert_eq!(
        conv.decide_modeling(ticket, binding(), ctx('b'), true),
        Err("modeling_context_stale")
    );
    let lookup = conv
        .external_modeling_result(binding(), "r2".into())
        .unwrap();
    assert_eq!(lookup["status"], "finished");
    assert_eq!(
        lookup["recovery_advice"]["action"],
        "refresh_then_new_review"
    );
    assert_eq!(lookup["recovery_advice"]["request_id"], "r2");
    assert_eq!(lookup["recovery_advice"]["may_resubmit"], false);
    assert_eq!(lookup["recovery_advice"]["requires_fresh_reads"], true);
    assert_eq!(lookup["recovery_advice"]["requires_new_review"], true);
    assert_eq!(
        lookup["recovery_advice"]["original_code"],
        "modeling_context_stale"
    );
}

#[test]
fn busy_before_staging_advises_retry_after_idle_but_never_after_consumption() {
    for domain in [Domain::Modeling, Domain::Export, Domain::Visual] {
        let advice = classify(&AdviceInput {
            domain,
            request_id: Some("r_busy".into()),
            publication: PublicationState::NotStaged,
            status: Some("busy".into()),
            code: None,
            outcome: None,
            is_error: false,
            provider_hint: None,
        })
        .unwrap();
        assert_eq!(advice.action, RecoveryAction::RetryAfterIdle);
        assert!(advice.may_resubmit);
        assert!(!advice.automatic_retry);
        assert_eq!(advice.request_id.as_deref(), Some("r_busy"));
    }

    // Contrast: if already consumed, busy status MUST NOT advise retry_after_idle.
    let consumed_busy = classify(&AdviceInput {
        domain: Domain::Modeling,
        request_id: Some("r_consumed".into()),
        publication: PublicationState::ConsumedUnknown,
        status: Some("busy".into()),
        code: Some("modeling_pending".into()),
        outcome: None,
        is_error: true,
        provider_hint: Some("transient".into()),
    })
    .unwrap();
    assert_eq!(consumed_busy.action, RecoveryAction::PollOriginal);
    assert!(!consumed_busy.may_resubmit);
}

#[test]
fn invalid_geometry_arguments_advise_correct_arguments_through_resolve_call_and_results() {
    let mut bad_batch = valid_box_batch();
    bad_batch["steps"][0]["publish"] = json!(false);

    let mut conv = Conversation::new(4, binding()).unwrap();
    let token = start_turn(&mut conv, "Build box", "bad_1", &bad_batch);

    let resolved = conv.resolve_call(&token, binding(), "bad_1").unwrap();
    assert_eq!(resolved["kind"], "result");
    assert_eq!(resolved["is_error"], true);
    assert_eq!(resolved["output"]["code"], "no_published_results");
    assert_eq!(resolved["recovery_advice"]["action"], "correct_arguments");
    assert_eq!(resolved["recovery_advice"]["request_id"], "bad_1");
    assert_eq!(resolved["recovery_advice"]["may_resubmit"], false);
    assert_eq!(resolved["recovery_advice"]["requires_new_review"], true);
    assert_eq!(
        resolved["recovery_advice"]["original_code"],
        "no_published_results"
    );

    let recorded = conv
        .results(
            token,
            binding(),
            vec![ToolResult {
                call_id: "bad_1".into(),
                is_error: true,
                output: resolved["output"].clone(),
            }],
        )
        .unwrap();
    assert_eq!(recorded["status"], "tool_results_recorded");
    assert_eq!(
        recorded["recovery_advice"][0]["action"],
        "correct_arguments"
    );
    assert_eq!(
        recorded["recovery_advice"][0]["original_code"],
        "no_published_results"
    );
}

#[test]
fn unsupported_operation_and_terminal_refusal_ignore_provider_transient_hint() {
    for code in [
        "unsupported_exact_surface_blend",
        "missing_native_occt_kernel",
        "not_implemented_variable_fillet",
        "modeling_rejected",
        "viewport_sharing_declined",
        "modeling_ticket_spent",
    ] {
        let advice = classify(&AdviceInput {
            domain: Domain::Modeling,
            request_id: Some("r_refuse".into()),
            publication: PublicationState::NotApplied,
            status: Some("refused".into()),
            code: Some(code.into()),
            outcome: None,
            is_error: true,
            provider_hint: Some("transient error: please retry automatically".into()),
        })
        .unwrap();
        assert_eq!(advice.action, RecoveryAction::StopRefused, "code={code}");
        assert!(!advice.may_resubmit, "code={code}");
        assert!(!advice.automatic_retry, "code={code}");
        assert_eq!(advice.original_code.as_deref(), Some(code));
    }
}

#[test]
fn export_lifecycle_lookup_and_terminal_outcomes_produce_structured_advice() {
    let mut conv = Conversation::new(5, binding()).unwrap();
    let req = ExportRequest {
        object_ids: vec!["11111111-1111-4111-8111-111111111111".into()],
        format: Format::Step,
    };

    conv.external_export(binding(), "exp_ok".into(), req.clone(), ctx('a'))
        .unwrap();
    let awaiting = conv
        .external_export_result(binding(), "exp_ok".into())
        .unwrap();
    assert_eq!(awaiting["recovery_advice"]["action"], "poll_original");
    assert_eq!(
        awaiting["recovery_advice"]["poll_tool"],
        "narwhal.export_result"
    );
    assert_eq!(awaiting["recovery_advice"]["may_resubmit"], false);

    conv.begin_external_export(binding(), "exp_ok".into(), ctx('a'))
        .unwrap();
    let exporting = conv
        .external_export_result(binding(), "exp_ok".into())
        .unwrap();
    assert_eq!(exporting["status"], "exporting");
    assert_eq!(exporting["recovery_advice"]["action"], "poll_original");
    assert_eq!(exporting["recovery_advice"]["may_resubmit"], false);

    conv.finish_external_export(binding(), "exp_ok".into(), ctx('a'), Outcome::Exported, 512)
        .unwrap();
    let done = conv
        .external_export_result(binding(), "exp_ok".into())
        .unwrap();
    assert_eq!(done["recovery_advice"]["action"], "done");
    assert_eq!(done["recovery_advice"]["may_resubmit"], false);

    // Stale context export advises refresh_then_new_review.
    conv.external_export(binding(), "exp_stale".into(), req.clone(), ctx('a'))
        .unwrap();
    conv.begin_external_export(binding(), "exp_stale".into(), ctx('b'))
        .unwrap();
    let stale = conv
        .external_export_result(binding(), "exp_stale".into())
        .unwrap();
    assert_eq!(
        stale["recovery_advice"]["action"],
        "refresh_then_new_review"
    );
    assert_eq!(stale["recovery_advice"]["may_resubmit"], false);
    assert_eq!(stale["recovery_advice"]["requires_fresh_reads"], true);
    assert_eq!(stale["recovery_advice"]["original_code"], "stale_context");

    // Declined export advises stop_refused with original_code preserved.
    conv.external_export(binding(), "exp_declined".into(), req, ctx('a'))
        .unwrap();
    conv.begin_external_export(binding(), "exp_declined".into(), ctx('a'))
        .unwrap();
    conv.finish_external_export(
        binding(),
        "exp_declined".into(),
        ctx('a'),
        Outcome::Declined,
        0,
    )
    .unwrap();
    let declined = conv
        .external_export_result(binding(), "exp_declined".into())
        .unwrap();
    assert_eq!(declined["recovery_advice"]["action"], "stop_refused");
    assert_eq!(declined["recovery_advice"]["may_resubmit"], false);
    assert_eq!(declined["recovery_advice"]["original_code"], "declined");
}

#[test]
fn strict_schema_limits_and_session_replacement_cancel_controls() {
    // Unknown fields are rejected by strict serde schema.
    let unknown_field = json!({
        "domain": "modeling",
        "publication": "not_staged",
        "unexpected": true
    });
    assert!(serde_json::from_value::<AdviceInput>(unknown_field).is_err());

    // Invalid request_id rejected.
    assert_eq!(
        classify(&AdviceInput {
            domain: Domain::Modeling,
            request_id: Some("../bad".into()),
            publication: PublicationState::NotStaged,
            status: Some("busy".into()),
            code: None,
            outcome: None,
            is_error: false,
            provider_hint: None,
        }),
        Err("invalid_retry_guidance_request_id")
    );

    // Oversized provider_hint rejected.
    assert_eq!(
        classify(&AdviceInput {
            domain: Domain::Modeling,
            request_id: Some("r_lim".into()),
            publication: PublicationState::NotApplied,
            status: Some("refused".into()),
            code: Some("modeling_rejected".into()),
            outcome: None,
            is_error: true,
            provider_hint: Some("x".repeat(513)),
        }),
        Err("retry_guidance_input_limit")
    );

    // Contradictory applied + is_error rejected.
    assert_eq!(
        classify(&AdviceInput {
            domain: Domain::Modeling,
            request_id: Some("r_contra".into()),
            publication: PublicationState::Applied,
            status: Some("finished".into()),
            code: Some("failed".into()),
            outcome: None,
            is_error: true,
            provider_hint: None,
        }),
        Err("contradictory_applied_error_state")
    );

    // Session replacement (rebind) and cancel invalidate queued requests with zero publication.
    let mut conv = Conversation::new(6, binding()).unwrap();
    let batch = serde_json::from_value(valid_box_batch()).unwrap();
    let staged = conv
        .external_modeling(binding(), "r_cancel".into(), batch, ctx('a'))
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    conv.cancel();
    assert_eq!(
        conv.decide_modeling(ticket.clone(), binding(), ctx('a'), true),
        Err("stale_modeling_ticket")
    );
    let mut next_binding = binding();
    next_binding.document_context = "doc-2".into();
    conv.rebind(next_binding.clone()).unwrap();
    assert_eq!(
        conv.consume_modeling(ticket, next_binding, ctx('a')),
        Err("stale_modeling_ticket")
    );
}

#[test]
fn ffi_classify_retry_guidance_dispatch_handles_literal_controls_and_rejects_unknown_fields() {
    fn ffi_call(payload: Value) -> Value {
        let raw = serde_json::to_vec(&payload).unwrap();
        let mut out = vec![0u8; 524_288];
        let written = unsafe {
            narwhal_automation::narwhal_workflow_json(
                0,
                raw.as_ptr(),
                raw.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert!(written > 0, "expected positive FFI response length");
        serde_json::from_slice(&out[..written as usize]).unwrap()
    }

    let poll = ffi_call(json!({
        "op": "classify_retry_guidance",
        "input": {
            "domain": "modeling",
            "request_id": "r1",
            "publication": "consumed_unknown",
            "status": "pending",
            "is_error": false
        }
    }));
    assert_eq!(poll["status"], "retry_guidance");
    assert_eq!(poll["advice"]["action"], "poll_original");
    assert_eq!(poll["advice"]["request_id"], "r1");
    assert_eq!(poll["advice"]["may_resubmit"], false);
    assert_eq!(poll["advice"]["automatic_retry"], false);

    let done = ffi_call(json!({
        "op": "classify_retry_guidance",
        "input": {
            "domain": "modeling",
            "request_id": "r1",
            "publication": "applied",
            "status": "finished",
            "is_error": false
        }
    }));
    assert_eq!(done["status"], "retry_guidance");
    assert_eq!(done["advice"]["action"], "done");
    assert_eq!(done["advice"]["may_resubmit"], false);

    let bad = ffi_call(json!({
        "op": "classify_retry_guidance",
        "input": {
            "domain": "modeling",
            "request_id": "r1",
            "publication": "not_staged",
            "extra_field": 1
        }
    }));
    assert_eq!(bad["status"], "failed");
    assert_eq!(bad["code"], "invalid_request");
}

#[test]
fn resolve_retry_guidance_checks_owned_state_before_not_staged_across_domains() {
    let mut conv = Conversation::new(7, binding()).unwrap();

    // 1. Modeling: absent -> retry_after_idle; pending -> poll_original;
    // consumed -> poll_original (consumed_publication_unknown); completed -> done.
    let absent_m = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Modeling,
            Some("m_absent".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(absent_m["advice"]["action"], "retry_after_idle");
    assert_eq!(absent_m["advice"]["may_resubmit"], true);

    let batch = serde_json::from_value(valid_box_batch()).unwrap();
    let staged_m = conv
        .external_modeling(binding(), "m1".into(), batch, ctx('a'))
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged_m["ticket"].clone()).unwrap();

    let pending_m = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Modeling,
            Some("m1".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(pending_m["advice"]["action"], "poll_original");
    assert_eq!(pending_m["advice"]["may_resubmit"], false);
    assert_eq!(pending_m["advice"]["poll_tool"], "narwhal.model_result");

    conv.decide_modeling(ticket.clone(), binding(), ctx('a'), true)
        .unwrap();
    conv.consume_modeling(ticket.clone(), binding(), ctx('a'))
        .unwrap();
    let consumed_m = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Modeling,
            Some("m1".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(consumed_m["advice"]["action"], "poll_original");
    assert_eq!(consumed_m["advice"]["may_resubmit"], false);
    assert_eq!(
        consumed_m["advice"]["reason"],
        "consumed_publication_unknown"
    );

    conv.modeling_publication(ticket, binding(), applied_box_output(), false)
        .unwrap();
    let done_m = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Modeling,
            Some("m1".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(done_m["advice"]["action"], "done");
    assert_eq!(done_m["advice"]["may_resubmit"], false);

    // 2. Export: pending -> poll_original; consumed -> poll_original; completed -> done.
    let req = ExportRequest {
        object_ids: vec!["11111111-1111-4111-8111-111111111111".into()],
        format: Format::Step,
    };
    conv.external_export(binding(), "e1".into(), req, ctx('a'))
        .unwrap();
    let pending_e = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Export,
            Some("e1".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(pending_e["advice"]["action"], "poll_original");
    assert_eq!(pending_e["advice"]["may_resubmit"], false);
    assert_eq!(pending_e["advice"]["poll_tool"], "narwhal.export_result");

    conv.begin_external_export(binding(), "e1".into(), ctx('a'))
        .unwrap();
    let consumed_e = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Export,
            Some("e1".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(consumed_e["advice"]["action"], "poll_original");
    assert_eq!(consumed_e["advice"]["may_resubmit"], false);
    assert_eq!(
        consumed_e["advice"]["reason"],
        "consumed_publication_unknown"
    );

    conv.finish_external_export(binding(), "e1".into(), ctx('a'), Outcome::Exported, 256)
        .unwrap();
    let done_e = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Export,
            Some("e1".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(done_e["advice"]["action"], "done");
    assert_eq!(done_e["advice"]["may_resubmit"], false);

    // Cross-domain spent call ID in modeling is not classified not_staged.
    let cross_domain = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Modeling,
            Some("e1".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(cross_domain["advice"]["action"], "poll_original");
    assert_eq!(cross_domain["advice"]["may_resubmit"], false);

    // 3. Visual: pending -> poll_original; consumed -> poll_original; completed -> done;
    // external_visual_result also includes recovery_advice.
    conv.external_visual(binding(), "v1".into(), ctx('a'))
        .unwrap();
    let pending_v = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Visual,
            Some("v1".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(pending_v["advice"]["action"], "poll_original");
    assert_eq!(pending_v["advice"]["may_resubmit"], false);
    assert_eq!(
        pending_v["advice"]["poll_tool"],
        "narwhal.capture_view_result"
    );

    conv.decide_external_visual(binding(), "v1".into(), ctx('a'), true)
        .unwrap();
    conv.consume_external_visual(binding(), "v1".into(), ctx('a'))
        .unwrap();
    let consumed_v_lookup = conv.external_visual_result(binding(), "v1".into()).unwrap();
    assert_eq!(
        consumed_v_lookup["recovery_advice"]["action"],
        "poll_original"
    );
    assert_eq!(
        consumed_v_lookup["recovery_advice"]["reason"],
        "consumed_publication_unknown"
    );
    let consumed_v = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Visual,
            Some("v1".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(consumed_v["advice"]["action"], "poll_original");
    assert_eq!(consumed_v["advice"]["may_resubmit"], false);
    assert_eq!(
        consumed_v["advice"]["reason"],
        "consumed_publication_unknown"
    );

    conv.finish_external_visual(
        binding(),
        "v1".into(),
        ctx('a'),
        json!({
            "kind": "viewport_image",
            "mime_type": "image/jpeg",
            "data": "/9j/QUJDREVGR0hJ",
            "width": 160,
            "height": 120,
            "scope": "active_viewport_only",
            "geometry_validity_verified": false
        }),
    )
    .unwrap();
    let done_v = conv
        .resolve_retry_guidance(
            binding(),
            Domain::Visual,
            Some("v1".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(done_v["advice"]["action"], "done");
    assert_eq!(done_v["advice"]["may_resubmit"], false);

    // 4. Stale binding never classifies as not_staged/retry_after_idle.
    let mut stale_binding = binding();
    stale_binding.document_context = "doc-other".into();
    let stale = conv
        .resolve_retry_guidance(
            stale_binding,
            Domain::Modeling,
            Some("m_absent".into()),
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(stale["advice"]["action"], "refresh_then_new_review");
    assert_eq!(stale["advice"]["may_resubmit"], false);
}
