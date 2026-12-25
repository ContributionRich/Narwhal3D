// SPDX-License-Identifier: GPL-3.0-or-later
//! `narwhal_pinned_read` on the native host (MEASURED narwhal3d/ai_modeling.py
//! `execute_pinned_read`): a thin chunk getter around the workflow session's Rust pin
//! policy. The session owns pin ids, cursors, coverage and the stale refusal; the host
//! only reads each requested object's rows between two document-context captures.
//!
//! Rows: `object_summary` is `read_object_summary_row` (host_automation's
//! `ApplicationReader._object` row). `inspect` is [`super::inspect::inspect_object`]
//! without edges; a row whose inspection fails is `available: false`.

use super::rpc;
use narwhal_host_document as hd;
use serde_json::{json, Value};

fn refused(code: &str) -> Value {
    json!({"status":"refused","code":code,"available":false,
        "geometry_changed":false,"undo_performed":false})
}

/// One pinned-read call. `context` captures the document context (before and after the
/// chunk's reads). The result is the tool output; `is_error` is the caller's
/// (`status` not `ok` / `closed`).
pub(super) fn pinned_read(
    handle: u64,
    binding: &Value,
    doc: &hd::Document,
    context: impl Fn() -> Value,
    args: &Value,
) -> Value {
    match run(handle, binding, doc, context, args) {
        Ok(v) => v,
        // MEASURED: a WorkflowUnavailable refusal keeps its code.
        Err(Some(code)) => refused(&code),
        // Any other failure (malformed arguments or plan).
        Err(None) => json!({"code":"pinned_read_unavailable","available":false}),
    }
}

fn run(
    handle: u64,
    binding: &Value,
    doc: &hd::Document,
    context: impl Fn() -> Value,
    args: &Value,
) -> Result<Value, Option<String>> {
    let need = |k: &str| args.get(k).cloned().ok_or(None::<String>);
    let action = args.get("action").and_then(Value::as_str);
    if action == Some("close") {
        let req = json!({"op":"close_pinned_read","binding":binding,"pin_id":need("pin_id")?});
        return rpc(handle, &req).map_err(Some);
    }
    let before = context();
    let req = match action {
        Some("open") => json!({"op":"open_pinned_read","binding":binding,
            "object_ids":need("object_ids")?,"read_kinds":need("read_kinds")?,
            "page_limit":need("page_limit")?,"context":before}),
        Some("read") => json!({"op":"begin_pinned_read_page","binding":binding,
            "pin_id":need("pin_id")?,"cursor":need("cursor")?,"context":before}),
        _ => return Ok(refused("invalid_pinned_read_arguments")),
    };
    let plan = rpc(handle, &req).map_err(Some)?;
    let kinds = plan
        .get("read_kinds")
        .and_then(Value::as_array)
        .ok_or(None)?;
    let wants = |k: &str| kinds.iter().any(|x| x == k);
    let ids = plan
        .get("requested_ids")
        .and_then(Value::as_array)
        .ok_or(None)?;
    let mut rows = Vec::with_capacity(ids.len());
    for oid in ids {
        let mut row = json!({"object_id":oid,"available":true});
        if wants("object_summary") {
            let summary = oid
                .as_str()
                .and_then(|s| narwhal_host_automation::object_summary_row(doc, s).ok())
                .flatten();
            match summary {
                Some(s) => row["object_summary"] = s,
                None => row["available"] = json!(false),
            }
        }
        if wants("inspect") && row["available"] == true {
            // MEASURED: `inspect_object(app, oid)` (no edges); a failed or invalid
            // inspection makes the row unavailable.
            let inspected = oid
                .as_str()
                .and_then(|s| super::inspect::inspect_object(doc, s, true, false, true, None).ok());
            match inspected {
                Some(v) if v.get("valid").or(v.get("available")) == Some(&json!(true)) => {
                    row["inspect"] = v
                }
                _ => row["available"] = json!(false),
            }
        }
        rows.push(row);
    }
    let after = context();
    let req = json!({"op":"commit_pinned_read_chunk","binding":binding,
        "pin_id":plan.get("pin_id").cloned().ok_or(None)?,"rows":rows,"context":after});
    rpc(handle, &req).map_err(Some)
}
