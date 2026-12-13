//! Wave 30 integration tests for OURS bounded organic control-net variation
//! (`narwhal_surface_net_variation`, Issue #646).

use narwhal_automation::{
    catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling::{Action, Batch, Context},
    narwhal_workflow_json,
    provider::{Provider, ToolCall, ToolResult},
    surface_net_variation::{self, ControlPointDelta, VariationRequest},
};
use serde_json::{Map, Value, json};

const OUTPUT_CAPACITY: usize = 524_288;

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::Openai,
            model: "gpt-test".into(),
            endpoint: "http://127.0.0.1:8080/v1/chat/completions".into(),
            credential_env: "OPENAI_API_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn raw_tool_call(id: &str, name: &str, args: &Value) -> String {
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
                        "arguments": args.to_string()
                    }
                }]
            }
        }]
    })
    .to_string()
}

fn rpc_stateless(payload: &Value) -> Value {
    let raw = serde_json::to_vec(payload).unwrap();
    let mut out = vec![0u8; OUTPUT_CAPACITY];
    let size =
        unsafe { narwhal_workflow_json(0, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len()) };
    assert!(size > 0 && (size as usize) <= out.len());
    serde_json::from_slice(&out[..size as usize]).unwrap()
}

/// Asymmetric 4x4 bicubic homogeneous control net.
/// Includes an explicit weight-2 interior point at (1, 1) = [2, 4, 6, 2]
/// (Cartesian [1, 2, 3]) and weight-1.5 interior point at (2, 2) = [9, 12, 3, 1.5]
/// (Cartesian [6, 8, 2]).
fn asymmetric_4x4_points() -> Vec<Vec<[f64; 4]>> {
    vec![
        vec![
            [0.0, 0.0, 0.0, 1.0],
            [0.0, 3.0, 0.2, 1.0],
            [0.0, 7.0, 0.1, 1.0],
            [0.0, 11.0, 0.0, 1.0],
        ],
        vec![
            [2.0, 0.0, 0.5, 1.0],
            [2.0, 4.0, 6.0, 2.0], // (1,1): Cartesian (1, 2, 3), weight 2
            [3.0, 7.5, 1.0, 1.0],
            [2.5, 11.5, 0.3, 1.0],
        ],
        vec![
            [6.0, 0.5, 0.4, 1.0],
            [5.5, 3.5, 1.2, 1.0],
            [9.0, 12.0, 3.0, 1.5], // (2,2): Cartesian (6, 8, 2), weight 1.5
            [6.5, 12.0, 0.2, 1.0],
        ],
        vec![
            [10.0, 0.0, 0.0, 1.0],
            [10.5, 4.0, 0.1, 1.0],
            [11.0, 8.5, 0.2, 1.0],
            [12.0, 12.5, 0.0, 1.0],
        ],
    ]
}

fn clamped_bicubic_4_knots() -> Vec<f64> {
    // Full knot vector: count(4) + degree(3) + 1 = 8 entries.
    vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]
}

fn base_request(deltas: Vec<ControlPointDelta>, preserve_boundary: bool) -> VariationRequest {
    VariationRequest {
        degree_u: 3,
        degree_v: 3,
        points: asymmetric_4x4_points(),
        knots_u: clamped_bicubic_4_knots(),
        knots_v: clamped_bicubic_4_knots(),
        deltas,
        preserve_boundary,
        label: Some("Organic hull panel variation".into()),
        name: Some("Hull panel draft".into()),
        replace: None,
    }
}

#[test]
fn asymmetric_4x4_center_rise_preserves_knots_weights_and_boundary_with_rational_deltas() {
    let original_points = asymmetric_4x4_points();
    let original_ku = clamped_bicubic_4_knots();
    let original_kv = clamped_bicubic_4_knots();
    let req = base_request(
        vec![
            ControlPointDelta {
                u: 1,
                v: 1,
                delta: [0.0, 0.0, 3.0],
            },
            ControlPointDelta {
                u: 2,
                v: 2,
                delta: [1.0, -2.0, 4.0],
            },
        ],
        true,
    );

    let draft = surface_net_variation::author_draft(&req).expect("valid interior variation");
    assert_eq!(draft["status"], "surface_net_variation_draft");
    assert_eq!(draft["applied"], false);
    assert_eq!(draft["draft_only"], true);
    assert_eq!(draft["requires_modeling_review"], true);
    assert_eq!(draft["authority_carried"], false);
    assert_eq!(draft["surface_topology"], "single_untrimmed_nurbs_surface");
    assert_eq!(draft["mesh_vertices_altered"], false);
    assert_eq!(draft["preserve_boundary"], true);
    assert_eq!(draft["boundary_preserved"], true);
    assert_eq!(draft["knots_preserved"], true);
    assert_eq!(draft["weights_preserved"], true);
    assert_eq!(
        draft["unmeasured_claims"],
        json!({
            "g2_continuity_verified": false,
            "airtight_verified": false,
            "aesthetic_improvement_claimed": false
        })
    );

    let action: Action = serde_json::from_value(draft["action"].clone()).expect("valid action");
    let Action::NurbsSurface {
        degree_u,
        degree_v,
        points,
        knots_u,
        knots_v,
    } = action
    else {
        panic!("expected Action::NurbsSurface");
    };
    assert_eq!(degree_u, 3);
    assert_eq!(degree_v, 3);
    assert_eq!(knots_u, original_ku);
    assert_eq!(knots_v, original_kv);

    // Literal rational control: P=[2,4,6,2] + w*delta(0,0,3) = [2,4,12,2].
    assert_eq!(points[1][1], [2.0, 4.0, 12.0, 2.0]);
    // Weight-1.5 interior point: [9,12,3,1.5] + 1.5*[1,-2,4] = [10.5, 9.0, 9.0, 1.5].
    assert_eq!(points[2][2], [10.5, 9.0, 9.0, 1.5]);

    // Unedited interior points and ALL 12 boundary points remain bit-for-bit identical;
    // ALL 16 weights remain bit-for-bit identical.
    for u in 0..4 {
        for v in 0..4 {
            assert_eq!(
                points[u][v][3], original_points[u][v][3],
                "weight ({u},{v})"
            );
            if (u, v) != (1, 1) && (u, v) != (2, 2) {
                assert_eq!(points[u][v], original_points[u][v], "unedited ({u},{v})");
            }
        }
    }

    // Returned batch_draft must pass normal modeling::Batch validation.
    let batch: Batch =
        serde_json::from_value(draft["batch_draft"].clone()).expect("valid batch_draft");
    assert!(batch.validate(0.001).is_ok());
    assert_eq!(batch.steps.len(), 1);
    assert!(batch.steps[0].publish);
}

#[test]
fn rational_weight_two_cartesian_delta_scales_by_weight() {
    // Independent literal from issue #646:
    // P = [2, 4, 6, 2] (Cartesian [1, 2, 3]), delta = [0, 0, 3]
    // -> new Cartesian [1, 2, 6], homogeneous [2, 4, 12, 2].
    let req = base_request(
        vec![ControlPointDelta {
            u: 1,
            v: 1,
            delta: [0.0, 0.0, 3.0],
        }],
        true,
    );
    let draft = surface_net_variation::author_draft(&req).expect("weight-2 delta succeeds");
    let edited = &draft["action"]["points"][1][1];
    assert_eq!(edited, &json!([2.0, 4.0, 12.0, 2.0]));
    let w = edited[3].as_f64().unwrap();
    let cart_z = edited[2].as_f64().unwrap() / w;
    assert_eq!(cart_z, 6.0);
}

#[test]
fn preserve_boundary_permits_only_four_interior_indices_on_4x4_and_refuses_boundary() {
    // All 4 interior indices on a 4x4 net succeed when preserve_boundary=true.
    let all_interior = base_request(
        vec![
            ControlPointDelta {
                u: 1,
                v: 1,
                delta: [0.0, 0.0, 1.0],
            },
            ControlPointDelta {
                u: 1,
                v: 2,
                delta: [0.0, 0.0, 1.5],
            },
            ControlPointDelta {
                u: 2,
                v: 1,
                delta: [0.0, 0.0, -0.5],
            },
            ControlPointDelta {
                u: 2,
                v: 2,
                delta: [0.0, 0.0, 2.0],
            },
        ],
        true,
    );
    let draft = surface_net_variation::author_draft(&all_interior).expect("all 4 interior ok");
    assert_eq!(draft["boundary_preserved"], true);

    // Every boundary index (including literal (0,1)) refuses when preserve_boundary=true.
    for (u, v) in [(0, 1), (0, 0), (1, 0), (2, 3), (3, 2), (3, 3)] {
        let req = base_request(
            vec![ControlPointDelta {
                u,
                v,
                delta: [0.0, 0.0, 1.0],
            }],
            true,
        );
        assert_eq!(
            surface_net_variation::author_draft(&req),
            Err("boundary_edit_forbidden"),
            "boundary ({u},{v}) must refuse"
        );
    }

    // With preserve_boundary=false, editing (0,1) is permitted and honestly reported.
    let allow_boundary = base_request(
        vec![ControlPointDelta {
            u: 0,
            v: 1,
            delta: [0.0, 0.0, 2.0],
        }],
        false,
    );
    let draft = surface_net_variation::author_draft(&allow_boundary).expect("boundary allowed");
    assert_eq!(draft["preserve_boundary"], false);
    assert_eq!(draft["boundary_preserved"], false);
    assert_eq!(draft["action"]["points"][0][1], json!([0.0, 3.0, 2.2, 1.0]));
}

#[test]
fn bounds_and_unsupported_domains_are_refused_by_name() {
    // 8x8 bicubic net succeeds.
    let pts_8x8: Vec<Vec<[f64; 4]>> = (0..8)
        .map(|u| {
            (0..8)
                .map(|v| [u as f64, v as f64, 0.0, 1.0])
                .collect::<Vec<_>>()
        })
        .collect();
    let knots_8 = vec![0.0, 0.0, 0.0, 0.0, 0.2, 0.4, 0.6, 0.8, 1.0, 1.0, 1.0, 1.0];
    let ok_8x8 = VariationRequest {
        degree_u: 3,
        degree_v: 3,
        points: pts_8x8.clone(),
        knots_u: knots_8.clone(),
        knots_v: knots_8.clone(),
        deltas: vec![ControlPointDelta {
            u: 4,
            v: 5,
            delta: [0.0, 0.0, 2.5],
        }],
        preserve_boundary: true,
        label: None,
        name: None,
        replace: None,
    };
    assert!(surface_net_variation::author_draft(&ok_8x8).is_ok());

    // 9x8 net refuses.
    let mut pts_9x8 = pts_8x8;
    pts_9x8.push(vec![[8.0, 0.0, 0.0, 1.0]; 8]);
    let mut too_large = ok_8x8.clone();
    too_large.points = pts_9x8;
    too_large.knots_u = vec![
        0.0, 0.0, 0.0, 0.0, 0.1, 0.2, 0.4, 0.6, 0.8, 1.0, 1.0, 1.0, 1.0,
    ];
    assert_eq!(
        surface_net_variation::author_draft(&too_large),
        Err("control_net_too_large")
    );

    // Degree > 3 refuses.
    let mut bad_deg = base_request(
        vec![ControlPointDelta {
            u: 1,
            v: 1,
            delta: [0.0, 0.0, 1.0],
        }],
        true,
    );
    bad_deg.degree_u = 4;
    assert_eq!(
        surface_net_variation::author_draft(&bad_deg),
        Err("invalid_surface_net_degree")
    );

    // Delta component / norm out of bounds refuses.
    let big_delta = base_request(
        vec![ControlPointDelta {
            u: 1,
            v: 1,
            delta: [0.0, 0.0, 10_001.0],
        }],
        true,
    );
    assert_eq!(
        surface_net_variation::author_draft(&big_delta),
        Err("delta_out_of_bounds")
    );
    let big_norm = base_request(
        vec![ControlPointDelta {
            u: 1,
            v: 1,
            delta: [8_000.0, 8_000.0, 0.0],
        }],
        true,
    );
    assert_eq!(
        surface_net_variation::author_draft(&big_norm),
        Err("delta_out_of_bounds")
    );

    // Coordinate magnitude overflow after weighting refuses.
    let mut near_limit = base_request(
        vec![ControlPointDelta {
            u: 1,
            v: 1,
            delta: [0.0, 0.0, 20.0],
        }],
        true,
    );
    near_limit.points[1][1] = [0.0, 0.0, 999_000.0, 1_000.0];
    assert_eq!(
        surface_net_variation::author_draft(&near_limit),
        Err("coordinate_out_of_bounds")
    );

    // Duplicate delta index refuses.
    let dup = base_request(
        vec![
            ControlPointDelta {
                u: 1,
                v: 1,
                delta: [0.0, 0.0, 1.0],
            },
            ControlPointDelta {
                u: 1,
                v: 1,
                delta: [0.0, 0.0, 2.0],
            },
        ],
        true,
    );
    assert_eq!(
        surface_net_variation::author_draft(&dup),
        Err("duplicate_control_point_delta")
    );

    // Empty deltas refuses.
    assert_eq!(
        surface_net_variation::author_draft(&base_request(vec![], true)),
        Err("empty_control_point_deltas")
    );

    // Trimmed, multiface, mesh, and unmeasured quality claims refuse by name.
    let base_map: Map<String, Value> = serde_json::to_value(base_request(
        vec![ControlPointDelta {
            u: 1,
            v: 1,
            delta: [0.0, 0.0, 1.0],
        }],
        true,
    ))
    .unwrap()
    .as_object()
    .unwrap()
    .clone();

    for (key, val, expected_err) in [
        ("trimmed", json!(true), "trimmed_surface_unsupported"),
        ("faces", json!(2), "multiface_surface_unsupported"),
        (
            "mesh_vertices",
            json!([]),
            "mesh_vertex_editing_unsupported",
        ),
        ("g2", json!(true), "unmeasured_quality_claim_refused"),
        ("airtight", json!(true), "unmeasured_quality_claim_refused"),
        (
            "aesthetic",
            json!("better"),
            "unmeasured_quality_claim_refused",
        ),
        ("auto_approve", json!(true), "invalid_surface_net_arguments"),
    ] {
        let mut args = base_map.clone();
        args.insert(key.into(), val);
        assert_eq!(
            surface_net_variation::validate(&args),
            Err(expected_err),
            "key {key} must refuse with {expected_err}"
        );
    }
}

#[test]
fn conversation_resolve_call_is_draft_only_and_enforces_lifecycle_controls() {
    // 1. Registered in catalog::definitions() (draft-only; not activated in default agent_definitions before host qualification).
    assert!(
        catalog::definitions()
            .iter()
            .any(|t| t.name == "narwhal_surface_net_variation")
    );

    let b = binding("doc-D");
    let mut conv = Conversation::new(1, b.clone()).unwrap();
    let ready = conv
        .begin(
            b.clone(),
            Some("Author a gentle center rise on the 4x4 surface control net.".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();

    let args = serde_json::to_value(base_request(
        vec![ControlPointDelta {
            u: 1,
            v: 1,
            delta: [0.0, 0.0, 3.0],
        }],
        true,
    ))
    .unwrap();
    let call = ToolCall {
        id: "net_draft_1".into(),
        name: "narwhal_surface_net_variation".into(),
        arguments: args.as_object().unwrap().clone(),
    };
    assert!(catalog::validate(&call).is_ok());

    let outcome = conv.complete(
        tok.clone(),
        b.clone(),
        Some(raw_tool_call(
            "net_draft_1",
            "narwhal_surface_net_variation",
            &args,
        )),
        None,
    );
    assert_eq!(outcome["status"], "tool_calls");

    // Draft-only resolve_call returns kind="result" directly, with zero publication/Undo.
    let resolved = conv
        .resolve_call(&tok, b.clone(), "net_draft_1")
        .expect("draft-only resolve_call succeeds");
    assert_eq!(resolved["kind"], "result");
    assert_eq!(resolved["output"]["status"], "surface_net_variation_draft");
    assert_eq!(resolved["output"]["applied"], false);
    assert_eq!(resolved["output"]["draft_only"], true);
    assert_eq!(resolved["output"]["requires_modeling_review"], true);
    assert_eq!(resolved["output"]["authority_carried"], false);
    assert_eq!(
        resolved["output"]["action"]["points"][1][1],
        json!([2.0, 4.0, 12.0, 2.0])
    );

    // Zero modeling review ticket was created by the draft call.
    assert!(
        conv.stage_modeling(
            tok.clone(),
            b.clone(),
            "net_draft_1".into(),
            Context {
                document_session: "doc-D".into(),
                fingerprint: "1".repeat(64),
                units: "Millimeters".into(),
                tolerance: 0.001,
                command_idle: true,
                layer_available: true,
                undo_ready: true,
                undo_top_serial: 0,
            }
        )
        .is_err()
    );

    // Feed tool result back; verify normal modeling review is still required and enforces R1->R2 stale refusal.
    let res_ack = conv
        .results(
            tok.clone(),
            b.clone(),
            vec![ToolResult {
                call_id: "net_draft_1".into(),
                is_error: false,
                output: resolved["output"].clone(),
            }],
        )
        .expect("accept draft tool result");
    assert_eq!(res_ack["status"], "tool_results_recorded");

    let ready2 = conv
        .begin(b.clone(), None, Value::Null, 30_000, 2048)
        .unwrap();
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();

    // Replaying the same call_id fails.
    let replay = conv.complete(
        tok2.clone(),
        b.clone(),
        Some(raw_tool_call(
            "net_draft_1",
            "narwhal_surface_net_variation",
            &args,
        )),
        None,
    );
    assert_eq!(replay["status"], "failed");
    assert_eq!(replay["code"], "replayed_tool_call");

    // Malformed boundary edit via live Conversation returns recoverable error with applied=false.
    let ready_bad = conv
        .begin(
            b.clone(),
            Some("Try boundary edit with preserve_boundary=true.".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok_bad: Token = serde_json::from_value(ready_bad["token"].clone()).unwrap();
    let bad_args = serde_json::to_value(base_request(
        vec![ControlPointDelta {
            u: 0,
            v: 1,
            delta: [0.0, 0.0, 1.0],
        }],
        true,
    ))
    .unwrap();
    let bad_outcome = conv.complete(
        tok_bad.clone(),
        b.clone(),
        Some(raw_tool_call(
            "net_bad_boundary",
            "narwhal_surface_net_variation",
            &bad_args,
        )),
        None,
    );
    assert_eq!(bad_outcome["status"], "tool_calls");
    let bad_resolved = conv
        .resolve_call(&tok_bad, b.clone(), "net_bad_boundary")
        .expect("recoverable malformed tool call");
    assert_eq!(bad_resolved["kind"], "result");
    assert_eq!(bad_resolved["is_error"], true);
    assert_eq!(bad_resolved["output"]["code"], "boundary_edit_forbidden");
    assert_eq!(bad_resolved["output"]["applied"], false);
    conv.results(
        tok_bad,
        b.clone(),
        vec![ToolResult {
            call_id: "net_bad_boundary".into(),
            is_error: true,
            output: bad_resolved["output"].clone(),
        }],
    )
    .expect("record recoverable error result");

    // Submit the drafted batch via narwhal_model -> requires normal stage/decide/consume and refuses R1->R2 stale context.
    let ready3 = conv
        .begin(
            b.clone(),
            Some("Stage the drafted surface for review.".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok3: Token = serde_json::from_value(ready3["token"].clone()).unwrap();
    let batch_args = resolved["output"]["batch_draft"].clone();
    let model_outcome = conv.complete(
        tok3.clone(),
        b.clone(),
        Some(raw_tool_call("model_draft_1", "narwhal_model", &batch_args)),
        None,
    );
    assert_eq!(model_outcome["status"], "tool_calls");
    let ctx_r1 = Context {
        document_session: "doc-D".into(),
        fingerprint: "1".repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        layer_available: true,
        undo_ready: true,
        undo_top_serial: 0,
    };
    let ctx_r2 = Context {
        document_session: "doc-D".into(),
        fingerprint: "2".repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        layer_available: true,
        undo_ready: true,
        undo_top_serial: 0,
    };
    let staged = conv
        .stage_modeling(tok3.clone(), b.clone(), "model_draft_1".into(), ctx_r1)
        .expect("stage drafted nurbs_surface batch");
    let ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    assert_eq!(
        conv.decide_modeling(ticket, b.clone(), ctx_r2, true),
        Err("modeling_context_stale")
    );

    // Cancel clears pending calls; replaced session (rebind) refuses stale tokens.
    conv.cancel();
    assert_eq!(
        conv.resolve_call(&tok3, b.clone(), "model_draft_1"),
        Err("no_pending_tools")
    );
    conv.rebind(binding("doc-D-rebound")).unwrap();
    assert_eq!(
        conv.complete(
            tok3,
            b,
            Some(raw_tool_call(
                "after_rebind",
                "narwhal_surface_net_variation",
                &args
            )),
            None
        )["status"],
        "stale"
    );
}

#[test]
fn stateless_c_abi_dispatch_matches_direct_rust_api() {
    let req = base_request(
        vec![ControlPointDelta {
            u: 1,
            v: 1,
            delta: [0.0, 0.0, 3.0],
        }],
        true,
    );
    let response = rpc_stateless(&json!({
        "op": "surface_net_variation",
        "request": req
    }));
    assert_eq!(response["status"], "surface_net_variation_draft");
    assert_eq!(response["applied"], false);
    assert_eq!(
        response["action"]["points"][1][1],
        json!([2.0, 4.0, 12.0, 2.0])
    );
}

#[test]
fn mcp_schema_validation_and_c_abi_dispatch_match_in_app_route() {
    assert_eq!(
        narwhal_automation::modeling::mcp_schema("narwhal.surface_net_variation"),
        surface_net_variation::schema()
    );

    let req = base_request(
        vec![
            ControlPointDelta {
                u: 1,
                v: 1,
                delta: [0.0, 0.0, 3.0],
            },
            ControlPointDelta {
                u: 2,
                v: 2,
                delta: [1.0, -2.0, 4.0],
            },
        ],
        true,
    );
    let args_val = serde_json::to_value(&req).unwrap();
    let args_map = args_val.as_object().unwrap();
    assert_eq!(
        narwhal_automation::modeling::validate_mcp("narwhal.surface_net_variation", args_map),
        Ok(())
    );
    let validate_resp = rpc_stateless(&json!({
        "op": "validate_modeling_mcp",
        "name": "narwhal.surface_net_variation",
        "arguments": args_val
    }));
    assert_eq!(validate_resp["status"], "valid_modeling_mcp");

    let mut bad_boundary = serde_json::to_value(base_request(
        vec![ControlPointDelta {
            u: 0,
            v: 1,
            delta: [0.0, 0.0, 1.0],
        }],
        true,
    ))
    .unwrap();
    assert_eq!(
        narwhal_automation::modeling::validate_mcp(
            "narwhal.surface_net_variation",
            bad_boundary.as_object().unwrap()
        ),
        Err("boundary_edit_forbidden")
    );
    bad_boundary
        .as_object_mut()
        .unwrap()
        .insert("trimmed".into(), json!(true));
    assert_eq!(
        narwhal_automation::modeling::validate_mcp(
            "narwhal.surface_net_variation",
            bad_boundary.as_object().unwrap()
        ),
        Err("trimmed_surface_unsupported")
    );
}
