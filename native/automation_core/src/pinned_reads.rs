//! Bounded, session-local consistent object-context read sessions.
//!
//! OURS: Short-lived read-pin policy over at most 64 explicitly supplied object
//! UUIDs and declared read kinds. A trusted host captures persisted-document
//! equality (`modeling::Context`) before and after every bounded SDK chunk.
//! Rust owns pin identity, cursor progression, coverage/missing accounting, and
//! terminal stale-pin refusal. The raw document fingerprint never leaves Rust
//! or enters any returned tool payload.
//!
//! This is a consistent-read consumer only, NOT an authoritative global content
//! revision or component-identity system (#83).

use crate::{catalog, modeling};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};

pub const MAX_PINNED_OBJECTS: usize = 64;
pub const MAX_PINNED_PAGE_LIMIT: usize = 32;
pub const MAX_ACTIVE_PINS: usize = 8;
pub const MAX_PIN_HISTORY: usize = 64;
pub const MAX_CHUNK_OUTPUT_BYTES: usize = 14_336;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ReadKind {
    ObjectSummary,
    Inspect,
}

impl ReadKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ObjectSummary => "object_summary",
            Self::Inspect => "inspect",
        }
    }
}

/// Validated provider/MCP tool request for `narwhal_pinned_read` / `narwhal.pinned_read`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolRequest {
    Open {
        object_ids: Vec<String>,
        read_kinds: Vec<ReadKind>,
        page_limit: usize,
    },
    Read {
        pin_id: String,
        cursor: usize,
    },
    Close {
        pin_id: String,
    },
}

/// One bounded object row gathered by the trusted SDK host for a chunk.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ChunkRow {
    pub object_id: String,
    pub available: bool,
    #[serde(default)]
    pub object_summary: Option<Value>,
    #[serde(default)]
    pub inspect: Option<Value>,
}

/// JSON Schema for `narwhal_pinned_read` (and MCP `narwhal.pinned_read`).
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {"type": "string", "enum": ["open", "read", "close"]},
            "object_ids": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_PINNED_OBJECTS,
                "uniqueItems": true,
                "items": {"type": "string", "format": "uuid", "minLength": 36, "maxLength": 36}
            },
            "read_kinds": {
                "type": "array",
                "minItems": 1,
                "maxItems": 2,
                "uniqueItems": true,
                "items": {"type": "string", "enum": ["object_summary", "inspect"]}
            },
            "page_limit": {"type": "integer", "minimum": 1, "maximum": MAX_PINNED_PAGE_LIMIT},
            "pin_id": {"type": "string", "minLength": 5, "maxLength": 64},
            "cursor": {"type": "integer", "minimum": 0, "maximum": MAX_PINNED_OBJECTS}
        },
        "required": ["action"],
        "additionalProperties": false
    })
}

pub fn valid_pin_id(pin_id: &str) -> bool {
    (5..=64).contains(&pin_id.len())
        && pin_id.starts_with("pin-")
        && pin_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn parse_tool_args(args: &Map<String, Value>) -> Result<ToolRequest, &'static str> {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_pinned_read_arguments")?;
    match action {
        "open" => {
            if args.len() != 4
                || !args.contains_key("object_ids")
                || !args.contains_key("read_kinds")
                || !args.contains_key("page_limit")
            {
                return Err("invalid_pinned_read_arguments");
            }
            let raw_ids = args
                .get("object_ids")
                .and_then(Value::as_array)
                .ok_or("invalid_pinned_read_arguments")?;
            let object_ids = validate_object_ids_values(raw_ids)?;
            let raw_kinds = args
                .get("read_kinds")
                .and_then(Value::as_array)
                .ok_or("invalid_pinned_read_arguments")?;
            let read_kinds = validate_read_kinds_values(raw_kinds)?;
            let page_limit = args
                .get("page_limit")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (1..=MAX_PINNED_PAGE_LIMIT).contains(n))
                .ok_or("invalid_pinned_read_arguments")?;
            Ok(ToolRequest::Open {
                object_ids,
                read_kinds,
                page_limit,
            })
        }
        "read" => {
            if args.len() != 3 || !args.contains_key("pin_id") || !args.contains_key("cursor") {
                return Err("invalid_pinned_read_arguments");
            }
            let pin_id = args
                .get("pin_id")
                .and_then(Value::as_str)
                .filter(|s| valid_pin_id(s))
                .ok_or("invalid_pinned_read_arguments")?
                .to_owned();
            let cursor = args
                .get("cursor")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n <= MAX_PINNED_OBJECTS)
                .ok_or("invalid_pinned_read_arguments")?;
            Ok(ToolRequest::Read { pin_id, cursor })
        }
        "close" => {
            if args.len() != 2 || !args.contains_key("pin_id") {
                return Err("invalid_pinned_read_arguments");
            }
            let pin_id = args
                .get("pin_id")
                .and_then(Value::as_str)
                .filter(|s| valid_pin_id(s))
                .ok_or("invalid_pinned_read_arguments")?
                .to_owned();
            Ok(ToolRequest::Close { pin_id })
        }
        _ => Err("invalid_pinned_read_arguments"),
    }
}

pub fn validate_tool_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    parse_tool_args(args).map(|_| ())
}

fn validate_object_ids_values(raw_ids: &[Value]) -> Result<Vec<String>, &'static str> {
    if !(1..=MAX_PINNED_OBJECTS).contains(&raw_ids.len()) {
        return Err("invalid_pinned_read_arguments");
    }
    let mut seen = HashSet::with_capacity(raw_ids.len());
    let mut ids = Vec::with_capacity(raw_ids.len());
    for item in raw_ids {
        let s = item.as_str().ok_or("invalid_pinned_read_arguments")?;
        if !catalog::uuid(s) {
            return Err("invalid_pinned_read_arguments");
        }
        let lower = s.to_ascii_lowercase();
        if !seen.insert(lower.clone()) {
            return Err("invalid_pinned_read_arguments");
        }
        ids.push(lower);
    }
    Ok(ids)
}

fn validate_object_ids_strings(raw_ids: &[String]) -> Result<Vec<String>, &'static str> {
    if !(1..=MAX_PINNED_OBJECTS).contains(&raw_ids.len()) {
        return Err("invalid_pinned_read_arguments");
    }
    let mut seen = HashSet::with_capacity(raw_ids.len());
    let mut ids = Vec::with_capacity(raw_ids.len());
    for s in raw_ids {
        if !catalog::uuid(s) {
            return Err("invalid_pinned_read_arguments");
        }
        let lower = s.to_ascii_lowercase();
        if !seen.insert(lower.clone()) {
            return Err("invalid_pinned_read_arguments");
        }
        ids.push(lower);
    }
    Ok(ids)
}

fn validate_read_kinds_values(raw_kinds: &[Value]) -> Result<Vec<ReadKind>, &'static str> {
    if raw_kinds.is_empty() || raw_kinds.len() > 2 {
        return Err("invalid_pinned_read_arguments");
    }
    let mut seen = HashSet::with_capacity(raw_kinds.len());
    let mut kinds = Vec::with_capacity(raw_kinds.len());
    for item in raw_kinds {
        let kind: ReadKind =
            serde_json::from_value(item.clone()).map_err(|_| "invalid_pinned_read_arguments")?;
        if !seen.insert(kind) {
            return Err("invalid_pinned_read_arguments");
        }
        kinds.push(kind);
    }
    Ok(kinds)
}

fn validate_read_kinds_slice(raw_kinds: &[ReadKind]) -> Result<Vec<ReadKind>, &'static str> {
    if raw_kinds.is_empty() || raw_kinds.len() > 2 {
        return Err("invalid_pinned_read_arguments");
    }
    let mut seen = HashSet::with_capacity(raw_kinds.len());
    let mut kinds = Vec::with_capacity(raw_kinds.len());
    for kind in raw_kinds {
        if !seen.insert(*kind) {
            return Err("invalid_pinned_read_arguments");
        }
        kinds.push(*kind);
    }
    Ok(kinds)
}

fn validate_read_context(context: &modeling::Context) -> Result<(), &'static str> {
    if context.document_session.is_empty()
        || context.document_session.len() > 256
        || context.fingerprint.len() != 64
        || !context.fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
        || context.units.is_empty()
        || context.units.len() > 64
        || !context.tolerance.is_finite()
        || context.tolerance <= 0.
    {
        return Err("pinned_read_context_unavailable");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PinState {
    Active,
    Complete,
    Incomplete,
    Stale,
    Closed,
}

struct InFlightChunk {
    requested_ids: Vec<String>,
}

struct PinEntry {
    document_session: String,
    fingerprint_lower: String,
    object_ids: Vec<String>,
    read_kinds: Vec<ReadKind>,
    page_limit: usize,
    cursor: usize,
    covered_ids: Vec<String>,
    missing_ids: Vec<String>,
    state: PinState,
    in_flight: Option<InFlightChunk>,
}

impl PinEntry {
    fn matches_context(&self, context: &modeling::Context) -> bool {
        self.document_session == context.document_session
            && self
                .fingerprint_lower
                .eq_ignore_ascii_case(&context.fingerprint)
    }
}

/// Session-local store of pinned read handles owned by one `Conversation`.
///
/// Pins are never shared across sessions, never serialized into resume
/// capsules, and always cleared on cancel/reset/close.
#[derive(Default)]
pub struct Store {
    next_seq: u64,
    pins: BTreeMap<String, PinEntry>,
    order: Vec<String>,
}

impl Store {
    pub fn clear(&mut self) {
        self.pins.clear();
        self.order.clear();
    }

    pub fn active_count(&self) -> usize {
        self.pins
            .values()
            .filter(|entry| entry.state == PinState::Active)
            .count()
    }

    fn evict_terminal_if_needed(&mut self) {
        while self.pins.len() >= MAX_PIN_HISTORY {
            let Some(pos) = self.order.iter().position(|id| {
                self.pins
                    .get(id)
                    .is_none_or(|entry| entry.state != PinState::Active)
            }) else {
                break;
            };
            let removed = self.order.remove(pos);
            self.pins.remove(&removed);
        }
    }

    /// Open a new bounded pinned read session and return the first chunk plan.
    pub fn open(
        &mut self,
        session_id: u64,
        generation: u64,
        object_ids: &[String],
        read_kinds: &[ReadKind],
        page_limit: usize,
        context_before: &modeling::Context,
    ) -> Result<Value, &'static str> {
        validate_read_context(context_before)?;
        let ids = validate_object_ids_strings(object_ids)?;
        let kinds = validate_read_kinds_slice(read_kinds)?;
        if !(1..=MAX_PINNED_PAGE_LIMIT).contains(&page_limit) {
            return Err("invalid_pinned_read_arguments");
        }
        if self.active_count() >= MAX_ACTIVE_PINS {
            return Err("pin_limit");
        }
        self.evict_terminal_if_needed();
        self.next_seq += 1;
        // Opaque session-local handle; contains zero fingerprint/document bytes.
        let pin_id = format!("pin-{session_id}-{generation}-{}", self.next_seq);
        let chunk_end = page_limit.min(ids.len());
        let requested_ids: Vec<String> = ids.iter().take(chunk_end).cloned().collect();
        let kind_names: Vec<&'static str> = kinds.iter().map(|k| k.as_str()).collect();
        let total = ids.len();
        self.pins.insert(
            pin_id.clone(),
            PinEntry {
                document_session: context_before.document_session.clone(),
                fingerprint_lower: context_before.fingerprint.to_ascii_lowercase(),
                object_ids: ids,
                read_kinds: kinds,
                page_limit,
                cursor: 0,
                covered_ids: Vec::new(),
                missing_ids: Vec::new(),
                state: PinState::Active,
                in_flight: Some(InFlightChunk {
                    requested_ids: requested_ids.clone(),
                }),
            },
        );
        self.order.push(pin_id.clone());
        Ok(json!({
            "status": "chunk_plan",
            "pin_id": pin_id,
            "requested_ids": requested_ids,
            "read_kinds": kind_names,
            "cursor": 0,
            "total": total,
        }))
    }

    /// Validate pin identity, expected cursor, and pre-read document equality,
    /// then return the next bounded chunk plan.
    pub fn begin_page(
        &mut self,
        pin_id: &str,
        cursor: usize,
        context_before: &modeling::Context,
    ) -> Result<Value, &'static str> {
        validate_read_context(context_before)?;
        if !valid_pin_id(pin_id) {
            return Err("invalid_pinned_read_arguments");
        }
        let entry = self.pins.get_mut(pin_id).ok_or("unknown_pin")?;
        match entry.state {
            PinState::Stale => return Err("stale_pin"),
            PinState::Closed => return Err("pin_closed"),
            PinState::Complete | PinState::Incomplete => return Err("pin_complete"),
            PinState::Active => {}
        }
        if entry.in_flight.is_some() {
            return Err("pin_chunk_in_flight");
        }
        if !entry.matches_context(context_before) {
            entry.state = PinState::Stale;
            entry.in_flight = None;
            return Err("stale_pin");
        }
        if cursor != entry.cursor {
            return Err("pin_cursor_mismatch");
        }
        let remaining = entry.object_ids.len().saturating_sub(entry.cursor);
        if remaining == 0 {
            entry.state = if entry.missing_ids.is_empty()
                && entry.covered_ids.len() == entry.object_ids.len()
            {
                PinState::Complete
            } else {
                PinState::Incomplete
            };
            return Err("pin_complete");
        }
        let chunk_len = entry.page_limit.min(remaining);
        let requested_ids: Vec<String> = entry
            .object_ids
            .iter()
            .skip(entry.cursor)
            .take(chunk_len)
            .cloned()
            .collect();
        let kind_names: Vec<&'static str> = entry.read_kinds.iter().map(|k| k.as_str()).collect();
        let total = entry.object_ids.len();
        entry.in_flight = Some(InFlightChunk {
            requested_ids: requested_ids.clone(),
        });
        Ok(json!({
            "status": "chunk_plan",
            "pin_id": pin_id,
            "requested_ids": requested_ids,
            "read_kinds": kind_names,
            "cursor": entry.cursor,
            "total": total,
        }))
    }

    /// Verify post-read document equality and commit bounded SDK rows into the
    /// pin's coverage state. Never returns mixed-page data when stale.
    pub fn commit_chunk(
        &mut self,
        pin_id: &str,
        rows: Vec<ChunkRow>,
        context_after: &modeling::Context,
    ) -> Result<Value, &'static str> {
        validate_read_context(context_after)?;
        if !valid_pin_id(pin_id) {
            return Err("invalid_pinned_read_arguments");
        }
        let entry = self.pins.get_mut(pin_id).ok_or("unknown_pin")?;
        match entry.state {
            PinState::Stale => return Err("stale_pin"),
            PinState::Closed => return Err("pin_closed"),
            PinState::Complete | PinState::Incomplete => return Err("pin_complete"),
            PinState::Active => {}
        }
        let chunk = entry.in_flight.take().ok_or("no_chunk_in_flight")?;
        if !entry.matches_context(context_after) {
            entry.state = PinState::Stale;
            return Err("stale_pin");
        }
        if rows.len() > chunk.requested_ids.len() {
            return Err("invalid_pinned_read_rows");
        }
        let requested_set: HashSet<&str> = chunk.requested_ids.iter().map(String::as_str).collect();
        let mut by_id: BTreeMap<String, ChunkRow> = BTreeMap::new();
        for row in rows {
            if !catalog::uuid(&row.object_id) {
                return Err("invalid_pinned_read_rows");
            }
            let lower = row.object_id.to_ascii_lowercase();
            if !requested_set.contains(lower.as_str()) {
                return Err("invalid_pinned_read_rows");
            }
            if by_id.insert(lower, row).is_some() {
                return Err("invalid_pinned_read_rows");
            }
        }

        let mut page_object_ids = Vec::with_capacity(chunk.requested_ids.len());
        let mut page_items = Vec::with_capacity(chunk.requested_ids.len());
        let mut page_missing_ids: Vec<String> = Vec::new();
        let mut new_covered_ids: Vec<String> = Vec::with_capacity(chunk.requested_ids.len());
        let mut new_missing_ids: Vec<String> = Vec::new();
        let mut processed_count: usize = 0;
        let mut byte_truncated = false;
        let kind_names: Vec<&'static str> = entry.read_kinds.iter().map(|k| k.as_str()).collect();
        let total = entry.object_ids.len();

        let probe_fits = |page_ids: &[String],
                          items: &[Value],
                          page_missing: &[String],
                          staged_covered: &[String],
                          staged_missing: &[String]|
         -> bool {
            let mut combined_missing =
                Vec::with_capacity(entry.missing_ids.len() + staged_missing.len());
            combined_missing.extend(entry.missing_ids.iter().cloned());
            combined_missing.extend(staged_missing.iter().cloned());
            let probe_covered = entry.covered_ids.len() + staged_covered.len();
            let probe_payload = json!({
                "status": "ok",
                "pin_id": pin_id,
                "read_kinds": kind_names,
                "page_object_ids": page_ids,
                "items": items,
                "page_missing_object_ids": page_missing,
                "missing_object_ids": combined_missing,
                "covered": probe_covered,
                "total": total,
                "complete": false,
                "coverage_status": "incomplete",
                "next_cursor": total,
                "truncation_reason": "byte_limit",
                "geometry_changed": false,
                "undo_performed": false,
            });
            serde_json::to_vec(&probe_payload).is_ok_and(|b| b.len() <= MAX_CHUNK_OUTPUT_BYTES)
        };

        for req_id in &chunk.requested_ids {
            let row_complete = by_id.get(req_id).is_some_and(|row| {
                row.available
                    && entry.read_kinds.iter().all(|kind| match kind {
                        ReadKind::ObjectSummary => row.object_summary.is_some(),
                        ReadKind::Inspect => row.inspect.is_some(),
                    })
            });
            if row_complete {
                if let Some(row) = by_id.remove(req_id) {
                    let mut item = Map::new();
                    item.insert("object_id".into(), json!(req_id));
                    item.insert("available".into(), json!(true));
                    for kind in &entry.read_kinds {
                        match kind {
                            ReadKind::ObjectSummary => {
                                if let Some(val) = row.object_summary.as_ref() {
                                    item.insert("object_summary".into(), val.clone());
                                }
                            }
                            ReadKind::Inspect => {
                                if let Some(val) = row.inspect.as_ref() {
                                    item.insert("inspect".into(), val.clone());
                                }
                            }
                        }
                    }
                    page_object_ids.push(req_id.clone());
                    page_items.push(Value::Object(item));
                    new_covered_ids.push(req_id.clone());
                    if !probe_fits(
                        &page_object_ids,
                        &page_items,
                        &page_missing_ids,
                        &new_covered_ids,
                        &new_missing_ids,
                    ) {
                        page_object_ids.pop();
                        page_items.pop();
                        new_covered_ids.pop();
                        if processed_count == 0 {
                            return Err("pinned_read_result_too_large");
                        }
                        byte_truncated = true;
                        break;
                    }
                    processed_count += 1;
                }
            } else {
                new_missing_ids.push(req_id.clone());
                page_missing_ids.push(req_id.clone());
                if !probe_fits(
                    &page_object_ids,
                    &page_items,
                    &page_missing_ids,
                    &new_covered_ids,
                    &new_missing_ids,
                ) {
                    new_missing_ids.pop();
                    page_missing_ids.pop();
                    if processed_count == 0 {
                        return Err("pinned_read_result_too_large");
                    }
                    byte_truncated = true;
                    break;
                }
                processed_count += 1;
            }
        }

        let next_cursor_pos = entry.cursor + processed_count;
        let covered = entry.covered_ids.len() + new_covered_ids.len();
        let mut combined_missing =
            Vec::with_capacity(entry.missing_ids.len() + new_missing_ids.len());
        combined_missing.extend(entry.missing_ids.iter().cloned());
        combined_missing.extend(new_missing_ids.iter().cloned());
        let exhausted = next_cursor_pos >= total;
        let complete = exhausted && combined_missing.is_empty() && covered == total;
        let coverage_status = if complete {
            "complete"
        } else if exhausted {
            "incomplete"
        } else {
            "partial"
        };
        let next_cursor = if exhausted {
            None
        } else {
            Some(next_cursor_pos)
        };
        let truncation_reason = if byte_truncated {
            Value::String("byte_limit".into())
        } else {
            Value::Null
        };
        let payload = json!({
            "status": "ok",
            "pin_id": pin_id,
            "read_kinds": kind_names,
            "page_object_ids": page_object_ids,
            "items": page_items,
            "page_missing_object_ids": page_missing_ids,
            "missing_object_ids": combined_missing,
            "covered": covered,
            "total": total,
            "complete": complete,
            "coverage_status": coverage_status,
            "next_cursor": next_cursor,
            "truncation_reason": truncation_reason,
            "geometry_changed": false,
            "undo_performed": false,
        });
        let encoded_len = serde_json::to_vec(&payload).map_or(usize::MAX, |b| b.len());
        if encoded_len > MAX_CHUNK_OUTPUT_BYTES {
            return Err("pinned_read_result_too_large");
        }
        entry.covered_ids.extend(new_covered_ids);
        entry.missing_ids.extend(new_missing_ids);
        entry.cursor = next_cursor_pos;
        if exhausted {
            entry.state = if complete {
                PinState::Complete
            } else {
                PinState::Incomplete
            };
        }
        Ok(payload)
    }

    /// Explicitly release a pin handle. A stale pin stays stale so undo cannot
    /// resurrect it; an active/complete/incomplete pin becomes closed.
    pub fn close(&mut self, pin_id: &str) -> Result<Value, &'static str> {
        if !valid_pin_id(pin_id) {
            return Err("invalid_pinned_read_arguments");
        }
        let entry = self.pins.get_mut(pin_id).ok_or("unknown_pin")?;
        entry.in_flight = None;
        if entry.state != PinState::Stale {
            entry.state = PinState::Closed;
        }
        Ok(json!({
            "status": "closed",
            "pin_id": pin_id,
            "released": true,
            "geometry_changed": false,
            "undo_performed": false,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_A: &str = "11111111-1111-1111-1111-111111111111";
    const ID_B: &str = "22222222-2222-2222-2222-222222222222";
    const ID_C: &str = "33333333-3333-3333-3333-333333333333";

    fn ctx(doc: &str, fp: &str) -> modeling::Context {
        modeling::Context {
            document_session: doc.into(),
            fingerprint: fp.into(),
            units: "Millimeters".into(),
            tolerance: 0.001,
            command_idle: true,
            undo_ready: true,
            layer_available: true,
            undo_top_serial: 1,
        }
    }

    fn row_summary(id: &str, name: &str) -> ChunkRow {
        ChunkRow {
            object_id: id.into(),
            available: true,
            object_summary: Some(json!({"object_id": id, "name": name})),
            inspect: None,
        }
    }

    #[test]
    fn schema_validation_enforces_bounds_and_exact_fields() {
        let open_ok: Map<String, Value> = serde_json::from_value(json!({
            "action": "open",
            "object_ids": [ID_A, ID_B],
            "read_kinds": ["object_summary"],
            "page_limit": 2
        }))
        .unwrap();
        assert!(validate_tool_args(&open_ok).is_ok());

        // 64 IDs ok, 65 rejected.
        let ids_64: Vec<String> = (1..=64)
            .map(|i| format!("00000000-0000-0000-0000-{i:012x}"))
            .collect();
        let open_64: Map<String, Value> = serde_json::from_value(json!({
            "action": "open",
            "object_ids": ids_64,
            "read_kinds": ["object_summary", "inspect"],
            "page_limit": 32
        }))
        .unwrap();
        assert!(validate_tool_args(&open_64).is_ok());

        let ids_65: Vec<String> = (1..=65)
            .map(|i| format!("00000000-0000-0000-0000-{i:012x}"))
            .collect();
        for bad in [
            json!({"action": "open", "object_ids": [], "read_kinds": ["object_summary"], "page_limit": 1}),
            json!({"action": "open", "object_ids": ids_65, "read_kinds": ["object_summary"], "page_limit": 1}),
            json!({"action": "open", "object_ids": [ID_A, ID_A], "read_kinds": ["object_summary"], "page_limit": 1}),
            json!({"action": "open", "object_ids": ["not-a-uuid"], "read_kinds": ["object_summary"], "page_limit": 1}),
            json!({"action": "open", "object_ids": [ID_A], "read_kinds": [], "page_limit": 1}),
            json!({"action": "open", "object_ids": [ID_A], "read_kinds": ["unknown_kind"], "page_limit": 1}),
            json!({"action": "open", "object_ids": [ID_A], "read_kinds": ["object_summary"], "page_limit": 0}),
            json!({"action": "open", "object_ids": [ID_A], "read_kinds": ["object_summary"], "page_limit": 33}),
            json!({"action": "open", "object_ids": [ID_A], "read_kinds": ["object_summary"], "page_limit": 1, "extra": true}),
            json!({"action": "read", "pin_id": "pin-1-1-1"}),
            json!({"action": "read", "pin_id": "bad", "cursor": 0}),
            json!({"action": "close", "pin_id": "pin-1-1-1", "cursor": 0}),
            json!({"action": "unknown"}),
        ] {
            let map: Map<String, Value> = serde_json::from_value(bad).unwrap();
            assert_eq!(
                validate_tool_args(&map),
                Err("invalid_pinned_read_arguments")
            );
        }
    }

    #[test]
    fn open_read_complete_and_never_exposes_fingerprint() {
        let mut store = Store::default();
        let fp = "a".repeat(64);
        let c = ctx("doc-1", &fp);
        let plan1 = store
            .open(
                7,
                1,
                &[ID_A.into(), ID_B.into(), ID_C.into()],
                &[ReadKind::ObjectSummary],
                2,
                &c,
            )
            .unwrap();
        let pin_id = plan1["pin_id"].as_str().unwrap().to_owned();
        assert!(!pin_id.contains(&fp));
        assert_eq!(plan1["requested_ids"], json!([ID_A, ID_B]));

        let page1 = store
            .commit_chunk(
                &pin_id,
                vec![row_summary(ID_A, "A"), row_summary(ID_B, "B")],
                &c,
            )
            .unwrap();
        assert_eq!(page1["page_object_ids"], json!([ID_A, ID_B]));
        assert_eq!(page1["covered"], 2);
        assert_eq!(page1["total"], 3);
        assert_eq!(page1["complete"], false);
        assert_eq!(page1["next_cursor"], 2);
        assert!(!page1.to_string().contains(&fp));

        let plan2 = store.begin_page(&pin_id, 2, &c).unwrap();
        assert_eq!(plan2["requested_ids"], json!([ID_C]));
        let page2 = store
            .commit_chunk(&pin_id, vec![row_summary(ID_C, "C")], &c)
            .unwrap();
        assert_eq!(page2["page_object_ids"], json!([ID_C]));
        assert_eq!(page2["covered"], 3);
        assert_eq!(page2["total"], 3);
        assert_eq!(page2["complete"], true);
        assert_eq!(page2["next_cursor"], Value::Null);
        assert!(!page2.to_string().contains(&fp));
    }
}
