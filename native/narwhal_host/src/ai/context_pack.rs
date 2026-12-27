// SPDX-License-Identifier: GPL-3.0-or-later
//! `narwhal_context_pack` on the native host (MEASURED narwhal3d/ai_modeling.py
//! `build_context_pack_with_workflow` and ai_assistant.py `read_tool_result`): the
//! provider sends only a selection; the workflow session's Rust validator normalizes
//! it, the host gathers trusted reads for exactly those ids between two document
//! fingerprints, and the session's Rust builder returns the exact bounded pack.

use super::rpc;
use narwhal_automation::host_service::Outcome;
use narwhal_host_automation::{HostAutomation, HostFacts, SAFE_ERRORS};
use narwhal_host_document as hd;
use serde_json::{json, Value};

/// Why a pack was not delivered: a stable native refusal, or a read error.
enum Refusal {
    Pack(String),
    Read(String),
}

fn unavailable() -> Refusal {
    Refusal::Pack("context_pack_unavailable".into())
}

/// Python's `json.dumps(..., ensure_ascii=True, separators=(",", ":"))` length:
/// serde's compact form with every non-ASCII character as `\uXXXX` (two for a
/// character outside the Basic Multilingual Plane).
fn ascii_json_len(v: &Value) -> usize {
    let s = v.to_string();
    s.chars()
        .map(|c| match c.len_utf16() {
            _ if c.is_ascii() => 1,
            1 => 6,
            _ => 12,
        })
        .sum()
}

/// The tool output and whether it is an error.
pub(super) fn context_pack(
    handle: u64,
    auto: &mut HostAutomation,
    doc: &mut hd::Document,
    facts: &HostFacts,
    args: &Value,
) -> (Value, bool) {
    match build(handle, auto, doc, facts, args) {
        Ok(pack) => {
            let n = ascii_json_len(&pack);
            let consumed = pack["consumed_bytes"].as_u64().map(|x| x as usize);
            let budget = pack["budget_bytes"].as_u64().unwrap_or(0) as usize;
            if consumed != Some(n) || n > budget {
                (
                    json!({"code":"context_pack_unavailable","available":false}),
                    true,
                )
            } else {
                (pack, false)
            }
        }
        Err(Refusal::Pack(code)) => (json!({"code":code,"available":false}), true),
        Err(Refusal::Read(code)) => {
            let code = if SAFE_ERRORS.contains(&code.as_str()) {
                code
            } else {
                "read_failed".into()
            };
            (json!({"code":code}), true)
        }
    }
}

fn build(
    handle: u64,
    auto: &mut HostAutomation,
    doc: &mut hd::Document,
    facts: &HostFacts,
    args: &Value,
) -> Result<Value, Refusal> {
    if !args.is_object() {
        return Err(Refusal::Read("invalid_arguments".into()));
    }
    let validated = rpc(
        handle,
        &json!({"op":"validate_context_pack_selection","arguments":args}),
    )
    .map_err(|code| match code.as_str() {
        "invalid_context_pack_arguments" | "context_pack_budget_too_small" => Refusal::Pack(code),
        _ => unavailable(),
    })?;
    let sel = validated
        .get("selection")
        .filter(|s| s.is_object())
        .cloned()
        .ok_or_else(unavailable)?;
    let kinds = sel["read_kinds"].as_array().cloned().unwrap_or_default();
    let wants = |k: &str| kinds.iter().any(|x| x == k);
    let fingerprint = |auto: &HostAutomation, doc: &hd::Document| {
        auto.modeling_context(doc, facts)["fingerprint"].clone()
    };
    let before = fingerprint(auto, doc);
    let mut read = |doc: &mut hd::Document, tool: &str, a: Value| match auto.execute(
        doc,
        facts,
        tool,
        a.to_string().as_bytes(),
    ) {
        Outcome::Result(b) => Ok(serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null)),
        Outcome::Error(code) => Err(code.to_string()),
        Outcome::Pending | Outcome::Revoked | Outcome::Failed => Err("read_failed".to_string()),
    };
    let mut reads = Vec::new();
    for oid in sel["object_ids"].as_array().into_iter().flatten() {
        let summary = match read(doc, "narwhal.object_summary", json!({"object_id":oid})) {
            Ok(s) => s,
            Err(code) => {
                let code = if code.is_empty() {
                    "read_failed".into()
                } else {
                    code
                };
                reads.push(
                    json!({"object_id":oid,"scalar_facts":null,"detail_facts":null,
                    "revision_tag":null,"unavailable":code}),
                );
                continue;
            }
        };
        let mut detail = Value::Null;
        if wants("curve_detail") {
            // MEASURED: `inspect_object(app, oid)`; kept unless unavailable or not found.
            if let Some(i) = oid
                .as_str()
                .and_then(|s| super::inspect::inspect_object(doc, s, true, false, true, None).ok())
            {
                if i.get("available") != Some(&json!(false)) && i["code"] != "object_not_found" {
                    detail = i;
                }
            }
        }
        let tag = summary
            .get("revision_token")
            .cloned()
            .unwrap_or(Value::Null);
        reads.push(
            json!({"object_id":oid,"scalar_facts":summary,"detail_facts":detail,
            "revision_tag":tag,"unavailable":null}),
        );
    }
    let mut selection_facts = Value::Null;
    if sel["include_selection"] == true && wants("selection") {
        selection_facts = read(doc, "narwhal.selection_summary", json!({})).unwrap_or(Value::Null);
    }
    let mut layer_facts = Value::Null;
    if sel["include_layer"] == true && wants("layer") {
        layer_facts =
            read(doc, "narwhal.layers", json!({"offset":0,"limit":32})).unwrap_or(Value::Null);
    }
    let after = fingerprint(auto, doc);
    if !before.is_string() || !after.is_string() {
        // MEASURED: an unbracketed read set is refused, never built.
        return Err(Refusal::Read("read_failed".into()));
    }
    let request = json!({"reads":reads,"read_kinds":sel["read_kinds"],
        "budget_bytes":sel["budget_bytes"],"include_selection":sel["include_selection"],
        "include_layer":sel["include_layer"],"document_fingerprint_before":before,
        "document_fingerprint_after":after,"selection_facts":selection_facts,
        "layer_facts":layer_facts});
    let built = rpc(
        handle,
        &json!({"op":"build_context_pack","request":request}),
    )
    .map_err(|code| match code.as_str() {
        "context_pack_budget_too_small"
        | "context_pack_stale_document"
        | "invalid_context_pack_arguments"
        | "context_pack_mixed_revisions" => Refusal::Pack(code),
        _ => unavailable(),
    })?;
    let pack = built.get("pack").filter(|p| p.is_object()).cloned();
    match pack {
        Some(p) if p["budget_bytes"] == sel["budget_bytes"] => Ok(p),
        _ => Err(unavailable()),
    }
}
