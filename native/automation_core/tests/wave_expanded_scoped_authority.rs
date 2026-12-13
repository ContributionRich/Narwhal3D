//! Independent literal tests for local-host-only scoped modeling authority
//! (Issue #653), including Build-mode restriction, revision invalidation,
//! revocation, terminal consumption, read-only refusal, lifecycle controls,
//! and C ABI JSON dispatch.

use narwhal_automation::{
    conversation::{Binding, Config, Conversation, Token},
    modeling::{Action, Batch, Context, Mode, Step, Ticket},
    narwhal_workflow_json,
    provider::Provider,
    resume_capsule::{ResumeCapsule, ResumeDocumentState},
    scoped_authority::{MAX_SCOPE_OUTPUTS, MAX_SCOPE_SOURCES, ScopeGrantSpec},
};
use serde_json::{Value, json};

const UUID_A: &str = "11111111-1111-4111-8111-111111111111";
const UUID_B: &str = "22222222-2222-4222-8222-222222222222";
const UUID_OUT_1: &str = "33333333-3333-4333-8333-333333333333";
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";
const DOC_SESSION: &str = "doc-scoped-authority-653";
const FP_R1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const FP_R2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn binding(doc: &str, allow_reads: bool) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::Openai,
            model: "test-model".into(),
            endpoint: "http://127.0.0.1:9/v1".into(),
            credential_env: "NARWHAL_TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads,
    }
}

fn context(doc: &str, fp: &str, undo_top_serial: u64) -> Context {
    Context {
        document_session: doc.into(),
        fingerprint: fp.into(),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial,
    }
}

fn transform_step(id: &str, source: &str, replace: Option<&str>, publish: bool) -> Step {
    Step {
        id: id.into(),
        name: format!("step_{id}"),
        publish,
        replace: replace.map(str::to_owned),
        action: Action::Transform {
            source: source.into(),
            translation: [10.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            center: [0.0, 0.0, 0.0],
            rotation_degrees: 0.0,
            axis: [0.0, 0.0, 1.0],
        },
    }
}

fn cylinder_step(id: &str, publish: bool) -> Step {
    Step {
        id: id.into(),
        name: format!("cyl_{id}"),
        publish,
        replace: None,
        action: Action::Cylinder {
            center: [0.0, 0.0, 0.0],
            radius: 5.0,
            height: 20.0,
        },
    }
}

fn box_step(id: &str, publish: bool) -> Step {
    Step {
        id: id.into(),
        name: format!("box_{id}"),
        publish,
        replace: None,
        action: Action::Box {
            origin: [0.0, 0.0, 0.0],
            size: [10.0, 10.0, 10.0],
        },
    }
}

fn provider_model_reply(call_id: &str, batch: &Batch) -> String {
    json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": "narwhal_model",
                        "arguments": serde_json::to_string(batch).unwrap(),
                    }
                }]
            }
        }]
    })
    .to_string()
}

fn begin_and_propose(c: &mut Conversation, b: &Binding, call_id: &str, batch: &Batch) -> Token {
    let begun = c
        .begin(
            b.clone(),
            Some("transform part".into()),
            Value::Null,
            30_000,
            1024,
        )
        .unwrap();
    let token: Token = serde_json::from_value(begun["token"].clone()).unwrap();
    let completed = c.complete(
        token.clone(),
        b.clone(),
        Some(provider_model_reply(call_id, batch)),
        None,
    );
    assert_eq!(completed["status"], "tool_calls", "{completed}");
    token
}

fn transform_receipt(step_id: &str, object_id: &str, undo_serial: u64) -> Value {
    json!({
        "applied": true,
        "undo_serial": undo_serial,
        "objects": [{
            "step": step_id,
            "object_id": object_id,
            "type": "Brep",
            "valid": true,
            "solid": true,
            "airtight": true,
            "volume": 1570.7963267948965,
            "bounds": [[5.0, -5.0, 0.0], [15.0, 5.0, 20.0]],
        }]
    })
}

fn ffi_exchange(handle: u64, payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut output = vec![0u8; 524_288];
    let size = unsafe {
        narwhal_workflow_json(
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

/// Independent literal acceptance:
/// Local grant sources=[A], replacements=[], operations=[transform], max_outputs=1:
/// - copy transform(A) passes (both Review and Build),
/// - replace A refuses with exact offending step and UUID (even in Build mode!),
/// - reading B refuses with exact offending step and UUID (even in Build mode!),
/// - second published output refuses with exact offending step and counts,
/// - disallowed operation refuses with exact offending step and operation.
#[test]
fn literal_acceptance_envelope_holds_in_review_and_build_modes() {
    for mode in [Mode::Review, Mode::Build] {
        let b = binding(DOC_SESSION, true);
        let ctx = context(DOC_SESSION, FP_R1, 1);

        // 1. Copy transform(A) -> PASSES
        {
            let mut c = Conversation::new(1, b.clone()).unwrap();
            c.modeling_mode(mode).unwrap();
            let granted = c
                .set_modeling_scope(
                    b.clone(),
                    ScopeGrantSpec {
                        sources: vec![UUID_A.into()],
                        replacements: vec![],
                        operations: vec!["transform".into()],
                        max_outputs: 1,
                        context: ctx.clone(),
                    },
                )
                .unwrap();
            assert_eq!(granted["status"], "modeling_scope_set");
            assert_eq!(granted["revision"], 1);
            assert_eq!(granted["grant"]["image_permission"], false);
            assert_eq!(granted["grant"]["export_permission"], false);

            let copy_batch = Batch {
                label: "copy_a".into(),
                steps: vec![transform_step("copy_a", UUID_A, None, true)],
            };
            let tok = begin_and_propose(&mut c, &b, "call_copy_a", &copy_batch);
            let staged = c
                .stage_modeling(tok, b.clone(), "call_copy_a".into(), ctx.clone())
                .unwrap();
            let expected_status = if mode == Mode::Build {
                "modeling_approved"
            } else {
                "modeling_review_required"
            };
            assert_eq!(staged["status"], expected_status);
            assert_eq!(staged["scope_revision"], 1);
            let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
            if mode == Mode::Review {
                let decided = c
                    .decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
                    .unwrap();
                assert_eq!(decided["status"], "modeling_approved");
            }
            let consumed = c
                .consume_modeling(ticket.clone(), b.clone(), ctx.clone())
                .unwrap();
            assert_eq!(consumed["status"], "modeling_consumed");
            let pub_res = c
                .modeling_publication(
                    ticket.clone(),
                    b.clone(),
                    transform_receipt("copy_a", UUID_OUT_1, 2),
                    false,
                )
                .unwrap();
            assert_eq!(pub_res["status"], "modeling_recorded");
        }

        // 2. Replace A -> REFUSES with exact offending step and UUID (even in Build!)
        {
            let mut c = Conversation::new(2, b.clone()).unwrap();
            c.modeling_mode(mode).unwrap();
            c.set_modeling_scope(
                b.clone(),
                ScopeGrantSpec {
                    sources: vec![UUID_A.into()],
                    replacements: vec![],
                    operations: vec!["transform".into()],
                    max_outputs: 1,
                    context: ctx.clone(),
                },
            )
            .unwrap();

            let replace_batch = Batch {
                label: "replace_a".into(),
                steps: vec![transform_step("replace_step_1", UUID_A, Some(UUID_A), true)],
            };
            let tok = begin_and_propose(&mut c, &b, "call_replace_a", &replace_batch);
            let staged = c
                .stage_modeling(tok, b.clone(), "call_replace_a".into(), ctx.clone())
                .unwrap();
            assert_eq!(
                staged["status"], "modeling_rejected",
                "replace A must be refused in {mode:?}: {staged}"
            );
            assert_eq!(
                staged["result"]["output"]["code"],
                "modeling_scope_replacement_denied"
            );
            assert_eq!(staged["result"]["output"]["applied"], false);
            assert_eq!(
                staged["result"]["output"]["offending_step"],
                "replace_step_1"
            );
            assert_eq!(staged["result"]["output"]["offending_uuid"], UUID_A);
            assert_eq!(
                staged["violation"]["code"],
                "modeling_scope_replacement_denied"
            );
            assert_eq!(staged["violation"]["offending_step"], "replace_step_1");
            assert_eq!(staged["violation"]["offending_uuid"], UUID_A);
            assert_eq!(
                c.public_state()["cad_state"]["modeling"]["applied_batches"],
                0
            );
        }

        // 3. Reading B -> REFUSES with exact offending step and UUID B
        {
            let mut c = Conversation::new(3, b.clone()).unwrap();
            c.modeling_mode(mode).unwrap();
            c.set_modeling_scope(
                b.clone(),
                ScopeGrantSpec {
                    sources: vec![UUID_A.into()],
                    replacements: vec![],
                    operations: vec!["transform".into()],
                    max_outputs: 1,
                    context: ctx.clone(),
                },
            )
            .unwrap();

            let read_b_batch = Batch {
                label: "read_b".into(),
                steps: vec![transform_step("read_b_step", UUID_B, None, true)],
            };
            let tok = begin_and_propose(&mut c, &b, "call_read_b", &read_b_batch);
            let staged = c
                .stage_modeling(tok, b.clone(), "call_read_b".into(), ctx.clone())
                .unwrap();
            assert_eq!(staged["status"], "modeling_rejected");
            assert_eq!(
                staged["result"]["output"]["code"],
                "modeling_scope_source_denied"
            );
            assert_eq!(staged["result"]["output"]["offending_step"], "read_b_step");
            assert_eq!(staged["result"]["output"]["offending_uuid"], UUID_B);
            assert_eq!(staged["result"]["output"]["applied"], false);
        }

        // 4. Second published output -> REFUSES with exact offending step & output_count=2
        {
            let mut c = Conversation::new(4, b.clone()).unwrap();
            c.modeling_mode(mode).unwrap();
            c.set_modeling_scope(
                b.clone(),
                ScopeGrantSpec {
                    sources: vec![UUID_A.into()],
                    replacements: vec![],
                    operations: vec!["transform".into()],
                    max_outputs: 1,
                    context: ctx.clone(),
                },
            )
            .unwrap();

            let two_out_batch = Batch {
                label: "two_outputs".into(),
                steps: vec![
                    transform_step("out_1", UUID_A, None, true),
                    transform_step("out_2", UUID_A, None, true),
                ],
            };
            let tok = begin_and_propose(&mut c, &b, "call_two_out", &two_out_batch);
            let staged = c
                .stage_modeling(tok, b.clone(), "call_two_out".into(), ctx.clone())
                .unwrap();
            assert_eq!(staged["status"], "modeling_rejected");
            assert_eq!(
                staged["result"]["output"]["code"],
                "modeling_scope_output_limit"
            );
            assert_eq!(staged["result"]["output"]["offending_step"], "out_2");
            assert_eq!(staged["result"]["output"]["output_count"], 2);
            assert_eq!(staged["result"]["output"]["max_outputs"], 1);
            assert_eq!(staged["result"]["output"]["applied"], false);
        }

        // 5. Disallowed operation -> REFUSES with exact offending step & operation
        {
            let mut c = Conversation::new(5, b.clone()).unwrap();
            c.modeling_mode(mode).unwrap();
            c.set_modeling_scope(
                b.clone(),
                ScopeGrantSpec {
                    sources: vec![UUID_A.into()],
                    replacements: vec![],
                    operations: vec!["transform".into()],
                    max_outputs: 1,
                    context: ctx.clone(),
                },
            )
            .unwrap();

            let bad_op_batch = Batch {
                label: "disallowed_box".into(),
                steps: vec![box_step("box_1", true)],
            };
            let tok = begin_and_propose(&mut c, &b, "call_bad_op", &bad_op_batch);
            let staged = c
                .stage_modeling(tok, b.clone(), "call_bad_op".into(), ctx.clone())
                .unwrap();
            assert_eq!(staged["status"], "modeling_rejected");
            assert_eq!(
                staged["result"]["output"]["code"],
                "modeling_scope_operation_denied"
            );
            assert_eq!(staged["result"]["output"]["offending_step"], "box_1");
            assert_eq!(staged["result"]["output"]["offending_operation"], "box");
            assert_eq!(staged["result"]["output"]["applied"], false);
        }
    }
}

/// An empty source set permits new construction only (including in-batch
/// references to unpublished intermediate steps) and refuses any existing UUID.
#[test]
fn empty_sources_permits_new_construction_only() {
    let b = binding(DOC_SESSION, true);
    let ctx = context(DOC_SESSION, FP_R1, 1);

    let mut c = Conversation::new(10, b.clone()).unwrap();
    c.modeling_mode(Mode::Build).unwrap();
    let granted = c
        .set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: vec![],
                replacements: vec![],
                operations: vec!["cylinder".into(), "transform".into()],
                max_outputs: 1,
                context: ctx.clone(),
            },
        )
        .unwrap();
    assert_eq!(granted["grant"]["new_construction_only"], true);

    // New cylinder + in-batch transform of unpublished intermediate passes.
    let new_batch = Batch {
        label: "new_cyl".into(),
        steps: vec![
            cylinder_step("base_cyl", false),
            transform_step("moved_cyl", "base_cyl", None, true),
        ],
    };
    let tok = begin_and_propose(&mut c, &b, "call_new_cyl", &new_batch);
    let staged = c
        .stage_modeling(tok, b.clone(), "call_new_cyl".into(), ctx.clone())
        .unwrap();
    assert_eq!(staged["status"], "modeling_approved");

    // Referencing existing document UUID_A fails even though transform is allowed.
    let mut c2 = Conversation::new(11, b.clone()).unwrap();
    c2.modeling_mode(Mode::Build).unwrap();
    c2.set_modeling_scope(
        b.clone(),
        ScopeGrantSpec {
            sources: vec![],
            replacements: vec![],
            operations: vec!["cylinder".into(), "transform".into()],
            max_outputs: 1,
            context: ctx.clone(),
        },
    )
    .unwrap();
    let ref_existing = Batch {
        label: "ref_a".into(),
        steps: vec![transform_step("ref_step", UUID_A, None, true)],
    };
    let tok2 = begin_and_propose(&mut c2, &b, "call_ref_a", &ref_existing);
    let staged2 = c2
        .stage_modeling(tok2, b.clone(), "call_ref_a".into(), ctx.clone())
        .unwrap();
    assert_eq!(staged2["status"], "modeling_rejected");
    assert_eq!(
        staged2["result"]["output"]["code"],
        "modeling_scope_source_denied"
    );
    assert_eq!(staged2["result"]["output"]["offending_step"], "ref_step");
    assert_eq!(staged2["result"]["output"]["offending_uuid"], UUID_A);
}

/// Changing scope revision 1 -> 2 invalidates an approved-but-unconsumed request;
/// revocation also invalidates unconsumed grants; a consumed outcome stays terminal
/// and cannot be replayed.
#[test]
fn revision_change_and_revocation_invalidate_unconsumed_but_consumed_stays_terminal() {
    let b = binding(DOC_SESSION, true);
    let ctx = context(DOC_SESSION, FP_R1, 1);

    // 1. Revision 1 -> 2 invalidates approved-but-unconsumed Build ticket at consume.
    {
        let mut c = Conversation::new(20, b.clone()).unwrap();
        c.modeling_mode(Mode::Build).unwrap();
        let g1 = c
            .set_modeling_scope(
                b.clone(),
                ScopeGrantSpec {
                    sources: vec![UUID_A.into()],
                    replacements: vec![],
                    operations: vec!["transform".into()],
                    max_outputs: 1,
                    context: ctx.clone(),
                },
            )
            .unwrap();
        assert_eq!(g1["revision"], 1);

        let batch = Batch {
            label: "copy_a".into(),
            steps: vec![transform_step("copy_a", UUID_A, None, true)],
        };
        let tok = begin_and_propose(&mut c, &b, "call_rev_1", &batch);
        let staged = c
            .stage_modeling(tok, b.clone(), "call_rev_1".into(), ctx.clone())
            .unwrap();
        assert_eq!(staged["status"], "modeling_approved");
        assert_eq!(staged["scope_revision"], 1);
        let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();

        // Update scope grant to revision 2 BEFORE consume.
        let g2 = c
            .set_modeling_scope(
                b.clone(),
                ScopeGrantSpec {
                    sources: vec![UUID_A.into()],
                    replacements: vec![],
                    operations: vec!["transform".into()],
                    max_outputs: 1,
                    context: ctx.clone(),
                },
            )
            .unwrap();
        assert_eq!(g2["revision"], 2);

        let err = c
            .consume_modeling(ticket.clone(), b.clone(), ctx.clone())
            .unwrap_err();
        assert_eq!(err, "modeling_scope_revision_changed");
        // Terminal error result recorded; replay stays spent.
        let result = c.modeling_result(ticket.clone()).unwrap();
        assert_eq!(result["result"]["is_error"], true);
        assert_eq!(
            result["result"]["output"]["code"],
            "modeling_scope_revision_changed"
        );
        assert_eq!(result["result"]["output"]["applied"], false);
        assert_eq!(
            c.consume_modeling(ticket, b.clone(), ctx.clone())
                .unwrap_err(),
            "modeling_ticket_spent"
        );
    }

    // 2. Revocation invalidates approved-but-unconsumed ticket at consume.
    {
        let mut c = Conversation::new(21, b.clone()).unwrap();
        c.modeling_mode(Mode::Build).unwrap();
        c.set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: vec![UUID_A.into()],
                replacements: vec![],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx.clone(),
            },
        )
        .unwrap();

        let batch = Batch {
            label: "copy_a".into(),
            steps: vec![transform_step("copy_a", UUID_A, None, true)],
        };
        let tok = begin_and_propose(&mut c, &b, "call_revoke_1", &batch);
        let staged = c
            .stage_modeling(tok, b.clone(), "call_revoke_1".into(), ctx.clone())
            .unwrap();
        let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();

        let revoked = c.revoke_modeling_scope(b.clone()).unwrap();
        assert_eq!(revoked["status"], "modeling_scope_revoked");
        assert_eq!(revoked["revoked"], true);
        assert_eq!(revoked["revision"], 2);

        let err = c
            .consume_modeling(ticket.clone(), b.clone(), ctx.clone())
            .unwrap_err();
        assert_eq!(err, "modeling_scope_revoked");
        assert_eq!(
            c.consume_modeling(ticket, b.clone(), ctx.clone())
                .unwrap_err(),
            "modeling_ticket_spent"
        );
    }

    // 3. Consumed outcome stays terminal and cannot be replayed after revision change or revoke.
    {
        let mut c = Conversation::new(22, b.clone()).unwrap();
        c.modeling_mode(Mode::Build).unwrap();
        c.set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: vec![UUID_A.into()],
                replacements: vec![],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx.clone(),
            },
        )
        .unwrap();

        let batch = Batch {
            label: "copy_a".into(),
            steps: vec![transform_step("copy_a", UUID_A, None, true)],
        };
        let tok = begin_and_propose(&mut c, &b, "call_consumed_1", &batch);
        let staged = c
            .stage_modeling(tok, b.clone(), "call_consumed_1".into(), ctx.clone())
            .unwrap();
        let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();

        let consumed = c
            .consume_modeling(ticket.clone(), b.clone(), ctx.clone())
            .unwrap();
        assert_eq!(consumed["status"], "modeling_consumed");

        // Revoking after consume must not allow re-consuming or break publication recording.
        c.revoke_modeling_scope(b.clone()).unwrap();
        assert_eq!(
            c.consume_modeling(ticket.clone(), b.clone(), ctx.clone())
                .unwrap_err(),
            "modeling_approval_required"
        );

        let recorded = c
            .modeling_publication(
                ticket.clone(),
                b.clone(),
                transform_receipt("copy_a", UUID_OUT_1, 2),
                false,
            )
            .unwrap();
        assert_eq!(recorded["status"], "modeling_recorded");

        // Re-consuming or re-publishing after finish is permanently refused.
        assert_eq!(
            c.consume_modeling(ticket.clone(), b.clone(), ctx.clone())
                .unwrap_err(),
            "modeling_ticket_spent"
        );
        assert_eq!(
            c.modeling_publication(
                ticket.clone(),
                b.clone(),
                transform_receipt("copy_a", UUID_OUT_1, 2),
                false,
            )
            .unwrap_err(),
            "modeling_publication_spent"
        );
        let final_result = c.modeling_result(ticket).unwrap();
        assert_eq!(final_result["result"]["is_error"], false);
        assert_eq!(final_result["result"]["output"]["applied"], true);
    }
}

/// Read-only readers and providers cannot set a scope grant, and image/export
/// permissions cannot be encoded in a scope grant.
#[test]
fn read_only_and_provider_cannot_set_grant_and_no_image_or_export_permission() {
    let ctx = context(DOC_SESSION, FP_R1, 1);
    let read_only = binding(DOC_SESSION, false);
    let mut c = Conversation::new(30, read_only.clone()).unwrap();
    let err = c
        .set_modeling_scope(
            read_only.clone(),
            ScopeGrantSpec {
                sources: vec![UUID_A.into()],
                replacements: vec![],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx.clone(),
            },
        )
        .unwrap_err();
    assert_eq!(err, "modeling_scope_not_authorized");
    assert_eq!(c.modeling_scope_state()["active"], false);

    // Provider tool reply attempting to call a scope-setting tool is refused.
    let b = binding(DOC_SESSION, true);
    let mut c2 = Conversation::new(31, b.clone()).unwrap();
    let begun = c2
        .begin(
            b.clone(),
            Some("set scope".into()),
            Value::Null,
            30_000,
            1024,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(begun["token"].clone()).unwrap();
    let provider_attack = json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "attack_1",
                    "type": "function",
                    "function": {
                        "name": "narwhal_set_modeling_scope",
                        "arguments": "{\"sources\":[]}"
                    }
                }]
            }
        }]
    })
    .to_string();
    let completed = c2.complete(tok, b.clone(), Some(provider_attack), None);
    assert_eq!(completed["status"], "failed");
    assert_eq!(completed["code"], "unsupported_tool");
    assert_eq!(c2.modeling_scope_state()["active"], false);

    // MCP validation also rejects any scope-setting tool name.
    assert_eq!(
        narwhal_automation::modeling::validate_mcp(
            "narwhal.set_modeling_scope",
            &serde_json::Map::new()
        )
        .unwrap_err(),
        "tool_not_allowed"
    );

    // Image capture and export are never valid scope operations.
    for forbidden_op in [
        "export",
        "narwhal_export",
        "capture_view",
        "narwhal_capture_view",
    ] {
        let err = c2
            .set_modeling_scope(
                b.clone(),
                ScopeGrantSpec {
                    sources: vec![],
                    replacements: vec![],
                    operations: vec![forbidden_op.into()],
                    max_outputs: 1,
                    context: ctx.clone(),
                },
            )
            .unwrap_err();
        assert_eq!(err, "invalid_scope_operation", "op {forbidden_op}");
    }
}

/// Strict schema validation, subset invariants, size limits, and stale document checks.
#[test]
fn strict_validation_limits_and_stale_document_refusal() {
    let b = binding(DOC_SESSION, true);
    let ctx_r1 = context(DOC_SESSION, FP_R1, 1);
    let ctx_r2 = context(DOC_SESSION, FP_R2, 1);
    let mut c = Conversation::new(40, b.clone()).unwrap();

    // Unknown field rejected by serde(deny_unknown_fields).
    let bad_json = json!({
        "sources": [],
        "replacements": [],
        "operations": ["transform"],
        "max_outputs": 1,
        "context": ctx_r1,
        "extra_field": true
    });
    assert!(serde_json::from_value::<ScopeGrantSpec>(bad_json).is_err());

    // Replacement not in sources refused.
    assert_eq!(
        c.set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: vec![UUID_A.into()],
                replacements: vec![UUID_B.into()],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx_r1.clone(),
            },
        )
        .unwrap_err(),
        "scope_replacement_not_in_sources"
    );

    // Nil UUID refused.
    assert_eq!(
        c.set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: vec![NIL_UUID.into()],
                replacements: vec![],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx_r1.clone(),
            },
        )
        .unwrap_err(),
        "invalid_scope_source"
    );

    // Duplicate source UUID refused (case-insensitively).
    assert_eq!(
        c.set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: vec![UUID_A.into(), UUID_A.to_ascii_uppercase()],
                replacements: vec![],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx_r1.clone(),
            },
        )
        .unwrap_err(),
        "duplicate_scope_source"
    );

    // max_outputs == 0 and > MAX_SCOPE_OUTPUTS refused.
    for bad_max in [0, MAX_SCOPE_OUTPUTS + 1] {
        assert_eq!(
            c.set_modeling_scope(
                b.clone(),
                ScopeGrantSpec {
                    sources: vec![],
                    replacements: vec![],
                    operations: vec!["cylinder".into()],
                    max_outputs: bad_max,
                    context: ctx_r1.clone(),
                },
            )
            .unwrap_err(),
            "invalid_scope_max_outputs"
        );
    }

    // Over-limit sources refused.
    let too_many_sources: Vec<String> = (0..=MAX_SCOPE_SOURCES)
        .map(|i| format!("11111111-1111-4111-8111-{i:012x}"))
        .collect();
    assert_eq!(
        c.set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: too_many_sources,
                replacements: vec![],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx_r1.clone(),
            },
        )
        .unwrap_err(),
        "scope_source_limit"
    );

    // Context fingerprint R1 -> R2 refused at staging.
    c.set_modeling_scope(
        b.clone(),
        ScopeGrantSpec {
            sources: vec![UUID_A.into()],
            replacements: vec![],
            operations: vec!["transform".into()],
            max_outputs: 1,
            context: ctx_r1.clone(),
        },
    )
    .unwrap();
    let batch = Batch {
        label: "copy_a".into(),
        steps: vec![transform_step("copy_a", UUID_A, None, true)],
    };
    let tok = begin_and_propose(&mut c, &b, "call_stale_fp", &batch);
    let staged = c
        .stage_modeling(tok, b.clone(), "call_stale_fp".into(), ctx_r2)
        .unwrap();
    assert_eq!(staged["status"], "modeling_rejected");
    assert_eq!(
        staged["result"]["output"]["code"],
        "modeling_scope_context_mismatch"
    );
    assert_eq!(staged["result"]["output"]["applied"], false);
}

/// Lifecycle controls: rebind/session replacement, cancel, duplicate call_id,
/// partial-publication failure, and authority-free resume capsule.
#[test]
fn lifecycle_rebind_cancel_duplicate_failure_and_resume_capsule() {
    let b = binding(DOC_SESSION, true);
    let ctx = context(DOC_SESSION, FP_R1, 1);

    // 1. Cancel clears active scope grant and prevents publishing queued operation.
    {
        let mut c = Conversation::new(50, b.clone()).unwrap();
        c.modeling_mode(Mode::Build).unwrap();
        c.set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: vec![UUID_A.into()],
                replacements: vec![],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx.clone(),
            },
        )
        .unwrap();
        let batch = Batch {
            label: "copy_a".into(),
            steps: vec![transform_step("copy_a", UUID_A, None, true)],
        };
        let tok = begin_and_propose(&mut c, &b, "call_cancel", &batch);
        let staged = c
            .stage_modeling(tok, b.clone(), "call_cancel".into(), ctx.clone())
            .unwrap();
        let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();

        c.cancel();
        assert_eq!(c.modeling_scope_state()["active"], false);
        assert_eq!(
            c.consume_modeling(ticket, b.clone(), ctx.clone())
                .unwrap_err(),
            "stale_modeling_ticket"
        );
    }

    // 2. Rebind (session replacement) clears scope grant and refuses old binding/tickets.
    {
        let mut c = Conversation::new(51, b.clone()).unwrap();
        c.set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: vec![UUID_A.into()],
                replacements: vec![],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx.clone(),
            },
        )
        .unwrap();
        let b2 = binding("doc-other-session", true);
        c.rebind(b2).unwrap();
        assert_eq!(c.modeling_scope_state()["active"], false);
        assert_eq!(
            c.revoke_modeling_scope(b.clone()).unwrap_err(),
            "modeling_context_stale"
        );
    }

    // 3. Partial-publication failure stays terminal and cannot be replayed.
    {
        let mut c = Conversation::new(52, b.clone()).unwrap();
        c.modeling_mode(Mode::Build).unwrap();
        c.set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: vec![UUID_A.into()],
                replacements: vec![],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx.clone(),
            },
        )
        .unwrap();
        let batch = Batch {
            label: "copy_a".into(),
            steps: vec![transform_step("copy_a", UUID_A, None, true)],
        };
        let tok = begin_and_propose(&mut c, &b, "call_partial_fail", &batch);
        let staged = c
            .stage_modeling(tok, b.clone(), "call_partial_fail".into(), ctx.clone())
            .unwrap();
        let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
        c.consume_modeling(ticket.clone(), b.clone(), ctx.clone())
            .unwrap();
        c.modeling_publication(
            ticket.clone(),
            b.clone(),
            json!({"code": "modeling_publication_failed", "applied": false, "rollback_confirmed": true}),
            true,
        )
        .unwrap();
        assert_eq!(
            c.consume_modeling(ticket.clone(), b.clone(), ctx.clone())
                .unwrap_err(),
            "modeling_ticket_spent"
        );
        let res = c.modeling_result(ticket).unwrap();
        assert_eq!(res["result"]["is_error"], true);
        assert_eq!(res["result"]["output"]["applied"], false);
    }

    // 4. Resume capsule carries zero scope grant, zero Build mode, zero tickets.
    {
        let mut c = Conversation::new(53, b.clone()).unwrap();
        c.modeling_mode(Mode::Build).unwrap();
        c.set_modeling_scope(
            b.clone(),
            ScopeGrantSpec {
                sources: vec![UUID_A.into()],
                replacements: vec![UUID_A.into()],
                operations: vec!["transform".into()],
                max_outputs: 1,
                context: ctx.clone(),
            },
        )
        .unwrap();
        let capsule = c
            .export_resume_capsule(
                Some(FP_R1.into()),
                Some("Millimeters".into()),
                Some(1),
                vec![],
            )
            .unwrap();
        let capsule_json = capsule.to_json().unwrap();
        assert!(!capsule_json.contains(UUID_A));
        let parsed = ResumeCapsule::parse_json(&capsule_json).unwrap();

        let mut c_resumed = Conversation::new(54, b.clone()).unwrap();
        c_resumed
            .resume_from_capsule(
                b.clone(),
                parsed,
                ResumeDocumentState {
                    document_context: DOC_SESSION.into(),
                    document_fingerprint: FP_R1.into(),
                    units: "Millimeters".into(),
                    undo_top_serial: Some(1),
                    existing_object_ids: vec![],
                    existing_object_ids_complete: Some(true),
                    current_read_verified: true,
                },
            )
            .unwrap();
        assert_eq!(c_resumed.modeling_scope_state()["active"], false);
    }
}

/// End-to-end C ABI (`narwhal_workflow_json`) dispatch for scoped authority,
/// including exact offending step/UUID on external modeling refusal.
#[test]
fn ffi_dispatch_round_trip_and_external_modeling_violation_payload() {
    let b = binding(DOC_SESSION, true);
    let ctx = context(DOC_SESSION, FP_R1, 1);

    let created = ffi_exchange(0, json!({"op": "create", "binding": b}));
    assert_eq!(created["status"], "created");
    let handle = created["handle"].as_u64().unwrap();

    let set_resp = ffi_exchange(
        handle,
        json!({
            "op": "set_modeling_scope",
            "binding": b,
            "grant": {
                "sources": [UUID_A],
                "replacements": [],
                "operations": ["transform"],
                "max_outputs": 1,
                "context": ctx,
            }
        }),
    );
    assert_eq!(set_resp["status"], "modeling_scope_set");
    assert_eq!(set_resp["revision"], 1);

    let state_resp = ffi_exchange(handle, json!({"op": "modeling_scope_state"}));
    assert_eq!(state_resp["status"], "modeling_scope_state");
    assert_eq!(state_resp["active"], true);
    assert_eq!(state_resp["revision"], 1);

    // External modeling attempt replacing UUID_A is refused with exact violation details.
    let ext_refused = ffi_exchange(
        handle,
        json!({
            "op": "external_modeling",
            "binding": b,
            "request_id": "mcp-req-replace-a",
            "batch": Batch {
                label: "ext_replace_a".into(),
                steps: vec![transform_step("ext_step_replace", UUID_A, Some(UUID_A), true)],
            },
            "context": ctx,
        }),
    );
    assert_eq!(ext_refused["status"], "failed");
    assert_eq!(ext_refused["code"], "modeling_scope_replacement_denied");
    assert_eq!(
        ext_refused["violation"]["offending_step"],
        "ext_step_replace"
    );
    assert_eq!(ext_refused["violation"]["offending_uuid"], UUID_A);
    assert_eq!(ext_refused["diagnostic"]["category"], "permission_denied");

    // An unrelated non-scope FFI error immediately following a scope violation
    // must NOT carry a stale `violation` payload.
    let stale_binding = binding("doc-other-stale", true);
    let non_scope_err = ffi_exchange(
        handle,
        json!({
            "op": "external_modeling",
            "binding": stale_binding,
            "request_id": "mcp-req-stale-binding",
            "batch": Batch {
                label: "stale_binding_batch".into(),
                steps: vec![transform_step("stale_step", UUID_A, None, true)],
            },
            "context": ctx,
        }),
    );
    assert_eq!(non_scope_err["status"], "failed");
    assert_eq!(non_scope_err["code"], "modeling_context_stale");
    assert!(
        non_scope_err.get("violation").is_none(),
        "stale violation leaked onto non-scope error: {non_scope_err}"
    );

    let bogus_ticket_err = ffi_exchange(
        handle,
        json!({
            "op": "consume_modeling",
            "ticket": {
                "owner": {"conversation": handle, "generation": 999, "request": 1},
                "call_id": "nonexistent",
                "serial": 1,
            },
            "binding": b,
            "current": ctx,
        }),
    );
    assert_eq!(bogus_ticket_err["status"], "failed");
    assert_eq!(bogus_ticket_err["code"], "stale_modeling_ticket");
    assert!(
        bogus_ticket_err.get("violation").is_none(),
        "stale violation leaked onto stale_modeling_ticket: {bogus_ticket_err}"
    );

    let revoke_resp = ffi_exchange(handle, json!({"op": "revoke_modeling_scope", "binding": b}));
    assert_eq!(revoke_resp["status"], "modeling_scope_revoked");
    assert_eq!(revoke_resp["revoked"], true);
    assert_eq!(revoke_resp["revision"], 2);

    let closed = ffi_exchange(handle, json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
}

#[test]
fn scope_revocation_is_terminal_and_recorded_in_timeline() {
    let b = binding(DOC_SESSION, true);
    let ctx = context(DOC_SESSION, FP_R1, 1);
    let mut c = Conversation::new(653874, b.clone()).unwrap();
    c.modeling_mode(Mode::Build).unwrap();
    c.set_modeling_scope(
        b.clone(),
        ScopeGrantSpec {
            sources: vec![UUID_A.into()],
            replacements: vec![],
            operations: vec!["transform".into()],
            max_outputs: 1,
            context: ctx.clone(),
        },
    )
    .unwrap();
    let batch = Batch {
        label: "revocation".into(),
        steps: vec![transform_step("copy", UUID_A, None, true)],
    };
    let token = begin_and_propose(&mut c, &b, "scope_revoked", &batch);
    let staged = c
        .stage_modeling(token, b.clone(), "scope_revoked".into(), ctx.clone())
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    c.revoke_modeling_scope(b.clone()).unwrap();
    assert_eq!(
        c.consume_modeling(ticket.clone(), b.clone(), ctx.clone())
            .unwrap_err(),
        "modeling_scope_revoked"
    );
    let timeline = c.receipt_timeline().to_string();
    assert!(timeline.contains("scope_refused"), "{timeline}");
    assert!(timeline.contains("modeling_scope_revoked"), "{timeline}");
    assert_eq!(
        c.modeling_result(ticket.clone()).unwrap()["result"]["is_error"],
        true
    );
    assert_eq!(
        c.consume_modeling(ticket, b, ctx).unwrap_err(),
        "modeling_ticket_spent"
    );
    assert_eq!(c.receipt_timeline().to_string(), timeline);
}
