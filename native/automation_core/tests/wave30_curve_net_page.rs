// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for Issue #636: bounded read-only curve control-net and
//! knot pagination with explicit openNURBS knot conventions, per-object
//! revision pinning, byte-budget honesty, and Conversation lifecycle controls.

use narwhal_automation::{
    actions, catalog,
    conversation::{Binding, Config, Conversation, Token},
    curve_detail_page::{
        self, COORDINATES, CurveDetailInput, KNOT_CONVENTION, MAX_PAGE_LIMIT, PageKind,
    },
    modeling, narwhal_workflow_json,
    provider::{Provider, ToolCall, ToolResult},
};
use serde_json::{Map, Value, json};

const CURVE_UUID: &str = "123e4567-e89b-12d3-a456-426614174000";
const FP_R1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const FP_R2: &str = "2222222222222222222222222222222222222222222222222222222222222222";

fn ffi(payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut out = vec![0u8; 524_288];
    let size =
        unsafe { narwhal_workflow_json(0, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len()) };
    assert!(size > 0 && (size as usize) <= out.len());
    serde_json::from_slice(&out[..size as usize]).unwrap()
}

/// Independent arithmetic 100-control-point degree-3 fixture:
/// CP_i = [i, i % 3, 0, 1] for i = 0..99, with a valid clamped openNURBS knot
/// vector of length 100 + 3 - 1 = 102 (omitting two superfluous end knots).
fn literal_100_cp_points() -> Vec<[f64; 4]> {
    (0..100)
        .map(|i| [i as f64, (i % 3) as f64, 0.0, 1.0])
        .collect()
}

fn literal_102_clamped_knots() -> Vec<f64> {
    let mut knots = Vec::with_capacity(102);
    knots.extend([0.0, 0.0, 0.0]);
    for k in 1..=96 {
        knots.push(k as f64);
    }
    knots.extend([97.0, 97.0, 97.0]);
    knots
}

fn literal_102_straddling_repeated_knots() -> Vec<f64> {
    // 102 openNURBS knots where value 30.0 has multiplicity 3 at indices 31, 32, 33,
    // straddling the page 0 (0..31) / page 1 (32..63) boundary.
    let mut knots = Vec::with_capacity(102);
    knots.extend([0.0, 0.0, 0.0]); // indices 0, 1, 2
    for i in 3..31 {
        knots.push((i - 2) as f64); // indices 3..30 => 1.0..28.0
    }
    knots.extend([30.0, 30.0, 30.0]); // indices 31, 32, 33
    for i in 34..99 {
        knots.push((i - 2) as f64); // indices 34..98 => 32.0..96.0
    }
    knots.extend([97.0, 97.0, 97.0]); // indices 99, 100, 101
    assert_eq!(knots.len(), 102);
    knots
}

fn binding(doc: &str) -> Binding {
    Binding {
        document_context: doc.into(),
        allow_reads: true,
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
    }
}

fn openai_tool_reply(call_id: &str, name: &str, args: &Value) -> String {
    serde_json::to_string(&json!({
        "id": "chatcmpl-curve-page",
        "choices": [{
            "index": 0,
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
        }],
        "usage": {"prompt_tokens": 120, "completion_tokens": 24, "total_tokens": 144}
    }))
    .unwrap()
}

#[test]
fn reconstructs_100_control_point_curve_across_four_pages_against_literals() {
    let points = literal_100_cp_points();
    let knots = literal_102_clamped_knots();

    let expected_ranges = [
        (0usize, 32usize, Some(32u64), false),
        (32, 32, Some(64), false),
        (64, 32, Some(96), false),
        (96, 4, None, true),
    ];

    let mut token: Option<String> = None;
    let mut reconstructed: Vec<(usize, [f64; 4])> = Vec::with_capacity(100);

    for (start, expected_count, expected_next, expected_complete) in expected_ranges {
        let mut req = json!({
            "op": "curve_detail_page",
            "object_id": CURVE_UUID,
            "degree": 3,
            "closed": false,
            "control_points": points,
            "knots": knots,
            "page_kind": "control_points",
            "start": start,
            "limit": MAX_PAGE_LIMIT,
            "document_fingerprint": FP_R1
        });
        if let Some(tok) = token.as_ref() {
            req["revision_token"] = json!(tok);
        }

        let page = ffi(req);
        assert_eq!(page["available"], true);
        assert_eq!(page["object_id"], CURVE_UUID);
        assert_eq!(page["degree"], 3);
        assert_eq!(page["closed"], false);
        assert_eq!(page["control_point_count"], 100);
        assert_eq!(page["knot_count"], 102);
        assert_eq!(page["coordinates"], COORDINATES);
        assert_eq!(page["knot_convention"], KNOT_CONVENTION);
        assert_eq!(page["page_kind"], "control_points");
        assert_eq!(page["start"], start);
        assert_eq!(page["limit"], 32);
        assert_eq!(page["returned_count"], expected_count);
        assert_eq!(page["complete"], expected_complete);
        assert_eq!(page["truncated"], false);
        assert_eq!(page["geometry_changed"], false);
        assert_eq!(
            page["next_start"].as_u64(),
            expected_next,
            "unexpected next_start at start={start}"
        );

        // Raw local document fingerprint must never leak into tool output.
        let serialized = serde_json::to_string(&page).unwrap();
        assert!(!serialized.contains(FP_R1));

        let page_tok = page["revision_token"].as_str().unwrap().to_owned();
        if let Some(prev) = token.as_ref() {
            assert_eq!(&page_tok, prev);
        } else {
            token = Some(page_tok);
        }

        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), expected_count);
        for item in items {
            let idx = item["index"].as_u64().unwrap() as usize;
            let pt = item["point"].as_array().unwrap();
            reconstructed.push((
                idx,
                [
                    pt[0].as_f64().unwrap(),
                    pt[1].as_f64().unwrap(),
                    pt[2].as_f64().unwrap(),
                    pt[3].as_f64().unwrap(),
                ],
            ));
        }
    }

    assert_eq!(reconstructed.len(), 100);
    // Explicit Issue #636 spot literals:
    assert_eq!(reconstructed[0], (0, [0.0, 0.0, 0.0, 1.0]));
    assert_eq!(reconstructed[31], (31, [31.0, 1.0, 0.0, 1.0]));
    assert_eq!(reconstructed[32], (32, [32.0, 2.0, 0.0, 1.0]));
    assert_eq!(reconstructed[99], (99, [99.0, 0.0, 0.0, 1.0]));
    for (i, (idx, pt)) in reconstructed.iter().enumerate() {
        assert_eq!(*idx, i, "reconstructed index mismatch at slot {i}");
        assert_eq!(
            *pt,
            [i as f64, (i % 3) as f64, 0.0, 1.0],
            "reconstructed point mismatch at index {i}"
        );
    }
}

#[test]
fn repeated_knots_straddling_page_boundary_retain_original_indices() {
    let points = literal_100_cp_points();
    let knots = literal_102_straddling_repeated_knots();

    let mut token: Option<String> = None;
    let mut reconstructed: Vec<(usize, f64)> = Vec::with_capacity(102);

    for (start, expected_count, expected_complete) in [
        (0usize, 32usize, false),
        (32, 32, false),
        (64, 32, false),
        (96, 6, true),
    ] {
        let mut req = json!({
            "op": "curve_detail_page",
            "object_id": CURVE_UUID,
            "degree": 3,
            "closed": false,
            "control_points": points,
            "knots": knots,
            "page_kind": "knots",
            "start": start,
            "limit": 32,
            "document_fingerprint": FP_R1
        });
        if let Some(tok) = token.as_ref() {
            req["revision_token"] = json!(tok);
        }
        let page = ffi(req);
        assert_eq!(page["available"], true);
        assert_eq!(page["knot_convention"], KNOT_CONVENTION);
        assert_eq!(page["knot_count"], 102);
        assert_eq!(page["returned_count"], expected_count);
        assert_eq!(page["complete"], expected_complete);
        assert_eq!(page["truncated"], false);
        token = Some(page["revision_token"].as_str().unwrap().to_owned());

        let items = page["items"].as_array().unwrap();
        if start == 0 {
            assert_eq!(items[31]["index"], 31);
            assert_eq!(items[31]["value"], 30.0);
        }
        if start == 32 {
            assert_eq!(items[0]["index"], 32);
            assert_eq!(items[0]["value"], 30.0);
            assert_eq!(items[1]["index"], 33);
            assert_eq!(items[1]["value"], 30.0);
        }
        for item in items {
            reconstructed.push((
                item["index"].as_u64().unwrap() as usize,
                item["value"].as_f64().unwrap(),
            ));
        }
    }

    assert_eq!(reconstructed.len(), 102);
    for (i, (idx, val)) in reconstructed.iter().enumerate() {
        assert_eq!(*idx, i);
        assert_eq!(*val, knots[i]);
    }
}

#[test]
fn stale_token_after_geometry_or_document_revision_change_refuses() {
    let points = literal_100_cp_points();
    let knots = literal_102_clamped_knots();

    let first = ffi(json!({
        "op": "curve_detail_page",
        "object_id": CURVE_UUID,
        "degree": 3,
        "closed": false,
        "control_points": points,
        "knots": knots,
        "page_kind": "control_points",
        "start": 0,
        "limit": 32,
        "document_fingerprint": FP_R1
    }));
    let token_r1 = first["revision_token"].as_str().unwrap().to_owned();

    // Missing revision token on subsequent page refuses.
    let missing = ffi(json!({
        "op": "curve_detail_page",
        "object_id": CURVE_UUID,
        "degree": 3,
        "closed": false,
        "control_points": points,
        "knots": knots,
        "page_kind": "control_points",
        "start": 32,
        "limit": 32,
        "document_fingerprint": FP_R1
    }));
    assert_eq!(missing["status"], "failed");
    assert_eq!(missing["code"], "revision_token_required");

    // Document fingerprint changes R1 -> R2: page 2 with token_r1 refuses stale.
    let stale_doc = ffi(json!({
        "op": "curve_detail_page",
        "object_id": CURVE_UUID,
        "degree": 3,
        "closed": false,
        "control_points": points,
        "knots": knots,
        "page_kind": "control_points",
        "start": 32,
        "limit": 32,
        "revision_token": token_r1,
        "document_fingerprint": FP_R2
    }));
    assert_eq!(stale_doc["status"], "failed");
    assert_eq!(stale_doc["code"], "stale_revision_token");

    // Curve geometry mutated on the same document fingerprint: refuses stale.
    let mut edited_points = points.clone();
    edited_points[40][2] = 5.0;
    let stale_geom = ffi(json!({
        "op": "curve_detail_page",
        "object_id": CURVE_UUID,
        "degree": 3,
        "closed": false,
        "control_points": edited_points,
        "knots": knots,
        "page_kind": "control_points",
        "start": 32,
        "limit": 32,
        "revision_token": token_r1,
        "document_fingerprint": FP_R1
    }));
    assert_eq!(stale_geom["status"], "failed");
    assert_eq!(stale_geom["code"], "stale_revision_token");
}

#[test]
fn final_page_truncated_by_byte_budget_never_claims_complete() {
    let base = CurveDetailInput {
        object_id: CURVE_UUID.into(),
        degree: 3,
        closed: false,
        control_points: literal_100_cp_points(),
        knots: literal_102_clamped_knots(),
        page_kind: PageKind::ControlPoints,
        start: 96,
        limit: 32,
        revision_token: None,
        document_fingerprint: Some(FP_R1.into()),
    };
    let tok = curve_detail_page::compute_revision_token(&base).unwrap();
    let full_final = curve_detail_page::build_page(CurveDetailInput {
        revision_token: Some(tok.clone()),
        ..base.clone()
    })
    .unwrap();
    assert_eq!(full_final["complete"], true);
    assert_eq!(full_final["truncated"], false);
    let full_bytes = serde_json::to_vec(&full_final).unwrap().len();

    // Budget smaller than full 4-item final page, large enough for 2 items.
    let tight_budget = full_bytes - 40;
    let part1 = curve_detail_page::build_page_with_budget(
        CurveDetailInput {
            revision_token: Some(tok.clone()),
            ..base.clone()
        },
        tight_budget,
    )
    .unwrap();
    let count1 = part1["returned_count"].as_u64().unwrap() as usize;
    assert!(
        (1..4).contains(&count1),
        "expected partial slice, got {count1}"
    );
    assert_eq!(part1["truncated"], true);
    assert_eq!(part1["complete"], false);
    assert_eq!(part1["next_start"], 96 + count1);

    // Resuming from next_start finishes cleanly.
    let part2 = curve_detail_page::build_page_with_budget(
        CurveDetailInput {
            start: 96 + count1,
            revision_token: Some(tok.clone()),
            ..base.clone()
        },
        tight_budget,
    )
    .unwrap();
    let count2 = part2["returned_count"].as_u64().unwrap() as usize;
    assert_eq!(count1 + count2, 4);
    assert_eq!(part2["truncated"], false);
    assert_eq!(part2["complete"], true);
    assert_eq!(part2["next_start"], Value::Null);

    // Budget too small for even 1 item refuses explicitly.
    let too_small = curve_detail_page::build_page_with_budget(
        CurveDetailInput {
            revision_token: Some(tok),
            ..base
        },
        64,
    );
    assert_eq!(too_small, Err("page_byte_budget_exceeded"));
}

#[test]
fn invalid_inputs_and_metadata_only_reader_are_refused() {
    let valid_args: Map<String, Value> = serde_json::from_value(json!({
        "object_id": CURVE_UUID,
        "page_kind": "control_points",
        "start": 0,
        "limit": 32
    }))
    .unwrap();

    // Metadata-only catalog::validate_read refuses modeling tools.
    assert_eq!(
        catalog::validate_read("narwhal.curve_detail_page", &valid_args),
        Err("tool_not_allowed")
    );
    // Opted-in modeling::validate_mcp accepts valid arguments.
    assert_eq!(
        modeling::validate_mcp("narwhal.curve_detail_page", &valid_args),
        Ok(())
    );
    assert!(
        actions::agent_operations()["inspection_tools"]
            .as_array()
            .unwrap()
            .contains(&json!("narwhal_curve_detail_page"))
    );

    // Unknown page kind, excessive limit, missing token on start>0, unknown key refuse.
    for (bad, expected_err) in [
        (
            json!({"object_id": CURVE_UUID, "page_kind": "bogus", "start": 0, "limit": 32}),
            "invalid_curve_detail_page_arguments",
        ),
        (
            json!({"object_id": CURVE_UUID, "page_kind": "control_points", "start": 0, "limit": 33}),
            "invalid_curve_detail_page_arguments",
        ),
        (
            json!({"object_id": CURVE_UUID, "page_kind": "control_points", "start": 0, "limit": 0}),
            "invalid_curve_detail_page_arguments",
        ),
        (
            json!({"object_id": CURVE_UUID, "page_kind": "control_points", "start": 32, "limit": 32}),
            "revision_token_required",
        ),
        (
            json!({"object_id": CURVE_UUID, "page_kind": "control_points", "start": 0, "limit": 32, "extra": 1}),
            "invalid_curve_detail_page_arguments",
        ),
    ] {
        let map: Map<String, Value> = serde_json::from_value(bad).unwrap();
        assert_eq!(
            modeling::validate_mcp("narwhal.curve_detail_page", &map),
            Err(expected_err)
        );
        assert_eq!(
            catalog::validate(&ToolCall {
                id: "bad-1".into(),
                name: "narwhal_curve_detail_page".into(),
                arguments: map,
            }),
            Err(expected_err)
        );
    }

    // Start out of range refuses at the producer.
    let oob = ffi(json!({
        "op": "curve_detail_page",
        "object_id": CURVE_UUID,
        "degree": 3,
        "closed": false,
        "control_points": literal_100_cp_points(),
        "knots": literal_102_clamped_knots(),
        "page_kind": "control_points",
        "start": 100,
        "limit": 1,
        "revision_token": "cdp1:0123456789abcdef0123456789abcdef"
    }));
    assert_eq!(oob["status"], "failed");
    assert_eq!(oob["code"], "stale_revision_token");

    let first = ffi(json!({
        "op": "curve_detail_page",
        "object_id": CURVE_UUID,
        "degree": 3,
        "closed": false,
        "control_points": literal_100_cp_points(),
        "knots": literal_102_clamped_knots(),
        "page_kind": "control_points",
        "start": 0,
        "limit": 1
    }));
    let tok = first["revision_token"].as_str().unwrap();
    let oob_with_valid_tok = ffi(json!({
        "op": "curve_detail_page",
        "object_id": CURVE_UUID,
        "degree": 3,
        "closed": false,
        "control_points": literal_100_cp_points(),
        "knots": literal_102_clamped_knots(),
        "page_kind": "control_points",
        "start": 100,
        "limit": 1,
        "revision_token": tok
    }));
    assert_eq!(oob_with_valid_tok["status"], "failed");
    assert_eq!(oob_with_valid_tok["code"], "start_out_of_range");
}

#[test]
fn conversation_accepted_call_route_and_lifecycle_controls_have_zero_mutations() {
    let b = binding("doc-curve-net-1");
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // 1. Accepted call route: begin -> complete -> resolve_call -> results
    let ready = conv
        .begin(
            b.clone(),
            Some("Inspect control net page 0 of the 100-point curve".into()),
            Value::Null,
            60_000,
            1024,
        )
        .unwrap();
    let tok1: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let call_args = json!({
        "object_id": CURVE_UUID,
        "page_kind": "control_points",
        "start": 0,
        "limit": 32
    });
    let outcome = conv.complete(
        tok1.clone(),
        b.clone(),
        Some(openai_tool_reply(
            "cdp_call_1",
            "narwhal_curve_detail_page",
            &call_args,
        )),
        None,
    );
    assert_eq!(outcome["status"], "tool_calls");

    let resolved = conv.resolve_call(&tok1, b.clone(), "cdp_call_1").unwrap();
    assert_eq!(resolved["kind"], "curve_detail_page");
    assert_eq!(resolved["arguments"], call_args);

    let page0 = ffi(json!({
        "op": "curve_detail_page",
        "object_id": CURVE_UUID,
        "degree": 3,
        "closed": false,
        "control_points": literal_100_cp_points(),
        "knots": literal_102_clamped_knots(),
        "page_kind": "control_points",
        "start": 0,
        "limit": 32,
        "document_fingerprint": FP_R1
    }));
    let recorded = conv
        .results(
            tok1.clone(),
            b.clone(),
            vec![ToolResult {
                call_id: "cdp_call_1".into(),
                is_error: false,
                output: page0,
            }],
        )
        .unwrap();
    assert_eq!(recorded["status"], "tool_results_recorded");

    // 2. Duplicate/replayed call_id is refused on the next turn.
    let next_ready = conv
        .begin(b.clone(), None, Value::Null, 60_000, 1024)
        .unwrap();
    let tok2: Token = serde_json::from_value(next_ready["token"].clone()).unwrap();
    let replayed = conv.complete(
        tok2.clone(),
        b.clone(),
        Some(openai_tool_reply(
            "cdp_call_1",
            "narwhal_curve_detail_page",
            &call_args,
        )),
        None,
    );
    assert_eq!(replayed["status"], "failed");
    assert_eq!(replayed["code"], "replayed_tool_call");

    // 3. Cancel refuses queued tool results.
    let ready_cancel = conv
        .begin(b.clone(), Some("Page 1".into()), Value::Null, 60_000, 1024)
        .unwrap();
    let tok_cancel: Token = serde_json::from_value(ready_cancel["token"].clone()).unwrap();
    let cancel_outcome = conv.complete(
        tok_cancel.clone(),
        b.clone(),
        Some(openai_tool_reply(
            "cdp_call_cancel",
            "narwhal_curve_detail_page",
            &call_args,
        )),
        None,
    );
    assert_eq!(cancel_outcome["status"], "tool_calls");
    conv.cancel();
    assert!(
        conv.results(
            tok_cancel,
            b.clone(),
            vec![ToolResult {
                call_id: "cdp_call_cancel".into(),
                is_error: false,
                output: json!({"available": false, "code": "object_not_found"})
            }]
        )
        .is_err()
    );

    // 4. Replaced/rebound session refuses old completions.
    let ready_rebind = conv
        .begin(
            b.clone(),
            Some("Before rebind".into()),
            Value::Null,
            60_000,
            1024,
        )
        .unwrap();
    let tok_old: Token = serde_json::from_value(ready_rebind["token"].clone()).unwrap();
    let b2 = binding("doc-curve-net-2");
    conv.rebind(b2.clone()).unwrap();
    let old_outcome = conv.complete(
        tok_old,
        b2,
        Some(openai_tool_reply(
            "cdp_call_old",
            "narwhal_curve_detail_page",
            &call_args,
        )),
        None,
    );
    assert_eq!(old_outcome["status"], "stale");

    // 5. Read-only path creates zero modeling batches / zero document Undo side effects.
    let state = conv.public_state();
    assert_eq!(state["cad_state"]["modeling"]["applied_batches"], 0);
    assert_eq!(state["cad_state"]["modeling"]["object_results"], 0);
}
