//! Read-only object reconciliation report for stale resume capsules.
//!
//! OURS: On a stale `ResumeCapsule` v1, this module produces a bounded,
//! read-only diagnostic report comparing retained committed object IDs and
//! receipt provenance against explicitly authorized current document reads.
//! It NEVER imports stale authority, NEVER auto-replays edits, NEVER bypasses
//! `ResumeCapsule::validate_for_resume`, and NEVER treats UUID equality alone
//! as proof of unchanged geometry.

use crate::{
    catalog, evidence_contract,
    resume_capsule::{
        MAX_CAPSULE_BYTES, MAX_COMMITTED_OBJECTS, MAX_EXISTING_OBJECTS, ReceiptSource,
        ResumeCapsule, ResumeDocumentState,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const SCHEMA: &str = "narwhal.ai.resume_reconciliation.v1";
pub const VERSION: u32 = 1;
pub const MAX_REPORT_BYTES: usize = 12_288;
pub const MAX_OBJECT_OBSERVATIONS: usize = MAX_COMMITTED_OBJECTS;
pub const MAX_PRIOR_BASELINES: usize = MAX_COMMITTED_OBJECTS;
pub const MAX_READ_BUDGET: usize = MAX_COMMITTED_OBJECTS;
pub const MAX_NAME_BYTES: usize = 128;
pub const MAX_TYPE_BYTES: usize = 64;
pub const MAX_FACE_TYPE_KEYS: usize = 32;
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";
const GEOMETRY_TOLERANCE: f64 = 1e-6;

/// Bounded current or prior exact geometry facts used for reconciliation.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ObservedGeometry {
    #[serde(default)]
    pub geometry_type: Option<String>,
    #[serde(default)]
    pub bounds: Option<[[f64; 3]; 2]>,
    #[serde(default)]
    pub solid: Option<bool>,
    #[serde(default)]
    pub airtight: Option<bool>,
    #[serde(default)]
    pub volume: Option<f64>,
    #[serde(default)]
    pub face_types: Option<BTreeMap<String, u32>>,
    #[serde(default)]
    pub recipe_kind: Option<String>,
}

/// Trusted-host observation of one current object UUID (composed from bounded existence + `inspect_object`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CurrentObjectObservation {
    pub object_id: String,
    pub available: bool,
    #[serde(default)]
    pub present_in_document: Option<bool>,
    #[serde(default)]
    pub unavailable_reason: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub layer_id: Option<String>,
    #[serde(default)]
    pub visible: Option<bool>,
    #[serde(default)]
    pub geometry: Option<ObservedGeometry>,
}

/// Optional comparable prior baseline recorded by a trusted host/session.
/// `ResumeCapsule` v1 does not store object measurements or names; callers must
/// never fabricate baselines that were not actually recorded.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PriorObjectBaseline {
    pub object_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub geometry: Option<ObservedGeometry>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationCategory {
    Present,
    Missing,
    Changed,
    Unverifiable,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ObjectReconciliationEntry {
    pub object_id: String,
    pub call_id: String,
    pub step_id: Option<String>,
    pub operation: String,
    pub undo_serial: Option<u64>,
    pub category: ReconciliationCategory,
    pub present_in_document: Option<bool>,
    pub read_completed: bool,
    pub comparable_baseline_present: bool,
    pub geometry_unchanged_proven: bool,
    pub currently_named: Option<String>,
    pub previously_named: Option<String>,
    pub observed_changes: Vec<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReceiptReconciliationEntry {
    pub call_id: String,
    pub tool: String,
    pub source: ReceiptSource,
    pub applied: bool,
    pub undo_performed: bool,
    pub undo_serial: Option<u64>,
    pub confirmed: bool,
    pub historical_only: bool,
    pub newly_executed: bool,
    pub newly_exported_file: bool,
    pub object_ids: Vec<String>,
    pub object_categories: BTreeMap<String, ReconciliationCategory>,
    pub note: String,
}

/// Document-level comparison metadata. Never exposes raw local digest values.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocumentComparison {
    pub document_context: String,
    pub document_context_matched: bool,
    pub fingerprint_matched: Option<bool>,
    pub units_matched: Option<bool>,
    pub undo_serial_matched: Option<bool>,
    pub current_read_verified: bool,
    pub existing_object_ids_complete: bool,
    pub authoritative_content_revision_available: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReconciliationSummary {
    pub total_committed_objects: usize,
    pub present: usize,
    pub missing: usize,
    pub changed: usize,
    pub unverifiable: usize,
    pub read_budget: usize,
    pub reads_attempted: usize,
    pub unresolved_due_to_budget: usize,
    pub read_budget_truncated: bool,
    pub historical_receipts: usize,
    pub historical_export_receipts: usize,
}

/// Bounded, read-only reconciliation report explaining a stale resume refusal.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ResumeReconciliationReport {
    pub schema: String,
    pub version: u32,
    pub read_only: bool,
    pub resumed: bool,
    pub stale: bool,
    pub resume_refusal_preserved: bool,
    pub resume_refusal_code: Option<String>,
    pub authority_carried: bool,
    pub live_tickets_granted: bool,
    pub build_authority_granted: bool,
    pub image_consent_granted: bool,
    pub export_consent_granted: bool,
    pub edits_replayed: bool,
    pub requires_fresh_plan_and_authority: bool,
    pub document: DocumentComparison,
    pub summary: ReconciliationSummary,
    pub objects: Vec<ObjectReconciliationEntry>,
    pub receipts: Vec<ReceiptReconciliationEntry>,
    pub evidence_capabilities: Value,
}

/// Parsed and validated provider/MCP tool arguments for `narwhal_reconcile_resume`.
#[derive(Clone, Debug)]
pub struct ToolRequest {
    pub capsule_json: String,
    pub capsule: ResumeCapsule,
    pub read_budget: usize,
}

pub fn tool_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "capsule_json": {
                "type": "string",
                "minLength": 2,
                "maxLength": MAX_CAPSULE_BYTES
            },
            "read_budget": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_READ_BUDGET
            }
        },
        "required": ["capsule_json"],
        "additionalProperties": false
    })
}

pub fn parse_tool_request(args: &Map<String, Value>) -> Result<ToolRequest, &'static str> {
    if args
        .keys()
        .any(|key| key != "capsule_json" && key != "read_budget")
    {
        return Err("invalid_reconciliation_arguments");
    }
    let capsule_json = args
        .get("capsule_json")
        .and_then(Value::as_str)
        .ok_or("invalid_reconciliation_arguments")?;
    let read_budget = match args.get("read_budget") {
        None => MAX_READ_BUDGET,
        Some(value) => {
            let n = value.as_u64().ok_or("invalid_reconciliation_arguments")?;
            let n = usize::try_from(n).map_err(|_| "invalid_reconciliation_arguments")?;
            if !(1..=MAX_READ_BUDGET).contains(&n) {
                return Err("reconcile_budget_invalid");
            }
            n
        }
    };
    let capsule = ResumeCapsule::parse_json(capsule_json)?;
    Ok(ToolRequest {
        capsule_json: capsule_json.to_owned(),
        capsule,
        read_budget,
    })
}

pub fn validate_tool_arguments(args: &Map<String, Value>) -> Result<(), &'static str> {
    parse_tool_request(args).map(|_| ())
}

fn valid_non_nil_uuid(id: &str) -> bool {
    catalog::uuid(id) && !id.eq_ignore_ascii_case(NIL_UUID)
}

fn valid_bounded_text(value: &str, max_bytes: usize) -> bool {
    value.len() <= max_bytes && !value.chars().any(char::is_control)
}

fn normalize_name(name: Option<&str>) -> Option<String> {
    name.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl ObservedGeometry {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self
            .geometry_type
            .as_deref()
            .is_some_and(|s| s.is_empty() || !valid_bounded_text(s, MAX_TYPE_BYTES))
        {
            return Err("reconcile_invalid_observation");
        }
        if self
            .recipe_kind
            .as_deref()
            .is_some_and(|s| s.is_empty() || !valid_bounded_text(s, MAX_TYPE_BYTES))
        {
            return Err("reconcile_invalid_observation");
        }
        if let Some(bounds) = &self.bounds {
            let invalid = bounds
                .iter()
                .flatten()
                .any(|v| !v.is_finite() || v.abs() > 1e9)
                || (0..3).any(|i| bounds[0][i] > bounds[1][i]);
            if invalid {
                return Err("reconcile_invalid_observation");
            }
        }
        if let Some(volume) = self.volume
            && (!volume.is_finite() || !(0.0..=1e18).contains(&volume))
        {
            return Err("reconcile_invalid_observation");
        }
        if let Some(face_types) = &self.face_types {
            if face_types.len() > MAX_FACE_TYPE_KEYS {
                return Err("reconcile_invalid_observation");
            }
            for key in face_types.keys() {
                if key.is_empty() || !valid_bounded_text(key, 32) {
                    return Err("reconcile_invalid_observation");
                }
            }
        }
        Ok(())
    }
}

impl CurrentObjectObservation {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_non_nil_uuid(&self.object_id) {
            return Err("reconcile_invalid_observation");
        }
        if self
            .name
            .as_deref()
            .is_some_and(|n| !valid_bounded_text(n, MAX_NAME_BYTES))
        {
            return Err("reconcile_invalid_observation");
        }
        if self
            .layer_id
            .as_deref()
            .is_some_and(|id| !catalog::uuid(id))
        {
            return Err("reconcile_invalid_observation");
        }
        if self
            .unavailable_reason
            .as_deref()
            .is_some_and(|r| r.is_empty() || !valid_bounded_text(r, MAX_TYPE_BYTES))
        {
            return Err("reconcile_invalid_observation");
        }
        if self.available
            && (self.unavailable_reason.is_some() || self.present_in_document == Some(false))
        {
            return Err("reconcile_invalid_observation");
        }
        if !self.available && self.geometry.is_some() {
            return Err("reconcile_invalid_observation");
        }
        if !self.available
            && self.present_in_document == Some(false)
            && self
                .unavailable_reason
                .as_deref()
                .is_some_and(|r| r != "object_not_found")
        {
            return Err("reconcile_invalid_observation");
        }
        if let Some(geom) = &self.geometry {
            geom.validate()?;
        }
        Ok(())
    }
}

impl PriorObjectBaseline {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_non_nil_uuid(&self.object_id) {
            return Err("reconcile_invalid_baseline");
        }
        if self
            .name
            .as_deref()
            .is_some_and(|n| !valid_bounded_text(n, MAX_NAME_BYTES))
        {
            return Err("reconcile_invalid_baseline");
        }
        if let Some(geom) = &self.geometry {
            geom.validate().map_err(|_| "reconcile_invalid_baseline")?;
        }
        Ok(())
    }
}

fn compare_geometry(prior: &ObservedGeometry, current: &ObservedGeometry) -> Vec<String> {
    let mut diffs = Vec::new();
    if let (Some(a), Some(b)) = (&prior.geometry_type, &current.geometry_type)
        && a != b
    {
        diffs.push("geometry_type_changed".into());
    }
    if let (Some(a), Some(b)) = (&prior.recipe_kind, &current.recipe_kind)
        && a != b
    {
        diffs.push("geometry_recipe_kind_changed".into());
    }
    if let (Some(a), Some(b)) = (prior.solid, current.solid)
        && a != b
    {
        diffs.push("geometry_solid_changed".into());
    }
    if let (Some(a), Some(b)) = (prior.airtight, current.airtight)
        && a != b
    {
        diffs.push("geometry_airtight_changed".into());
    }
    if let (Some(a), Some(b)) = (&prior.face_types, &current.face_types)
        && a != b
    {
        diffs.push("geometry_face_types_changed".into());
    }
    if let (Some(a), Some(b)) = (&prior.bounds, &current.bounds) {
        let bounds_differ = (0..2).any(|corner| {
            (0..3).any(|axis| (a[corner][axis] - b[corner][axis]).abs() > GEOMETRY_TOLERANCE)
        });
        if bounds_differ {
            diffs.push("geometry_bounds_changed".into());
        }
    }
    if let (Some(a), Some(b)) = (prior.volume, current.volume) {
        let scale = a.abs().max(b.abs()).max(1.0);
        if (a - b).abs() > GEOMETRY_TOLERANCE * scale {
            diffs.push("geometry_volume_changed".into());
        }
    }
    diffs
}

fn classify_present_object(
    obs: &CurrentObjectObservation,
    baseline: Option<&PriorObjectBaseline>,
) -> (ReconciliationCategory, bool, Vec<String>, &'static str) {
    let current_name = normalize_name(obs.name.as_deref());
    let Some(base) = baseline else {
        return (
            ReconciliationCategory::Unverifiable,
            false,
            Vec::new(),
            "no_comparable_baseline",
        );
    };

    let mut changes = Vec::new();
    let prior_name = normalize_name(base.name.as_deref());
    let has_comparable_name = prior_name.is_some();
    if let Some(ref prev) = prior_name
        && current_name.as_deref() != Some(prev.as_str())
    {
        changes.push("name_changed".into());
    }

    let has_comparable_geometry = match (&base.geometry, &obs.geometry) {
        (Some(prior_geom), Some(current_geom)) => {
            changes.extend(compare_geometry(prior_geom, current_geom));
            true
        }
        _ => false,
    };

    if !changes.is_empty() {
        return (
            ReconciliationCategory::Changed,
            true,
            changes,
            "observed_change_against_baseline",
        );
    }

    if has_comparable_geometry {
        return (
            ReconciliationCategory::Present,
            true,
            Vec::new(),
            "present_matches_comparable_baseline_revision_unverifiable",
        );
    }

    (
        ReconciliationCategory::Unverifiable,
        has_comparable_name,
        Vec::new(),
        "no_comparable_geometry_baseline",
    )
}

fn classify_unavailable_observation(
    obs: &CurrentObjectObservation,
    in_existing_set: bool,
) -> (ReconciliationCategory, Option<bool>, bool, String) {
    // A known-existing object whose detail read failed must remain Unverifiable.
    if in_existing_set || obs.present_in_document == Some(true) {
        let reason = match obs.unavailable_reason.as_deref() {
            None | Some("object_not_found") => "uuid_present_without_current_inspection".to_owned(),
            Some(other) => other.to_owned(),
        };
        return (
            ReconciliationCategory::Unverifiable,
            Some(true),
            false,
            reason,
        );
    }
    if matches!(
        obs.unavailable_reason.as_deref(),
        None | Some("object_not_found")
    ) {
        return (
            ReconciliationCategory::Missing,
            Some(false),
            true,
            "object_not_found".to_owned(),
        );
    }
    (
        ReconciliationCategory::Unverifiable,
        None,
        false,
        obs.unavailable_reason
            .clone()
            .unwrap_or_else(|| "object_inspection_failed".to_owned()),
    )
}

fn classify_unobserved_object(
    in_existing_set: bool,
    scan_proven_complete: bool,
    scan_explicitly_incomplete: bool,
) -> (ReconciliationCategory, Option<bool>, bool, &'static str) {
    if in_existing_set {
        return (
            ReconciliationCategory::Unverifiable,
            Some(true),
            false,
            "uuid_present_without_current_inspection",
        );
    }
    if scan_proven_complete {
        return (
            ReconciliationCategory::Missing,
            Some(false),
            true,
            "missing_from_current_document",
        );
    }
    (
        ReconciliationCategory::Unverifiable,
        None,
        false,
        if scan_explicitly_incomplete {
            "incomplete_object_scan_cannot_infer_missing"
        } else {
            "existence_unverified_without_observation"
        },
    )
}

/// Produce a bounded, read-only reconciliation report comparing a validated
/// `ResumeCapsule` against explicitly authorized current document reads.
///
/// Refuses invalid capsules, unverified reads, cross-document sessions,
/// invalid observations/baselines, and invalid read budgets. Never bypasses
/// `ResumeCapsule::validate_for_resume` or grants any authority.
pub fn reconcile(
    capsule: &ResumeCapsule,
    current: &ResumeDocumentState,
    observations: &[CurrentObjectObservation],
    prior_baselines: &[PriorObjectBaseline],
    read_budget: Option<usize>,
) -> Result<ResumeReconciliationReport, &'static str> {
    capsule.validate()?;
    current.validate()?;
    if !current.current_read_verified {
        return Err("resume_current_read_required");
    }
    if current.document_context != capsule.document.document_context {
        return Err("resume_document_context_mismatch");
    }

    let budget = match read_budget {
        None => MAX_READ_BUDGET,
        Some(n) if (1..=MAX_READ_BUDGET).contains(&n) => n,
        Some(_) => return Err("reconcile_budget_invalid"),
    };

    if observations.len() > MAX_OBJECT_OBSERVATIONS {
        return Err("reconcile_invalid_observation");
    }
    let mut obs_map: HashMap<String, &CurrentObjectObservation> =
        HashMap::with_capacity(observations.len());
    for obs in observations {
        obs.validate()?;
        if obs_map
            .insert(obs.object_id.to_ascii_lowercase(), obs)
            .is_some()
        {
            return Err("reconcile_invalid_observation");
        }
    }

    if prior_baselines.len() > MAX_PRIOR_BASELINES {
        return Err("reconcile_invalid_baseline");
    }
    let mut baseline_map: HashMap<String, &PriorObjectBaseline> =
        HashMap::with_capacity(prior_baselines.len());
    for base in prior_baselines {
        base.validate()?;
        if baseline_map
            .insert(base.object_id.to_ascii_lowercase(), base)
            .is_some()
        {
            return Err("reconcile_invalid_baseline");
        }
    }

    // Preserve validate_for_resume verbatim: reconciliation explains refusal, never bypasses it.
    let resume_check = capsule.validate_for_resume(current);
    let (stale, resume_refusal_code) = match resume_check {
        Ok(()) => (false, None),
        Err(code) => (true, Some(code.to_owned())),
    };

    let existing_set: HashSet<String> = current
        .existing_object_ids
        .iter()
        .map(|id| id.to_ascii_lowercase())
        .collect();
    let scan_explicitly_incomplete = current.existing_object_ids_complete == Some(false)
        || current.existing_object_ids.len() >= MAX_EXISTING_OBJECTS;
    let scan_proven_complete =
        current.existing_object_ids_complete == Some(true) && !scan_explicitly_incomplete;

    let mut object_entries = Vec::with_capacity(capsule.committed_objects.len());
    let mut category_by_id: HashMap<String, ReconciliationCategory> =
        HashMap::with_capacity(capsule.committed_objects.len());
    let mut present = 0usize;
    let mut missing = 0usize;
    let mut changed = 0usize;
    let mut unverifiable = 0usize;
    let mut reads_attempted = 0usize;
    let mut unresolved_due_to_budget = 0usize;

    for (idx, obj) in capsule.committed_objects.iter().enumerate() {
        let lower_id = obj.object_id.to_ascii_lowercase();
        let baseline = baseline_map.get(&lower_id).copied();
        let previously_named = baseline.and_then(|b| normalize_name(b.name.as_deref()));

        let entry = if idx >= budget {
            unresolved_due_to_budget += 1;
            ObjectReconciliationEntry {
                object_id: obj.object_id.clone(),
                call_id: obj.call_id.clone(),
                step_id: obj.step_id.clone(),
                operation: obj.operation.clone(),
                undo_serial: obj.undo_serial,
                category: ReconciliationCategory::Unverifiable,
                present_in_document: None,
                read_completed: false,
                comparable_baseline_present: baseline.is_some(),
                geometry_unchanged_proven: false,
                currently_named: None,
                previously_named,
                observed_changes: Vec::new(),
                reason: "read_budget_exceeded".into(),
            }
        } else {
            reads_attempted += 1;
            let in_existing_set = existing_set.contains(&lower_id);
            match obs_map.get(&lower_id).copied() {
                Some(obs) if !obs.available => {
                    let (category, present_in_document, read_completed, reason) =
                        classify_unavailable_observation(obs, in_existing_set);
                    ObjectReconciliationEntry {
                        object_id: obj.object_id.clone(),
                        call_id: obj.call_id.clone(),
                        step_id: obj.step_id.clone(),
                        operation: obj.operation.clone(),
                        undo_serial: obj.undo_serial,
                        category,
                        present_in_document,
                        read_completed,
                        comparable_baseline_present: baseline.is_some(),
                        geometry_unchanged_proven: false,
                        currently_named: None,
                        previously_named,
                        observed_changes: Vec::new(),
                        reason,
                    }
                }
                Some(obs) => {
                    let (category, comparable_baseline_present, observed_changes, reason) =
                        classify_present_object(obs, baseline);
                    ObjectReconciliationEntry {
                        object_id: obj.object_id.clone(),
                        call_id: obj.call_id.clone(),
                        step_id: obj.step_id.clone(),
                        operation: obj.operation.clone(),
                        undo_serial: obj.undo_serial,
                        category,
                        present_in_document: Some(true),
                        read_completed: true,
                        comparable_baseline_present,
                        geometry_unchanged_proven: false,
                        currently_named: normalize_name(obs.name.as_deref()),
                        previously_named,
                        observed_changes,
                        reason: reason.into(),
                    }
                }
                None => {
                    let (category, present_in_document, read_completed, reason) =
                        classify_unobserved_object(
                            in_existing_set,
                            scan_proven_complete,
                            scan_explicitly_incomplete,
                        );
                    ObjectReconciliationEntry {
                        object_id: obj.object_id.clone(),
                        call_id: obj.call_id.clone(),
                        step_id: obj.step_id.clone(),
                        operation: obj.operation.clone(),
                        undo_serial: obj.undo_serial,
                        category,
                        present_in_document,
                        read_completed,
                        comparable_baseline_present: baseline.is_some(),
                        geometry_unchanged_proven: false,
                        currently_named: None,
                        previously_named,
                        observed_changes: Vec::new(),
                        reason: reason.into(),
                    }
                }
            }
        };

        match entry.category {
            ReconciliationCategory::Present => present += 1,
            ReconciliationCategory::Missing => missing += 1,
            ReconciliationCategory::Changed => changed += 1,
            ReconciliationCategory::Unverifiable => unverifiable += 1,
        }
        category_by_id.insert(lower_id, entry.category);
        object_entries.push(entry);
    }

    let mut receipt_entries = Vec::with_capacity(capsule.receipts.len());
    let mut historical_export_receipts = 0usize;
    for receipt in &capsule.receipts {
        if receipt.source == ReceiptSource::LocalExport {
            historical_export_receipts += 1;
        }
        let mut object_categories = BTreeMap::new();
        for oid in &receipt.object_ids {
            let lower = oid.to_ascii_lowercase();
            let cat = if let Some(cat) = category_by_id.get(&lower).copied() {
                cat
            } else if let Some(obs) = obs_map.get(&lower).copied() {
                if !obs.available {
                    classify_unavailable_observation(obs, existing_set.contains(&lower)).0
                } else {
                    classify_present_object(obs, baseline_map.get(&lower).copied()).0
                }
            } else {
                classify_unobserved_object(
                    existing_set.contains(&lower),
                    scan_proven_complete,
                    scan_explicitly_incomplete,
                )
                .0
            };
            object_categories.insert(oid.clone(), cat);
        }
        let note = match receipt.source {
            ReceiptSource::LocalExport => "historical_export_receipt_not_newly_exported",
            _ => "historical_receipt_provenance_only",
        };
        receipt_entries.push(ReceiptReconciliationEntry {
            call_id: receipt.call_id.clone(),
            tool: receipt.tool.clone(),
            source: receipt.source,
            applied: receipt.applied,
            undo_performed: receipt.undo_performed,
            undo_serial: receipt.undo_serial,
            confirmed: receipt.confirmed,
            historical_only: true,
            newly_executed: false,
            newly_exported_file: false,
            object_ids: receipt.object_ids.clone(),
            object_categories,
            note: note.into(),
        });
    }

    let document = DocumentComparison {
        document_context: current.document_context.clone(),
        document_context_matched: true,
        fingerprint_matched: capsule
            .document
            .document_fingerprint
            .as_deref()
            .map(|fp| fp == current.document_fingerprint),
        units_matched: capsule
            .document
            .units
            .as_deref()
            .map(|u| u == current.units),
        undo_serial_matched: capsule
            .document
            .undo_top_serial
            .map(|s| current.undo_top_serial == Some(s)),
        current_read_verified: true,
        existing_object_ids_complete: scan_proven_complete,
        authoritative_content_revision_available: false,
    };

    let summary = ReconciliationSummary {
        total_committed_objects: capsule.committed_objects.len(),
        present,
        missing,
        changed,
        unverifiable,
        read_budget: budget,
        reads_attempted,
        unresolved_due_to_budget,
        read_budget_truncated: unresolved_due_to_budget > 0,
        historical_receipts: receipt_entries.len(),
        historical_export_receipts,
    };

    let report = ResumeReconciliationReport {
        schema: SCHEMA.into(),
        version: VERSION,
        read_only: true,
        resumed: false,
        stale,
        resume_refusal_preserved: true,
        resume_refusal_code,
        authority_carried: false,
        live_tickets_granted: false,
        build_authority_granted: false,
        image_consent_granted: false,
        export_consent_granted: false,
        edits_replayed: false,
        requires_fresh_plan_and_authority: true,
        document,
        summary,
        objects: object_entries,
        receipts: receipt_entries,
        evidence_capabilities: evidence_contract::capabilities(),
    };

    let encoded_len = serde_json::to_vec(&report)
        .map_err(|_| "reconcile_report_size_budget")?
        .len();
    if encoded_len > MAX_REPORT_BYTES {
        return Err("reconcile_report_size_budget");
    }
    Ok(report)
}
