//! Wave 30: Read-only loft input preparation report tests (Issue #647).
//!
//! Independent literal fixtures covering:
//! - owner-specified UUID order preservation ([C, A, B] -> [C, A, B])
//! - three asymmetric sections with reversed middle curve's swapped endpoints
//! - open line A [0,0,0]->[2,0,0] vs reversed B [2,0,3]->[0,0,3] direction evidence
//! - closed curve seam-dependent direction evidence (no guessed canonical orientation)
//! - mixed open/closed sections and unavailable detail flagging
//! - refusals for missing curve, proxy-only shape, non-curve, excessive/few sections,
//!   unknown fields, invalid UUIDs, duplicate UUIDs, and stale document fingerprint
//! - full Conversation + narwhal_workflow_json FFI lifecycle controls:
//!   R1->R2 stale reuse refusal, session replacement, cancellation, replay rejection,
//!   metadata-only refusal, zero draft/approval/publication/undo side effects,
//!   and non-disclosure of the raw local digest.

use narwhal_automation::catalog;
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::loft_input_report::{
    self, CurveSample, SectionObservation, build_report, validate_args,
};
use narwhal_automation::modeling::{self, Context as ModelingContext};
use narwhal_automation::narwhal_workflow_json;
use narwhal_automation::provider::{Provider, ToolCall};
use serde_json::{Map, Value, json};

const UUID_A: &str = "00000000-0000-0000-0000-00000000000a";
const UUID_B: &str = "00000000-0000-0000-0000-00000000000b";
const UUID_C: &str = "00000000-0000-0000-0000-00000000000c";
const DOC_D: &str = "0000000000000000000000000000000d";
const DOC_E: &str = "0000000000000000000000000000000e";
const FP_R1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const FP_R2: &str = "2222222222222222222222222222222222222222222222222222222222222222";

fn ctx(doc: &str, fp: &str, undo_serial: u64) -> ModelingContext {
    ModelingContext {
        document_session: doc.into(),
        fingerprint: fp.into(),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: undo_serial,
    }
}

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

fn raw_tool_reply(id: &str, name: &str, args: &Value) -> String {
    serde_json::to_string(&json!({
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
    .unwrap()
}

fn open_line_samples(start: [f64; 3], end: [f64; 3], count: usize) -> Vec<CurveSample> {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let dz = end[2] - start[2];
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    let tan = if len > 0.0 {
        [dx / len, dy / len, dz / len]
    } else {
        [0.0, 0.0, 0.0]
    };
    (0..count)
        .map(|i| {
            let f = i as f64 / (count - 1) as f64;
            CurveSample {
                fraction: f,
                point: [start[0] + dx * f, start[1] + dy * f, start[2] + dz * f],
                tangent: tan,
            }
        })
        .collect()
}

fn open_line_obs(id: &str, start: [f64; 3], end: [f64; 3], count: usize) -> SectionObservation {
    SectionObservation {
        object_id: id.into(),
        found: true,
        proxy_only: false,
        geometry_type: Some("LineCurve".into()),
        is_curve: true,
        valid: true,
        closed: Some(false),
        planar: Some(true),
        degree: Some(1),
        control_point_count: Some(2),
        detail_unavailable: false,
        detail_unavailable_reason: None,
        samples: open_line_samples(start, end, count),
    }
}

fn closed_circle_obs(
    id: &str,
    center_z: f64,
    radius_x: f64,
    radius_y: f64,
    ccw: bool,
    count: usize,
) -> SectionObservation {
    let sign = if ccw { 1.0 } else { -1.0 };
    let samples = (0..count)
        .map(|i| {
            let f = i as f64 / (count - 1) as f64;
            let theta = sign * std::f64::consts::TAU * f;
            let px = radius_x * theta.cos();
            let py = radius_y * theta.sin();
            let tx = -sign * radius_x * theta.sin();
            let ty = sign * radius_y * theta.cos();
            let tlen = (tx * tx + ty * ty).sqrt();
            CurveSample {
                fraction: f,
                point: [px, py, center_z],
                tangent: [tx / tlen, ty / tlen, 0.0],
            }
        })
        .collect();
    SectionObservation {
        object_id: id.into(),
        found: true,
        proxy_only: false,
        geometry_type: Some("NurbsCurve".into()),
        is_curve: true,
        valid: true,
        closed: Some(true),
        planar: Some(true),
        degree: Some(2),
        control_point_count: Some(9),
        detail_unavailable: false,
        detail_unavailable_reason: None,
        samples,
    }
}

fn ffi_exchange(handle: u64, payload: &Value) -> Value {
    let raw = serde_json::to_vec(payload).unwrap();
    let mut out = vec![0u8; 524_288];
    let written = unsafe {
        narwhal_workflow_json(handle, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
    };
    assert!(written > 0, "FFI call failed with code {written}");
    serde_json::from_slice(&out[..written as usize]).unwrap()
}

#[test]
fn preserves_owner_uuid_order_c_a_b_and_reports_reversed_middle_endpoints() {
    let c1 = ctx(DOC_D, FP_R1, 10);
    // Asymmetric owner-specified order [C, A, B]:
    // C: [0, 0, 0] -> [3, 1, 0]
    // A (middle, reversed): [2, 0, 3] -> [0, 0, 3]
    // B: [0, 0, 6] -> [4, -1, 6]
    let sections = vec![UUID_C.to_owned(), UUID_A.to_owned(), UUID_B.to_owned()];
    let obs = vec![
        open_line_obs(UUID_C, [0.0, 0.0, 0.0], [3.0, 1.0, 0.0], 8),
        open_line_obs(UUID_A, [2.0, 0.0, 3.0], [0.0, 0.0, 3.0], 8),
        open_line_obs(UUID_B, [0.0, 0.0, 6.0], [4.0, -1.0, 6.0], 8),
    ];

    let pinned = build_report(&sections, 8, &c1, &c1, &obs).unwrap();
    let r = &pinned.report;

    // Owner-specified order [C, A, B] MUST be preserved verbatim (never sorted to [A, B, C]).
    assert_eq!(r["section_order"], json!([UUID_C, UUID_A, UUID_B]));
    assert_eq!(r["section_count"], 3);
    assert_eq!(r["sections"][0]["object_id"], UUID_C);
    assert_eq!(r["sections"][1]["object_id"], UUID_A);
    assert_eq!(r["sections"][2]["object_id"], UUID_B);

    // Reversed middle curve A reports its actual swapped endpoints without auto-reversing.
    assert_eq!(r["sections"][1]["start_point"], json!([2.0, 0.0, 3.0]));
    assert_eq!(r["sections"][1]["end_point"], json!([0.0, 0.0, 3.0]));
    assert_eq!(r["sections"][1]["closed"], false);
    assert_eq!(r["sections"][1]["degree"], 1);

    // Both adjacent pairs (C->A and A->B) flag opposing direction evidence.
    assert_eq!(r["has_opposing_direction_evidence"], true);
    assert_eq!(
        r["adjacent_pairs"][0]["alignment_evidence"],
        "opposing_direction_evidence"
    );
    assert_eq!(
        r["adjacent_pairs"][1]["alignment_evidence"],
        "opposing_direction_evidence"
    );

    // Strict non-mutation / non-approval / non-digest-disclosure invariants.
    assert_eq!(r["read_only"], true);
    assert_eq!(r["geometry_changed"], false);
    assert_eq!(r["auto_reversed"], false);
    assert_eq!(r["reordered"], false);
    assert_eq!(r["seams_moved"], false);
    assert_eq!(r["loft_attempted"], false);
    assert_eq!(r["loft_succeeded"], false);
    assert_eq!(r["draft_modified"], false);
    assert_eq!(r["loft_options_approved"], false);
    assert_eq!(r["document_context_pinned"], true);
    assert_eq!(r["raw_digest_disclosed"], false);
    assert!(!r.to_string().contains(FP_R1));
}

#[test]
fn open_line_a_and_reversed_b_literal_control_flags_direction_evidence() {
    // Independent literal from issue #647:
    // Open line A endpoints [0,0,0] and [2,0,0], reversed B endpoints [2,0,3] and [0,0,3].
    let c1 = ctx(DOC_D, FP_R1, 1);
    let sections = vec![UUID_A.to_owned(), UUID_B.to_owned()];
    let obs = vec![
        open_line_obs(UUID_A, [0.0, 0.0, 0.0], [2.0, 0.0, 0.0], 16),
        open_line_obs(UUID_B, [2.0, 0.0, 3.0], [0.0, 0.0, 3.0], 16),
    ];

    let pinned = build_report(&sections, 16, &c1, &c1, &obs).unwrap();
    let r = &pinned.report;
    let pair = &r["adjacent_pairs"][0];

    assert_eq!(r["sections"][0]["start_point"], json!([0.0, 0.0, 0.0]));
    assert_eq!(r["sections"][0]["end_point"], json!([2.0, 0.0, 0.0]));
    assert_eq!(r["sections"][1]["start_point"], json!([2.0, 0.0, 3.0]));
    assert_eq!(r["sections"][1]["end_point"], json!([0.0, 0.0, 3.0]));
    assert!((pair["chord_dot"].as_f64().unwrap() - (-1.0)).abs() < 1e-12);
    assert!((pair["sample_tangent_alignment"].as_f64().unwrap() - (-1.0)).abs() < 1e-12);
    // Direct endpoint distance: 2 * sqrt(2^2 + 3^2) = 2 * sqrt(13) ~= 7.211102550927978
    // Swapped endpoint distance: 3.0 + 3.0 = 6.0
    assert!(
        (pair["direct_endpoint_distance"].as_f64().unwrap() - 2.0 * 13.0_f64.sqrt()).abs() < 1e-12
    );
    assert!((pair["swapped_endpoint_distance"].as_f64().unwrap() - 6.0).abs() < 1e-12);
    assert_eq!(pair["alignment_evidence"], "opposing_direction_evidence");
    assert_eq!(r["has_opposing_direction_evidence"], true);
    assert_eq!(r["auto_reversed"], false);

    // Reusing the direction report after any local geometry change (R1 -> R2) refuses stale.
    assert_eq!(pinned.verify_fresh(&c1), Ok(()));
    let c2 = ctx(DOC_D, FP_R2, 2);
    assert_eq!(pinned.verify_fresh(&c2), Err("loft_input_report_stale"));
}

#[test]
fn closed_curves_report_seam_dependent_evidence_not_guessed_canonical_orientation() {
    let c1 = ctx(DOC_D, FP_R1, 1);
    let sections = vec![UUID_A.to_owned(), UUID_B.to_owned()];
    let obs = vec![
        closed_circle_obs(UUID_A, 0.0, 2.0, 1.5, true, 16),
        closed_circle_obs(UUID_B, 4.0, 1.8, 1.2, false, 16),
    ];

    let pinned = build_report(&sections, 16, &c1, &c1, &obs).unwrap();
    let r = &pinned.report;

    for idx in 0..2 {
        assert_eq!(r["sections"][idx]["closed"], true);
        let ev = &r["sections"][idx]["orientation_evidence"];
        assert_eq!(ev["basis"], "seam_dependent_sampled_tangent");
        assert_eq!(ev["seam_dependent"], true);
        assert_eq!(ev["canonical_orientation_guessed"], false);
    }
    assert_eq!(r["adjacent_pairs"][0]["seam_dependent"], true);
    assert_eq!(
        r["adjacent_pairs"][0]["canonical_orientation_guessed"],
        false
    );
    assert_eq!(
        r["adjacent_pairs"][0]["alignment_evidence"],
        "seam_dependent_opposing_evidence"
    );
    assert!(
        r["flags"]
            .as_array()
            .unwrap()
            .contains(&json!("closed_section_seam_dependent"))
    );
    assert_eq!(r["seams_moved"], false);
}

#[test]
fn flags_mixed_open_closed_sections_and_unavailable_detail() {
    let c1 = ctx(DOC_D, FP_R1, 1);
    let sections = vec![UUID_A.to_owned(), UUID_B.to_owned()];
    let mut open_obs = open_line_obs(UUID_A, [0.0, 0.0, 0.0], [2.0, 0.0, 0.0], 8);
    open_obs.detail_unavailable = true;
    open_obs.detail_unavailable_reason = Some("curve_detail_limit".into());
    open_obs.planar = None;
    let closed_obs = closed_circle_obs(UUID_B, 3.0, 2.0, 2.0, true, 8);

    let pinned = build_report(&sections, 8, &c1, &c1, &[open_obs, closed_obs]).unwrap();
    let r = &pinned.report;

    assert_eq!(r["mixed_open_closed"], true);
    assert_eq!(
        r["adjacent_pairs"][0]["alignment_evidence"],
        "mixed_open_closed_incomparable"
    );
    assert_eq!(r["has_unavailable_detail"], true);
    assert_eq!(r["unavailable_detail_sections"], json!([UUID_A]));
    assert_eq!(r["sections"][0]["detail_unavailable"], true);
    assert!(
        r["sections"][0]["detail_unavailable_reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("curve_detail_limit"))
    );
    let flags = r["flags"].as_array().unwrap();
    assert!(flags.contains(&json!("mixed_open_closed_sections")));
    assert!(flags.contains(&json!("unavailable_curve_detail")));
}

#[test]
fn refuses_missing_proxy_non_curve_stale_and_invalid_arguments() {
    // Argument validation: <2, >16, duplicate, invalid UUID, unknown field, bad sample_count.
    let too_many: Vec<String> = (1..=17)
        .map(|i| format!("00000000-0000-0000-0000-{i:012x}"))
        .collect();
    for bad in [
        json!({"sections": []}),
        json!({"sections": [UUID_A]}),
        json!({"sections": too_many}),
        json!({"sections": [UUID_A, UUID_A]}),
        json!({"sections": [UUID_A, UUID_A.to_ascii_uppercase()]}),
        json!({"sections": [UUID_A, "not-a-uuid"]}),
        json!({"sections": [UUID_A, UUID_B], "auto_reverse": true}),
        json!({"sections": [UUID_A, UUID_B], "sample_count": 7}),
        json!({"sections": [UUID_A, UUID_B], "sample_count": 65}),
        json!({"sections": [UUID_A, UUID_B], "sample_count": true}),
    ] {
        let map: Map<String, Value> = serde_json::from_value(bad.clone()).unwrap();
        assert_eq!(
            validate_args(&map),
            Err("invalid_loft_input_report_arguments"),
            "{bad}"
        );
        assert_eq!(
            modeling::validate_mcp("narwhal.loft_input_report", &map),
            Err("invalid_loft_input_report_arguments"),
            "{bad}"
        );
    }

    // Metadata-only read validator MUST refuse modeling inspection tool.
    let valid_map: Map<String, Value> =
        serde_json::from_value(json!({"sections": [UUID_A, UUID_B]})).unwrap();
    assert_eq!(
        catalog::validate_read("narwhal.loft_input_report", &valid_map),
        Err("tool_not_allowed")
    );
    assert_eq!(
        modeling::validate_mcp("narwhal.loft_input_report", &valid_map),
        Ok(())
    );
    assert_eq!(
        catalog::validate(&ToolCall {
            id: "c1".into(),
            name: "narwhal_loft_input_report".into(),
            arguments: valid_map,
        }),
        Ok(())
    );

    let c1 = ctx(DOC_D, FP_R1, 1);
    let c2 = ctx(DOC_D, FP_R2, 2);
    let sections = vec![UUID_A.to_owned(), UUID_B.to_owned()];
    let good_a = open_line_obs(UUID_A, [0.0, 0.0, 0.0], [2.0, 0.0, 0.0], 8);
    let good_b = open_line_obs(UUID_B, [0.0, 0.0, 3.0], [2.0, 0.0, 3.0], 8);

    // Stale context between before and after read.
    assert_eq!(
        build_report(&sections, 8, &c1, &c2, &[good_a.clone(), good_b.clone()]).unwrap_err(),
        "loft_input_report_context_stale"
    );

    // Missing curve.
    let missing_b = SectionObservation {
        object_id: UUID_B.into(),
        found: false,
        ..good_b.clone()
    };
    assert_eq!(
        build_report(&sections, 8, &c1, &c1, &[good_a.clone(), missing_b]).unwrap_err(),
        "curve_not_found"
    );

    // Proxy-only shape (e.g. display Mesh).
    let proxy_b = SectionObservation {
        object_id: UUID_B.into(),
        found: true,
        proxy_only: true,
        geometry_type: Some("Mesh".into()),
        is_curve: false,
        valid: true,
        ..good_b.clone()
    };
    assert_eq!(
        build_report(&sections, 8, &c1, &c1, &[good_a.clone(), proxy_b]).unwrap_err(),
        "proxy_only_shape_refused"
    );

    // Non-curve shape (e.g. Brep solid).
    let brep_b = SectionObservation {
        object_id: UUID_B.into(),
        found: true,
        proxy_only: false,
        geometry_type: Some("Brep".into()),
        is_curve: false,
        valid: true,
        ..good_b.clone()
    };
    assert_eq!(
        build_report(&sections, 8, &c1, &c1, &[good_a, brep_b]).unwrap_err(),
        "exact_curve_required"
    );
}

#[test]
fn conversation_and_ffi_lifecycle_controls_enforce_staleness_cancel_rebind_and_no_side_effects() {
    let b_d = binding(DOC_D);
    let mut conv = Conversation::new(1, b_d.clone()).unwrap();
    let ready = conv
        .begin(
            b_d.clone(),
            Some("Check loft section order and direction before staging.".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();

    let call_args = json!({"sections": [UUID_C, UUID_A, UUID_B], "sample_count": 8});
    let outcome = conv.complete(
        tok.clone(),
        b_d.clone(),
        Some(raw_tool_reply(
            "loft_rep_1",
            "narwhal_loft_input_report",
            &call_args,
        )),
        None,
    );
    assert_eq!(outcome["status"], "tool_calls");

    let resolved = conv.resolve_call(&tok, b_d.clone(), "loft_rep_1").unwrap();
    assert_eq!(resolved["kind"], "loft_input_report");
    assert_eq!(
        resolved["arguments"]["sections"],
        json!([UUID_C, UUID_A, UUID_B])
    );

    let c1 = ctx(DOC_D, FP_R1, 5);
    let c2 = ctx(DOC_D, FP_R2, 6);
    let obs = vec![
        open_line_obs(UUID_C, [0.0, 0.0, 0.0], [2.0, 0.0, 0.0], 8),
        open_line_obs(UUID_A, [2.0, 0.0, 3.0], [0.0, 0.0, 3.0], 8),
        open_line_obs(UUID_B, [0.0, 0.0, 6.0], [2.0, 0.0, 6.0], 8),
    ];

    let report = conv
        .build_loft_input_report(&tok, b_d.clone(), "loft_rep_1", &c1, &c1, &obs)
        .unwrap();
    let report_id = report["report_id"].as_str().unwrap().to_owned();
    assert_eq!(report["section_order"], json!([UUID_C, UUID_A, UUID_B]));
    assert_eq!(report["draft_modified"], false);
    assert_eq!(report["loft_options_approved"], false);

    // Freshness passes at R1, refuses stale at R2.
    assert!(
        conv.verify_loft_input_report_freshness(&report_id, &c1)
            .is_ok()
    );
    assert_eq!(
        conv.verify_loft_input_report_freshness(&report_id, &c2),
        Err("loft_input_report_stale")
    );

    // Cancel clears pins and refuses subsequent resolve_call / report building.
    conv.cancel();
    assert_eq!(
        conv.verify_loft_input_report_freshness(&report_id, &c1),
        Err("loft_input_report_stale")
    );
    assert!(
        conv.build_loft_input_report(&tok, b_d.clone(), "loft_rep_1", &c1, &c1, &obs)
            .is_err()
    );

    // Rebind (session replacement) invalidates old tokens and rejects old completions.
    let b_e = binding(DOC_E);
    conv.rebind(b_e.clone()).unwrap();
    assert!(conv.resolve_call(&tok, b_d, "loft_rep_1").is_err());

    // Duplicate/replayed call_id is refused.
    let ready2 = conv
        .begin(
            b_e.clone(),
            Some("Check loft sections again.".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    let first = conv.complete(
        tok2.clone(),
        b_e.clone(),
        Some(raw_tool_reply(
            "dup_call",
            "narwhal_loft_input_report",
            &call_args,
        )),
        None,
    );
    assert_eq!(first["status"], "tool_calls");
    let dup = conv.complete(
        tok2,
        b_e,
        Some(raw_tool_reply(
            "dup_call",
            "narwhal_loft_input_report",
            &call_args,
        )),
        None,
    );
    assert_ne!(dup["status"], "tool_calls");

    // End-to-end FFI dispatch through narwhal_workflow_json.
    let created = ffi_exchange(0, &json!({"op": "create", "binding": binding(DOC_D)}));
    let handle = created["handle"].as_u64().unwrap();
    let ffi_report = ffi_exchange(
        handle,
        &json!({
            "op": "loft_input_report",
            "sections": [UUID_C, UUID_A, UUID_B],
            "sample_count": 8,
            "before": c1,
            "after": c1,
            "observations": obs,
        }),
    );
    assert_eq!(ffi_report["section_order"], json!([UUID_C, UUID_A, UUID_B]));
    assert!(!ffi_report.to_string().contains(FP_R1));
    let ffi_report_id = ffi_report["report_id"].as_str().unwrap();

    let fresh_ok = ffi_exchange(
        handle,
        &json!({
            "op": "verify_loft_input_report_freshness",
            "report_id": ffi_report_id,
            "current": c1,
        }),
    );
    assert_eq!(fresh_ok["fresh"], true);

    let stale_err = ffi_exchange(
        handle,
        &json!({
            "op": "verify_loft_input_report_freshness",
            "report_id": ffi_report_id,
            "current": c2,
        }),
    );
    assert_eq!(stale_err["code"], "loft_input_report_stale");

    let closed = ffi_exchange(handle, &json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
}

#[test]
fn schema_exposes_bounded_2_to_16_sections_and_strict_additional_properties() {
    let s = loft_input_report::schema();
    assert_eq!(s["additionalProperties"], false);
    assert_eq!(s["required"], json!(["sections"]));
    assert_eq!(s["properties"]["sections"]["minItems"], 2);
    assert_eq!(s["properties"]["sections"]["maxItems"], 16);
    assert_eq!(s["properties"]["sections"]["uniqueItems"], true);
    assert_eq!(s["properties"]["sample_count"]["minimum"], 8);
    assert_eq!(s["properties"]["sample_count"]["maximum"], 64);
    assert_eq!(modeling::mcp_schema("narwhal.loft_input_report"), s);
}

#[test]
fn max_16_sections_report_fits_conversation_result_budget() {
    let b_d = binding(DOC_D);
    let mut conv = Conversation::new(1, b_d.clone()).unwrap();
    let ready = conv
        .begin(
            b_d.clone(),
            Some("Inspect 16 loft sections.".into()),
            Value::Null,
            30_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();

    let sections: Vec<String> = (1..=16)
        .map(|i| format!("00000000-0000-0000-0000-{i:012x}"))
        .collect();
    let call_args = json!({"sections": sections, "sample_count": 64});
    let outcome = conv.complete(
        tok.clone(),
        b_d.clone(),
        Some(raw_tool_reply(
            "loft_16",
            "narwhal_loft_input_report",
            &call_args,
        )),
        None,
    );
    assert_eq!(outcome["status"], "tool_calls");

    let c1 = ctx(DOC_D, FP_R1, 1);
    let obs: Vec<SectionObservation> = sections
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let z = i as f64 * 1.333333333333;
            closed_circle_obs(id, z, 2.123456789, 1.987654321, i % 2 == 0, 64)
        })
        .collect();

    let report = conv
        .build_loft_input_report(&tok, b_d.clone(), "loft_16", &c1, &c1, &obs)
        .unwrap();
    let encoded_len = serde_json::to_vec(&report).unwrap().len();
    assert!(
        encoded_len < 16_384,
        "16-section report exceeded 16,384-byte result budget: {encoded_len} bytes"
    );

    let recorded = conv.results(
        tok,
        b_d,
        vec![narwhal_automation::provider::ToolResult {
            call_id: "loft_16".into(),
            is_error: false,
            output: report,
        }],
    );
    assert!(
        recorded.is_ok(),
        "Conversation::results must accept 16-section loft report within result budget: {recorded:?}"
    );
}
