// SPDX-License-Identifier: GPL-3.0-or-later

//! Semantic transcript evidence projection engine for AI/MCP conversations.
//!
//! Projects provider claims, unexecuted proposals, awaiting-review actions,
//! publisher-confirmed historical publications, fresh exact reads, stale reads,
//! and undone effects into bounded read-only blocks without ever rewriting the
//! provider's original prose or treating prose as geometry/export evidence.
//!
//! Opaque local document and per-object fingerprints are bound internally and
//! NEVER serialized into public transcript snapshots or authority-free archives.
//! UUID equality alone NEVER promotes a historical publication or read to
//! current verification when local fingerprints differ.

use crate::catalog;
use crate::json::strict_json;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const SCHEMA: &str = "narwhal.ai.transcript_evidence.v1";
pub const HISTORY_SCHEMA: &str = "narwhal.ai.transcript_history.v1";
pub const VERSION: u32 = 1;
pub const MAX_BLOCKS: usize = 256;
pub const MAX_ASSOCIATIONS_PER_BLOCK: usize = 32;
pub const MAX_OBJECTS_PER_EVENT: usize = 64;
pub const MAX_RECEIPTS: usize = 256;
pub const MAX_TEXT_BYTES: usize = 65_536;
pub const MAX_ARCHIVE_BYTES: usize = 131_072;
pub const MAX_ID_BYTES: usize = 128;
pub const MAX_TOOL_NAME_BYTES: usize = 64;
pub const MAX_SESSION_BYTES: usize = 256;
pub const MAX_FINGERPRINT_BYTES: usize = 128;
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

/// Forbidden authority, ticket, permit, callback, and secret keys that must
/// never appear anywhere inside an authority-free transcript history archive.
const FORBIDDEN_HISTORY_KEYS: &[&str] = &[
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
    "approval",
    "approvals",
    "approved",
    "auto_approve",
    "permit",
    "permits",
    "visual_permits",
    "image_consent",
    "viewport_consent",
    "build_authority",
    "modeling_mode",
    "callback",
    "callbacks",
    "publication_callback",
    "publication_callbacks",
    "document_fingerprint",
    "object_fingerprint",
    "object_fingerprints",
    "bound_object_fingerprints",
    "verified_document_fingerprint",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    ProviderClaim,
    UnexecutedProposal,
    AwaitingReview,
    HistoricalPublication,
    CurrentRead,
    StaleRead,
    UndoneEffect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptSource {
    ModelingPublication,
    BoxVerification,
    AcceptedReview,
    LocalExport,
    HostReceipt,
}

impl ReceiptSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ModelingPublication => "modeling_publication",
            Self::BoxVerification => "box_verification",
            Self::AcceptedReview => "accepted_review",
            Self::LocalExport => "local_export",
            Self::HostReceipt => "host_receipt",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceAssociation {
    pub receipt_id: String,
    pub source: ReceiptSource,
    pub call_id: String,
    pub tool: String,
    pub applied: bool,
    pub exported: bool,
    pub undo_performed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_serial: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub object_ids: Vec<String>,
    pub historical: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptBlock {
    pub block_id: String,
    pub sequence: u64,
    pub revision: u64,
    pub recompute_count: u64,
    pub kind: BlockKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub exact_verified: bool,
    pub exported: bool,
    pub historical: bool,
    pub undone: bool,
    pub authority_active: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub object_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub associations: Vec<EvidenceAssociation>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostReceipt {
    pub receipt_id: String,
    pub source: ReceiptSource,
    pub call_id: String,
    pub tool: String,
    pub document_session: String,
    #[serde(default)]
    pub document_fingerprint: Option<String>,
    #[serde(default)]
    pub undo_serial: Option<u64>,
    pub applied: bool,
    #[serde(default)]
    pub exported: bool,
    #[serde(default)]
    pub undo_performed: bool,
    #[serde(default)]
    pub object_ids: Vec<String>,
    #[serde(default)]
    pub object_fingerprints: BTreeMap<String, String>,
    #[serde(default)]
    pub target_block_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectReadObservation {
    pub object_id: String,
    pub present: bool,
    pub exact_verified: bool,
    pub object_fingerprint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostReadBatch {
    pub document_session: String,
    pub document_fingerprint: String,
    #[serde(default)]
    pub undo_top_serial: Option<u64>,
    pub reads: Vec<ObjectReadObservation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectFingerprintUpdate {
    pub object_id: String,
    pub present: bool,
    #[serde(default)]
    pub object_fingerprint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostEditEvent {
    pub document_session: String,
    pub document_fingerprint: String,
    #[serde(default)]
    pub undo_top_serial: Option<u64>,
    #[serde(default)]
    pub edited_object_ids: Vec<String>,
    #[serde(default)]
    pub updated_objects: Vec<ObjectFingerprintUpdate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostUndoEvent {
    pub document_session: String,
    pub document_fingerprint: String,
    #[serde(default)]
    pub undo_top_serial: Option<u64>,
    #[serde(default)]
    pub undone_serial: Option<u64>,
    #[serde(default)]
    pub undone_receipt_ids: Vec<String>,
    #[serde(default)]
    pub undone_object_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostContextSync {
    pub document_session: String,
    pub document_fingerprint: String,
    #[serde(default)]
    pub undo_top_serial: Option<u64>,
    #[serde(default)]
    pub existing_object_ids: Vec<String>,
    #[serde(default)]
    pub existing_object_ids_complete: Option<bool>,
}

/// Authority-free, fingerprint-free archive of transcript evidence blocks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptHistoryArchive {
    pub schema: String,
    pub version: u32,
    pub document_context: String,
    pub dropped_count: u64,
    pub blocks: Vec<TranscriptBlock>,
    /// Structural invariant: MUST be false.
    pub authority_carried: bool,
    /// Structural invariant: MUST be true.
    pub requires_current_reads: bool,
    /// Structural invariant: MUST be true.
    pub requires_fresh_authority: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReceiptRecordOutcome {
    pub block_id: String,
    pub duplicate: bool,
    pub recomputed_block_ids: Vec<String>,
}

#[derive(Clone, Debug)]
struct LiveObjectRead {
    document_session: String,
    document_fingerprint: String,
    object_fingerprint: String,
    present: bool,
    exact_verified: bool,
}

#[derive(Clone, Debug, Default)]
struct BlockMarkers {
    /// Opaque per-object local fingerprints bound at receipt time or first verified read.
    bound_object_fingerprints: BTreeMap<String, String>,
    /// Opaque document fingerprint at which this block last verified as `CurrentRead`.
    verified_document_fingerprint: Option<String>,
    /// True if an edit event invalidated this block after publication.
    edited_since_receipt: bool,
    /// True when awaiting human review in an active gate.
    awaiting_review: bool,
    /// True when confirmed by a trusted publisher receipt.
    confirmed_publication: bool,
    /// True for local export receipts (never geometry verification).
    is_export_only: bool,
    /// True for provider prose blocks (never promoted to verified/exported).
    is_provider_claim: bool,
}

#[derive(Clone, Debug)]
struct BlockEntry {
    block: TranscriptBlock,
    markers: BlockMarkers,
}

fn valid_non_nil_uuid(id: &str) -> bool {
    catalog::uuid(id) && !id.eq_ignore_ascii_case(NIL_UUID)
}

fn valid_id(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b':')
}

fn valid_session(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_SESSION_BYTES && !value.chars().any(char::is_control)
}

fn valid_fingerprint(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_FINGERPRINT_BYTES
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b':')
}

fn normalize_fingerprint(value: &str) -> String {
    value.to_ascii_lowercase()
}

fn normalize_object_ids(ids: &[String]) -> Result<Vec<String>, &'static str> {
    if ids.len() > MAX_OBJECTS_PER_EVENT {
        return Err("transcript_object_budget");
    }
    let mut seen = HashSet::with_capacity(ids.len());
    let mut out = Vec::with_capacity(ids.len());
    for raw in ids {
        if !valid_non_nil_uuid(raw) {
            return Err("invalid_transcript_object_id");
        }
        let lower = raw.to_ascii_lowercase();
        if seen.insert(lower.clone()) {
            out.push(lower);
        }
    }
    Ok(out)
}

fn reject_forbidden_history_keys(value: &Value) -> Result<(), &'static str> {
    match value {
        Value::Object(map) => {
            for (key, val) in map {
                let lower = key.to_ascii_lowercase();
                if FORBIDDEN_HISTORY_KEYS.contains(&lower.as_str()) {
                    return Err("transcript_history_forbidden_field");
                }
                reject_forbidden_history_keys(val)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                reject_forbidden_history_keys(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

impl HostReceipt {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_id(&self.receipt_id, MAX_ID_BYTES)
            || !valid_id(&self.call_id, MAX_ID_BYTES)
            || !valid_id(&self.tool, MAX_TOOL_NAME_BYTES)
            || !valid_session(&self.document_session)
        {
            return Err("invalid_transcript_receipt");
        }
        if self
            .document_fingerprint
            .as_deref()
            .is_some_and(|fp| !valid_fingerprint(fp))
        {
            return Err("invalid_transcript_receipt");
        }
        if self
            .target_block_id
            .as_deref()
            .is_some_and(|id| !valid_id(id, MAX_ID_BYTES))
        {
            return Err("invalid_transcript_receipt");
        }
        let normalized_ids = normalize_object_ids(&self.object_ids)?;
        let id_set: HashSet<&str> = normalized_ids.iter().map(String::as_str).collect();
        for (oid, fp) in &self.object_fingerprints {
            if !valid_non_nil_uuid(oid) || !valid_fingerprint(fp) {
                return Err("invalid_transcript_receipt");
            }
            let lower = oid.to_ascii_lowercase();
            if !id_set.contains(lower.as_str()) {
                return Err("invalid_transcript_receipt");
            }
        }
        Ok(())
    }
}

impl HostReadBatch {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_session(&self.document_session)
            || !valid_fingerprint(&self.document_fingerprint)
            || self.reads.is_empty()
            || self.reads.len() > MAX_OBJECTS_PER_EVENT
        {
            return Err("invalid_transcript_read");
        }
        let mut seen = HashSet::with_capacity(self.reads.len());
        for row in &self.reads {
            if !valid_non_nil_uuid(&row.object_id) || !valid_fingerprint(&row.object_fingerprint) {
                return Err("invalid_transcript_read");
            }
            if !seen.insert(row.object_id.to_ascii_lowercase()) {
                return Err("invalid_transcript_read");
            }
        }
        Ok(())
    }
}

impl HostEditEvent {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_session(&self.document_session) || !valid_fingerprint(&self.document_fingerprint)
        {
            return Err("invalid_transcript_edit");
        }
        let _ = normalize_object_ids(&self.edited_object_ids)?;
        if self.updated_objects.len() > MAX_OBJECTS_PER_EVENT {
            return Err("invalid_transcript_edit");
        }
        let mut seen = HashSet::with_capacity(self.updated_objects.len());
        for upd in &self.updated_objects {
            if !valid_non_nil_uuid(&upd.object_id)
                || upd
                    .object_fingerprint
                    .as_deref()
                    .is_some_and(|fp| !valid_fingerprint(fp))
                || (upd.present && upd.object_fingerprint.is_none())
                || !seen.insert(upd.object_id.to_ascii_lowercase())
            {
                return Err("invalid_transcript_edit");
            }
        }
        Ok(())
    }
}

impl HostUndoEvent {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_session(&self.document_session) || !valid_fingerprint(&self.document_fingerprint)
        {
            return Err("invalid_transcript_undo");
        }
        if self.undone_serial.is_none()
            && self.undone_receipt_ids.is_empty()
            && self.undone_object_ids.is_empty()
        {
            return Err("invalid_transcript_undo");
        }
        if self.undone_receipt_ids.len() > MAX_RECEIPTS {
            return Err("invalid_transcript_undo");
        }
        for rid in &self.undone_receipt_ids {
            if !valid_id(rid, MAX_ID_BYTES) {
                return Err("invalid_transcript_undo");
            }
        }
        let _ = normalize_object_ids(&self.undone_object_ids)?;
        Ok(())
    }
}

impl HostContextSync {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_session(&self.document_session) || !valid_fingerprint(&self.document_fingerprint)
        {
            return Err("invalid_transcript_context");
        }
        if self.existing_object_ids.len() > 1024 {
            return Err("invalid_transcript_context");
        }
        for id in &self.existing_object_ids {
            if !valid_non_nil_uuid(id) {
                return Err("invalid_transcript_context");
            }
        }
        Ok(())
    }
}

impl TranscriptHistoryArchive {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.schema != HISTORY_SCHEMA || self.version != VERSION {
            return Err("transcript_history_unsupported_version");
        }
        if self.authority_carried {
            return Err("transcript_history_authority_forbidden");
        }
        if !self.requires_current_reads || !self.requires_fresh_authority {
            return Err("transcript_history_requires_fresh_reads");
        }
        if !valid_session(&self.document_context) || self.blocks.len() > MAX_BLOCKS {
            return Err("transcript_history_invalid");
        }
        let mut seen_blocks = HashSet::with_capacity(self.blocks.len());
        let mut seen_receipts = HashSet::new();
        for blk in &self.blocks {
            if !valid_id(&blk.block_id, MAX_ID_BYTES)
                || !seen_blocks.insert(blk.block_id.as_str())
                || blk.authority_active
                || blk.associations.len() > MAX_ASSOCIATIONS_PER_BLOCK
                || blk.object_ids.len() > MAX_OBJECTS_PER_EVENT
                || blk
                    .original_text
                    .as_deref()
                    .is_some_and(|t| t.len() > MAX_TEXT_BYTES)
                || blk
                    .call_id
                    .as_deref()
                    .is_some_and(|c| !valid_id(c, MAX_ID_BYTES))
                || blk
                    .tool
                    .as_deref()
                    .is_some_and(|t| !valid_id(t, MAX_TOOL_NAME_BYTES))
            {
                return Err("transcript_history_invalid");
            }
            if blk.kind == BlockKind::ProviderClaim && (blk.exact_verified || blk.exported) {
                return Err("transcript_history_claim_elevation_forbidden");
            }
            for oid in &blk.object_ids {
                if !valid_non_nil_uuid(oid) {
                    return Err("transcript_history_invalid");
                }
            }
            for assoc in &blk.associations {
                if !valid_id(&assoc.receipt_id, MAX_ID_BYTES)
                    || !seen_receipts.insert(assoc.receipt_id.as_str())
                    || !valid_id(&assoc.call_id, MAX_ID_BYTES)
                    || !valid_id(&assoc.tool, MAX_TOOL_NAME_BYTES)
                    || assoc.object_ids.len() > MAX_OBJECTS_PER_EVENT
                {
                    return Err("transcript_history_invalid");
                }
                for oid in &assoc.object_ids {
                    if !valid_non_nil_uuid(oid) {
                        return Err("transcript_history_invalid");
                    }
                }
            }
        }
        let encoded_len = serde_json::to_vec(self)
            .map_err(|_| "transcript_history_invalid")?
            .len();
        if encoded_len > MAX_ARCHIVE_BYTES {
            return Err("transcript_history_budget");
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String, &'static str> {
        self.validate()?;
        let encoded = serde_json::to_string(self).map_err(|_| "transcript_history_invalid")?;
        if encoded.len() > MAX_ARCHIVE_BYTES {
            return Err("transcript_history_budget");
        }
        Ok(encoded)
    }

    pub fn parse_json(raw: &str) -> Result<Self, &'static str> {
        if raw.len() > MAX_ARCHIVE_BYTES {
            return Err("transcript_history_budget");
        }
        let value = strict_json(raw).map_err(|_| "transcript_history_invalid_json")?;
        reject_forbidden_history_keys(&value)?;
        let archive: Self =
            serde_json::from_value(value).map_err(|_| "transcript_history_invalid")?;
        archive.validate()?;
        Ok(archive)
    }
}

#[derive(Default)]
pub struct Store {
    next_seq: u64,
    next_event_seq: u64,
    dropped_count: u64,
    blocks: Vec<BlockEntry>,
    live_document_session: Option<String>,
    live_document_fingerprint: Option<String>,
    live_undo_top_serial: Option<u64>,
    live_reads: BTreeMap<String, LiveObjectRead>,
    /// Receipt identity -> recorded HostReceipt payload (normalized) for exact idempotency.
    recorded_receipts: BTreeMap<String, HostReceipt>,
    /// Receipt identity -> block index in `blocks`.
    receipt_index: BTreeMap<String, usize>,
    /// Call ID -> block index in `blocks` (for proposal/review -> receipt linkage).
    call_index: BTreeMap<String, usize>,
    /// Canonical lowercase object UUID -> sorted block indices referencing that UUID.
    object_index: BTreeMap<String, Vec<usize>>,
}

impl Store {
    pub fn clear(&mut self) {
        self.next_seq = 0;
        self.next_event_seq = 0;
        self.dropped_count = 0;
        self.blocks.clear();
        self.live_document_session = None;
        self.live_document_fingerprint = None;
        self.live_undo_top_serial = None;
        self.live_reads.clear();
        self.recorded_receipts.clear();
        self.receipt_index.clear();
        self.call_index.clear();
        self.object_index.clear();
    }

    fn rebuild_indices(&mut self) {
        self.receipt_index.clear();
        self.call_index.clear();
        self.object_index.clear();
        for (idx, entry) in self.blocks.iter().enumerate() {
            if let Some(call_id) = entry.block.call_id.as_ref() {
                self.call_index.insert(call_id.clone(), idx);
            }
            for assoc in &entry.block.associations {
                self.receipt_index.insert(assoc.receipt_id.clone(), idx);
            }
            for oid in &entry.block.object_ids {
                self.object_index.entry(oid.clone()).or_default().push(idx);
            }
        }
    }

    fn evict_if_needed(&mut self) {
        if self.blocks.len() < MAX_BLOCKS {
            return;
        }
        while self.blocks.len() >= MAX_BLOCKS {
            let pos = self
                .blocks
                .iter()
                .position(|e| e.block.kind != BlockKind::AwaitingReview)
                .unwrap_or(0);
            if pos >= self.blocks.len() {
                break;
            }
            let removed = self.blocks.remove(pos);
            for assoc in &removed.block.associations {
                self.recorded_receipts.remove(&assoc.receipt_id);
            }
            self.dropped_count = self.dropped_count.saturating_add(1);
        }
        self.rebuild_indices();
    }

    fn next_block_id(&mut self) -> String {
        self.next_seq = self.next_seq.saturating_add(1);
        format!("blk-{}", self.next_seq)
    }

    fn next_event(&mut self) -> u64 {
        self.next_event_seq = self.next_event_seq.saturating_add(1);
        self.next_event_seq
    }

    fn add_object_ids_to_block(
        object_index: &mut BTreeMap<String, Vec<usize>>,
        entry: &mut BlockEntry,
        idx: usize,
        ids: &[String],
    ) {
        for oid in ids {
            if entry.block.object_ids.len() >= MAX_OBJECTS_PER_EVENT {
                break;
            }
            if !entry.block.object_ids.contains(oid) {
                entry.block.object_ids.push(oid.clone());
                let list = object_index.entry(oid.clone()).or_default();
                if !list.contains(&idx) {
                    list.push(idx);
                }
            }
        }
    }

    fn evaluate_entry(
        entry: &BlockEntry,
        live_doc_session: Option<&str>,
        live_doc_fp: Option<&str>,
        live_reads: &BTreeMap<String, LiveObjectRead>,
    ) -> (BlockKind, bool, bool, &'static str) {
        // Provider prose NEVER becomes exact-verified or exported on its own.
        if entry.markers.is_provider_claim {
            return (
                BlockKind::ProviderClaim,
                false,
                false,
                "provider_prose_not_evidence",
            );
        }
        // Undone AI changes NEVER revert to CurrentRead even if reads exist later.
        if entry.block.undone {
            return (
                BlockKind::UndoneEffect,
                false,
                false,
                "originating_change_undone",
            );
        }
        if !entry.markers.confirmed_publication {
            if entry.markers.awaiting_review {
                return (
                    BlockKind::AwaitingReview,
                    false,
                    false,
                    "awaiting_human_review",
                );
            }
            return (
                BlockKind::UnexecutedProposal,
                false,
                false,
                "unexecuted_proposal",
            );
        }
        if entry.markers.is_export_only {
            let exported = entry.block.exported;
            if entry.markers.edited_since_receipt {
                return (
                    BlockKind::StaleRead,
                    false,
                    exported,
                    "exported_object_modified_since_export",
                );
            }
            for oid in &entry.block.object_ids {
                if let Some(read) = live_reads.get(oid) {
                    if !read.present {
                        return (
                            BlockKind::StaleRead,
                            false,
                            exported,
                            "exported_object_missing",
                        );
                    }
                    if let Some(expected_fp) = entry.markers.bound_object_fingerprints.get(oid)
                        && expected_fp != &read.object_fingerprint
                    {
                        return (
                            BlockKind::StaleRead,
                            false,
                            exported,
                            "exported_object_fingerprint_changed",
                        );
                    }
                }
            }
            return (
                BlockKind::HistoricalPublication,
                false,
                exported,
                if exported {
                    "historical_export_confirmed"
                } else {
                    "export_not_completed"
                },
            );
        }

        // Confirmed modeling / geometry publication.
        if entry.markers.edited_since_receipt {
            return (
                BlockKind::StaleRead,
                false,
                false,
                "object_modified_since_publication",
            );
        }
        let Some(current_doc_fp) = live_doc_fp else {
            return (
                BlockKind::HistoricalPublication,
                false,
                false,
                "historical_publication_unverified",
            );
        };
        if entry.block.object_ids.is_empty() {
            return (
                BlockKind::HistoricalPublication,
                false,
                false,
                "historical_publication_no_geometry",
            );
        }
        for oid in &entry.block.object_ids {
            let Some(read) = live_reads.get(oid) else {
                if entry
                    .markers
                    .verified_document_fingerprint
                    .as_deref()
                    .is_some_and(|prev_fp| prev_fp != current_doc_fp)
                {
                    return (
                        BlockKind::StaleRead,
                        false,
                        false,
                        "document_fingerprint_changed",
                    );
                }
                return (
                    BlockKind::HistoricalPublication,
                    false,
                    false,
                    "awaiting_fresh_exact_read",
                );
            };
            if !read.present {
                return (
                    BlockKind::StaleRead,
                    false,
                    false,
                    "object_missing_from_document",
                );
            }
            if live_doc_session.is_some_and(|sess| sess != read.document_session)
                || read.document_fingerprint != current_doc_fp
            {
                return (
                    BlockKind::StaleRead,
                    false,
                    false,
                    "read_document_fingerprint_stale",
                );
            }
            if let Some(expected_obj_fp) = entry.markers.bound_object_fingerprints.get(oid)
                && expected_obj_fp != &read.object_fingerprint
            {
                return (
                    BlockKind::StaleRead,
                    false,
                    false,
                    "object_fingerprint_mismatch",
                );
            }
            if !read.exact_verified {
                return (
                    BlockKind::HistoricalPublication,
                    false,
                    false,
                    "exact_read_required",
                );
            }
        }
        (
            BlockKind::CurrentRead,
            true,
            false,
            "fresh_exact_read_verified",
        )
    }

    fn recompute_indices(&mut self, indices: impl IntoIterator<Item = usize>) -> Vec<String> {
        let mut unique = BTreeSet::new();
        for idx in indices {
            if idx < self.blocks.len() {
                unique.insert(idx);
            }
        }
        let mut recomputed = Vec::with_capacity(unique.len());
        let event_seq = if unique.is_empty() {
            self.next_event_seq
        } else {
            self.next_event()
        };
        for idx in unique {
            let Some(entry) = self.blocks.get(idx) else {
                continue;
            };
            // Pure provider claims are never affected by document/read/edit/Undo transitions.
            if entry.markers.is_provider_claim {
                continue;
            }
            let (kind, exact_verified, exported, reason) = Self::evaluate_entry(
                entry,
                self.live_document_session.as_deref(),
                self.live_document_fingerprint.as_deref(),
                &self.live_reads,
            );
            let Some(entry_mut) = self.blocks.get_mut(idx) else {
                continue;
            };
            entry_mut.block.kind = kind;
            entry_mut.block.exact_verified = exact_verified;
            entry_mut.block.exported = exported;
            entry_mut.block.authority_active = false;
            entry_mut.block.reason = reason.to_owned();
            entry_mut.block.revision = event_seq;
            entry_mut.block.recompute_count = entry_mut.block.recompute_count.saturating_add(1);
            if kind == BlockKind::CurrentRead {
                entry_mut.markers.verified_document_fingerprint =
                    self.live_document_fingerprint.clone();
            }
            recomputed.push(entry_mut.block.block_id.clone());
        }
        recomputed
    }

    /// Project a provider prose reply verbatim into a `provider_claim` block.
    /// Never rewrites `text` and never sets `exact_verified=true` or `exported=true`.
    pub fn record_provider_claim(&mut self, text: &str) -> Option<String> {
        if text.is_empty() {
            return None;
        }
        self.evict_if_needed();
        let block_id = self.next_block_id();
        let seq = self.next_seq;
        let rev = self.next_event();
        let stored_text = if text.len() > MAX_TEXT_BYTES {
            let mut end = MAX_TEXT_BYTES;
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            text.get(..end).unwrap_or("").to_owned()
        } else {
            text.to_owned()
        };
        let entry = BlockEntry {
            block: TranscriptBlock {
                block_id: block_id.clone(),
                sequence: seq,
                revision: rev,
                recompute_count: 1,
                kind: BlockKind::ProviderClaim,
                original_text: Some(stored_text),
                call_id: None,
                tool: None,
                exact_verified: false,
                exported: false,
                historical: false,
                undone: false,
                authority_active: false,
                object_ids: Vec::new(),
                associations: Vec::new(),
                reason: "provider_prose_not_evidence".to_owned(),
            },
            markers: BlockMarkers {
                is_provider_claim: true,
                ..BlockMarkers::default()
            },
        };
        self.blocks.push(entry);
        Some(block_id)
    }

    /// Record or update an unexecuted proposal or awaiting-review block for a call.
    pub fn record_proposal_state(
        &mut self,
        call_id: &str,
        tool: &str,
        awaiting_review: bool,
        reason: &str,
    ) -> Option<String> {
        if !valid_id(call_id, MAX_ID_BYTES) || !valid_id(tool, MAX_TOOL_NAME_BYTES) {
            return None;
        }
        let kind = if awaiting_review {
            BlockKind::AwaitingReview
        } else {
            BlockKind::UnexecutedProposal
        };
        if let Some(&idx) = self.call_index.get(call_id)
            && self.blocks.get(idx).is_some_and(|entry| {
                !entry.markers.is_provider_claim
                    && !entry.markers.confirmed_publication
                    && !entry.block.undone
            })
        {
            let rev = self.next_event();
            if let Some(entry) = self.blocks.get_mut(idx) {
                entry.markers.awaiting_review = awaiting_review;
                entry.block.kind = kind;
                entry.block.exact_verified = false;
                entry.block.exported = false;
                entry.block.authority_active = false;
                entry.block.reason = reason.to_owned();
                entry.block.revision = rev;
                entry.block.recompute_count = entry.block.recompute_count.saturating_add(1);
                return Some(entry.block.block_id.clone());
            }
        }
        self.evict_if_needed();
        let block_id = self.next_block_id();
        let seq = self.next_seq;
        let rev = self.next_event();
        let idx = self.blocks.len();
        self.blocks.push(BlockEntry {
            block: TranscriptBlock {
                block_id: block_id.clone(),
                sequence: seq,
                revision: rev,
                recompute_count: 1,
                kind,
                original_text: None,
                call_id: Some(call_id.to_owned()),
                tool: Some(tool.to_owned()),
                exact_verified: false,
                exported: false,
                historical: false,
                undone: false,
                authority_active: false,
                object_ids: Vec::new(),
                associations: Vec::new(),
                reason: reason.to_owned(),
            },
            markers: BlockMarkers {
                awaiting_review,
                ..BlockMarkers::default()
            },
        });
        self.call_index.insert(call_id.to_owned(), idx);
        Some(block_id)
    }

    /// Invalidate all active `awaiting_review` blocks (e.g., on turn cancellation).
    pub fn invalidate_live_reviews(&mut self, reason: &str) -> Vec<String> {
        let affected: Vec<usize> = self
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(idx, e)| {
                (e.block.kind == BlockKind::AwaitingReview && !e.markers.confirmed_publication)
                    .then_some(idx)
            })
            .collect();
        for &idx in &affected {
            if let Some(entry) = self.blocks.get_mut(idx) {
                entry.markers.awaiting_review = false;
            }
        }
        let recomputed = self.recompute_indices(affected);
        for id in &recomputed {
            if let Some(entry) = self.blocks.iter_mut().find(|e| e.block.block_id == *id) {
                entry.block.reason = reason.to_owned();
            }
        }
        recomputed
    }

    /// Record a trusted publisher or export receipt (idempotent by `receipt_id`).
    pub(crate) fn record_receipt(
        &mut self,
        receipt: HostReceipt,
    ) -> Result<ReceiptRecordOutcome, &'static str> {
        receipt.validate()?;
        let normalized_ids = normalize_object_ids(&receipt.object_ids)?;
        let mut normalized_fps = BTreeMap::new();
        for (oid, fp) in &receipt.object_fingerprints {
            normalized_fps.insert(oid.to_ascii_lowercase(), normalize_fingerprint(fp));
        }
        let normalized_doc_fp = receipt
            .document_fingerprint
            .as_deref()
            .map(normalize_fingerprint);
        let normalized = HostReceipt {
            receipt_id: receipt.receipt_id.clone(),
            source: receipt.source,
            call_id: receipt.call_id.clone(),
            tool: receipt.tool.clone(),
            document_session: receipt.document_session.clone(),
            document_fingerprint: normalized_doc_fp.clone(),
            undo_serial: receipt.undo_serial,
            applied: receipt.applied,
            exported: receipt.exported,
            undo_performed: receipt.undo_performed,
            object_ids: normalized_ids.clone(),
            object_fingerprints: normalized_fps.clone(),
            target_block_id: receipt.target_block_id.clone(),
        };

        if let Some(existing) = self.recorded_receipts.get(&normalized.receipt_id) {
            if existing != &normalized {
                return Err("duplicate_receipt_mismatch");
            }
            let block_id = self
                .receipt_index
                .get(&normalized.receipt_id)
                .and_then(|&idx| self.blocks.get(idx))
                .map(|e| e.block.block_id.clone())
                .unwrap_or_default();
            return Ok(ReceiptRecordOutcome {
                block_id,
                duplicate: true,
                recomputed_block_ids: Vec::new(),
            });
        }

        if self.recorded_receipts.len() >= MAX_RECEIPTS {
            return Err("transcript_receipt_budget");
        }

        if let Some(ref doc_fp) = normalized_doc_fp {
            self.live_document_session = Some(normalized.document_session.clone());
            self.live_document_fingerprint = Some(doc_fp.clone());
        } else if self.live_document_session.is_none() {
            self.live_document_session = Some(normalized.document_session.clone());
        }
        if let Some(serial) = normalized.undo_serial
            && !normalized.undo_performed
        {
            self.live_undo_top_serial = Some(serial);
        }

        let target_idx = if let Some(ref target_id) = normalized.target_block_id {
            let pos = self
                .blocks
                .iter()
                .position(|e| e.block.block_id == *target_id)
                .ok_or("unknown_transcript_block")?;
            if self
                .blocks
                .get(pos)
                .is_some_and(|e| e.markers.is_provider_claim)
            {
                return Err("cannot_attach_receipt_to_provider_claim");
            }
            pos
        } else if let Some(&idx) = self.call_index.get(&normalized.call_id)
            && self
                .blocks
                .get(idx)
                .is_some_and(|e| !e.markers.is_provider_claim)
        {
            idx
        } else {
            self.evict_if_needed();
            let block_id = self.next_block_id();
            let seq = self.next_seq;
            let idx = self.blocks.len();
            self.blocks.push(BlockEntry {
                block: TranscriptBlock {
                    block_id,
                    sequence: seq,
                    revision: self.next_event_seq,
                    recompute_count: 0,
                    kind: BlockKind::UnexecutedProposal,
                    original_text: None,
                    call_id: Some(normalized.call_id.clone()),
                    tool: Some(normalized.tool.clone()),
                    exact_verified: false,
                    exported: false,
                    historical: false,
                    undone: false,
                    authority_active: false,
                    object_ids: Vec::new(),
                    associations: Vec::new(),
                    reason: "pending".to_owned(),
                },
                markers: BlockMarkers::default(),
            });
            self.call_index.insert(normalized.call_id.clone(), idx);
            idx
        };

        let association = EvidenceAssociation {
            receipt_id: normalized.receipt_id.clone(),
            source: normalized.source,
            call_id: normalized.call_id.clone(),
            tool: normalized.tool.clone(),
            applied: normalized.applied,
            exported: normalized.exported,
            undo_performed: normalized.undo_performed,
            undo_serial: normalized.undo_serial,
            object_ids: normalized_ids.clone(),
            historical: true,
        };

        let Some(entry) = self.blocks.get_mut(target_idx) else {
            return Err("unknown_transcript_block");
        };
        if entry.block.associations.len() >= MAX_ASSOCIATIONS_PER_BLOCK {
            return Err("transcript_association_budget");
        }
        if !entry
            .block
            .associations
            .iter()
            .any(|a| a.receipt_id == association.receipt_id)
        {
            entry.block.associations.push(association);
        }
        entry.markers.awaiting_review = false;
        if normalized.undo_performed {
            entry.block.undone = true;
            entry.markers.confirmed_publication = true;
            entry.block.historical = true;
        } else if normalized.applied || normalized.exported {
            entry.markers.confirmed_publication = true;
            entry.markers.is_export_only = normalized.exported && !normalized.applied;
            if normalized.exported {
                entry.block.exported = true;
            }
            entry.block.historical = true;
            Self::add_object_ids_to_block(
                &mut self.object_index,
                entry,
                target_idx,
                &normalized_ids,
            );
            for (oid, fp) in &normalized_fps {
                entry
                    .markers
                    .bound_object_fingerprints
                    .insert(oid.clone(), fp.clone());
            }
        }
        let block_id = entry.block.block_id.clone();

        let applied_mutation = normalized.applied && !normalized.undo_performed;
        self.receipt_index
            .insert(normalized.receipt_id.clone(), target_idx);
        self.recorded_receipts
            .insert(normalized.receipt_id.clone(), normalized);

        let mut recompute_targets = BTreeSet::new();
        recompute_targets.insert(target_idx);
        if applied_mutation {
            for oid in &normalized_ids {
                // Any prior read of `oid` predates this replacement/publication.
                self.live_reads.remove(oid);
                if let Some(indices) = self.object_index.get(oid) {
                    for &other_idx in indices {
                        if other_idx == target_idx {
                            continue;
                        }
                        if let Some(other) = self.blocks.get_mut(other_idx)
                            && !other.markers.is_provider_claim
                            && !other.block.undone
                            && other.markers.confirmed_publication
                        {
                            other.markers.edited_since_receipt = true;
                            recompute_targets.insert(other_idx);
                        }
                    }
                }
            }
        }

        let recomputed_block_ids = self.recompute_indices(recompute_targets);
        Ok(ReceiptRecordOutcome {
            block_id,
            duplicate: false,
            recomputed_block_ids,
        })
    }

    /// Record a trusted exact-read batch from the host and recompute ONLY affected blocks.
    pub fn record_read(&mut self, batch: HostReadBatch) -> Result<Vec<String>, &'static str> {
        batch.validate()?;
        let doc_fp = normalize_fingerprint(&batch.document_fingerprint);
        let doc_changed = self
            .live_document_fingerprint
            .as_deref()
            .is_some_and(|prev| prev != doc_fp)
            || self
                .live_document_session
                .as_deref()
                .is_some_and(|prev| prev != batch.document_session);

        self.live_document_session = Some(batch.document_session.clone());
        self.live_document_fingerprint = Some(doc_fp.clone());
        if let Some(serial) = batch.undo_top_serial {
            self.live_undo_top_serial = Some(serial);
        }

        let mut affected_indices: BTreeSet<usize> = BTreeSet::new();
        if doc_changed {
            for (idx, entry) in self.blocks.iter().enumerate() {
                if !entry.markers.is_provider_claim
                    && !entry.block.undone
                    && entry.markers.verified_document_fingerprint.is_some()
                {
                    affected_indices.insert(idx);
                }
            }
        }

        for obs in &batch.reads {
            let oid = obs.object_id.to_ascii_lowercase();
            let obj_fp = normalize_fingerprint(&obs.object_fingerprint);
            self.live_reads.insert(
                oid.clone(),
                LiveObjectRead {
                    document_session: batch.document_session.clone(),
                    document_fingerprint: doc_fp.clone(),
                    object_fingerprint: obj_fp.clone(),
                    present: obs.present,
                    exact_verified: obs.exact_verified,
                },
            );
            if let Some(indices) = self.object_index.get(&oid) {
                for &idx in indices {
                    affected_indices.insert(idx);
                    if let Some(entry) = self.blocks.get_mut(idx)
                        && obs.present
                        && obs.exact_verified
                        && entry.markers.confirmed_publication
                        && !entry.block.undone
                        && !entry.markers.edited_since_receipt
                        && !entry.markers.bound_object_fingerprints.contains_key(&oid)
                    {
                        // First fresh exact read pins the baseline object fingerprint so any
                        // later move or same-UUID geometry replacement is detected as stale.
                        entry
                            .markers
                            .bound_object_fingerprints
                            .insert(oid.clone(), obj_fp.clone());
                    }
                }
            }
        }

        Ok(self.recompute_indices(affected_indices))
    }

    /// Record a trusted document/object edit event and recompute ONLY affected blocks.
    pub fn record_edit(&mut self, edit: HostEditEvent) -> Result<Vec<String>, &'static str> {
        edit.validate()?;
        let doc_fp = normalize_fingerprint(&edit.document_fingerprint);
        let edited_ids = normalize_object_ids(&edit.edited_object_ids)?;
        let mut all_affected_ids: BTreeSet<String> = edited_ids.into_iter().collect();
        for upd in &edit.updated_objects {
            let oid = upd.object_id.to_ascii_lowercase();
            all_affected_ids.insert(oid.clone());
            if !upd.present {
                self.live_reads.insert(
                    oid,
                    LiveObjectRead {
                        document_session: edit.document_session.clone(),
                        document_fingerprint: doc_fp.clone(),
                        object_fingerprint: String::new(),
                        present: false,
                        exact_verified: false,
                    },
                );
            } else if let Some(ref new_fp) = upd.object_fingerprint {
                self.live_reads.insert(
                    oid,
                    LiveObjectRead {
                        document_session: edit.document_session.clone(),
                        document_fingerprint: doc_fp.clone(),
                        object_fingerprint: normalize_fingerprint(new_fp),
                        present: true,
                        exact_verified: false,
                    },
                );
            }
        }

        let doc_changed = self
            .live_document_fingerprint
            .as_deref()
            .is_some_and(|prev| prev != doc_fp);
        self.live_document_session = Some(edit.document_session.clone());
        self.live_document_fingerprint = Some(doc_fp);
        if let Some(serial) = edit.undo_top_serial {
            self.live_undo_top_serial = Some(serial);
        }

        let mut affected_indices = BTreeSet::new();
        if all_affected_ids.is_empty() && doc_changed {
            for (idx, entry) in self.blocks.iter_mut().enumerate() {
                if !entry.markers.is_provider_claim
                    && !entry.block.undone
                    && entry.markers.confirmed_publication
                    && !entry.block.object_ids.is_empty()
                {
                    entry.markers.edited_since_receipt = true;
                    affected_indices.insert(idx);
                }
            }
        } else {
            for oid in &all_affected_ids {
                if let Some(indices) = self.object_index.get(oid) {
                    for &idx in indices {
                        if let Some(entry) = self.blocks.get_mut(idx)
                            && !entry.markers.is_provider_claim
                            && !entry.block.undone
                            && entry.markers.confirmed_publication
                        {
                            entry.markers.edited_since_receipt = true;
                            affected_indices.insert(idx);
                        }
                    }
                }
            }
        }

        Ok(self.recompute_indices(affected_indices))
    }

    /// Mark blocks associated with an undone AI serial as `UndoneEffect` without
    /// fabricating a document fingerprint when called from a modeling Undo receipt.
    pub(crate) fn mark_undo_from_publication(
        &mut self,
        undone_serial: Option<u64>,
        new_undo_top: Option<u64>,
        undo_call_id: &str,
    ) -> Vec<String> {
        self.live_undo_top_serial = new_undo_top;
        let mut affected = BTreeSet::new();
        for (idx, entry) in self.blocks.iter_mut().enumerate() {
            if entry.markers.is_provider_claim {
                continue;
            }
            let matches_serial = undone_serial.is_some_and(|target| {
                entry
                    .block
                    .associations
                    .iter()
                    .any(|a| !a.undo_performed && a.undo_serial == Some(target))
            });
            let matches_call = entry.block.call_id.as_deref() == Some(undo_call_id);
            if matches_serial || matches_call {
                entry.block.undone = true;
                for assoc in &mut entry.block.associations {
                    if matches_serial && assoc.undo_serial == undone_serial {
                        assoc.undo_performed = true;
                    }
                }
                for oid in &entry.block.object_ids {
                    self.live_reads.remove(oid);
                }
                affected.insert(idx);
            }
        }
        self.recompute_indices(affected)
    }

    /// Record an Undo event (from AI `Action::Undo` or host Undo) and recompute ONLY affected blocks.
    pub fn record_undo(&mut self, undo: HostUndoEvent) -> Result<Vec<String>, &'static str> {
        undo.validate()?;
        let doc_fp = normalize_fingerprint(&undo.document_fingerprint);
        let undone_obj_ids: HashSet<String> = normalize_object_ids(&undo.undone_object_ids)?
            .into_iter()
            .collect();
        let undone_receipt_ids: HashSet<&str> =
            undo.undone_receipt_ids.iter().map(String::as_str).collect();

        let doc_changed = self
            .live_document_fingerprint
            .as_deref()
            .is_some_and(|prev| prev != doc_fp);
        self.live_document_session = Some(undo.document_session.clone());
        self.live_document_fingerprint = Some(doc_fp);
        self.live_undo_top_serial = undo.undo_top_serial;

        let mut affected_indices = BTreeSet::new();
        for (idx, entry) in self.blocks.iter_mut().enumerate() {
            if entry.markers.is_provider_claim {
                continue;
            }
            let matches_serial = undo.undone_serial.is_some_and(|target_serial| {
                entry
                    .block
                    .associations
                    .iter()
                    .any(|a| !a.undo_performed && a.undo_serial == Some(target_serial))
            });
            let matches_receipt = entry
                .block
                .associations
                .iter()
                .any(|a| undone_receipt_ids.contains(a.receipt_id.as_str()));
            let matches_object = entry
                .block
                .object_ids
                .iter()
                .any(|oid| undone_obj_ids.contains(oid));

            if matches_serial || matches_receipt || matches_object {
                entry.block.undone = true;
                for assoc in &mut entry.block.associations {
                    if matches_serial && assoc.undo_serial == undo.undone_serial
                        || undone_receipt_ids.contains(assoc.receipt_id.as_str())
                        || assoc
                            .object_ids
                            .iter()
                            .any(|oid| undone_obj_ids.contains(oid))
                    {
                        assoc.undo_performed = true;
                    }
                }
                for oid in &entry.block.object_ids {
                    self.live_reads.remove(oid);
                }
                affected_indices.insert(idx);
            } else if doc_changed
                && !entry.block.undone
                && entry.markers.verified_document_fingerprint.is_some()
            {
                affected_indices.insert(idx);
            }
        }
        for oid in &undone_obj_ids {
            self.live_reads.remove(oid);
        }

        Ok(self.recompute_indices(affected_indices))
    }

    /// Synchronize live opaque document context and recompute only affected blocks.
    pub fn sync_context(&mut self, ctx: HostContextSync) -> Result<Vec<String>, &'static str> {
        ctx.validate()?;
        let doc_fp = normalize_fingerprint(&ctx.document_fingerprint);
        let doc_changed = self
            .live_document_fingerprint
            .as_deref()
            .is_some_and(|prev| prev != doc_fp)
            || self
                .live_document_session
                .as_deref()
                .is_some_and(|prev| prev != ctx.document_session);

        self.live_document_session = Some(ctx.document_session.clone());
        self.live_document_fingerprint = Some(doc_fp);
        if let Some(serial) = ctx.undo_top_serial {
            self.live_undo_top_serial = Some(serial);
        }

        let existing_set: HashSet<String> = ctx
            .existing_object_ids
            .iter()
            .map(|id| id.to_ascii_lowercase())
            .collect();
        let complete_scan = ctx.existing_object_ids_complete == Some(true);

        let mut affected = BTreeSet::new();
        for (idx, entry) in self.blocks.iter_mut().enumerate() {
            if entry.markers.is_provider_claim || entry.block.undone {
                continue;
            }
            let missing_object = complete_scan
                && entry
                    .block
                    .object_ids
                    .iter()
                    .any(|oid| !existing_set.contains(oid));
            if missing_object {
                entry.markers.edited_since_receipt = true;
                affected.insert(idx);
            } else if doc_changed && entry.markers.verified_document_fingerprint.is_some() {
                affected.insert(idx);
            }
        }

        Ok(self.recompute_indices(affected))
    }

    /// Export an authority-free, fingerprint-free transcript history archive.
    pub fn export_history_archive(
        &self,
        document_context: &str,
    ) -> Result<TranscriptHistoryArchive, &'static str> {
        if !valid_session(document_context) {
            return Err("transcript_history_invalid");
        }
        let blocks: Vec<TranscriptBlock> = self
            .blocks
            .iter()
            .map(|entry| {
                let mut blk = entry.block.clone();
                blk.authority_active = false;
                blk
            })
            .collect();
        let archive = TranscriptHistoryArchive {
            schema: HISTORY_SCHEMA.to_owned(),
            version: VERSION,
            document_context: document_context.to_owned(),
            dropped_count: self.dropped_count,
            blocks,
            authority_carried: false,
            requires_current_reads: true,
            requires_fresh_authority: true,
        };
        archive.validate()?;
        Ok(archive)
    }

    /// Reopen an authority-free transcript history archive against the current
    /// document context. Never recreates live approvals, tickets, permits,
    /// publication callbacks, or Undo, and never marks reopened blocks `CurrentRead`.
    pub fn reopen_history_archive(
        &mut self,
        archive: TranscriptHistoryArchive,
        current: HostContextSync,
    ) -> Result<(), &'static str> {
        archive.validate()?;
        current.validate()?;
        if archive.document_context != current.document_session {
            return Err("transcript_history_document_mismatch");
        }
        self.clear();
        self.live_document_session = Some(current.document_session.clone());
        self.live_document_fingerprint = Some(normalize_fingerprint(&current.document_fingerprint));
        self.live_undo_top_serial = current.undo_top_serial;
        self.dropped_count = archive.dropped_count;

        let existing_set: HashSet<String> = current
            .existing_object_ids
            .iter()
            .map(|id| id.to_ascii_lowercase())
            .collect();
        let complete_scan = current.existing_object_ids_complete == Some(true);

        for mut blk in archive.blocks {
            self.next_seq = self.next_seq.max(blk.sequence);
            self.next_event_seq = self.next_event_seq.max(blk.revision);
            blk.authority_active = false;
            blk.object_ids = blk
                .object_ids
                .into_iter()
                .map(|id| id.to_ascii_lowercase())
                .collect();

            let mut markers = BlockMarkers::default();
            match blk.kind {
                BlockKind::ProviderClaim => {
                    markers.is_provider_claim = true;
                    blk.exact_verified = false;
                    blk.exported = false;
                }
                BlockKind::UnexecutedProposal | BlockKind::AwaitingReview => {
                    blk.kind = BlockKind::UnexecutedProposal;
                    blk.exact_verified = false;
                    blk.exported = false;
                    blk.reason = "reopened_authority_free_not_executed".to_owned();
                }
                BlockKind::UndoneEffect => {
                    blk.undone = true;
                    blk.exact_verified = false;
                    blk.exported = false;
                    blk.historical = true;
                }
                BlockKind::StaleRead => {
                    markers.confirmed_publication = !blk.associations.is_empty();
                    markers.edited_since_receipt = true;
                    blk.exact_verified = false;
                    blk.historical = true;
                }
                BlockKind::HistoricalPublication | BlockKind::CurrentRead => {
                    let has_export_assoc = blk.associations.iter().any(|a| a.exported);
                    let has_applied_assoc = blk.associations.iter().any(|a| a.applied);
                    markers.confirmed_publication = !blk.associations.is_empty();
                    markers.is_export_only = has_export_assoc && !has_applied_assoc;
                    blk.exact_verified = false;
                    blk.historical = true;
                    let missing_obj = complete_scan
                        && blk.object_ids.iter().any(|oid| !existing_set.contains(oid));
                    if missing_obj {
                        markers.edited_since_receipt = true;
                        blk.kind = BlockKind::StaleRead;
                        blk.reason = "object_missing_on_reopen".to_owned();
                    } else {
                        blk.kind = BlockKind::HistoricalPublication;
                        blk.reason = "reopened_requires_fresh_read".to_owned();
                    }
                }
            }
            for assoc in &blk.associations {
                let hr = HostReceipt {
                    receipt_id: assoc.receipt_id.clone(),
                    source: assoc.source,
                    call_id: assoc.call_id.clone(),
                    tool: assoc.tool.clone(),
                    document_session: current.document_session.clone(),
                    document_fingerprint: None,
                    undo_serial: assoc.undo_serial,
                    applied: assoc.applied,
                    exported: assoc.exported,
                    undo_performed: assoc.undo_performed,
                    object_ids: assoc.object_ids.clone(),
                    object_fingerprints: BTreeMap::new(),
                    target_block_id: Some(blk.block_id.clone()),
                };
                self.recorded_receipts.insert(assoc.receipt_id.clone(), hr);
            }
            self.blocks.push(BlockEntry {
                block: blk,
                markers,
            });
        }
        self.rebuild_indices();
        Ok(())
    }

    /// Seed historical authority-free transcript blocks from a validated `ResumeCapsule`.
    pub(crate) fn seed_from_resume_capsule(
        &mut self,
        capsule: &crate::resume_capsule::ResumeCapsule,
        current: &crate::resume_capsule::ResumeDocumentState,
    ) {
        self.clear();
        self.live_document_session = Some(current.document_context.clone());
        self.live_document_fingerprint = Some(normalize_fingerprint(&current.document_fingerprint));
        self.live_undo_top_serial = current.undo_top_serial;

        let existing_set: HashSet<String> = current
            .existing_object_ids
            .iter()
            .map(|id| id.to_ascii_lowercase())
            .collect();
        let complete_scan = current.existing_object_ids_complete == Some(true);

        for receipt in &capsule.receipts {
            if self.blocks.len() >= MAX_BLOCKS {
                self.dropped_count = self.dropped_count.saturating_add(1);
                continue;
            }
            let block_id = self.next_block_id();
            let seq = self.next_seq;
            let rev = self.next_event();
            let object_ids: Vec<String> = receipt
                .object_ids
                .iter()
                .map(|id| id.to_ascii_lowercase())
                .collect();
            let source = match receipt.source {
                crate::resume_capsule::ReceiptSource::ModelingPublication => {
                    ReceiptSource::ModelingPublication
                }
                crate::resume_capsule::ReceiptSource::BoxVerification => {
                    ReceiptSource::BoxVerification
                }
                crate::resume_capsule::ReceiptSource::AcceptedReview => {
                    ReceiptSource::AcceptedReview
                }
                crate::resume_capsule::ReceiptSource::LocalExport => ReceiptSource::LocalExport,
                // Save/open/import receipts (PR #1160) are host-completed file
                // actions; they are not exports of selected objects.
                crate::resume_capsule::ReceiptSource::LocalFileAction => ReceiptSource::HostReceipt,
            };
            let is_export = source == ReceiptSource::LocalExport;
            let exported = is_export && receipt.confirmed;
            let confirmed = if is_export {
                receipt.confirmed
            } else {
                receipt.applied && receipt.confirmed
            };
            let missing_obj =
                complete_scan && object_ids.iter().any(|oid| !existing_set.contains(oid));
            let (kind, reason) = if receipt.undo_performed {
                (BlockKind::UndoneEffect, "resumed_undone_effect")
            } else if !confirmed {
                (BlockKind::UnexecutedProposal, "resumed_unconfirmed_receipt")
            } else if missing_obj {
                (BlockKind::StaleRead, "object_missing_on_resume")
            } else {
                (
                    BlockKind::HistoricalPublication,
                    "resumed_historical_receipt",
                )
            };
            let receipt_id = format!("resumed:{}:{}", receipt.call_id, source.as_str());
            let assoc = EvidenceAssociation {
                receipt_id: receipt_id.clone(),
                source,
                call_id: receipt.call_id.clone(),
                tool: receipt.tool.clone(),
                applied: receipt.applied,
                exported,
                undo_performed: receipt.undo_performed,
                undo_serial: receipt.undo_serial,
                object_ids: object_ids.clone(),
                historical: true,
            };
            self.blocks.push(BlockEntry {
                block: TranscriptBlock {
                    block_id,
                    sequence: seq,
                    revision: rev,
                    recompute_count: 1,
                    kind,
                    original_text: None,
                    call_id: Some(receipt.call_id.clone()),
                    tool: Some(receipt.tool.clone()),
                    exact_verified: false,
                    exported,
                    historical: true,
                    undone: receipt.undo_performed,
                    authority_active: false,
                    object_ids,
                    associations: vec![assoc],
                    reason: reason.to_owned(),
                },
                markers: BlockMarkers {
                    confirmed_publication: confirmed || receipt.undo_performed,
                    is_export_only: is_export,
                    edited_since_receipt: missing_obj,
                    ..BlockMarkers::default()
                },
            });
        }
        for item in &capsule.unresolved_work {
            if self.blocks.len() >= MAX_BLOCKS {
                self.dropped_count = self.dropped_count.saturating_add(1);
                continue;
            }
            let block_id = self.next_block_id();
            let seq = self.next_seq;
            let rev = self.next_event();
            self.blocks.push(BlockEntry {
                block: TranscriptBlock {
                    block_id,
                    sequence: seq,
                    revision: rev,
                    recompute_count: 1,
                    kind: BlockKind::UnexecutedProposal,
                    original_text: Some(item.summary.clone()),
                    call_id: item.related_call_id.clone(),
                    tool: None,
                    exact_verified: false,
                    exported: false,
                    historical: true,
                    undone: false,
                    authority_active: false,
                    object_ids: Vec::new(),
                    associations: Vec::new(),
                    reason: "resumed_unresolved_work".to_owned(),
                },
                markers: BlockMarkers::default(),
            });
        }
        self.rebuild_indices();
    }

    pub fn blocks(&self) -> Vec<TranscriptBlock> {
        self.blocks.iter().map(|e| e.block.clone()).collect()
    }

    pub fn summary(&self) -> Value {
        let mut provider_claim = 0usize;
        let mut unexecuted_proposal = 0usize;
        let mut awaiting_review = 0usize;
        let mut historical_publication = 0usize;
        let mut current_read = 0usize;
        let mut stale_read = 0usize;
        let mut undone_effect = 0usize;
        let mut exact_verified_count = 0usize;
        let mut exported_count = 0usize;

        for entry in &self.blocks {
            match entry.block.kind {
                BlockKind::ProviderClaim => provider_claim += 1,
                BlockKind::UnexecutedProposal => unexecuted_proposal += 1,
                BlockKind::AwaitingReview => awaiting_review += 1,
                BlockKind::HistoricalPublication => historical_publication += 1,
                BlockKind::CurrentRead => current_read += 1,
                BlockKind::StaleRead => stale_read += 1,
                BlockKind::UndoneEffect => undone_effect += 1,
            }
            if entry.block.exact_verified {
                exact_verified_count += 1;
            }
            if entry.block.exported {
                exported_count += 1;
            }
        }

        json!({
            "schema": SCHEMA,
            "block_count": self.blocks.len(),
            "dropped_count": self.dropped_count,
            "exact_verified_count": exact_verified_count,
            "exported_count": exported_count,
            "counts": {
                "provider_claim": provider_claim,
                "unexecuted_proposal": unexecuted_proposal,
                "awaiting_review": awaiting_review,
                "historical_publication": historical_publication,
                "current_read": current_read,
                "stale_read": stale_read,
                "undone_effect": undone_effect,
            },
            "authority_carried": false,
            "live_authority_recreated": false,
            "fingerprint_exposed": false,
        })
    }

    pub fn snapshot(
        &self,
        live_approvals_count: usize,
        live_tickets_count: usize,
        live_permits_count: usize,
    ) -> Value {
        let mut summary = self.summary();
        if let Some(map) = summary.as_object_mut() {
            map.insert("read_only".into(), json!(true));
            map.insert("version".into(), json!(VERSION));
            map.insert("max_blocks".into(), json!(MAX_BLOCKS));
            map.insert("event_sequence".into(), json!(self.next_event_seq));
            map.insert("live_approvals_count".into(), json!(live_approvals_count));
            map.insert("live_tickets_count".into(), json!(live_tickets_count));
            map.insert("live_permits_count".into(), json!(live_permits_count));
            map.insert("blocks".into(), json!(self.blocks()));
        }
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID_1: &str = "11111111-1111-1111-1111-111111111111";

    #[test]
    fn provider_claim_never_sets_verified_or_exported() {
        let mut store = Store::default();
        let id = store
            .record_provider_claim("airtight and exported")
            .unwrap();
        let blocks = store.blocks();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].block_id, id);
        assert_eq!(blocks[0].kind, BlockKind::ProviderClaim);
        assert!(!blocks[0].exact_verified);
        assert!(!blocks[0].exported);
        assert_eq!(
            blocks[0].original_text.as_deref(),
            Some("airtight and exported")
        );
    }

    #[test]
    fn archive_rejects_forbidden_keys_and_claim_elevation() {
        let mut store = Store::default();
        store.record_provider_claim("airtight and exported");
        let archive = store.export_history_archive("doc-1").unwrap();
        let mut val = serde_json::to_value(&archive).unwrap();
        val["ticket"] = json!("forged");
        assert_eq!(
            TranscriptHistoryArchive::parse_json(&val.to_string()).unwrap_err(),
            "transcript_history_forbidden_field"
        );

        let mut tampered = archive;
        tampered.blocks[0].exact_verified = true;
        assert_eq!(
            tampered.validate().unwrap_err(),
            "transcript_history_claim_elevation_forbidden"
        );
        let mut fp_leak =
            serde_json::to_value(store.export_history_archive("doc-1").unwrap()).unwrap();
        fp_leak["document_fingerprint"] = json!("aaaa");
        assert_eq!(
            TranscriptHistoryArchive::parse_json(&fp_leak.to_string()).unwrap_err(),
            "transcript_history_forbidden_field"
        );
        let _ = UUID_1;
    }
}
