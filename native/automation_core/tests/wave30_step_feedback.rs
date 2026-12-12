use narwhal_automation::{
    conversation::{Binding, Config, Conversation, Token},
    modeling::{Action, Batch, Context, Gate, Mode, Step, Ticket},
    narwhal_workflow_json,
    provider::{Provider, ToolResult},
    step_feedback::{ExecutionPhase, RollbackState, StepStatus, validate_error_receipt},
};
use serde_json::{Value, json};

const DOC_A: &str = "11111111-1111-4111-8111-111111111111";

fn owner() -> Token {
    Token {
        conversation: 1,
        generation: 1,
        request: 1,
    }
}

fn binding() -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            endpoint: "http://127.0.0.1:11434/v1/chat/completions".into(),
            model: "qwen".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: DOC_A.into(),
        allow_reads: true,
    }
}

fn context(fingerprint_char: char, undo_top_serial: u64) -> Context {
    Context {
        document_session: DOC_A.into(),
        fingerprint: fingerprint_char.to_string().repeat(64),
        units: "mm".into(),
        tolerance: 0.001,
        layer_available: true,
        command_idle: true,
        undo_ready: true,
        undo_top_serial,
    }
}

fn abcd_batch() -> Batch {
    Batch {
        label: "circle extrude bevel and independent point".into(),
        steps: vec![
            Step {
                id: "A".into(),
                name: "base_circle".into(),
                publish: false,
                replace: None,
                action: Action::Circle {
                    center: [0.0, 0.0, 0.0],
                    radius: 5.0,
                },
            },
            Step {
                id: "B".into(),
                name: "extruded_body".into(),
                publish: true,
                replace: None,
                action: Action::Extrude {
                    source: "A".into(),
                    distance: 10.0,
                    direction: [0.0, 0.0, 1.0],
                    solid: true,
                },
            },
            Step {
                id: "C".into(),
                name: "beveled_body".into(),
                publish: true,
                replace: None,
                action: Action::Bevel {
                    source: "B".into(),
                    size: 0.5,
                    chamfer: false,
                },
            },
            Step {
                id: "D".into(),
                name: "independent_point".into(),
                publish: true,
                replace: None,
                action: Action::Point {
                    point: [20.0, 0.0, 0.0],
                },
            },
        ],
    }
}

fn circle_extrude_bevel_batch() -> Batch {
    Batch {
        label: "circle extrude bevel".into(),
        steps: vec![
            Step {
                id: "s1_circle".into(),
                name: "profile".into(),
                publish: false,
                replace: None,
                action: Action::Circle {
                    center: [0.0, 0.0, 0.0],
                    radius: 8.0,
                },
            },
            Step {
                id: "s2_extrude".into(),
                name: "cylinder".into(),
                publish: true,
                replace: None,
                action: Action::Extrude {
                    source: "s1_circle".into(),
                    distance: 12.0,
                    direction: [0.0, 0.0, 1.0],
                    solid: true,
                },
            },
            Step {
                id: "s3_bevel".into(),
                name: "beveled".into(),
                publish: true,
                replace: None,
                action: Action::Bevel {
                    source: "s2_extrude".into(),
                    size: 1.0,
                    chamfer: false,
                },
            },
        ],
    }
}

fn stage_and_consume(gate: &mut Gate, call_id: &str, batch: Batch, ctx: &Context) -> Ticket {
    let staged = gate
        .stage(owner(), call_id.into(), batch, ctx.clone())
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    if gate.mode() == Mode::Review {
        gate.decide(&ticket, ctx, true).unwrap();
    }
    gate.consume(&ticket, ctx).unwrap();
    ticket
}

fn ffi_exchange(handle: u64, payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut buffer = vec![0u8; 524_288];
    let size = unsafe {
        narwhal_workflow_json(
            handle,
            raw.as_ptr(),
            raw.len(),
            buffer.as_mut_ptr(),
            buffer.len(),
        )
    };
    assert!(
        size > 0 && (size as usize) <= buffer.len(),
        "FFI exchange failed with size {size}"
    );
    serde_json::from_slice(&buffer[..size as usize]).unwrap()
}

#[test]
fn literal_dependency_report_distinguishes_failed_blocked_and_independent_not_executed() {
    let mut gate = Gate::default();
    let ctx = context('a', 0);
    let ticket = stage_and_consume(&mut gate, "call_abcd_1", abcd_batch(), &ctx);

    let recorded = gate
        .publication(
            &ticket,
            json!({
                "code": "modeling_preparation_failed",
                "reason": "solid_validation_failed",
                "phase": "preparing",
                "failed_step": "B",
                "applied": false,
                "rollback_confirmed": true,
                "retry_safe": false,
                "guidance": "Inspect current objects, then submit a corrected new batch with new call IDs. Never replay this ticket."
            }),
            true,
        )
        .unwrap();

    assert_eq!(recorded["status"], "modeling_recorded");
    assert_eq!(recorded["phase"], "preparing");
    assert_eq!(recorded["rollback_state"], "rollback_confirmed");

    let report = &recorded["step_report"];
    assert_eq!(report["failed_step"], "B");
    assert_eq!(report["phase"], "preparing");
    assert_eq!(report["rollback_state"], "rollback_confirmed");
    assert_eq!(report["untouched_descendants"], json!(["C"]));
    assert_eq!(report["not_executed_steps"], json!(["D"]));

    let steps = report["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 4);
    assert_eq!(steps[0]["step_id"], "A");
    assert_eq!(steps[0]["status"], "prepared_not_published");
    assert_eq!(steps[0]["blocked_by"], Value::Null);
    assert_eq!(steps[0]["direct_dependencies"], json!([]));

    assert_eq!(steps[1]["step_id"], "B");
    assert_eq!(steps[1]["status"], "failed");
    assert_eq!(steps[1]["blocked_by"], Value::Null);
    assert_eq!(steps[1]["direct_dependencies"], json!(["A"]));

    assert_eq!(steps[2]["step_id"], "C");
    assert_eq!(steps[2]["status"], "blocked");
    assert_eq!(steps[2]["blocked_by"], "B");
    assert_eq!(steps[2]["direct_dependencies"], json!(["B"]));

    assert_eq!(steps[3]["step_id"], "D");
    assert_eq!(steps[3]["status"], "not_executed");
    assert_eq!(steps[3]["blocked_by"], Value::Null);
    assert_ne!(steps[3]["status"], "failed");
    assert_eq!(steps[3]["direct_dependencies"], json!([]));

    let result = gate.result(&ticket).unwrap();
    assert!(result.is_error);
    assert_eq!(result.output["code"], "modeling_preparation_failed");
    assert_eq!(result.output["reason"], "solid_validation_failed");
    assert_eq!(result.output["applied"], false);
    assert_eq!(result.output["rollback_confirmed"], true);
    assert_eq!(result.output["rollback_state"], "rollback_confirmed");
    assert_eq!(result.output["retry_safe"], false);
    assert_eq!(result.output["step_report"], *report);
}

#[test]
fn transitive_descendants_are_blocked_by_root_failed_step() {
    let mut batch = abcd_batch();
    batch.steps.push(Step {
        id: "E".into(),
        name: "shelled_body".into(),
        publish: true,
        replace: None,
        action: Action::Thickness {
            source: "C".into(),
            distance: 0.25,
        },
    });
    batch.validate(0.001).unwrap();

    let validated = validate_error_receipt(
        &batch,
        json!({
            "code": "modeling_preparation_failed",
            "reason": "solid_validation_failed",
            "failed_step": "B",
            "applied": false,
            "rollback_confirmed": true,
            "retry_safe": false
        }),
    )
    .unwrap();

    assert_eq!(validated.phase, ExecutionPhase::Preparing);
    assert_eq!(validated.rollback_state, RollbackState::RollbackConfirmed);
    assert_eq!(validated.step_report.untouched_descendants, vec!["C", "E"]);
    assert_eq!(validated.step_report.not_executed_steps, vec!["D"]);
    assert_eq!(validated.step_report.steps[2].status, StepStatus::Blocked);
    assert_eq!(
        validated.step_report.steps[2].blocked_by.as_deref(),
        Some("B")
    );
    assert_eq!(
        validated.step_report.steps[3].status,
        StepStatus::NotExecuted
    );
    assert_eq!(validated.step_report.steps[4].status, StepStatus::Blocked);
    assert_eq!(
        validated.step_report.steps[4].blocked_by.as_deref(),
        Some("B")
    );
}

#[test]
fn third_step_failure_and_display_prep_failure_preserve_exact_phase_and_rollback_status() {
    let mut gate = Gate::default();
    let ctx = context('b', 3);
    let ticket = stage_and_consume(&mut gate, "call_ceb_1", circle_extrude_bevel_batch(), &ctx);

    let recorded = gate
        .publication(
            &ticket,
            json!({
                "code": "modeling_publication_failed",
                "reason": "analytic_bevel_unavailable",
                "phase": "publishing",
                "failed_step": "s3_bevel",
                "applied": false,
                "rollback_confirmed": true,
                "retry_safe": false
            }),
            true,
        )
        .unwrap();

    assert_eq!(recorded["phase"], "publishing");
    assert_eq!(recorded["rollback_state"], "rollback_confirmed");
    let steps = recorded["step_report"]["steps"].as_array().unwrap();
    assert_eq!(steps[0]["step_id"], "s1_circle");
    assert_eq!(steps[0]["status"], "prepared_not_published");
    assert_eq!(steps[1]["step_id"], "s2_extrude");
    assert_eq!(steps[1]["status"], "rolled_back");
    assert_eq!(steps[2]["step_id"], "s3_bevel");
    assert_eq!(steps[2]["status"], "failed");

    let display_ticket = stage_and_consume(&mut gate, "call_disp_1", abcd_batch(), &ctx);
    let display_recorded = gate
        .publication(
            &display_ticket,
            json!({
                "code": "modeling_display_preparation_failed",
                "reason": "display_batch_timeout",
                "phase": "display_preparing",
                "failed_step": null,
                "applied": false,
                "rollback_confirmed": true,
                "retry_safe": false,
                "guidance": "Display preparation stopped before publication; inspect current objects. Never replay this ticket."
            }),
            true,
        )
        .unwrap();

    assert_eq!(display_recorded["phase"], "display_preparing");
    assert_eq!(display_recorded["step_report"]["failed_step"], Value::Null);
    for entry in display_recorded["step_report"]["steps"].as_array().unwrap() {
        assert_eq!(entry["status"], "prepared_not_published");
        assert_eq!(entry["blocked_by"], Value::Null);
    }
}

#[test]
fn missing_or_contradictory_restoration_evidence_forces_rollback_unconfirmed_and_applied_null() {
    let batch = circle_extrude_bevel_batch();

    // 1. Explicit restoration failure: rollback_confirmed=false, applied=null
    let explicit_fail = validate_error_receipt(
        &batch,
        json!({
            "code": "modeling_publication_failed",
            "reason": "exact_operation_or_publication_failed",
            "phase": "publishing",
            "failed_step": "s3_bevel",
            "applied": null,
            "rollback_confirmed": false,
            "retry_safe": false,
            "guidance": "Inspect current objects, then submit a corrected new batch with new call IDs."
        }),
    )
    .unwrap();
    assert_eq!(
        explicit_fail.rollback_state,
        RollbackState::RollbackUnconfirmed
    );
    assert!(!explicit_fail.rollback_confirmed);
    assert_eq!(explicit_fail.applied, None);
    assert!(!explicit_fail.retry_safe);
    assert_eq!(
        explicit_fail.output["rollback_state"],
        "rollback_unconfirmed"
    );
    assert_eq!(explicit_fail.output["rollback_confirmed"], false);
    assert_eq!(explicit_fail.output["applied"], Value::Null);
    assert_eq!(explicit_fail.output["retry_safe"], false);
    assert_eq!(
        explicit_fail.step_report.steps[1].status,
        StepStatus::RollbackUnconfirmed
    );
    let guidance_lower = explicit_fail.output["guidance"]
        .as_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(!guidance_lower.contains("retry"));
    assert!(!guidance_lower.contains("submit a corrected"));

    // 2. Missing rollback_confirmed field -> rollback_unconfirmed + applied: null
    let missing = validate_error_receipt(
        &batch,
        json!({
            "code": "modeling_publication_failed",
            "failed_step": "s3_bevel",
            "applied": false
        }),
    )
    .unwrap();
    assert_eq!(missing.rollback_state, RollbackState::RollbackUnconfirmed);
    assert!(!missing.rollback_confirmed);
    assert_eq!(missing.applied, None);
    assert_eq!(missing.output["applied"], Value::Null);
    assert_eq!(missing.output["rollback_confirmed"], false);
    assert_eq!(missing.output["retry_safe"], false);

    // 3. Contradictory: rollback_confirmed=true but applied=null -> rollback_unconfirmed
    let contradictory_applied = validate_error_receipt(
        &batch,
        json!({
            "code": "modeling_publication_failed",
            "failed_step": "s3_bevel",
            "applied": null,
            "rollback_confirmed": true
        }),
    )
    .unwrap();
    assert_eq!(
        contradictory_applied.rollback_state,
        RollbackState::RollbackUnconfirmed
    );
    assert!(!contradictory_applied.rollback_confirmed);
    assert_eq!(contradictory_applied.applied, None);

    // 4. Contradictory: rollback_confirmed=false but applied=false -> rollback_unconfirmed + applied=null
    let contradictory_false = validate_error_receipt(
        &batch,
        json!({
            "code": "modeling_publication_failed",
            "failed_step": "s3_bevel",
            "applied": false,
            "rollback_confirmed": false
        }),
    )
    .unwrap();
    assert_eq!(
        contradictory_false.rollback_state,
        RollbackState::RollbackUnconfirmed
    );
    assert!(!contradictory_false.rollback_confirmed);
    assert_eq!(contradictory_false.applied, None);
    assert_eq!(contradictory_false.output["applied"], Value::Null);

    // 5. Contradictory revision fingerprints despite rollback_confirmed=true -> rollback_unconfirmed
    let contradictory_revisions = validate_error_receipt(
        &batch,
        json!({
            "code": "modeling_publication_failed",
            "failed_step": "s3_bevel",
            "applied": false,
            "rollback_confirmed": true,
            "before_revision": {"document_session": DOC_A, "fingerprint": "a".repeat(64)},
            "after_revision": {"document_session": DOC_A, "fingerprint": "b".repeat(64)}
        }),
    )
    .unwrap();
    assert_eq!(
        contradictory_revisions.rollback_state,
        RollbackState::RollbackUnconfirmed
    );
    assert!(!contradictory_revisions.rollback_confirmed);
    assert_eq!(contradictory_revisions.applied, None);

    // 6. Unavailable after_revision despite rollback_confirmed=true -> rollback_unconfirmed
    let unavailable_after = validate_error_receipt(
        &batch,
        json!({
            "code": "modeling_publication_failed",
            "failed_step": "s3_bevel",
            "applied": false,
            "rollback_confirmed": true,
            "before_revision": {"document_session": DOC_A, "fingerprint": "a".repeat(64)},
            "after_revision": {"document_session": DOC_A, "available": false, "code": "revision_read_failed"}
        }),
    )
    .unwrap();
    assert_eq!(
        unavailable_after.rollback_state,
        RollbackState::RollbackUnconfirmed
    );
    assert!(!unavailable_after.rollback_confirmed);
    assert_eq!(unavailable_after.applied, None);
}

#[test]
fn rejects_unknown_fields_invalid_steps_phase_mismatch_retry_safe_and_paths() {
    let batch = abcd_batch();

    // Unknown field
    assert_eq!(
        validate_error_receipt(
            &batch,
            json!({
                "code": "modeling_preparation_failed",
                "applied": false,
                "rollback_confirmed": true,
                "unknown_extra": true
            }),
        )
        .unwrap_err(),
        "modeling_error_receipt_invalid"
    );

    // applied: true on error receipt
    assert_eq!(
        validate_error_receipt(
            &batch,
            json!({
                "code": "modeling_publication_failed",
                "applied": true,
                "rollback_confirmed": false
            }),
        )
        .unwrap_err(),
        "modeling_error_receipt_invalid"
    );

    // retry_safe: true
    assert_eq!(
        validate_error_receipt(
            &batch,
            json!({
                "code": "modeling_preparation_failed",
                "applied": false,
                "rollback_confirmed": true,
                "retry_safe": true
            }),
        )
        .unwrap_err(),
        "modeling_error_receipt_invalid"
    );

    // failed_step not in batch
    assert_eq!(
        validate_error_receipt(
            &batch,
            json!({
                "code": "modeling_preparation_failed",
                "failed_step": "nonexistent_step",
                "applied": false,
                "rollback_confirmed": true
            }),
        )
        .unwrap_err(),
        "modeling_error_receipt_invalid"
    );

    // Phase contradicts code
    assert_eq!(
        validate_error_receipt(
            &batch,
            json!({
                "code": "modeling_preparation_failed",
                "phase": "publishing",
                "failed_step": "B",
                "applied": false,
                "rollback_confirmed": true
            }),
        )
        .unwrap_err(),
        "modeling_error_receipt_invalid"
    );

    // Exception strings containing paths in reason or guidance
    for bad in [
        json!({
            "code": "modeling_preparation_failed",
            "reason": "/home/user/secret/model.3dm",
            "applied": false,
            "rollback_confirmed": true
        }),
        json!({
            "code": "modeling_preparation_failed",
            "reason": "C:\\Users\\alice\\project.3dm",
            "applied": false,
            "rollback_confirmed": true
        }),
        json!({
            "code": "modeling_preparation_failed",
            "reason": "solid_validation_failed",
            "applied": false,
            "rollback_confirmed": true,
            "guidance": "Failed reading /tmp/narwhal_secret/part.3dm"
        }),
        json!({
            "code": "modeling_preparation_failed",
            "reason": "solid_validation_failed",
            "applied": false,
            "rollback_confirmed": true,
            "guidance": "Failed reading C:\\Users\\dev\\part.3dm"
        }),
        json!({
            "code": "modeling_preparation_failed",
            "reason": "solid_validation_failed",
            "applied": false,
            "rollback_confirmed": true,
            "guidance": "See file:///etc/passwd for details"
        }),
    ] {
        assert_eq!(
            validate_error_receipt(&batch, bad).unwrap_err(),
            "modeling_error_receipt_invalid"
        );
    }
}

#[test]
fn lifecycle_controls_and_ffi_dispatch_enforce_staleness_replay_tamper_and_cancellation() {
    // 1. Stateless FFI dispatch op: validate_modeling_error
    let checked = ffi_exchange(
        0,
        json!({
            "op": "validate_modeling_error",
            "batch": abcd_batch(),
            "tolerance": 0.001,
            "output": {
                "code": "modeling_preparation_failed",
                "reason": "solid_validation_failed",
                "phase": "preparing",
                "failed_step": "B",
                "applied": false,
                "rollback_confirmed": true,
                "retry_safe": false
            }
        }),
    );
    assert_eq!(checked["status"], "modeling_error_checked");
    assert_eq!(checked["phase"], "preparing");
    assert_eq!(checked["rollback_state"], "rollback_confirmed");
    assert_eq!(
        checked["step_report"]["untouched_descendants"],
        json!(["C"])
    );
    assert_eq!(checked["step_report"]["not_executed_steps"], json!(["D"]));

    // 2. Stale document revision R1 -> R2 refuses consume
    let mut gate = Gate::default();
    let ctx_r1 = context('1', 0);
    let ctx_r2 = context('2', 0);
    let staged = gate
        .stage(owner(), "stale_1".into(), abcd_batch(), ctx_r1.clone())
        .unwrap();
    let stale_ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    gate.decide(&stale_ticket, &ctx_r1, true).unwrap();
    assert_eq!(
        gate.consume(&stale_ticket, &ctx_r2).unwrap_err(),
        "modeling_context_stale"
    );

    // 3. Invalid error receipt leaves ticket unconsumed-to-finished, valid records once, replay refuses
    let ticket = stage_and_consume(&mut gate, "replay_1", abcd_batch(), &ctx_r1);
    assert_eq!(
        gate.publication(
            &ticket,
            json!({
                "code": "modeling_publication_failed",
                "failed_step": "B",
                "applied": false,
                "rollback_confirmed": true,
                "forged_extra": 1
            }),
            true,
        )
        .unwrap_err(),
        "modeling_error_receipt_invalid"
    );
    let ok = gate
        .publication(
            &ticket,
            json!({
                "code": "modeling_publication_failed",
                "reason": "exact_operation_or_publication_failed",
                "phase": "publishing",
                "failed_step": "B",
                "applied": null,
                "rollback_confirmed": false,
                "retry_safe": false
            }),
            true,
        )
        .unwrap();
    assert_eq!(ok["rollback_state"], "rollback_unconfirmed");
    // Replay of the same ticket refuses
    assert_eq!(
        gate.publication(
            &ticket,
            json!({
                "code": "modeling_publication_failed",
                "failed_step": "B",
                "applied": false,
                "rollback_confirmed": true
            }),
            true,
        )
        .unwrap_err(),
        "modeling_publication_spent"
    );

    // 4. Tampered ToolResult (trying to flip rollback_confirmed=true after recording) is refused
    let canonical = gate.result(&ticket).unwrap();
    let mut tampered = canonical.clone();
    tampered.output["rollback_confirmed"] = json!(true);
    tampered.output["applied"] = json!(false);
    assert_eq!(
        gate.check_result(&owner(), &tampered).unwrap_err(),
        "modeling_result_mismatch"
    );
    gate.check_result(&owner(), &canonical).unwrap();

    // 5. Replaced/cancelled conversation rejects stale modeling publication
    let mut conv = Conversation::new(1, binding()).unwrap();
    let ready = conv
        .begin(
            binding(),
            Some("Build A B C D".into()),
            Value::Null,
            30_000,
            512,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let batch_json = serde_json::to_string(&abcd_batch()).unwrap();
    let raw = json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_conv_1",
                    "type": "function",
                    "function": {"name": "narwhal_model", "arguments": batch_json}
                }]
            }
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 20, "total_tokens": 30}
    })
    .to_string();
    let completed = conv.complete(tok.clone(), binding(), Some(raw), None);
    assert_eq!(completed["status"], "tool_calls");
    let staged_conv = conv
        .stage_modeling(tok.clone(), binding(), "call_conv_1".into(), ctx_r1.clone())
        .unwrap();
    let conv_ticket: Ticket = serde_json::from_value(staged_conv["ticket"].clone()).unwrap();
    conv.decide_modeling(conv_ticket.clone(), binding(), ctx_r1.clone(), true)
        .unwrap();
    conv.consume_modeling(conv_ticket.clone(), binding(), ctx_r1)
        .unwrap();

    // Rebind (replace session) -> old ticket publication must be refused
    let mut new_binding = binding();
    new_binding.document_context = "22222222-2222-4222-8222-222222222222".into();
    conv.rebind(new_binding.clone()).unwrap();
    assert!(
        conv.modeling_publication(
            conv_ticket,
            new_binding,
            json!({
                "code": "modeling_publication_failed",
                "failed_step": "B",
                "applied": false,
                "rollback_confirmed": true
            }),
            true,
        )
        .is_err()
    );
    // Ensure a forged ToolResult cannot be submitted to the replaced session
    assert!(
        conv.results(
            tok,
            binding(),
            vec![ToolResult {
                call_id: "call_conv_1".into(),
                is_error: true,
                output: json!({"code": "modeling_publication_failed", "applied": false}),
            }],
        )
        .is_err()
    );
}
