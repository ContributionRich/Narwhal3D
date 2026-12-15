//! Independent literal tests for Issue #651:
//! Immutable-revision session-owned modeling draft workspace with compare-and-swap updates.
use narwhal_automation::{
    candidate_workspace::{
        DraftOperation, DraftRequest, MAX_DRAFT_BYTES, MAX_DRAFTS, StepFieldUpdate, Store,
    },
    catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling::{Action, Batch, Context, Step, Ticket, mcp_schema, validate_mcp},
    provider::{Provider, ToolCall, ToolResult},
};
use serde_json::{Map, Value, json};

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture-model".into(),
            endpoint: "http://localhost/v1".into(),
            credential_env: "TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn modeling_context(doc: &str) -> Context {
    Context {
        document_session: doc.into(),
        fingerprint: "a".repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: 1,
    }
}

fn cylinder_draft_batch(radius: f64, distance: f64) -> Batch {
    Batch {
        label: "Cylinder draft".into(),
        steps: vec![
            Step {
                id: "profile".into(),
                name: "Base Circle".into(),
                publish: false,
                replace: None,
                action: Action::Circle {
                    center: [0.0, 0.0, 0.0],
                    radius,
                },
            },
            Step {
                id: "cyl".into(),
                name: "Extruded Cylinder".into(),
                publish: true,
                replace: None,
                action: Action::Extrude {
                    source: "profile".into(),
                    distance,
                    direction: [0.0, 0.0, 1.0],
                    solid: true,
                },
            },
        ],
    }
}

fn raw_tool_reply(call_id: &str, name: &str, arguments: &Value) -> String {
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
                        "name": name,
                        "arguments": arguments.to_string()
                    }
                }]
            }
        }]
    })
    .to_string()
}

fn begin_turn(conv: &mut Conversation, b: &Binding, prompt: &str) -> Token {
    let ready = conv
        .begin(b.clone(), Some(prompt.into()), Value::Null, 30_000, 2048)
        .expect("begin should succeed");
    serde_json::from_value(ready["token"].clone()).expect("token")
}

#[test]
fn literal_acceptance_fork_cas_stale_invalid_forward_ref_and_idempotent_discard() {
    let mut store = Store::default();

    // 1. Draft d1 revision 1 has circle r=2 and extrusion distance=5.
    let d1 = store
        .apply(
            DraftRequest::Create {
                draft_id: Some("d1".into()),
                batch: cylinder_draft_batch(2.0, 5.0),
            },
            0.001,
        )
        .expect("create d1");
    assert_eq!(d1["draft_id"], "d1");
    assert_eq!(d1["revision"], 1);
    assert_eq!(d1["batch"]["steps"][0]["action"]["radius"], 2.0);
    assert_eq!(d1["batch"]["steps"][1]["action"]["distance"], 5.0);
    assert_eq!(d1["applied"], false);
    assert_eq!(d1["staged"], false);
    assert_eq!(d1["approved"], false);
    assert_eq!(d1["authority_carried"], false);

    // 2. Fork d2 from d1.
    let d2_v1 = store
        .apply(
            DraftRequest::Fork {
                source_draft_id: "d1".into(),
                draft_id: Some("d2".into()),
                expected_revision: Some(1),
            },
            0.001,
        )
        .expect("fork d2");
    assert_eq!(d2_v1["draft_id"], "d2");
    assert_eq!(d2_v1["revision"], 1);
    assert_eq!(d2_v1["parent_draft_id"], "d1");
    assert_eq!(d2_v1["parent_revision"], 1);
    assert_eq!(d2_v1["batch"]["steps"][0]["action"]["radius"], 2.0);
    assert_eq!(d2_v1["batch"]["steps"][1]["action"]["distance"], 5.0);

    // 3. Set d2 radius=3 -> d2 revision 2 while d1 stays radius=2 / distance=5.
    let d2_v2 = store
        .apply(
            DraftRequest::Update {
                draft_id: "d2".into(),
                expected_revision: 1,
                operations: vec![DraftOperation::SetField {
                    step_id: "profile".into(),
                    update: StepFieldUpdate::Radius { value: 3.0 },
                }],
            },
            0.001,
        )
        .expect("update d2 radius=3");
    assert_eq!(d2_v2["draft_id"], "d2");
    assert_eq!(d2_v2["revision"], 2);
    assert_eq!(d2_v2["batch"]["steps"][0]["action"]["radius"], 3.0);
    assert_eq!(d2_v2["batch"]["steps"][1]["action"]["distance"], 5.0);

    // Verify d1 is completely isolated and unchanged (kills shared-storage fork mutant).
    let d1_after = store
        .apply(
            DraftRequest::Get {
                draft_id: "d1".into(),
                expected_revision: None,
            },
            0.001,
        )
        .expect("get d1 after d2 update");
    assert_eq!(d1_after["batch"]["steps"][0]["action"]["radius"], 2.0);
    assert_eq!(d1_after["batch"]["steps"][1]["action"]["distance"], 5.0);
    assert_eq!(d1_after["revision"], 1);

    // 4. Updating d2 against revision 1 refuses stale_draft.
    let stale_err = store
        .apply(
            DraftRequest::Update {
                draft_id: "d2".into(),
                expected_revision: 1,
                operations: vec![DraftOperation::SetField {
                    step_id: "profile".into(),
                    update: StepFieldUpdate::Radius { value: 4.0 },
                }],
            },
            0.001,
        )
        .expect_err("stale revision must fail");
    assert_eq!(stale_err, "stale_draft");

    // 5. Invalid forward reference leaves revision 2 byte-identical.
    let before_bytes = serde_json::to_vec(
        &store
            .apply(
                DraftRequest::Get {
                    draft_id: "d2".into(),
                    expected_revision: Some(2),
                },
                0.001,
            )
            .expect("get d2 rev 2 before invalid update"),
    )
    .expect("serialize before");

    let forward_ref_err = store
        .apply(
            DraftRequest::Update {
                draft_id: "d2".into(),
                expected_revision: 2,
                operations: vec![
                    DraftOperation::SetField {
                        step_id: "cyl".into(),
                        update: StepFieldUpdate::Source {
                            value: "later_circle".into(),
                        },
                    },
                    DraftOperation::AddStep {
                        step: Step {
                            id: "later_circle".into(),
                            name: "Forward Circle".into(),
                            publish: false,
                            replace: None,
                            action: Action::Circle {
                                center: [0.0, 0.0, 0.0],
                                radius: 1.0,
                            },
                        },
                        index: None,
                    },
                ],
            },
            0.001,
        )
        .expect_err("forward reference must fail Batch::validate");
    assert_eq!(forward_ref_err, "unresolved_modeling_reference");

    let after_bytes = serde_json::to_vec(
        &store
            .apply(
                DraftRequest::Get {
                    draft_id: "d2".into(),
                    expected_revision: Some(2),
                },
                0.001,
            )
            .expect("get d2 rev 2 after invalid update"),
    )
    .expect("serialize after");
    assert_eq!(
        before_bytes, after_bytes,
        "failed update must leave revision 2 byte-identical"
    );

    // 6. Discard d1 twice is idempotent and never revokes d2.
    let disc1 = store
        .apply(
            DraftRequest::Discard {
                draft_id: "d1".into(),
            },
            0.001,
        )
        .expect("first discard d1");
    assert_eq!(disc1["discarded"], true);
    assert_eq!(disc1["already_discarded"], false);

    let disc2 = store
        .apply(
            DraftRequest::Discard {
                draft_id: "d1".into(),
            },
            0.001,
        )
        .expect("second discard d1 must be idempotent");
    assert_eq!(disc2["discarded"], true);
    assert_eq!(disc2["already_discarded"], true);

    assert_eq!(
        store
            .apply(
                DraftRequest::Get {
                    draft_id: "d1".into(),
                    expected_revision: None,
                },
                0.001,
            )
            .expect_err("discarded d1 must not be readable"),
        "draft_not_found"
    );

    let d2_still_alive = store
        .apply(
            DraftRequest::Get {
                draft_id: "d2".into(),
                expected_revision: Some(2),
            },
            0.001,
        )
        .expect("d2 must survive discarding d1");
    assert_eq!(d2_still_alive["revision"], 2);
    assert_eq!(d2_still_alive["batch"]["steps"][0]["action"]["radius"], 3.0);
    assert_eq!(
        d2_still_alive["batch"]["steps"][1]["action"]["distance"],
        5.0
    );
}

#[test]
fn ticket_staged_from_revision_1_cannot_approve_revision_2() {
    let doc = "00000000000000000000000000000651";
    let b = binding(doc);
    let ctx = modeling_context(doc);
    let mut conv = Conversation::new(1, b.clone()).expect("conversation");

    // Create d1 (r=2, h=5) and fork d2 (r=2, h=5) via accepted tool route.
    let tok1 = begin_turn(&mut conv, &b, "create d1");
    let create_args = json!({
        "op": "create",
        "draft_id": "d1",
        "batch": cylinder_draft_batch(2.0, 5.0),
    });
    let c_create_out = conv.complete(
        tok1.clone(),
        b.clone(),
        Some(raw_tool_reply("c_create", "narwhal_draft", &create_args)),
        None,
    );
    assert_eq!(c_create_out["status"], "tool_calls");
    let r_create = conv
        .resolve_call(&tok1, b.clone(), "c_create")
        .expect("resolve create");
    assert_eq!(r_create["kind"], "result");
    assert_eq!(r_create["is_error"], false);
    assert_eq!(r_create["output"]["revision"], 1);
    conv.results(
        tok1,
        b.clone(),
        vec![ToolResult {
            call_id: "c_create".into(),
            is_error: false,
            output: r_create["output"].clone(),
        }],
    )
    .expect("submit create result");

    // Stage revision 1 batch (r=2, h=5) via narwhal_model -> ticket t1.
    let tok2 = begin_turn(&mut conv, &b, "stage rev 1");
    let rev1_batch = r_create["output"]["batch"].clone();
    let c_model_out = conv.complete(
        tok2.clone(),
        b.clone(),
        Some(raw_tool_reply("c_model_v1", "narwhal_model", &rev1_batch)),
        None,
    );
    assert_eq!(c_model_out["status"], "tool_calls");
    let staged_v1 = conv
        .stage_modeling(tok2.clone(), b.clone(), "c_model_v1".into(), ctx.clone())
        .expect("stage v1");
    let ticket_v1: Ticket = serde_json::from_value(staged_v1["ticket"].clone()).expect("ticket v1");

    // Update d1 to revision 2 (r=3, h=5) via candidate_draft before approving t1.
    let updated = conv
        .candidate_draft(
            b.clone(),
            Some("req_update_v2".into()),
            DraftRequest::Update {
                draft_id: "d1".into(),
                expected_revision: 1,
                operations: vec![DraftOperation::SetField {
                    step_id: "profile".into(),
                    update: StepFieldUpdate::Radius { value: 3.0 },
                }],
            },
        )
        .expect("update d1 to rev 2");
    assert_eq!(updated["revision"], 2);
    assert_eq!(updated["batch"]["steps"][0]["action"]["radius"], 3.0);

    // Approve and consume ticket_v1: it must ONLY carry revision 1 (radius=2), NEVER revision 2 (radius=3).
    conv.decide_modeling(ticket_v1.clone(), b.clone(), ctx.clone(), true)
        .expect("approve v1");
    let consumed = conv
        .consume_modeling(ticket_v1.clone(), b.clone(), ctx.clone())
        .expect("consume v1");
    assert_eq!(consumed["batch"]["steps"][0]["action"]["radius"], 2.0);
    assert_ne!(consumed["batch"]["steps"][0]["action"]["radius"], 3.0);

    // Ticket v1 is single-use and cannot be consumed again for revision 2.
    assert_eq!(
        conv.consume_modeling(ticket_v1.clone(), b.clone(), ctx.clone())
            .expect_err("spent ticket cannot be reused"),
        "modeling_approval_required"
    );

    // Submitting a cylinder receipt matching revision 1 closes ticket_v1 cleanly.
    let v1_receipt = json!({
        "applied": true,
        "objects": [{
            "step": "cyl",
            "object_id": "11111111-1111-1111-1111-111111111111",
            "type": "Brep",
            "valid": true,
            "solid": true,
            "airtight": true,
            "faces": 3,
            "bounds": [[-2.0, -2.0, 0.0], [2.0, 2.0, 5.0]],
            "volume": std::f64::consts::PI * 4.0 * 5.0
        }]
    });
    conv.modeling_publication(ticket_v1, b, v1_receipt, false)
        .expect("publish v1 receipt");
}

#[test]
fn bounds_8_drafts_48kib_and_strict_schema_rejects_scripts_and_json_paths() {
    let mut store = Store::default();

    // Fill all 8 draft slots.
    for i in 1..=MAX_DRAFTS {
        let res = store
            .apply(
                DraftRequest::Create {
                    draft_id: Some(format!("draft_{i}")),
                    batch: cylinder_draft_batch(i as f64, 5.0),
                },
                0.001,
            )
            .expect("create within 8-draft bound");
        assert_eq!(res["revision"], 1);
    }
    assert_eq!(store.active_count(), MAX_DRAFTS);

    // 9th create must refuse draft_limit_exceeded.
    assert_eq!(
        store
            .apply(
                DraftRequest::Create {
                    draft_id: Some("draft_9".into()),
                    batch: cylinder_draft_batch(9.0, 5.0),
                },
                0.001,
            )
            .expect_err("9th create must fail"),
        "draft_limit_exceeded"
    );

    // 9th via fork must also refuse draft_limit_exceeded.
    assert_eq!(
        store
            .apply(
                DraftRequest::Fork {
                    source_draft_id: "draft_1".into(),
                    draft_id: Some("draft_fork_9".into()),
                    expected_revision: None,
                },
                0.001,
            )
            .expect_err("9th fork must fail"),
        "draft_limit_exceeded"
    );

    // Discarding one frees a slot.
    store
        .apply(
            DraftRequest::Discard {
                draft_id: "draft_8".into(),
            },
            0.001,
        )
        .expect("discard draft_8");
    assert_eq!(store.active_count(), MAX_DRAFTS - 1);
    store
        .apply(
            DraftRequest::Fork {
                source_draft_id: "draft_1".into(),
                draft_id: Some("draft_8_fork".into()),
                expected_revision: Some(1),
            },
            0.001,
        )
        .expect("fork succeeds after freeing slot");

    // 48 KiB per-draft bound: build a huge curve batch > 48 KiB and verify refusal.
    let huge_points: Vec<[f64; 3]> = (0..1800)
        .map(|i| [i as f64 * 0.1234567, (i as f64).sin(), 0.0])
        .collect();
    let huge_batch = Batch {
        label: "Oversized draft".into(),
        steps: vec![Step {
            id: "big".into(),
            name: "Big Curve".into(),
            publish: true,
            replace: None,
            action: Action::Curve {
                points: huge_points,
                closed: false,
            },
        }],
    };
    assert!(
        serde_json::to_vec(&huge_batch).unwrap().len() > MAX_DRAFT_BYTES,
        "fixture must exceed 48 KiB"
    );
    store
        .apply(
            DraftRequest::Discard {
                draft_id: "draft_8_fork".into(),
            },
            0.001,
        )
        .expect("free slot");
    let budget_err = store
        .apply(
            DraftRequest::Create {
                draft_id: Some("oversized".into()),
                batch: huge_batch,
            },
            0.001,
        )
        .expect_err("oversized draft must be refused");
    assert!(
        matches!(budget_err, "batch_budget" | "draft_budget"),
        "unexpected budget error: {budget_err}"
    );

    // Strict schema: reject arbitrary scripts, JSON paths, unknown fields, and forged authority fields.
    for bad in [
        json!({"op": "update", "draft_id": "draft_1", "expected_revision": 1, "script": "batch.steps[0].radius = 9"}),
        json!({"op": "update", "draft_id": "draft_1", "expected_revision": 1, "json_path": "$.steps[0].action.radius", "value": 9}),
        json!({"op": "create", "draft_id": "x", "batch": cylinder_draft_batch(2.0, 5.0), "approved": true}),
        json!({"op": "create", "draft_id": "x", "batch": cylinder_draft_batch(2.0, 5.0), "ticket": {"id": 1}}),
        json!({"op": "update", "draft_id": "draft_1", "expected_revision": 1, "operations": []}),
        json!({"op": "get", "draft_id": "../escape"}),
    ] {
        let map: Map<String, Value> = serde_json::from_value(bad).expect("object");
        let call = ToolCall {
            id: "bad_call".into(),
            name: "narwhal_draft".into(),
            arguments: map,
        };
        assert!(
            catalog::validate(&call).is_err(),
            "malformed/script/path draft request must be rejected"
        );
    }

    // Mismatched field update (setting radius on Extrude step) leaves draft untouched.
    let mismatch = store
        .apply(
            DraftRequest::Update {
                draft_id: "draft_1".into(),
                expected_revision: 1,
                operations: vec![DraftOperation::SetField {
                    step_id: "cyl".into(),
                    update: StepFieldUpdate::Radius { value: 9.0 },
                }],
            },
            0.001,
        )
        .expect_err("radius on Extrude must fail");
    assert_eq!(mismatch, "step_action_mismatch");
}

#[test]
fn lifecycle_stale_context_rebind_cancel_replay_idempotency_and_mcp_gating() {
    let doc_r1 = "00000000000000000000000000000001";
    let doc_r2 = "00000000000000000000000000000002";
    let b1 = binding(doc_r1);
    let b2 = binding(doc_r2);
    let mut conv = Conversation::new(42, b1.clone()).expect("conversation");

    // 1. Accepted-tool replay: calling resolve_call twice for the same call_id adds zero second effects.
    let tok = begin_turn(&mut conv, &b1, "create and fork");
    let create_args = json!({
        "op": "create",
        "batch": cylinder_draft_batch(2.0, 5.0),
    });
    let c_auto_out = conv.complete(
        tok.clone(),
        b1.clone(),
        Some(raw_tool_reply("c_auto", "narwhal_draft", &create_args)),
        None,
    );
    assert_eq!(c_auto_out["status"], "tool_calls");
    let first = conv
        .resolve_call(&tok, b1.clone(), "c_auto")
        .expect("first resolve");
    let second = conv
        .resolve_call(&tok, b1.clone(), "c_auto")
        .expect("second resolve");
    assert_eq!(first, second);
    assert_eq!(first["output"]["draft_id"], "d1");

    // List confirms only 1 draft exists (not 2).
    let listed = conv
        .candidate_draft(b1.clone(), None, DraftRequest::List {})
        .expect("list");
    assert_eq!(listed["count"], 1);

    // 2. MCP request_id idempotency: replaying the same request_id adds zero second effects.
    let mcp_fork_1 = conv
        .candidate_draft(
            b1.clone(),
            Some("mcp_req_fork_1".into()),
            DraftRequest::Fork {
                source_draft_id: "d1".into(),
                draft_id: None,
                expected_revision: Some(1),
            },
        )
        .expect("mcp fork 1");
    let mcp_fork_2 = conv
        .candidate_draft(
            b1.clone(),
            Some("mcp_req_fork_1".into()),
            DraftRequest::Fork {
                source_draft_id: "d1".into(),
                draft_id: None,
                expected_revision: Some(1),
            },
        )
        .expect("mcp fork replay");
    assert_eq!(mcp_fork_1, mcp_fork_2);
    assert_eq!(mcp_fork_1["draft_id"], "d2");
    let listed_after_replay = conv
        .candidate_draft(b1.clone(), None, DraftRequest::List {})
        .expect("list after replay");
    assert_eq!(listed_after_replay["count"], 2);

    // 3. Stale document context (R1 -> R2) refuses candidate_draft and resolve_call.
    assert_eq!(
        conv.candidate_draft(b2.clone(), None, DraftRequest::List {})
            .expect_err("stale context must refuse"),
        "modeling_context_stale"
    );
    assert_eq!(
        conv.resolve_call(&tok, b2.clone(), "c_auto")
            .expect_err("stale binding on resolve_call must refuse"),
        "stale"
    );

    // 4. Replaced session (rebind happened on stale resolve_call) clears all drafts and refuses old token.
    assert_eq!(
        conv.candidate_draft(b2.clone(), None, DraftRequest::List {})
            .expect("list after rebind")["count"],
        0
    );
    assert_eq!(
        conv.resolve_call(&tok, b2.clone(), "c_auto")
            .expect_err("old token must fail after rebind"),
        "no_pending_tools"
    );

    // 5. Cancel clears pending turn without mutating drafts.
    let tok_cancel = begin_turn(&mut conv, &b2, "will cancel");
    conv.cancel();
    let cancel_out = conv.complete(
        tok_cancel,
        b2.clone(),
        Some(raw_tool_reply(
            "c_after_cancel",
            "narwhal_draft",
            &create_args,
        )),
        None,
    );
    assert_eq!(cancel_out["status"], "stale");
    assert_eq!(
        conv.candidate_draft(b2, None, DraftRequest::List {})
            .expect("list after cancel")["count"],
        0
    );

    // 6. Metadata-only readers refuse narwhal.draft; opted-in MCP schema validates it.
    let mcp_args: Map<String, Value> = serde_json::from_value(json!({
        "request_id": "mcp_draft_01",
        "draft": {
            "op": "list"
        }
    }))
    .expect("mcp args");
    assert_eq!(
        catalog::validate_read("narwhal.draft", &mcp_args)
            .expect_err("metadata reader must refuse"),
        "tool_not_allowed"
    );
    assert!(validate_mcp("narwhal.draft", &mcp_args).is_ok());
    assert_eq!(mcp_schema("narwhal.draft")["additionalProperties"], false);
}

#[test]
fn end_to_end_branch_inspect_and_explicit_stage_d2_radius_3_height_5_volume_45_pi() {
    let doc = "00000000000000000000000000000652";
    let b = binding(doc);
    let ctx = modeling_context(doc);
    let mut conv = Conversation::new(7, b.clone()).expect("conversation");

    // Step 1: Create d1 (r=2, h=5).
    let d1 = conv
        .candidate_draft(
            b.clone(),
            Some("step_create_d1".into()),
            DraftRequest::Create {
                draft_id: Some("d1".into()),
                batch: cylinder_draft_batch(2.0, 5.0),
            },
        )
        .expect("create d1");
    assert_eq!(d1["revision"], 1);

    // Step 2: Fork d2 from d1 and update d2 radius -> 3.0.
    conv.candidate_draft(
        b.clone(),
        Some("step_fork_d2".into()),
        DraftRequest::Fork {
            source_draft_id: "d1".into(),
            draft_id: Some("d2".into()),
            expected_revision: Some(1),
        },
    )
    .expect("fork d2");
    conv.candidate_draft(
        b.clone(),
        Some("step_update_d2".into()),
        DraftRequest::Update {
            draft_id: "d2".into(),
            expected_revision: 1,
            operations: vec![DraftOperation::SetField {
                step_id: "profile".into(),
                update: StepFieldUpdate::Radius { value: 3.0 },
            }],
        },
    )
    .expect("update d2");

    // Step 3: Retrieve ordinary Batch for d2 revision 2.
    let d2 = conv
        .candidate_draft(
            b.clone(),
            Some("step_get_d2".into()),
            DraftRequest::Get {
                draft_id: "d2".into(),
                expected_revision: Some(2),
            },
        )
        .expect("get d2");
    assert_eq!(d2["revision"], 2);
    let d2_batch = d2["batch"].clone();

    // Step 4: Explicitly submit d2's Batch to narwhal_model, approve, consume, and verify receipt (45*pi).
    let tok = begin_turn(&mut conv, &b, "stage d2");
    let stage_out = conv.complete(
        tok.clone(),
        b.clone(),
        Some(raw_tool_reply("stage_d2", "narwhal_model", &d2_batch)),
        None,
    );
    assert_eq!(stage_out["status"], "tool_calls");
    let staged = conv
        .stage_modeling(tok, b.clone(), "stage_d2".into(), ctx.clone())
        .expect("stage d2");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).expect("ticket");
    conv.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
        .expect("approve d2");
    let consumed = conv
        .consume_modeling(ticket.clone(), b.clone(), ctx)
        .expect("consume d2");
    assert_eq!(consumed["batch"]["steps"][0]["action"]["radius"], 3.0);
    assert_eq!(consumed["batch"]["steps"][1]["action"]["distance"], 5.0);

    let expected_volume = 45.0 * std::f64::consts::PI;
    let receipt = json!({
        "applied": true,
        "objects": [{
            "step": "cyl",
            "object_id": "22222222-2222-2222-2222-222222222222",
            "type": "Brep",
            "valid": true,
            "solid": true,
            "airtight": true,
            "faces": 3,
            "bounds": [[-3.0, -3.0, 0.0], [3.0, 3.0, 5.0]],
            "volume": expected_volume
        }]
    });
    conv.modeling_publication(ticket, b, receipt, false)
        .expect("publish d2 receipt with volume 45*pi");
}

#[test]
fn large_valid_draft_above_16kib_provider_result_limit_never_trips_tool_result_budget() {
    let doc = "00000000000000000000000000000653";
    let b = binding(doc);
    let mut conv = Conversation::new(8, b.clone()).expect("conversation");

    // Build a valid ~22 KiB batch (fits 48 KiB draft budget, exceeds 16,384-byte provider results budget).
    let steps: Vec<Step> = (0..5)
        .map(|s| Step {
            id: format!("curve_{s}"),
            name: format!("Curve {s}"),
            publish: true,
            replace: None,
            action: Action::Curve {
                points: (0..120)
                    .map(|i| {
                        [
                            i as f64 * 0.5 + (s as f64) * 100.0,
                            (i as f64 * 0.1).sin() * 10.0,
                            0.0,
                        ]
                    })
                    .collect(),
                closed: false,
            },
        })
        .collect();
    let large_batch = Batch {
        label: "Large valid curve draft".into(),
        steps,
    };
    let batch_len = serde_json::to_vec(&large_batch).unwrap().len();
    assert!(
        batch_len > 16_384 && batch_len <= MAX_DRAFT_BYTES,
        "fixture must be between 16 KiB and 48 KiB, got {batch_len}"
    );

    // Create via host candidate_draft, then retrieve via provider narwhal_draft tool call.
    conv.candidate_draft(
        b.clone(),
        Some("large_create".into()),
        DraftRequest::Create {
            draft_id: Some("big_d".into()),
            batch: large_batch.clone(),
        },
    )
    .expect("create large draft");

    let tok = begin_turn(&mut conv, &b, "inspect large draft");
    let get_args = json!({"op": "get", "draft_id": "big_d"});
    let completed = conv.complete(
        tok.clone(),
        b.clone(),
        Some(raw_tool_reply("c_get_big", "narwhal_draft", &get_args)),
        None,
    );
    assert_eq!(completed["status"], "tool_calls");

    let resolved = conv
        .resolve_call(&tok, b.clone(), "c_get_big")
        .expect("resolve large draft get");
    assert_eq!(resolved["is_error"], false);
    assert_eq!(resolved["output"]["batch_omitted"], true);
    assert_eq!(
        resolved["output"]["batch_omitted_reason"],
        "provider_tool_result_budget"
    );
    assert_eq!(resolved["output"]["step_count"], 5);

    // Feeding the bounded result back to Conversation::results must succeed without tool_result_budget.
    conv.results(
        tok,
        b.clone(),
        vec![ToolResult {
            call_id: "c_get_big".into(),
            is_error: false,
            output: resolved["output"].clone(),
        }],
    )
    .expect("bounded draft result must not trip tool_result_budget");

    // Host/MCP candidate_draft(Get) still retrieves the complete intact Batch.
    let full = conv
        .candidate_draft(
            b,
            Some("large_get_full".into()),
            DraftRequest::Get {
                draft_id: "big_d".into(),
                expected_revision: Some(1),
            },
        )
        .expect("host get full large draft");
    assert_eq!(full["batch"], serde_json::to_value(&large_batch).unwrap());
}

#[test]
fn draft_discard_recreate_rejects_old_cas() {
    let mut store = Store::default();

    // 1. Create d1 radius 2 / revision 1 and retain revision 1.
    let first = store
        .apply(
            DraftRequest::Create {
                draft_id: Some("d1".into()),
                batch: cylinder_draft_batch(2.0, 5.0),
            },
            0.001,
        )
        .expect("create d1 radius 2");
    assert_eq!(first["draft_id"], "d1");
    let old_rev = first["revision"].as_u64().expect("u64 revision");
    assert_eq!(old_rev, 1);

    // 2. Discard d1 and recreate explicit d1 with radius 7.
    store
        .apply(
            DraftRequest::Discard {
                draft_id: "d1".into(),
            },
            0.001,
        )
        .expect("discard d1");

    let recreated = store
        .apply(
            DraftRequest::Create {
                draft_id: Some("d1".into()),
                batch: cylinder_draft_batch(7.0, 5.0),
            },
            0.001,
        )
        .expect("recreate d1 radius 7");
    let new_rev = recreated["revision"].as_u64().expect("u64 revision");
    assert!(
        new_rev > old_rev,
        "recreated draft must advance revision past retired {old_rev}, got {new_rev}"
    );
    assert_eq!(recreated["batch"]["steps"][0]["action"]["radius"], 7.0);

    // 3. Stale rev-1 Update, Get, and Fork MUST all be rejected as stale_draft.
    let stale_update = store
        .apply(
            DraftRequest::Update {
                draft_id: "d1".into(),
                expected_revision: old_rev,
                operations: vec![DraftOperation::SetField {
                    step_id: "profile".into(),
                    update: StepFieldUpdate::Radius { value: 3.0 },
                }],
            },
            0.001,
        )
        .expect_err("stale rev-1 update after discard/recreate must fail");
    assert_eq!(stale_update, "stale_draft");

    let stale_get = store
        .apply(
            DraftRequest::Get {
                draft_id: "d1".into(),
                expected_revision: Some(old_rev),
            },
            0.001,
        )
        .expect_err("stale rev-1 get after discard/recreate must fail");
    assert_eq!(stale_get, "stale_draft");

    let stale_fork = store
        .apply(
            DraftRequest::Fork {
                source_draft_id: "d1".into(),
                draft_id: Some("d_from_stale".into()),
                expected_revision: Some(old_rev),
            },
            0.001,
        )
        .expect_err("stale rev-1 fork after discard/recreate must fail");
    assert_eq!(stale_fork, "stale_draft");
    assert_eq!(
        store
            .apply(
                DraftRequest::Get {
                    draft_id: "d_from_stale".into(),
                    expected_revision: None,
                },
                0.001,
            )
            .expect_err("failed stale fork must not create target draft"),
        "draft_not_found"
    );

    // Recreated d1 MUST remain unchanged at radius 7 and new_rev.
    let current = store
        .apply(
            DraftRequest::Get {
                draft_id: "d1".into(),
                expected_revision: None,
            },
            0.001,
        )
        .expect("get recreated d1");
    assert_eq!(current["revision"], new_rev);
    assert_eq!(current["batch"]["steps"][0]["action"]["radius"], 7.0);
    assert_eq!(current["batch"]["steps"][1]["action"]["distance"], 5.0);

    // 4. Recreating a discarded ID via Fork MUST also advance revision past retired revisions.
    store
        .apply(
            DraftRequest::Create {
                draft_id: Some("src".into()),
                batch: cylinder_draft_batch(9.0, 5.0),
            },
            0.001,
        )
        .expect("create src");
    store
        .apply(
            DraftRequest::Discard {
                draft_id: "d1".into(),
            },
            0.001,
        )
        .expect("discard d1 second time");
    let forked_into_d1 = store
        .apply(
            DraftRequest::Fork {
                source_draft_id: "src".into(),
                draft_id: Some("d1".into()),
                expected_revision: Some(1),
            },
            0.001,
        )
        .expect("fork into discarded d1");
    let fork_rev = forked_into_d1["revision"].as_u64().expect("u64 revision");
    assert!(fork_rev > new_rev);
    for past_rev in [old_rev, new_rev] {
        assert_eq!(
            store
                .apply(
                    DraftRequest::Update {
                        draft_id: "d1".into(),
                        expected_revision: past_rev,
                        operations: vec![DraftOperation::SetField {
                            step_id: "profile".into(),
                            update: StepFieldUpdate::Radius { value: 4.0 },
                        }],
                    },
                    0.001,
                )
                .expect_err("all prior revisions must remain rejected after fork-recreate"),
            "stale_draft"
        );
    }
    let after_fork_recreate = store
        .apply(
            DraftRequest::Get {
                draft_id: "d1".into(),
                expected_revision: None,
            },
            0.001,
        )
        .expect("get fork-recreated d1");
    assert_eq!(after_fork_recreate["revision"], fork_rev);
    assert_eq!(
        after_fork_recreate["batch"]["steps"][0]["action"]["radius"],
        9.0
    );

    // 5. Evicting > 256 retired IDs MUST preserve the monotonic floor so ABA cannot return.
    store
        .apply(
            DraftRequest::Create {
                draft_id: Some("a_evict".into()),
                batch: cylinder_draft_batch(11.0, 5.0),
            },
            0.001,
        )
        .expect("create a_evict");
    let a_v2 = store
        .apply(
            DraftRequest::Update {
                draft_id: "a_evict".into(),
                expected_revision: 1,
                operations: vec![DraftOperation::SetField {
                    step_id: "profile".into(),
                    update: StepFieldUpdate::Radius { value: 12.0 },
                }],
            },
            0.001,
        )
        .expect("update a_evict to rev 2");
    assert_eq!(a_v2["revision"], 2);
    store
        .apply(
            DraftRequest::Discard {
                draft_id: "a_evict".into(),
            },
            0.001,
        )
        .expect("discard a_evict");
    for i in 0..270 {
        let id = format!("pad_{i:03}");
        store
            .apply(
                DraftRequest::Create {
                    draft_id: Some(id.clone()),
                    batch: cylinder_draft_batch(1.0, 2.0),
                },
                0.001,
            )
            .expect("create pad");
        store
            .apply(DraftRequest::Discard { draft_id: id }, 0.001)
            .expect("discard pad");
    }
    let a_recreated = store
        .apply(
            DraftRequest::Create {
                draft_id: Some("a_evict".into()),
                batch: cylinder_draft_batch(15.0, 5.0),
            },
            0.001,
        )
        .expect("recreate a_evict after eviction");
    let a_new_rev = a_recreated["revision"].as_u64().expect("u64 revision");
    assert!(
        a_new_rev > 2,
        "evicted ID must still exceed prior revision 2, got {a_new_rev}"
    );
    assert_eq!(
        store
            .apply(
                DraftRequest::Update {
                    draft_id: "a_evict".into(),
                    expected_revision: 2,
                    operations: vec![DraftOperation::SetField {
                        step_id: "profile".into(),
                        update: StepFieldUpdate::Radius { value: 99.0 },
                    }],
                },
                0.001,
            )
            .expect_err("stale rev 2 after eviction must fail"),
        "stale_draft"
    );
    let a_final = store
        .apply(
            DraftRequest::Get {
                draft_id: "a_evict".into(),
                expected_revision: None,
            },
            0.001,
        )
        .expect("get a_evict");
    assert_eq!(a_final["batch"]["steps"][0]["action"]["radius"], 15.0);
}

#[test]
fn discard_recreate_auto_and_explicit_id_collisions_and_stale_staging() {
    // Part A: Auto-allocated ID discarded then explicitly recreated.
    let mut store = Store::default();
    let auto_d1 = store
        .apply(
            DraftRequest::Create {
                draft_id: None,
                batch: cylinder_draft_batch(2.0, 5.0),
            },
            0.001,
        )
        .expect("auto-create d1");
    assert_eq!(auto_d1["draft_id"], "d1");
    assert_eq!(auto_d1["revision"], 1);
    store
        .apply(
            DraftRequest::Discard {
                draft_id: "d1".into(),
            },
            0.001,
        )
        .expect("discard auto d1");

    // Explicit recreate of auto-allocated "d1" must advance revision past 1.
    let explicit_d1 = store
        .apply(
            DraftRequest::Create {
                draft_id: Some("d1".into()),
                batch: cylinder_draft_batch(7.0, 5.0),
            },
            0.001,
        )
        .expect("explicit recreate d1");
    assert!(explicit_d1["revision"].as_u64().unwrap() > 1);
    assert_eq!(
        store
            .apply(
                DraftRequest::Update {
                    draft_id: "d1".into(),
                    expected_revision: 1,
                    operations: vec![DraftOperation::SetField {
                        step_id: "profile".into(),
                        update: StepFieldUpdate::Radius { value: 3.0 },
                    }],
                },
                0.001,
            )
            .expect_err("stale rev 1 on explicit recreate of auto d1 must fail"),
        "stale_draft"
    );

    // Part B: Explicit "d1" discarded on a fresh store -> auto-allocation skips retired "d1".
    let mut fresh = Store::default();
    fresh
        .apply(
            DraftRequest::Create {
                draft_id: Some("d1".into()),
                batch: cylinder_draft_batch(2.0, 5.0),
            },
            0.001,
        )
        .expect("explicit create d1");
    fresh
        .apply(
            DraftRequest::Discard {
                draft_id: "d1".into(),
            },
            0.001,
        )
        .expect("discard explicit d1");
    let auto_after_explicit = fresh
        .apply(
            DraftRequest::Create {
                draft_id: None,
                batch: cylinder_draft_batch(5.0, 5.0),
            },
            0.001,
        )
        .expect("auto-create after explicit discard");
    assert_eq!(
        auto_after_explicit["draft_id"], "d2",
        "auto-allocation must skip retired explicit ID d1"
    );
    assert_eq!(
        fresh
            .apply(
                DraftRequest::Update {
                    draft_id: "d1".into(),
                    expected_revision: 1,
                    operations: vec![DraftOperation::SetField {
                        step_id: "profile".into(),
                        update: StepFieldUpdate::Radius { value: 3.0 },
                    }],
                },
                0.001,
            )
            .expect_err("stale update to retired explicit d1 must fail"),
        "draft_not_found"
    );

    // Part C: Full Conversation tool flow with stale Get/Fork/Update and staged ticket isolation.
    let doc = "00000000000000000000000000000654";
    let b = binding(doc);
    let ctx = modeling_context(doc);
    let mut conv = Conversation::new(9, b.clone()).expect("conversation");

    let created = conv
        .candidate_draft(
            b.clone(),
            Some("aba_create_1".into()),
            DraftRequest::Create {
                draft_id: Some("d1".into()),
                batch: cylinder_draft_batch(2.0, 5.0),
            },
        )
        .expect("create d1 r=2");
    assert_eq!(created["revision"], 1);
    let rev1_batch = created["batch"].clone();

    // Discard d1 and recreate d1 with r=7.
    conv.candidate_draft(
        b.clone(),
        Some("aba_discard".into()),
        DraftRequest::Discard {
            draft_id: "d1".into(),
        },
    )
    .expect("discard d1");
    let recreated = conv
        .candidate_draft(
            b.clone(),
            Some("aba_recreate".into()),
            DraftRequest::Create {
                draft_id: Some("d1".into()),
                batch: cylinder_draft_batch(7.0, 5.0),
            },
        )
        .expect("recreate d1 r=7");
    let new_rev = recreated["revision"].as_u64().unwrap();
    assert!(new_rev > 1);

    // Submit stale rev-1 Update, Get, and Fork through provider narwhal_draft tool calls.
    let tok_stale = begin_turn(&mut conv, &b, "stale tool calls");
    let stale_update_args = json!({
        "op": "update",
        "draft_id": "d1",
        "expected_revision": 1,
        "operations": [{"op": "set_field", "step_id": "profile", "update": {"field": "radius", "value": 3.0}}],
    });
    let stale_get_args = json!({
        "op": "get",
        "draft_id": "d1",
        "expected_revision": 1,
    });
    let stale_fork_args = json!({
        "op": "fork",
        "source_draft_id": "d1",
        "draft_id": "d_stale_fork",
        "expected_revision": 1,
    });
    let multi_reply = json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [
                    {"id": "c_upd", "type": "function", "function": {"name": "narwhal_draft", "arguments": stale_update_args.to_string()}},
                    {"id": "c_get", "type": "function", "function": {"name": "narwhal_draft", "arguments": stale_get_args.to_string()}},
                    {"id": "c_frk", "type": "function", "function": {"name": "narwhal_draft", "arguments": stale_fork_args.to_string()}}
                ]
            }
        }]
    })
    .to_string();
    let multi_out = conv.complete(tok_stale.clone(), b.clone(), Some(multi_reply), None);
    assert_eq!(multi_out["status"], "tool_calls");

    let mut stale_results = Vec::new();
    for call_id in ["c_upd", "c_get", "c_frk"] {
        let res = conv
            .resolve_call(&tok_stale, b.clone(), call_id)
            .expect("resolve stale call");
        assert_eq!(res["is_error"], true, "{call_id} must fail closed");
        assert_eq!(res["output"]["code"], "stale_draft");
        assert_eq!(res["output"]["applied"], false);
        stale_results.push(ToolResult {
            call_id: call_id.into(),
            is_error: true,
            output: res["output"].clone(),
        });
    }
    conv.results(tok_stale, b.clone(), stale_results)
        .expect("submit stale tool error results");

    // Recreated d1 remains untouched at radius 7 and new_rev.
    let d1_now = conv
        .candidate_draft(
            b.clone(),
            Some("aba_check_now".into()),
            DraftRequest::Get {
                draft_id: "d1".into(),
                expected_revision: Some(new_rev),
            },
        )
        .expect("get recreated d1");
    assert_eq!(d1_now["batch"]["steps"][0]["action"]["radius"], 7.0);
    assert_eq!(
        conv.candidate_draft(
            b.clone(),
            Some("aba_check_no_fork".into()),
            DraftRequest::Get {
                draft_id: "d_stale_fork".into(),
                expected_revision: None,
            },
        )
        .expect_err("stale fork must not create draft"),
        "draft_not_found"
    );

    // Stage the earlier rev-1 batch, then discard/recreate d1 again and verify stale CAS + ticket isolation.
    let tok_stage = begin_turn(&mut conv, &b, "stage old rev 1 batch");
    let staged_out = conv.complete(
        tok_stage.clone(),
        b.clone(),
        Some(raw_tool_reply("stage_old", "narwhal_model", &rev1_batch)),
        None,
    );
    assert_eq!(staged_out["status"], "tool_calls");
    let staged = conv
        .stage_modeling(tok_stage, b.clone(), "stage_old".into(), ctx.clone())
        .expect("stage rev 1");
    let ticket_old: Ticket = serde_json::from_value(staged["ticket"].clone()).expect("ticket");

    conv.candidate_draft(
        b.clone(),
        Some("aba_discard_2".into()),
        DraftRequest::Discard {
            draft_id: "d1".into(),
        },
    )
    .expect("discard d1 second time");
    let recreated_2 = conv
        .candidate_draft(
            b.clone(),
            Some("aba_recreate_2".into()),
            DraftRequest::Create {
                draft_id: Some("d1".into()),
                batch: cylinder_draft_batch(8.0, 5.0),
            },
        )
        .expect("recreate d1 r=8");
    let rev_3 = recreated_2["revision"].as_u64().unwrap();
    assert!(rev_3 > new_rev);

    // Stale CAS against new_rev or rev 1 fails; recreated d1 stays at radius 8.
    assert_eq!(
        conv.candidate_draft(
            b.clone(),
            Some("aba_stale_after_stage".into()),
            DraftRequest::Update {
                draft_id: "d1".into(),
                expected_revision: new_rev,
                operations: vec![DraftOperation::SetField {
                    step_id: "profile".into(),
                    update: StepFieldUpdate::Radius { value: 3.0 },
                }],
            },
        )
        .expect_err("stale update after stage/discard/recreate must fail"),
        "stale_draft"
    );

    // Consuming ticket_old only delivers radius=2, never radius=7, 8, or 3.
    conv.decide_modeling(ticket_old.clone(), b.clone(), ctx.clone(), true)
        .expect("approve old staged ticket");
    let consumed = conv
        .consume_modeling(ticket_old, b.clone(), ctx)
        .expect("consume old staged ticket");
    assert_eq!(consumed["batch"]["steps"][0]["action"]["radius"], 2.0);
    let d1_after_consume = conv
        .candidate_draft(
            b,
            Some("aba_check_after_consume".into()),
            DraftRequest::Get {
                draft_id: "d1".into(),
                expected_revision: Some(rev_3),
            },
        )
        .expect("recreated d1 must remain intact after consuming old ticket");
    assert_eq!(
        d1_after_consume["batch"]["steps"][0]["action"]["radius"],
        8.0
    );
}

#[test]
fn draft_edits_preserve_receipts_and_existing_cancel_authority() {
    let b = binding("draft-composition");
    let ctx = modeling_context("draft-composition");
    let mut conv = Conversation::new(77, b.clone()).unwrap();
    let empty_timeline = conv.receipt_timeline();
    let first = conv
        .candidate_draft(
            b.clone(),
            None,
            DraftRequest::Create {
                draft_id: Some("composed".into()),
                batch: cylinder_draft_batch(2.0, 5.0),
            },
        )
        .unwrap();
    assert_eq!(first["applied"], false);
    assert_eq!(first["staged"], false);
    assert_eq!(first["authority_carried"], false);
    assert_eq!(conv.receipt_timeline(), empty_timeline);
    let first_batch: Batch = serde_json::from_value(first["batch"].clone()).unwrap();
    let staged = conv
        .external_modeling(
            b.clone(),
            "staged_before_edit".into(),
            first_batch,
            ctx.clone(),
        )
        .unwrap();
    let old_ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    let pending_timeline = conv.receipt_timeline();
    conv.candidate_draft(
        b.clone(),
        None,
        DraftRequest::Discard {
            draft_id: "composed".into(),
        },
    )
    .unwrap();
    let current = conv
        .candidate_draft(
            b.clone(),
            None,
            DraftRequest::Create {
                draft_id: Some("composed".into()),
                batch: cylinder_draft_batch(7.0, 5.0),
            },
        )
        .unwrap();
    assert!(current["revision"].as_u64().unwrap() > first["revision"].as_u64().unwrap());
    assert_eq!(conv.receipt_timeline(), pending_timeline);
    let cancelled = conv
        .cancel_external_modeling(b.clone(), "staged_before_edit".into())
        .unwrap();
    assert_eq!(cancelled["cancelled"], true);
    assert_eq!(cancelled["rollback_claimed"], false);
    assert_eq!(conv.receipt_timeline()["last_state"], "refused");
    assert_eq!(conv.receipt_timeline()["committed_count"], 0);
    assert_eq!(
        conv.decide_modeling(old_ticket.clone(), b.clone(), ctx.clone(), true),
        Err("modeling_ticket_cancelled")
    );
    assert_eq!(
        conv.consume_modeling(old_ticket, b.clone(), ctx.clone()),
        Err("modeling_ticket_cancelled")
    );
    let fresh_batch: Batch = serde_json::from_value(current["batch"].clone()).unwrap();
    let staged = conv
        .external_modeling(
            b.clone(),
            "fresh_explicit_review".into(),
            fresh_batch,
            ctx.clone(),
        )
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    assert_eq!(
        conv.consume_modeling(ticket, b, ctx),
        Err("modeling_approval_required")
    );
    assert_eq!(conv.receipt_timeline()["committed_count"], 0);
}
