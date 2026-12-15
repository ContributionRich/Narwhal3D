//! OURS: Explicit whole-object selection-only policy and schema.
//! Changes whole-object selection only; never mutates geometry, Undo or camera framing.
//! Missing authoritative selection generation is represented explicitly via a
//! non-authoritative locally read ordered selection snapshot equality guard.

use crate::workspace::{LayerRow, layer_flags};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_SELECTION_IDS: usize = 64;
pub const MAX_TOKEN_LEN: usize = 128;
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionMode {
    Replace,
    Add,
    Remove,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionRequest {
    pub mode: SelectionMode,
    pub object_ids: Vec<String>,
    pub expected_selection_ids: Vec<String>,
    #[serde(default)]
    pub expected_selection_token: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateObject {
    pub requested_id: String,
    pub object_id: Option<String>,
    pub layer_id: Option<String>,
    pub hidden: bool,
    pub locked: bool,
    pub display_present: bool,
    pub display_visible: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionPlanInput {
    pub mode: SelectionMode,
    pub object_ids: Vec<String>,
    pub expected_selection_ids: Vec<String>,
    #[serde(default)]
    pub expected_selection_token: Option<String>,
    pub current_selection_ids: Vec<String>,
    #[serde(default)]
    pub current_selection_truncated: bool,
    #[serde(default)]
    pub current_selection_token: Option<String>,
    pub candidates: Vec<CandidateObject>,
    pub layers: Vec<LayerRow>,
}

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "mode": {"type": "string", "enum": ["replace", "add", "remove"]},
            "object_ids": {
                "type": "array",
                "minItems": 0,
                "maxItems": MAX_SELECTION_IDS,
                "uniqueItems": true,
                "items": {"type": "string", "format": "uuid", "minLength": 36, "maxLength": 36}
            },
            "expected_selection_ids": {
                "type": "array",
                "minItems": 0,
                "maxItems": MAX_SELECTION_IDS,
                "uniqueItems": true,
                "items": {"type": "string", "format": "uuid", "minLength": 36, "maxLength": 36}
            },
            "expected_selection_token": {
                "type": ["string", "null"],
                "minLength": 1,
                "maxLength": MAX_TOKEN_LEN
            }
        },
        "required": ["mode", "object_ids", "expected_selection_ids"],
        "additionalProperties": false
    })
}

fn valid_non_nil_uuid(id: &str) -> bool {
    crate::catalog::uuid(id) && !id.eq_ignore_ascii_case(NIL_UUID)
}

fn normalize_uuid_list(
    ids: &[String],
    limit_err: &'static str,
    invalid_err: &'static str,
    dup_err: &'static str,
) -> Result<Vec<String>, &'static str> {
    if ids.len() > MAX_SELECTION_IDS {
        return Err(limit_err);
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(ids.len());
    for raw in ids {
        if !valid_non_nil_uuid(raw) {
            return Err(invalid_err);
        }
        let lower = raw.to_ascii_lowercase();
        if !seen.insert(lower.clone()) {
            return Err(dup_err);
        }
        out.push(lower);
    }
    Ok(out)
}

fn validate_token(token: &str) -> Result<(), &'static str> {
    if token.is_empty()
        || token.len() > MAX_TOKEN_LEN
        || !token.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err("invalid_selection_arguments");
    }
    Ok(())
}

fn normalize_request(
    mode: SelectionMode,
    object_ids: &[String],
    expected_selection_ids: &[String],
    expected_selection_token: Option<&str>,
) -> Result<(Vec<String>, Vec<String>), &'static str> {
    if matches!(mode, SelectionMode::Add | SelectionMode::Remove) && object_ids.is_empty() {
        return Err("invalid_selection_arguments");
    }
    let normalized_targets = normalize_uuid_list(
        object_ids,
        "selection_limit_exceeded",
        "invalid_selection_arguments",
        "duplicate_object_id",
    )?;
    let normalized_expected = normalize_uuid_list(
        expected_selection_ids,
        "selection_limit_exceeded",
        "invalid_selection_arguments",
        "duplicate_expected_selection_id",
    )?;
    if let Some(tok) = expected_selection_token {
        validate_token(tok)?;
    }
    Ok((normalized_targets, normalized_expected))
}

pub fn validate_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.keys().any(|key| {
        !matches!(
            key.as_str(),
            "mode" | "object_ids" | "expected_selection_ids" | "expected_selection_token"
        )
    }) {
        return Err("invalid_selection_arguments");
    }
    let req: SelectionRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| "invalid_selection_arguments")?;
    normalize_request(
        req.mode,
        &req.object_ids,
        &req.expected_selection_ids,
        req.expected_selection_token.as_deref(),
    )?;
    Ok(())
}

pub fn plan_selection(input: SelectionPlanInput) -> Result<Value, &'static str> {
    let (requested_ids, expected_ids) = normalize_request(
        input.mode,
        &input.object_ids,
        &input.expected_selection_ids,
        input.expected_selection_token.as_deref(),
    )?;

    if input.current_selection_truncated {
        return Err("selection_snapshot_truncated");
    }
    let current_ids = normalize_uuid_list(
        &input.current_selection_ids,
        "selection_snapshot_truncated",
        "selection_unavailable",
        "selection_unavailable",
    )?;

    match (
        input.current_selection_token.as_deref(),
        input.expected_selection_token.as_deref(),
    ) {
        (None, Some(_)) => return Err("authoritative_selection_generation_unavailable"),
        (Some(live), Some(exp)) => {
            validate_token(live).map_err(|_| "selection_unavailable")?;
            if live != exp {
                return Err("selection_token_mismatch");
            }
        }
        (Some(live), None) => {
            validate_token(live).map_err(|_| "selection_unavailable")?;
        }
        (None, None) => {}
    }

    if expected_ids != current_ids {
        return Err("selection_snapshot_changed");
    }

    if input.candidates.len() > MAX_SELECTION_IDS {
        return Err("selection_limit_exceeded");
    }
    let mut candidate_map: BTreeMap<String, &CandidateObject> = BTreeMap::new();
    for candidate in &input.candidates {
        if !valid_non_nil_uuid(&candidate.requested_id) {
            return Err("selection_unavailable");
        }
        let key = candidate.requested_id.to_ascii_lowercase();
        if candidate_map.insert(key, candidate).is_some() {
            return Err("selection_unavailable");
        }
    }

    let mut target_layer_ids: Vec<String> = Vec::new();
    let mut seen_layers: BTreeSet<String> = BTreeSet::new();
    for oid in &requested_ids {
        let Some(candidate) = candidate_map.get(oid) else {
            return Err("object_not_found");
        };
        let Some(found_id) = candidate.object_id.as_deref() else {
            return Err("object_not_found");
        };
        if !valid_non_nil_uuid(found_id) || !found_id.eq_ignore_ascii_case(oid) {
            return Err("object_not_found");
        }
        let Some(layer_id) = candidate.layer_id.as_deref() else {
            return Err("selection_unavailable");
        };
        if !valid_non_nil_uuid(layer_id) {
            return Err("selection_unavailable");
        }
        let layer_key = layer_id.to_ascii_lowercase();
        if seen_layers.insert(layer_key.clone()) {
            target_layer_ids.push(layer_key);
        }
    }

    let mut resolved_layers: Map<String, Value> = Map::new();
    for chunk in target_layer_ids.chunks(32) {
        let layers_copy: Vec<LayerRow> = input
            .layers
            .iter()
            .map(|row| LayerRow {
                id: row.id.clone(),
                parent_id: row.parent_id.clone(),
                visible: row.visible,
                locked: row.locked,
            })
            .collect();
        let batch = layer_flags(layers_copy, chunk.to_vec())?;
        if let Value::Object(map) = batch {
            resolved_layers.extend(map);
        }
    }

    for oid in &requested_ids {
        let candidate = candidate_map.get(oid).ok_or("object_not_found")?;
        let layer_key = candidate
            .layer_id
            .as_deref()
            .ok_or("selection_unavailable")?
            .to_ascii_lowercase();
        let flags = resolved_layers
            .get(&layer_key)
            .ok_or("selection_unavailable")?;
        if flags.get("available").and_then(Value::as_bool) != Some(true) {
            return Err("selection_unavailable");
        }
        let layer_visible = flags
            .get("visible")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let layer_locked = flags.get("locked").and_then(Value::as_bool).unwrap_or(true);
        if candidate.hidden || !layer_visible {
            return Err("hidden_object_not_selectable");
        }
        if candidate.locked || layer_locked {
            return Err("locked_object_not_selectable");
        }
        if !candidate.display_present {
            return Err("display_unavailable");
        }
        if !candidate.display_visible {
            return Err("hidden_object_not_selectable");
        }
    }

    let selected_ids = match input.mode {
        SelectionMode::Replace => requested_ids.clone(),
        SelectionMode::Add => {
            let mut next = current_ids.clone();
            for id in &requested_ids {
                if !next.iter().any(|existing| existing == id) {
                    next.push(id.clone());
                }
            }
            if next.len() > MAX_SELECTION_IDS {
                return Err("selection_limit_exceeded");
            }
            next
        }
        SelectionMode::Remove => current_ids
            .iter()
            .filter(|id| !requested_ids.iter().any(|rem| rem == *id))
            .cloned()
            .collect(),
    };

    let changed = selected_ids != current_ids;
    let authoritative_generation = input.current_selection_token.is_some();
    let (guard_kind, guard_note) = if authoritative_generation {
        (
            "selection_generation_and_snapshot",
            "Authoritative selection generation token and ordered selection snapshot verified.",
        )
    } else {
        (
            "ordered_snapshot_equality",
            "Non-authoritative locally read ordered selection snapshot equality guard; no monotonic selection generation is claimed.",
        )
    };

    Ok(json!({
        "selected": true,
        "mode": input.mode,
        "requested_ids": requested_ids,
        "previous_ids": current_ids,
        "selected_ids": selected_ids,
        "changed": changed,
        "scope": "whole_objects",
        "group_expansion": false,
        "camera_changed": false,
        "document_mutated": false,
        "undo_records_added": 0,
        "selection_guard": {
            "kind": guard_kind,
            "authoritative_generation": authoritative_generation,
            "token": input.current_selection_token,
            "note": guard_note,
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYER_OK: &str = "10000000-0000-0000-0000-000000000001";
    const ID_A: &str = "00000000-0000-0000-0000-00000000000a";
    const ID_B: &str = "00000000-0000-0000-0000-00000000000b";

    fn ok_layer() -> LayerRow {
        LayerRow {
            id: LAYER_OK.into(),
            parent_id: None,
            visible: true,
            locked: false,
        }
    }

    fn ok_candidate(id: &str) -> CandidateObject {
        CandidateObject {
            requested_id: id.into(),
            object_id: Some(id.into()),
            layer_id: Some(LAYER_OK.into()),
            hidden: false,
            locked: false,
            display_present: true,
            display_visible: true,
        }
    }

    #[test]
    fn select_add_and_remove_sequence_preserves_order_and_marks_non_authoritative_guard() {
        let p1 = plan_selection(SelectionPlanInput {
            mode: SelectionMode::Replace,
            object_ids: vec![ID_A.into()],
            expected_selection_ids: vec![],
            expected_selection_token: None,
            current_selection_ids: vec![],
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![ok_candidate(ID_A)],
            layers: vec![ok_layer()],
        })
        .unwrap();
        assert_eq!(p1["selected_ids"], json!([ID_A]));
        assert_eq!(p1["camera_changed"], json!(false));
        assert_eq!(p1["document_mutated"], json!(false));
        assert_eq!(p1["group_expansion"], json!(false));
        assert_eq!(p1["undo_records_added"], json!(0));
        assert_eq!(
            p1["selection_guard"]["authoritative_generation"],
            json!(false)
        );

        let p2 = plan_selection(SelectionPlanInput {
            mode: SelectionMode::Add,
            object_ids: vec![ID_B.into()],
            expected_selection_ids: vec![ID_A.into()],
            expected_selection_token: None,
            current_selection_ids: vec![ID_A.into()],
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![ok_candidate(ID_B)],
            layers: vec![ok_layer()],
        })
        .unwrap();
        assert_eq!(p2["selected_ids"], json!([ID_A, ID_B]));

        let p3 = plan_selection(SelectionPlanInput {
            mode: SelectionMode::Remove,
            object_ids: vec![ID_A.into()],
            expected_selection_ids: vec![ID_A.into(), ID_B.into()],
            expected_selection_token: None,
            current_selection_ids: vec![ID_A.into(), ID_B.into()],
            current_selection_truncated: false,
            current_selection_token: None,
            candidates: vec![ok_candidate(ID_A)],
            layers: vec![ok_layer()],
        })
        .unwrap();
        assert_eq!(p3["selected_ids"], json!([ID_B]));
    }
}
