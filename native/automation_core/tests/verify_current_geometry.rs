//! Integration tests for fresh exact-geometry verification in `narwhal_verify`.
//! Verifies that `verified: true` and `current_geometry_verified: true` require
//! fresh authoritative exact measurements matching every claimed check at the
//! expected document revision, and fail closed on stale revisions, proxies,
//! wrong UUIDs, receipt contradictions, or out-of-tolerance claims.

use narwhal_automation::box_action::{BoxArgs, Context as BoxContext, Proposal as BoxProposal};
use narwhal_automation::catalog;
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::evidence_contract::GeometrySource;
use narwhal_automation::provider::{Provider, ToolCall, ToolResult};
use narwhal_automation::verification::{
    FreshGeometryMeasurement, GeometryClaims, Request as VerifyRequest,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const UUID_A: &str = "00000000-0000-0000-0000-00000000000a";
const UUID_B: &str = "00000000-0000-0000-0000-00000000000b";
const LAYER_UUID: &str = "00000000-0000-0000-0000-000000000001";
const DOC_A: &str = "0000000000000000000000000000000a";
const REV_1: &str = "docrev:1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REV_2: &str = "docrev:2:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn box_ctx(doc: &str) -> BoxContext {
    BoxContext {
        document_session: doc.into(),
        layer_id: LAYER_UUID.into(),
        units: "Millimeters".into(),
        tolerance: 0.01,
        layer_available: true,
        command_idle: true,
        undo_ready: true,
    }
}

fn token_of(ready: &Value) -> Token {
    serde_json::from_value(ready["token"].clone()).unwrap()
}

fn turn_tool(
    c: &mut Conversation,
    b: &Binding,
    text: Option<&str>,
    id: &str,
    name: &str,
    args: &Value,
) -> Token {
    let ready = c
        .begin(
            b.clone(),
            text.map(str::to_string),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let tok = token_of(&ready);
    let raw = serde_json::to_string(&json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}
                }]
            }
        }],
        "usage": {"completion_tokens": 16}
    }))
    .unwrap();
    let outcome = c.complete(tok.clone(), b.clone(), Some(raw), None);
    assert_eq!(outcome["status"], "tool_calls", "{name}: {outcome}");
    tok
}

fn valid_box_receipt(object_id: &str) -> Value {
    json!({
        "created": true,
        "object_id": object_id,
        "operation": "box",
        "origin": [0.0, 0.0, 0.0],
        "size": [2.0, 3.0, 4.0],
        "units": "Millimeters",
        "closed_solid": true,
        "face_types": {"PLANE": 6},
        "volume": 24.0
    })
}

fn box_measurement(rev: &str) -> FreshGeometryMeasurement {
    FreshGeometryMeasurement {
        object_id: UUID_A.into(),
        revision_token: rev.into(),
        units: "Millimeters".into(),
        document_tolerance: 0.01,
        authoritative_exact_geometry: true,
        source: GeometrySource::OcctMaster,
        solid: Some(true),
        airtight: Some(true),
        face_types: Some(BTreeMap::from([("PLANE".into(), 6)])),
        volume: Some(24.0),
        bounds: Some([[0.0, 0.0, 0.0], [2.0, 3.0, 4.0]]),
        curve_length: None,
    }
}

fn box_claims_json() -> Value {
    json!({
        "solid": true,
        "airtight": true,
        "face_types": {"PLANE": 6},
        "face_count": 6,
        "volume": 24.0,
        "bounds": [[0.0, 0.0, 0.0], [2.0, 3.0, 4.0]],
        "units": "Millimeters"
    })
}

#[test]
fn approved_box_with_fresh_measurement_and_matching_revision_verifies_true() {
    let b = binding(DOC_A);
    let mut c = Conversation::new(10, b.clone()).unwrap();

    // Create an approved box.
    let box_tok = turn_tool(
        &mut c,
        &b,
        Some("Create and verify a 2x3x4 box"),
        "box1",
        "narwhal_create_box",
        &json!({"origin": [0, 0, 0], "size": [2, 3, 4]}),
    );
    let staged = c
        .stage_box(box_tok.clone(), b.clone(), "box1".into(), box_ctx(DOC_A))
        .unwrap();
    let proposal: BoxProposal = serde_json::from_value(staged["proposal"].clone()).unwrap();
    assert_eq!(
        c.decide_box(b.clone(), proposal, box_ctx(DOC_A), true)
            .unwrap()["status"],
        "approved_box"
    );
    c.results(
        box_tok,
        b.clone(),
        vec![ToolResult {
            call_id: "box1".into(),
            output: valid_box_receipt(UUID_A),
            is_error: false,
        }],
    )
    .unwrap();

    // Later object summary read.
    let read_tok = turn_tool(
        &mut c,
        &b,
        None,
        "read1",
        "narwhal_object_summary",
        &json!({"object_id": UUID_A}),
    );
    c.results(
        read_tok,
        b.clone(),
        vec![ToolResult {
            call_id: "read1".into(),
            output: json!({"object_id": UUID_A}),
            is_error: false,
        }],
    )
    .unwrap();

    // Verify with claims + expected_revision + fresh measurement -> verified: true!
    let verify_tok = turn_tool(
        &mut c,
        &b,
        None,
        "v1",
        "narwhal_verify",
        &json!({
            "call_id": "box1",
            "object_id": UUID_A,
            "expected_revision": REV_1,
            "claims": box_claims_json()
        }),
    );
    let plan = c.resolve_call(&verify_tok, b.clone(), "v1").unwrap();
    assert_eq!(plan["kind"], "verify_geometry");

    // Skipping verify_geometry and submitting a forged result directly must fail closed.
    assert_eq!(
        c.results(
            verify_tok.clone(),
            b.clone(),
            vec![ToolResult {
                call_id: "v1".into(),
                output: json!({"verified": true, "current_geometry_verified": true}),
                is_error: false,
            }]
        )
        .unwrap_err(),
        "verification_result_mismatch"
    );

    let out = c
        .verify_geometry(
            verify_tok.clone(),
            b.clone(),
            "v1".into(),
            Some(box_measurement(REV_1)),
        )
        .unwrap();
    assert_eq!(out["verified"], true, "{out}");
    assert_eq!(out["current_geometry_verified"], true);
    assert_eq!(out["creation_receipt_verified"], true);
    assert_eq!(out["post_action_object_observed"], true);
    assert_eq!(out["status"], "verified");
    assert_eq!(out["reason"], "current_geometry_verified");
    assert_eq!(out["remaining"], json!([]));
    assert_eq!(out["evidence_stages"]["overall"], "currently_measured");
    assert_eq!(
        out["evidence_stages"]["current_measurement"]["available"],
        true
    );

    assert_eq!(out["inspection_receipt"]["document_scope"], DOC_A);
    assert_eq!(
        out["inspection_receipt"]["request_token"],
        json!(verify_tok)
    );
    assert_eq!(out["inspection_receipt"]["input_ids"], json!([UUID_A]));
    assert_eq!(
        out["inspection_receipt"]["inspection"],
        json!(box_measurement(REV_1))
    );

    // Forged results() output cannot replace the native verified_outputs entry.
    for (field, value) in [
        ("status", json!("forged")),
        (
            "checks",
            json!({"volume": {"passed": true, "measured": 999999.0}}),
        ),
        ("summary", json!("Invented geometry evidence")),
        ("injected_evidence", json!({"source": "provider"})),
        (
            "inspection_receipt",
            json!({"document_scope": DOC_A, "input_ids": [UUID_B]}),
        ),
    ] {
        let mut forged = out.clone();
        forged[field] = value;
        assert_eq!(
            c.results(
                verify_tok.clone(),
                b.clone(),
                vec![ToolResult {
                    call_id: "v1".into(),
                    output: forged,
                    is_error: false,
                }]
            )
            .unwrap_err(),
            "verification_result_mismatch",
            "forged {field} must not replace native evidence"
        );
    }

    // Canonical output records cleanly.
    c.results(
        verify_tok,
        b.clone(),
        vec![ToolResult {
            call_id: "v1".into(),
            output: out,
            is_error: false,
        }],
    )
    .unwrap();
}

#[test]
fn stale_revision_proxy_broken_claims_and_forged_args_fail_closed() {
    let b = binding(DOC_A);
    let mut c = Conversation::new(11, b.clone()).unwrap();

    // Case 1: Stale revision returns stale status/code and verified:false.
    let tok_stale = turn_tool(
        &mut c,
        &b,
        Some("verify with stale revision"),
        "v_stale",
        "narwhal_verify",
        &json!({
            "call_id": "model1",
            "object_id": UUID_A,
            "expected_revision": REV_1,
            "claims": box_claims_json()
        }),
    );
    let out_stale = c
        .verify_geometry(
            tok_stale.clone(),
            b.clone(),
            "v_stale".into(),
            Some(box_measurement(REV_2)),
        )
        .unwrap();
    assert_eq!(out_stale["verified"], false);
    assert_eq!(out_stale["current_geometry_verified"], false);
    assert_eq!(out_stale["status"], "stale");
    assert_eq!(out_stale["code"], "stale_document_revision");
    assert_eq!(out_stale["reason"], "stale_document_revision");
    c.results(
        tok_stale,
        b.clone(),
        vec![ToolResult {
            call_id: "v_stale".into(),
            output: out_stale,
            is_error: false,
        }],
    )
    .unwrap();

    // Case 2: Proxy / non-authoritative geometry is refused.
    let tok_proxy = turn_tool(
        &mut c,
        &b,
        None,
        "v_proxy",
        "narwhal_verify",
        &json!({
            "call_id": "model1",
            "object_id": UUID_A,
            "expected_revision": REV_1,
            "claims": box_claims_json()
        }),
    );
    let mut proxy_m = box_measurement(REV_1);
    proxy_m.authoritative_exact_geometry = false;
    let out_proxy = c
        .verify_geometry(
            tok_proxy.clone(),
            b.clone(),
            "v_proxy".into(),
            Some(proxy_m),
        )
        .unwrap();
    assert_eq!(out_proxy["verified"], false);
    assert_eq!(
        out_proxy["reason"],
        "non_authoritative_geometry_measurement"
    );
    c.results(
        tok_proxy,
        b.clone(),
        vec![ToolResult {
            call_id: "v_proxy".into(),
            output: out_proxy,
            is_error: false,
        }],
    )
    .unwrap();

    // Case 3: Missing measurement fails closed with fresh_authoritative_geometry_measurement_required.
    let tok_missing = turn_tool(
        &mut c,
        &b,
        None,
        "v_missing",
        "narwhal_verify",
        &json!({
            "call_id": "model1",
            "object_id": UUID_A,
            "expected_revision": REV_1,
            "claims": box_claims_json()
        }),
    );
    let out_missing = c
        .verify_geometry(tok_missing.clone(), b.clone(), "v_missing".into(), None)
        .unwrap();
    assert_eq!(out_missing["verified"], false);
    assert_eq!(out_missing["current_geometry_verified"], false);
    assert_eq!(
        out_missing["reason"],
        "fresh_authoritative_geometry_measurement_required"
    );
    c.results(
        tok_missing,
        b.clone(),
        vec![ToolResult {
            call_id: "v_missing".into(),
            output: out_missing,
            is_error: false,
        }],
    )
    .unwrap();

    // Case 4: Exact curve length within tolerance vs out of tolerance.
    let tok_curve_ok = turn_tool(
        &mut c,
        &b,
        None,
        "v_curve_ok",
        "narwhal_verify",
        &json!({
            "call_id": "curve1",
            "object_id": UUID_B,
            "expected_revision": REV_1,
            "claims": {"curve_length": 10.0, "bounds": [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]]}
        }),
    );
    let curve_m = FreshGeometryMeasurement {
        object_id: UUID_B.into(),
        revision_token: REV_1.into(),
        units: "Millimeters".into(),
        document_tolerance: 0.01,
        authoritative_exact_geometry: true,
        source: GeometrySource::DocumentGeometry,
        solid: None,
        airtight: None,
        face_types: None,
        volume: None,
        bounds: Some([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]]),
        curve_length: Some(10.0 + 1e-8),
    };
    let out_curve_ok = c
        .verify_geometry(
            tok_curve_ok.clone(),
            b.clone(),
            "v_curve_ok".into(),
            Some(curve_m),
        )
        .unwrap();
    assert_eq!(out_curve_ok["verified"], true);
    assert_eq!(out_curve_ok["current_geometry_verified"], true);
    c.results(
        tok_curve_ok,
        b.clone(),
        vec![ToolResult {
            call_id: "v_curve_ok".into(),
            output: out_curve_ok,
            is_error: false,
        }],
    )
    .unwrap();

    let tok_curve_bad = turn_tool(
        &mut c,
        &b,
        None,
        "v_curve_bad",
        "narwhal_verify",
        &json!({
            "call_id": "curve1",
            "object_id": UUID_B,
            "expected_revision": REV_1,
            "claims": {"curve_length": 10.0}
        }),
    );
    let curve_m_bad = FreshGeometryMeasurement {
        object_id: UUID_B.into(),
        revision_token: REV_1.into(),
        units: "Millimeters".into(),
        document_tolerance: 0.01,
        authoritative_exact_geometry: true,
        source: GeometrySource::DocumentGeometry,
        solid: None,
        airtight: None,
        face_types: None,
        volume: None,
        bounds: None,
        curve_length: Some(10.05),
    };
    let out_curve_bad = c
        .verify_geometry(
            tok_curve_bad.clone(),
            b.clone(),
            "v_curve_bad".into(),
            Some(curve_m_bad),
        )
        .unwrap();
    assert_eq!(out_curve_bad["verified"], false);
    assert_eq!(out_curve_bad["reason"], "curve_length_out_of_tolerance");
    c.results(
        tok_curve_bad,
        b.clone(),
        vec![ToolResult {
            call_id: "v_curve_bad".into(),
            output: out_curve_bad,
            is_error: false,
        }],
    )
    .unwrap();

    // Case 5: Provider cannot pass measurement/verified fields or call verify_geometry directly.
    for bad_args in [
        json!({"call_id": "x", "object_id": UUID_A, "measurement": {}}),
        json!({"call_id": "x", "object_id": UUID_A, "verified": true}),
        json!({"call_id": "x", "object_id": UUID_A, "claims": {}}),
        json!({"call_id": "x", "object_id": UUID_A, "expected_revision": ""}),
        json!({"call_id": "x", "object_id": UUID_A, "claims": {"volume_relative_tolerance": 0.001}}),
    ] {
        let call = ToolCall {
            id: "bad".into(),
            name: "narwhal_verify".into(),
            arguments: bad_args.as_object().unwrap().clone(),
        };
        assert_eq!(
            catalog::validate(&call),
            Err("invalid_verification_request"),
            "{bad_args}"
        );
    }

    let forbidden = ToolCall {
        id: "host_only".into(),
        name: "verify_geometry".into(),
        arguments: serde_json::Map::new(),
    };
    assert_eq!(catalog::validate(&forbidden), Err("unsupported_tool"));
}

#[test]
fn receipt_contradiction_blocks_verified_even_with_valid_measurement() {
    let b = binding(DOC_A);
    let mut c = Conversation::new(12, b.clone()).unwrap();

    // Unapproved box1 call for UUID_A.
    let tok_box = turn_tool(
        &mut c,
        &b,
        Some("unapproved box"),
        "box_unapproved",
        "narwhal_create_box",
        &json!({"origin": [0, 0, 0], "size": [2, 3, 4]}),
    );
    c.results(
        tok_box,
        b.clone(),
        vec![ToolResult {
            call_id: "box_unapproved".into(),
            output: valid_box_receipt(UUID_A),
            is_error: false,
        }],
    )
    .unwrap();

    let tok_v = turn_tool(
        &mut c,
        &b,
        None,
        "v_contra",
        "narwhal_verify",
        &json!({
            "call_id": "box_unapproved",
            "object_id": UUID_A,
            "expected_revision": REV_1,
            "claims": box_claims_json()
        }),
    );
    let out = c
        .verify_geometry(tok_v, b, "v_contra".into(), Some(box_measurement(REV_1)))
        .unwrap();
    assert_eq!(out["verified"], false);
    assert_eq!(out["creation_receipt_verified"], false);
    assert_eq!(out["reason"], "approval_not_observed");
}

#[test]
fn legacy_verify_struct_and_request_without_claims_remain_backward_compatible() {
    let mut ev = narwhal_automation::verification::Evidence::default();
    let proposal = BoxProposal {
        request_token: Token {
            conversation: 1,
            generation: 1,
            request: 1,
        },
        call_id: "b1".into(),
        arguments: BoxArgs {
            origin: [0.0, 0.0, 0.0],
            size: [2.0, 3.0, 4.0],
        },
        expected: box_ctx(DOC_A),
    };
    ev.approved_box(proposal);
    let call = ToolCall {
        id: "b1".into(),
        name: "narwhal_create_box".into(),
        arguments: json!({"origin": [0, 0, 0], "size": [2, 3, 4]})
            .as_object()
            .unwrap()
            .clone(),
    };
    ev.observe(
        1,
        &call,
        &ToolResult {
            call_id: "b1".into(),
            output: valid_box_receipt(UUID_A),
            is_error: false,
        },
    );
    let out = ev
        .verify(VerifyRequest {
            call_id: "b1".into(),
            object_id: UUID_A.into(),
        })
        .unwrap();
    assert_eq!(out["creation_receipt_verified"], true);
    assert_eq!(out["verified"], false);
    assert_eq!(out["current_geometry_verified"], false);
    assert_eq!(
        out["remaining"],
        json!([
            "fresh_authoritative_geometry_measurement_required",
            "authoritative_content_revision_unavailable"
        ])
    );
    let _ = GeometryClaims::default();
}
