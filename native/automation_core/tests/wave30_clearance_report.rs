//! Wave 30 acceptance & lifecycle tests for bounded multi-object clearance report.
//!
//! Covers:
//! - Concrete acceptance fixture: fixed UUIDs A/B/C with axis-aligned unit boxes
//!   A=[0,1]x[0,1]x[0,1], B=[2,3]x[0,1]x[0,1], C=[4,5]x[0,1]x[0,1],
//!   ordered pairs [(A,B),(A,C),(B,C)] -> distances [1,3,1], threshold=2 ->
//!   violations [true,false,true], incomplete=false, complete=true.
//! - Zero distance denotes contact/overlap, never a fused or airtight solid.
//! - Duplicate/self pairs, >16 pairs, unknown fields, nonfinite/negative thresholds,
//!   missing objects, unsupported meshes, and non-exact shapes refuse by name before
//!   pair evaluation.
//! - Post-admission pair failure yields distance=null, violation=null,
//!   incomplete=true, complete=false (never distance=0 or fabricated violation).
//! - Lifecycle controls: stale revision drift (R1->R2), cancellation, session
//!   replacement, duplicate/replayed call/result, metadata-only refusal, and
//!   real accepted-call FFI route (`narwhal_workflow_json`).

use narwhal_automation::{
    catalog,
    clearance_report::{
        self, DocumentPin, MAX_PAIRS, ObjectAdmission, Pair, PairMeasurement, ReportInput, Request,
    },
    conversation::{Binding, Config, Conversation, Token},
    modeling, narwhal_workflow_json,
    provider::{Provider, ToolCall, ToolResult},
};
use serde_json::{Map, Value, json};

const OUTPUT_CAPACITY: usize = 524_288;

const UUID_A: &str = "00000000-0000-0000-0000-000000000001";
const UUID_B: &str = "00000000-0000-0000-0000-000000000002";
const UUID_C: &str = "00000000-0000-0000-0000-000000000003";

const PIN_R1: &str = "doc-D-encoded-sha256-R1-local-only";
const PIN_R2: &str = "doc-D-encoded-sha256-R2-local-only";

struct FfiClient {
    handle: u64,
    scratch: Vec<u8>,
}

impl FfiClient {
    fn new() -> Self {
        Self {
            handle: 0,
            scratch: vec![0; OUTPUT_CAPACITY],
        }
    }

    fn rpc(&mut self, value: Value) -> Value {
        let raw = serde_json::to_vec(&value).unwrap();
        let size = unsafe {
            narwhal_workflow_json(
                self.handle,
                raw.as_ptr(),
                raw.len(),
                self.scratch.as_mut_ptr(),
                self.scratch.len(),
            )
        };
        assert!(size > 0 && size as usize <= self.scratch.len());
        let parsed: Value = serde_json::from_slice(&self.scratch[..size as usize]).unwrap();
        if parsed["status"] == "created" {
            self.handle = parsed["handle"].as_u64().unwrap();
        }
        parsed
    }
}

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "local-test".into(),
            endpoint: "http://127.0.0.1:1234/v1".into(),
            credential_env: "LM_STUDIO_API_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn abc_pairs() -> Vec<Pair> {
    vec![
        Pair {
            left: UUID_A.into(),
            right: UUID_B.into(),
        },
        Pair {
            left: UUID_A.into(),
            right: UUID_C.into(),
        },
        Pair {
            left: UUID_B.into(),
            right: UUID_C.into(),
        },
    ]
}

fn abc_admissions() -> Vec<ObjectAdmission> {
    [UUID_A, UUID_B, UUID_C]
        .into_iter()
        .map(|id| ObjectAdmission {
            object_id: id.into(),
            exists: true,
            is_mesh: false,
            has_exact_shape: true,
        })
        .collect()
}

fn pin(doc: &str, fp: &str) -> DocumentPin {
    DocumentPin {
        document_session: doc.into(),
        fingerprint: fp.into(),
    }
}

/// Independent closed-form axis-aligned box distance for the acceptance fixture:
/// A origin=[0,0,0] size=[1,1,1] -> [0,1]x[0,1]x[0,1]
/// B origin=[2,0,0] size=[1,1,1] -> [2,3]x[0,1]x[0,1]
/// C origin=[4,0,0] size=[1,1,1] -> [4,5]x[0,1]x[0,1]
/// Literal axis gaps: d(A,B)=1.0, d(A,C)=3.0, d(B,C)=1.0.
fn abc_literal_measurements() -> Vec<PairMeasurement> {
    vec![
        PairMeasurement {
            left: UUID_A.into(),
            right: UUID_B.into(),
            available: true,
            distance: Some(1.0),
            within_tolerance: Some(false),
            code: None,
        },
        PairMeasurement {
            left: UUID_A.into(),
            right: UUID_C.into(),
            available: true,
            distance: Some(3.0),
            within_tolerance: Some(false),
            code: None,
        },
        PairMeasurement {
            left: UUID_B.into(),
            right: UUID_C.into(),
            available: true,
            distance: Some(1.0),
            within_tolerance: Some(false),
            code: None,
        },
    ]
}

#[test]
fn concrete_acceptance_abc_boxes_through_accepted_ffi_route() {
    let mut ffi = FfiClient::new();
    let b = binding("doc-D");
    let created = ffi.rpc(json!({"op": "create", "binding": b}));
    assert_eq!(created["status"], "created");

    let begun = ffi.rpc(json!({
        "op": "begin",
        "binding": b,
        "text": "Check clearance between A, B, and C with threshold 2.",
        "context": null,
        "timeout_ms": 60_000,
        "max_tokens": 2048,
        // aidr: specialist tools are subset-only; negotiate it explicitly.
        "tool_subset": ["narwhal_clearance_report"]
    }));
    assert_eq!(begun["status"], "ready");
    let token = begun["token"].clone();

    // Verify narwhal_clearance_report is advertised in the negotiated tool list.
    let tools = begun["body"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|t| t["function"]["name"] == "narwhal_clearance_report")
    );

    let call_args = json!({
        "pairs": [
            {"left": UUID_A, "right": UUID_B},
            {"left": UUID_A, "right": UUID_C},
            {"left": UUID_B, "right": UUID_C}
        ],
        "threshold": 2.0
    });
    let reply = json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_clearance_1",
                    "type": "function",
                    "function": {
                        "name": "narwhal_clearance_report",
                        "arguments": call_args.to_string()
                    }
                }]
            }
        }]
    });
    let completed = ffi.rpc(json!({
        "op": "complete",
        "token": token,
        "binding": b,
        "raw": reply.to_string(),
        "failure": null
    }));
    assert_eq!(completed["status"], "tool_calls");

    // Resolve accepted call through conversation::resolve_call.
    let resolved = ffi.rpc(json!({
        "op": "resolve_call",
        "token": token,
        "binding": b,
        "call_id": "call_clearance_1"
    }));
    assert_eq!(resolved["kind"], "clearance_report");
    assert_eq!(resolved["arguments"], call_args);

    // Step 1: Admission check before pair evaluation.
    let admitted = ffi.rpc(json!({
        "op": "clearance_report_admit",
        "pairs": abc_pairs(),
        "threshold": 2.0,
        "admissions": abc_admissions()
    }));
    assert_eq!(admitted["status"], "clearance_report_admitted");
    assert_eq!(admitted["object_ids"], json!([UUID_A, UUID_B, UUID_C]));

    // Step 2: Build report from exact box measurements.
    let report = ffi.rpc(json!({
        "op": "clearance_report",
        "pairs": abc_pairs(),
        "threshold": 2.0,
        "units": "mm",
        "admissions": abc_admissions(),
        "measurements": abc_literal_measurements(),
        "before_context": pin("doc-D", PIN_R1),
        "after_context": pin("doc-D", PIN_R1),
        "cancelled": false
    }));

    assert_eq!(report["available"], true);
    assert_eq!(report["complete"], true);
    assert_eq!(report["incomplete"], false);
    assert_eq!(report["threshold"], 2.0);
    assert_eq!(report["units"], "mm");
    assert_eq!(report["distances"], json!([1.0, 3.0, 1.0]));
    assert_eq!(report["violations"], json!([true, false, true]));
    assert_eq!(report["violation_count"], 2);
    assert_eq!(report["unavailable_count"], 0);
    assert_eq!(report["geometry_changed"], false);
    assert_eq!(report["unified_solid_verified"], false);
    assert_eq!(
        report["zero_distance_semantics"],
        "contact_or_overlap_never_fused_or_airtight"
    );

    let pairs = report["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 3);
    assert_eq!(pairs[0]["left"], UUID_A);
    assert_eq!(pairs[0]["right"], UUID_B);
    assert_eq!(pairs[0]["distance"], 1.0);
    assert_eq!(pairs[0]["violation"], true);
    assert_eq!(pairs[1]["left"], UUID_A);
    assert_eq!(pairs[1]["right"], UUID_C);
    assert_eq!(pairs[1]["distance"], 3.0);
    assert_eq!(pairs[1]["violation"], false);
    assert_eq!(pairs[2]["left"], UUID_B);
    assert_eq!(pairs[2]["right"], UUID_C);
    assert_eq!(pairs[2]["distance"], 1.0);
    assert_eq!(pairs[2]["violation"], true);

    // Raw local digest must never enter tool output.
    let serialized = serde_json::to_string(&report).unwrap();
    assert!(!serialized.contains(PIN_R1));

    // Step 3: Submit tool result back to conversation and confirm zero publications.
    let resumed = ffi.rpc(json!({
        "op": "results",
        "token": token,
        "binding": b,
        "results": [{
            "call_id": "call_clearance_1",
            "output": report,
            "is_error": false
        }]
    }));
    assert_eq!(resumed["status"], "tool_results_recorded");

    let state = ffi.rpc(json!({"op": "state"}));
    assert_eq!(state["cad_state"]["approved_creation_receipts"], 0);
    assert_eq!(state["cad_state"]["known_action_results"], 0);
}

#[test]
fn unavailable_pair_after_admission_is_null_and_marks_report_incomplete() {
    let input = ReportInput {
        pairs: abc_pairs(),
        threshold: 2.0,
        units: "mm".into(),
        admissions: abc_admissions(),
        measurements: vec![
            PairMeasurement {
                left: UUID_A.into(),
                right: UUID_B.into(),
                available: true,
                distance: Some(1.0),
                within_tolerance: Some(false),
                code: None,
            },
            PairMeasurement {
                left: UUID_A.into(),
                right: UUID_C.into(),
                available: false,
                distance: None,
                within_tolerance: None,
                code: Some("exact_distance_failed".into()),
            },
            PairMeasurement {
                left: UUID_B.into(),
                right: UUID_C.into(),
                available: true,
                distance: Some(1.0),
                within_tolerance: Some(false),
                code: None,
            },
        ],
        before_context: pin("doc-D", PIN_R1),
        after_context: pin("doc-D", PIN_R1),
        cancelled: false,
    };

    let report = clearance_report::build_report(&input).unwrap();
    assert_eq!(report["available"], true);
    assert_eq!(report["incomplete"], true);
    assert_eq!(report["complete"], false);
    assert_eq!(report["unavailable_count"], 1);
    assert_eq!(report["violation_count"], 2);
    assert_eq!(report["distances"], json!([1.0, null, 1.0]));
    assert_eq!(report["violations"], json!([true, null, true]));

    let failed_row = &report["pairs"][1];
    assert_eq!(failed_row["left"], UUID_A);
    assert_eq!(failed_row["right"], UUID_C);
    assert_eq!(failed_row["available"], false);
    assert!(
        failed_row["distance"].is_null(),
        "unavailable pair must have distance=null, never 0"
    );
    assert!(
        failed_row["violation"].is_null(),
        "unavailable pair must have violation=null, never fabricated violation"
    );
    assert_eq!(failed_row["code"], "exact_distance_failed");
}

#[test]
fn zero_distance_denotes_contact_or_overlap_never_fused_solid() {
    let input = ReportInput {
        pairs: vec![Pair {
            left: UUID_A.into(),
            right: UUID_B.into(),
        }],
        threshold: 2.0,
        units: "mm".into(),
        admissions: vec![
            ObjectAdmission {
                object_id: UUID_A.into(),
                exists: true,
                is_mesh: false,
                has_exact_shape: true,
            },
            ObjectAdmission {
                object_id: UUID_B.into(),
                exists: true,
                is_mesh: false,
                has_exact_shape: true,
            },
        ],
        measurements: vec![PairMeasurement {
            left: UUID_A.into(),
            right: UUID_B.into(),
            available: true,
            distance: Some(0.0),
            within_tolerance: Some(true),
            code: None,
        }],
        before_context: pin("doc-D", PIN_R1),
        after_context: pin("doc-D", PIN_R1),
        cancelled: false,
    };

    let report = clearance_report::build_report(&input).unwrap();
    assert_eq!(report["complete"], true);
    assert_eq!(report["incomplete"], false);
    assert_eq!(report["distances"], json!([0.0]));
    assert_eq!(report["violations"], json!([true]));
    assert_eq!(report["unified_solid_verified"], false);
    assert_eq!(
        report["zero_distance_semantics"],
        "contact_or_overlap_never_fused_or_airtight"
    );

    // Threshold equal to distance (2.0 == 2.0) is not a violation; threshold 0.0 with distance 0.0 is not a violation.
    let mut eq_input = input;
    eq_input.threshold = 0.0;
    let eq_report = clearance_report::build_report(&eq_input).unwrap();
    assert_eq!(eq_report["violations"], json!([false]));
    assert_eq!(eq_report["unified_solid_verified"], false);
}

#[test]
fn refuses_duplicate_self_overflow_mesh_missing_and_nonfinite_by_name() {
    // 1. Duplicate and self pairs via catalog::validate and modeling::validate_mcp.
    for (args, expected) in [
        (
            json!({"pairs": [{"left": UUID_A, "right": UUID_A}], "threshold": 2.0}),
            "self_pair_not_allowed",
        ),
        (
            json!({"pairs": [{"left": UUID_A, "right": UUID_B}, {"left": UUID_A, "right": UUID_B}], "threshold": 2.0}),
            "duplicate_pair_not_allowed",
        ),
        (
            json!({"pairs": [{"left": UUID_A, "right": UUID_B}, {"left": UUID_B, "right": UUID_A}], "threshold": 2.0}),
            "duplicate_pair_not_allowed",
        ),
        (
            json!({"pairs": [], "threshold": 2.0}),
            "empty_clearance_pairs",
        ),
        (
            json!({"pairs": [{"left": UUID_A, "right": UUID_B}], "threshold": -1.0}),
            "invalid_clearance_threshold",
        ),
        (
            json!({"pairs": [{"left": UUID_A, "right": UUID_B}], "threshold": 2.0, "unknown": true}),
            "invalid_clearance_arguments",
        ),
    ] {
        let map: Map<String, Value> = args.as_object().unwrap().clone();
        let call = ToolCall {
            id: "c1".into(),
            name: "narwhal_clearance_report".into(),
            arguments: map.clone(),
        };
        assert_eq!(catalog::validate(&call).unwrap_err(), expected);
        assert_eq!(
            modeling::validate_mcp("narwhal.clearance_report", &map).unwrap_err(),
            expected
        );
    }

    // 2. Nonfinite threshold refuses by name.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let req = Request {
            pairs: vec![Pair {
                left: UUID_A.into(),
                right: UUID_B.into(),
            }],
            threshold: bad,
        };
        assert_eq!(
            clearance_report::validate_request(&req).unwrap_err(),
            "nonfinite_clearance_threshold"
        );
    }

    // 3. Max 16 distinct pairs accepted; 17 refused by name.
    let mut sixteen = Vec::new();
    for i in 2..=17u32 {
        sixteen.push(Pair {
            left: UUID_A.into(),
            right: format!("00000000-0000-0000-0000-{i:012x}"),
        });
    }
    assert_eq!(sixteen.len(), MAX_PAIRS);
    assert!(
        clearance_report::validate_request(&Request {
            pairs: sixteen.clone(),
            threshold: 1.0,
        })
        .is_ok()
    );
    let mut seventeen = sixteen;
    seventeen.push(Pair {
        left: UUID_A.into(),
        right: format!("00000000-0000-0000-0000-{:012x}", 18u32),
    });
    assert_eq!(
        clearance_report::validate_request(&Request {
            pairs: seventeen,
            threshold: 1.0,
        })
        .unwrap_err(),
        "clearance_pair_limit"
    );

    // 4. Missing object refuses before pair evaluation.
    let req = Request {
        pairs: abc_pairs(),
        threshold: 2.0,
    };
    let mut missing = abc_admissions();
    missing[2].exists = false;
    assert_eq!(
        clearance_report::admit_objects(&req, &missing).unwrap_err(),
        "object_not_found"
    );

    // 5. Unsupported mesh refuses before pair evaluation.
    let mut mesh = abc_admissions();
    mesh[1].is_mesh = true;
    mesh[1].has_exact_shape = false;
    assert_eq!(
        clearance_report::admit_objects(&req, &mesh).unwrap_err(),
        "unsupported_mesh"
    );

    // 6. Non-exact shape (not mesh) refuses before pair evaluation.
    let mut no_exact = abc_admissions();
    no_exact[0].has_exact_shape = false;
    assert_eq!(
        clearance_report::admit_objects(&req, &no_exact).unwrap_err(),
        "exact_shape_required"
    );

    // 7. Metadata-only reader catalog refuses narwhal.clearance_report.
    let valid_map: Map<String, Value> = json!({
        "pairs": [{"left": UUID_A, "right": UUID_B}],
        "threshold": 2.0
    })
    .as_object()
    .unwrap()
    .clone();
    assert_eq!(
        catalog::validate_read("narwhal.clearance_report", &valid_map).unwrap_err(),
        "tool_not_allowed"
    );
}

#[test]
fn lifecycle_stale_drift_cancel_session_replace_and_replay_refused() {
    // 1. Context D at fingerprint R1 -> R2 refuses stale (no mixed-context partial success).
    let drift_input = ReportInput {
        pairs: abc_pairs(),
        threshold: 2.0,
        units: "mm".into(),
        admissions: abc_admissions(),
        measurements: abc_literal_measurements(),
        before_context: pin("doc-D", PIN_R1),
        after_context: pin("doc-D", PIN_R2),
        cancelled: false,
    };
    assert_eq!(
        clearance_report::build_report(&drift_input).unwrap_err(),
        "stale_document_context"
    );

    // 2. Document session change refuses stale.
    let session_drift = ReportInput {
        after_context: pin("doc-E", PIN_R1),
        ..drift_input.clone()
    };
    assert_eq!(
        clearance_report::build_report(&session_drift).unwrap_err(),
        "stale_document_context"
    );

    // 3. Cancellation invalidates the entire report.
    let cancelled_input = ReportInput {
        after_context: pin("doc-D", PIN_R1),
        cancelled: true,
        ..drift_input
    };
    assert_eq!(
        clearance_report::build_report(&cancelled_input).unwrap_err(),
        "clearance_report_cancelled"
    );

    // 4. Conversation lifecycle: cancel, session replacement, and duplicate result replay.
    let b = binding("doc-D");
    let mut conv = Conversation::new(1, b.clone()).unwrap();
    let ready = conv
        .begin(
            b.clone(),
            Some("clearance".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok1: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let call_args = json!({"pairs": [{"left": UUID_A, "right": UUID_B}], "threshold": 2.0});
    let reply = json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {
                        "name": "narwhal_clearance_report",
                        "arguments": call_args.to_string()
                    }
                }]
            }
        }]
    });
    assert_eq!(
        conv.complete(tok1.clone(), b.clone(), Some(reply.to_string()), None)["status"],
        "tool_calls"
    );

    // Cancel clears pending tool call; resolve_call and results are refused.
    conv.cancel();
    assert_eq!(
        conv.resolve_call(&tok1, b.clone(), "call_1").unwrap_err(),
        "no_pending_tools"
    );
    let dummy_res = ToolResult {
        call_id: "call_1".into(),
        output: json!({"available": true}),
        is_error: false,
    };
    assert_eq!(
        conv.results(tok1.clone(), b.clone(), vec![dummy_res.clone()])
            .unwrap_err(),
        "no_pending_tools"
    );

    // Session replacement (rebind) advances generation and rejects old token.
    let b2 = binding("doc-D-replaced");
    let reset = conv.rebind(b2.clone()).unwrap();
    assert_eq!(reset["generation"], 3);
    assert_eq!(
        conv.complete(tok1, b2.clone(), Some(reply.to_string()), None)["status"],
        "stale"
    );

    // Replay: submitting the same tool result twice fails with no second effect.
    let ready2 = conv
        .begin(
            b2.clone(),
            Some("clearance again".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    assert_eq!(
        conv.complete(tok2.clone(), b2.clone(), Some(reply.to_string()), None)["status"],
        "tool_calls"
    );
    let report = clearance_report::build_report(&ReportInput {
        pairs: vec![Pair {
            left: UUID_A.into(),
            right: UUID_B.into(),
        }],
        threshold: 2.0,
        units: "mm".into(),
        admissions: abc_admissions(),
        measurements: vec![abc_literal_measurements()[0].clone()],
        before_context: pin("doc-D-replaced", PIN_R1),
        after_context: pin("doc-D-replaced", PIN_R1),
        cancelled: false,
    })
    .unwrap();
    let tr = ToolResult {
        call_id: "call_1".into(),
        output: report,
        is_error: false,
    };
    assert_eq!(
        conv.results(tok2.clone(), b2.clone(), vec![tr.clone()])
            .unwrap()["status"],
        "tool_results_recorded"
    );
    assert_eq!(
        conv.results(tok2, b2, vec![tr]).unwrap_err(),
        "no_pending_tools"
    );
}
