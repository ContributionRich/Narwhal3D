// SPDX-License-Identifier: GPL-3.0-or-later
//! `narwhal_reconcile_resume` on the native host (MEASURED narwhal3d/ai_modeling.py
//! `reconcile_resume`): bounded existence reads and per-object inspections of the
//! current document, handed to the workflow session's Rust reconciliation
//! (`reconcile_resume_capsule`). The session owns every decision; the host only reads.

use super::rpc;
use narwhal_host_document as hd;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// MEASURED: at most 1024 distinct ids are checked for existence.
const MAX_REQUESTED: usize = 1024;

/// The reconciliation report, or Err where the app's glue raises (the caller answers
/// `resume_reconciliation_unavailable`).
pub(super) fn reconcile_resume(
    handle: u64,
    binding: &Value,
    doc: &hd::Document,
    ctx: &Value,
    args: &Value,
) -> Result<Value, String> {
    let capsule_json = args["capsule_json"].as_str().ok_or("invalid_arguments")?;
    let parsed: Map<String, Value> = serde_json::from_str::<Value>(capsule_json)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let list = |k: &str| {
        parsed
            .get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let committed = list("committed_objects");
    let read_budget = args.get("read_budget").filter(|v| !v.is_null());
    let object_ids: Vec<Value> = match args.get("object_ids").and_then(Value::as_array) {
        Some(ids) => ids.clone(),
        None => {
            let cap = match read_budget.and_then(Value::as_i64) {
                Some(n) => n.clamp(0, 64) as usize,
                None => 64,
            };
            committed
                .iter()
                .take(cap)
                .filter_map(|i| i.get("object_id").filter(|v| v.is_string()).cloned())
                .collect()
        }
    };

    let mut requested: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let mut truncated = false;
    let mut add = |oid: Option<&Value>| {
        let Some(oid) = oid.and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            return;
        };
        let lower = oid.to_lowercase();
        if seen.contains(&lower) {
            return;
        }
        if requested.len() >= MAX_REQUESTED {
            truncated = true;
            return;
        }
        seen.insert(lower);
        requested.push(oid.to_string());
    };
    for oid in &object_ids {
        add(Some(oid));
    }
    for item in &committed {
        add(item.get("object_id"));
    }
    for receipt in list("receipts") {
        for oid in receipt["object_ids"].as_array().into_iter().flatten() {
            add(Some(oid));
        }
    }

    // FindId: a malformed id is a failed existence read (the SDK raises).
    let mut existing = Vec::new();
    let mut exists: HashMap<String, Option<bool>> = HashMap::new();
    let mut reads_ok = true;
    for oid in &requested {
        let found = match hd::Id::parse_uuid(oid) {
            Some(id) => Some(doc.object(id).map(|_| id)),
            None => None,
        };
        match found {
            None => {
                exists.insert(oid.to_lowercase(), None);
                reads_ok = false;
            }
            Some(Some(id)) => {
                exists.insert(oid.to_lowercase(), Some(true));
                existing.push(id.to_uuid_string());
            }
            Some(None) => {
                exists.insert(oid.to_lowercase(), Some(false));
            }
        }
    }

    let mut observations = Vec::new();
    let mut seen_obs = HashSet::new();
    for oid in object_ids.iter().filter_map(Value::as_str) {
        if !seen_obs.insert(oid.to_lowercase()) {
            continue;
        }
        let e = exists.get(&oid.to_lowercase()).copied().flatten();
        if e.is_none() {
            observations.push(json!({"object_id":oid,"available":false,
                "unavailable_reason":"existence_read_failed"}));
            continue;
        }
        let present = if e == Some(true) {
            json!(true)
        } else {
            Value::Null
        };
        let Ok(info) = super::inspect::inspect_object(doc, oid, false, false, true, None) else {
            observations.push(json!({"object_id":oid,"available":false,
                "present_in_document":present,"unavailable_reason":"inspection_failed"}));
            continue;
        };
        let not_found = info["code"] == "object_not_found";
        if info.get("available") == Some(&json!(false)) || not_found {
            if not_found && e != Some(true) {
                observations.push(json!({"object_id":oid,"available":false,
                    "present_in_document": if e == Some(false) { json!(false) } else { Value::Null },
                    "unavailable_reason":"object_not_found"}));
            } else {
                let reason = match info["code"].as_str() {
                    None | Some("object_not_found") => "inspection_failed".to_string(),
                    Some(c) => c.chars().take(64).collect(),
                };
                observations.push(json!({"object_id":oid,"available":false,
                    "present_in_document":present,"unavailable_reason":reason}));
            }
            continue;
        }
        let name = info["name"].as_str().filter(|s| !s.is_empty());
        let attrs = &info["attributes"];
        let mut obs = json!({"object_id":oid,"available":true,"present_in_document":true,
            "name":name,"layer_id":attrs["layer_id"],"visible":attrs["visible"]});
        if info["valid"] == true {
            let flag = |k: &str| info[k].as_bool().unwrap_or(false);
            let mut geom = json!({"geometry_type":info["type"],"bounds":info["bounds"],
                "solid":flag("solid"),"airtight":flag("airtight")});
            for k in ["volume", "face_types", "recipe_kind"] {
                if !info[k].is_null() {
                    geom[k] = info[k].clone();
                }
            }
            obs["geometry"] = geom;
        }
        observations.push(obs);
    }

    let mut req = json!({"op":"reconcile_resume_capsule","binding":binding,
        "capsule_json":capsule_json,
        "current":{"document_context":binding["document_context"],
            "document_fingerprint":ctx["fingerprint"],"units":ctx["units"],
            "undo_top_serial":ctx["undo_top_serial"],"existing_object_ids":existing,
            "existing_object_ids_complete": reads_ok && !truncated,
            "current_read_verified":true},
        "observations":observations});
    if let Some(b) = read_budget {
        req["read_budget"] = b.clone();
    }
    rpc(handle, &req)
}
