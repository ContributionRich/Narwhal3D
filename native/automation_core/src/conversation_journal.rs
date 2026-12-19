//! SPDX-License-Identifier: GPL-3.0-or-later
//! Crash-safe, versioned append/checkpoint local conversation notebook.
//!
//! Persists sanitized user/assistant/status text and committed provenance under
//! an application-selected private root. Reopening is strictly display-only:
//! `pending_count` is always `0`, `mode` is always `review`, zero tickets/permits
//! or Build-mode authority are carried, and any pending/cancelled/truncated-tail
//! turn reloads as `interrupted`.

use crate::{
    capability_manifest::sha256_hex,
    catalog,
    json::strict_json,
    modeling::Mode,
    resume_capsule::{CommittedObject, ReceiptProvenance},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub const SCHEMA: &str = "narwhal.ai.conversation_journal.v1";
pub const VERSION: u32 = 1;
pub const MAX_NOTEBOOKS: usize = 32;
pub const MAX_RECORDS_PER_NOTEBOOK: usize = 256;
pub const MAX_RECORD_BYTES: usize = 32_768;
pub const MAX_TEXT_BYTES: usize = 16_384;
pub const MAX_NOTEBOOK_BYTES: usize = 1_048_576;
pub const MAX_NOTEBOOK_ID_LEN: usize = 96;
pub const MAX_PROVENANCE_OBJECTS: usize = 64;
pub const MAX_PROVENANCE_RECEIPTS: usize = 64;
const MAX_RECEIPT_OBJECTS: usize = 48;
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

const CHECKSUM_DOMAIN_RECORD: &[u8] = b"narwhal.ai.conversation_journal.record.v1\0";
const CHECKSUM_DOMAIN_CHECKPOINT: &[u8] = b"narwhal.ai.conversation_journal.checkpoint.v1\0";

static TMP_NONCE: AtomicU64 = AtomicU64::new(1);

/// Keys that must NEVER appear inside persisted journal records, checkpoints, or inputs.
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
    "approval_token",
    "proposal",
    "proposals",
    "owner",
    "permit",
    "permits",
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
    "opaque_reasoning",
    "encrypted_content",
    "reasoning",
    "replay_items",
    "provider_path",
    "file_path",
    "destination",
];

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntryRole {
    User,
    Assistant,
    Status,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TurnState {
    #[default]
    Idle,
    Pending,
    Completed,
    Cancelled,
    Interrupted,
}

impl TurnState {
    fn project_for_reopen(self, interrupted_tail: bool) -> Self {
        if interrupted_tail {
            return Self::Interrupted;
        }
        match self {
            Self::Pending | Self::Cancelled | Self::Interrupted => Self::Interrupted,
            Self::Idle => Self::Idle,
            Self::Completed => Self::Completed,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct SanitizedProvenance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_context: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub committed_objects: Vec<CommittedObject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<ReceiptProvenance>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JournalEventInput {
    pub seq: u64,
    pub role: EntryRole,
    pub text: String,
    #[serde(default)]
    pub turn_state: Option<TurnState>,
    #[serde(default)]
    pub provenance: Option<SanitizedProvenance>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JournalEntry {
    pub seq: u64,
    pub role: EntryRole,
    pub text: String,
    pub turn_state: TurnState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<SanitizedProvenance>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OpenedNotebook {
    pub schema: String,
    pub version: u32,
    pub notebook_id: String,
    pub entries: Vec<JournalEntry>,
    pub last_seq: u64,
    pub turn_state: TurnState,
    pub interrupted_tail: bool,
    pub truncated_tail_bytes: usize,
    pub pending_count: usize,
    pub mode: Mode,
    pub display_only: bool,
    pub authority_carried: bool,
    pub tickets_carried: usize,
    pub permits_carried: usize,
    pub build_authority_carried: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<SanitizedProvenance>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NotebookSummary {
    pub notebook_id: String,
    pub last_seq: u64,
    pub entry_count: usize,
    pub turn_state: TurnState,
    pub interrupted_tail: bool,
    pub corrupted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub pending_count: usize,
    pub mode: Mode,
    pub display_only: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeleteResult {
    pub deleted: bool,
    pub notebook_id: String,
    pub document_objects_touched: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct StoredRecordPayload {
    schema: String,
    version: u32,
    notebook_id: String,
    seq: u64,
    role: EntryRole,
    text: String,
    turn_state: TurnState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provenance: Option<SanitizedProvenance>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct StoredRecordEnvelope {
    kind: String,
    payload: StoredRecordPayload,
    checksum: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct StoredCheckpointPayload {
    schema: String,
    version: u32,
    notebook_id: String,
    last_seq: u64,
    turn_state: TurnState,
    entries: Vec<JournalEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provenance: Option<SanitizedProvenance>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct StoredCheckpointEnvelope {
    kind: String,
    payload: StoredCheckpointPayload,
    checksum: String,
}

/// Strictly validate a notebook ID.
/// Accepts only `[A-Za-z0-9_-]`, 1..=MAX_NOTEBOOK_ID_LEN bytes, rejecting
/// path traversal (`..`), slashes (`/` or `\`), NUL, drive letters, and control chars.
pub fn validate_notebook_id(notebook_id: &str) -> Result<(), &'static str> {
    if notebook_id.is_empty()
        || notebook_id.len() > MAX_NOTEBOOK_ID_LEN
        || !notebook_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("journal_invalid_notebook_id");
    }
    Ok(())
}

/// Sanitize display text for the journal: normalizes `\r\n` / `\r` to `\n`,
/// strips unsafe control characters (preserving `\n` and `\t`), and rejects
/// empty or oversized text.
pub fn sanitize_entry_text(input: &str) -> Result<String, &'static str> {
    if input.bytes().any(|b| b == 0) {
        return Err("journal_invalid_text");
    }
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut cleaned = String::with_capacity(normalized.len().min(MAX_TEXT_BYTES));
    for ch in normalized.chars() {
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            if cleaned.len() + ch.len_utf8() > MAX_TEXT_BYTES {
                return Err("journal_record_too_large");
            }
            cleaned.push(ch);
        }
    }
    if cleaned.trim().is_empty() {
        return Err("journal_invalid_text");
    }
    Ok(cleaned)
}

fn valid_id(value: &str, max_len: usize) -> bool {
    !value.is_empty() && value.len() <= max_len && !value.chars().any(char::is_control)
}

fn valid_non_nil_uuid(id: &str) -> bool {
    catalog::uuid(id) && !id.eq_ignore_ascii_case(NIL_UUID)
}

fn reject_forbidden_keys(value: &Value) -> Result<(), &'static str> {
    match value {
        Value::Object(map) => {
            for (key, val) in map {
                let lower = key.to_ascii_lowercase();
                if FORBIDDEN_KEYS.contains(&lower.as_str()) {
                    return Err("journal_forbidden_field");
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

fn validate_provenance(prov: &SanitizedProvenance) -> Result<(), &'static str> {
    if let Some(ref ctx) = prov.document_context
        && !valid_id(ctx, 256)
    {
        return Err("journal_invalid_provenance");
    }
    if prov.committed_objects.len() > MAX_PROVENANCE_OBJECTS {
        return Err("journal_provenance_budget");
    }
    let mut seen_objects = HashSet::new();
    for obj in &prov.committed_objects {
        if !valid_non_nil_uuid(&obj.object_id)
            || !seen_objects.insert(obj.object_id.to_ascii_lowercase())
            || !valid_id(&obj.call_id, 128)
            || obj.step_id.as_deref().is_some_and(|s| !valid_id(s, 48))
            || !valid_id(&obj.operation, 64)
        {
            return Err("journal_invalid_provenance");
        }
    }
    if prov.receipts.len() > MAX_PROVENANCE_RECEIPTS {
        return Err("journal_provenance_budget");
    }
    let mut seen_receipts = HashSet::new();
    for receipt in &prov.receipts {
        if !valid_id(&receipt.call_id, 128)
            || !seen_receipts.insert((receipt.source, receipt.call_id.as_str()))
            || !valid_id(&receipt.tool, 64)
            || receipt.object_ids.len() > MAX_RECEIPT_OBJECTS
            || (receipt.undo_performed && !receipt.object_ids.is_empty())
        {
            return Err("journal_invalid_provenance");
        }
        let mut receipt_objs = HashSet::new();
        for id in &receipt.object_ids {
            if !valid_non_nil_uuid(id) || !receipt_objs.insert(id.to_ascii_lowercase()) {
                return Err("journal_invalid_provenance");
            }
        }
    }
    let val = serde_json::to_value(prov).map_err(|_| "journal_invalid_provenance")?;
    reject_forbidden_keys(&val)?;
    Ok(())
}

fn merge_provenance(
    acc: &mut Option<SanitizedProvenance>,
    incoming: &SanitizedProvenance,
) -> Result<(), &'static str> {
    let target = acc.get_or_insert_with(SanitizedProvenance::default);
    if let Some(ref ctx) = incoming.document_context {
        target.document_context = Some(ctx.clone());
    }
    for obj in &incoming.committed_objects {
        if let Some(existing) = target
            .committed_objects
            .iter_mut()
            .find(|cur| cur.object_id.eq_ignore_ascii_case(&obj.object_id))
        {
            *existing = obj.clone();
        } else {
            if target.committed_objects.len() >= MAX_PROVENANCE_OBJECTS {
                target.committed_objects.remove(0);
            }
            target.committed_objects.push(obj.clone());
        }
    }
    for receipt in &incoming.receipts {
        if let Some(existing) = target
            .receipts
            .iter_mut()
            .find(|cur| cur.source == receipt.source && cur.call_id == receipt.call_id)
        {
            *existing = receipt.clone();
        } else {
            if target.receipts.len() >= MAX_PROVENANCE_RECEIPTS {
                target.receipts.remove(0);
            }
            target.receipts.push(receipt.clone());
        }
    }
    validate_provenance(target)
}

fn compute_checksum<T: Serialize>(domain: &[u8], payload: &T) -> Result<String, &'static str> {
    let canonical = serde_json::to_vec(payload).map_err(|_| "journal_encode_error")?;
    let mut buf = Vec::with_capacity(domain.len() + canonical.len());
    buf.extend_from_slice(domain);
    buf.extend_from_slice(&canonical);
    Ok(sha256_hex(&buf))
}

fn verify_checksum_hex(expected: &str, actual: &str) -> bool {
    if expected.len() != 64 || actual.len() != 64 {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in expected.bytes().zip(actual.bytes()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn derive_turn_state(
    role: EntryRole,
    requested: Option<TurnState>,
    current: TurnState,
) -> TurnState {
    if let Some(explicit) = requested {
        return explicit;
    }
    match role {
        EntryRole::User => TurnState::Pending,
        EntryRole::Assistant => TurnState::Completed,
        EntryRole::Status => current,
    }
}

fn validate_private_root(root: &Path) -> Result<(), &'static str> {
    let raw = root.as_os_str();
    if raw.is_empty() {
        return Err("journal_invalid_root");
    }
    if let Some(s) = raw.to_str()
        && s.bytes().any(|b| b == 0)
    {
        return Err("journal_invalid_root");
    }
    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err("journal_invalid_root");
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("journal_io_error"),
    }
    Ok(())
}

fn notebook_filename(notebook_id: &str) -> String {
    format!("{notebook_id}.journal")
}

fn build_opened(
    notebook_id: String,
    entries: Vec<JournalEntry>,
    last_seq: u64,
    raw_turn_state: TurnState,
    interrupted_tail: bool,
    truncated_tail_bytes: usize,
    provenance: Option<SanitizedProvenance>,
) -> OpenedNotebook {
    OpenedNotebook {
        schema: SCHEMA.to_owned(),
        version: VERSION,
        notebook_id,
        entries,
        last_seq,
        turn_state: raw_turn_state.project_for_reopen(interrupted_tail),
        interrupted_tail,
        truncated_tail_bytes,
        pending_count: 0,
        mode: Mode::Review,
        display_only: true,
        authority_carried: false,
        tickets_carried: 0,
        permits_carried: 0,
        build_authority_carried: false,
        provenance,
    }
}

struct RecoveredFile {
    opened: OpenedNotebook,
    valid_prefix_bytes: usize,
}

fn parse_and_recover_bytes(notebook_id: &str, bytes: &[u8]) -> Result<RecoveredFile, &'static str> {
    if bytes.len() > MAX_NOTEBOOK_BYTES {
        return Err("journal_oversized");
    }
    if bytes.is_empty() {
        let opened = build_opened(
            notebook_id.to_owned(),
            Vec::new(),
            0,
            TurnState::Interrupted,
            true,
            0,
            None,
        );
        return Ok(RecoveredFile {
            opened,
            valid_prefix_bytes: 0,
        });
    }

    let mut entries: Vec<JournalEntry> = Vec::new();
    let mut last_seq: u64 = 0;
    let mut raw_turn_state = TurnState::Idle;
    let mut provenance: Option<SanitizedProvenance> = None;
    let mut interrupted_tail = false;
    let mut truncated_tail_bytes = 0usize;
    let mut valid_prefix_bytes = 0usize;

    let mut offset = 0usize;
    let mut line_index = 0usize;
    while offset < bytes.len() {
        let remaining = bytes.get(offset..).ok_or("journal_corrupted")?;
        if let Some(rel_nl) = remaining.iter().position(|&b| b == b'\n') {
            let line_bytes = remaining.get(..rel_nl).ok_or("journal_corrupted")?;
            let line_end = offset + rel_nl + 1;
            if line_bytes.is_empty() {
                return Err("journal_corrupted");
            }
            let line_str = std::str::from_utf8(line_bytes).map_err(|_| "journal_corrupted")?;
            let value = strict_json(line_str).map_err(|_| "journal_corrupted")?;
            reject_forbidden_keys(&value)?;
            let kind = value
                .get("kind")
                .and_then(Value::as_str)
                .ok_or("journal_corrupted")?;

            if kind == "checkpoint" {
                if line_index != 0 {
                    return Err("journal_corrupted");
                }
                let env: StoredCheckpointEnvelope =
                    serde_json::from_value(value).map_err(|_| "journal_corrupted")?;
                let expected = compute_checksum(CHECKSUM_DOMAIN_CHECKPOINT, &env.payload)?;
                if !verify_checksum_hex(&env.checksum, &expected) {
                    return Err("journal_checksum_mismatch");
                }
                if env.payload.schema != SCHEMA || env.payload.version != VERSION {
                    return Err("journal_unsupported_version");
                }
                if env.payload.notebook_id != notebook_id {
                    return Err("journal_notebook_mismatch");
                }
                if env.payload.entries.len() > MAX_RECORDS_PER_NOTEBOOK {
                    return Err("journal_record_limit");
                }
                let mut prev_seq = 0u64;
                for entry in &env.payload.entries {
                    if entry.seq == 0 || entry.seq > env.payload.last_seq {
                        return Err("journal_corrupted");
                    }
                    if entry.seq <= prev_seq {
                        return Err("journal_duplicate_sequence");
                    }
                    prev_seq = entry.seq;
                    let _ = sanitize_entry_text(&entry.text)?;
                    if let Some(ref p) = entry.provenance {
                        validate_provenance(p)?;
                    }
                }
                if let Some(ref p) = env.payload.provenance {
                    validate_provenance(p)?;
                    merge_provenance(&mut provenance, p)?;
                }
                entries = env.payload.entries;
                last_seq = env.payload.last_seq;
                raw_turn_state = env.payload.turn_state;
            } else if kind == "record" {
                if line_bytes.len() > MAX_RECORD_BYTES {
                    return Err("journal_record_too_large");
                }
                let env: StoredRecordEnvelope =
                    serde_json::from_value(value).map_err(|_| "journal_corrupted")?;
                let expected = compute_checksum(CHECKSUM_DOMAIN_RECORD, &env.payload)?;
                if !verify_checksum_hex(&env.checksum, &expected) {
                    return Err("journal_checksum_mismatch");
                }
                if env.payload.schema != SCHEMA || env.payload.version != VERSION {
                    return Err("journal_unsupported_version");
                }
                if env.payload.notebook_id != notebook_id {
                    return Err("journal_notebook_mismatch");
                }
                if env.payload.seq == 0 {
                    return Err("journal_invalid_sequence");
                }
                if env.payload.seq <= last_seq {
                    return Err("journal_duplicate_sequence");
                }
                if env.payload.seq != last_seq + 1 {
                    return Err("journal_sequence_gap");
                }
                if entries.len() >= MAX_RECORDS_PER_NOTEBOOK {
                    return Err("journal_record_limit");
                }
                let clean_text = sanitize_entry_text(&env.payload.text)?;
                if let Some(ref p) = env.payload.provenance {
                    validate_provenance(p)?;
                    merge_provenance(&mut provenance, p)?;
                }
                entries.push(JournalEntry {
                    seq: env.payload.seq,
                    role: env.payload.role,
                    text: clean_text,
                    turn_state: env.payload.turn_state,
                    provenance: env.payload.provenance,
                });
                last_seq = env.payload.seq;
                raw_turn_state = env.payload.turn_state;
            } else {
                return Err("journal_corrupted");
            }

            valid_prefix_bytes = line_end;
            offset = line_end;
            line_index += 1;
        } else {
            // Final slice without trailing newline: crash-interrupted tail.
            interrupted_tail = true;
            truncated_tail_bytes = remaining.len();
            break;
        }
    }

    let opened = build_opened(
        notebook_id.to_owned(),
        entries,
        last_seq,
        raw_turn_state,
        interrupted_tail,
        truncated_tail_bytes,
        provenance,
    );
    Ok(RecoveredFile {
        opened,
        valid_prefix_bytes,
    })
}

/// File-backed crash-safe conversation notebook store rooted under an
/// application-selected private directory.
#[derive(Clone, Debug)]
pub struct JournalStore {
    root: PathBuf,
}

impl JournalStore {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, &'static str> {
        let root = root.into();
        validate_private_root(&root)?;
        fs::create_dir_all(&root).map_err(|_| "journal_io_error")?;
        validate_private_root(&root)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn notebook_path(&self, notebook_id: &str) -> Result<PathBuf, &'static str> {
        validate_notebook_id(notebook_id)?;
        Ok(self.root.join(notebook_filename(notebook_id)))
    }

    fn read_existing_bytes(&self, path: &Path) -> Result<Vec<u8>, &'static str> {
        let meta = fs::symlink_metadata(path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "journal_not_found"
            } else {
                "journal_io_error"
            }
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("journal_symlink_refused");
        }
        if meta.len() > MAX_NOTEBOOK_BYTES as u64 {
            return Err("journal_oversized");
        }
        let bytes = fs::read(path).map_err(|_| "journal_io_error")?;
        if bytes.len() > MAX_NOTEBOOK_BYTES {
            return Err("journal_oversized");
        }
        Ok(bytes)
    }

    fn write_atomic_bytes<F>(
        &self,
        notebook_id: &str,
        target: &Path,
        payload_bytes: &[u8],
        before_rename: F,
    ) -> Result<(), &'static str>
    where
        F: FnOnce(&Path) -> Result<(), &'static str>,
    {
        if payload_bytes.len() > MAX_NOTEBOOK_BYTES {
            return Err("journal_oversized");
        }
        let nonce = TMP_NONCE.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".tmp-{notebook_id}-{}-{nonce}.journal", std::process::id());
        let tmp_path = self.root.join(tmp_name);
        let write_result = (|| -> Result<(), &'static str> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
                .map_err(|_| "journal_io_error")?;
            file.write_all(payload_bytes)
                .map_err(|_| "journal_io_error")?;
            file.flush().map_err(|_| "journal_io_error")?;
            file.sync_all().map_err(|_| "journal_io_error")?;
            drop(file);
            before_rename(&tmp_path)?;
            fs::rename(&tmp_path, target).map_err(|_| "journal_io_error")?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_result
    }

    fn count_notebooks(&self) -> Result<usize, &'static str> {
        let dir = fs::read_dir(&self.root).map_err(|_| "journal_io_error")?;
        let mut count = 0usize;
        for entry in dir {
            let entry = entry.map_err(|_| "journal_io_error")?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.starts_with(".tmp-") {
                continue;
            }
            if let Some(stem) = name_str.strip_suffix(".journal")
                && validate_notebook_id(stem).is_ok()
            {
                let meta = fs::symlink_metadata(entry.path()).map_err(|_| "journal_io_error")?;
                if !meta.file_type().is_symlink() && meta.is_file() {
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    pub fn list(&self) -> Result<Vec<NotebookSummary>, &'static str> {
        let dir = fs::read_dir(&self.root).map_err(|_| "journal_io_error")?;
        let mut ids = Vec::new();
        for entry in dir {
            let entry = entry.map_err(|_| "journal_io_error")?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.starts_with(".tmp-") {
                continue;
            }
            if let Some(stem) = name_str.strip_suffix(".journal")
                && validate_notebook_id(stem).is_ok()
            {
                let meta = fs::symlink_metadata(entry.path()).map_err(|_| "journal_io_error")?;
                if !meta.file_type().is_symlink() && meta.is_file() {
                    ids.push(stem.to_owned());
                }
            }
        }
        ids.sort();
        let mut summaries = Vec::with_capacity(ids.len());
        for id in ids {
            match self.open(&id) {
                Ok(nb) => summaries.push(NotebookSummary {
                    notebook_id: nb.notebook_id,
                    last_seq: nb.last_seq,
                    entry_count: nb.entries.len(),
                    turn_state: nb.turn_state,
                    interrupted_tail: nb.interrupted_tail,
                    corrupted: false,
                    error: None,
                    pending_count: 0,
                    mode: Mode::Review,
                    display_only: true,
                }),
                Err(code) => summaries.push(NotebookSummary {
                    notebook_id: id,
                    last_seq: 0,
                    entry_count: 0,
                    turn_state: TurnState::Interrupted,
                    interrupted_tail: false,
                    corrupted: true,
                    error: Some(code.to_owned()),
                    pending_count: 0,
                    mode: Mode::Review,
                    display_only: true,
                }),
            }
        }
        Ok(summaries)
    }

    pub fn open(&self, notebook_id: &str) -> Result<OpenedNotebook, &'static str> {
        let path = self.notebook_path(notebook_id)?;
        let bytes = self.read_existing_bytes(&path)?;
        let recovered = parse_and_recover_bytes(notebook_id, &bytes)?;
        Ok(recovered.opened)
    }

    pub fn append(
        &self,
        notebook_id: &str,
        event: JournalEventInput,
    ) -> Result<OpenedNotebook, &'static str> {
        let path = self.notebook_path(notebook_id)?;
        if event.seq == 0 {
            return Err("journal_invalid_sequence");
        }
        let clean_text = sanitize_entry_text(&event.text)?;
        if let Some(ref prov) = event.provenance {
            validate_provenance(prov)?;
        }

        let (mut existing, existing_len, had_interrupted_tail, valid_prefix_bytes, raw_bytes) =
            match fs::symlink_metadata(&path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err("journal_symlink_refused");
                    }
                    let bytes = self.read_existing_bytes(&path)?;
                    let recovered = parse_and_recover_bytes(notebook_id, &bytes)?;
                    let valid_prefix = recovered.valid_prefix_bytes;
                    let interrupted = recovered.opened.interrupted_tail;
                    let len = bytes.len();
                    (recovered.opened, len, interrupted, valid_prefix, bytes)
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    if self.count_notebooks()? >= MAX_NOTEBOOKS {
                        return Err("journal_notebook_limit");
                    }
                    let opened = build_opened(
                        notebook_id.to_owned(),
                        Vec::new(),
                        0,
                        TurnState::Idle,
                        false,
                        0,
                        None,
                    );
                    (opened, 0, false, 0, Vec::new())
                }
                Err(_) => return Err("journal_io_error"),
            };

        if event.seq <= existing.last_seq {
            return Err("journal_duplicate_sequence");
        }
        if event.seq != existing.last_seq + 1 {
            return Err("journal_sequence_gap");
        }
        if existing.entries.len() >= MAX_RECORDS_PER_NOTEBOOK {
            return Err("journal_record_limit");
        }

        let prev_turn_state = existing
            .entries
            .last()
            .map_or(TurnState::Idle, |e| e.turn_state);
        let next_turn_state = derive_turn_state(event.role, event.turn_state, prev_turn_state);
        let payload = StoredRecordPayload {
            schema: SCHEMA.to_owned(),
            version: VERSION,
            notebook_id: notebook_id.to_owned(),
            seq: event.seq,
            role: event.role,
            text: clean_text.clone(),
            turn_state: next_turn_state,
            provenance: event.provenance.clone(),
        };
        let payload_val = serde_json::to_value(&payload).map_err(|_| "journal_encode_error")?;
        reject_forbidden_keys(&payload_val)?;
        let checksum = compute_checksum(CHECKSUM_DOMAIN_RECORD, &payload)?;
        let envelope = StoredRecordEnvelope {
            kind: "record".to_owned(),
            payload,
            checksum,
        };
        let mut line = serde_json::to_vec(&envelope).map_err(|_| "journal_encode_error")?;
        if line.len() > MAX_RECORD_BYTES {
            return Err("journal_record_too_large");
        }
        line.push(b'\n');

        let base_bytes = if had_interrupted_tail {
            valid_prefix_bytes
        } else {
            existing_len
        };
        if base_bytes.saturating_add(line.len()) > MAX_NOTEBOOK_BYTES {
            return Err("journal_oversized");
        }

        if had_interrupted_tail {
            let prefix = raw_bytes
                .get(..valid_prefix_bytes)
                .ok_or("journal_corrupted")?;
            let mut repaired = Vec::with_capacity(prefix.len() + line.len());
            repaired.extend_from_slice(prefix);
            repaired.extend_from_slice(&line);
            self.write_atomic_bytes(notebook_id, &path, &repaired, |_| Ok(()))?;
        } else {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|_| "journal_io_error")?;
            file.write_all(&line).map_err(|_| "journal_io_error")?;
            file.flush().map_err(|_| "journal_io_error")?;
            file.sync_data().map_err(|_| "journal_io_error")?;
        }

        if let Some(ref prov) = event.provenance {
            merge_provenance(&mut existing.provenance, prov)?;
        }
        existing.entries.push(JournalEntry {
            seq: event.seq,
            role: event.role,
            text: clean_text,
            turn_state: next_turn_state,
            provenance: event.provenance,
        });
        existing.last_seq = event.seq;
        existing.interrupted_tail = false;
        existing.truncated_tail_bytes = 0;
        existing.turn_state = next_turn_state.project_for_reopen(false);
        Ok(existing)
    }

    pub fn checkpoint(&self, notebook_id: &str) -> Result<OpenedNotebook, &'static str> {
        self.checkpoint_with_before_rename(notebook_id, |_| Ok(()))
    }

    /// Perform atomic checkpoint replacement, invoking `before_rename` after
    /// flushing/syncing the temporary file and before `fs::rename`. If any
    /// step fails, the temporary file is removed and the previous notebook on
    /// disk remains intact and readable.
    pub fn checkpoint_with_before_rename<F>(
        &self,
        notebook_id: &str,
        before_rename: F,
    ) -> Result<OpenedNotebook, &'static str>
    where
        F: FnOnce(&Path) -> Result<(), &'static str>,
    {
        let path = self.notebook_path(notebook_id)?;
        let bytes = self.read_existing_bytes(&path)?;
        let recovered = parse_and_recover_bytes(notebook_id, &bytes)?;
        let opened = recovered.opened;
        let checkpoint_turn_state = opened
            .entries
            .last()
            .map_or(opened.turn_state, |entry| entry.turn_state)
            .project_for_reopen(opened.interrupted_tail);
        let payload = StoredCheckpointPayload {
            schema: SCHEMA.to_owned(),
            version: VERSION,
            notebook_id: notebook_id.to_owned(),
            last_seq: opened.last_seq,
            turn_state: checkpoint_turn_state,
            entries: opened.entries.clone(),
            provenance: opened.provenance.clone(),
        };
        let payload_val = serde_json::to_value(&payload).map_err(|_| "journal_encode_error")?;
        reject_forbidden_keys(&payload_val)?;
        let checksum = compute_checksum(CHECKSUM_DOMAIN_CHECKPOINT, &payload)?;
        let envelope = StoredCheckpointEnvelope {
            kind: "checkpoint".to_owned(),
            payload,
            checksum,
        };
        let mut encoded = serde_json::to_vec(&envelope).map_err(|_| "journal_encode_error")?;
        encoded.push(b'\n');
        self.write_atomic_bytes(notebook_id, &path, &encoded, before_rename)?;
        self.open(notebook_id)
    }

    pub fn delete(&self, notebook_id: &str) -> Result<DeleteResult, &'static str> {
        let path = self.notebook_path(notebook_id)?;
        let meta = fs::symlink_metadata(&path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "journal_not_found"
            } else {
                "journal_io_error"
            }
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("journal_symlink_refused");
        }
        fs::remove_file(&path).map_err(|_| "journal_io_error")?;
        Ok(DeleteResult {
            deleted: true,
            notebook_id: notebook_id.to_owned(),
            document_objects_touched: false,
        })
    }
}

/// Flush a batch of sanitized events into `store` under `notebook_id`,
/// remapping sequence numbers onto the notebook's current `last_seq`.
/// On failure, returns the error code alongside all un-appended events.
pub fn flush_events(
    store: &JournalStore,
    notebook_id: &str,
    events: Vec<JournalEventInput>,
) -> Result<Option<OpenedNotebook>, (&'static str, Vec<JournalEventInput>)> {
    if let Err(code) = validate_notebook_id(notebook_id) {
        return Err((code, events));
    }
    if events.is_empty() {
        return Ok(None);
    }
    let mut base_seq = match store.open(notebook_id) {
        Ok(existing) => existing.last_seq,
        Err("journal_not_found") => 0,
        Err(code) => return Err((code, events)),
    };
    let mut last_opened = None;
    let mut iter = events.into_iter();
    while let Some(mut event) = iter.next() {
        base_seq = base_seq.saturating_add(1);
        event.seq = base_seq;
        match store.append(notebook_id, event.clone()) {
            Ok(opened) => last_opened = Some(opened),
            Err(code) => {
                let mut remaining = vec![event];
                remaining.extend(iter);
                return Err((code, remaining));
            }
        }
    }
    Ok(last_opened)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum JournalRpcRequest {
    List {
        root: PathBuf,
    },
    Open {
        root: PathBuf,
        notebook_id: String,
    },
    Append {
        root: PathBuf,
        notebook_id: String,
        event: JournalEventInput,
    },
    Checkpoint {
        root: PathBuf,
        notebook_id: String,
    },
    Delete {
        root: PathBuf,
        notebook_id: String,
    },
}

pub fn execute_rpc(raw_json: &str) -> Result<Value, &'static str> {
    let value = strict_json(raw_json).map_err(|_| "invalid_json")?;
    reject_forbidden_keys(&value)?;
    let req: JournalRpcRequest = serde_json::from_value(value).map_err(|_| "invalid_request")?;
    execute_request(req)
}

pub fn execute_request(req: JournalRpcRequest) -> Result<Value, &'static str> {
    match req {
        JournalRpcRequest::List { root } => {
            let store = JournalStore::new(root)?;
            let notebooks = store.list()?;
            Ok(json!({
                "status": "journal_list",
                "notebooks": notebooks,
                "display_only": true,
                "mode": Mode::Review,
                "pending_count": 0,
            }))
        }
        JournalRpcRequest::Open { root, notebook_id } => {
            let store = JournalStore::new(root)?;
            let notebook = store.open(&notebook_id)?;
            Ok(json!({
                "status": "journal_opened",
                "notebook": notebook,
            }))
        }
        JournalRpcRequest::Append {
            root,
            notebook_id,
            event,
        } => {
            let store = JournalStore::new(root)?;
            let notebook = store.append(&notebook_id, event)?;
            Ok(json!({
                "status": "journal_appended",
                "notebook": notebook,
            }))
        }
        JournalRpcRequest::Checkpoint { root, notebook_id } => {
            let store = JournalStore::new(root)?;
            let notebook = store.checkpoint(&notebook_id)?;
            Ok(json!({
                "status": "journal_checkpointed",
                "notebook": notebook,
            }))
        }
        JournalRpcRequest::Delete { root, notebook_id } => {
            let store = JournalStore::new(root)?;
            let result = store.delete(&notebook_id)?;
            Ok(json!({
                "status": "journal_deleted",
                "result": result,
            }))
        }
    }
}
