//! OURS: phase-aware error-receipt validation and dependency-blocked step reports.
//! Validates host publication error receipts without rebuilding rollback or adding
//! automatic repair/retry. Missing or contradictory restoration evidence always
//! degrades to `rollback_unconfirmed` with `applied: null` and `retry_safe: false`.
use crate::modeling::Batch;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const MAX_CODE_BYTES: usize = 96;
const MAX_GUIDANCE_BYTES: usize = 512;
const MAX_DOCUMENT_SESSION_BYTES: usize = 256;
const MAX_UNITS_BYTES: usize = 64;
const FINGERPRINT_HEX_LEN: usize = 64;
const MAX_REVISION_BYTES: usize = 4_096;
const MAX_RECEIPT_BYTES: usize = 48_000;
const UNCONFIRMED_GUIDANCE: &str = "Rollback is unconfirmed and document state is unknown; inspect current objects before taking any action. Never replay this ticket.";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionPhase {
    Preparing,
    DisplayPreparing,
    Publishing,
    Undo,
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RollbackState {
    RollbackConfirmed,
    RollbackUnconfirmed,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    PreparedNotPublished,
    RolledBack,
    RollbackUnconfirmed,
    Failed,
    Blocked,
    NotExecuted,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StepFeedbackEntry {
    pub step_id: String,
    pub name: String,
    pub publish: bool,
    pub status: StepStatus,
    pub blocked_by: Option<String>,
    pub direct_dependencies: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StepReport {
    pub failed_step: Option<String>,
    pub phase: ExecutionPhase,
    pub rollback_state: RollbackState,
    pub untouched_descendants: Vec<String>,
    pub not_executed_steps: Vec<String>,
    pub steps: Vec<StepFeedbackEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RawRevision {
    #[serde(default)]
    pub document_session: Option<String>,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub units: Option<String>,
    #[serde(default)]
    pub undo_top_serial: Option<u64>,
    #[serde(default)]
    pub available: Option<bool>,
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RedactedRevision {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_top_serial: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RawErrorReceipt {
    pub code: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub phase: Option<ExecutionPhase>,
    #[serde(default)]
    pub failed_step: Option<String>,
    #[serde(default)]
    pub applied: Option<bool>,
    #[serde(default)]
    pub rollback_confirmed: Option<bool>,
    // Typed compatibility with the canonical partial-publication publisher.
    #[serde(default)]
    pub rolled_back: Option<bool>,
    #[serde(default)]
    pub rollback_state: Option<RollbackState>,
    #[serde(default)]
    pub retry_safe: Option<bool>,
    #[serde(default)]
    pub guidance: Option<String>,
    #[serde(default)]
    pub before_revision: Option<RawRevision>,
    #[serde(default)]
    pub after_revision: Option<RawRevision>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedErrorReceipt {
    pub code: String,
    pub reason: Option<String>,
    pub phase: ExecutionPhase,
    pub rollback_state: RollbackState,
    pub rollback_confirmed: bool,
    pub applied: Option<bool>,
    pub retry_safe: bool,
    pub step_report: StepReport,
    pub local_before_fingerprint: Option<String>,
    pub local_after_fingerprint: Option<String>,
    pub output: Value,
}

fn valid_named_code(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_CODE_BYTES
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn contains_path_like(text: &str) -> bool {
    if text.contains('\\')
        || text.contains("file://")
        || text.contains("http://")
        || text.contains("https://")
        || text.contains("../")
        || text.contains("./")
    {
        return true;
    }
    let bytes = text.as_bytes();
    for pair in bytes.windows(3) {
        if let (Some(&drive), Some(&colon), Some(&sep)) = (pair.first(), pair.get(1), pair.get(2))
            && drive.is_ascii_alphabetic()
            && colon == b':'
            && (sep == b'/' || sep == b'\\')
        {
            return true;
        }
    }
    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '"' | '\''));
        if trimmed.starts_with('/') && trimmed.len() > 1 {
            return true;
        }
        if trimmed.contains('/') && trimmed.split('/').filter(|seg| !seg.is_empty()).count() >= 2 {
            return true;
        }
    }
    false
}

fn valid_guidance(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= MAX_GUIDANCE_BYTES
        && !text.chars().any(char::is_control)
        && !contains_path_like(text)
}

fn guidance_suggests_retry_or_success(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("retry")
        || lower.contains("succeeded")
        || lower.contains("applied successfully")
        || lower.contains("submit a corrected")
}

fn valid_bounded_token(text: &str, max_bytes: usize) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text.len() <= max_bytes
        && !text.chars().any(char::is_control)
        && !contains_path_like(text)
}

fn valid_fingerprint(text: &str) -> bool {
    text.len() == FINGERPRINT_HEX_LEN && text.bytes().all(|b| b.is_ascii_hexdigit())
}

impl RedactedRevision {
    fn is_empty(&self) -> bool {
        self.document_session.is_none()
            && self.units.is_none()
            && self.undo_top_serial.is_none()
            && self.available.is_none()
            && self.code.is_none()
    }
}

impl RawRevision {
    fn is_empty(&self) -> bool {
        self.document_session.is_none()
            && self.fingerprint.is_none()
            && self.units.is_none()
            && self.undo_top_serial.is_none()
            && self.available.is_none()
            && self.code.is_none()
    }

    fn validate(&self) -> bool {
        if self.is_empty() {
            return false;
        }
        if let Some(ref session) = self.document_session
            && !valid_bounded_token(session, MAX_DOCUMENT_SESSION_BYTES)
        {
            return false;
        }
        if let Some(ref fp) = self.fingerprint
            && !valid_fingerprint(fp)
        {
            return false;
        }
        if let Some(ref units) = self.units
            && !valid_bounded_token(units, MAX_UNITS_BYTES)
        {
            return false;
        }
        if let Some(ref code) = self.code
            && !valid_named_code(code)
        {
            return false;
        }
        serde_json::to_vec(self).is_ok_and(|bytes| bytes.len() <= MAX_REVISION_BYTES)
    }

    /// Project only provider-safe fields; local document fingerprints stay out of ToolResult.
    fn redact(&self) -> Option<RedactedRevision> {
        let redacted = RedactedRevision {
            document_session: self.document_session.clone(),
            units: self.units.clone(),
            undo_top_serial: self.undo_top_serial,
            available: self.available,
            code: self.code.clone(),
        };
        if redacted.is_empty() {
            None
        } else {
            Some(redacted)
        }
    }
}

fn implied_phase(code: &str) -> Option<ExecutionPhase> {
    match code {
        "modeling_preparation_failed" => Some(ExecutionPhase::Preparing),
        "modeling_display_preparation_failed" => Some(ExecutionPhase::DisplayPreparing),
        "modeling_publication_failed" | "modeling_partial_publication_failed" => {
            Some(ExecutionPhase::Publishing)
        }
        "undo_outcome_unknown" => Some(ExecutionPhase::Undo),
        _ => None,
    }
}

fn revisions_contradict_rollback(
    before: Option<&RawRevision>,
    after: Option<&RawRevision>,
) -> bool {
    match (before, after) {
        (None, None) => false,
        (Some(_), None) | (None, Some(_)) => true,
        (Some(b), Some(a)) => {
            if b.available == Some(false) || a.available == Some(false) {
                return true;
            }
            if !matches!((&b.fingerprint, &a.fingerprint), (Some(bf), Some(af)) if bf == af) {
                return true;
            }
            if let (Some(bs), Some(as_)) = (&b.document_session, &a.document_session)
                && bs != as_
            {
                return true;
            }
            if let (Some(bu), Some(au)) = (&b.units, &a.units)
                && bu != au
            {
                return true;
            }
            if let (Some(bu), Some(au)) = (b.undo_top_serial, a.undo_top_serial)
                && bu != au
            {
                return true;
            }
            false
        }
    }
}

fn determine_rollback_state(raw: &RawErrorReceipt, phase: ExecutionPhase) -> RollbackState {
    if raw.rollback_confirmed == Some(true)
        && raw.applied == Some(false)
        && raw.rollback_state != Some(RollbackState::RollbackUnconfirmed)
        && phase != ExecutionPhase::Undo
        && !revisions_contradict_rollback(raw.before_revision.as_ref(), raw.after_revision.as_ref())
    {
        RollbackState::RollbackConfirmed
    } else {
        RollbackState::RollbackUnconfirmed
    }
}

pub fn build_step_report(
    batch: &Batch,
    failed_step: Option<&str>,
    phase: ExecutionPhase,
    rollback_state: RollbackState,
) -> StepReport {
    let step_ids: HashSet<&str> = batch.steps.iter().map(|s| s.id.as_str()).collect();
    let failed_index = failed_step.and_then(|id| batch.steps.iter().position(|s| s.id == id));
    let mut blocked_set: HashSet<&str> = HashSet::new();
    let mut untouched_descendants = Vec::new();
    let mut not_executed_steps = Vec::new();
    let mut steps = Vec::with_capacity(batch.steps.len());

    for (idx, step) in batch.steps.iter().enumerate() {
        let mut direct_dependencies = Vec::new();
        for reference in step.action.references() {
            if step_ids.contains(reference)
                && !direct_dependencies
                    .iter()
                    .any(|existing| existing == reference)
            {
                direct_dependencies.push(reference.to_owned());
            }
        }

        let (status, blocked_by) = match (failed_index, failed_step) {
            (Some(f_idx), Some(f_id)) => {
                if idx == f_idx {
                    blocked_set.insert(step.id.as_str());
                    (StepStatus::Failed, None)
                } else if idx < f_idx {
                    let prior_status = match phase {
                        ExecutionPhase::Preparing | ExecutionPhase::DisplayPreparing => {
                            if rollback_state == RollbackState::RollbackConfirmed {
                                StepStatus::PreparedNotPublished
                            } else {
                                StepStatus::RollbackUnconfirmed
                            }
                        }
                        ExecutionPhase::Publishing => {
                            if !step.publish {
                                StepStatus::PreparedNotPublished
                            } else if rollback_state == RollbackState::RollbackConfirmed {
                                StepStatus::RolledBack
                            } else {
                                StepStatus::RollbackUnconfirmed
                            }
                        }
                        ExecutionPhase::Undo | ExecutionPhase::Unknown => {
                            if rollback_state == RollbackState::RollbackConfirmed {
                                StepStatus::RolledBack
                            } else {
                                StepStatus::RollbackUnconfirmed
                            }
                        }
                    };
                    (prior_status, None)
                } else if direct_dependencies
                    .iter()
                    .any(|dep| blocked_set.contains(dep.as_str()))
                {
                    blocked_set.insert(step.id.as_str());
                    untouched_descendants.push(step.id.clone());
                    (StepStatus::Blocked, Some(f_id.to_owned()))
                } else {
                    not_executed_steps.push(step.id.clone());
                    (StepStatus::NotExecuted, None)
                }
            }
            _ => {
                let batch_status = match phase {
                    ExecutionPhase::Preparing | ExecutionPhase::DisplayPreparing => {
                        if rollback_state == RollbackState::RollbackConfirmed {
                            StepStatus::PreparedNotPublished
                        } else {
                            StepStatus::RollbackUnconfirmed
                        }
                    }
                    ExecutionPhase::Publishing | ExecutionPhase::Undo | ExecutionPhase::Unknown => {
                        if rollback_state == RollbackState::RollbackConfirmed {
                            if step.publish {
                                StepStatus::RolledBack
                            } else {
                                StepStatus::PreparedNotPublished
                            }
                        } else {
                            StepStatus::RollbackUnconfirmed
                        }
                    }
                };
                (batch_status, None)
            }
        };

        steps.push(StepFeedbackEntry {
            step_id: step.id.clone(),
            name: step.name.clone(),
            publish: step.publish,
            status,
            blocked_by,
            direct_dependencies,
        });
    }

    StepReport {
        failed_step: failed_step.map(str::to_owned),
        phase,
        rollback_state,
        untouched_descendants,
        not_executed_steps,
        steps,
    }
}

pub fn validate_error_receipt(
    batch: &Batch,
    output: Value,
) -> Result<ValidatedErrorReceipt, &'static str> {
    if serde_json::to_vec(&output)
        .map_err(|_| "modeling_error_receipt_invalid")?
        .len()
        > MAX_RECEIPT_BYTES
    {
        return Err("modeling_receipt_budget");
    }
    let had_failed_step_key = output
        .as_object()
        .is_some_and(|obj| obj.contains_key("failed_step"));
    let mut raw: RawErrorReceipt =
        serde_json::from_value(output).map_err(|_| "modeling_error_receipt_invalid")?;
    if let Some(rolled_back) = raw.rolled_back {
        if raw.code != "modeling_partial_publication_failed"
            || raw
                .rollback_confirmed
                .is_some_and(|confirmed| confirmed != rolled_back)
        {
            return Err("modeling_error_receipt_invalid");
        }
        // This is the same publisher assertion as rollback_confirmed, not
        // independent restoration evidence; revision contradictions still win.
        raw.rollback_confirmed = Some(rolled_back);
    }

    if !valid_named_code(&raw.code) {
        return Err("modeling_error_receipt_invalid");
    }
    if let Some(ref reason) = raw.reason
        && !valid_named_code(reason)
    {
        return Err("modeling_error_receipt_invalid");
    }
    if raw.applied == Some(true) || raw.retry_safe == Some(true) {
        return Err("modeling_error_receipt_invalid");
    }
    if let Some(ref step_id) = raw.failed_step
        && !batch.steps.iter().any(|s| s.id == *step_id)
    {
        return Err("modeling_error_receipt_invalid");
    }
    if let Some(ref guidance) = raw.guidance
        && !valid_guidance(guidance)
    {
        return Err("modeling_error_receipt_invalid");
    }
    if let Some(ref before) = raw.before_revision
        && !before.validate()
    {
        return Err("modeling_error_receipt_invalid");
    }
    if let Some(ref after) = raw.after_revision
        && !after.validate()
    {
        return Err("modeling_error_receipt_invalid");
    }

    let phase = match (implied_phase(&raw.code), raw.phase) {
        (Some(imp), Some(exp)) if imp != exp => return Err("modeling_error_receipt_invalid"),
        (Some(imp), _) => imp,
        (None, Some(exp)) => exp,
        (None, None) => ExecutionPhase::Unknown,
    };

    // Evaluate rollback consistency locally before redacting fingerprints out of public output.
    let rollback_state = determine_rollback_state(&raw, phase);
    let rollback_confirmed = rollback_state == RollbackState::RollbackConfirmed;
    let applied = if rollback_confirmed {
        Some(false)
    } else {
        None
    };
    let retry_safe = false;

    let local_before_fingerprint = raw
        .before_revision
        .as_ref()
        .and_then(|rev| rev.fingerprint.clone());
    let local_after_fingerprint = raw
        .after_revision
        .as_ref()
        .and_then(|rev| rev.fingerprint.clone());
    let before_redacted = raw.before_revision.as_ref().and_then(RawRevision::redact);
    let after_redacted = raw.after_revision.as_ref().and_then(RawRevision::redact);

    let guidance = match raw.guidance {
        Some(g)
            if rollback_state == RollbackState::RollbackUnconfirmed
                && guidance_suggests_retry_or_success(&g) =>
        {
            Some(UNCONFIRMED_GUIDANCE.to_owned())
        }
        other => other,
    };

    let step_report = build_step_report(batch, raw.failed_step.as_deref(), phase, rollback_state);

    let mut map = Map::new();
    map.insert("code".into(), Value::String(raw.code.clone()));
    if let Some(ref reason) = raw.reason {
        map.insert("reason".into(), Value::String(reason.clone()));
    }
    map.insert(
        "phase".into(),
        serde_json::to_value(phase).map_err(|_| "modeling_error_receipt_invalid")?,
    );
    if let Some(ref fs) = step_report.failed_step {
        map.insert("failed_step".into(), Value::String(fs.clone()));
    } else if had_failed_step_key {
        map.insert("failed_step".into(), Value::Null);
    }
    map.insert(
        "applied".into(),
        match applied {
            Some(false) => Value::Bool(false),
            _ => Value::Null,
        },
    );
    map.insert("rollback_confirmed".into(), Value::Bool(rollback_confirmed));
    map.insert(
        "rollback_state".into(),
        serde_json::to_value(rollback_state).map_err(|_| "modeling_error_receipt_invalid")?,
    );
    map.insert("retry_safe".into(), Value::Bool(retry_safe));
    if let Some(ref g) = guidance {
        map.insert("guidance".into(), Value::String(g.clone()));
    }
    if let Some(ref br) = before_redacted {
        map.insert(
            "before_revision".into(),
            serde_json::to_value(br).map_err(|_| "modeling_error_receipt_invalid")?,
        );
    }
    if let Some(ref ar) = after_redacted {
        map.insert(
            "after_revision".into(),
            serde_json::to_value(ar).map_err(|_| "modeling_error_receipt_invalid")?,
        );
    }
    map.insert(
        "step_report".into(),
        serde_json::to_value(&step_report).map_err(|_| "modeling_error_receipt_invalid")?,
    );

    let normalized_output = Value::Object(map);
    if serde_json::to_vec(&normalized_output)
        .map_err(|_| "modeling_error_receipt_invalid")?
        .len()
        > MAX_RECEIPT_BYTES
    {
        return Err("modeling_receipt_budget");
    }

    Ok(ValidatedErrorReceipt {
        code: raw.code,
        reason: raw.reason,
        phase,
        rollback_state,
        rollback_confirmed,
        applied,
        retry_safe,
        step_report,
        local_before_fingerprint,
        local_after_fingerprint,
        output: normalized_output,
    })
}

pub fn validate_error_receipt_for_batch(
    batch: &Batch,
    tolerance: f64,
    output: Value,
) -> Result<Value, &'static str> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err("invalid_tolerance");
    }
    batch.validate(tolerance)?;
    let validated = validate_error_receipt(batch, output)?;
    Ok(json!({
        "status": "modeling_error_checked",
        "phase": validated.phase,
        "rollback_state": validated.rollback_state,
        "step_report": validated.step_report,
        "output": validated.output,
    }))
}
