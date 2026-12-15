//! Integration tests for Issue #654: bounded object-context pinned read sessions
//! with explicit partial coverage, document-equality before/after guards, and
//! terminal stale-pin refusal.

use narwhal_automation::{actions, catalog, modeling, narwhal_workflow_json, pinned_reads};
use serde_json::{Map, Value, json};

const OUTPUT_CAPACITY: usize = 524_288;
const ID_A: &str = "11111111-1111-1111-1111-111111111111";
const ID_B: &str = "22222222-2222-2222-2222-222222222222";
const ID_C: &str = "33333333-3333-3333-3333-333333333333";
const ID_D: &str = "44444444-4444-4444-4444-444444444444";

fn fp_r1() -> String {
    "a1b2c3d4".repeat(8)
}

fn fp_r2() -> String {
    "f0e1d2c3".repeat(8)
}

fn binding(doc: &str, allow_reads: bool) -> Value {
    json!({
        "config": {
            "provider_id": "openai_compatible",
            "model": "fixture-model",
            "endpoint": "http://localhost/v1",
            "credential_env": "TEST_KEY",
            "allow_insecure_remote": false,
            "include_selection": true
        },
        "document_context": doc,
        "allow_reads": allow_reads
    })
}

fn doc_context(doc: &str, fingerprint: &str, undo_top_serial: u64) -> Value {
    json!({
        "document_session": doc,
        "fingerprint": fingerprint,
        "units": "Millimeters",
        "tolerance": 0.001,
        "command_idle": true,
        "undo_ready": true,
        "layer_available": true,
        "undo_top_serial": undo_top_serial
    })
}

fn rpc(handle: u64, value: Value) -> Value {
    let raw = serde_json::to_vec(&value).unwrap();
    let mut output = vec![0u8; OUTPUT_CAPACITY];
    let size = unsafe {
        narwhal_workflow_json(
            handle,
            raw.as_ptr(),
            raw.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(
        size > 0 && (size as usize) <= output.len(),
        "FFI call failed: size={size}"
    );
    serde_json::from_slice(&output[..size as usize]).unwrap()
}

fn create_session(doc: &str, allow_reads: bool) -> u64 {
    let created = rpc(
        0,
        json!({"op": "create", "binding": binding(doc, allow_reads)}),
    );
    assert_eq!(created["status"], "created");
    created["handle"].as_u64().unwrap()
}

fn close_session(handle: u64) {
    let closed = rpc(handle, json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
}

fn summary_row(id: &str, name: &str) -> Value {
    json!({
        "object_id": id,
        "available": true,
        "object_summary": {
            "object_id": id,
            "name": name,
            "layer_index": 0,
            "storage_type": "NurbsCurve",
            "representation_declared": "nurbs_exact",
            "master_present": false,
            "geometry_source": "document_geometry",
            "integrity": "not_audited"
        }
    })
}

fn inspect_row(id: &str, name: &str, degree: u64) -> Value {
    json!({
        "object_id": id,
        "available": true,
        "object_summary": {
            "object_id": id,
            "name": name,
            "storage_type": "NurbsCurve"
        },
        "inspect": {
            "object_id": id,
            "name": name,
            "valid": true,
            "type": "NurbsCurve",
            "degree": degree,
            "closed": false,
            "planar": true
        }
    })
}

#[test]
fn literal_three_object_pagination_complete_and_fingerprint_hidden() {
    let doc = "doc-pinned-literal-1";
    let r1 = fp_r1();
    let b = binding(doc, true);
    let c1 = doc_context(doc, &r1, 5);
    let h = create_session(doc, true);

    let plan1 = rpc(
        h,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B, ID_C],
            "read_kinds": ["object_summary", "inspect"],
            "page_limit": 2,
            "context": c1
        }),
    );
    assert_eq!(plan1["status"], "chunk_plan");
    assert_eq!(plan1["requested_ids"], json!([ID_A, ID_B]));
    assert_eq!(plan1["cursor"], 0);
    assert_eq!(plan1["total"], 3);
    let pin_id = plan1["pin_id"].as_str().unwrap().to_owned();
    assert!(pinned_reads::valid_pin_id(&pin_id));
    assert!(!pin_id.contains(&r1));

    let page1 = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [inspect_row(ID_A, "CurveA", 3), inspect_row(ID_B, "CurveB", 2)],
            "context": c1
        }),
    );
    assert_eq!(page1["status"], "ok");
    assert_eq!(page1["pin_id"], pin_id);
    assert_eq!(page1["page_object_ids"], json!([ID_A, ID_B]));
    assert_eq!(page1["covered"], 2);
    assert_eq!(page1["total"], 3);
    assert_eq!(page1["complete"], false);
    assert_eq!(page1["coverage_status"], "partial");
    assert_eq!(page1["next_cursor"], 2);
    assert_eq!(page1["missing_object_ids"], json!([]));
    assert_eq!(page1["geometry_changed"], false);
    assert_eq!(page1["undo_performed"], false);
    assert!(!page1.to_string().contains(&r1));

    let plan2 = rpc(
        h,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_id,
            "cursor": 2,
            "context": c1
        }),
    );
    assert_eq!(plan2["status"], "chunk_plan");
    assert_eq!(plan2["requested_ids"], json!([ID_C]));

    let page2 = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [inspect_row(ID_C, "CurveC", 5)],
            "context": c1
        }),
    );
    assert_eq!(page2["status"], "ok");
    assert_eq!(page2["page_object_ids"], json!([ID_C]));
    assert_eq!(page2["covered"], 3);
    assert_eq!(page2["total"], 3);
    assert_eq!(page2["complete"], true);
    assert_eq!(page2["coverage_status"], "complete");
    assert_eq!(page2["next_cursor"], Value::Null);
    assert_eq!(page2["missing_object_ids"], json!([]));
    assert!(!page2.to_string().contains(&r1));

    // Completed pin refuses further pages cleanly.
    let extra = rpc(
        h,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_id,
            "cursor": 3,
            "context": c1
        }),
    );
    assert_eq!(extra["status"], "failed");
    assert_eq!(extra["code"], "pin_complete");

    // Diagnostics never leak the raw document fingerprint.
    let diag = rpc(h, json!({"op": "diagnostics"}));
    assert!(!diag.to_string().contains(&r1));

    close_session(h);
}

#[test]
fn missing_requested_row_b_is_never_marked_covered_or_complete() {
    let doc = "doc-pinned-missing-b";
    let r1 = fp_r1();
    let b = binding(doc, true);
    let c1 = doc_context(doc, &r1, 2);
    let h = create_session(doc, true);

    let plan1 = rpc(
        h,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B, ID_C],
            "read_kinds": ["object_summary"],
            "page_limit": 2,
            "context": c1
        }),
    );
    let pin_id = plan1["pin_id"].as_str().unwrap().to_owned();

    // Host drops B from page 1 response.
    let page1 = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [summary_row(ID_A, "CurveA")],
            "context": c1
        }),
    );
    assert_eq!(page1["status"], "ok");
    assert_eq!(page1["page_object_ids"], json!([ID_A]));
    assert_eq!(page1["page_missing_object_ids"], json!([ID_B]));
    assert_eq!(page1["missing_object_ids"], json!([ID_B]));
    assert_eq!(page1["covered"], 1);
    assert_eq!(page1["total"], 3);
    assert_eq!(page1["complete"], false);
    assert_eq!(page1["coverage_status"], "partial");
    assert_eq!(page1["next_cursor"], 2);

    // Page 2 delivers C, but overall session MUST remain incomplete because B was missing.
    let plan2 = rpc(
        h,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_id,
            "cursor": 2,
            "context": c1
        }),
    );
    assert_eq!(plan2["requested_ids"], json!([ID_C]));
    let page2 = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [summary_row(ID_C, "CurveC")],
            "context": c1
        }),
    );
    assert_eq!(page2["status"], "ok");
    assert_eq!(page2["page_object_ids"], json!([ID_C]));
    assert_eq!(page2["missing_object_ids"], json!([ID_B]));
    assert_eq!(page2["covered"], 2);
    assert_eq!(page2["total"], 3);
    assert_eq!(page2["complete"], false);
    assert_eq!(page2["coverage_status"], "incomplete");
    assert_eq!(page2["next_cursor"], Value::Null);

    close_session(h);
}

#[test]
fn edit_between_pages_forces_terminal_stale_pin_and_undo_cannot_resurrect() {
    let doc = "doc-pinned-stale";
    let r1 = fp_r1();
    let r2 = fp_r2();
    let b = binding(doc, true);
    let c_r1 = doc_context(doc, &r1, 10);
    let c_r2 = doc_context(doc, &r2, 11);
    let h = create_session(doc, true);

    let plan1 = rpc(
        h,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B, ID_C],
            "read_kinds": ["object_summary"],
            "page_limit": 2,
            "context": c_r1
        }),
    );
    let pin_id = plan1["pin_id"].as_str().unwrap().to_owned();
    let page1 = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [summary_row(ID_A, "A"), summary_row(ID_B, "B")],
            "context": c_r1
        }),
    );
    assert_eq!(page1["covered"], 2);
    assert_eq!(page1["next_cursor"], 2);

    // Edit C between pages -> fingerprint changes R1 -> R2 -> stale_pin.
    let stale = rpc(
        h,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_id,
            "cursor": 2,
            "context": c_r2
        }),
    );
    assert_eq!(stale["status"], "failed");
    assert_eq!(stale["code"], "stale_pin");
    assert_eq!(stale["diagnostic"]["category"], "stale_context");
    assert_eq!(stale["diagnostic"]["automatic_retry"], false);

    // Undo restores identical bytes (fingerprint returns to R1).
    // Closed stale pin MUST NOT resurrect.
    let after_undo = rpc(
        h,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_id,
            "cursor": 2,
            "context": c_r1
        }),
    );
    assert_eq!(after_undo["status"], "failed");
    assert_eq!(after_undo["code"], "stale_pin");

    close_session(h);
}

#[test]
fn mid_chunk_document_mutation_refuses_mixed_page_with_stale_pin() {
    let doc = "doc-pinned-mid-chunk";
    let r1 = fp_r1();
    let r2 = fp_r2();
    let b = binding(doc, true);
    let c_r1 = doc_context(doc, &r1, 1);
    let c_r2 = doc_context(doc, &r2, 2);
    let h = create_session(doc, true);

    let plan1 = rpc(
        h,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B],
            "read_kinds": ["object_summary"],
            "page_limit": 2,
            "context": c_r1
        }),
    );
    let pin_id = plan1["pin_id"].as_str().unwrap().to_owned();

    // Document changes before post-chunk equality check -> stale_pin, no mixed rows returned.
    let failed = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [summary_row(ID_A, "A"), summary_row(ID_B, "B")],
            "context": c_r2
        }),
    );
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["code"], "stale_pin");
    assert!(failed.get("items").is_none());

    // Subsequent attempt after restoring R1 still fails with stale_pin.
    let retry = rpc(
        h,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_id,
            "cursor": 0,
            "context": c_r1
        }),
    );
    assert_eq!(retry["status"], "failed");
    assert_eq!(retry["code"], "stale_pin");

    close_session(h);
}

#[test]
fn close_cancel_reset_and_foreign_session_isolation() {
    let doc = "doc-pinned-isolation";
    let r1 = fp_r1();
    let b = binding(doc, true);
    let c1 = doc_context(doc, &r1, 3);
    let h1 = create_session(doc, true);
    let h2 = create_session(doc, true);

    // 1. Foreign session cannot read or close h1's pin.
    let plan = rpc(
        h1,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B, ID_C],
            "read_kinds": ["object_summary"],
            "page_limit": 2,
            "context": c1
        }),
    );
    let pin_id = plan["pin_id"].as_str().unwrap().to_owned();
    let page1 = rpc(
        h1,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [summary_row(ID_A, "A"), summary_row(ID_B, "B")],
            "context": c1
        }),
    );
    assert_eq!(page1["next_cursor"], 2);

    let foreign_read = rpc(
        h2,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_id,
            "cursor": 2,
            "context": c1
        }),
    );
    assert_eq!(foreign_read["status"], "failed");
    assert_eq!(foreign_read["code"], "unknown_pin");

    let foreign_close = rpc(
        h2,
        json!({
            "op": "close_pinned_read",
            "binding": b,
            "pin_id": pin_id
        }),
    );
    assert_eq!(foreign_close["status"], "failed");
    assert_eq!(foreign_close["code"], "unknown_pin");

    // 2. Explicit close releases pin on owner session.
    let closed = rpc(
        h1,
        json!({
            "op": "close_pinned_read",
            "binding": b,
            "pin_id": pin_id
        }),
    );
    assert_eq!(closed["status"], "closed");
    assert_eq!(closed["released"], true);
    let after_close = rpc(
        h1,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_id,
            "cursor": 2,
            "context": c1
        }),
    );
    assert_eq!(after_close["status"], "failed");
    assert_eq!(after_close["code"], "pin_closed");

    // 3. Cancel releases active pin.
    let plan_cancel = rpc(
        h1,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B],
            "read_kinds": ["object_summary"],
            "page_limit": 1,
            "context": c1
        }),
    );
    let pin_cancel = plan_cancel["pin_id"].as_str().unwrap().to_owned();
    assert_eq!(
        rpc(
            h1,
            json!({
                "op": "commit_pinned_read_chunk",
                "binding": b,
                "pin_id": pin_cancel,
                "rows": [summary_row(ID_A, "A")],
                "context": c1
            })
        )["status"],
        "ok"
    );
    assert_eq!(rpc(h1, json!({"op": "cancel"}))["status"], "cancelled");
    assert_eq!(
        rpc(
            h1,
            json!({
                "op": "begin_pinned_read_page",
                "binding": b,
                "pin_id": pin_cancel,
                "cursor": 1,
                "context": c1
            })
        )["code"],
        "unknown_pin"
    );

    // 4. Reset (session replacement) releases active pin.
    let plan_reset = rpc(
        h1,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B],
            "read_kinds": ["object_summary"],
            "page_limit": 1,
            "context": c1
        }),
    );
    let pin_reset = plan_reset["pin_id"].as_str().unwrap().to_owned();
    assert_eq!(
        rpc(
            h1,
            json!({
                "op": "commit_pinned_read_chunk",
                "binding": b,
                "pin_id": pin_reset,
                "rows": [summary_row(ID_A, "A")],
                "context": c1
            })
        )["status"],
        "ok"
    );
    assert_eq!(
        rpc(h1, json!({"op": "reset", "binding": b}))["status"],
        "reset"
    );
    assert_eq!(
        rpc(
            h1,
            json!({
                "op": "begin_pinned_read_page",
                "binding": b,
                "pin_id": pin_reset,
                "cursor": 1,
                "context": c1
            })
        )["code"],
        "unknown_pin"
    );

    // 5. Disconnect (close session) removes session completely.
    close_session(h1);
    assert_eq!(
        rpc(
            h1,
            json!({
                "op": "begin_pinned_read_page",
                "binding": b,
                "pin_id": pin_reset,
                "cursor": 1,
                "context": c1
            })
        )["code"],
        "unknown_session"
    );
    close_session(h2);
}

#[test]
fn cursor_mismatch_invalid_rows_bounds_and_active_pin_limit() {
    let doc = "doc-pinned-bounds";
    let r1 = fp_r1();
    let b = binding(doc, true);
    let c1 = doc_context(doc, &r1, 1);
    let h = create_session(doc, true);

    // Cursor mismatch refuses replay of cursor=0 and skip to cursor=3 without advancing.
    let plan = rpc(
        h,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B, ID_C],
            "read_kinds": ["object_summary"],
            "page_limit": 2,
            "context": c1
        }),
    );
    let pin_id = plan["pin_id"].as_str().unwrap().to_owned();

    // Unexpected host row ID_D rejected.
    let bad_row = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [summary_row(ID_A, "A"), summary_row(ID_D, "D")],
            "context": c1
        }),
    );
    assert_eq!(bad_row["status"], "failed");
    assert_eq!(bad_row["code"], "invalid_pinned_read_rows");

    // Re-begin page 0 after rejected chunk commit succeeds because cursor did not advance.
    let re_plan = rpc(
        h,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_id,
            "cursor": 0,
            "context": c1
        }),
    );
    assert_eq!(re_plan["requested_ids"], json!([ID_A, ID_B]));
    assert_eq!(
        rpc(
            h,
            json!({
                "op": "commit_pinned_read_chunk",
                "binding": b,
                "pin_id": pin_id,
                "rows": [summary_row(ID_A, "A"), summary_row(ID_B, "B")],
                "context": c1
            })
        )["next_cursor"],
        2
    );

    // Replaying cursor 0 or skipping to 3 fails with pin_cursor_mismatch.
    for wrong in [0, 1, 3] {
        let mismatch = rpc(
            h,
            json!({
                "op": "begin_pinned_read_page",
                "binding": b,
                "pin_id": pin_id,
                "cursor": wrong,
                "context": c1
            }),
        );
        assert_eq!(mismatch["status"], "failed");
        assert_eq!(mismatch["code"], "pin_cursor_mismatch");
    }

    // Close first pin, then verify 64-object limit inclusive and 65 refused.
    assert_eq!(
        rpc(
            h,
            json!({"op": "close_pinned_read", "binding": b, "pin_id": pin_id})
        )["status"],
        "closed"
    );
    let ids_65: Vec<String> = (1..=65)
        .map(|i| format!("00000000-0000-0000-0000-{i:012x}"))
        .collect();
    assert_eq!(
        rpc(
            h,
            json!({
                "op": "open_pinned_read",
                "binding": b,
                "object_ids": ids_65,
                "read_kinds": ["object_summary"],
                "page_limit": 32,
                "context": c1
            })
        )["code"],
        "invalid_pinned_read_arguments"
    );

    // 8 concurrent active pins allowed; 9th refused with pin_limit.
    for _ in 0..pinned_reads::MAX_ACTIVE_PINS {
        let ok = rpc(
            h,
            json!({
                "op": "open_pinned_read",
                "binding": b,
                "object_ids": [ID_A, ID_B],
                "read_kinds": ["object_summary"],
                "page_limit": 1,
                "context": c1
            }),
        );
        assert_eq!(ok["status"], "chunk_plan");
    }
    let ninth = rpc(
        h,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B],
            "read_kinds": ["object_summary"],
            "page_limit": 1,
            "context": c1
        }),
    );
    assert_eq!(ninth["status"], "failed");
    assert_eq!(ninth["code"], "pin_limit");
    assert_eq!(ninth["diagnostic"]["category"], "policy_limit");

    close_session(h);
}

#[test]
fn accepted_call_route_catalog_mcp_validation_and_zero_write_authority() {
    // 1. Catalog & MCP surface check: in agent_definitions & inspection_tools, refused by metadata-only validate_read.
    assert!(
        catalog::agent_definitions()
            .iter()
            .any(|t| t.name == "narwhal_pinned_read")
    );
    assert!(
        actions::agent_operations()["inspection_tools"]
            .as_array()
            .unwrap()
            .contains(&json!("narwhal_pinned_read"))
    );
    let open_args: Map<String, Value> = serde_json::from_value(json!({
        "action": "open",
        "object_ids": [ID_A, ID_B, ID_C],
        "read_kinds": ["object_summary"],
        "page_limit": 2
    }))
    .unwrap();
    assert_eq!(
        catalog::validate_read("narwhal.pinned_read", &open_args),
        Err("tool_not_allowed")
    );
    assert!(modeling::validate_mcp("narwhal.pinned_read", &open_args).is_ok());

    // 2. Unauthorized session (allow_reads: false) refused.
    let doc = "doc-pinned-route";
    let r1 = fp_r1();
    let h_denied = create_session(doc, false);
    assert_eq!(
        rpc(
            h_denied,
            json!({
                "op": "open_pinned_read",
                "binding": binding(doc, false),
                "object_ids": [ID_A],
                "read_kinds": ["object_summary"],
                "page_limit": 1,
                "context": doc_context(doc, &r1, 0)
            })
        )["code"],
        "tools_not_authorized"
    );
    close_session(h_denied);

    // 3. Full accepted provider tool-call route through begin -> complete -> resolve_call -> results.
    let b = binding(doc, true);
    let c1 = doc_context(doc, &r1, 0);
    let h = create_session(doc, true);
    let ready = rpc(
        h,
        json!({
            "op": "begin",
            "binding": b,
            "text": "Read three curves consistently",
            "context": null,
            "timeout_ms": 30_000,
            "max_tokens": 4096
        }),
    );
    assert_eq!(ready["status"], "ready");
    let token = ready["token"].clone();
    let tool_args = json!({
        "action": "open",
        "object_ids": [ID_A, ID_B, ID_C],
        "read_kinds": ["object_summary"],
        "page_limit": 2
    });
    let provider_reply = json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_pin_1",
                    "type": "function",
                    "function": {
                        "name": "narwhal_pinned_read",
                        "arguments": tool_args.to_string()
                    }
                }]
            }
        }]
    })
    .to_string();
    let completed = rpc(
        h,
        json!({
            "op": "complete",
            "token": token,
            "binding": b,
            "raw": provider_reply,
            "failure": null
        }),
    );
    assert_eq!(completed["status"], "tool_calls");

    let resolved = rpc(
        h,
        json!({
            "op": "resolve_call",
            "token": token,
            "binding": b,
            "call_id": "call_pin_1"
        }),
    );
    assert_eq!(resolved["kind"], "pinned_read");
    assert_eq!(resolved["arguments"], tool_args);

    let plan = rpc(
        h,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": resolved["arguments"]["object_ids"],
            "read_kinds": resolved["arguments"]["read_kinds"],
            "page_limit": resolved["arguments"]["page_limit"],
            "context": c1
        }),
    );
    let pin_id = plan["pin_id"].as_str().unwrap().to_owned();
    let page1 = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [summary_row(ID_A, "A"), summary_row(ID_B, "B")],
            "context": c1
        }),
    );
    assert_eq!(page1["covered"], 2);
    assert_eq!(page1["geometry_changed"], false);
    assert_eq!(page1["undo_performed"], false);

    let recorded = rpc(
        h,
        json!({
            "op": "results",
            "token": token,
            "binding": b,
            "results": [{
                "call_id": "call_pin_1",
                "output": page1,
                "is_error": false
            }]
        }),
    );
    assert_eq!(recorded["status"], "tool_results_recorded");

    // Replaying the same call_id in the next turn is refused.
    let ready2 = rpc(
        h,
        json!({
            "op": "begin",
            "binding": b,
            "text": null,
            "context": null,
            "timeout_ms": 30_000,
            "max_tokens": 4096
        }),
    );
    let replay = rpc(
        h,
        json!({
            "op": "complete",
            "token": ready2["token"],
            "binding": b,
            "raw": provider_reply,
            "failure": null
        }),
    );
    assert_eq!(replay["status"], "failed");
    assert_eq!(replay["code"], "replayed_tool_call");

    close_session(h);
}

#[test]
fn large_inspection_rows_paginate_under_conversation_tool_result_budget() {
    let doc = "doc-pinned-byte-budget";
    let r1 = fp_r1();
    let b = binding(doc, true);
    let c1 = doc_context(doc, &r1, 0);
    let h = create_session(doc, true);

    // Begin a real provider turn so we prove the committed page fits inside
    // Conversation::results' 16,384-byte tool_result_budget without abandoning.
    let ready = rpc(
        h,
        json!({
            "op": "begin",
            "binding": b,
            "text": "Inspect two large NURBS surfaces",
            "context": null,
            "timeout_ms": 30_000,
            "max_tokens": 4096
        }),
    );
    let token = ready["token"].clone();
    let open_args = json!({
        "action": "open",
        "object_ids": [ID_A, ID_B],
        "read_kinds": ["inspect"],
        "page_limit": 2
    });
    let reply = json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_large_1",
                    "type": "function",
                    "function": {
                        "name": "narwhal_pinned_read",
                        "arguments": open_args.to_string()
                    }
                }]
            }
        }]
    })
    .to_string();
    assert_eq!(
        rpc(
            h,
            json!({"op": "complete", "token": token, "binding": b, "raw": reply, "failure": null})
        )["status"],
        "tool_calls"
    );

    let plan1 = rpc(
        h,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B],
            "read_kinds": ["inspect"],
            "page_limit": 2,
            "context": c1
        }),
    );
    let pin_id = plan1["pin_id"].as_str().unwrap().to_owned();

    // Each inspection row is ~9 KB: two together exceed 16,384 bytes, so Rust
    // must bound page 1 to [ID_A] with next_cursor=1 and truncation_reason=byte_limit.
    let big_payload = "x".repeat(9_000);
    let big_row = |id: &str| {
        json!({
            "object_id": id,
            "available": true,
            "inspect": {
                "object_id": id,
                "valid": true,
                "type": "Brep",
                "surface_data": {"available": true, "blob": big_payload}
            }
        })
    };
    let page1 = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [big_row(ID_A), big_row(ID_B)],
            "context": c1
        }),
    );
    assert_eq!(page1["status"], "ok");
    assert_eq!(page1["page_object_ids"], json!([ID_A]));
    assert_eq!(page1["covered"], 1);
    assert_eq!(page1["total"], 2);
    assert_eq!(page1["complete"], false);
    assert_eq!(page1["coverage_status"], "partial");
    assert_eq!(page1["next_cursor"], 1);
    assert_eq!(page1["truncation_reason"], "byte_limit");
    assert!(serde_json::to_vec(&page1).unwrap().len() <= pinned_reads::MAX_CHUNK_OUTPUT_BYTES);

    // Recording page 1 in Conversation::results MUST succeed (no tool_result_budget error).
    let recorded = rpc(
        h,
        json!({
            "op": "results",
            "token": token,
            "binding": b,
            "results": [{"call_id": "call_large_1", "output": page1, "is_error": false}]
        }),
    );
    assert_eq!(recorded["status"], "tool_results_recorded");

    // Page 2 at cursor=1 delivers ID_B and completes coverage honestly.
    let plan2 = rpc(
        h,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_id,
            "cursor": 1,
            "context": c1
        }),
    );
    assert_eq!(plan2["requested_ids"], json!([ID_B]));
    let page2 = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_id,
            "rows": [big_row(ID_B)],
            "context": c1
        }),
    );
    assert_eq!(page2["status"], "ok");
    assert_eq!(page2["page_object_ids"], json!([ID_B]));
    assert_eq!(page2["covered"], 2);
    assert_eq!(page2["total"], 2);
    assert_eq!(page2["complete"], true);
    assert_eq!(page2["coverage_status"], "complete");
    assert_eq!(page2["next_cursor"], Value::Null);
    assert_eq!(page2["truncation_reason"], Value::Null);

    close_session(h);
}

#[test]
fn near_budget_present_row_plus_missing_row_and_oversized_first_row_preserve_atomic_state() {
    let doc = "doc-pinned-atomic-budget";
    let r1 = fp_r1();
    let b = binding(doc, true);
    let c1 = doc_context(doc, &r1, 0);
    let h = create_session(doc, true);

    // (a) Near-budget present row ID_A followed by missing row ID_B in the same chunk.
    // Adding ID_B (~78 bytes across page_missing_object_ids + missing_object_ids) would
    // push the payload over MAX_CHUNK_OUTPUT_BYTES (14,336), so page 1 must truncate cleanly
    // at cursor=1 without dropping ID_A or mutating state on error.
    let plan1 = rpc(
        h,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B],
            "read_kinds": ["inspect"],
            "page_limit": 2,
            "context": c1
        }),
    );
    let pin_a = plan1["pin_id"].as_str().unwrap().to_owned();
    let near_budget_blob = "y".repeat(13_740);
    let near_row_a = json!({
        "object_id": ID_A,
        "available": true,
        "inspect": {
            "object_id": ID_A,
            "valid": true,
            "type": "Brep",
            "surface_data": {"available": true, "blob": near_budget_blob}
        }
    });
    let page1 = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_a,
            "rows": [near_row_a],
            "context": c1
        }),
    );
    assert_eq!(page1["status"], "ok");
    assert_eq!(page1["page_object_ids"], json!([ID_A]));
    assert_eq!(page1["page_missing_object_ids"], json!([]));
    assert_eq!(page1["missing_object_ids"], json!([]));
    assert_eq!(page1["covered"], 1);
    assert_eq!(page1["total"], 2);
    assert_eq!(page1["complete"], false);
    assert_eq!(page1["coverage_status"], "partial");
    assert_eq!(page1["next_cursor"], 1);
    assert_eq!(page1["truncation_reason"], "byte_limit");
    assert!(serde_json::to_vec(&page1).unwrap().len() <= pinned_reads::MAX_CHUNK_OUTPUT_BYTES);

    // Page 2 at cursor=1 requests ID_B; host omits it -> incomplete with missing [ID_B].
    let plan2 = rpc(
        h,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_a,
            "cursor": 1,
            "context": c1
        }),
    );
    assert_eq!(plan2["requested_ids"], json!([ID_B]));
    let page2 = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_a,
            "rows": [],
            "context": c1
        }),
    );
    assert_eq!(page2["status"], "ok");
    assert_eq!(page2["page_object_ids"], json!([]));
    assert_eq!(page2["page_missing_object_ids"], json!([ID_B]));
    assert_eq!(page2["missing_object_ids"], json!([ID_B]));
    assert_eq!(page2["covered"], 1);
    assert_eq!(page2["total"], 2);
    assert_eq!(page2["complete"], false);
    assert_eq!(page2["coverage_status"], "incomplete");
    assert_eq!(page2["next_cursor"], Value::Null);

    // (b) Single oversized row (> MAX_CHUNK_OUTPUT_BYTES) returns pinned_read_result_too_large
    // without advancing cursor or mutating covered_ids.
    let plan_oversized = rpc(
        h,
        json!({
            "op": "open_pinned_read",
            "binding": b,
            "object_ids": [ID_A, ID_B],
            "read_kinds": ["inspect"],
            "page_limit": 2,
            "context": c1
        }),
    );
    let pin_b = plan_oversized["pin_id"].as_str().unwrap().to_owned();
    let oversized_row = json!({
        "object_id": ID_A,
        "available": true,
        "inspect": {
            "object_id": ID_A,
            "valid": true,
            "type": "Brep",
            "surface_data": {"available": true, "blob": "z".repeat(15_000)}
        }
    });
    let too_large = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_b,
            "rows": [oversized_row],
            "context": c1
        }),
    );
    assert_eq!(too_large["status"], "failed");
    assert_eq!(too_large["code"], "pinned_read_result_too_large");

    // Pin cursor MUST still be 0 and covered_ids MUST still be empty; re-reading at cursor=0 succeeds.
    let retry_plan = rpc(
        h,
        json!({
            "op": "begin_pinned_read_page",
            "binding": b,
            "pin_id": pin_b,
            "cursor": 0,
            "context": c1
        }),
    );
    assert_eq!(retry_plan["status"], "chunk_plan");
    assert_eq!(retry_plan["requested_ids"], json!([ID_A, ID_B]));
    let compact_row = |id: &str| {
        json!({
            "object_id": id,
            "available": true,
            "inspect": {"object_id": id, "valid": true, "type": "NurbsCurve", "degree": 3}
        })
    };
    let recovered = rpc(
        h,
        json!({
            "op": "commit_pinned_read_chunk",
            "binding": b,
            "pin_id": pin_b,
            "rows": [compact_row(ID_A), compact_row(ID_B)],
            "context": c1
        }),
    );
    assert_eq!(recovered["status"], "ok");
    assert_eq!(recovered["covered"], 2);
    assert_eq!(recovered["total"], 2);
    assert_eq!(recovered["complete"], true);

    close_session(h);
}

#[test]
fn combined_receipt_and_pin_lifecycles_do_not_retain_live_authority() {
    let doc = "combined-receipt-pin";
    let b = binding(doc, true);
    let c = doc_context(doc, &fp_r1(), 0);
    let h = create_session(doc, true);
    let tools = catalog::agent_definitions();
    for name in ["narwhal_receipt_timeline", "narwhal_pinned_read"] {
        assert_eq!(tools.iter().filter(|tool| tool.name == name).count(), 1);
    }
    let staged = rpc(
        h,
        json!({
            "op": "external_modeling", "binding": b, "request_id": "combined_box",
            "batch": {"label": "box_part", "steps": [{"id": "part", "name": "BoxPart",
                "publish": true, "replace": null,
                "action": {"op": "box", "origin": [0, 0, 0], "size": [10, 20, 30]}}]},
            "context": c
        }),
    );
    assert!(staged["ticket"].is_object(), "{staged}");
    let plan = rpc(
        h,
        json!({"op": "open_pinned_read", "binding": b,
        "object_ids": [ID_A, ID_B], "read_kinds": ["object_summary"],
        "page_limit": 1, "context": c}),
    );
    assert_eq!(plan["status"], "chunk_plan");
    let pin = plan["pin_id"].clone();
    assert_eq!(
        rpc(
            h,
            json!({"op": "commit_pinned_read_chunk", "binding": b,
        "pin_id": pin, "rows": [summary_row(ID_A, "A")], "context": c})
        )["status"],
        "ok"
    );
    let before = rpc(h, json!({"op": "receipt_timeline"}));
    assert_eq!(before["last_state"], "staged");
    assert_eq!(before["committed_count"], 0);
    assert_eq!(rpc(h, json!({"op": "cancel"}))["status"], "cancelled");
    assert_eq!(
        rpc(
            h,
            json!({"op": "begin_pinned_read_page", "binding": b,
        "pin_id": pin, "cursor": 1, "context": c})
        )["code"],
        "unknown_pin"
    );
    let cancelled = rpc(h, json!({"op": "receipt_timeline"}));
    assert_eq!(cancelled["last_state"], "cancelled");
    assert_eq!(cancelled["committed_count"], 0);
    assert_eq!(cancelled["live_authority"], false);
    assert_eq!(
        rpc(h, json!({"op": "reset", "binding": b}))["status"],
        "reset"
    );
    assert_eq!(rpc(h, json!({"op": "receipt_timeline"}))["event_count"], 0);
    assert_eq!(
        rpc(
            h,
            json!({"op": "begin_pinned_read_page", "binding": b,
        "pin_id": pin, "cursor": 1, "context": c})
        )["code"],
        "unknown_pin"
    );
    close_session(h);
}
