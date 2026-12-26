//! Read-only structural comparison between two strictly validated modeling
//! batches. Never executes, stages, or approves either batch, and never claims
//! geometric equivalence from syntactic equality.

use crate::{
    catalog,
    modeling::{Action, Batch, Step},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// OURS: hard upper bound on emitted diff records; exceeding it refuses rather
/// than returning a truncated diff.
pub const MAX_DIFF_RECORDS: usize = 256;
/// OURS: stay safely below `Conversation::results`'s 16,384-byte
/// `tool_result_budget` so accepted provider tool calls always fit on return.
pub const MAX_CONVERSATION_RESULT_BYTES: usize = 14_336;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub base: Batch,
    pub candidate: Batch,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    Changed,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeCategory {
    Label,
    OutputName,
    GeometryParameter,
    ActionOp,
    Publish,
    Replace,
    Reference,
    Attribute,
    Step,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct FieldChange {
    pub path: String,
    pub kind: ChangeKind,
    pub category: ChangeCategory,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    pub old: Value,
    pub new: Value,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct StepOrderChange {
    pub id: String,
    pub base_index: usize,
    pub candidate_index: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct StepDiff {
    pub id: String,
    pub status: &'static str,
    pub base_index: Option<usize>,
    pub candidate_index: Option<usize>,
    pub added_paths: Vec<String>,
    pub removed_paths: Vec<String>,
    pub changed_paths: Vec<String>,
    pub output_name_changed: bool,
    pub geometry_parameter_changes: Vec<String>,
    pub base_references: Vec<String>,
    pub candidate_references: Vec<String>,
    pub references_added: Vec<String>,
    pub references_removed: Vec<String>,
}

/// JSON Schema for `narwhal_compare_candidates` / `narwhal.compare_candidates`.
/// Both `base` and `candidate` are strictly deserialized as `modeling::Batch`
/// and validated with `Batch::validate` in Rust before any diff is computed.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "base": {"type": "object"},
            "candidate": {"type": "object"}
        },
        "required": ["base", "candidate"],
        "additionalProperties": false
    })
}

/// Strict validation for opted-in MCP requests.
/// Validates both batches and enforces `MAX_DIFF_RECORDS` before accepting.
pub fn validate_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.len() != 2 || !args.contains_key("base") || !args.contains_key("candidate") {
        return Err("invalid_candidate_diff_arguments");
    }
    let request: Request = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| "invalid_candidate_diff_arguments")?;
    compare(&request.base, &request.candidate).map(|_| ())
}

/// Strict validation for provider conversation tool calls.
/// In addition to `validate_args`, verifies the serialized diff fits within
/// `MAX_CONVERSATION_RESULT_BYTES` so `Conversation::results` cannot reject it
/// with `tool_result_budget`.
pub fn validate_conversation_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.len() != 2 || !args.contains_key("base") || !args.contains_key("candidate") {
        return Err("invalid_candidate_diff_arguments");
    }
    let request: Request = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| "invalid_candidate_diff_arguments")?;
    let report = compare(&request.base, &request.candidate)?;
    let bytes = serde_json::to_vec(&report)
        .map_err(|_| "invalid_modeling_batch")?
        .len();
    if bytes > MAX_CONVERSATION_RESULT_BYTES {
        return Err("candidate_diff_result_too_large");
    }
    Ok(())
}

/// Compare two strictly validated modeling batches without executing, staging,
/// or approving either.
pub fn compare(base: &Batch, candidate: &Batch) -> Result<Value, &'static str> {
    base.validate(0.0)?;
    candidate.validate(0.0)?;

    let mut changes: Vec<FieldChange> = Vec::new();
    let mut record_count: usize = 0;
    let label_changed = base.label != candidate.label;
    if label_changed {
        push_change(
            &mut changes,
            &mut record_count,
            FieldChange {
                path: "label".into(),
                kind: ChangeKind::Changed,
                category: ChangeCategory::Label,
                step_id: None,
                old: json!(base.label),
                new: json!(candidate.label),
            },
        )?;
    }

    let base_by_id: BTreeMap<&str, (usize, &Step)> = base
        .steps
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), (i, s)))
        .collect();
    let cand_by_id: BTreeMap<&str, (usize, &Step)> = candidate
        .steps
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), (i, s)))
        .collect();

    let mut added_steps: Vec<String> = Vec::new();
    let mut removed_steps: Vec<String> = Vec::new();
    let mut reordered_steps: Vec<StepOrderChange> = Vec::new();
    let mut step_diffs: Vec<StepDiff> = Vec::new();

    for (bi, b_step) in base.steps.iter().enumerate() {
        let id = b_step.id.as_str();
        let b_refs = step_references(&b_step.action);
        match cand_by_id.get(id) {
            None => {
                removed_steps.push(b_step.id.clone());
                let path = format!("steps.{id}");
                let old_val = serde_json::to_value(b_step).map_err(|_| "invalid_modeling_batch")?;
                push_change(
                    &mut changes,
                    &mut record_count,
                    FieldChange {
                        path: path.clone(),
                        kind: ChangeKind::Removed,
                        category: ChangeCategory::Step,
                        step_id: Some(b_step.id.clone()),
                        old: old_val,
                        new: Value::Null,
                    },
                )?;
                step_diffs.push(StepDiff {
                    id: b_step.id.clone(),
                    status: "removed",
                    base_index: Some(bi),
                    candidate_index: None,
                    added_paths: Vec::new(),
                    removed_paths: vec![path],
                    changed_paths: Vec::new(),
                    output_name_changed: false,
                    geometry_parameter_changes: Vec::new(),
                    base_references: b_refs.clone(),
                    candidate_references: Vec::new(),
                    references_added: Vec::new(),
                    references_removed: b_refs,
                });
            }
            Some(&(ci, c_step)) => {
                if bi != ci {
                    reserve_record(&mut record_count)?;
                    reordered_steps.push(StepOrderChange {
                        id: b_step.id.clone(),
                        base_index: bi,
                        candidate_index: ci,
                    });
                }
                let start_idx = changes.len();
                compare_step(b_step, c_step, &mut changes, &mut record_count)?;
                let c_refs = step_references(&c_step.action);
                let (refs_added, refs_removed) = diff_string_lists(&b_refs, &c_refs);

                let mut added_paths = Vec::new();
                let mut removed_paths = Vec::new();
                let mut changed_paths = Vec::new();
                let mut output_name_changed = false;
                let mut geom_paths = Vec::new();
                for ch in changes.get(start_idx..).unwrap_or(&[]) {
                    match ch.kind {
                        ChangeKind::Added => added_paths.push(ch.path.clone()),
                        ChangeKind::Removed => removed_paths.push(ch.path.clone()),
                        ChangeKind::Changed => changed_paths.push(ch.path.clone()),
                    }
                    if ch.category == ChangeCategory::OutputName {
                        output_name_changed = true;
                    }
                    if ch.category == ChangeCategory::GeometryParameter {
                        geom_paths.push(ch.path.clone());
                    }
                }
                let status = if start_idx == changes.len() && bi == ci {
                    "unchanged"
                } else {
                    "changed"
                };
                step_diffs.push(StepDiff {
                    id: b_step.id.clone(),
                    status,
                    base_index: Some(bi),
                    candidate_index: Some(ci),
                    added_paths,
                    removed_paths,
                    changed_paths,
                    output_name_changed,
                    geometry_parameter_changes: geom_paths,
                    base_references: b_refs,
                    candidate_references: c_refs,
                    references_added: refs_added,
                    references_removed: refs_removed,
                });
            }
        }
    }

    for (ci, c_step) in candidate.steps.iter().enumerate() {
        let id = c_step.id.as_str();
        if base_by_id.contains_key(id) {
            continue;
        }
        added_steps.push(c_step.id.clone());
        let path = format!("steps.{id}");
        let new_val = serde_json::to_value(c_step).map_err(|_| "invalid_modeling_batch")?;
        push_change(
            &mut changes,
            &mut record_count,
            FieldChange {
                path: path.clone(),
                kind: ChangeKind::Added,
                category: ChangeCategory::Step,
                step_id: Some(c_step.id.clone()),
                old: Value::Null,
                new: new_val,
            },
        )?;
        let c_refs = step_references(&c_step.action);
        step_diffs.push(StepDiff {
            id: c_step.id.clone(),
            status: "added",
            base_index: None,
            candidate_index: Some(ci),
            added_paths: vec![path],
            removed_paths: Vec::new(),
            changed_paths: Vec::new(),
            output_name_changed: false,
            geometry_parameter_changes: Vec::new(),
            base_references: Vec::new(),
            candidate_references: c_refs.clone(),
            references_added: c_refs,
            references_removed: Vec::new(),
        });
    }

    let (base_step_refs, base_obj_uuids) = collect_batch_references(base);
    let (cand_step_refs, cand_obj_uuids) = collect_batch_references(candidate);
    let base_all_refs: BTreeSet<String> = base_step_refs
        .iter()
        .chain(base_obj_uuids.iter())
        .cloned()
        .collect();
    let cand_all_refs: BTreeSet<String> = cand_step_refs
        .iter()
        .chain(cand_obj_uuids.iter())
        .cloned()
        .collect();
    let refs_added: Vec<String> = cand_all_refs.difference(&base_all_refs).cloned().collect();
    let refs_removed: Vec<String> = base_all_refs.difference(&cand_all_refs).cloned().collect();

    let base_published: Vec<String> = base
        .steps
        .iter()
        .filter(|s| s.publish)
        .map(|s| s.id.clone())
        .collect();
    let cand_published: Vec<String> = candidate
        .steps
        .iter()
        .filter(|s| s.publish)
        .map(|s| s.id.clone())
        .collect();
    let base_pub_set: BTreeSet<&str> = base_published.iter().map(String::as_str).collect();
    let cand_pub_set: BTreeSet<&str> = cand_published.iter().map(String::as_str).collect();
    let pub_added: Vec<String> = cand_published
        .iter()
        .filter(|id| !base_pub_set.contains(id.as_str()))
        .cloned()
        .collect();
    let pub_removed: Vec<String> = base_published
        .iter()
        .filter(|id| !cand_pub_set.contains(id.as_str()))
        .cloned()
        .collect();

    let base_replaced: BTreeSet<String> = base
        .steps
        .iter()
        .filter_map(|s| s.replace.clone())
        .collect();
    let cand_replaced: BTreeSet<String> = candidate
        .steps
        .iter()
        .filter_map(|s| s.replace.clone())
        .collect();
    let rep_added: Vec<String> = cand_replaced.difference(&base_replaced).cloned().collect();
    let rep_removed: Vec<String> = base_replaced.difference(&cand_replaced).cloned().collect();
    let rep_unchanged: Vec<String> = base_replaced
        .intersection(&cand_replaced)
        .cloned()
        .collect();

    let paths: Vec<String> = changes.iter().map(|c| c.path.clone()).collect();
    let output_name_changes: Vec<String> = changes
        .iter()
        .filter(|c| c.category == ChangeCategory::OutputName)
        .map(|c| c.path.clone())
        .collect();
    let geometry_parameter_changes: Vec<String> = changes
        .iter()
        .filter(|c| c.category == ChangeCategory::GeometryParameter)
        .map(|c| c.path.clone())
        .collect();
    let identical_syntax = changes.is_empty() && reordered_steps.is_empty();

    Ok(json!({
        "read_only": true,
        "executed": false,
        "staged": false,
        "approved": false,
        "syntactic_diff_only": true,
        "geometric_equivalence_claimed": false,
        "identical_syntax": identical_syntax,
        "label_changed": label_changed,
        "paths": paths,
        "changes": changes,
        "output_name_changes": output_name_changes,
        "geometry_parameter_changes": geometry_parameter_changes,
        "added_steps": added_steps,
        "removed_steps": removed_steps,
        "reordered_steps": reordered_steps,
        "steps": step_diffs,
        "references": {
            "base_step_refs": base_step_refs.into_iter().collect::<Vec<_>>(),
            "candidate_step_refs": cand_step_refs.into_iter().collect::<Vec<_>>(),
            "base_object_uuids": base_obj_uuids.into_iter().collect::<Vec<_>>(),
            "candidate_object_uuids": cand_obj_uuids.into_iter().collect::<Vec<_>>(),
            "added": refs_added,
            "removed": refs_removed,
        },
        "published_steps": {
            "base": base_published,
            "candidate": cand_published,
            "added": pub_added,
            "removed": pub_removed,
        },
        "replaced_uuids": {
            "base": base_replaced.into_iter().collect::<Vec<_>>(),
            "candidate": cand_replaced.into_iter().collect::<Vec<_>>(),
            "added": rep_added,
            "removed": rep_removed,
            "unchanged": rep_unchanged,
        },
        "diff_record_count": record_count,
        "diff_record_limit": MAX_DIFF_RECORDS,
    }))
}

fn reserve_record(record_count: &mut usize) -> Result<(), &'static str> {
    if *record_count >= MAX_DIFF_RECORDS {
        return Err("candidate_diff_limit_exceeded");
    }
    *record_count += 1;
    Ok(())
}

fn push_change(
    changes: &mut Vec<FieldChange>,
    record_count: &mut usize,
    change: FieldChange,
) -> Result<(), &'static str> {
    reserve_record(record_count)?;
    changes.push(change);
    Ok(())
}

fn compare_step(
    base: &Step,
    candidate: &Step,
    changes: &mut Vec<FieldChange>,
    record_count: &mut usize,
) -> Result<(), &'static str> {
    let id = &base.id;
    if base.name != candidate.name {
        push_change(
            changes,
            record_count,
            FieldChange {
                path: format!("steps.{id}.name"),
                kind: ChangeKind::Changed,
                category: ChangeCategory::OutputName,
                step_id: Some(id.clone()),
                old: json!(base.name),
                new: json!(candidate.name),
            },
        )?;
    }
    if base.publish != candidate.publish {
        push_change(
            changes,
            record_count,
            FieldChange {
                path: format!("steps.{id}.publish"),
                kind: ChangeKind::Changed,
                category: ChangeCategory::Publish,
                step_id: Some(id.clone()),
                old: json!(base.publish),
                new: json!(candidate.publish),
            },
        )?;
    }
    match (&base.replace, &candidate.replace) {
        (None, Some(new_u)) => {
            push_change(
                changes,
                record_count,
                FieldChange {
                    path: format!("steps.{id}.replace"),
                    kind: ChangeKind::Added,
                    category: ChangeCategory::Replace,
                    step_id: Some(id.clone()),
                    old: Value::Null,
                    new: json!(new_u),
                },
            )?;
        }
        (Some(old_u), None) => {
            push_change(
                changes,
                record_count,
                FieldChange {
                    path: format!("steps.{id}.replace"),
                    kind: ChangeKind::Removed,
                    category: ChangeCategory::Replace,
                    step_id: Some(id.clone()),
                    old: json!(old_u),
                    new: Value::Null,
                },
            )?;
        }
        (Some(old_u), Some(new_u)) if old_u != new_u => {
            push_change(
                changes,
                record_count,
                FieldChange {
                    path: format!("steps.{id}.replace"),
                    kind: ChangeKind::Changed,
                    category: ChangeCategory::Replace,
                    step_id: Some(id.clone()),
                    old: json!(old_u),
                    new: json!(new_u),
                },
            )?;
        }
        _ => {}
    }

    let base_val = serde_json::to_value(&base.action).map_err(|_| "invalid_modeling_batch")?;
    let cand_val = serde_json::to_value(&candidate.action).map_err(|_| "invalid_modeling_batch")?;
    let base_map = base_val.as_object().ok_or("invalid_modeling_batch")?;
    let cand_map = cand_val.as_object().ok_or("invalid_modeling_batch")?;

    let base_op = base_map.get("op").and_then(Value::as_str).unwrap_or("");
    let cand_op = cand_map.get("op").and_then(Value::as_str).unwrap_or("");

    if base_op != cand_op {
        push_change(
            changes,
            record_count,
            FieldChange {
                path: format!("steps.{id}.action.op"),
                kind: ChangeKind::Changed,
                category: ChangeCategory::ActionOp,
                step_id: Some(id.clone()),
                old: json!(base_op),
                new: json!(cand_op),
            },
        )?;
    }

    let keys: BTreeSet<&str> = base_map
        .keys()
        .chain(cand_map.keys())
        .map(String::as_str)
        .filter(|k| *k != "op")
        .collect();

    for key in keys {
        let path = format!("steps.{id}.action.{key}");
        match (base_map.get(key), cand_map.get(key)) {
            (None, Some(cv)) if !cv.is_null() => {
                let category = classify_action_field(cand_op, key);
                push_change(
                    changes,
                    record_count,
                    FieldChange {
                        path,
                        kind: ChangeKind::Added,
                        category,
                        step_id: Some(id.clone()),
                        old: Value::Null,
                        new: cv.clone(),
                    },
                )?;
            }
            (Some(bv), None) if !bv.is_null() => {
                let category = classify_action_field(base_op, key);
                push_change(
                    changes,
                    record_count,
                    FieldChange {
                        path,
                        kind: ChangeKind::Removed,
                        category,
                        step_id: Some(id.clone()),
                        old: bv.clone(),
                        new: Value::Null,
                    },
                )?;
            }
            (Some(bv), Some(cv)) => {
                let category = classify_action_field(cand_op, key);
                if bv.is_null() && cv.is_null() {
                    continue;
                }
                if bv.is_null() {
                    push_change(
                        changes,
                        record_count,
                        FieldChange {
                            path,
                            kind: ChangeKind::Added,
                            category,
                            step_id: Some(id.clone()),
                            old: Value::Null,
                            new: cv.clone(),
                        },
                    )?;
                } else if cv.is_null() {
                    push_change(
                        changes,
                        record_count,
                        FieldChange {
                            path,
                            kind: ChangeKind::Removed,
                            category,
                            step_id: Some(id.clone()),
                            old: bv.clone(),
                            new: Value::Null,
                        },
                    )?;
                } else if base_op == cand_op && is_sequence_field(base_op, key) {
                    compare_sequence_field(id, &path, category, bv, cv, changes, record_count)?;
                } else if !values_equal_strict(bv, cv) {
                    push_change(
                        changes,
                        record_count,
                        FieldChange {
                            path,
                            kind: ChangeKind::Changed,
                            category,
                            step_id: Some(id.clone()),
                            old: bv.clone(),
                            new: cv.clone(),
                        },
                    )?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_sequence_field(op: &str, key: &str) -> bool {
    matches!(
        (op, key),
        ("curve" | "nurbs" | "nurbs_surface", "points")
            | ("nurbs", "knots")
            | ("nurbs_surface", "knots_u" | "knots_v")
            | ("loft", "sections")
            | ("join", "sources")
            | ("bevel", "edges")
            | ("split_curve", "parameters")
            | ("create_group" | "create_block", "object_ids")
            | ("update_group", "add" | "remove")
            | ("command", "points" | "objects")
    )
}

fn compare_sequence_field(
    step_id: &str,
    base_path: &str,
    category: ChangeCategory,
    base: &Value,
    candidate: &Value,
    changes: &mut Vec<FieldChange>,
    record_count: &mut usize,
) -> Result<(), &'static str> {
    let (Some(ba), Some(ca)) = (base.as_array(), candidate.as_array()) else {
        if !values_equal_strict(base, candidate) {
            push_change(
                changes,
                record_count,
                FieldChange {
                    path: base_path.into(),
                    kind: ChangeKind::Changed,
                    category,
                    step_id: Some(step_id.into()),
                    old: base.clone(),
                    new: candidate.clone(),
                },
            )?;
        }
        return Ok(());
    };
    let max_len = ba.len().max(ca.len());
    for i in 0..max_len {
        let elem_path = format!("{base_path}[{i}]");
        match (ba.get(i), ca.get(i)) {
            (Some(bv), Some(cv)) => {
                // For 2D control-point grids (NurbsSurface points), recurse one level.
                if bv
                    .as_array()
                    .is_some_and(|row| row.first().is_some_and(Value::is_array))
                    && cv
                        .as_array()
                        .is_some_and(|row| row.first().is_some_and(Value::is_array))
                {
                    compare_sequence_field(
                        step_id,
                        &elem_path,
                        category,
                        bv,
                        cv,
                        changes,
                        record_count,
                    )?;
                } else if !values_equal_strict(bv, cv) {
                    push_change(
                        changes,
                        record_count,
                        FieldChange {
                            path: elem_path,
                            kind: ChangeKind::Changed,
                            category,
                            step_id: Some(step_id.into()),
                            old: bv.clone(),
                            new: cv.clone(),
                        },
                    )?;
                }
            }
            (None, Some(cv)) => {
                push_change(
                    changes,
                    record_count,
                    FieldChange {
                        path: elem_path,
                        kind: ChangeKind::Added,
                        category,
                        step_id: Some(step_id.into()),
                        old: Value::Null,
                        new: cv.clone(),
                    },
                )?;
            }
            (Some(bv), None) => {
                push_change(
                    changes,
                    record_count,
                    FieldChange {
                        path: elem_path,
                        kind: ChangeKind::Removed,
                        category,
                        step_id: Some(step_id.into()),
                        old: bv.clone(),
                        new: Value::Null,
                    },
                )?;
            }
            (None, None) => {}
        }
    }
    Ok(())
}

fn classify_action_field(op: &str, key: &str) -> ChangeCategory {
    match (op, key) {
        (
            "attributes" | "create_layer" | "update_layer" | "create_group" | "create_block",
            "name",
        ) => ChangeCategory::OutputName,
        ("attributes", "layer_id" | "color" | "visible" | "user_text")
        | ("create_layer", "parent_id" | "color")
        | ("update_layer", "layer_id" | "color" | "visible" | "locked" | "make_current")
        | ("document_settings", _) => ChangeCategory::Attribute,
        (
            _,
            "source" | "left" | "right" | "cutter" | "sections" | "sources" | "object_ids"
            | "objects" | "group_id" | "add" | "remove" | "step_id",
        ) => ChangeCategory::Reference,
        _ => ChangeCategory::GeometryParameter,
    }
}

/// Strict equality that preserves numeric types (integer vs float, bool vs
/// number) and IEEE-754 signed zero / signed values.
fn values_equal_strict(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => {
            if let (Some(xu), Some(yu)) = (x.as_u64(), y.as_u64()) {
                xu == yu
            } else if let (Some(xi), Some(yi)) = (x.as_i64(), y.as_i64()) {
                xi == yi
            } else if x.is_f64() && y.is_f64() {
                match (x.as_f64(), y.as_f64()) {
                    (Some(xf), Some(yf)) => xf.to_bits() == yf.to_bits(),
                    _ => false,
                }
            } else {
                false
            }
        }
        (Value::Array(xs), Value::Array(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| values_equal_strict(x, y))
        }
        (Value::Object(xs), Value::Object(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .all(|(k, xv)| ys.get(k).is_some_and(|yv| values_equal_strict(xv, yv)))
        }
        _ => false,
    }
}

fn step_references(action: &Action) -> Vec<String> {
    action.references().into_iter().map(str::to_owned).collect()
}

fn diff_string_lists(base: &[String], candidate: &[String]) -> (Vec<String>, Vec<String>) {
    let b_set: BTreeSet<&str> = base.iter().map(String::as_str).collect();
    let c_set: BTreeSet<&str> = candidate.iter().map(String::as_str).collect();
    let added = c_set.difference(&b_set).map(|s| (*s).to_owned()).collect();
    let removed = b_set.difference(&c_set).map(|s| (*s).to_owned()).collect();
    (added, removed)
}

fn collect_batch_references(batch: &Batch) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut step_refs = BTreeSet::new();
    let mut obj_uuids = BTreeSet::new();
    for step in &batch.steps {
        for r in step.action.references() {
            if catalog::uuid(r) {
                obj_uuids.insert(r.to_owned());
            } else {
                step_refs.insert(r.to_owned());
            }
        }
    }
    (step_refs, obj_uuids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle_batch(radius: f64, name: &str) -> Batch {
        Batch {
            label: "circle rev".into(),
            steps: vec![Step {
                id: "s".into(),
                name: name.into(),
                publish: true,
                replace: None,
                action: Action::Circle {
                    center: [0.0, 0.0, 0.0],
                    radius,
                },
            }],
        }
    }

    #[test]
    fn circle_radius_change_reports_exact_path_and_values() {
        let diff = compare(&circle_batch(2.0, "Rim"), &circle_batch(3.0, "Rim")).unwrap();
        assert_eq!(diff["read_only"], true);
        assert_eq!(diff["executed"], false);
        assert_eq!(diff["staged"], false);
        assert_eq!(diff["approved"], false);
        assert_eq!(diff["syntactic_diff_only"], true);
        assert_eq!(diff["geometric_equivalence_claimed"], false);
        assert_eq!(diff["identical_syntax"], false);
        assert_eq!(diff["paths"], json!(["steps.s.action.radius"]));
        assert_eq!(
            diff["geometry_parameter_changes"],
            json!(["steps.s.action.radius"])
        );
        assert_eq!(diff["output_name_changes"], json!([]));
        assert_eq!(diff["changes"][0]["old"], json!(2.0));
        assert_eq!(diff["changes"][0]["new"], json!(3.0));
    }

    #[test]
    fn output_name_change_leaves_geometry_parameter_changes_empty() {
        let diff = compare(&circle_batch(2.0, "Rim A"), &circle_batch(2.0, "Rim B")).unwrap();
        assert_eq!(diff["paths"], json!(["steps.s.name"]));
        assert_eq!(diff["output_name_changes"], json!(["steps.s.name"]));
        assert_eq!(diff["geometry_parameter_changes"], json!([]));
    }

    #[test]
    fn signed_zero_and_numeric_types_are_preserved() {
        assert!(!values_equal_strict(&json!(-0.0_f64), &json!(0.0_f64)));
        assert!(!values_equal_strict(&json!(2_u64), &json!(2.0_f64)));
        assert!(!values_equal_strict(&json!(true), &json!(1_u64)));
        assert!(values_equal_strict(&json!(-5.0_f64), &json!(-5.0_f64)));
    }
}
