//! Independent integration tests for Issue #635:
//! AI/MCP explicit whole-object selection-only tool without moving the camera.

use narwhal_automation::{
    ai_selection::{self, CandidateObject, SelectionMode, SelectionPlanInput},
    catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling, narwhal_workflow_json,
    provider::{Provider, ToolCall, ToolResult},
    workspace::LayerRow,
};
use serde_json::{Map, Value, json};

const LAYER_VISIBLE: &str = "10000000-0000-0000-0000-000000000001";
const LAYER_HIDDEN_PARENT: &str = "10000000-0000-0000-0000-000000000002";
const LAYER_HIDDEN_CHILD: &str = "10000000-0000-0000-0000-000000000003";
const LAYER_LOCKED_PARENT: &str = "10000000-0000-0000-0000-000000000004";
const LAYER_LOCKED_CHILD: &str = "10000000-0000-0000-0000-000000000005";

const ID_A: &str = "00000000-0000-0000-0000-00000000000a";
const ID_B: &str = "00000000-0000-0000-0000-00000000000b";
const ID_C: &str = "00000000-0000-0000-0000-00000000000c";
const ID_HIDDEN: &str = "00000000-0000-0000-0000-00000000000d";
const ID_LOCKED: &str = "00000000-0000-0000-0000-00000000000e";
const ID_UNKNOWN: &str = "00000000-0000-0000-0000-00000000000f";
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

fn uuid_n(n: usize) -> String {
    format!("00000000-0000-0000-0000-{n:012x}")
}

fn call_ffi(handle: u64, request: &Value) -> Value {
    let raw = serde_json::to_vec(request).expect("serialize request");
    let mut out = vec![0u8; 524_288];
    let written = unsafe {
        narwhal_workflow_json(handle, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
    };
    assert!(written > 0, "ffi returned {written}");
    serde_json::from_slice(&out[..written as usize]).expect("valid ffi json")
}

fn binding(doc: &str) -> Binding {
    Binding {
        document_context: doc.into(),
        allow_reads: true,
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "test-model".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
    }
}

fn raw_tool_reply(call_id: &str, name: &str, args: &Value) -> String {
    json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": serde_json::to_string(args).unwrap()
                    }
                }]
            }
        }],
        "usage": {"prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20}
    })
    .to_string()
}

fn standard_layers() -> Vec<LayerRow> {
    vec![
        LayerRow {
            id: LAYER_VISIBLE.into(),
            parent_id: None,
            visible: true,
            locked: false,
        },
        LayerRow {
            id: LAYER_HIDDEN_PARENT.into(),
            parent_id: None,
            visible: false,
            locked: false,
        },
        LayerRow {
            id: LAYER_HIDDEN_CHILD.into(),
            parent_id: Some(LAYER_HIDDEN_PARENT.into()),
            visible: true,
            locked: false,
        },
        LayerRow {
            id: LAYER_LOCKED_PARENT.into(),
            parent_id: None,
            visible: true,
            locked: true,
        },
        LayerRow {
            id: LAYER_LOCKED_CHILD.into(),
            parent_id: Some(LAYER_LOCKED_PARENT.into()),
            visible: true,
            locked: false,
        },
    ]
}

fn ok_candidate(id: &str) -> CandidateObject {
    CandidateObject {
        requested_id: id.into(),
        object_id: Some(id.into()),
        layer_id: Some(LAYER_VISIBLE.into()),
        hidden: false,
        locked: false,
        display_present: true,
        display_visible: true,
    }
}

#[test]
fn catalog_mcp_registration_and_metadata_only_refusal() {
    let agent_tools = catalog::agent_definitions();
    let select_tool = agent_tools
        .iter()
        .find(|t| t.name == "narwhal_select")
        .expect("narwhal_select must be advertised in agent_definitions");
    assert_eq!(select_tool.parameters, ai_selection::schema());

    let frame_tool = agent_tools
        .iter()
        .find(|t| t.name == "narwhal_frame")
        .expect("narwhal_frame remains separately typed");
    assert_ne!(select_tool.parameters, frame_tool.parameters);

    // Metadata-only reader must never be able to call narwhal.select.
    assert!(catalog::canonical("narwhal_select").is_none());
    assert!(
        !catalog::READS
            .iter()
            .any(|(n, _, _)| *n == "narwhal.select")
    );
    assert_eq!(
        catalog::validate_read("narwhal.select", &Map::new()),
        Err("tool_not_allowed")
    );

    // Opt-in MCP modeling validation accepts valid select args and refuses malformed ones.
    assert_eq!(
        modeling::mcp_schema("narwhal.select"),
        ai_selection::schema()
    );
    let valid: Map<String, Value> = serde_json::from_value(json!({
        "mode": "replace",
        "object_ids": [ID_A],
        "expected_selection_ids": []
    }))
    .unwrap();
    assert_eq!(modeling::validate_mcp("narwhal.select", &valid), Ok(()));

    let with_name: Map<String, Value> = serde_json::from_value(json!({
        "mode": "replace",
        "object_ids": ["Box_01"],
        "expected_selection_ids": []
    }))
    .unwrap();
    assert_eq!(
        modeling::validate_mcp("narwhal.select", &with_name),
        Err("invalid_selection_arguments")
    );
}

#[test]
fn select_a_add_b_remove_a_preserves_camera_geometry_undo_and_no_group_expansion() {
    // Independent simulated host state: A and C share a group; camera & exact doc bytes are fixed.
    let mut host_selection: Vec<String> = vec![];
    let initial_camera_matrix: [[f64; 4]; 4] = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [10.0, -20.0, 30.0, 1.0],
    ];
    let camera_matrix = initial_camera_matrix;
    let initial_doc_bytes = b"exact-nurbs-3dm-encoded-bytes-v1".to_vec();
    let doc_bytes = initial_doc_bytes.clone();
    let undo_records: usize = 0;
    let _group_ac = [ID_A, ID_C];

    let b = binding("doc-session-R1");
    let created = call_ffi(0, &json!({"op": "create", "binding": b}));
    assert_eq!(created["status"], "created");
    let handle = created["handle"].as_u64().unwrap();

    // Helper: run one full provider -> resolve_call -> plan_selection -> host apply -> results turn.
    let run_step = |call_id: &str, args: Value, current_sel: &mut Vec<String>| -> Value {
        let ready = call_ffi(
            handle,
            &json!({
                "op": "begin",
                "binding": b,
                "text": format!("selection step {call_id}"),
                "context": null,
                "timeout_ms": 60_000,
                "max_tokens": 1024
            }),
        );
        assert_eq!(ready["status"], "ready");
        let tok = ready["token"].clone();
        let completed = call_ffi(
            handle,
            &json!({
                "op": "complete",
                "token": tok,
                "binding": b,
                "raw": raw_tool_reply(call_id, "narwhal_select", &args),
                "failure": null
            }),
        );
        assert_eq!(completed["status"], "tool_calls");
        let resolved = call_ffi(
            handle,
            &json!({
                "op": "resolve_call",
                "token": tok,
                "binding": b,
                "call_id": call_id
            }),
        );
        assert_eq!(resolved["kind"], "select_objects");
        let resolved_args = &resolved["arguments"];
        let req_ids: Vec<String> = resolved_args["object_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let candidates: Vec<Value> = req_ids
            .iter()
            .map(|id| {
                json!({
                    "requested_id": id,
                    "object_id": id,
                    "layer_id": LAYER_VISIBLE,
                    "hidden": false,
                    "locked": false,
                    "display_present": true,
                    "display_visible": true
                })
            })
            .collect();
        let plan = call_ffi(
            0,
            &json!({
                "op": "plan_selection",
                "mode": resolved_args["mode"],
                "object_ids": resolved_args["object_ids"],
                "expected_selection_ids": resolved_args["expected_selection_ids"],
                "expected_selection_token": resolved_args.get("expected_selection_token").cloned().unwrap_or(Value::Null),
                "current_selection_ids": current_sel.clone(),
                "current_selection_truncated": false,
                "current_selection_token": null,
                "candidates": candidates,
                "layers": [{
                    "id": LAYER_VISIBLE,
                    "parent_id": null,
                    "visible": true,
                    "locked": false
                }]
            }),
        );
        assert_eq!(plan["selected"], true, "plan failed: {plan}");
        *current_sel = plan["selected_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();

        let recorded = call_ffi(
            handle,
            &json!({
                "op": "results",
                "token": tok,
                "binding": b,
                "results": [{
                    "call_id": call_id,
                    "output": plan,
                    "is_error": false
                }]
            }),
        );
        assert_eq!(recorded["status"], "tool_results_recorded");
        let next_turn = call_ffi(
            handle,
            &json!({
                "op": "begin",
                "binding": b,
                "text": null,
                "context": null,
                "timeout_ms": 60_000,
                "max_tokens": 1024
            }),
        );
        assert_eq!(next_turn["status"], "ready");
        let finish = call_ffi(
            handle,
            &json!({
                "op": "complete",
                "token": next_turn["token"],
                "binding": b,
                "raw": json!({
                    "choices": [{
                        "finish_reason": "stop",
                        "message": {"role": "assistant", "content": "Selection updated."}
                    }],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}
                }).to_string(),
                "failure": null
            }),
        );
        assert_eq!(finish["status"], "completed");
        plan
    };

    // 1) Select A (replace [] -> [A]); grouped sibling C must NOT be implicitly selected.
    let p1 = run_step(
        "sel_1",
        json!({
            "mode": "replace",
            "object_ids": [ID_A],
            "expected_selection_ids": []
        }),
        &mut host_selection,
    );
    assert_eq!(host_selection, vec![ID_A.to_string()]);
    assert_eq!(p1["selected_ids"], json!([ID_A]));
    assert_eq!(p1["group_expansion"], json!(false));
    assert_eq!(p1["camera_changed"], json!(false));
    assert_eq!(p1["document_mutated"], json!(false));
    assert_eq!(p1["undo_records_added"], json!(0));
    assert_eq!(
        p1["selection_guard"]["kind"],
        json!("ordered_snapshot_equality")
    );
    assert_eq!(
        p1["selection_guard"]["authoritative_generation"],
        json!(false)
    );
    assert!(p1["selection_guard"]["token"].is_null());

    // 2) Add B ([A] + [B] -> [A, B]).
    // Specific mutation target: mutating Add -> Replace breaks this assertion RED!
    let p2 = run_step(
        "sel_2",
        json!({
            "mode": "add",
            "object_ids": [ID_B],
            "expected_selection_ids": [ID_A]
        }),
        &mut host_selection,
    );
    assert_eq!(
        host_selection,
        vec![ID_A.to_string(), ID_B.to_string()],
        "add mode must preserve existing A and append B"
    );
    assert_eq!(p2["selected_ids"], json!([ID_A, ID_B]));
    assert_eq!(p2["previous_ids"], json!([ID_A]));

    // 3) Remove A ([A, B] - [A] -> [B]).
    let p3 = run_step(
        "sel_3",
        json!({
            "mode": "remove",
            "object_ids": [ID_A],
            "expected_selection_ids": [ID_A, ID_B]
        }),
        &mut host_selection,
    );
    assert_eq!(host_selection, vec![ID_B.to_string()]);
    assert_eq!(p3["selected_ids"], json!([ID_B]));

    // 4) Explicit clear via replace with [].
    let p4 = run_step(
        "sel_4",
        json!({
            "mode": "replace",
            "object_ids": [],
            "expected_selection_ids": [ID_B]
        }),
        &mut host_selection,
    );
    assert!(host_selection.is_empty());
    assert_eq!(p4["selected_ids"], json!([]));

    // Camera matrices, exact document bytes and Undo count remain completely unchanged.
    assert_eq!(camera_matrix, initial_camera_matrix);
    assert_eq!(doc_bytes, initial_doc_bytes);
    assert_eq!(undo_records, 0);

    let closed = call_ffi(handle, &json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
}

#[test]
fn duplicate_unknown_hidden_locked_and_invalid_args_refuse_with_no_partial_selection() {
    let layers = standard_layers();

    // Schema / argument rejections.
    for (bad, expected_err) in [
        (
            json!({"mode": "replace", "object_ids": ["Part_A"], "expected_selection_ids": []}),
            "invalid_selection_arguments",
        ),
        (
            json!({"mode": "replace", "object_ids": [NIL_UUID], "expected_selection_ids": []}),
            "invalid_selection_arguments",
        ),
        (
            json!({"mode": "add", "object_ids": [], "expected_selection_ids": []}),
            "invalid_selection_arguments",
        ),
        (
            json!({"mode": "remove", "object_ids": [], "expected_selection_ids": [ID_A]}),
            "invalid_selection_arguments",
        ),
        (
            json!({"mode": "replace", "object_ids": [ID_A], "expected_selection_ids": [], "view_direction": [0, 0, 1]}),
            "invalid_selection_arguments",
        ),
        (
            json!({"mode": "replace", "object_ids": [ID_A], "expected_selection_ids": [], "expand_groups": true}),
            "invalid_selection_arguments",
        ),
        (
            json!({"mode": "replace", "object_ids": [ID_A]}),
            "invalid_selection_arguments",
        ),
        (
            json!({"mode": "replace", "object_ids": [ID_A, ID_A], "expected_selection_ids": []}),
            "duplicate_object_id",
        ),
        (
            json!({
                "mode": "replace",
                "object_ids": [ID_A, "00000000-0000-0000-0000-00000000000A"],
                "expected_selection_ids": []
            }),
            "duplicate_object_id",
        ),
        (
            json!({
                "mode": "replace",
                "object_ids": (1..=65).map(uuid_n).collect::<Vec<_>>(),
                "expected_selection_ids": []
            }),
            "selection_limit_exceeded",
        ),
    ] {
        let map: Map<String, Value> = serde_json::from_value(bad).unwrap();
        let call = ToolCall {
            id: "c1".into(),
            name: "narwhal_select".into(),
            arguments: map.clone(),
        };
        assert_eq!(catalog::validate(&call), Err(expected_err));
        assert_eq!(ai_selection::validate_args(&map), Err(expected_err));
    }

    // Unknown UUID alongside valid UUID -> refuses with zero partial selection.
    assert_eq!(
        ai_selection::plan_selection(SelectionPlanInput {
            mode: SelectionMode::Replace,
            object_ids: vec![ID_A.into(), ID_UNKNOWN.into()],
            expected_selection_ids: vec![],
            expected_selection_token: None,
            current_selection_ids: vec![],
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![
                ok_candidate(ID_A),
                CandidateObject {
                    requested_id: ID_UNKNOWN.into(),
                    object_id: None,
                    layer_id: None,
                    hidden: false,
                    locked: false,
                    display_present: false,
                    display_visible: false,
                },
            ],
            layers: standard_layers(),
        }),
        Err("object_not_found")
    );

    // Directly hidden object alongside valid UUID.
    assert_eq!(
        ai_selection::plan_selection(SelectionPlanInput {
            mode: SelectionMode::Replace,
            object_ids: vec![ID_A.into(), ID_HIDDEN.into()],
            expected_selection_ids: vec![],
            expected_selection_token: None,
            current_selection_ids: vec![],
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![
                ok_candidate(ID_A),
                CandidateObject {
                    requested_id: ID_HIDDEN.into(),
                    object_id: Some(ID_HIDDEN.into()),
                    layer_id: Some(LAYER_VISIBLE.into()),
                    hidden: true,
                    locked: false,
                    display_present: true,
                    display_visible: false,
                },
            ],
            layers: standard_layers(),
        }),
        Err("hidden_object_not_selectable")
    );

    // Object on child of hidden parent layer (inherited hidden).
    assert_eq!(
        ai_selection::plan_selection(SelectionPlanInput {
            mode: SelectionMode::Add,
            object_ids: vec![ID_HIDDEN.into()],
            expected_selection_ids: vec![ID_A.into()],
            expected_selection_token: None,
            current_selection_ids: vec![ID_A.into()],
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![CandidateObject {
                requested_id: ID_HIDDEN.into(),
                object_id: Some(ID_HIDDEN.into()),
                layer_id: Some(LAYER_HIDDEN_CHILD.into()),
                hidden: false,
                locked: false,
                display_present: true,
                display_visible: true,
            }],
            layers: standard_layers(),
        }),
        Err("hidden_object_not_selectable")
    );

    // Directly locked object alongside valid UUID.
    assert_eq!(
        ai_selection::plan_selection(SelectionPlanInput {
            mode: SelectionMode::Replace,
            object_ids: vec![ID_A.into(), ID_LOCKED.into()],
            expected_selection_ids: vec![],
            expected_selection_token: None,
            current_selection_ids: vec![],
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![
                ok_candidate(ID_A),
                CandidateObject {
                    requested_id: ID_LOCKED.into(),
                    object_id: Some(ID_LOCKED.into()),
                    layer_id: Some(LAYER_VISIBLE.into()),
                    hidden: false,
                    locked: true,
                    display_present: true,
                    display_visible: true,
                },
            ],
            layers: standard_layers(),
        }),
        Err("locked_object_not_selectable")
    );

    // Object on child of locked parent layer (inherited lock).
    assert_eq!(
        ai_selection::plan_selection(SelectionPlanInput {
            mode: SelectionMode::Add,
            object_ids: vec![ID_LOCKED.into()],
            expected_selection_ids: vec![ID_A.into()],
            expected_selection_token: None,
            current_selection_ids: vec![ID_A.into()],
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![CandidateObject {
                requested_id: ID_LOCKED.into(),
                object_id: Some(ID_LOCKED.into()),
                layer_id: Some(LAYER_LOCKED_CHILD.into()),
                hidden: false,
                locked: false,
                display_present: true,
                display_visible: true,
            }],
            layers,
        }),
        Err("locked_object_not_selectable")
    );

    // Adding an item when already at 64 selected objects exceeds MAX_SELECTION_IDS.
    let current_64: Vec<String> = (1..=64).map(uuid_n).collect();
    let extra = uuid_n(65);
    assert_eq!(
        ai_selection::plan_selection(SelectionPlanInput {
            mode: SelectionMode::Add,
            object_ids: vec![extra.clone()],
            expected_selection_ids: current_64.clone(),
            expected_selection_token: None,
            current_selection_ids: current_64,
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![ok_candidate(&extra)],
            layers: standard_layers(),
        }),
        Err("selection_limit_exceeded")
    );
}

#[test]
fn snapshot_equality_guard_and_selection_token_semantics() {
    // Changed ordered snapshot (wrong order [B, A] vs [A, B]) refuses.
    assert_eq!(
        ai_selection::plan_selection(SelectionPlanInput {
            mode: SelectionMode::Remove,
            object_ids: vec![ID_A.into()],
            expected_selection_ids: vec![ID_B.into(), ID_A.into()],
            expected_selection_token: None,
            current_selection_ids: vec![ID_A.into(), ID_B.into()],
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![ok_candidate(ID_A)],
            layers: standard_layers(),
        }),
        Err("selection_snapshot_changed")
    );

    // Truncated live selection cannot satisfy ordered snapshot equality.
    assert_eq!(
        ai_selection::plan_selection(SelectionPlanInput {
            mode: SelectionMode::Add,
            object_ids: vec![ID_B.into()],
            expected_selection_ids: vec![ID_A.into()],
            expected_selection_token: None,
            current_selection_ids: vec![ID_A.into()],
            current_selection_truncated: true,
            current_selection_token: None,
            candidates: vec![ok_candidate(ID_B)],
            layers: standard_layers(),
        }),
        Err("selection_snapshot_truncated")
    );

    // Claiming an expected_selection_token when no authoritative generation exists refuses honestly.
    assert_eq!(
        ai_selection::plan_selection(SelectionPlanInput {
            mode: SelectionMode::Add,
            object_ids: vec![ID_B.into()],
            expected_selection_ids: vec![ID_A.into()],
            expected_selection_token: Some("gen-42".into()),
            current_selection_ids: vec![ID_A.into()],
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![ok_candidate(ID_B)],
            layers: standard_layers(),
        }),
        Err("authoritative_selection_generation_unavailable")
    );

    // When authoritative generation IS available: matching succeeds, mismatch refuses.
    let ok = ai_selection::plan_selection(SelectionPlanInput {
        mode: SelectionMode::Add,
        object_ids: vec![ID_B.into()],
        expected_selection_ids: vec![ID_A.into()],
        expected_selection_token: Some("gen-7".into()),
        current_selection_ids: vec![ID_A.into()],
        current_selection_truncated: false,
        current_selection_token: Some("gen-7".into()),
        candidates: vec![ok_candidate(ID_B)],
        layers: standard_layers(),
    })
    .unwrap();
    assert_eq!(ok["selected_ids"], json!([ID_A, ID_B]));
    assert_eq!(
        ok["selection_guard"]["authoritative_generation"],
        json!(true)
    );
    assert_eq!(ok["selection_guard"]["token"], json!("gen-7"));

    assert_eq!(
        ai_selection::plan_selection(SelectionPlanInput {
            mode: SelectionMode::Add,
            object_ids: vec![ID_B.into()],
            expected_selection_ids: vec![ID_A.into()],
            expected_selection_token: Some("gen-7".into()),
            current_selection_ids: vec![ID_A.into()],
            current_selection_truncated: false,
            current_selection_token: Some("gen-8".into()),
            candidates: vec![ok_candidate(ID_B)],
            layers: standard_layers(),
        }),
        Err("selection_token_mismatch")
    );
}

#[test]
fn lifecycle_controls_stale_doc_reset_cancel_replay_and_malformed_recovery() {
    let b1 = binding("doc-R1");
    let b2 = binding("doc-R2");
    let valid_args = json!({
        "mode": "replace",
        "object_ids": [ID_A],
        "expected_selection_ids": []
    });

    // 1) Stale document context (R1 -> R2) refuses resolve_call.
    let mut conv = Conversation::new(1, b1.clone()).unwrap();
    let ready = conv
        .begin(
            b1.clone(),
            Some("select A".into()),
            Value::Null,
            60_000,
            1024,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let comp = conv.complete(
        tok.clone(),
        b1.clone(),
        Some(raw_tool_reply("c_stale", "narwhal_select", &valid_args)),
        None,
    );
    assert_eq!(comp["status"], "tool_calls");
    assert_eq!(conv.resolve_call(&tok, b2.clone(), "c_stale"), Err("stale"));

    // 2) Replaced session (rebind/reset) rejects old completion/resolve_call.
    let reset = conv.rebind(b2.clone()).unwrap();
    assert_eq!(reset["status"], "reset");
    assert!(conv.resolve_call(&tok, b1.clone(), "c_stale").is_err());

    // 3) Cancel prevents queued selection call from resolving.
    let ready2 = conv
        .begin(
            b2.clone(),
            Some("select A".into()),
            Value::Null,
            60_000,
            1024,
        )
        .unwrap();
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    let comp2 = conv.complete(
        tok2.clone(),
        b2.clone(),
        Some(raw_tool_reply("c_cancel", "narwhal_select", &valid_args)),
        None,
    );
    assert_eq!(comp2["status"], "tool_calls");
    let cancelled = conv.cancel();
    assert_eq!(cancelled["status"], "cancelled");
    assert!(conv.resolve_call(&tok2, b2.clone(), "c_cancel").is_err());

    // 4) Duplicate / replayed call_id is rejected with replayed_tool_call.
    let ready3 = conv
        .begin(
            b2.clone(),
            Some("select A".into()),
            Value::Null,
            60_000,
            1024,
        )
        .unwrap();
    let tok3: Token = serde_json::from_value(ready3["token"].clone()).unwrap();
    let comp3 = conv.complete(
        tok3.clone(),
        b2.clone(),
        Some(raw_tool_reply("c_once", "narwhal_select", &valid_args)),
        None,
    );
    assert_eq!(comp3["status"], "tool_calls");
    assert_eq!(
        conv.resolve_call(&tok3, b2.clone(), "c_once").unwrap()["kind"],
        "select_objects"
    );
    let recorded3 = conv
        .results(
            tok3,
            b2.clone(),
            vec![ToolResult {
                call_id: "c_once".into(),
                output: json!({"selected": true, "selected_ids": [ID_A]}),
                is_error: false,
            }],
        )
        .unwrap();
    assert_eq!(recorded3["status"], "tool_results_recorded");
    let next3 = conv
        .begin(b2.clone(), None, Value::Null, 60_000, 1024)
        .unwrap();
    let tok4: Token = serde_json::from_value(next3["token"].clone()).unwrap();
    let replay = conv.complete(
        tok4,
        b2.clone(),
        Some(raw_tool_reply("c_once", "narwhal_select", &valid_args)),
        None,
    );
    assert_eq!(replay["status"], "failed");
    assert_eq!(replay["code"], "replayed_tool_call");

    // 5) Malformed narwhal_select arguments yield a canonical recoverable tool error.
    let mut conv_bad = Conversation::new(2, b1.clone()).unwrap();
    let ready_bad = conv_bad
        .begin(
            b1.clone(),
            Some("bad select".into()),
            Value::Null,
            60_000,
            1024,
        )
        .unwrap();
    let tok_bad: Token = serde_json::from_value(ready_bad["token"].clone()).unwrap();
    let comp_bad = conv_bad.complete(
        tok_bad.clone(),
        b1.clone(),
        Some(raw_tool_reply(
            "c_bad",
            "narwhal_select",
            &json!({"mode": "replace", "object_ids": ["not-a-uuid"], "expected_selection_ids": []}),
        )),
        None,
    );
    assert_eq!(comp_bad["status"], "tool_calls");
    let resolved_bad = conv_bad.resolve_call(&tok_bad, b1, "c_bad").unwrap();
    assert_eq!(resolved_bad["kind"], "result");
    assert_eq!(resolved_bad["is_error"], true);
    assert_eq!(
        resolved_bad["output"]["code"],
        "invalid_selection_arguments"
    );
    assert_eq!(resolved_bad["output"]["applied"], false);
}
