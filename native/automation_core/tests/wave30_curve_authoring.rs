//! Wave 30 / Issue #645: deterministic section-curve family compiler into typed
//! `modeling::Batch` (`Action::Nurbs` / `Action::Transform` / `Action::Loft`) drafts.
use narwhal_automation::{
    catalog,
    conversation::{Binding, Config, Conversation, Token},
    modeling::{self, Action, Batch, Context, Step},
    narwhal_workflow_json,
    provider::{Provider, ToolResult},
    section_curve_family::{
        self, LoftSpec, SectionCurveFamilyRequest, SectionSpec, TranslationMode,
    },
};
use serde_json::{Map, Value, json};

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "local-test-model".into(),
            endpoint: "http://127.0.0.1:8080/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn modeling_context(doc: &str, fingerprint: &str) -> Context {
    Context {
        document_session: doc.into(),
        fingerprint: fingerprint.into(),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: 0,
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

fn asymmetric_rational_request(mode: TranslationMode) -> SectionCurveFamilyRequest {
    // Degree 2, 4 homogeneous control points => openNURBS knot count = 4 + 2 - 1 = 5.
    // Includes the exact Issue #645 literal control point P = [2, 4, 6, 2] with
    // translation [3, 0, -1], plus asymmetric nonunit weights (0.5, 1.5, 3.0).
    SectionCurveFamilyRequest {
        label: "asymmetric_rational_sections".into(),
        degree: 2,
        knots: vec![0.0, 0.0, 0.5, 1.0, 1.0],
        closed: false,
        translation_mode: mode,
        sections: vec![
            SectionSpec {
                id: "sec_a".into(),
                name: "Section A".into(),
                points: vec![
                    [2.0, 4.0, 6.0, 2.0],   // Cartesian (1, 2, 3), w = 2
                    [1.5, -0.5, 0.25, 0.5], // Cartesian (3, -1, 0.5), w = 0.5
                    [7.5, 3.0, -1.5, 1.5],  // Cartesian (5, 2, -1), w = 1.5
                    [21.0, -9.0, 6.0, 3.0], // Cartesian (7, -3, 2), w = 3
                ],
                translation: [3.0, 0.0, -1.0],
                publish: true,
                replace: None,
            },
            SectionSpec {
                id: "sec_b".into(),
                name: "Section B".into(),
                points: vec![
                    [2.0, 4.0, 6.0, 2.0],
                    [2.0, 1.0, 0.5, 0.5],
                    [9.0, 4.5, 0.0, 1.5],
                    [24.0, -6.0, 9.0, 3.0],
                ],
                translation: [-2.0, 5.0, 4.0],
                publish: false,
                replace: None,
            },
        ],
        loft: Some(LoftSpec {
            id: "loft_ab".into(),
            name: "Loft AB".into(),
            publish: true,
            replace: None,
        }),
    }
}

fn call_workflow_abi(handle: u64, payload: &Value) -> Value {
    let input = payload.to_string();
    let mut out = vec![0u8; 524_288];
    let written = unsafe {
        narwhal_workflow_json(
            handle,
            input.as_ptr(),
            input.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert!(
        written > 0,
        "expected positive ABI byte count, got {written}"
    );
    serde_json::from_slice(&out[..written as usize]).expect("valid JSON from workflow ABI")
}

#[test]
fn baked_asymmetric_rational_rows_preserve_exact_homogeneous_math_and_owner_order() {
    let request = asymmetric_rational_request(TranslationMode::Bake);
    let compiled = section_curve_family::compile(&request).expect("valid baked family");

    assert_eq!(compiled.section_step_ids, vec!["sec_a", "sec_b"]);
    assert_eq!(compiled.published_step_ids, vec!["sec_a", "loft_ab"]);
    assert_eq!(compiled.loft_step_id.as_deref(), Some("loft_ab"));
    assert_eq!(compiled.batch.steps.len(), 3);

    // Independent literal expected values for Section A:
    // P0 = [2, 4, 6, 2], t = [3, 0, -1] => [(1+3)*2, (2+0)*2, (3-1)*2, 2] = [8, 4, 4, 2] (NEVER [5, 4, 5, 2] or [4, 2, 2, 2]).
    // P1 = [1.5, -0.5, 0.25, 0.5], t = [3, 0, -1] => [(3+3)*0.5, (-1+0)*0.5, (0.5-1)*0.5, 0.5] = [3.0, -0.5, -0.25, 0.5].
    // P2 = [7.5, 3.0, -1.5, 1.5], t = [3, 0, -1] => [(5+3)*1.5, (2+0)*1.5, (-1-1)*1.5, 1.5] = [12.0, 3.0, -3.0, 1.5].
    // P3 = [21.0, -9.0, 6.0, 3.0], t = [3, 0, -1] => [(7+3)*3, (-3+0)*3, (2-1)*3, 3] = [30.0, -9.0, 3.0, 3.0].
    let step_a = &compiled.batch.steps[0];
    assert_eq!(step_a.id, "sec_a");
    assert!(step_a.publish);
    assert_eq!(step_a.replace, None);
    assert_eq!(
        step_a.action,
        Action::Nurbs {
            degree: 2,
            points: vec![
                [8.0, 4.0, 4.0, 2.0],
                [3.0, -0.5, -0.25, 0.5],
                [12.0, 3.0, -3.0, 1.5],
                [30.0, -9.0, 3.0, 3.0],
            ],
            knots: vec![0.0, 0.0, 0.5, 1.0, 1.0],
            closed: false,
        }
    );

    // Independent literal expected values for Section B (unpublished):
    // P0 = [2, 4, 6, 2], t = [-2, 5, 4] => [(1-2)*2, (2+5)*2, (3+4)*2, 2] = [-2, 14, 14, 2].
    let step_b = &compiled.batch.steps[1];
    assert_eq!(step_b.id, "sec_b");
    assert!(!step_b.publish);
    assert_eq!(step_b.replace, None);
    assert_eq!(
        step_b.action,
        Action::Nurbs {
            degree: 2,
            points: vec![
                [-2.0, 14.0, 14.0, 2.0],
                [1.0, 3.5, 2.5, 0.5],
                [6.0, 12.0, 6.0, 1.5],
                [18.0, 9.0, 21.0, 3.0],
            ],
            knots: vec![0.0, 0.0, 0.5, 1.0, 1.0],
            closed: false,
        }
    );

    // Dependent Loft step preserves exact owner order ["sec_a", "sec_b"].
    let step_loft = &compiled.batch.steps[2];
    assert_eq!(step_loft.id, "loft_ab");
    assert!(step_loft.publish);
    assert_eq!(
        step_loft.action,
        Action::Loft {
            sections: vec!["sec_a".into(), "sec_b".into()],
        }
    );

    // Emitted batch must pass ordinary Batch::validate independently.
    assert!(compiled.batch.validate(0.001).is_ok());
}

#[test]
fn transform_step_mode_emits_unbaked_homogeneous_nurbs_plus_ordinary_transform_steps() {
    let request = asymmetric_rational_request(TranslationMode::TransformStep);
    let compiled = section_curve_family::compile(&request).expect("valid transform_step family");

    assert_eq!(compiled.section_step_ids, vec!["sec_a", "sec_b"]);
    assert_eq!(compiled.published_step_ids, vec!["sec_a", "loft_ab"]);
    assert_eq!(compiled.batch.steps.len(), 5);

    // sec_a_base: unpublished unbaked homogeneous NURBS (exact [2, 4, 6, 2], never Cartesian [1, 2, 3, 2]).
    assert_eq!(compiled.batch.steps[0].id, "sec_a_base");
    assert!(!compiled.batch.steps[0].publish);
    assert_eq!(
        compiled.batch.steps[0].action,
        Action::Nurbs {
            degree: 2,
            points: vec![
                [2.0, 4.0, 6.0, 2.0],
                [1.5, -0.5, 0.25, 0.5],
                [7.5, 3.0, -1.5, 1.5],
                [21.0, -9.0, 6.0, 3.0],
            ],
            knots: vec![0.0, 0.0, 0.5, 1.0, 1.0],
            closed: false,
        }
    );

    // sec_a: ordinary Transform step referencing sec_a_base.
    assert_eq!(compiled.batch.steps[1].id, "sec_a");
    assert!(compiled.batch.steps[1].publish);
    assert_eq!(
        compiled.batch.steps[1].action,
        Action::Transform {
            source: "sec_a_base".into(),
            translation: [3.0, 0.0, -1.0],
            scale: [1.0, 1.0, 1.0],
            center: [0.0, 0.0, 0.0],
            rotation_degrees: 0.0,
            axis: [0.0, 0.0, 1.0],
        }
    );

    // sec_b_base + sec_b (unpublished)
    assert_eq!(compiled.batch.steps[2].id, "sec_b_base");
    assert!(!compiled.batch.steps[2].publish);
    assert_eq!(compiled.batch.steps[3].id, "sec_b");
    assert!(!compiled.batch.steps[3].publish);
    assert_eq!(
        compiled.batch.steps[3].action,
        Action::Transform {
            source: "sec_b_base".into(),
            translation: [-2.0, 5.0, 4.0],
            scale: [1.0, 1.0, 1.0],
            center: [0.0, 0.0, 0.0],
            rotation_degrees: 0.0,
            axis: [0.0, 0.0, 1.0],
        }
    );

    // Loft over transformed section IDs in owner order.
    assert_eq!(
        compiled.batch.steps[4].action,
        Action::Loft {
            sections: vec!["sec_a".into(), "sec_b".into()],
        }
    );
    assert!(compiled.batch.validate(0.001).is_ok());
}

#[test]
fn refuses_invalid_weights_point_limits_knot_counts_step_budget_and_unapproved_replacements() {
    // 1. Invalid weights (zero, negative, NaN, Inf, below min, above max).
    for bad_weight in [0.0, -2.0, f64::NAN, f64::INFINITY, 1e-12, 1e12] {
        let mut req = asymmetric_rational_request(TranslationMode::Bake);
        req.sections[0].points[0][3] = bad_weight;
        assert_eq!(
            section_curve_family::compile(&req).unwrap_err(),
            "invalid_weight"
        );
    }

    // 2. >64 control points refused.
    let mut over_points = asymmetric_rational_request(TranslationMode::Bake);
    let pts65: Vec<[f64; 4]> = (0..65).map(|i| [i as f64, 0.0, 0.0, 1.0]).collect();
    over_points.sections[0].points = pts65.clone();
    over_points.sections[1].points = pts65;
    over_points.knots = (0..66).map(|i| i as f64).collect();
    assert_eq!(
        section_curve_family::compile(&over_points).unwrap_err(),
        "invalid_point_count"
    );

    // 3. Invalid knot count (full count+degree+1 instead of openNURBS count+degree-1).
    let mut bad_knots = asymmetric_rational_request(TranslationMode::Bake);
    bad_knots.knots = vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0];
    assert_eq!(
        section_curve_family::compile(&bad_knots).unwrap_err(),
        "invalid_knot_count"
    );

    // Non-monotonic knots refused.
    let mut non_mono = asymmetric_rational_request(TranslationMode::Bake);
    non_mono.knots = vec![0.0, 0.5, 0.25, 1.0, 1.0];
    assert_eq!(
        section_curve_family::compile(&non_mono).unwrap_err(),
        "invalid_knots"
    );

    // 4. Section count bounds (1 and 9 refused).
    let mut one_sec = asymmetric_rational_request(TranslationMode::Bake);
    one_sec.sections.truncate(1);
    assert_eq!(
        section_curve_family::compile(&one_sec).unwrap_err(),
        "invalid_section_count"
    );

    let mut nine_sec = asymmetric_rational_request(TranslationMode::Bake);
    let template = nine_sec.sections[0].clone();
    nine_sec.sections = (0..9)
        .map(|i| {
            let mut s = template.clone();
            s.id = format!("s_{i}");
            s.name = format!("Section {i}");
            s
        })
        .collect();
    assert_eq!(
        section_curve_family::compile(&nine_sec).unwrap_err(),
        "invalid_section_count"
    );

    // 5. >48 resulting steps refused.
    let existing: Vec<Step> = (0..46)
        .map(|i| Step {
            id: format!("pre_{i}"),
            name: format!("Pre {i}"),
            publish: false,
            replace: None,
            action: Action::Point {
                point: [i as f64, 0.0, 0.0],
            },
        })
        .collect();
    let req = asymmetric_rational_request(TranslationMode::Bake); // adds 3 steps => 49 > 48
    assert_eq!(
        section_curve_family::compile_into_batch(&req, existing, &[]).unwrap_err(),
        "batch_budget"
    );

    // 6. Unapproved replacement UUIDs refused by default.
    let uuid_a = "11111111-1111-1111-1111-111111111111";
    let uuid_b = "22222222-2222-2222-2222-222222222222";
    let mut with_replace = asymmetric_rational_request(TranslationMode::Bake);
    with_replace.sections[0].replace = Some(uuid_a.into());
    assert_eq!(
        section_curve_family::compile(&with_replace).unwrap_err(),
        "unapproved_replacement_uuid"
    );

    // Explicit host allowlist permits only the approved UUID; unlisted UUID still refuses.
    assert_eq!(
        section_curve_family::compile_with_approved_replacements(
            &with_replace,
            &[uuid_b.to_string()]
        )
        .unwrap_err(),
        "unapproved_replacement_uuid"
    );
    let approved_draft = section_curve_family::compile_with_approved_replacements(
        &with_replace,
        &[uuid_a.to_string()],
    )
    .expect("approved replacement compiles as draft");
    assert_eq!(
        approved_draft.batch.steps[0].replace.as_deref(),
        Some(uuid_a)
    );
    assert_eq!(
        section_curve_family::draft_output(&approved_draft)["approved"],
        false
    );
    assert_eq!(
        section_curve_family::draft_output(&approved_draft)["applied"],
        false
    );

    // Nil UUID and unpublished replacement refused as invalid_replacement.
    let mut nil_replace = asymmetric_rational_request(TranslationMode::Bake);
    nil_replace.sections[0].replace = Some("00000000-0000-0000-0000-000000000000".into());
    assert_eq!(
        section_curve_family::compile(&nil_replace).unwrap_err(),
        "invalid_replacement"
    );
    let mut unpub_replace = asymmetric_rational_request(TranslationMode::Bake);
    unpub_replace.sections[1].replace = Some(uuid_a.into());
    assert_eq!(
        section_curve_family::compile_with_approved_replacements(
            &unpub_replace,
            &[uuid_a.to_string()]
        )
        .unwrap_err(),
        "invalid_replacement"
    );

    // 7. Unknown fields rejected strictly.
    let mut bad_json = serde_json::to_value(asymmetric_rational_request(TranslationMode::Bake))
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
    bad_json.insert("approved".into(), json!(true));
    assert_eq!(
        section_curve_family::validate_args(&bad_json).unwrap_err(),
        "invalid_section_curve_family"
    );

    // 8. No published results refused.
    let mut no_pub = asymmetric_rational_request(TranslationMode::Bake);
    no_pub.sections[0].publish = false;
    no_pub.sections[1].publish = false;
    no_pub.loft = None;
    assert_eq!(
        section_curve_family::compile(&no_pub).unwrap_err(),
        "no_published_results"
    );

    // 9. Oversized 8-section x 64-point fractional draft is refused before
    //    Conversation::results's 16,384-byte tool_result_budget can abandon a turn.
    let pts64: Vec<[f64; 4]> = (0..64)
        .map(|i| {
            let x = i as f64 + 0.123_456_7;
            let y = (i as f64) * 0.333_333_3;
            let z = (i as f64) * -0.142_857_1;
            [x * 1.5, y * 1.5, z * 1.5, 1.5]
        })
        .collect();
    let knots65: Vec<f64> = (0..65).map(|i| i as f64 * 0.125).collect();
    let oversized_req = SectionCurveFamilyRequest {
        label: "oversized_8x64".into(),
        degree: 2,
        knots: knots65,
        closed: false,
        translation_mode: TranslationMode::Bake,
        sections: (0..8)
            .map(|i| SectionSpec {
                id: format!("sec_{i}"),
                name: format!("Section {i}"),
                points: pts64.clone(),
                translation: [i as f64 * 10.0, 0.0, 0.0],
                publish: true,
                replace: None,
            })
            .collect(),
        loft: None,
    };
    let oversized_map = serde_json::to_value(oversized_req)
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(
        section_curve_family::validate_args(&oversized_map).unwrap_err(),
        "draft_output_budget"
    );
    assert_eq!(
        section_curve_family::compile_draft_args(&oversized_map).unwrap_err(),
        "draft_output_budget"
    );
}

#[test]
fn catalog_mcp_and_conversation_draft_route_never_approve_or_apply_and_enforce_lifecycle() {
    // Catalog registration: in agent_definitions & definitions, NOT in metadata-only READS.
    assert!(
        catalog::agent_definitions()
            .iter()
            .any(|t| t.name == "narwhal_section_curve_family")
    );
    assert!(
        !catalog::READS
            .iter()
            .any(|(name, alias, _)| *name == "narwhal.section_curve_family"
                || *alias == "narwhal_section_curve_family")
    );
    let req_val = serde_json::to_value(asymmetric_rational_request(TranslationMode::Bake)).unwrap();
    let req_map: Map<String, Value> = req_val.as_object().unwrap().clone();
    assert_eq!(
        catalog::validate_read("narwhal.section_curve_family", &req_map).unwrap_err(),
        "tool_not_allowed"
    );
    assert!(modeling::validate_mcp("narwhal.section_curve_family", &req_map).is_ok());

    // End-to-end Conversation route: narwhal_section_curve_family returns draft only.
    let b1 = binding("doc-r1");
    let mut conv = Conversation::new(1, b1.clone()).unwrap();
    let ready = conv
        .begin(
            b1.clone(),
            Some("Draft a 2-section rational curve family.".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok1: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let complete = conv.complete(
        tok1.clone(),
        b1.clone(),
        Some(raw_tool_reply(
            "call_draft_1",
            "narwhal_section_curve_family",
            &req_val,
        )),
        None,
    );
    assert_eq!(complete["status"], "tool_calls");

    // Stale document binding R1 -> R2 refuses resolve_call!
    let mut stale_conv = Conversation::new(2, b1.clone()).unwrap();
    let stale_ready = stale_conv
        .begin(b1.clone(), Some("Draft.".into()), Value::Null, 60_000, 2048)
        .unwrap();
    let stale_tok: Token = serde_json::from_value(stale_ready["token"].clone()).unwrap();
    stale_conv.complete(
        stale_tok.clone(),
        b1.clone(),
        Some(raw_tool_reply(
            "call_stale",
            "narwhal_section_curve_family",
            &req_val,
        )),
        None,
    );
    assert_eq!(
        stale_conv
            .resolve_call(&stale_tok, binding("doc-r2"), "call_stale")
            .unwrap_err(),
        "stale"
    );

    // Cancelled conversation refuses resolve_call and publishes zero effects.
    let mut cancel_conv = Conversation::new(3, b1.clone()).unwrap();
    let cancel_ready = cancel_conv
        .begin(b1.clone(), Some("Draft.".into()), Value::Null, 60_000, 2048)
        .unwrap();
    let cancel_tok: Token = serde_json::from_value(cancel_ready["token"].clone()).unwrap();
    cancel_conv.complete(
        cancel_tok.clone(),
        b1.clone(),
        Some(raw_tool_reply(
            "call_cancel",
            "narwhal_section_curve_family",
            &req_val,
        )),
        None,
    );
    cancel_conv.cancel();
    assert_eq!(
        cancel_conv
            .resolve_call(&cancel_tok, b1.clone(), "call_cancel")
            .unwrap_err(),
        "no_pending_tools"
    );

    // Valid resolve_call returns kind="result" with draft=true, approved=false, applied=false.
    let resolved = conv
        .resolve_call(&tok1, b1.clone(), "call_draft_1")
        .expect("resolve draft call");
    assert_eq!(resolved["kind"], "result");
    let draft = &resolved["output"];
    assert_eq!(draft["kind"], "section_curve_family_draft");
    assert_eq!(draft["draft"], true);
    assert_eq!(draft["approved"], false);
    assert_eq!(draft["applied"], false);
    assert_eq!(
        conv.public_state()["cad_state"]["approved_creation_receipts"],
        0
    );

    // Attempting to stage the draft tool call directly as modeling is refused.
    let ctx_r1 = modeling_context("doc-r1", &"a".repeat(64));
    assert_eq!(
        conv.stage_modeling(
            tok1.clone(),
            b1.clone(),
            "call_draft_1".into(),
            ctx_r1.clone()
        )
        .unwrap_err(),
        "not_a_modeling_call"
    );

    // Feed draft result back to conversation, then verify replayed call_id is refused.
    let results_out = conv
        .results(
            tok1,
            b1.clone(),
            vec![ToolResult {
                call_id: "call_draft_1".into(),
                is_error: false,
                output: draft.clone(),
            }],
        )
        .expect("accept draft tool result");
    assert_eq!(results_out["status"], "tool_results_recorded");

    let ready2 = conv
        .begin(b1.clone(), None, Value::Null, 60_000, 2048)
        .expect("begin follow-up turn");
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();

    // Replaying call_draft_1 in the next turn is refused.
    let replay = conv.complete(
        tok2.clone(),
        b1.clone(),
        Some(raw_tool_reply(
            "call_draft_1",
            "narwhal_section_curve_family",
            &req_val,
        )),
        None,
    );
    assert_eq!(replay["status"], "failed");
    assert_eq!(replay["code"], "replayed_tool_call");

    // Start a fresh turn with the compiled batch submitted through narwhal_model.
    let compiled_batch: Batch =
        serde_json::from_value(draft["batch"].clone()).expect("valid Batch JSON");
    assert!(compiled_batch.validate(0.001).is_ok());

    let ready3 = conv
        .begin(
            b1.clone(),
            Some("Stage the compiled draft through narwhal_model.".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok3: Token = serde_json::from_value(ready3["token"].clone()).unwrap();
    let complete3 = conv.complete(
        tok3.clone(),
        b1.clone(),
        Some(raw_tool_reply(
            "call_model_1",
            "narwhal_model",
            &draft["batch"],
        )),
        None,
    );
    assert_eq!(complete3["status"], "tool_calls");
    let staged = conv
        .stage_modeling(tok3, b1.clone(), "call_model_1".into(), ctx_r1.clone())
        .expect("compiled draft batch stages cleanly on narwhal_model");
    assert_eq!(staged["status"], "modeling_review_required");

    // Fingerprint drift R1 -> R2 refuses approval on the staged batch!
    let ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    let ctx_r2 = modeling_context("doc-r1", &"b".repeat(64));
    assert_eq!(
        conv.decide_modeling(ticket, b1, ctx_r2, true).unwrap_err(),
        "modeling_context_stale"
    );
}

#[test]
fn workflow_abi_compiles_draft_and_refuses_unapproved_replacement_and_replaced_session() {
    let req_val = serde_json::to_value(asymmetric_rational_request(TranslationMode::Bake)).unwrap();
    let out = call_workflow_abi(
        0,
        &json!({
            "op": "compile_section_curve_family",
            "arguments": req_val
        }),
    );
    assert_eq!(out["kind"], "section_curve_family_draft");
    assert_eq!(out["draft"], true);
    assert_eq!(out["approved"], false);
    assert_eq!(out["applied"], false);
    assert_eq!(
        out["batch"]["steps"][0]["action"]["points"][0],
        json!([8.0, 4.0, 4.0, 2.0])
    );

    // Unapproved replacement UUID refused via ABI.
    let mut bad = asymmetric_rational_request(TranslationMode::Bake);
    bad.sections[0].replace = Some("11111111-1111-1111-1111-111111111111".into());
    let err = call_workflow_abi(
        0,
        &json!({
            "op": "compile_section_curve_family",
            "arguments": serde_json::to_value(bad).unwrap()
        }),
    );
    assert_eq!(err["status"], "failed");
    assert_eq!(err["code"], "unapproved_replacement_uuid");

    // Session replacement isolation through ABI: closed session handle cannot receive old completions.
    let b = binding("doc-abi");
    let created1 = call_workflow_abi(0, &json!({"op": "create", "binding": b}));
    let h1 = created1["handle"].as_u64().unwrap();
    let begun = call_workflow_abi(
        h1,
        &json!({
            "op": "begin",
            "binding": b,
            "text": "Draft",
            "context": null,
            "timeout_ms": 60000,
            "max_tokens": 1024
        }),
    );
    let tok = begun["token"].clone();
    let closed = call_workflow_abi(h1, &json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
    let created2 = call_workflow_abi(0, &json!({"op": "create", "binding": b}));
    let h2 = created2["handle"].as_u64().unwrap();
    assert_ne!(h1, h2);
    let old_on_h2 = call_workflow_abi(
        h2,
        &json!({
            "op": "complete",
            "token": tok,
            "binding": b,
            "raw": raw_tool_reply("call_old", "narwhal_section_curve_family", &req_val),
            "failure": null
        }),
    );
    assert_eq!(old_on_h2["status"], "stale");
    let _ = call_workflow_abi(h2, &json!({"op": "close"}));
}
