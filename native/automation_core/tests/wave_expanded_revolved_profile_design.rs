//! Independent integration tests for Issue #657:
//! Exact degree-3 rational revolved vessel meridian compiler and typed batch staging.

use narwhal_automation::{
    catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling::{self, Action, Batch, Context, Mode, Ticket},
    provider::{Provider, ToolResult},
    revolved_profile_design::{
        self, MAX_CONTROLS, MAX_DRAFT_BYTES, MCP_TOOL_NAME, PROFILE_STEP_ID, REVOLVE_STEP_ID,
        RevolvedProfileDesign, TOOL_NAME,
    },
};
use serde_json::{Map, Value, json};

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::Openai,
            model: "local-deterministic-test".into(),
            endpoint: "http://127.0.0.1:1/v1".into(),
            credential_env: "TEST_API_KEY".into(),
            allow_insecure_remote: true,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn context(doc: &str, fingerprint: &str, undo_serial: u64) -> Context {
    Context {
        document_session: doc.into(),
        fingerprint: fingerprint.into(),
        units: "Millimeters".into(),
        tolerance: 1e-6,
        undo_top_serial: undo_serial,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
    }
}

fn raw_tool_call(call_id: &str, name: &str, args: &Value) -> String {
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
                        "arguments": args.to_string()
                    }
                }]
            }
        }]
    })
    .to_string()
}

/// Independent cubic rational Bezier evaluator (Bernstein basis on [0, 1])
/// so tests never rely on the producer's own De Boor code to verify coordinates.
fn independent_cubic_rational_bezier(pts: &[[f64; 4]; 4], t: f64) -> [f64; 3] {
    let u = 1.0 - t;
    let b = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    let mut h = [0.0_f64; 4];
    for (coef, pt) in b.iter().zip(pts.iter()) {
        for i in 0..4 {
            h[i] += coef * pt[i];
        }
    }
    [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
}

fn assert_vec3_near(actual: [f64; 3], expected: [f64; 3], eps: f64, label: &str) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= eps,
            "{label}: axis {i} mismatch: actual={actual:?}, expected={expected:?}"
        );
    }
}

fn base_vessel_json() -> Value {
    json!({
        "label": "Revolved vessel meridian",
        "name": "Vessel Open Surface",
        "meridian_controls": [[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]],
        "weights": [1.0, 1.0, 1.0, 1.0],
        "knots": [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        "closed": false,
        "axis_origin": [0.0, 0.0, 0.0],
        "axis_direction": [0.0, 0.0, 1.0],
        "start_degrees": 0.0,
        "end_degrees": 360.0,
        "solid": false
    })
}

fn closed_torus_like_json() -> Value {
    json!({
        "label": "Closed meridian full-turn vessel",
        "name": "Closed Vessel Solid",
        "meridian_controls": [[2.0, 0.0], [3.0, 1.0], [3.0, 3.0], [1.5, 3.0], [2.0, 0.0]],
        "weights": [1.0, 1.0, 1.0, 1.0, 1.0],
        "knots": [0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0],
        "closed": true,
        "axis_origin": [0.0, 0.0, 0.0],
        "axis_direction": [0.0, 0.0, 1.0],
        "start_degrees": 0.0,
        "end_degrees": 360.0,
        "solid": true
    })
}

#[test]
fn literal_meridian_controls_compile_to_exact_nurbs_and_revolve_batch() {
    let design: RevolvedProfileDesign = serde_json::from_value(base_vessel_json()).unwrap();
    let draft = design.compile().unwrap();

    assert_eq!(draft.status, "revolved_profile_draft");
    assert!(!draft.applied);
    assert!(!draft.staged);
    assert!(draft.batch.validate(1e-6).is_ok());
    assert_eq!(draft.batch.steps.len(), 2);

    let profile_step = &draft.batch.steps[0];
    let revolve_step = &draft.batch.steps[1];
    assert_eq!(profile_step.id, PROFILE_STEP_ID);
    assert!(!profile_step.publish);
    assert_eq!(revolve_step.id, REVOLVE_STEP_ID);
    assert!(revolve_step.publish);
    assert_eq!(revolve_step.action.references(), vec![PROFILE_STEP_ID]);

    let Action::Nurbs {
        degree,
        points,
        knots,
        closed,
    } = &profile_step.action
    else {
        panic!("step 0 must be Action::Nurbs");
    };
    assert_eq!(*degree, 3);
    assert!(!closed);
    assert_eq!(knots, &vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    let expected_pts = [
        [2.0, 0.0, 0.0, 1.0],
        [3.0, 0.0, 1.0, 1.0],
        [1.0, 0.0, 3.0, 1.0],
        [2.0, 0.0, 4.0, 1.0],
    ];
    assert_eq!(points.as_slice(), &expected_pts);

    // Independent Bernstein evaluation on the generated NURBS controls.
    let p0 = independent_cubic_rational_bezier(&expected_pts, 0.0);
    let p_mid = independent_cubic_rational_bezier(&expected_pts, 0.5);
    let p1 = independent_cubic_rational_bezier(&expected_pts, 1.0);
    assert_vec3_near(p0, [2.0, 0.0, 0.0], 1e-12, "start endpoint");
    assert_vec3_near(p_mid, [2.0, 0.0, 2.0], 1e-12, "t=0.5 midpoint");
    assert_vec3_near(p1, [2.0, 0.0, 4.0], 1e-12, "end endpoint");

    // Derivation metadata matches independent literals.
    assert_vec3_near(
        draft.derivation.start_point,
        [2.0, 0.0, 0.0],
        1e-12,
        "derivation start",
    );
    assert_vec3_near(
        draft.derivation.midpoint,
        [2.0, 0.0, 2.0],
        1e-12,
        "derivation midpoint",
    );
    assert_vec3_near(
        draft.derivation.end_point,
        [2.0, 0.0, 4.0],
        1e-12,
        "derivation end",
    );
    assert_vec3_near(
        draft.derivation.midsection_quarter_turn_point.unwrap(),
        [0.0, 2.0, 2.0],
        1e-12,
        "quarter-turn midsection",
    );

    let Action::Revolve {
        source,
        axis_start,
        axis_end,
        start_degrees,
        end_degrees,
        solid,
    } = &revolve_step.action
    else {
        panic!("step 1 must be Action::Revolve");
    };
    assert_eq!(source, PROFILE_STEP_ID);
    assert_vec3_near(*axis_start, [0.0, 0.0, 0.0], 1e-12, "axis_start");
    assert_vec3_near(*axis_end, [0.0, 0.0, 1.0], 1e-12, "axis_end");
    assert_eq!(*start_degrees, 0.0);
    assert_eq!(*end_degrees, 360.0);
    assert!(!solid);
}

#[test]
fn nonunit_weight_produces_homogeneous_scaled_control_and_exact_rational_midpoint() {
    let mut val = base_vessel_json();
    val["weights"] = json!([1.0, 2.0, 1.0, 1.0]);
    let design: RevolvedProfileDesign = serde_json::from_value(val).unwrap();
    let draft = design.compile().unwrap();

    let Action::Nurbs { points, .. } = &draft.batch.steps[0].action else {
        panic!("expected Action::Nurbs");
    };
    // Control 1 is (x=3, y=0, z=1) with weight 2 -> [2*3, 2*0, 2*1, 2] = [6, 0, 2, 2].
    assert_eq!(points[1], [6.0, 0.0, 2.0, 2.0]);

    // Independent closed-form rational Bezier at t=0.5:
    // H(0.5) = 1/8*(2,0,0,1) + 3/8*(6,0,2,2) + 3/8*(1,0,3,1) + 1/8*(2,0,4,1) = (25/8, 0, 19/8, 11/8)
    // Cartesian = (25/11, 0, 19/11).
    let expected_mid = [25.0 / 11.0, 0.0, 19.0 / 11.0];
    let pts: [[f64; 4]; 4] = points.clone().try_into().unwrap();
    let indep = independent_cubic_rational_bezier(&pts, 0.5);
    assert_vec3_near(indep, expected_mid, 1e-12, "independent rational midpoint");
    assert_vec3_near(
        draft.derivation.midpoint,
        expected_mid,
        1e-12,
        "derivation rational midpoint",
    );
}

#[test]
fn translated_axis_origin_shifts_world_controls_and_midpoint() {
    // Producer mutation target: dropping axis_origin translation during world-control
    // generation must fail this test at expected midpoint (12, 0, 2).
    let mut val = base_vessel_json();
    val["axis_origin"] = json!([10.0, 0.0, 0.0]);
    let design: RevolvedProfileDesign = serde_json::from_value(val).unwrap();
    let draft = design.compile().unwrap();

    let Action::Nurbs { points, .. } = &draft.batch.steps[0].action else {
        panic!("expected Action::Nurbs");
    };
    let expected_pts = [
        [12.0, 0.0, 0.0, 1.0],
        [13.0, 0.0, 1.0, 1.0],
        [11.0, 0.0, 3.0, 1.0],
        [12.0, 0.0, 4.0, 1.0],
    ];
    assert_eq!(points.as_slice(), &expected_pts);
    let indep_mid = independent_cubic_rational_bezier(&expected_pts, 0.5);
    assert_vec3_near(
        indep_mid,
        [12.0, 0.0, 2.0],
        1e-12,
        "independent translated midpoint",
    );
    assert_vec3_near(
        draft.derivation.midpoint,
        [12.0, 0.0, 2.0],
        1e-12,
        "translated midpoint must equal (12, 0, 2)",
    );
    assert_vec3_near(
        draft.derivation.midsection_quarter_turn_point.unwrap(),
        [10.0, 2.0, 2.0],
        1e-12,
        "translated quarter-turn midsection",
    );

    let Action::Revolve {
        axis_start,
        axis_end,
        ..
    } = &draft.batch.steps[1].action
    else {
        panic!("expected Action::Revolve");
    };
    assert_vec3_near(
        *axis_start,
        [10.0, 0.0, 0.0],
        1e-12,
        "translated axis_start",
    );
    assert_vec3_near(*axis_end, [10.0, 0.0, 1.0], 1e-12, "translated axis_end");
}

#[test]
fn invalid_inputs_unknown_fields_and_unprovable_solid_refuse_by_name() {
    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "negative radius",
            {
                let mut v = base_vessel_json();
                v["meridian_controls"][1][0] = json!(-0.25);
                v
            },
            "negative_radius",
        ),
        (
            "all-zero axis",
            {
                let mut v = base_vessel_json();
                v["axis_direction"] = json!([0.0, 0.0, 0.0]);
                v
            },
            "zero_axis",
        ),
        (
            "open profile requested solid",
            {
                let mut v = base_vessel_json();
                v["solid"] = json!(true);
                v
            },
            "open_profile_cannot_prove_solid",
        ),
        (
            "closed profile with partial sweep requested solid",
            {
                let mut v = closed_torus_like_json();
                v["end_degrees"] = json!(180.0);
                v
            },
            "partial_sweep_cannot_prove_solid",
        ),
        (
            "open meridian falsely marked closed",
            {
                let mut v = base_vessel_json();
                v["closed"] = json!(true);
                v
            },
            "open_meridian_marked_closed",
        ),
        (
            "unknown extra field rejected strictly",
            {
                let mut v = base_vessel_json();
                v["invented_caps"] = json!(true);
                v
            },
            "invalid_revolved_profile_design",
        ),
        (
            "too few controls (<4)",
            {
                let mut v = base_vessel_json();
                v["meridian_controls"] = json!([[2.0, 0.0], [3.0, 1.0], [2.0, 4.0]]);
                v["weights"] = json!([1.0, 1.0, 1.0]);
                v["knots"] = json!([0.0, 0.0, 1.0, 1.0, 1.0]);
                v
            },
            "invalid_control_count",
        ),
        (
            "too many controls (>MAX_CONTROLS)",
            {
                let mut v = base_vessel_json();
                let count = MAX_CONTROLS + 1;
                v["meridian_controls"] = json!(vec![[2.0, 1.0]; count]);
                v["weights"] = json!(vec![1.0; count]);
                v["knots"] = json!((0..(count + 2)).map(|i| i as f64).collect::<Vec<_>>());
                v
            },
            "invalid_control_count",
        ),
        (
            "coincident controls degenerate meridian",
            {
                let mut v = base_vessel_json();
                v["meridian_controls"] = json!([[2.0, 0.0], [2.0, 0.0], [2.0, 0.0], [2.0, 0.0]]);
                v
            },
            "degenerate_meridian",
        ),
        (
            "unclamped knots with matching control endpoints marked closed solid",
            {
                let mut v = closed_torus_like_json();
                v["knots"] = json!([0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
                v
            },
            "open_meridian_marked_closed",
        ),
        (
            "collinear radial direction",
            {
                let mut v = base_vessel_json();
                v["radial_direction"] = json!([0.0, 0.0, 5.0]);
                v
            },
            "collinear_radial_direction",
        ),
        (
            "zero weight",
            {
                let mut v = base_vessel_json();
                v["weights"] = json!([1.0, 0.0, 1.0, 1.0]);
                v
            },
            "invalid_weight",
        ),
        (
            "non-monotonic knots",
            {
                let mut v = base_vessel_json();
                v["knots"] = json!([0.0, 0.5, 0.25, 1.0, 1.0, 1.0]);
                v
            },
            "invalid_knots",
        ),
        (
            "all-zero radius degenerate meridian",
            {
                let mut v = base_vessel_json();
                v["meridian_controls"] = json!([[0.0, 0.0], [0.0, 1.0], [0.0, 3.0], [0.0, 4.0]]);
                v
            },
            "degenerate_meridian",
        ),
    ];

    for (label, payload, expected_err) in cases {
        let map: Map<String, Value> = serde_json::from_value(payload).unwrap();
        let err = revolved_profile_design::compile_value(&map).unwrap_err();
        assert_eq!(err, expected_err, "case `{label}`");
    }

    // Closed full-turn solid design is permitted to compile (host still checks airtightness).
    let closed_solid: RevolvedProfileDesign =
        serde_json::from_value(closed_torus_like_json()).unwrap();
    let draft = closed_solid.compile().unwrap();
    assert!(draft.derivation.closed_meridian);
    assert!(draft.derivation.full_turn);
    assert!(draft.derivation.solid_intent);
    assert!(matches!(
        draft.batch.steps[1].action,
        Action::Revolve { solid: true, .. }
    ));
}

#[test]
fn catalog_mcp_and_metadata_reader_isolation_enforce_contract() {
    assert!(catalog::definitions().iter().any(|t| t.name == TOOL_NAME));
    assert!(
        catalog::agent_definitions()
            .iter()
            .any(|t| t.name == TOOL_NAME)
    );

    let mcp_schema = modeling::mcp_schema(MCP_TOOL_NAME);
    assert_eq!(mcp_schema, revolved_profile_design::schema());
    assert_eq!(mcp_schema["additionalProperties"], json!(false));

    let valid_map: Map<String, Value> = serde_json::from_value(base_vessel_json()).unwrap();
    assert!(modeling::validate_mcp(MCP_TOOL_NAME, &valid_map).is_ok());

    // Metadata-only reader refuses modeling tools by name.
    assert_eq!(
        catalog::validate_read(MCP_TOOL_NAME, &valid_map),
        Err("tool_not_allowed")
    );
}

#[test]
fn conversation_draft_then_stage_lifecycle_and_safety_controls() {
    let doc = "doc-revolved-657";
    let b = binding(doc);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // Turn 1: provider calls narwhal_revolved_profile_design -> draft-only result, zero tickets/authority.
    let ready = conv
        .begin(
            b.clone(),
            Some("Author an exact revolved vessel from my meridian.".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok1: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let args = base_vessel_json();
    let done = conv.complete(
        tok1.clone(),
        b.clone(),
        Some(raw_tool_call("call_draft_1", TOOL_NAME, &args)),
        None,
    );
    assert_eq!(done["status"], "tool_calls");

    let resolved = conv.resolve_call(&tok1, b.clone(), "call_draft_1").unwrap();
    assert_eq!(resolved["kind"], "result");
    let draft = &resolved["output"];
    assert_eq!(draft["status"], "revolved_profile_draft");
    assert_eq!(draft["applied"], json!(false));
    assert_eq!(draft["staged"], json!(false));
    // Draft carries zero tickets, approval, Build, image, or export consent.
    for forbidden in [
        "ticket",
        "approved",
        "build",
        "image_consent",
        "export_destination",
    ] {
        assert!(
            draft.get(forbidden).is_none(),
            "draft must not carry authority field `{forbidden}`"
        );
    }

    let compiled_batch: Batch = serde_json::from_value(draft["batch"].clone()).unwrap();
    assert!(compiled_batch.validate(1e-6).is_ok());

    // Submit draft tool result to advance turn; zero modeling gate mutations happened.
    let after_draft = conv
        .results(
            tok1.clone(),
            b.clone(),
            vec![ToolResult {
                call_id: "call_draft_1".into(),
                is_error: false,
                output: draft.clone(),
            }],
        )
        .unwrap();
    assert_eq!(after_draft["status"], "tool_results_recorded");
    let ready2 = conv
        .begin(b.clone(), None, Value::Null, 60_000, 2048)
        .unwrap();
    assert_eq!(ready2["status"], "ready");
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();

    // Turn 2: provider stages the compiled batch via narwhal_model (existing accepted route).
    let model_done = conv.complete(
        tok2.clone(),
        b.clone(),
        Some(raw_tool_call(
            "call_stage_1",
            "narwhal_model",
            &draft["batch"],
        )),
        None,
    );
    assert_eq!(model_done["status"], "tool_calls");

    let ctx_r1 = context(doc, &"a".repeat(64), 1);
    let ctx_r2 = context(doc, &"b".repeat(64), 2);
    let staged = conv
        .stage_modeling(
            tok2.clone(),
            b.clone(),
            "call_stage_1".into(),
            ctx_r1.clone(),
        )
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();

    // Duplicate stage of same call_id refuses with zero second effects.
    assert_eq!(
        conv.stage_modeling(
            tok2.clone(),
            b.clone(),
            "call_stage_1".into(),
            ctx_r1.clone()
        ),
        Err("modeling_call_replayed")
    );

    // Stale document revision R1 -> R2 refuses decision with zero applied effects.
    assert_eq!(
        conv.decide_modeling(ticket.clone(), b.clone(), ctx_r2.clone(), true),
        Err("modeling_context_stale")
    );

    // Replaced/rebound session rejects old tokens.
    let reset = conv.rebind(binding("doc-revolved-other")).unwrap();
    assert_eq!(reset["status"], "reset");
    assert_eq!(
        conv.resolve_call(&tok2, b.clone(), "call_stage_1"),
        Err("no_pending_tools")
    );
    assert_eq!(
        conv.consume_modeling(ticket, b, ctx_r1),
        Err("stale_modeling_ticket")
    );
}

#[test]
fn cancel_and_recoverable_error_and_external_mcp_staging_lifecycle() {
    let doc = "doc-revolved-mcp";
    let b = binding(doc);
    let mut conv = Conversation::new(2, b.clone()).unwrap();

    // Cancel prevents late completion from publishing or staging anything.
    let ready = conv
        .begin(
            b.clone(),
            Some("cancel me".into()),
            Value::Null,
            60_000,
            1024,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    conv.cancel();
    let late = conv.complete(
        tok.clone(),
        b.clone(),
        Some(raw_tool_call(
            "call_cancelled",
            TOOL_NAME,
            &base_vessel_json(),
        )),
        None,
    );
    assert_eq!(late["status"], "stale");

    // Malformed call from provider retains exact named error code as recoverable ToolResult.
    let ready2 = conv
        .begin(
            b.clone(),
            Some("bad radius".into()),
            Value::Null,
            60_000,
            1024,
        )
        .unwrap();
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    let mut bad = base_vessel_json();
    bad["meridian_controls"][0][0] = json!(-1.0);
    let done = conv.complete(
        tok2.clone(),
        b.clone(),
        Some(raw_tool_call("call_bad_radius", TOOL_NAME, &bad)),
        None,
    );
    assert_eq!(done["status"], "tool_calls");
    let resolved = conv
        .resolve_call(&tok2, b.clone(), "call_bad_radius")
        .unwrap();
    assert_eq!(resolved["kind"], "result");
    assert_eq!(resolved["is_error"], json!(true));
    assert_eq!(resolved["output"]["code"], json!("negative_radius"));
    assert_eq!(resolved["output"]["applied"], json!(false));

    // External MCP staging of compiled draft batch enforces Review, replay, and failure honesty.
    let mut mcp_conv = Conversation::new(3, b.clone()).unwrap();
    mcp_conv.modeling_mode(Mode::Build).unwrap();
    let design: RevolvedProfileDesign = serde_json::from_value(base_vessel_json()).unwrap();
    let draft = design.compile().unwrap();
    let ctx = context(doc, &"c".repeat(64), 5);

    let staged = mcp_conv
        .external_modeling(
            b.clone(),
            "req_vessel_1".into(),
            draft.batch.clone(),
            ctx.clone(),
        )
        .unwrap();
    // External MCP always forces local Review even if Build was set.
    assert_eq!(staged["status"], "modeling_review_required");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();

    // Duplicate request_id refuses.
    assert_eq!(
        mcp_conv.external_modeling(b.clone(), "req_vessel_1".into(), draft.batch, ctx.clone()),
        Err("modeling_pending")
    );

    // Approve -> consume -> simulated partial host failure records failure honestly.
    let approved = mcp_conv
        .decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
        .unwrap();
    assert_eq!(approved["status"], "modeling_approved");
    let consumed = mcp_conv
        .consume_modeling(ticket.clone(), b.clone(), ctx.clone())
        .unwrap();
    assert_eq!(consumed["status"], "modeling_consumed");
    let failed_pub = mcp_conv
        .modeling_publication(
            ticket,
            b.clone(),
            json!({
                "applied": false,
                "code": "solid_validation_failed",
                "rolled_back": true,
                "objects": []
            }),
            true,
        )
        .unwrap();
    assert_eq!(failed_pub["status"], "modeling_recorded");

    let polled = mcp_conv
        .external_modeling_result(b, "req_vessel_1".into())
        .unwrap();
    assert_eq!(polled["status"], "finished");
    assert_eq!(polled["result"]["is_error"], json!(true));
    assert_eq!(polled["result"]["output"]["applied"], json!(false));
    assert_eq!(
        polled["result"]["output"]["code"],
        json!("solid_validation_failed")
    );
}

#[test]
fn max_controls_tilted_axis_draft_fits_conversation_results_budget() {
    let controls: Vec<[f64; 2]> = (0..MAX_CONTROLS)
        .map(|i| {
            let t = i as f64 / (MAX_CONTROLS - 1) as f64;
            [2.0 + 0.5 * (t * std::f64::consts::PI).sin(), 10.0 * t]
        })
        .collect();
    let weights = vec![1.0; MAX_CONTROLS];
    // Clamped openNURBS cubic knot vector of length MAX_CONTROLS + 2.
    let mut knots = vec![0.0, 0.0, 0.0];
    let interior = MAX_CONTROLS - 3;
    for i in 1..interior {
        knots.push(i as f64 / interior as f64);
    }
    knots.extend_from_slice(&[1.0, 1.0, 1.0]);
    assert_eq!(knots.len(), MAX_CONTROLS + 2);

    let payload = json!({
        "label": "Max-control tilted-axis revolved vessel",
        "name": "Tilted Vessel Max Controls",
        "meridian_controls": controls,
        "weights": weights,
        "knots": knots,
        "closed": false,
        "axis_origin": [1.25, -2.5, 3.75],
        "axis_direction": [1.0, 1.0, 1.0],
        "start_degrees": 0.0,
        "end_degrees": 360.0,
        "solid": false
    });

    let doc = "doc-revolved-budget";
    let b = binding(doc);
    let mut conv = Conversation::new(4, b.clone()).unwrap();
    let ready = conv
        .begin(
            b.clone(),
            Some("Author max-control tilted vessel.".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let done = conv.complete(
        tok.clone(),
        b.clone(),
        Some(raw_tool_call("call_tilted_max", TOOL_NAME, &payload)),
        None,
    );
    assert_eq!(done["status"], "tool_calls");

    let resolved = conv
        .resolve_call(&tok, b.clone(), "call_tilted_max")
        .unwrap();
    assert_eq!(resolved["kind"], "result");
    let draft = &resolved["output"];
    assert_eq!(draft["status"], "revolved_profile_draft");
    let draft_bytes = serde_json::to_vec(draft).unwrap().len();
    assert!(
        draft_bytes <= MAX_DRAFT_BYTES,
        "draft bytes {draft_bytes} exceeded MAX_DRAFT_BYTES {MAX_DRAFT_BYTES}"
    );

    let recorded = conv
        .results(
            tok,
            b,
            vec![ToolResult {
                call_id: "call_tilted_max".into(),
                is_error: false,
                output: draft.clone(),
            }],
        )
        .unwrap();
    assert_eq!(recorded["status"], "tool_results_recorded");
}
