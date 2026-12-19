//! Wave 30: Read-only typed candidate revision comparison (`narwhal_compare_candidates` /
//! `narwhal.compare_candidates`). Never executes, stages, or approves either batch.

use narwhal_automation::{
    actions,
    candidate_diff::{self, MAX_DIFF_RECORDS},
    catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling::{self, Action, Batch, Step},
    narwhal_workflow_json,
    provider::{Provider, ToolCall},
};
use serde_json::{Map, Value, json};

const UUID_1: &str = "11111111-1111-4111-8111-111111111111";
const UUID_2: &str = "22222222-2222-4222-8222-222222222222";
const UUID_3: &str = "33333333-3333-4333-8333-333333333333";

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "local-test-model".into(),
            endpoint: "http://127.0.0.1:1234/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn circle_batch(radius: f64, name: &str) -> Batch {
    Batch {
        label: "circle candidate".into(),
        steps: vec![Step {
            id: "s".into(),
            name: name.into(),
            publish: true,
            replace: None,
            action: Action::Circle {
                center: [0.0, 0.0, 0.0],
                radius,
            },
        }],
    }
}

fn extrude_batch(distance: f64) -> Batch {
    Batch {
        label: "extrude candidate".into(),
        steps: vec![
            Step {
                id: "c".into(),
                name: "Profile".into(),
                publish: false,
                replace: None,
                action: Action::Circle {
                    center: [0.0, 0.0, 0.0],
                    radius: 2.0,
                },
            },
            Step {
                id: "e".into(),
                name: "Boss".into(),
                publish: true,
                replace: None,
                action: Action::Extrude {
                    source: "c".into(),
                    distance,
                    direction: [0.0, 0.0, 1.0],
                    solid: true,
                },
            },
        ],
    }
}

fn raw_tool(id: &str, name: &str, args: &Value) -> String {
    json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": serde_json::to_string(args).unwrap()
                    }
                }]
            }
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 20, "total_tokens": 30}
    })
    .to_string()
}

fn ffi_exchange(handle: u64, payload: &Value) -> Value {
    let input = serde_json::to_vec(payload).unwrap();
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
    assert!(written > 0, "FFI call failed: {written}");
    serde_json::from_slice(&output[..written as usize]).unwrap()
}

#[test]
fn circle_radius_and_extrusion_distance_diffs_are_exact_literals() {
    let circle_diff =
        candidate_diff::compare(&circle_batch(2.0, "Rim"), &circle_batch(3.0, "Rim")).unwrap();
    assert_eq!(circle_diff["read_only"], true);
    assert_eq!(circle_diff["executed"], false);
    assert_eq!(circle_diff["staged"], false);
    assert_eq!(circle_diff["approved"], false);
    assert_eq!(circle_diff["syntactic_diff_only"], true);
    assert_eq!(circle_diff["geometric_equivalence_claimed"], false);
    assert_eq!(circle_diff["identical_syntax"], false);
    assert_eq!(circle_diff["paths"], json!(["steps.s.action.radius"]));
    assert_eq!(
        circle_diff["geometry_parameter_changes"],
        json!(["steps.s.action.radius"])
    );
    assert_eq!(circle_diff["output_name_changes"], json!([]));
    assert_eq!(circle_diff["changes"].as_array().unwrap().len(), 1);
    assert_eq!(circle_diff["changes"][0]["path"], "steps.s.action.radius");
    assert_eq!(circle_diff["changes"][0]["kind"], "changed");
    assert_eq!(circle_diff["changes"][0]["category"], "geometry_parameter");
    assert_eq!(circle_diff["changes"][0]["old"], json!(2.0));
    assert_eq!(circle_diff["changes"][0]["new"], json!(3.0));

    let extrude_diff = candidate_diff::compare(&extrude_batch(5.0), &extrude_batch(7.0)).unwrap();
    assert_eq!(extrude_diff["paths"], json!(["steps.e.action.distance"]));
    assert_eq!(
        extrude_diff["geometry_parameter_changes"],
        json!(["steps.e.action.distance"])
    );
    assert_eq!(extrude_diff["output_name_changes"], json!([]));
    assert_eq!(extrude_diff["changes"].as_array().unwrap().len(), 1);
    assert_eq!(extrude_diff["changes"][0]["old"], json!(5.0));
    assert_eq!(extrude_diff["changes"][0]["new"], json!(7.0));
    assert_eq!(extrude_diff["references"]["base_step_refs"], json!(["c"]));
    assert_eq!(
        extrude_diff["references"]["candidate_step_refs"],
        json!(["c"])
    );
    assert_eq!(extrude_diff["references"]["added"], json!([]));
    assert_eq!(extrude_diff["references"]["removed"], json!([]));
}

#[test]
fn output_name_changes_are_distinguished_from_geometry_parameter_changes() {
    let diff =
        candidate_diff::compare(&circle_batch(2.0, "Rim A"), &circle_batch(2.0, "Rim B")).unwrap();
    assert_eq!(diff["paths"], json!(["steps.s.name"]));
    assert_eq!(diff["output_name_changes"], json!(["steps.s.name"]));
    assert_eq!(diff["geometry_parameter_changes"], json!([]));
    assert_eq!(diff["steps"][0]["output_name_changed"], true);
    assert_eq!(diff["steps"][0]["geometry_parameter_changes"], json!([]));

    let attr_base = Batch {
        label: "attr".into(),
        steps: vec![Step {
            id: "a".into(),
            name: "Rename".into(),
            publish: true,
            replace: Some(UUID_1.into()),
            action: Action::Attributes {
                source: UUID_1.into(),
                name: Some("OldName".into()),
                layer_id: None,
                color: Some([10, 20, 30]),
                visible: Some(true),
                user_text: None,
            },
        }],
    };
    let attr_cand = Batch {
        label: "attr".into(),
        steps: vec![Step {
            id: "a".into(),
            name: "Rename".into(),
            publish: true,
            replace: Some(UUID_1.into()),
            action: Action::Attributes {
                source: UUID_1.into(),
                name: Some("NewName".into()),
                layer_id: None,
                color: Some([10, 20, 40]),
                visible: Some(true),
                user_text: None,
            },
        }],
    };
    let attr_diff = candidate_diff::compare(&attr_base, &attr_cand).unwrap();
    assert_eq!(
        attr_diff["output_name_changes"],
        json!(["steps.a.action.name"])
    );
    assert_eq!(attr_diff["geometry_parameter_changes"], json!([]));
    assert_eq!(
        attr_diff["paths"],
        json!(["steps.a.action.color", "steps.a.action.name"])
    );
}

#[test]
fn invalid_forward_reference_refuses_before_diff_and_valid_reorder_is_tracked() {
    let base = extrude_batch(5.0);
    let mut invalid_reordered = extrude_batch(5.0);
    invalid_reordered.steps.swap(0, 1);
    assert_eq!(
        candidate_diff::compare(&base, &invalid_reordered),
        Err("unresolved_modeling_reference")
    );
    assert_eq!(
        candidate_diff::compare(&invalid_reordered, &base),
        Err("unresolved_modeling_reference")
    );

    let indep_base = Batch {
        label: "two circles".into(),
        steps: vec![
            Step {
                id: "a".into(),
                name: "A".into(),
                publish: true,
                replace: None,
                action: Action::Circle {
                    center: [0.0, 0.0, 0.0],
                    radius: 1.0,
                },
            },
            Step {
                id: "b".into(),
                name: "B".into(),
                publish: true,
                replace: None,
                action: Action::Circle {
                    center: [5.0, 0.0, 0.0],
                    radius: 2.0,
                },
            },
        ],
    };
    let mut indep_swapped = indep_base.clone();
    indep_swapped.steps.swap(0, 1);
    let diff = candidate_diff::compare(&indep_base, &indep_swapped).unwrap();
    assert_eq!(diff["identical_syntax"], false);
    assert_eq!(diff["geometric_equivalence_claimed"], false);
    assert_eq!(diff["paths"], json!([]));
    assert_eq!(
        diff["reordered_steps"],
        json!([
            {"id": "a", "base_index": 0, "candidate_index": 1},
            {"id": "b", "base_index": 1, "candidate_index": 0}
        ])
    );
}

#[test]
fn preserves_numeric_types_signed_values_references_and_published_replaced_sets() {
    // Syntactic identity never claims geometric equivalence.
    let same = candidate_diff::compare(&circle_batch(2.0, "A"), &circle_batch(2.0, "A")).unwrap();
    assert_eq!(same["identical_syntax"], true);
    assert_eq!(same["syntactic_diff_only"], true);
    assert_eq!(same["geometric_equivalence_claimed"], false);
    assert_eq!(same["paths"], json!([]));

    // Signed zero and negative coordinates are preserved.
    let mut neg_zero = circle_batch(2.0, "A");
    neg_zero.steps[0].action = Action::Circle {
        center: [-0.0, -5.0, 0.0],
        radius: 2.0,
    };
    let mut pos_zero = circle_batch(2.0, "A");
    pos_zero.steps[0].action = Action::Circle {
        center: [0.0, 5.0, 0.0],
        radius: 2.0,
    };
    let sign_diff = candidate_diff::compare(&neg_zero, &pos_zero).unwrap();
    assert_eq!(sign_diff["paths"], json!(["steps.s.action.center"]));
    assert_eq!(sign_diff["changes"][0]["old"], json!([-0.0, -5.0, 0.0]));
    assert_eq!(sign_diff["changes"][0]["new"], json!([0.0, 5.0, 0.0]));

    // Integer degree in NURBS preserves integer JSON type.
    let nurbs_base = Batch {
        label: "nurbs".into(),
        steps: vec![Step {
            id: "n".into(),
            name: "Curve".into(),
            publish: true,
            replace: Some(UUID_1.into()),
            action: Action::Nurbs {
                degree: 2,
                points: vec![
                    [0.0, 0.0, 0.0, 1.0],
                    [1.0, 1.0, 0.0, 1.0],
                    [2.0, 0.0, 0.0, 1.0],
                    [3.0, 1.0, 0.0, 1.0],
                ],
                knots: vec![0.0, 0.0, 0.5, 1.0, 1.0],
                closed: false,
            },
        }],
    };
    let nurbs_cand = Batch {
        label: "nurbs".into(),
        steps: vec![Step {
            id: "n".into(),
            name: "Curve".into(),
            publish: true,
            replace: Some(UUID_2.into()),
            action: Action::Nurbs {
                degree: 3,
                points: vec![
                    [0.0, 0.0, 0.0, 1.0],
                    [1.0, 1.0, 0.0, 1.0],
                    [2.0, 0.0, 0.0, 1.0],
                    [3.0, 1.0, 0.0, 1.0],
                ],
                knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                closed: false,
            },
        }],
    };
    let nurbs_diff = candidate_diff::compare(&nurbs_base, &nurbs_cand).unwrap();
    let deg_change = nurbs_diff["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["path"] == "steps.n.action.degree")
        .unwrap();
    assert!(deg_change["old"].is_u64());
    assert!(deg_change["new"].is_u64());
    assert_eq!(deg_change["old"], json!(2));
    assert_eq!(deg_change["new"], json!(3));
    assert_eq!(nurbs_diff["replaced_uuids"]["base"], json!([UUID_1]));
    assert_eq!(nurbs_diff["replaced_uuids"]["candidate"], json!([UUID_2]));
    assert_eq!(nurbs_diff["replaced_uuids"]["added"], json!([UUID_2]));
    assert_eq!(nurbs_diff["replaced_uuids"]["removed"], json!([UUID_1]));
    assert_eq!(nurbs_diff["replaced_uuids"]["unchanged"], json!([]));

    // Reference identity + added/removed steps + published step sets.
    let ref_base = Batch {
        label: "refs".into(),
        steps: vec![
            Step {
                id: "s1".into(),
                name: "Extrude1".into(),
                publish: true,
                replace: Some(UUID_1.into()),
                action: Action::Extrude {
                    source: UUID_1.into(),
                    distance: 4.0,
                    direction: [0.0, 0.0, 1.0],
                    solid: true,
                },
            },
            Step {
                id: "old_only".into(),
                name: "DropMe".into(),
                publish: true,
                replace: None,
                action: Action::Point {
                    point: [1.0, 2.0, 3.0],
                },
            },
        ],
    };
    let ref_cand = Batch {
        label: "refs".into(),
        steps: vec![
            Step {
                id: "s1".into(),
                name: "Extrude1".into(),
                publish: true,
                replace: Some(UUID_1.into()),
                action: Action::Extrude {
                    source: UUID_2.into(),
                    distance: 4.0,
                    direction: [0.0, 0.0, 1.0],
                    solid: true,
                },
            },
            Step {
                id: "new_only".into(),
                name: "AddMe".into(),
                publish: true,
                replace: Some(UUID_3.into()),
                action: Action::Point {
                    point: [4.0, 5.0, 6.0],
                },
            },
        ],
    };
    let ref_diff = candidate_diff::compare(&ref_base, &ref_cand).unwrap();
    assert_eq!(ref_diff["added_steps"], json!(["new_only"]));
    assert_eq!(ref_diff["removed_steps"], json!(["old_only"]));
    assert_eq!(ref_diff["references"]["base_object_uuids"], json!([UUID_1]));
    assert_eq!(
        ref_diff["references"]["candidate_object_uuids"],
        json!([UUID_2])
    );
    assert_eq!(ref_diff["references"]["added"], json!([UUID_2]));
    assert_eq!(ref_diff["references"]["removed"], json!([UUID_1]));
    assert_eq!(
        ref_diff["published_steps"]["base"],
        json!(["s1", "old_only"])
    );
    assert_eq!(
        ref_diff["published_steps"]["candidate"],
        json!(["s1", "new_only"])
    );
    assert_eq!(ref_diff["published_steps"]["added"], json!(["new_only"]));
    assert_eq!(ref_diff["published_steps"]["removed"], json!(["old_only"]));
    assert_eq!(ref_diff["replaced_uuids"]["unchanged"], json!([UUID_1]));
    assert_eq!(ref_diff["replaced_uuids"]["added"], json!([UUID_3]));
    assert_eq!(ref_diff["replaced_uuids"]["removed"], json!([]));
}

#[test]
fn diff_record_limit_is_256_and_refuses_rather_than_truncates() {
    // 43 steps * 6 changed fields per step (name + center + scale + translation + rotation_degrees + axis) = 258 changes,
    // or more simply: 42 boxes with 6 changes? A box has: name, publish? No, use Curve with 256 points!
    // Curve allows up to 256 points (`points.len() <= 256`).
    let make_curve = |offset: f64, label: &str| Batch {
        label: label.into(),
        steps: vec![Step {
            id: "c".into(),
            name: "Spline".into(),
            publish: true,
            replace: None,
            action: Action::Curve {
                points: (0..256)
                    .map(|i| [i as f64 + offset, (i % 7) as f64, 0.0])
                    .collect(),
                closed: false,
            },
        }],
    };

    // Exactly 256 diff records (256 changed points, same label): must succeed.
    let at_limit =
        candidate_diff::compare(&make_curve(0.0, "same"), &make_curve(1.0, "same")).unwrap();
    assert_eq!(at_limit["diff_record_count"], json!(MAX_DIFF_RECORDS));
    assert_eq!(at_limit["diff_record_limit"], json!(MAX_DIFF_RECORDS));

    // 257 diff records (1 label change + 256 point changes): must refuse, never truncate.
    assert_eq!(
        candidate_diff::compare(&make_curve(0.0, "base"), &make_curve(1.0, "cand")),
        Err("candidate_diff_limit_exceeded")
    );

    // 256 point changes + 2 order changes (258 total records): order changes count toward limit.
    let mut base_reord = make_curve(0.0, "same");
    let mut cand_reord = make_curve(1.0, "same");
    let c1 = Step {
        id: "r1".into(),
        name: "R1".into(),
        publish: true,
        replace: None,
        action: Action::Circle {
            center: [0.0, 0.0, 0.0],
            radius: 1.0,
        },
    };
    let c2 = Step {
        id: "r2".into(),
        name: "R2".into(),
        publish: true,
        replace: None,
        action: Action::Circle {
            center: [5.0, 0.0, 0.0],
            radius: 1.0,
        },
    };
    base_reord.steps.push(c1.clone());
    base_reord.steps.push(c2.clone());
    cand_reord.steps.push(c2);
    cand_reord.steps.push(c1);
    assert_eq!(
        candidate_diff::compare(&base_reord, &cand_reord),
        Err("candidate_diff_limit_exceeded")
    );

    // Provider conversation boundary refuses oversized reports (> 14 KiB) with a
    // clean recoverable error instead of accepting a call that would later fail
    // Conversation::results with tool_result_budget.
    let make_curve_n = |n: usize, offset: f64| Batch {
        label: "same".into(),
        steps: vec![Step {
            id: "c".into(),
            name: "Spline".into(),
            publish: true,
            replace: None,
            action: Action::Curve {
                points: (0..n)
                    .map(|i| [i as f64 + offset, (i % 7) as f64, 0.0])
                    .collect(),
                closed: false,
            },
        }],
    };
    let b1 = binding("doc-R1");
    let mut conv = Conversation::new(11, b1.clone()).unwrap();
    let ready = conv
        .begin(
            b1.clone(),
            Some("big diff".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let outcome = conv.complete(
        tok.clone(),
        b1.clone(),
        Some(raw_tool(
            "oversized_1",
            "narwhal_compare_candidates",
            &json!({"base": make_curve_n(80, 0.0), "candidate": make_curve_n(80, 1.0)}),
        )),
        None,
    );
    assert_eq!(outcome["status"], "tool_calls");
    let resolved = conv.resolve_call(&tok, b1.clone(), "oversized_1").unwrap();
    assert_eq!(resolved["kind"], "result");
    assert_eq!(resolved["is_error"], true);
    assert_eq!(
        resolved["output"]["code"],
        "candidate_diff_result_too_large"
    );
    // The canonical error result fits cleanly into Conversation::results().
    conv.results(
        tok,
        b1,
        vec![narwhal_automation::provider::ToolResult {
            call_id: "oversized_1".into(),
            is_error: true,
            output: resolved["output"].clone(),
        }],
    )
    .unwrap();
}

#[test]
fn strict_schema_validation_and_metadata_reader_isolation() {
    let base = json!(circle_batch(2.0, "A"));
    let cand = json!(circle_batch(3.0, "A"));

    // Valid MCP & catalog validation.
    let valid_args: Map<String, Value> =
        serde_json::from_value(json!({"base": base, "candidate": cand})).unwrap();
    assert!(modeling::validate_mcp("narwhal.compare_candidates", &valid_args).is_ok());
    assert!(
        catalog::validate(&ToolCall {
            id: "c1".into(),
            name: "narwhal_compare_candidates".into(),
            arguments: valid_args.clone(),
        })
        .is_ok()
    );

    // Metadata-only reader policy must refuse modeling candidate diff.
    assert_eq!(
        catalog::validate_read("narwhal.compare_candidates", &valid_args),
        Err("tool_not_allowed")
    );

    // Unknown top-level field refuses.
    let mut extra = valid_args.clone();
    extra.insert("approve".into(), json!(true));
    assert_eq!(
        modeling::validate_mcp("narwhal.compare_candidates", &extra),
        Err("invalid_candidate_diff_arguments")
    );

    // Missing candidate refuses.
    let missing: Map<String, Value> = serde_json::from_value(json!({"base": base})).unwrap();
    assert_eq!(
        modeling::validate_mcp("narwhal.compare_candidates", &missing),
        Err("invalid_candidate_diff_arguments")
    );

    // Unknown nested field inside batch refuses.
    let bad_nested: Map<String, Value> = serde_json::from_value(json!({
        "base": {"label": "ok", "steps": [], "unknown_flag": true},
        "candidate": cand
    }))
    .unwrap();
    assert_eq!(
        modeling::validate_mcp("narwhal.compare_candidates", &bad_nested),
        Err("invalid_candidate_diff_arguments")
    );

    // Schema registration check.
    assert!(catalog::agent_definitions().iter().any(
        |t| t.name == "narwhal_compare_candidates" && t.parameters == candidate_diff::schema()
    ));
    assert!(
        actions::agent_operations()["inspection_tools"]
            .as_array()
            .unwrap()
            .contains(&json!("narwhal_compare_candidates"))
    );
    assert_eq!(
        modeling::mcp_schema("narwhal.compare_candidates"),
        candidate_diff::schema()
    );
}

#[test]
fn conversation_and_ffi_lifecycle_controls_enforce_staleness_cancel_replay_and_zero_staging() {
    let b1 = binding("doc-R1");
    let b2 = binding("doc-R2");
    let args = json!({
        "base": extrude_batch(5.0),
        "candidate": extrude_batch(7.0),
    });

    // 1. Accepted-call flow via C ABI (`create` -> `begin` -> `complete` -> `resolve_call` -> `compare_candidates`).
    let created = ffi_exchange(0, &json!({"op": "create", "binding": b1}));
    let handle = created["handle"].as_u64().unwrap();
    let ready = ffi_exchange(
        handle,
        &json!({
            "op": "begin",
            "binding": b1,
            "text": "Compare extrusion revisions 5 vs 7",
            "context": Value::Null,
            "timeout_ms": 30_000,
            "max_tokens": 2048
        }),
    );
    let token = ready["token"].clone();
    let completed = ffi_exchange(
        handle,
        &json!({
            "op": "complete",
            "token": token,
            "binding": b1,
            "raw": raw_tool("diff_1", "narwhal_compare_candidates", &args),
            "failure": Value::Null
        }),
    );
    assert_eq!(completed["status"], "tool_calls");

    // Stale document revision R1 -> R2 refuses resolve_call.
    let stale_res = ffi_exchange(
        handle,
        &json!({
            "op": "resolve_call",
            "token": token,
            "binding": b2,
            "call_id": "diff_1"
        }),
    );
    assert_eq!(stale_res["status"], "failed");
    assert_eq!(stale_res["code"], "stale");
    assert_eq!(
        ffi_exchange(handle, &json!({"op": "close"}))["status"],
        "closed"
    );

    // 2. Fresh session: resolve_call -> compare_candidates succeeds and never stages a batch.
    let created2 = ffi_exchange(0, &json!({"op": "create", "binding": b1}));
    let handle2 = created2["handle"].as_u64().unwrap();
    let ready2 = ffi_exchange(
        handle2,
        &json!({
            "op": "begin",
            "binding": b1,
            "text": "Compare extrusion revisions",
            "context": Value::Null,
            "timeout_ms": 30_000,
            "max_tokens": 2048
        }),
    );
    let token2 = ready2["token"].clone();
    let completed2 = ffi_exchange(
        handle2,
        &json!({
            "op": "complete",
            "token": token2,
            "binding": b1,
            "raw": raw_tool("diff_2", "narwhal_compare_candidates", &args),
            "failure": Value::Null
        }),
    );
    assert_eq!(completed2["status"], "tool_calls");

    let resolved = ffi_exchange(
        handle2,
        &json!({
            "op": "resolve_call",
            "token": token2,
            "binding": b1,
            "call_id": "diff_2"
        }),
    );
    assert_eq!(resolved["kind"], "candidate_diff");
    let diff = ffi_exchange(
        handle2,
        &json!({
            "op": "compare_candidates",
            "base": resolved["arguments"]["base"],
            "candidate": resolved["arguments"]["candidate"]
        }),
    );
    assert_eq!(diff["paths"], json!(["steps.e.action.distance"]));
    assert_eq!(diff["staged"], false);
    assert_eq!(diff["approved"], false);
    assert_eq!(diff["executed"], false);

    // Attempting to stage a candidate_diff call as a modeling batch must refuse.
    let stage_attempt = ffi_exchange(
        handle2,
        &json!({
            "op": "stage_modeling",
            "owner": token2,
            "binding": b1,
            "call_id": "diff_2",
            "context": {
                "document_session": "doc-R1",
                "fingerprint": "a".repeat(64),
                "units": "Millimeters",
                "tolerance": 0.001,
                "command_idle": true,
                "undo_ready": true,
                "undo_top_serial": 0,
                "undo_next_serial": 1
            }
        }),
    );
    assert_eq!(
        stage_attempt["status"], "failed",
        "candidate diff must never be stageable: {stage_attempt}"
    );

    // Cancel clears pending calls; old token cannot resolve afterward.
    let _ = ffi_exchange(handle2, &json!({"op": "cancel"}));
    let after_cancel = ffi_exchange(
        handle2,
        &json!({
            "op": "resolve_call",
            "token": token2,
            "binding": b1,
            "call_id": "diff_2"
        }),
    );
    assert_eq!(after_cancel["status"], "failed");
    assert_eq!(
        ffi_exchange(handle2, &json!({"op": "close"}))["status"],
        "closed"
    );

    // 3. Invalid forward reference in provider tool call -> canonical recoverable error, zero diff.
    let mut bad_cand = extrude_batch(7.0);
    bad_cand.steps.swap(0, 1);
    let mut conv = Conversation::new(9, b1.clone()).unwrap();
    let ready3 = conv
        .begin(
            b1.clone(),
            Some("compare invalid".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok3: Token = serde_json::from_value(ready3["token"].clone()).unwrap();
    let outcome3 = conv.complete(
        tok3.clone(),
        b1.clone(),
        Some(raw_tool(
            "bad_ref_1",
            "narwhal_compare_candidates",
            &json!({"base": extrude_batch(5.0), "candidate": bad_cand}),
        )),
        None,
    );
    assert_eq!(outcome3["status"], "tool_calls");
    let resolved_err = conv.resolve_call(&tok3, b1.clone(), "bad_ref_1").unwrap();
    assert_eq!(resolved_err["kind"], "result");
    assert_eq!(resolved_err["is_error"], true);
    assert_eq!(
        resolved_err["output"]["code"],
        "unresolved_modeling_reference"
    );
    assert_eq!(resolved_err["output"]["applied"], false);

    // 4. Replayed call_id in a subsequent turn refuses with replayed_tool_call.
    conv.results(
        tok3,
        b1.clone(),
        vec![narwhal_automation::provider::ToolResult {
            call_id: "bad_ref_1".into(),
            is_error: true,
            output: resolved_err["output"].clone(),
        }],
    )
    .unwrap();
    let next = conv
        .begin(b1.clone(), None, Value::Null, 30_000, 2048)
        .unwrap();
    let tok4: Token = serde_json::from_value(next["token"].clone()).unwrap();
    let replay_out = conv.complete(
        tok4,
        b1,
        Some(raw_tool("bad_ref_1", "narwhal_compare_candidates", &args)),
        None,
    );
    assert_eq!(replay_out["status"], "failed");
    assert_eq!(replay_out["code"], "replayed_tool_call");
}
