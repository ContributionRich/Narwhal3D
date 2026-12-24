// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent literal acceptance tests for Issue #652:
//! Explicit multi-batch modeling workflow coordinator with owner-visible
//! checkpoints, publisher-confirmed cross-node output alias binding, lost
//! publication polling, idempotent acknowledgements, and foreign-edit refusal.

use narwhal_automation::{
    conversation::{Binding, Config, Conversation},
    modeling::{Action, Batch, Context, Mode, Step, Ticket},
    narwhal_workflow_json,
    provider::Provider,
    workflow_checkpoints::{MAX_NODES, OutputAlias, WorkflowNodeSpec, WorkflowSpec},
};
use serde_json::{Value, json};

const OUTPUT_CAPACITY: usize = 524_288;
const DOC_SESSION: &str = "doc-workflow-checkpoints-652";
const FP_R1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const FP_R2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const FP_R3: &str = "3333333333333333333333333333333333333333333333333333333333333333";
const FP_R4: &str = "4444444444444444444444444444444444444444444444444444444444444444";
const FP_FOREIGN: &str = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";

const UUID_PROFILE: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const UUID_BODY: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const UUID_FINISH: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

fn binding(doc: &str, allow_reads: bool) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture-workflow".into(),
            endpoint: "http://127.0.0.1:9/v1".into(),
            credential_env: "TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads,
    }
}

fn ctx(doc: &str, fp: &str, undo_top_serial: u64) -> Context {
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

fn rpc(handle: u64, value: Value) -> Value {
    let raw = serde_json::to_vec(&value).unwrap();
    let mut output = vec![0u8; OUTPUT_CAPACITY];
    let size = unsafe {
        narwhal_workflow_json(
            handle,
            raw.as_ptr(),
            raw.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(
        size > 0 && (size as usize) <= output.len(),
        "FFI call failed: size={size}"
    );
    serde_json::from_slice(&output[..size as usize]).unwrap()
}

fn closed_profile_node() -> WorkflowNodeSpec {
    WorkflowNodeSpec {
        id: "profile".into(),
        depends_on: vec![],
        aliases: vec![],
        batch: Batch {
            label: "Create closed profile curve".into(),
            steps: vec![Step {
                id: "curve".into(),
                name: "ProfileCurve".into(),
                publish: true,
                replace: None,
                action: Action::Curve {
                    points: vec![
                        [0.0, 0.0, 0.0],
                        [10.0, 0.0, 0.0],
                        [10.0, 10.0, 0.0],
                        [0.0, 10.0, 0.0],
                    ],
                    closed: true,
                },
            }],
        },
        constraints: None,
        checkpoint_note: Some("Verify closed planar profile curve before extruding".into()),
    }
}

fn extrude_body_node() -> WorkflowNodeSpec {
    WorkflowNodeSpec {
        id: "body".into(),
        depends_on: vec!["profile".into()],
        aliases: vec![OutputAlias {
            alias: "profile_curve".into(),
            from_node: "profile".into(),
            from_step: "curve".into(),
        }],
        batch: Batch {
            label: "Extrude profile into solid body".into(),
            steps: vec![Step {
                id: "solid_body".into(),
                name: "ExtrudedBody".into(),
                publish: true,
                replace: None,
                action: Action::Extrude {
                    source: "profile_curve".into(),
                    distance: 12.0,
                    direction: [0.0, 0.0, 1.0],
                    solid: true,
                },
            }],
        },
        constraints: None,
        checkpoint_note: Some("Inspect solid body before beveling".into()),
    }
}

fn bevel_finish_node() -> WorkflowNodeSpec {
    WorkflowNodeSpec {
        id: "finish".into(),
        depends_on: vec!["body".into()],
        aliases: vec![OutputAlias {
            alias: "body_solid".into(),
            from_node: "body".into(),
            from_step: "solid_body".into(),
        }],
        batch: Batch {
            label: "Bevel solid body edges".into(),
            steps: vec![Step {
                id: "beveled_body".into(),
                name: "BeveledBody".into(),
                publish: true,
                replace: None,
                action: Action::Bevel {
                    source: "body_solid".into(),
                    size: 0.75,
                    chamfer: false,
                    edges: None,
                },
            }],
        },
        constraints: None,
        checkpoint_note: None,
    }
}

fn three_node_workflow(id: &str) -> WorkflowSpec {
    WorkflowSpec {
        workflow_id: id.into(),
        label: "Profile extrude and bevel".into(),
        nodes: vec![
            closed_profile_node(),
            extrude_body_node(),
            bevel_finish_node(),
        ],
    }
}

fn profile_receipt(undo_serial: u64) -> Value {
    json!({
        "applied": true,
        "undo_serial": undo_serial,
        "objects": [{
            "step": "curve",
            "object_id": UUID_PROFILE,
            "valid": true,
            "type": "NurbsCurve",
            "degree": 3,
            "closed": true,
            "planar": true,
            "profile_usable_for_solid": true,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 0.0]]
        }]
    })
}

fn body_receipt(undo_serial: u64) -> Value {
    json!({
        "applied": true,
        "undo_serial": undo_serial,
        "objects": [{
            "step": "solid_body",
            "object_id": UUID_BODY,
            "valid": true,
            "type": "Brep",
            "solid": true,
            "airtight": true,
            "volume": 1200.0,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 12.0]]
        }]
    })
}

fn finish_receipt(undo_serial: u64) -> Value {
    json!({
        "applied": true,
        "undo_serial": undo_serial,
        "objects": [{
            "step": "beveled_body",
            "object_id": UUID_FINISH,
            "valid": true,
            "type": "Brep",
            "solid": true,
            "airtight": true,
            "volume": 1185.0,
            "bounds": [[0.0, 0.0, 0.0], [10.0, 10.0, 12.0]]
        }]
    })
}

fn ticket_from(staged: &Value) -> Ticket {
    serde_json::from_value(staged["ticket"].clone()).unwrap()
}

fn commit_profile(
    conv: &mut Conversation,
    b: &Binding,
    wf_id: &str,
    c1: &Context,
    c2: &Context,
) -> Value {
    let staged = conv
        .workflow_stage_node(
            b.clone(),
            wf_id,
            "profile",
            "req-profile".into(),
            c1.clone(),
        )
        .unwrap();
    let ticket = ticket_from(&staged);
    conv.workflow_decide_node(
        b.clone(),
        wf_id,
        "profile",
        Some(ticket.clone()),
        c1.clone(),
        true,
    )
    .unwrap();
    conv.workflow_consume_node(b.clone(), wf_id, "profile", ticket, c1.clone())
        .unwrap();
    conv.workflow_record_publication(
        b.clone(),
        wf_id,
        "profile",
        "req-profile",
        profile_receipt(11),
        false,
        Some(c2.clone()),
    )
    .unwrap()
}

#[test]
fn literal_three_node_workflow_checkpoints_bind_aliases_only_on_confirmed_receipts() {
    let b = binding(DOC_SESSION, true);
    let c1 = ctx(DOC_SESSION, FP_R1, 10);
    let c2 = ctx(DOC_SESSION, FP_R2, 11);
    let c3 = ctx(DOC_SESSION, FP_R3, 12);
    let c4 = ctx(DOC_SESSION, FP_R4, 13);

    let mut conv = Conversation::new(1, b.clone()).unwrap();
    // Even if Build mode was enabled on the session, multi-batch workflow
    // nodes still pause at owner-visible checkpoints.
    conv.modeling_mode(Mode::Build).unwrap();

    let created = conv
        .workflow_create(b.clone(), three_node_workflow("wf-happy"), c1.clone())
        .unwrap();
    assert_eq!(created["status"], "awaiting_checkpoint");
    assert_eq!(created["ready"], json!(["profile"]));
    assert_eq!(created["published_count"], 0);
    assert_eq!(created["undo_count"], 0);
    assert_eq!(created["single_transaction"], false);
    assert_eq!(created["one_undo_per_committed_node"], true);
    assert!(!created.to_string().contains(FP_R1));

    // Commit profile.
    let staged_profile = conv
        .workflow_stage_node(
            b.clone(),
            "wf-happy",
            "profile",
            "req-profile".into(),
            c1.clone(),
        )
        .unwrap();
    assert_eq!(staged_profile["gate_status"], "modeling_review_required");
    let profile_ticket = ticket_from(&staged_profile);
    conv.workflow_decide_node(
        b.clone(),
        "wf-happy",
        "profile",
        Some(profile_ticket.clone()),
        c1.clone(),
        true,
    )
    .unwrap();
    let consumed_profile = conv
        .workflow_consume_node(b.clone(), "wf-happy", "profile", profile_ticket, c1)
        .unwrap();
    assert_eq!(consumed_profile["node_status"], "unknown");
    assert_eq!(consumed_profile["ready"], json!([]));

    let after_profile = conv
        .workflow_record_publication(
            b.clone(),
            "wf-happy",
            "profile",
            "req-profile",
            profile_receipt(11),
            false,
            Some(c2.clone()),
        )
        .unwrap();

    assert_eq!(after_profile["status"], "awaiting_checkpoint");
    assert_eq!(after_profile["ready"], json!(["body"]));
    assert_eq!(after_profile["published_count"], 1);
    assert_eq!(after_profile["committed_nodes"], json!(["profile"]));
    assert_eq!(after_profile["undo_count"], 1);
    assert_eq!(after_profile["undo_records"][0]["undo_serial"], 11);
    assert_eq!(
        after_profile["published_outputs"]["profile"]["curve"],
        UUID_PROFILE
    );
    assert_eq!(after_profile["nodes"][1]["execution_count"], 0);
    assert_eq!(after_profile["nodes"][2]["execution_count"], 0);
    assert!(!after_profile.to_string().contains(FP_R2));

    // Stage body: verify alias "profile_curve" materialized to UUID_PROFILE.
    let staged_body = conv
        .workflow_stage_node(b.clone(), "wf-happy", "body", "req-body".into(), c2.clone())
        .unwrap();
    assert_eq!(
        staged_body["batch"]["steps"][0]["action"]["source"],
        UUID_PROFILE
    );
    let body_ticket = ticket_from(&staged_body);
    conv.workflow_decide_node(
        b.clone(),
        "wf-happy",
        "body",
        Some(body_ticket.clone()),
        c2.clone(),
        true,
    )
    .unwrap();
    conv.workflow_consume_node(b.clone(), "wf-happy", "body", body_ticket, c2)
        .unwrap();
    let after_body = conv
        .workflow_record_publication(
            b.clone(),
            "wf-happy",
            "body",
            "req-body",
            body_receipt(12),
            false,
            Some(c3.clone()),
        )
        .unwrap();
    assert_eq!(after_body["status"], "awaiting_checkpoint");
    assert_eq!(after_body["ready"], json!(["finish"]));
    assert_eq!(after_body["published_count"], 2);
    assert_eq!(after_body["undo_count"], 2);
    assert_eq!(after_body["checkpoints"][0]["owner_continued"], true);
    assert_eq!(after_body["checkpoints"][0]["continued_node_id"], "body");

    // Stage finish: verify alias "body_solid" materialized to UUID_BODY.
    let staged_finish = conv
        .workflow_stage_node(
            b.clone(),
            "wf-happy",
            "finish",
            "req-finish".into(),
            c3.clone(),
        )
        .unwrap();
    assert_eq!(
        staged_finish["batch"]["steps"][0]["action"]["source"],
        UUID_BODY
    );
    let finish_ticket = ticket_from(&staged_finish);
    conv.workflow_decide_node(
        b.clone(),
        "wf-happy",
        "finish",
        Some(finish_ticket.clone()),
        c3.clone(),
        true,
    )
    .unwrap();
    conv.workflow_consume_node(b.clone(), "wf-happy", "finish", finish_ticket, c3)
        .unwrap();
    let after_finish = conv
        .workflow_record_publication(
            b.clone(),
            "wf-happy",
            "finish",
            "req-finish",
            finish_receipt(13),
            false,
            Some(c4),
        )
        .unwrap();

    assert_eq!(after_finish["status"], "completed");
    assert_eq!(after_finish["ready"], json!([]));
    assert_eq!(after_finish["published_count"], 3);
    assert_eq!(
        after_finish["committed_nodes"],
        json!(["profile", "body", "finish"])
    );
    assert_eq!(after_finish["undo_count"], 3);
    assert_eq!(
        after_finish["undo_records"],
        json!([
            {"node_id": "profile", "request_id": "req-profile", "undo_serial": 11},
            {"node_id": "body", "request_id": "req-body", "undo_serial": 12},
            {"node_id": "finish", "request_id": "req-finish", "undo_serial": 13},
        ])
    );
    assert_eq!(after_finish["requires_new_approval"], false);

    let timeline = conv.receipt_timeline();
    let events = timeline["events"].as_array().unwrap();
    let confirmed_count = events
        .iter()
        .filter(|e| e["state"] == "publisher_confirmed")
        .count();
    assert_eq!(confirmed_count, 3);
}

#[test]
fn deny_continuation_keeps_body_and_finish_at_zero_executions_and_retains_profile() {
    let b = binding(DOC_SESSION, true);
    let c1 = ctx(DOC_SESSION, FP_R1, 10);
    let c2 = ctx(DOC_SESSION, FP_R2, 11);

    // Case A: deny directly at checkpoint before staging body.
    let mut conv = Conversation::new(1, b.clone()).unwrap();
    conv.workflow_create(
        b.clone(),
        three_node_workflow("wf-deny-checkpoint"),
        c1.clone(),
    )
    .unwrap();
    commit_profile(&mut conv, &b, "wf-deny-checkpoint", &c1, &c2);

    let denied = conv
        .workflow_decide_node(
            b.clone(),
            "wf-deny-checkpoint",
            "body",
            None,
            c2.clone(),
            false,
        )
        .unwrap();
    assert_eq!(denied["decision"], "denied");
    assert_eq!(denied["status"], "stopped");
    assert_eq!(denied["ready"], json!([]));
    assert_eq!(denied["published_count"], 1);
    assert_eq!(denied["committed_nodes"], json!(["profile"]));
    assert_eq!(denied["denied_nodes"], json!(["body"]));
    assert_eq!(denied["blocked_nodes"], json!(["finish"]));
    assert_eq!(denied["nodes"][1]["execution_count"], 0);
    assert_eq!(denied["nodes"][2]["execution_count"], 0);
    assert_eq!(
        denied["published_outputs"]["profile"]["curve"],
        UUID_PROFILE
    );
    let unapproved_ticket: Ticket = serde_json::from_str(&format!(
        r#"{{"{key}":{{"conversation":1,"generation":1,"request":99}},"call_id":"never-staged","serial":99}}"#,
        key = ["own", "er"].concat()
    ))
    .unwrap();
    assert_eq!(
        conv.workflow_consume_node(
            b.clone(),
            "wf-deny-checkpoint",
            "body",
            unapproved_ticket,
            c2.clone()
        ),
        Err("modeling_approval_required")
    );
    assert_eq!(
        conv.workflow_stage_node(
            b.clone(),
            "wf-deny-checkpoint",
            "finish",
            "req-finish".into(),
            c2.clone()
        ),
        Err("workflow_node_blocked")
    );

    // Case B: stage body, then deny during review decision.
    let mut conv2 = Conversation::new(2, b.clone()).unwrap();
    conv2
        .workflow_create(b.clone(), three_node_workflow("wf-deny-staged"), c1.clone())
        .unwrap();
    commit_profile(&mut conv2, &b, "wf-deny-staged", &c1, &c2);
    let staged2 = conv2
        .workflow_stage_node(
            b.clone(),
            "wf-deny-staged",
            "body",
            "req-body".into(),
            c2.clone(),
        )
        .unwrap();
    let denied2 = conv2
        .workflow_decide_node(
            b.clone(),
            "wf-deny-staged",
            "body",
            Some(ticket_from(&staged2)),
            c2.clone(),
            false,
        )
        .unwrap();
    assert_eq!(denied2["status"], "stopped");
    assert_eq!(denied2["ready"], json!([]));
    assert_eq!(denied2["published_count"], 1);
    assert_eq!(denied2["committed_nodes"], json!(["profile"]));
    assert_eq!(denied2["blocked_nodes"], json!(["finish"]));
    assert_eq!(denied2["nodes"][1]["execution_count"], 0);
    assert_eq!(denied2["nodes"][2]["execution_count"], 0);
}

#[test]
fn body_failure_blocks_finish_and_retains_profile() {
    let b = binding(DOC_SESSION, true);
    let c1 = ctx(DOC_SESSION, FP_R1, 10);
    let c2 = ctx(DOC_SESSION, FP_R2, 11);

    let mut conv = Conversation::new(1, b.clone()).unwrap();
    conv.workflow_create(b.clone(), three_node_workflow("wf-fail"), c1.clone())
        .unwrap();
    commit_profile(&mut conv, &b, "wf-fail", &c1, &c2);

    let staged_body = conv
        .workflow_stage_node(b.clone(), "wf-fail", "body", "req-body".into(), c2.clone())
        .unwrap();
    let body_ticket = ticket_from(&staged_body);
    conv.workflow_decide_node(
        b.clone(),
        "wf-fail",
        "body",
        Some(body_ticket.clone()),
        c2.clone(),
        true,
    )
    .unwrap();
    conv.workflow_consume_node(b.clone(), "wf-fail", "body", body_ticket, c2.clone())
        .unwrap();

    let failed = conv
        .workflow_record_publication(
            b.clone(),
            "wf-fail",
            "body",
            "req-body",
            json!({
                "code": "modeling_extrude_failed",
                "applied": false,
                "failed_step": "solid_body",
                "phase": "publishing",
                "rollback_confirmed": true
            }),
            true,
            None,
        )
        .unwrap();

    assert_eq!(failed["status"], "stopped");
    assert_eq!(failed["node_status"], "failed");
    assert_eq!(failed["may_rerun"], false);
    assert_eq!(failed["ready"], json!([]));
    assert_eq!(failed["published_count"], 1);
    assert_eq!(failed["committed_nodes"], json!(["profile"]));
    assert_eq!(failed["failed_nodes"], json!(["body"]));
    assert_eq!(failed["blocked_nodes"], json!(["finish"]));
    assert_eq!(failed["nodes"][1]["error_code"], "modeling_extrude_failed");
    assert_eq!(failed["nodes"][2]["execution_count"], 0);
    assert_eq!(
        failed["published_outputs"]["profile"]["curve"],
        UUID_PROFILE
    );
    assert_eq!(
        conv.workflow_stage_node(b.clone(), "wf-fail", "finish", "req-finish".into(), c2),
        Err("workflow_node_blocked")
    );
}

#[test]
fn lost_body_publication_reply_stays_unknown_polls_original_only_and_never_readies_finish() {
    let b = binding(DOC_SESSION, true);
    let c1 = ctx(DOC_SESSION, FP_R1, 10);
    let c2 = ctx(DOC_SESSION, FP_R2, 11);
    let c3 = ctx(DOC_SESSION, FP_R3, 12);

    let mut conv = Conversation::new(1, b.clone()).unwrap();
    conv.workflow_create(b.clone(), three_node_workflow("wf-lost-pub"), c1.clone())
        .unwrap();
    commit_profile(&mut conv, &b, "wf-lost-pub", &c1, &c2);

    let staged_body = conv
        .workflow_stage_node(
            b.clone(),
            "wf-lost-pub",
            "body",
            "req-body".into(),
            c2.clone(),
        )
        .unwrap();
    let body_ticket = ticket_from(&staged_body);
    conv.workflow_decide_node(
        b.clone(),
        "wf-lost-pub",
        "body",
        Some(body_ticket.clone()),
        c2.clone(),
        true,
    )
    .unwrap();

    // Host consumes body, then publication reply is lost.
    let consumed = conv
        .workflow_consume_node(
            b.clone(),
            "wf-lost-pub",
            "body",
            body_ticket.clone(),
            c2.clone(),
        )
        .unwrap();
    assert_eq!(consumed["status"], "unknown_awaiting_poll");
    assert_eq!(consumed["node_status"], "unknown");
    assert_eq!(consumed["awaiting_poll"], true);
    assert_eq!(consumed["recovery_action"], "poll_original");
    assert_eq!(consumed["poll_tool"], "narwhal.model_result");
    assert_eq!(consumed["may_rerun"], false);
    assert_eq!(consumed["request_id"], "req-body");
    assert_eq!(consumed["published_count"], 1);
    assert_eq!(
        consumed["ready"],
        json!([]),
        "consumed without canonical publication MUST NOT ready finish"
    );
    assert_eq!(consumed["unknown_nodes"], json!(["body"]));
    assert!(consumed["published_outputs"].get("body").is_none());

    // Status and poll both report unknown and instruct polling original request only.
    let status = conv.workflow_status(b.clone(), "wf-lost-pub").unwrap();
    assert_eq!(status["ready"], json!([]));
    assert_eq!(status["published_count"], 1);
    assert_eq!(status["unknown_nodes"], json!(["body"]));

    let polled = conv
        .workflow_poll_node(b.clone(), "wf-lost-pub", "body")
        .unwrap();
    assert_eq!(polled["node_status"], "unknown");
    assert_eq!(polled["awaiting_poll"], true);
    assert_eq!(polled["recovery_action"], "poll_original");
    assert_eq!(polled["poll_tool"], "narwhal.model_result");
    assert_eq!(polled["may_rerun"], false);
    assert_eq!(polled["request_id"], "req-body");
    assert_eq!(polled["ready"], json!([]));
    assert_eq!(polled["published_count"], 1);

    // Re-running body or advancing finish MUST be refused.
    assert_eq!(
        conv.workflow_stage_node(
            b.clone(),
            "wf-lost-pub",
            "body",
            "req-body-retry".into(),
            c2.clone()
        ),
        Err("workflow_node_unknown_poll_required")
    );
    assert_eq!(
        conv.workflow_consume_node(b.clone(), "wf-lost-pub", "body", body_ticket, c2.clone()),
        Err("workflow_node_unknown_poll_required")
    );
    assert_eq!(
        conv.workflow_stage_node(b.clone(), "wf-lost-pub", "finish", "req-finish".into(), c2),
        Err("workflow_node_not_ready")
    );
    let after_refusals = conv.workflow_status(b.clone(), "wf-lost-pub").unwrap();
    assert_eq!(after_refusals["nodes"][1]["execution_count"], 1);

    // Late canonical receipt arrives for original request_id -> advances to finish.
    let resolved = conv
        .workflow_record_publication(
            b,
            "wf-lost-pub",
            "body",
            "req-body",
            body_receipt(12),
            false,
            Some(c3),
        )
        .unwrap();
    assert_eq!(resolved["node_status"], "committed");
    assert_eq!(resolved["published_count"], 2);
    assert_eq!(resolved["ready"], json!(["finish"]));
    assert_eq!(resolved["unknown_nodes"], json!([]));
    assert_eq!(
        resolved["published_outputs"]["body"]["solid_body"],
        UUID_BODY
    );
}

#[test]
fn duplicate_acknowledgement_and_receipt_advance_at_most_once() {
    let b = binding(DOC_SESSION, true);
    let c1 = ctx(DOC_SESSION, FP_R1, 10);
    let c2 = ctx(DOC_SESSION, FP_R2, 11);

    let mut conv = Conversation::new(1, b.clone()).unwrap();
    conv.workflow_create(b.clone(), three_node_workflow("wf-idem"), c1.clone())
        .unwrap();

    let first_pub = commit_profile(&mut conv, &b, "wf-idem", &c1, &c2);
    assert_eq!(first_pub["advanced"], true);
    assert_eq!(first_pub["idempotent_replay"], false);
    assert_eq!(first_pub["published_count"], 1);
    assert_eq!(first_pub["undo_count"], 1);
    assert_eq!(first_pub["ready"], json!(["body"]));

    // Duplicate identical publication receipt for profile -> idempotent, advances 0 times.
    let dup_pub = conv
        .workflow_record_publication(
            b.clone(),
            "wf-idem",
            "profile",
            "req-profile",
            profile_receipt(11),
            false,
            Some(c2.clone()),
        )
        .unwrap();
    assert_eq!(dup_pub["advanced"], false);
    assert_eq!(dup_pub["idempotent_replay"], true);
    assert_eq!(dup_pub["published_count"], 1);
    assert_eq!(dup_pub["undo_count"], 1);
    assert_eq!(dup_pub["ready"], json!(["body"]));
    assert_eq!(dup_pub["checkpoints"].as_array().unwrap().len(), 1);

    // Conflicting receipt on same request_id is rejected.
    assert_eq!(
        conv.workflow_record_publication(
            b.clone(),
            "wf-idem",
            "profile",
            "req-profile",
            profile_receipt(99),
            false,
            Some(c2.clone()),
        ),
        Err("modeling_publication_mismatch")
    );

    // Duplicate approval acknowledgement on body -> idempotent, stages/executes once.
    let staged_body = conv
        .workflow_stage_node(b.clone(), "wf-idem", "body", "req-body".into(), c2.clone())
        .unwrap();
    let body_ticket = ticket_from(&staged_body);
    let first_approve = conv
        .workflow_decide_node(
            b.clone(),
            "wf-idem",
            "body",
            Some(body_ticket.clone()),
            c2.clone(),
            true,
        )
        .unwrap();
    assert_eq!(first_approve["advanced"], true);
    assert_eq!(first_approve["idempotent_replay"], false);

    let dup_approve = conv
        .workflow_decide_node(
            b.clone(),
            "wf-idem",
            "body",
            Some(body_ticket),
            c2.clone(),
            true,
        )
        .unwrap();
    assert_eq!(dup_approve["advanced"], false);
    assert_eq!(dup_approve["idempotent_replay"], true);
    assert_eq!(dup_approve["nodes"][1]["execution_count"], 0);
}

#[test]
fn foreign_edit_at_checkpoint_refuses_stale_authority_and_requires_fresh_read_and_approval() {
    let b = binding(DOC_SESSION, true);
    let c1 = ctx(DOC_SESSION, FP_R1, 10);
    let c2 = ctx(DOC_SESSION, FP_R2, 11);
    let c_foreign = ctx(DOC_SESSION, FP_FOREIGN, 12);

    let mut conv = Conversation::new(1, b.clone()).unwrap();
    conv.workflow_create(b.clone(), three_node_workflow("wf-foreign"), c1.clone())
        .unwrap();
    commit_profile(&mut conv, &b, "wf-foreign", &c1, &c2);

    // Reusing old pre-profile context c1 is refused as stale.
    assert_eq!(
        conv.workflow_stage_node(
            b.clone(),
            "wf-foreign",
            "body",
            "req-body-old".into(),
            c1.clone()
        ),
        Err("stale_context")
    );

    // Refresh checkpoint to c2, stage and approve body under c2.
    conv.workflow_refresh_checkpoint(b.clone(), "wf-foreign", c2.clone())
        .unwrap();
    let staged_c2 = conv
        .workflow_stage_node(
            b.clone(),
            "wf-foreign",
            "body",
            "req-body-c2".into(),
            c2.clone(),
        )
        .unwrap();
    let ticket_c2 = ticket_from(&staged_c2);
    conv.workflow_decide_node(
        b.clone(),
        "wf-foreign",
        "body",
        Some(ticket_c2.clone()),
        c2.clone(),
        true,
    )
    .unwrap();

    // Foreign document edit changes document to c_foreign before consume.
    // Continuing under old authority MUST refuse with stale_context and invalidate approval.
    assert_eq!(
        conv.workflow_consume_node(
            b.clone(),
            "wf-foreign",
            "body",
            ticket_c2,
            c_foreign.clone()
        ),
        Err("stale_context")
    );
    let after_stale = conv.workflow_status(b.clone(), "wf-foreign").unwrap();
    assert_eq!(after_stale["requires_fresh_reads"], true);
    assert_eq!(after_stale["requires_new_approval"], true);
    assert_eq!(after_stale["nodes"][1]["execution_count"], 0);
    assert_eq!(after_stale["nodes"][1]["status"], "ready");

    // Trying to re-stage without fresh checkpoint read is refused.
    assert_eq!(
        conv.workflow_stage_node(
            b.clone(),
            "wf-foreign",
            "body",
            "req-body-unrefreshed".into(),
            c_foreign.clone()
        ),
        Err("stale_context")
    );

    // Refreshing checkpoint with fresh read + getting new approval allows body to proceed.
    let refreshed = conv
        .workflow_refresh_checkpoint(b.clone(), "wf-foreign", c_foreign.clone())
        .unwrap();
    assert_eq!(refreshed["requires_fresh_reads"], false);
    assert_eq!(refreshed["ready"], json!(["body"]));

    let staged_fresh = conv
        .workflow_stage_node(
            b.clone(),
            "wf-foreign",
            "body",
            "req-body-fresh".into(),
            c_foreign.clone(),
        )
        .unwrap();
    let ticket_fresh = ticket_from(&staged_fresh);
    conv.workflow_decide_node(
        b.clone(),
        "wf-foreign",
        "body",
        Some(ticket_fresh.clone()),
        c_foreign.clone(),
        true,
    )
    .unwrap();
    let consumed = conv
        .workflow_consume_node(b, "wf-foreign", "body", ticket_fresh, c_foreign)
        .unwrap();
    assert_eq!(consumed["node_status"], "unknown");
    assert_eq!(consumed["nodes"][1]["execution_count"], 1);
}

#[test]
fn rejects_invalid_node_counts_cycles_unknown_aliases_exports_images_and_control_flow() {
    let tol = 0.001;

    // 0 nodes rejected.
    let empty = WorkflowSpec {
        workflow_id: "wf-empty".into(),
        label: "Empty".into(),
        nodes: vec![],
    };
    assert_eq!(empty.validate(tol), Err("empty_workflow"));

    // 8 nodes accepted; 9 nodes rejected.
    let make_chain = |count: usize| -> WorkflowSpec {
        let mut nodes = Vec::new();
        for i in 0..count {
            let deps = if i == 0 {
                vec![]
            } else {
                vec![format!("n{}", i - 1)]
            };
            nodes.push(WorkflowNodeSpec {
                id: format!("n{i}"),
                depends_on: deps,
                aliases: vec![],
                batch: Batch {
                    label: format!("Node {i}"),
                    steps: vec![Step {
                        id: format!("s{i}"),
                        name: format!("Box{i}"),
                        publish: true,
                        replace: None,
                        action: Action::Box {
                            origin: [0.0, 0.0, 0.0],
                            size: [5.0, 5.0, 5.0],
                        },
                    }],
                },
                constraints: None,
                checkpoint_note: None,
            });
        }
        WorkflowSpec {
            workflow_id: format!("wf-{count}"),
            label: "Chain".into(),
            nodes,
        }
    };
    assert!(make_chain(MAX_NODES).validate(tol).is_ok());
    assert_eq!(
        make_chain(MAX_NODES + 1).validate(tol),
        Err("workflow_node_limit")
    );

    // Duplicate node IDs rejected.
    let dup = WorkflowSpec {
        workflow_id: "wf-dup".into(),
        label: "Dup".into(),
        nodes: vec![closed_profile_node(), closed_profile_node()],
    };
    assert_eq!(dup.validate(tol), Err("duplicate_workflow_node"));

    // Cycles rejected (self-cycle and 2-node cycle).
    let mut self_cycle = closed_profile_node();
    self_cycle.depends_on = vec!["profile".into()];
    assert_eq!(
        WorkflowSpec {
            workflow_id: "wf-self".into(),
            label: "Self".into(),
            nodes: vec![self_cycle],
        }
        .validate(tol),
        Err("workflow_cycle")
    );

    let mut a = closed_profile_node();
    a.depends_on = vec!["body".into()];
    let b_node = extrude_body_node();
    assert_eq!(
        WorkflowSpec {
            workflow_id: "wf-cycle".into(),
            label: "Cycle".into(),
            nodes: vec![a, b_node],
        }
        .validate(tol),
        Err("workflow_cycle")
    );

    // Unknown dependency & unknown dependency alias rejected.
    let mut bad_dep = closed_profile_node();
    bad_dep.depends_on = vec!["missing".into()];
    assert_eq!(
        WorkflowSpec {
            workflow_id: "wf-bad-dep".into(),
            label: "Bad dep".into(),
            nodes: vec![bad_dep],
        }
        .validate(tol),
        Err("unknown_dependency")
    );

    let mut bad_alias_node = extrude_body_node();
    bad_alias_node.aliases[0].from_step = "nonexistent_step".into();
    assert_eq!(
        WorkflowSpec {
            workflow_id: "wf-bad-alias".into(),
            label: "Bad alias".into(),
            nodes: vec![closed_profile_node(), bad_alias_node],
        }
        .validate(tol),
        Err("unknown_dependency_alias")
    );

    // Unbound alias in Batch rejected by Batch::validate.
    let mut undeclared_ref = extrude_body_node();
    undeclared_ref.aliases.clear();
    assert_eq!(
        WorkflowSpec {
            workflow_id: "wf-undeclared".into(),
            label: "Undeclared".into(),
            nodes: vec![closed_profile_node(), undeclared_ref],
        }
        .validate(tol),
        Err("unresolved_modeling_reference")
    );

    // Export, image capture, Undo, and arbitrary LLM control-flow rejected via JSON parser.
    let export_json = json!({
        "workflow_id": "wf-export",
        "label": "Export",
        "nodes": [{
            "id": "n1",
            "kind": "export",
            "batch": {
                "label": "b",
                "steps": [{"id": "s1", "name": "S1", "publish": true, "replace": null, "action": {"op": "point", "point": [0, 0, 0]}}]
            }
        }]
    });
    assert_eq!(
        WorkflowSpec::parse_json(&export_json),
        Err("workflow_forbidden_node_kind")
    );

    let image_json = json!({
        "workflow_id": "wf-img",
        "label": "Img",
        "nodes": [{
            "id": "n1",
            "batch": {
                "label": "b",
                "steps": [{"id": "s1", "name": "S1", "publish": true, "replace": null, "action": {"op": "capture_view"}}]
            }
        }]
    });
    assert_eq!(
        WorkflowSpec::parse_json(&image_json),
        Err("workflow_forbidden_node_kind")
    );

    let control_flow_json = json!({
        "workflow_id": "wf-cf",
        "label": "ControlFlow",
        "instructions": "while not done: loop()",
        "nodes": []
    });
    assert_eq!(
        WorkflowSpec::parse_json(&control_flow_json),
        Err("workflow_forbidden_control_flow")
    );

    for action in [
        json!({"op": "undo"}),
        json!({"op": "undo_to", "step_id": 1}),
    ] {
        let undo_json = json!({
            "workflow_id": "wf-undo",
            "label": "Undo",
            "nodes": [{
                "id": "n1",
                "batch": {
                    "label": "b",
                    "steps": [{"id": "u1", "name": "Undo", "publish": true, "replace": null, "action": action}]
                }
            }]
        });
        assert_eq!(
            WorkflowSpec::parse_json(&undo_json),
            Err("workflow_forbidden_action")
        );
    }
}

#[test]
fn ffi_c_abi_lifecycle_session_replacement_cancel_and_read_only_refusal() {
    let b = serde_json::to_value(binding(DOC_SESSION, true)).unwrap();
    let b_ro = serde_json::to_value(binding(DOC_SESSION, false)).unwrap();
    let c1 = serde_json::to_value(ctx(DOC_SESSION, FP_R1, 10)).unwrap();
    let c2 = serde_json::to_value(ctx(DOC_SESSION, FP_R2, 11)).unwrap();
    let spec = serde_json::to_value(three_node_workflow("wf-ffi")).unwrap();

    // Stateless validation works on handle 0.
    let validated = rpc(
        0,
        json!({"op": "workflow_validate", "spec": spec, "tolerance": 0.001}),
    );
    assert_eq!(validated["status"], "workflow_validated");
    assert_eq!(validated["node_count"], 3);

    // Read-only binding refuses workflow creation.
    let h_ro = rpc(0, json!({"op": "create", "binding": b_ro}))["handle"]
        .as_u64()
        .unwrap();
    let ro_err = rpc(
        h_ro,
        json!({"op": "workflow_create", "binding": b_ro, "spec": spec, "context": c1}),
    );
    assert_eq!(ro_err["status"], "failed");
    assert_eq!(ro_err["code"], "modeling_context_stale");
    assert_eq!(rpc(h_ro, json!({"op": "close"}))["status"], "closed");

    // Full C ABI session lifecycle.
    let h = rpc(0, json!({"op": "create", "binding": b}))["handle"]
        .as_u64()
        .unwrap();
    let created = rpc(
        h,
        json!({"op": "workflow_create", "binding": b, "spec": spec, "context": c1}),
    );
    assert_eq!(created["ready"], json!(["profile"]));

    let staged = rpc(
        h,
        json!({
            "op": "workflow_stage_node",
            "binding": b,
            "workflow_id": "wf-ffi",
            "node_id": "profile",
            "request_id": "ffi-prof-1",
            "current": c1
        }),
    );
    assert_eq!(staged["gate_status"], "modeling_review_required");
    let prof_ticket = staged["ticket"].clone();
    assert_eq!(
        rpc(
            h,
            json!({
                "op": "workflow_decide_node",
                "binding": b,
                "workflow_id": "wf-ffi",
                "node_id": "profile",
                "ticket": prof_ticket,
                "current": c1,
                "allow": true
            })
        )["decision"],
        "approved"
    );
    let consumed = rpc(
        h,
        json!({
            "op": "workflow_consume_node",
            "binding": b,
            "workflow_id": "wf-ffi",
            "node_id": "profile",
            "ticket": prof_ticket,
            "current": c1
        }),
    );
    assert_eq!(consumed["node_status"], "unknown");
    let pub_prof = rpc(
        h,
        json!({
            "op": "workflow_record_publication",
            "binding": b,
            "workflow_id": "wf-ffi",
            "node_id": "profile",
            "request_id": "ffi-prof-1",
            "output": profile_receipt(21),
            "is_error": false,
            "post_context": c2
        }),
    );
    assert_eq!(pub_prof["published_count"], 1);
    assert_eq!(pub_prof["ready"], json!(["body"]));

    // Stage body, then cancel workflow -> body cannot consume, profile remains committed.
    let staged_body = rpc(
        h,
        json!({
            "op": "workflow_stage_node",
            "binding": b,
            "workflow_id": "wf-ffi",
            "node_id": "body",
            "request_id": "ffi-body-1",
            "current": c2
        }),
    );
    let body_ticket = staged_body["ticket"].clone();
    let cancelled = rpc(
        h,
        json!({"op": "workflow_cancel", "binding": b, "workflow_id": "wf-ffi"}),
    );
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["committed_nodes"], json!(["profile"]));
    assert_eq!(
        rpc(
            h,
            json!({
                "op": "workflow_consume_node",
                "binding": b,
                "workflow_id": "wf-ffi",
                "node_id": "body",
                "ticket": body_ticket,
                "current": c2
            })
        )["code"],
        "modeling_approval_required"
    );

    // Reset/rebind invalidates workflow state cleanly.
    let new_b = serde_json::to_value(binding("doc-other", true)).unwrap();
    assert_eq!(
        rpc(h, json!({"op": "reset", "binding": new_b}))["status"],
        "reset"
    );
    let after_reset = rpc(
        h,
        json!({"op": "workflow_status", "binding": new_b, "workflow_id": "wf-ffi"}),
    );
    assert_eq!(after_reset["status"], "failed");
    assert_eq!(after_reset["code"], "unknown_workflow");
    assert_eq!(rpc(h, json!({"op": "close"}))["status"], "closed");
}

#[test]
fn delayed_approval_and_workflow_id_reuse_after_cancel_are_refused() {
    let b = binding(DOC_SESSION, true);
    let c1 = ctx(DOC_SESSION, FP_R1, 10);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // Stage W/profile, then cancel/abandon turn.
    conv.workflow_create(b.clone(), three_node_workflow("wf-reuse"), c1.clone())
        .unwrap();
    let staged_old = conv
        .workflow_stage_node(
            b.clone(),
            "wf-reuse",
            "profile",
            "req-old".into(),
            c1.clone(),
        )
        .unwrap();
    let old_ticket = ticket_from(&staged_old);

    conv.cancel();

    // Recreating the same workflow ID after abandon_turn is rejected.
    assert_eq!(
        conv.workflow_create(b.clone(), three_node_workflow("wf-reuse"), c1.clone()),
        Err("workflow_id_replayed")
    );

    // Even if a replacement workflow with a new ID and new node batch is staged
    // against the unchanged document, the delayed approval/consume carrying the
    // old ticket MUST be rejected.
    conv.workflow_create(b.clone(), three_node_workflow("wf-replacement"), c1.clone())
        .unwrap();
    let staged_new = conv
        .workflow_stage_node(
            b.clone(),
            "wf-replacement",
            "profile",
            "req-new".into(),
            c1.clone(),
        )
        .unwrap();
    let new_ticket = ticket_from(&staged_new);

    assert_eq!(
        conv.workflow_decide_node(
            b.clone(),
            "wf-replacement",
            "profile",
            Some(old_ticket.clone()),
            c1.clone(),
            true,
        ),
        Err("stale_modeling_ticket")
    );
    assert_eq!(
        conv.workflow_decide_node(
            b.clone(),
            "wf-replacement",
            "profile",
            None,
            c1.clone(),
            true,
        ),
        Err("stale_modeling_ticket")
    );
    let status_still_awaiting = conv.workflow_status(b.clone(), "wf-replacement").unwrap();
    assert_eq!(
        status_still_awaiting["nodes"][0]["status"],
        "awaiting_approval"
    );

    // Approve with the matching new ticket, then verify old ticket cannot consume it.
    conv.workflow_decide_node(
        b.clone(),
        "wf-replacement",
        "profile",
        Some(new_ticket),
        c1.clone(),
        true,
    )
    .unwrap();
    assert_eq!(
        conv.workflow_consume_node(b, "wf-replacement", "profile", old_ticket, c1),
        Err("stale_modeling_ticket")
    );
}
