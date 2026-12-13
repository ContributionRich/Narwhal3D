//! Independent-literal integration tests for Issue #658:
//! OURS typed rail-and-pipe modeling packet compiler (`narwhal_rail_pipe_design`
//! and `narwhal.rail_pipe_design`), explicit homogeneous cubic NURBS and Hermite
//! endpoint/handle authoring, dependency reporting, normalized-domain vs
//! arc-length honesty, and full Conversation/Gate lifecycle controls.

use narwhal_automation::catalog;
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::modeling::{self, Batch, Context, Ticket};
use narwhal_automation::provider::{Provider, ToolCall, ToolResult};
use narwhal_automation::rail_pipe_design::{self, RailInput, RailPipeDesignRequest};
use serde_json::{Map, Value, json};

const PIPE_UUID: &str = "11111111-2222-3333-4444-555555555501";
const RAIL_UUID: &str = "11111111-2222-3333-4444-555555555502";

fn assert_vec3_approx(actual: &Value, expected: [f64; 3], tol: f64) {
    let arr = actual.as_array().expect("expected 3-element array");
    assert_eq!(arr.len(), 3);
    for (i, exp) in expected.iter().enumerate() {
        let v = arr[i].as_f64().expect("expected finite f64");
        assert!(
            (v - exp).abs() <= tol,
            "coord {i}: got {v}, expected {exp} (tol {tol})"
        );
    }
}

fn literal_nurbs_args(cap: bool, publish_rail: Option<bool>) -> Map<String, Value> {
    let mut obj = json!({
        "rail": {
            "kind": "nurbs",
            "degree": 3,
            "points": [
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 0.0, 1.0, 1.0],
                [2.0, 0.0, 1.0, 1.0],
                [2.0, 0.0, 2.0, 1.0]
            ],
            "knots": [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            "closed": false
        },
        "radius": 0.1,
        "cap": cap
    })
    .as_object()
    .unwrap()
    .clone();
    if let Some(pub_rail) = publish_rail {
        obj.insert("publish_rail".into(), json!(pub_rail));
    }
    obj
}

fn literal_hermite_args(cap: bool) -> Map<String, Value> {
    json!({
        "rail": {
            "kind": "hermite",
            "p0": [0.0, 0.0, 0.0],
            "p3": [2.0, 0.0, 2.0],
            "start_handle": [0.0, 0.0, 1.0],
            "end_handle": [0.0, 0.0, 1.0]
        },
        "radius": 0.1,
        "cap": cap
    })
    .as_object()
    .unwrap()
    .clone()
}

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::Openai,
            model: "fixture-rail-pipe".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn context(doc: &str, fingerprint_char: char, undo_top_serial: u64) -> Context {
    Context {
        document_session: doc.into(),
        fingerprint: fingerprint_char.to_string().repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial,
    }
}

fn openai_tool_reply(call_id: &str, name: &str, args: &Value) -> Value {
    json!({
        "id": "chatcmpl-rail-pipe",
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
                        "arguments": serde_json::to_string(args).unwrap()
                    }
                }]
            }
        }]
    })
}

fn pipe_receipt(capped: bool) -> Value {
    json!({
        "applied": true,
        "undo_serial": 12,
        "objects": [{
            "step": "pipe",
            "object_id": PIPE_UUID,
            "type": "Brep",
            "valid": true,
            "solid": capped,
            "airtight": capped,
            "volume": if capped { 0.095 } else { 0.0 },
            "bounds": [[-0.1, -0.1, -0.1], [2.1, 0.1, 2.1]]
        }]
    })
}

#[test]
fn literal_cubic_bezier_single_published_output_and_cap_toggle() {
    let capped = rail_pipe_design::compile_from_args(&literal_nurbs_args(true, None)).unwrap();
    let open = rail_pipe_design::compile_from_args(&literal_nurbs_args(false, None)).unwrap();

    // Draft-only: zero tickets, approval, Build, image, or export consent.
    assert_eq!(capped["schema"], "narwhal.rail_pipe_design.v1");
    assert_eq!(capped["draft_only"], true);
    assert_eq!(capped["applied"], false);
    assert_eq!(capped["requires_review"], true);
    assert!(capped.get("ticket").is_none());
    assert!(capped.get("approval").is_none());

    // Exact two-step Batch: rail publish=false, pipe source=rail, radius=0.1, cap=true, publish=true.
    let batch: Batch = serde_json::from_value(capped["batch"].clone()).unwrap();
    assert!(batch.validate(0.001).is_ok());
    assert_eq!(batch.steps.len(), 2);
    assert_eq!(batch.steps[0].id, "rail");
    assert!(!batch.steps[0].publish);
    assert_eq!(batch.steps[1].id, "pipe");
    assert!(batch.steps[1].publish);
    assert_eq!(batch.steps[1].action.references(), vec!["rail"]);
    assert_eq!(capped["batch"]["steps"][1]["action"]["source"], "rail");
    assert_eq!(capped["batch"]["steps"][1]["action"]["radius"], 0.1);
    assert_eq!(capped["batch"]["steps"][1]["action"]["cap"], true);

    // Single published output by default.
    assert_eq!(capped["dependencies"]["published_steps"], json!(["pipe"]));
    assert_eq!(capped["dependencies"]["unpublished_steps"], json!(["rail"]));
    assert_eq!(capped["dependencies"]["pipe_references"], json!(["rail"]));
    assert_eq!(capped["dependencies"]["rail_published"], false);

    // Independent literal cubic Bezier endpoints and midpoint:
    // [(0,0,0),(0,0,1),(2,0,1),(2,0,2)], knots [0,0,0,1,1,1], unit weights ->
    // C(0)=(0,0,0), C(0.5)=(1,0,1), C(1)=(2,0,2), C'(0)=(0,0,3), C'(1)=(0,0,3).
    assert_vec3_approx(
        &capped["rail_summary"]["start_point"],
        [0.0, 0.0, 0.0],
        1e-12,
    );
    assert_vec3_approx(
        &capped["rail_summary"]["midpoint_normalized_domain"],
        [1.0, 0.0, 1.0],
        1e-12,
    );
    assert_vec3_approx(&capped["rail_summary"]["end_point"], [2.0, 0.0, 2.0], 1e-12);
    assert_vec3_approx(
        &capped["rail_summary"]["start_derivative"],
        [0.0, 0.0, 3.0],
        1e-12,
    );
    assert_vec3_approx(
        &capped["rail_summary"]["end_derivative"],
        [0.0, 0.0, 3.0],
        1e-12,
    );

    // Honesty flags: normalized-domain vs arc-length, no global curvature/clearance claims.
    assert_eq!(
        capped["pipe_constraints"]["control_polygon_curvature_safe_claim"],
        false
    );
    assert_eq!(capped["pipe_constraints"]["constant_radius_only"], true);
    assert_eq!(
        capped["pipe_constraints"]["kernel_refusal_authoritative"],
        true
    );
    assert_eq!(
        capped["rail_summary"]["global_curvature_bound_claimed"],
        false
    );
    assert_eq!(
        capped["rail_summary"]["global_clearance_proof_claimed"],
        false
    );
    assert_eq!(
        capped["sampling"]["parameterization"],
        "normalized_domain_not_arc_length"
    );
    assert_eq!(capped["sampling"]["certified_global_clearance"], false);
    assert_eq!(
        capped["sampling"]["post_publication_inspection"]["tool"],
        "narwhal_curve_samples"
    );
    assert_eq!(
        capped["sampling"]["post_publication_inspection"]["available_only_when_rail_published"],
        true
    );
    assert_eq!(
        capped["sampling"]["post_publication_inspection"]["rail_published"],
        false
    );

    // Changing cap=false changes ONLY the pipe cap field (and cap constraint metadata).
    assert_eq!(open["batch"]["steps"][0], capped["batch"]["steps"][0]);
    assert_eq!(open["batch"]["steps"][1]["action"]["cap"], false);
    let mut patched_open_batch = open["batch"].clone();
    patched_open_batch["steps"][1]["action"]["cap"] = json!(true);
    assert_eq!(patched_open_batch, capped["batch"]);
    assert_eq!(open["pipe_constraints"]["cap"], false);

    // Explicit publish_rail=true publishes both steps and marks post-publication inspection available.
    let both = rail_pipe_design::compile_from_args(&literal_nurbs_args(true, Some(true))).unwrap();
    assert_eq!(both["batch"]["steps"][0]["publish"], true);
    assert_eq!(both["batch"]["steps"][1]["publish"], true);
    assert_eq!(
        both["dependencies"]["published_steps"],
        json!(["rail", "pipe"])
    );
    assert_eq!(both["dependencies"]["unpublished_steps"], json!([]));
    assert_eq!(both["dependencies"]["rail_published"], true);
    assert_eq!(
        both["sampling"]["post_publication_inspection"]["rail_published"],
        true
    );
}

#[test]
fn hermite_endpoint_handle_form_matches_literal_controls_and_refuses_zero_handles() {
    let hermite = rail_pipe_design::compile_from_args(&literal_hermite_args(true)).unwrap();
    let nurbs = rail_pipe_design::compile_from_args(&literal_nurbs_args(true, None)).unwrap();

    assert_eq!(hermite["rail_summary"]["authoring_form"], "hermite");
    assert_eq!(hermite["batch"], nurbs["batch"]);

    // Verify exact P0, P1, P2, P3 controls with unit weights and [0,0,0,1,1,1] knots.
    let pts = hermite["batch"]["steps"][0]["action"]["points"]
        .as_array()
        .unwrap();
    assert_eq!(pts.len(), 4);
    assert_eq!(pts[0], json!([0.0, 0.0, 0.0, 1.0]));
    assert_eq!(pts[1], json!([0.0, 0.0, 1.0, 1.0]));
    assert_eq!(pts[2], json!([2.0, 0.0, 1.0, 1.0]));
    assert_eq!(pts[3], json!([2.0, 0.0, 2.0, 1.0]));
    assert_eq!(
        hermite["batch"]["steps"][0]["action"]["knots"],
        json!([0.0, 0.0, 0.0, 1.0, 1.0, 1.0])
    );

    // Midpoint and endpoint derivatives (3*start_handle, 3*end_handle).
    assert_vec3_approx(
        &hermite["rail_summary"]["midpoint_normalized_domain"],
        [1.0, 0.0, 1.0],
        1e-12,
    );
    assert_vec3_approx(
        &hermite["rail_summary"]["start_derivative"],
        [0.0, 0.0, 3.0],
        1e-12,
    );
    assert_vec3_approx(
        &hermite["rail_summary"]["end_derivative"],
        [0.0, 0.0, 3.0],
        1e-12,
    );
    assert_eq!(hermite["rail_summary"]["authored_constraints_only"], true);
    assert_eq!(
        hermite["rail_summary"]["global_curvature_bound_claimed"],
        false
    );

    // Also check actual sampled end derivative at fraction=1.0 agrees with 3*end_handle.
    let samples = hermite["sampling"]["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 8);
    assert_vec3_approx(&samples[0]["point"], [0.0, 0.0, 0.0], 1e-12);
    assert_vec3_approx(&samples[0]["derivative"], [0.0, 0.0, 3.0], 1e-12);
    assert_vec3_approx(&samples[7]["point"], [2.0, 0.0, 2.0], 1e-12);
    assert_vec3_approx(&samples[7]["derivative"], [0.0, 0.0, 3.0], 1e-12);

    // Zero start_handle or zero end_handle MUST refuse rather than invent a tangent.
    for (start_h, end_h) in [
        ([0.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, 0.0, 1.0], [0.0, 0.0, 0.0]),
    ] {
        let req = RailPipeDesignRequest {
            label: None,
            rail_step_id: None,
            pipe_step_id: None,
            rail_name: None,
            pipe_name: None,
            rail: RailInput::Hermite {
                p0: [0.0, 0.0, 0.0],
                p3: [2.0, 0.0, 2.0],
                start_handle: start_h,
                end_handle: end_h,
            },
            radius: 0.1,
            cap: true,
            publish_rail: None,
            sample_count: None,
        };
        assert_eq!(rail_pipe_design::compile(&req), Err("zero_rail_handle"));
    }
}

#[test]
fn non_unit_rational_weights_evaluate_exact_homogeneous_midpoint() {
    // Rational cubic Bezier with weights [1, 2, 2, 1]:
    // Homogeneous controls: P0=(0,0,0,1), P1=(0,0,2,2) [xyz=(0,0,1)],
    // P2=(4,0,2,2) [xyz=(2,0,1)], P3=(2,0,2,1).
    // At u=0.5, Bernstein basis = [1/8, 3/8, 3/8, 1/8]:
    // X = 1/8*0 + 3/8*0 + 3/8*4 + 1/8*2 = 14/8
    // Z = 1/8*0 + 3/8*2 + 3/8*2 + 1/8*2 = 14/8
    // W = 1/8*1 + 3/8*2 + 3/8*2 + 1/8*1 = 14/8
    // C(0.5) = (14/14, 0, 14/14) = (1, 0, 1).
    // Now make asymmetric weights [1, 3, 1, 1] with P1_h=(0,0,3,3), P2_h=(2,0,1,1):
    // X = 3/8*2 + 1/8*2 = 8/8 = 1.0
    // Z = 3/8*3 + 3/8*1 + 1/8*2 = 14/8 = 1.75
    // W = 1/8*1 + 3/8*3 + 3/8*1 + 1/8*1 = 14/8 = 1.75
    // C(0.5) = (8/14, 0, 14/14) = (4/7, 0, 1).
    let args = json!({
        "rail": {
            "kind": "nurbs",
            "degree": 3,
            "points": [
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 0.0, 3.0, 3.0],
                [2.0, 0.0, 1.0, 1.0],
                [2.0, 0.0, 2.0, 1.0]
            ],
            "knots": [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            "closed": false
        },
        "radius": 0.15,
        "cap": false
    });
    let out = rail_pipe_design::compile_from_args(args.as_object().unwrap()).unwrap();
    assert_vec3_approx(
        &out["rail_summary"]["midpoint_normalized_domain"],
        [4.0 / 7.0, 0.0, 1.0],
        1e-12,
    );
}

#[test]
fn strict_validation_rejects_unknown_fields_bad_bounds_and_metadata_readers() {
    let bad_cases = vec![
        // Unknown top-level field
        json!({"rail":{"kind":"hermite","p0":[0,0,0],"p3":[2,0,2],"start_handle":[0,0,1],"end_handle":[0,0,1]},"radius":0.1,"cap":true,"extra":1}),
        // Missing explicit cap
        json!({"rail":{"kind":"hermite","p0":[0,0,0],"p3":[2,0,2],"start_handle":[0,0,1],"end_handle":[0,0,1]},"radius":0.1}),
        // Non-positive radius
        json!({"rail":{"kind":"hermite","p0":[0,0,0],"p3":[2,0,2],"start_handle":[0,0,1],"end_handle":[0,0,1]},"radius":0.0,"cap":true}),
        json!({"rail":{"kind":"hermite","p0":[0,0,0],"p3":[2,0,2],"start_handle":[0,0,1],"end_handle":[0,0,1]},"radius":-0.1,"cap":true}),
        // Wrong NURBS degree (must be 3)
        json!({"rail":{"kind":"nurbs","degree":2,"points":[[0,0,0,1],[1,0,0,1],[2,0,0,1],[3,0,0,1]],"knots":[0,0,0.5,1,1],"closed":false},"radius":0.1,"cap":true}),
        // Non-monotonic knots
        json!({"rail":{"kind":"nurbs","degree":3,"points":[[0,0,0,1],[0,0,1,1],[2,0,1,1],[2,0,2,1]],"knots":[0,0,1,0,1,1],"closed":false},"radius":0.1,"cap":true}),
        // Zero weight
        json!({"rail":{"kind":"nurbs","degree":3,"points":[[0,0,0,1],[0,0,1,0],[2,0,1,1],[2,0,2,1]],"knots":[0,0,0,1,1,1],"closed":false},"radius":0.1,"cap":true}),
        // Duplicate step IDs
        json!({"rail_step_id":"same","pipe_step_id":"same","rail":{"kind":"hermite","p0":[0,0,0],"p3":[2,0,2],"start_handle":[0,0,1],"end_handle":[0,0,1]},"radius":0.1,"cap":true}),
        // Sample count out of bounds
        json!({"sample_count":4,"rail":{"kind":"hermite","p0":[0,0,0],"p3":[2,0,2],"start_handle":[0,0,1],"end_handle":[0,0,1]},"radius":0.1,"cap":true}),
        json!({"sample_count":25,"rail":{"kind":"hermite","p0":[0,0,0],"p3":[2,0,2],"start_handle":[0,0,1],"end_handle":[0,0,1]},"radius":0.1,"cap":true}),
        // Closed flag true when endpoints are distinct
        json!({"rail":{"kind":"nurbs","degree":3,"points":[[0,0,0,1],[0,0,1,1],[2,0,1,1],[2,0,2,1]],"knots":[0,0,0,1,1,1],"closed":true},"radius":0.1,"cap":true}),
    ];

    for bad in bad_cases {
        let map = bad.as_object().unwrap();
        assert!(
            rail_pipe_design::validate(map).is_err(),
            "expected error for {bad}"
        );
        assert!(
            modeling::validate_mcp("narwhal.rail_pipe_design", map).is_err(),
            "MCP validation must reject {bad}"
        );
    }

    // Opted-in MCP accepts valid packet; metadata-only reader refuses it.
    let valid_map = literal_hermite_args(true);
    assert_eq!(
        modeling::validate_mcp("narwhal.rail_pipe_design", &valid_map),
        Ok(())
    );
    assert_eq!(
        catalog::validate_read("narwhal.rail_pipe_design", &valid_map),
        Err("tool_not_allowed")
    );
    assert!(
        catalog::validate(&ToolCall {
            id: "c1".into(),
            name: "narwhal_rail_pipe_design".into(),
            arguments: valid_map,
        })
        .is_ok()
    );
}

#[test]
fn conversation_accepted_call_route_and_full_lifecycle_controls() {
    let bind = binding("doc-D");
    let mut conv = Conversation::new(1, bind.clone()).unwrap();

    // Turn 1: provider calls narwhal_rail_pipe_design (draft-only).
    let begin1 = conv
        .begin(
            bind.clone(),
            Some("Design a smooth capped pipe".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let tok1: Token = serde_json::from_value(begin1["token"].clone()).unwrap();
    let args = Value::Object(literal_hermite_args(true));
    let raw1 = serde_json::to_string(&openai_tool_reply(
        "draft-1",
        "narwhal_rail_pipe_design",
        &args,
    ))
    .unwrap();
    let accepted1 = conv.complete(tok1.clone(), bind.clone(), Some(raw1), None);
    assert_eq!(accepted1["status"], "tool_calls");

    let resolved1 = conv.resolve_call(&tok1, bind.clone(), "draft-1").unwrap();
    assert_eq!(resolved1["kind"], "rail_pipe_design");
    let packet = resolved1["output"].clone();
    assert_eq!(packet["draft_only"], true);
    assert_eq!(packet["applied"], false);
    assert_eq!(packet["dependencies"]["published_steps"], json!(["pipe"]));

    // Draft call must NOT create any modeling ticket or change modeling evidence.
    assert_eq!(
        conv.public_state()["cad_state"]["modeling"]["known_batches"],
        0
    );
    assert_eq!(
        conv.public_state()["cad_state"]["modeling"]["applied_batches"],
        0
    );
    assert_eq!(
        conv.public_state()["cad_state"]["modeling"]["object_results"],
        0
    );

    conv.results(
        tok1,
        bind.clone(),
        vec![ToolResult {
            call_id: "draft-1".into(),
            is_error: false,
            output: packet.clone(),
        }],
    )
    .unwrap();
    let next_turn = conv
        .begin(bind.clone(), None, Value::Null, 30_000, 4096)
        .unwrap();
    let tok2: Token = serde_json::from_value(next_turn["token"].clone()).unwrap();

    // Turn 2: provider submits the compiled two-step Batch via narwhal_model.
    let compiled_batch = packet["batch"].clone();
    let raw2 = serde_json::to_string(&openai_tool_reply(
        "model-1",
        "narwhal_model",
        &compiled_batch,
    ))
    .unwrap();
    let accepted2 = conv.complete(tok2.clone(), bind.clone(), Some(raw2), None);
    assert_eq!(accepted2["status"], "tool_calls");

    // Stale context refusal: stage at fingerprint R1 ('a'), attempt decide at R2 ('b').
    let ctx_r1 = context("doc-D", 'a', 10);
    let ctx_r2 = context("doc-D", 'b', 10);
    let staged = conv
        .stage_modeling(tok2.clone(), bind.clone(), "model-1".into(), ctx_r1.clone())
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let t1: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    assert_eq!(
        conv.decide_modeling(t1.clone(), bind.clone(), ctx_r2, true),
        Err("modeling_context_stale")
    );
    // Replaying the same call_id is refused with zero second effects.
    assert_eq!(
        conv.stage_modeling(tok2.clone(), bind.clone(), "model-1".into(), ctx_r1.clone()),
        Err("modeling_call_replayed")
    );

    // Kernel refusal on a fresh external_modeling request yields zero published objects.
    let ext_staged = conv
        .external_modeling(
            bind.clone(),
            "mcp-rail-refusal".into(),
            serde_json::from_value(compiled_batch.clone()).unwrap(),
            ctx_r1.clone(),
        )
        .unwrap();
    let ext_ticket: Ticket = serde_json::from_value(ext_staged["ticket"].clone()).unwrap();
    conv.decide_modeling(ext_ticket.clone(), bind.clone(), ctx_r1.clone(), true)
        .unwrap();
    conv.consume_modeling(ext_ticket.clone(), bind.clone(), ctx_r1.clone())
        .unwrap();
    conv.modeling_publication(
        ext_ticket,
        bind.clone(),
        json!({
            "applied": false,
            "code": "modeling_preparation_failed",
            "reason": "analytic_pipe_unavailable",
            "rollback_confirmed": true,
            "objects": []
        }),
        true,
    )
    .unwrap();
    let refusal_result = conv
        .external_modeling_result(bind.clone(), "mcp-rail-refusal".into())
        .unwrap();
    assert_eq!(refusal_result["status"], "finished");
    assert_eq!(refusal_result["result"]["is_error"], true);
    assert_eq!(refusal_result["result"]["output"]["applied"], false);
    assert_eq!(
        conv.public_state()["cad_state"]["modeling"]["applied_batches"],
        0
    );

    // Duplicate external request_id is refused.
    assert_eq!(
        conv.external_modeling(
            bind.clone(),
            "mcp-rail-refusal".into(),
            serde_json::from_value(compiled_batch.clone()).unwrap(),
            ctx_r1.clone(),
        ),
        Err("modeling_call_replayed")
    );

    // Successful capped pipe publication on fresh request_id.
    let ok_staged = conv
        .external_modeling(
            bind.clone(),
            "mcp-rail-ok".into(),
            serde_json::from_value(compiled_batch.clone()).unwrap(),
            ctx_r1.clone(),
        )
        .unwrap();
    let ok_ticket: Ticket = serde_json::from_value(ok_staged["ticket"].clone()).unwrap();
    conv.decide_modeling(ok_ticket.clone(), bind.clone(), ctx_r1.clone(), true)
        .unwrap();
    conv.consume_modeling(ok_ticket.clone(), bind.clone(), ctx_r1.clone())
        .unwrap();
    conv.modeling_publication(ok_ticket, bind.clone(), pipe_receipt(true), false)
        .unwrap();
    let ok_result = conv
        .external_modeling_result(bind.clone(), "mcp-rail-ok".into())
        .unwrap();
    assert_eq!(ok_result["result"]["is_error"], false);
    assert_eq!(
        ok_result["result"]["output"]["objects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        ok_result["result"]["output"]["objects"][0]["airtight"],
        true
    );
    assert_eq!(
        conv.public_state()["cad_state"]["modeling"]["applied_batches"],
        1
    );

    // Disconnect/cancel and session replacement must not publish a queued operation.
    let cancel_staged = conv
        .external_modeling(
            bind.clone(),
            "mcp-rail-cancel".into(),
            serde_json::from_value(compiled_batch.clone()).unwrap(),
            ctx_r1.clone(),
        )
        .unwrap();
    let cancel_ticket: Ticket = serde_json::from_value(cancel_staged["ticket"].clone()).unwrap();
    conv.cancel();
    assert!(
        conv.consume_modeling(cancel_ticket, bind.clone(), ctx_r1.clone())
            .is_err()
    );

    // Rebind (session replacement) invalidates prior generation completions.
    let reset_staged = conv
        .external_modeling(
            bind.clone(),
            "mcp-rail-reset".into(),
            serde_json::from_value(compiled_batch).unwrap(),
            ctx_r1.clone(),
        )
        .unwrap();
    let reset_ticket: Ticket = serde_json::from_value(reset_staged["ticket"].clone()).unwrap();
    conv.rebind(binding("doc-E")).unwrap();
    assert!(
        conv.decide_modeling(reset_ticket, bind, ctx_r1, true)
            .is_err()
    );

    // Published rail receipt validation when publish_rail=true.
    let both = rail_pipe_design::compile_from_args(&literal_nurbs_args(true, Some(true))).unwrap();
    let both_batch: Batch = serde_json::from_value(both["batch"].clone()).unwrap();
    let both_receipt = json!({
        "applied": true,
        "undo_serial": 13,
        "objects": [
            {
                "step": "rail",
                "object_id": RAIL_UUID,
                "type": "NurbsCurve",
                "valid": true,
                "degree": 3,
                "closed": false,
                "bounds": [[0.0, 0.0, 0.0], [2.0, 0.0, 2.0]]
            },
            {
                "step": "pipe",
                "object_id": PIPE_UUID,
                "type": "Brep",
                "valid": true,
                "solid": true,
                "airtight": true,
                "volume": 0.095,
                "bounds": [[-0.1, -0.1, -0.1], [2.1, 0.1, 2.1]]
            }
        ]
    });
    assert!(both_batch.check_output(&both_receipt, 0.001).is_ok());
}

fn ffi_exchange(payload: &Value) -> Value {
    let input = serde_json::to_vec(payload).unwrap();
    let mut output = vec![0u8; 524_288];
    let size = unsafe {
        narwhal_automation::narwhal_workflow_json(
            0,
            input.as_ptr(),
            input.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(size > 0 && (size as usize) <= output.len());
    serde_json::from_slice(&output[..size as usize]).unwrap()
}

#[test]
fn ffi_compile_rail_pipe_design_dispatches_and_refuses_invalid_inputs() {
    let response = ffi_exchange(&json!({
        "op": "compile_rail_pipe_design",
        "request": Value::Object(literal_hermite_args(true))
    }));
    assert_eq!(response["status"], "rail_pipe_design_compiled");
    let packet = &response["packet"];
    assert_eq!(packet["draft_only"], true);
    assert_eq!(packet["dependencies"]["published_steps"], json!(["pipe"]));
    assert_eq!(packet["batch"]["steps"][0]["publish"], false);
    assert_eq!(packet["batch"]["steps"][1]["action"]["cap"], true);
    assert_vec3_approx(
        &packet["rail_summary"]["midpoint_normalized_domain"],
        [1.0, 0.0, 1.0],
        1e-12,
    );

    // Zero handle must be refused across FFI with exact named error code.
    let bad_response = ffi_exchange(&json!({
        "op": "compile_rail_pipe_design",
        "request": {
            "rail": {
                "kind": "hermite",
                "p0": [0.0, 0.0, 0.0],
                "p3": [2.0, 0.0, 2.0],
                "start_handle": [0.0, 0.0, 0.0],
                "end_handle": [0.0, 0.0, 1.0]
            },
            "radius": 0.1,
            "cap": true
        }
    }));
    assert_eq!(bad_response["status"], "failed");
    assert_eq!(bad_response["code"], "zero_rail_handle");
}

#[test]
fn worst_case_max_samples_and_non_terminating_floats_fit_tool_result_budget() {
    // 64 control points with non-terminating f64 coordinates/weights and max sample_count (24).
    let n = 64usize;
    let points: Vec<[f64; 4]> = (0..n)
        .map(|i| {
            let f = i as f64;
            let w = 1.0 + (f % 3.0) / 7.0;
            let x = (f + 1.0 / 3.0) * w;
            let y = ((f * 1.13).sin() + 1.0 / 7.0) * w;
            let z = ((f * 0.71).cos() + 1.0 / 9.0) * w;
            [x, y, z, w]
        })
        .collect();
    // OpenNURBS clamped cubic knot vector: length n + 3 - 1 = n + 2 = 66.
    let internal = n - 3; // 61
    let mut knots = vec![0.0, 0.0, 0.0];
    for k in 1..internal {
        knots.push((k as f64) / (internal as f64));
    }
    knots.extend_from_slice(&[1.0, 1.0, 1.0]);
    assert_eq!(knots.len(), n + 2);

    let args = json!({
        "label": "Worst case non-terminating float cubic NURBS rail pipe",
        "rail": {
            "kind": "nurbs",
            "degree": 3,
            "points": points,
            "knots": knots,
            "closed": false
        },
        "radius": 1.0 / 11.0,
        "cap": true,
        "sample_count": 24
    });

    // Must compile within the 14,500-byte ceiling and survive Conversation::results() (16,384-byte tool_result_budget).
    let packet = rail_pipe_design::compile_from_args(args.as_object().unwrap()).unwrap();
    let packet_bytes = serde_json::to_vec(&packet).unwrap().len();
    assert!(
        packet_bytes <= 14_500,
        "packet_bytes {packet_bytes} exceeded 14,500"
    );

    // Also test a valid provider call under MAX_TOOL_ARGUMENT_BYTES (4,096 bytes) with 24 samples
    // through Conversation::begin -> complete -> resolve_call -> results().
    let mut small_points = Vec::new();
    for i in 0..16usize {
        let f = i as f64;
        let w = 1.0 + (f % 3.0) / 7.0;
        small_points.push([
            (f + 1.0 / 3.0) * w,
            ((f * 0.9).sin() + 1.0 / 7.0) * w,
            ((f * 0.5).cos() + 1.0 / 9.0) * w,
            w,
        ]);
    }
    let mut small_knots = vec![0.0, 0.0, 0.0];
    for k in 1..13usize {
        small_knots.push((k as f64) / 13.0);
    }
    small_knots.extend_from_slice(&[1.0, 1.0, 1.0]);
    let provider_args = json!({
        "rail": {
            "kind": "nurbs",
            "degree": 3,
            "points": small_points,
            "knots": small_knots,
            "closed": false
        },
        "radius": 1.0 / 11.0,
        "cap": true,
        "sample_count": 24
    });
    assert!(serde_json::to_vec(&provider_args).unwrap().len() <= 4_096);

    let bind = binding("doc-budget");
    let mut conv = Conversation::new(7, bind.clone()).unwrap();
    let begin = conv
        .begin(
            bind.clone(),
            Some("Compile dense smooth rail".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(begin["token"].clone()).unwrap();
    let raw = serde_json::to_string(&openai_tool_reply(
        "dense-1",
        "narwhal_rail_pipe_design",
        &provider_args,
    ))
    .unwrap();
    let accepted = conv.complete(tok.clone(), bind.clone(), Some(raw), None);
    assert_eq!(accepted["status"], "tool_calls");
    let resolved = conv.resolve_call(&tok, bind.clone(), "dense-1").unwrap();
    assert_eq!(resolved["kind"], "rail_pipe_design");
    let out = resolved["output"].clone();
    assert!(serde_json::to_vec(&out).unwrap().len() <= 14_500);
    conv.results(
        tok,
        bind,
        vec![ToolResult {
            call_id: "dense-1".into(),
            is_error: false,
            output: out,
        }],
    )
    .expect("worst-case compiled packet must fit Conversation::results() tool_result_budget");
}
