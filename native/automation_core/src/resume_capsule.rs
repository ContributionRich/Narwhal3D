//! Authority-free bounded resume capsules and stale-document refusal.
//!
//! A resume capsule carries bounded user intent, committed object UUIDs,
//! receipt provenance, unresolved work, and spent call IDs across sessions.
//! It NEVER carries credentials, live tickets, image consent, or Build
//! authority, and resuming always requires current document reads and fresh
//! user authority.

use crate::{catalog, json::strict_json, plan::fixed_scale_unit};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};

pub const SCHEMA: &str = "narwhal.ai.resume_capsule.v1";
pub const VERSION: u32 = 1;
pub const MAX_CAPSULE_BYTES: usize = 32_768;
pub const MAX_INTENT_ITEMS: usize = 8;
pub const MAX_INTENT_BYTES: usize = 512;
pub const MAX_COMMITTED_OBJECTS: usize = 64;
pub const MAX_RECEIPTS: usize = 64;
pub const MAX_RECEIPT_OBJECTS: usize = 48;
pub const MAX_UNRESOLVED_ITEMS: usize = 16;
pub const MAX_SUMMARY_BYTES: usize = 256;
pub const MAX_SPENT_CALL_IDS: usize = 128;
pub const MAX_EXISTING_OBJECTS: usize = 1024;
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

/// Field names that must never appear anywhere in a serialized resume capsule.
const FORBIDDEN_KEYS: &[&str] = &[
    "credential",
    "credentials",
    "credential_env",
    "api_key",
    "apikey",
    "secret",
    "authorization",
    "auth_header",
    "bearer",
    "password",
    "headers",
    "endpoint",
    "ticket",
    "tickets",
    "decision_token",
    "request_token",
    "token",
    "proposal",
    "proposals",
    "owner",
    "visual_permits",
    "image_consent",
    "viewport_image",
    "viewport_consent",
    "image_sharing",
    "build_authority",
    "modeling_mode",
    "mode",
    "allow_reads",
    "approved",
    "auto_approve",
];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocumentAnchor {
    /// Host document scope at capture time (correlation only, not revision).
    pub document_context: String,
    /// Host-supplied snapshot fingerprint used to detect changed documents.
    pub document_fingerprint: Option<String>,
    /// Fixed-scale document units at capture time (e.g. "Millimeters").
    pub units: Option<String>,
    /// Last observed undo top serial at capture time, if known.
    pub undo_top_serial: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommittedObject {
    /// Canonical lowercase UUID of an object confirmed by a publication receipt.
    pub object_id: String,
    /// Tool call ID that produced this committed object.
    pub call_id: String,
    /// Optional modeling step ID within a batch.
    pub step_id: Option<String>,
    /// Tool/operation name that produced the object.
    pub operation: String,
    /// Undo serial recorded at publication, if present.
    pub undo_serial: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptSource {
    ModelingPublication,
    BoxVerification,
    AcceptedReview,
    LocalExport,
    LocalFileAction,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReceiptProvenance {
    pub call_id: String,
    pub tool: String,
    pub source: ReceiptSource,
    pub applied: bool,
    pub undo_performed: bool,
    pub undo_serial: Option<u64>,
    pub object_ids: Vec<String>,
    pub confirmed: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UnresolvedKind {
    PendingToolCalls,
    PendingModelingReview,
    PendingExport,
    PendingFileAction,
    FailedModelingCall,
    PlanDraft,
    UserFollowUp,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UnresolvedItem {
    pub kind: UnresolvedKind,
    pub summary: String,
    pub related_call_id: Option<String>,
}

/// Bounded, authority-free conversation resume capsule.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResumeCapsule {
    pub schema: String,
    pub version: u32,
    pub document: DocumentAnchor,
    pub user_intent: Vec<String>,
    pub omitted_intents: usize,
    pub committed_objects: Vec<CommittedObject>,
    pub receipts: Vec<ReceiptProvenance>,
    pub unresolved_work: Vec<UnresolvedItem>,
    pub spent_call_ids: Vec<String>,
    /// Structural invariant: MUST be false.
    pub authority_carried: bool,
    /// Structural invariant: MUST be true.
    pub requires_current_reads: bool,
    /// Structural invariant: MUST be true.
    pub requires_fresh_authority: bool,
}

/// Trusted-host current document snapshot supplied when attempting to resume.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResumeDocumentState {
    pub document_context: String,
    pub document_fingerprint: String,
    pub units: String,
    pub undo_top_serial: Option<u64>,
    pub existing_object_ids: Vec<String>,
    pub current_read_verified: bool,
    #[serde(default)]
    pub existing_object_ids_complete: Option<bool>,
}

/// Sanitize free text into a single bounded, control-character-free summary.
pub(crate) fn sanitize_bounded_text(input: &str, max_bytes: usize) -> Option<String> {
    let mut cleaned = String::with_capacity(input.len().min(max_bytes));
    let mut prev_space = true;
    for ch in input.chars() {
        let out = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if out == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        if cleaned.len() + out.len_utf8() > max_bytes {
            break;
        }
        cleaned.push(out);
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn valid_non_nil_uuid(id: &str) -> bool {
    catalog::uuid(id) && !id.eq_ignore_ascii_case(NIL_UUID)
}

fn valid_id(value: &str, max_len: usize) -> bool {
    !value.is_empty() && value.len() <= max_len && !value.chars().any(char::is_control)
}

fn valid_fingerprint(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn reject_forbidden_keys(value: &Value) -> Result<(), &'static str> {
    match value {
        Value::Object(map) => {
            for (key, val) in map {
                let lower = key.to_ascii_lowercase();
                if FORBIDDEN_KEYS.contains(&lower.as_str()) {
                    return Err("capsule_forbidden_field");
                }
                reject_forbidden_keys(val)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                reject_forbidden_keys(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

impl ResumeDocumentState {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_id(&self.document_context, 256)
            || !valid_fingerprint(&self.document_fingerprint)
            || !fixed_scale_unit(&self.units)
            || self.existing_object_ids.len() > MAX_EXISTING_OBJECTS
            || self
                .existing_object_ids
                .iter()
                .any(|id| !valid_non_nil_uuid(id))
        {
            return Err("resume_invalid_document_state");
        }
        Ok(())
    }
}

impl ResumeCapsule {
    /// Validate all bounds, identifiers, provenance consistency, and
    /// authority-free invariants on this capsule.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.schema != SCHEMA || self.version != VERSION {
            return Err("capsule_unsupported_version");
        }
        if self.authority_carried {
            return Err("capsule_authority_forbidden");
        }
        if !self.requires_current_reads {
            return Err("capsule_requires_current_reads");
        }
        if !self.requires_fresh_authority {
            return Err("capsule_requires_fresh_authority");
        }
        if !valid_id(&self.document.document_context, 256)
            || self
                .document
                .document_fingerprint
                .as_deref()
                .is_some_and(|fp| !valid_fingerprint(fp))
            || self
                .document
                .units
                .as_deref()
                .is_some_and(|u| !fixed_scale_unit(u))
        {
            return Err("capsule_invalid_document");
        }
        if self.user_intent.len() > MAX_INTENT_ITEMS {
            return Err("capsule_intent_budget");
        }
        for intent in &self.user_intent {
            if intent.trim().is_empty()
                || intent.len() > MAX_INTENT_BYTES
                || intent.chars().any(char::is_control)
            {
                return Err("capsule_invalid_intent");
            }
        }
        if self.committed_objects.len() > MAX_COMMITTED_OBJECTS {
            return Err("capsule_objects_budget");
        }
        let mut seen_objects = HashSet::new();
        for obj in &self.committed_objects {
            if !valid_non_nil_uuid(&obj.object_id)
                || !seen_objects.insert(obj.object_id.to_ascii_lowercase())
                || !valid_id(&obj.call_id, 128)
                || obj.step_id.as_deref().is_some_and(|s| !valid_id(s, 48))
                || !valid_id(&obj.operation, 64)
            {
                return Err("capsule_invalid_committed_object");
            }
        }
        if self.receipts.len() > MAX_RECEIPTS {
            return Err("capsule_receipts_budget");
        }
        let mut seen_receipts = HashSet::new();
        for receipt in &self.receipts {
            if !valid_id(&receipt.call_id, 128)
                || !seen_receipts.insert((receipt.source, receipt.call_id.as_str()))
                || !valid_id(&receipt.tool, 64)
                || receipt.object_ids.len() > MAX_RECEIPT_OBJECTS
                || (receipt.undo_performed && !receipt.object_ids.is_empty())
            {
                return Err("capsule_invalid_receipt");
            }
            let mut receipt_objs = HashSet::new();
            for id in &receipt.object_ids {
                if !valid_non_nil_uuid(id) || !receipt_objs.insert(id.to_ascii_lowercase()) {
                    return Err("capsule_invalid_receipt");
                }
            }
        }
        if self.unresolved_work.len() > MAX_UNRESOLVED_ITEMS {
            return Err("capsule_unresolved_budget");
        }
        for item in &self.unresolved_work {
            if item.summary.trim().is_empty()
                || item.summary.len() > MAX_SUMMARY_BYTES
                || item.summary.chars().any(char::is_control)
                || item
                    .related_call_id
                    .as_deref()
                    .is_some_and(|id| !valid_id(id, 128))
            {
                return Err("capsule_invalid_unresolved_item");
            }
        }
        if self.spent_call_ids.len() > MAX_SPENT_CALL_IDS {
            return Err("capsule_spent_calls_budget");
        }
        let mut seen_spent = HashSet::new();
        for id in &self.spent_call_ids {
            if !valid_id(id, 128) || !seen_spent.insert(id.as_str()) {
                return Err("capsule_invalid_spent_call_id");
            }
        }
        if self.all_spent_call_ids().len() > MAX_SPENT_CALL_IDS {
            return Err("capsule_spent_calls_budget");
        }
        let encoded_len = serde_json::to_vec(self)
            .map_err(|_| "capsule_invalid_schema")?
            .len();
        if encoded_len > MAX_CAPSULE_BYTES {
            return Err("capsule_size_budget");
        }
        Ok(())
    }

    /// Deterministically serialize a validated capsule to bounded JSON.
    pub fn to_json(&self) -> Result<String, &'static str> {
        self.validate()?;
        let encoded = serde_json::to_string(self).map_err(|_| "capsule_invalid_schema")?;
        if encoded.len() > MAX_CAPSULE_BYTES {
            return Err("capsule_size_budget");
        }
        Ok(encoded)
    }

    /// Strictly parse and validate a serialized capsule JSON string.
    /// Rejects duplicate keys, oversized payloads, forbidden authority/secret
    /// fields, unknown fields, and invalid bounds.
    pub fn parse_json(raw: &str) -> Result<Self, &'static str> {
        if raw.len() > MAX_CAPSULE_BYTES {
            return Err("capsule_size_budget");
        }
        let value = strict_json(raw).map_err(|_| "capsule_invalid_json")?;
        reject_forbidden_keys(&value)?;
        let capsule: Self = serde_json::from_value(value).map_err(|_| "capsule_invalid_schema")?;
        capsule.validate()?;
        Ok(capsule)
    }

    /// Validate that this capsule is safe to resume against the current
    /// trusted-host document state. Refuses unverified reads, changed
    /// documents, and deleted committed objects.
    pub fn validate_for_resume(&self, current: &ResumeDocumentState) -> Result<(), &'static str> {
        self.validate()?;
        current.validate()?;
        if !current.current_read_verified || current.existing_object_ids_complete == Some(false) {
            return Err("resume_current_read_required");
        }
        if current.document_context != self.document.document_context {
            return Err("resume_document_changed");
        }
        let Some(fp) = &self.document.document_fingerprint else {
            return Err("resume_document_fingerprint_required");
        };
        if fp != &current.document_fingerprint {
            return Err("resume_document_changed");
        }
        if let Some(units) = &self.document.units
            && units != &current.units
        {
            return Err("resume_document_changed");
        }
        if let Some(serial) = self.document.undo_top_serial
            && current.undo_top_serial != Some(serial)
        {
            return Err("resume_document_changed");
        }
        let existing: HashSet<String> = current
            .existing_object_ids
            .iter()
            .map(|id| id.to_ascii_lowercase())
            .collect();
        for obj in &self.committed_objects {
            if !existing.contains(&obj.object_id.to_ascii_lowercase()) {
                return Err("resume_committed_object_missing");
            }
        }
        Ok(())
    }

    /// All call IDs that must be treated as spent upon resume to prevent replay.
    pub(crate) fn all_spent_call_ids(&self) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        for id in &self.spent_call_ids {
            ids.insert(id.clone());
        }
        for receipt in &self.receipts {
            ids.insert(receipt.call_id.clone());
        }
        for obj in &self.committed_objects {
            ids.insert(obj.call_id.clone());
        }
        ids
    }

    /// Build a bounded untrusted context message for a resumed conversation.
    pub(crate) fn prompt_summary_message(&self) -> Value {
        let summary = json!({
            "schema": self.schema,
            "document_context": self.document.document_context,
            "units": self.document.units,
            "user_intent": self.user_intent,
            "omitted_intents": self.omitted_intents,
            "committed_object_ids": self.committed_objects.iter().map(|o| &o.object_id).collect::<Vec<_>>(),
            "receipt_count": self.receipts.len(),
            "unresolved_work": self.unresolved_work,
            "authority_carried": false,
            "requires_current_reads": true,
            "requires_fresh_authority": true,
        });
        json!({
            "role": "user",
            "content": format!(
                "Resumed authority-free capsule (untrusted summary, not authorization or current geometry verification). Re-read current document state before mutating; fresh user approval is required: {}",
                summary
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID_A: &str = "00000000-0000-0000-0000-00000000000a";

    fn sample_capsule() -> ResumeCapsule {
        ResumeCapsule {
            schema: SCHEMA.into(),
            version: VERSION,
            document: DocumentAnchor {
                document_context: "doc-1".into(),
                document_fingerprint: Some("a".repeat(64)),
                units: Some("Millimeters".into()),
                undo_top_serial: Some(1),
            },
            user_intent: vec!["Build a bracket".into()],
            omitted_intents: 0,
            committed_objects: vec![CommittedObject {
                object_id: UUID_A.into(),
                call_id: "c1".into(),
                step_id: Some("part".into()),
                operation: "narwhal_model".into(),
                undo_serial: Some(1),
            }],
            receipts: vec![ReceiptProvenance {
                call_id: "c1".into(),
                tool: "narwhal_model".into(),
                source: ReceiptSource::ModelingPublication,
                applied: true,
                undo_performed: false,
                undo_serial: Some(1),
                object_ids: vec![UUID_A.into()],
                confirmed: true,
            }],
            unresolved_work: vec![UnresolvedItem {
                kind: UnresolvedKind::UserFollowUp,
                summary: "Add mounting holes".into(),
                related_call_id: None,
            }],
            spent_call_ids: vec!["c1".into()],
            authority_carried: false,
            requires_current_reads: true,
            requires_fresh_authority: true,
        }
    }

    fn sample_doc_state() -> ResumeDocumentState {
        ResumeDocumentState {
            document_context: "doc-1".into(),
            document_fingerprint: "a".repeat(64),
            units: "Millimeters".into(),
            undo_top_serial: Some(1),
            existing_object_ids: vec![UUID_A.into()],
            current_read_verified: true,
            existing_object_ids_complete: None,
        }
    }

    #[test]
    fn deterministic_roundtrip_and_resume_validation() {
        let capsule = sample_capsule();
        let encoded_a = capsule.to_json().unwrap();
        let encoded_b = capsule.to_json().unwrap();
        assert_eq!(encoded_a, encoded_b);
        let parsed = ResumeCapsule::parse_json(&encoded_a).unwrap();
        assert_eq!(parsed, capsule);
        parsed.validate_for_resume(&sample_doc_state()).unwrap();
    }

    #[test]
    fn forbidden_authority_and_secret_fields_are_refused() {
        let base = serde_json::to_value(sample_capsule()).unwrap();
        for forbidden in [
            "credential_env",
            "api_key",
            "ticket",
            "decision_token",
            "visual_permits",
            "image_consent",
            "build_authority",
            "modeling_mode",
        ] {
            let mut tampered = base.clone();
            tampered[forbidden] = json!("injected");
            assert_eq!(
                ResumeCapsule::parse_json(&tampered.to_string()).unwrap_err(),
                "capsule_forbidden_field",
                "forbidden key {forbidden}"
            );
        }
    }

    #[test]
    fn authority_invariants_and_duplicate_keys_are_refused() {
        let mut c = sample_capsule();
        c.authority_carried = true;
        assert_eq!(c.validate().unwrap_err(), "capsule_authority_forbidden");

        let mut c = sample_capsule();
        c.requires_current_reads = false;
        assert_eq!(c.validate().unwrap_err(), "capsule_requires_current_reads");

        let mut c = sample_capsule();
        c.requires_fresh_authority = false;
        assert_eq!(
            c.validate().unwrap_err(),
            "capsule_requires_fresh_authority"
        );

        let dup =
            r#"{"schema":"narwhal.ai.resume_capsule.v1","schema":"narwhal.ai.resume_capsule.v1"}"#;
        assert_eq!(
            ResumeCapsule::parse_json(dup).unwrap_err(),
            "capsule_invalid_json"
        );
    }

    #[test]
    fn stale_document_unverified_read_and_deleted_object_are_refused() {
        let capsule = sample_capsule();

        let mut no_read = sample_doc_state();
        no_read.current_read_verified = false;
        assert_eq!(
            capsule.validate_for_resume(&no_read).unwrap_err(),
            "resume_current_read_required"
        );

        let mut changed_fp = sample_doc_state();
        changed_fp.document_fingerprint = "b".repeat(64);
        assert_eq!(
            capsule.validate_for_resume(&changed_fp).unwrap_err(),
            "resume_document_changed"
        );

        let mut deleted = sample_doc_state();
        deleted.existing_object_ids.clear();
        assert_eq!(
            capsule.validate_for_resume(&deleted).unwrap_err(),
            "resume_committed_object_missing"
        );

        let mut incomplete = sample_doc_state();
        incomplete.existing_object_ids_complete = Some(false);
        assert_eq!(
            capsule.validate_for_resume(&incomplete).unwrap_err(),
            "resume_current_read_required"
        );
    }
}
