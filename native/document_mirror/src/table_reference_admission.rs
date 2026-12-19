// SPDX-License-Identifier: GPL-3.0-or-later
//! A1 historical tables: native cross-reference and deleted-slot admission (#676, OURS policy).
//!
//! Validates cross-references across object, layer, group, material, linetype,
//! style, definition, image, texture, and history tables against native manifest
//! identities and LIVE (non-deleted) slots. Distinguishes persisted, SDK-derived,
//! and nonwritten tables, refuses unknown tables by name, and reuses existing
//! `crate::parse`, `crate::uncarried`, and `crate::valid_id` validators.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, OnceLock};

pub const ABI_VERSION: u32 = 1;
pub const STREAM_MAGIC: &[u8; 8] = b"NWTR01\0\0";
pub const STREAM_HEADER_SIZE: usize = 24;
pub const TABLE_RECORD_PREFIX_SIZE: usize = 28;
pub const SLOT_RECORD_PREFIX_SIZE: usize = 36;
pub const REF_RECORD_PREFIX_SIZE: usize = 64;

pub const DIAG_HEADER_SIZE: usize = 48;
pub const DIAG_RECORD_PREFIX_SIZE: usize = 68;
pub const TABLE_SUMMARY_PREFIX_SIZE: usize = 32;

// Status codes (shared values match application_core where applicable).
pub const STATUS_OK: i32 = 0;
pub const STATUS_REFUSED: i32 = 1;
pub const STATUS_ABSENT: i32 = 2;
pub const STATUS_INVALID: i32 = 3;
pub const STATUS_LIMIT: i32 = 5;
pub const STATUS_CORRUPT: i32 = 6;
pub const STATUS_PANIC: i32 = 7;
pub const STATUS_POISONED: i32 = 8;
pub const STATUS_BUSY: i32 = 9;
pub const STATUS_CLOSED: i32 = 10;
pub const STATUS_CANCELLED: i32 = 11;
pub const STATUS_STALE: i32 = 14;

// Table dispositions.
pub const DISP_UNKNOWN: u32 = 0;
pub const DISP_PERSISTED: u32 = 1;
pub const DISP_SDK_DERIVED: u32 = 2;
pub const DISP_NONWRITTEN: u32 = 3;

// Manifest slot states.
pub const SLOT_LIVE: u32 = 1;
pub const SLOT_DELETED: u32 = 2;
pub const SLOT_SDK_SYSTEM_CONSTANT: u32 = 3;

// Reference kinds.
pub const REF_INDEX: u32 = 1;
pub const REF_UUID: u32 = 2;
pub const REF_SDK_SYSTEM_CONSTANT_UUID: u32 = 3;

// Flags.
pub const FLAG_STRICT_NONWRITTEN: u32 = 1;
pub const REF_ALLOW_MINUS_ONE: u32 = 1;

// Diagnostic reason codes.
pub const REASON_DELETED_SLOT: u32 = 1;
pub const REASON_MISSING_SLOT: u32 = 2;
pub const REASON_NEGATIVE_INDEX: u32 = 3;
pub const REASON_MISSING_UUID: u32 = 4;
pub const REASON_NIL_UUID: u32 = 5;
pub const REASON_SELF_REFERENCE: u32 = 6;
pub const REASON_UNKNOWN_TABLE: u32 = 7;
pub const REASON_NONWRITTEN_TABLE: u32 = 8;
pub const REASON_DISPOSITION_MISMATCH: u32 = 9;
pub const REASON_MANIFEST_MISMATCH: u32 = 10;
pub const REASON_INVALID_SYSTEM_CONSTANT: u32 = 11;

// Store lifecycle states.
pub const STATE_OPEN: u32 = 0;
pub const STATE_CLOSING: u32 = 1;
pub const STATE_CLOSED: u32 = 2;

// OURS: bounded admission limits.
const MAX_STREAM_BYTES: usize = 128 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
const MAX_DIAGNOSTIC_BYTES: usize = 128 * 1024 * 1024;
const MAX_TOTAL_RETAINED_BYTES: usize = 256 * 1024 * 1024;
const MAX_TABLES: usize = 256;
const MAX_SLOTS: usize = 500_000;
const MAX_REFS: usize = 2_000_000;
const MAX_NAME_LEN: usize = 128;
const MAX_TOKENS: usize = 4096;

#[repr(C)]
pub struct TableReferenceAdmissionRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub records: *const u8,
    pub records_len: u64,
    pub archive_bytes: *const u8,
    pub archive_len: u64,
    pub expected_epoch: u64,
}

// SAFETY: plain C descriptor; raw pointers are validated and borrowed for the call only.
unsafe impl Send for TableReferenceAdmissionRequestV1 {}
unsafe impl Sync for TableReferenceAdmissionRequestV1 {}

const REQUEST_SIZE: u32 = std::mem::size_of::<TableReferenceAdmissionRequestV1>() as u32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StoreState {
    Open,
    Closing,
    Closed,
}

impl StoreState {
    fn as_u32(self) -> u32 {
        match self {
            StoreState::Open => STATE_OPEN,
            StoreState::Closing => STATE_CLOSING,
            StoreState::Closed => STATE_CLOSED,
        }
    }
}

struct StoredResult {
    bytes: Arc<[u8]>,
    lease_count: usize,
    epoch: u64,
}

struct AdmissionStore {
    state: StoreState,
    epoch: u64,
    cancelled_epoch: u64,
    next_seq: u64,
    in_flight: usize,
    total_bytes: usize,
    tokens: HashMap<u64, StoredResult>,
}

static STORE: OnceLock<Mutex<AdmissionStore>> = OnceLock::new();

fn lock_store() -> Result<std::sync::MutexGuard<'static, AdmissionStore>, i32> {
    STORE
        .get_or_init(|| {
            Mutex::new(AdmissionStore {
                state: StoreState::Open,
                epoch: 1,
                cancelled_epoch: 0,
                next_seq: 1,
                in_flight: 0,
                total_bytes: 0,
                tokens: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| STATUS_POISONED)
}

struct InFlightGuard;

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut store) = lock_store() {
            store.in_flight = store.in_flight.saturating_sub(1);
        }
    }
}

fn token_epoch(token: u64) -> u64 {
    token >> 32
}

fn make_token(epoch: u64, seq: u64) -> Result<u64, i32> {
    if epoch == 0 || seq == 0 || seq > u32::MAX as u64 {
        return Err(STATUS_LIMIT);
    }
    Ok((epoch << 32) | (seq & 0xffff_ffff))
}

fn span_is_valid(pointer: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if pointer.is_null() {
        return false;
    }
    len <= isize::MAX as usize && (pointer as usize).checked_add(len).is_some()
}

fn ranges_overlap(first: usize, first_len: usize, second: usize, second_len: usize) -> bool {
    first_len != 0
        && second_len != 0
        && first < second.saturating_add(second_len)
        && second < first.saturating_add(first_len)
}

struct BinReader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> BinReader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], i32> {
        let end = self
            .at
            .checked_add(n)
            .filter(|e| *e <= self.data.len())
            .ok_or(STATUS_CORRUPT)?;
        let out = self.data.get(self.at..end).ok_or(STATUS_CORRUPT)?;
        self.at = end;
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32, i32> {
        let b = self.take(4)?;
        let arr: [u8; 4] = b.try_into().map_err(|_| STATUS_CORRUPT)?;
        Ok(u32::from_le_bytes(arr))
    }

    fn i32(&mut self) -> Result<i32, i32> {
        let b = self.take(4)?;
        let arr: [u8; 4] = b.try_into().map_err(|_| STATUS_CORRUPT)?;
        Ok(i32::from_le_bytes(arr))
    }

    fn uuid(&mut self) -> Result<[u8; 16], i32> {
        let b = self.take(16)?;
        b.try_into().map_err(|_| STATUS_CORRUPT)
    }

    fn utf8(&mut self, len: usize) -> Result<String, i32> {
        if len > MAX_NAME_LEN {
            return Err(STATUS_LIMIT);
        }
        let b = self.take(len)?;
        let s = std::str::from_utf8(b).map_err(|_| STATUS_INVALID)?;
        Ok(s.to_owned())
    }
}

fn format_uuid(id: &[u8; 16]) -> String {
    let formatted = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        id[0],
        id[1],
        id[2],
        id[3],
        id[4],
        id[5],
        id[6],
        id[7],
        id[8],
        id[9],
        id[10],
        id[11],
        id[12],
        id[13],
        id[14],
        id[15]
    );
    debug_assert!(crate::valid_id(formatted.as_bytes()));
    formatted
}

fn expected_table_spec(name: &str) -> Option<(u32, bool)> {
    // Reuses `crate::uncarried` + `crate::CARRIED` rather than inventing a second allowlist.
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let line = format!("{name} 1");
    let uncarried = crate::uncarried(&line).ok()?;
    if !uncarried.is_empty() {
        return None;
    }
    match name {
        "EmbeddedFile" | "RenderContent" => Some((DISP_SDK_DERIVED, true)),
        "TextStyle" | "SectionStyle" => Some((DISP_NONWRITTEN, true)),
        "HistoryRecord" | "Document" | "PluginUserData" | "ModelGeometry" => {
            Some((DISP_PERSISTED, false))
        }
        _ => Some((DISP_PERSISTED, true)),
    }
}

struct TableState {
    name: String,
    disposition: u32,
    indexed: bool,
    index_limit: u32,
    active_count: u32,
    known: bool,
    live_slots: HashMap<i32, [u8; 16]>,
    deleted_slots: HashSet<i32>,
    live_uuids: HashSet<[u8; 16]>,
    system_uuids: HashSet<[u8; 16]>,
    system_indices: HashSet<i32>,
    live_count: u32,
    deleted_count: u32,
}

struct CrossRef {
    ref_kind: u32,
    target_index: i32,
    source_id: [u8; 16],
    target_id: [u8; 16],
    source_table: String,
    target_table: String,
    field: String,
    ref_flags: u32,
}

struct Diagnostic {
    reason_code: u32,
    target_index: i32,
    object_id: [u8; 16],
    target_id: [u8; 16],
    table: String,
    source_table: String,
    field: String,
    message: String,
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn is_nil(id: &[u8; 16]) -> bool {
    *id == [0u8; 16]
}

struct ParsedInput {
    stream_flags: u32,
    table_order: Vec<String>,
    tables: BTreeMap<String, TableState>,
    refs: Vec<CrossRef>,
}

fn parse_input(records: &[u8]) -> Result<ParsedInput, i32> {
    if records.len() > MAX_STREAM_BYTES {
        return Err(STATUS_LIMIT);
    }
    let mut r = BinReader {
        data: records,
        at: 0,
    };
    if r.take(8)? != STREAM_MAGIC {
        return Err(STATUS_CORRUPT);
    }
    let abi_version = r.u32()?;
    let header_size = r.u32()?;
    if abi_version != ABI_VERSION || header_size != STREAM_HEADER_SIZE as u32 {
        return Err(STATUS_INVALID);
    }
    let table_count = r.u32()? as usize;
    let slot_count = r.u32()? as usize;
    let ref_count = r.u32()? as usize;
    let stream_flags = r.u32()?;
    if stream_flags & !FLAG_STRICT_NONWRITTEN != 0 {
        return Err(STATUS_INVALID);
    }
    if table_count > MAX_TABLES || slot_count > MAX_SLOTS || ref_count > MAX_REFS {
        return Err(STATUS_LIMIT);
    }

    let mut table_order = Vec::with_capacity(table_count);
    let mut tables: BTreeMap<String, TableState> = BTreeMap::new();
    for _ in 0..table_count {
        let rec_start = r.at;
        let v = r.u32()?;
        let sz = r.u32()? as usize;
        if v != ABI_VERSION || sz < TABLE_RECORD_PREFIX_SIZE {
            return Err(STATUS_INVALID);
        }
        let disposition = r.u32()?;
        if ![DISP_PERSISTED, DISP_SDK_DERIVED, DISP_NONWRITTEN].contains(&disposition) {
            return Err(STATUS_INVALID);
        }
        let indexed_raw = r.u32()?;
        if indexed_raw > 1 {
            return Err(STATUS_INVALID);
        }
        let indexed = indexed_raw == 1;
        let index_limit = r.u32()?;
        let active_count = r.u32()?;
        let name_len = r.u32()? as usize;
        let expected_sz = TABLE_RECORD_PREFIX_SIZE
            .checked_add(name_len)
            .ok_or(STATUS_LIMIT)?;
        if sz != expected_sz {
            return Err(STATUS_CORRUPT);
        }
        let name = r.utf8(name_len)?;
        if name.is_empty() || tables.contains_key(&name) {
            return Err(STATUS_CORRUPT);
        }
        if r.at.checked_sub(rec_start) != Some(sz) {
            return Err(STATUS_CORRUPT);
        }
        let known = expected_table_spec(&name).is_some();
        table_order.push(name.clone());
        tables.insert(
            name.clone(),
            TableState {
                name,
                disposition,
                indexed,
                index_limit,
                active_count,
                known,
                live_slots: HashMap::new(),
                deleted_slots: HashSet::new(),
                live_uuids: HashSet::new(),
                system_uuids: HashSet::new(),
                system_indices: HashSet::new(),
                live_count: 0,
                deleted_count: 0,
            },
        );
    }

    for _ in 0..slot_count {
        let rec_start = r.at;
        let v = r.u32()?;
        let sz = r.u32()? as usize;
        if v != ABI_VERSION || sz < SLOT_RECORD_PREFIX_SIZE {
            return Err(STATUS_INVALID);
        }
        let slot_state = r.u32()?;
        if ![SLOT_LIVE, SLOT_DELETED, SLOT_SDK_SYSTEM_CONSTANT].contains(&slot_state) {
            return Err(STATUS_INVALID);
        }
        let slot_index = r.i32()?;
        let id = r.uuid()?;
        let table_name_len = r.u32()? as usize;
        let expected_sz = SLOT_RECORD_PREFIX_SIZE
            .checked_add(table_name_len)
            .ok_or(STATUS_LIMIT)?;
        if sz != expected_sz {
            return Err(STATUS_CORRUPT);
        }
        let table_name = r.utf8(table_name_len)?;
        if r.at.checked_sub(rec_start) != Some(sz) {
            return Err(STATUS_CORRUPT);
        }
        let table = tables.get_mut(&table_name).ok_or(STATUS_CORRUPT)?;
        match slot_state {
            SLOT_LIVE => {
                if table.indexed {
                    if slot_index < 0 || (slot_index as u32) >= table.index_limit {
                        return Err(STATUS_CORRUPT);
                    }
                    if table.deleted_slots.contains(&slot_index)
                        || table.live_slots.insert(slot_index, id).is_some()
                    {
                        return Err(STATUS_CORRUPT);
                    }
                } else if slot_index != -1 {
                    return Err(STATUS_CORRUPT);
                }
                if is_nil(&id) && table.name != "EmbeddedFile" {
                    return Err(STATUS_CORRUPT);
                }
                if !is_nil(&id) && !table.live_uuids.insert(id) {
                    return Err(STATUS_CORRUPT);
                }
                table.live_count = table.live_count.checked_add(1).ok_or(STATUS_LIMIT)?;
            }
            SLOT_DELETED => {
                if !table.indexed || slot_index < 0 || (slot_index as u32) >= table.index_limit {
                    return Err(STATUS_CORRUPT);
                }
                if table.live_slots.contains_key(&slot_index)
                    || !table.deleted_slots.insert(slot_index)
                {
                    return Err(STATUS_CORRUPT);
                }
                table.deleted_count = table.deleted_count.checked_add(1).ok_or(STATUS_LIMIT)?;
            }
            SLOT_SDK_SYSTEM_CONSTANT => {
                // Keep SDK system constants separate from live table entries and restrict
                // them to the tables whose SDK models use preset system constants.
                if table.name == "DimStyle" {
                    if slot_index != -1 || is_nil(&id) {
                        return Err(STATUS_CORRUPT);
                    }
                    table.system_uuids.insert(id);
                } else if table.name == "LinePattern" || table.name == "HatchPattern" {
                    if slot_index >= 0 || slot_index == i32::MIN + 1 {
                        return Err(STATUS_CORRUPT);
                    }
                    table.system_indices.insert(slot_index);
                } else {
                    return Err(STATUS_CORRUPT);
                }
            }
            _ => return Err(STATUS_INVALID),
        }
    }

    let mut refs = Vec::with_capacity(ref_count.min(4096));
    for _ in 0..ref_count {
        let rec_start = r.at;
        let v = r.u32()?;
        let sz = r.u32()? as usize;
        if v != ABI_VERSION || sz < REF_RECORD_PREFIX_SIZE {
            return Err(STATUS_INVALID);
        }
        let ref_kind = r.u32()?;
        if ![REF_INDEX, REF_UUID, REF_SDK_SYSTEM_CONSTANT_UUID].contains(&ref_kind) {
            return Err(STATUS_INVALID);
        }
        let target_index = r.i32()?;
        let source_id = r.uuid()?;
        let target_id = r.uuid()?;
        let src_len = r.u32()? as usize;
        let dst_len = r.u32()? as usize;
        let fld_len = r.u32()? as usize;
        let ref_flags = r.u32()?;
        if ref_flags & !REF_ALLOW_MINUS_ONE != 0 {
            return Err(STATUS_INVALID);
        }
        let expected_sz = REF_RECORD_PREFIX_SIZE
            .checked_add(src_len)
            .and_then(|n| n.checked_add(dst_len))
            .and_then(|n| n.checked_add(fld_len))
            .ok_or(STATUS_LIMIT)?;
        if sz != expected_sz {
            return Err(STATUS_CORRUPT);
        }
        let source_table = r.utf8(src_len)?;
        let target_table = r.utf8(dst_len)?;
        let field = r.utf8(fld_len)?;
        if field.is_empty() || r.at.checked_sub(rec_start) != Some(sz) {
            return Err(STATUS_CORRUPT);
        }
        refs.push(CrossRef {
            ref_kind,
            target_index,
            source_id,
            target_id,
            source_table,
            target_table,
            field,
            ref_flags,
        });
    }

    if r.at != records.len() {
        return Err(STATUS_CORRUPT);
    }

    for table in tables.values() {
        if table.live_count != table.active_count {
            return Err(STATUS_CORRUPT);
        }
    }

    Ok(ParsedInput {
        stream_flags,
        table_order,
        tables,
        refs,
    })
}

fn push_diagnostic(
    diagnostics: &mut Vec<Diagnostic>,
    total_diag_bytes: &mut usize,
    d: Diagnostic,
) -> Result<(), i32> {
    let rec_sz = DIAG_RECORD_PREFIX_SIZE
        .checked_add(d.table.len())
        .and_then(|n| n.checked_add(d.source_table.len()))
        .and_then(|n| n.checked_add(d.field.len()))
        .and_then(|n| n.checked_add(d.message.len()))
        .ok_or(STATUS_LIMIT)?;
    if rec_sz > u32::MAX as usize {
        return Err(STATUS_LIMIT);
    }
    let next = total_diag_bytes.checked_add(rec_sz).ok_or(STATUS_LIMIT)?;
    if next > MAX_DIAGNOSTIC_BYTES {
        return Err(STATUS_LIMIT);
    }
    *total_diag_bytes = next;
    diagnostics.push(d);
    Ok(())
}

fn compare_archive_id_set<'a, I>(
    diagnostics: &mut Vec<Diagnostic>,
    total_diag_bytes: &mut usize,
    table_label: &str,
    archive_rows: I,
    native_ids: &HashSet<String>,
) -> Result<(), i32>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut archive_seen: HashSet<String> = HashSet::new();
    for raw in archive_rows {
        if !crate::valid_id(raw.as_bytes()) {
            return Err(STATUS_CORRUPT);
        }
        let norm = raw.to_ascii_lowercase();
        if !archive_seen.insert(norm.clone()) {
            push_diagnostic(
                diagnostics,
                total_diag_bytes,
                Diagnostic {
                    reason_code: REASON_MANIFEST_MISMATCH,
                    target_index: -1,
                    object_id: [0u8; 16],
                    target_id: [0u8; 16],
                    table: table_label.to_string(),
                    source_table: "Archive".to_string(),
                    field: "id".to_string(),
                    message: format!("duplicate archive {table_label} id {norm}"),
                },
            )?;
            continue;
        }
        if !native_ids.contains(&norm) {
            push_diagnostic(
                diagnostics,
                total_diag_bytes,
                Diagnostic {
                    reason_code: REASON_MANIFEST_MISMATCH,
                    target_index: -1,
                    object_id: [0u8; 16],
                    target_id: [0u8; 16],
                    table: table_label.to_string(),
                    source_table: "Archive".to_string(),
                    field: "id".to_string(),
                    message: format!("archive {table_label} {norm} missing from native manifest"),
                },
            )?;
        }
    }
    let mut sorted_native: Vec<&String> = native_ids.iter().collect();
    sorted_native.sort();
    for native_id in sorted_native {
        if !archive_seen.contains(native_id) {
            push_diagnostic(
                diagnostics,
                total_diag_bytes,
                Diagnostic {
                    reason_code: REASON_MANIFEST_MISMATCH,
                    target_index: -1,
                    object_id: [0u8; 16],
                    target_id: [0u8; 16],
                    table: table_label.to_string(),
                    source_table: "Archive".to_string(),
                    field: "id".to_string(),
                    message: format!("native {table_label} {native_id} missing from archive"),
                },
            )?;
        }
    }
    Ok(())
}

fn validate_against_tables(
    parsed: &ParsedInput,
    request_flags: u32,
    archive: Option<&[u8]>,
) -> Result<Vec<Diagnostic>, i32> {
    let mut diagnostics = Vec::new();
    let mut total_diag_bytes = DIAG_HEADER_SIZE;
    for name in &parsed.table_order {
        let rec_sz = TABLE_SUMMARY_PREFIX_SIZE
            .checked_add(name.len())
            .ok_or(STATUS_LIMIT)?;
        total_diag_bytes = total_diag_bytes.checked_add(rec_sz).ok_or(STATUS_LIMIT)?;
    }
    if total_diag_bytes > MAX_DIAGNOSTIC_BYTES {
        return Err(STATUS_LIMIT);
    }

    let strict_nonwritten = (request_flags & FLAG_STRICT_NONWRITTEN) != 0
        || (parsed.stream_flags & FLAG_STRICT_NONWRITTEN) != 0;

    for name in &parsed.table_order {
        let Some(table) = parsed.tables.get(name) else {
            return Err(STATUS_CORRUPT);
        };
        match expected_table_spec(name) {
            None => {
                push_diagnostic(
                    &mut diagnostics,
                    &mut total_diag_bytes,
                    Diagnostic {
                        reason_code: REASON_UNKNOWN_TABLE,
                        target_index: -1,
                        object_id: [0u8; 16],
                        target_id: [0u8; 16],
                        table: name.clone(),
                        source_table: name.clone(),
                        field: "table".to_string(),
                        message: format!("unknown table {name} is not admitted"),
                    },
                )?;
            }
            Some((expected_disp, expected_indexed)) => {
                if table.disposition != expected_disp {
                    push_diagnostic(
                        &mut diagnostics,
                        &mut total_diag_bytes,
                        Diagnostic {
                            reason_code: REASON_DISPOSITION_MISMATCH,
                            target_index: -1,
                            object_id: [0u8; 16],
                            target_id: [0u8; 16],
                            table: name.clone(),
                            source_table: name.clone(),
                            field: "disposition".to_string(),
                            message: format!(
                                "table {name} disposition {} does not match expected {expected_disp}",
                                table.disposition
                            ),
                        },
                    )?;
                } else if table.indexed != expected_indexed {
                    push_diagnostic(
                        &mut diagnostics,
                        &mut total_diag_bytes,
                        Diagnostic {
                            reason_code: REASON_MANIFEST_MISMATCH,
                            target_index: -1,
                            object_id: [0u8; 16],
                            target_id: [0u8; 16],
                            table: name.clone(),
                            source_table: name.clone(),
                            field: "indexed".to_string(),
                            message: format!(
                                "table {name} indexed={} does not match expected {expected_indexed}",
                                table.indexed
                            ),
                        },
                    )?;
                } else if expected_disp == DISP_NONWRITTEN
                    && strict_nonwritten
                    && table.live_count > 0
                {
                    push_diagnostic(
                        &mut diagnostics,
                        &mut total_diag_bytes,
                        Diagnostic {
                            reason_code: REASON_NONWRITTEN_TABLE,
                            target_index: -1,
                            object_id: [0u8; 16],
                            target_id: [0u8; 16],
                            table: name.clone(),
                            source_table: name.clone(),
                            field: "disposition".to_string(),
                            message: format!(
                                "nonwritten table {name} holds {} live entries that writers omit",
                                table.live_count
                            ),
                        },
                    )?;
                }
            }
        }
    }

    for r in &parsed.refs {
        if expected_table_spec(&r.target_table).is_none() {
            push_diagnostic(
                &mut diagnostics,
                &mut total_diag_bytes,
                Diagnostic {
                    reason_code: REASON_UNKNOWN_TABLE,
                    target_index: r.target_index,
                    object_id: r.source_id,
                    target_id: r.target_id,
                    table: r.target_table.clone(),
                    source_table: r.source_table.clone(),
                    field: r.field.clone(),
                    message: format!(
                        "table={} object={} field={} references unknown table",
                        r.target_table,
                        format_uuid(&r.source_id),
                        r.field
                    ),
                },
            )?;
            continue;
        }
        if expected_table_spec(&r.source_table).is_none() {
            push_diagnostic(
                &mut diagnostics,
                &mut total_diag_bytes,
                Diagnostic {
                    reason_code: REASON_UNKNOWN_TABLE,
                    target_index: r.target_index,
                    object_id: r.source_id,
                    target_id: r.target_id,
                    table: r.source_table.clone(),
                    source_table: r.source_table.clone(),
                    field: r.field.clone(),
                    message: format!(
                        "unknown source table {} for object {} field {}",
                        r.source_table,
                        format_uuid(&r.source_id),
                        r.field
                    ),
                },
            )?;
            continue;
        }

        let source_live = if r.source_table == "EmbeddedFile" {
            parsed.tables.get("EmbeddedFile").is_some_and(|src| {
                if is_nil(&r.source_id) {
                    src.live_count > 0
                } else {
                    src.live_uuids.contains(&r.source_id)
                }
            })
        } else {
            parsed
                .tables
                .get(&r.source_table)
                .is_some_and(|src| !is_nil(&r.source_id) && src.live_uuids.contains(&r.source_id))
        };
        if !source_live {
            push_diagnostic(
                &mut diagnostics,
                &mut total_diag_bytes,
                Diagnostic {
                    reason_code: REASON_MANIFEST_MISMATCH,
                    target_index: r.target_index,
                    object_id: r.source_id,
                    target_id: r.target_id,
                    table: r.source_table.clone(),
                    source_table: r.source_table.clone(),
                    field: r.field.clone(),
                    message: format!(
                        "source object {} not live in table {} for field {}",
                        format_uuid(&r.source_id),
                        r.source_table,
                        r.field
                    ),
                },
            )?;
            continue;
        }

        // Allowed -1 sentinel needs no target table when the table is otherwise unset/empty.
        if r.ref_kind == REF_INDEX
            && r.target_index == -1
            && (r.ref_flags & REF_ALLOW_MINUS_ONE) != 0
        {
            continue;
        }

        let Some(target) = parsed.tables.get(&r.target_table) else {
            push_diagnostic(
                &mut diagnostics,
                &mut total_diag_bytes,
                Diagnostic {
                    reason_code: match r.ref_kind {
                        REF_INDEX => REASON_MISSING_SLOT,
                        _ => REASON_MISSING_UUID,
                    },
                    target_index: r.target_index,
                    object_id: r.source_id,
                    target_id: r.target_id,
                    table: r.target_table.clone(),
                    source_table: r.source_table.clone(),
                    field: r.field.clone(),
                    message: format!(
                        "table={} object={} field={} target table absent from manifest",
                        r.target_table,
                        format_uuid(&r.source_id),
                        r.field
                    ),
                },
            )?;
            continue;
        };

        match r.ref_kind {
            REF_INDEX => {
                if r.target_index < 0 {
                    if target.system_indices.contains(&r.target_index) {
                        continue;
                    }
                    push_diagnostic(
                        &mut diagnostics,
                        &mut total_diag_bytes,
                        Diagnostic {
                            reason_code: REASON_NEGATIVE_INDEX,
                            target_index: r.target_index,
                            object_id: r.source_id,
                            target_id: [0u8; 16],
                            table: r.target_table.clone(),
                            source_table: r.source_table.clone(),
                            field: r.field.clone(),
                            message: format!(
                                "table={} object={} field={} negative slot {}",
                                r.target_table,
                                format_uuid(&r.source_id),
                                r.field,
                                r.target_index
                            ),
                        },
                    )?;
                    continue;
                }
                if !target.indexed {
                    push_diagnostic(
                        &mut diagnostics,
                        &mut total_diag_bytes,
                        Diagnostic {
                            reason_code: REASON_MISSING_SLOT,
                            target_index: r.target_index,
                            object_id: r.source_id,
                            target_id: [0u8; 16],
                            table: r.target_table.clone(),
                            source_table: r.source_table.clone(),
                            field: r.field.clone(),
                            message: format!(
                                "table={} object={} field={} index {} into unindexed table",
                                r.target_table,
                                format_uuid(&r.source_id),
                                r.field,
                                r.target_index
                            ),
                        },
                    )?;
                    continue;
                }
                // Must check live manifest slot, NEVER merely `index < index_limit`.
                if !target.live_slots.contains_key(&r.target_index) {
                    let is_deleted = target.deleted_slots.contains(&r.target_index);
                    let reason_code = if is_deleted {
                        REASON_DELETED_SLOT
                    } else {
                        REASON_MISSING_SLOT
                    };
                    let detail = if is_deleted {
                        "deleted slot"
                    } else {
                        "missing slot"
                    };
                    push_diagnostic(
                        &mut diagnostics,
                        &mut total_diag_bytes,
                        Diagnostic {
                            reason_code,
                            target_index: r.target_index,
                            object_id: r.source_id,
                            target_id: [0u8; 16],
                            table: r.target_table.clone(),
                            source_table: r.source_table.clone(),
                            field: r.field.clone(),
                            message: format!(
                                "table={} object={} field={} references {} {}",
                                r.target_table,
                                format_uuid(&r.source_id),
                                r.field,
                                detail,
                                r.target_index
                            ),
                        },
                    )?;
                }
            }
            REF_UUID => {
                if is_nil(&r.target_id) {
                    push_diagnostic(
                        &mut diagnostics,
                        &mut total_diag_bytes,
                        Diagnostic {
                            reason_code: REASON_NIL_UUID,
                            target_index: -1,
                            object_id: r.source_id,
                            target_id: r.target_id,
                            table: r.target_table.clone(),
                            source_table: r.source_table.clone(),
                            field: r.field.clone(),
                            message: format!(
                                "table={} object={} field={} nil UUID",
                                r.target_table,
                                format_uuid(&r.source_id),
                                r.field
                            ),
                        },
                    )?;
                    continue;
                }
                if r.source_table == r.target_table && r.source_id == r.target_id {
                    push_diagnostic(
                        &mut diagnostics,
                        &mut total_diag_bytes,
                        Diagnostic {
                            reason_code: REASON_SELF_REFERENCE,
                            target_index: -1,
                            object_id: r.source_id,
                            target_id: r.target_id,
                            table: r.target_table.clone(),
                            source_table: r.source_table.clone(),
                            field: r.field.clone(),
                            message: format!(
                                "table={} object={} field={} self-reference {}",
                                r.target_table,
                                format_uuid(&r.source_id),
                                r.field,
                                format_uuid(&r.target_id)
                            ),
                        },
                    )?;
                    continue;
                }
                if !target.live_uuids.contains(&r.target_id) {
                    push_diagnostic(
                        &mut diagnostics,
                        &mut total_diag_bytes,
                        Diagnostic {
                            reason_code: REASON_MISSING_UUID,
                            target_index: -1,
                            object_id: r.source_id,
                            target_id: r.target_id,
                            table: r.target_table.clone(),
                            source_table: r.source_table.clone(),
                            field: r.field.clone(),
                            message: format!(
                                "table={} object={} field={} missing id {}",
                                r.target_table,
                                format_uuid(&r.source_id),
                                r.field,
                                format_uuid(&r.target_id)
                            ),
                        },
                    )?;
                }
            }
            REF_SDK_SYSTEM_CONSTANT_UUID => {
                if r.target_table != "DimStyle"
                    || is_nil(&r.target_id)
                    || !target.system_uuids.contains(&r.target_id)
                {
                    push_diagnostic(
                        &mut diagnostics,
                        &mut total_diag_bytes,
                        Diagnostic {
                            reason_code: REASON_INVALID_SYSTEM_CONSTANT,
                            target_index: -1,
                            object_id: r.source_id,
                            target_id: r.target_id,
                            table: r.target_table.clone(),
                            source_table: r.source_table.clone(),
                            field: r.field.clone(),
                            message: format!(
                                "table={} object={} field={} invalid SDK system constant {}",
                                r.target_table,
                                format_uuid(&r.source_id),
                                r.field,
                                format_uuid(&r.target_id)
                            ),
                        },
                    )?;
                }
            }
            _ => return Err(STATUS_INVALID),
        }
    }

    if let Some(archive_bytes) = archive {
        // Reuses `crate::parse` (never a second NWMRC01 parser).
        let records = crate::parse(archive_bytes).map_err(|_| STATUS_CORRUPT)?;
        let layer_ids: HashSet<String> = parsed
            .tables
            .get("Layer")
            .map(|t| t.live_uuids.iter().map(format_uuid).collect())
            .unwrap_or_default();
        compare_archive_id_set(
            &mut diagnostics,
            &mut total_diag_bytes,
            "Layer",
            records.layers.iter().map(|l| l.id.as_str()),
            &layer_ids,
        )?;

        let mut obj_ids: HashSet<String> = parsed
            .tables
            .get("ModelGeometry")
            .map(|t| t.live_uuids.iter().map(format_uuid).collect())
            .unwrap_or_default();
        if let Some(lights) = parsed.tables.get("RenderLight") {
            for id in &lights.live_uuids {
                obj_ids.insert(format_uuid(id));
            }
        }
        compare_archive_id_set(
            &mut diagnostics,
            &mut total_diag_bytes,
            "ModelGeometry",
            records.objects.iter().map(|o| o.id.as_str()),
            &obj_ids,
        )?;

        // NWMRC01 represents DimStyle records using synthetic index ids (`00000000-0000-0000-0000-<idx>`).
        let dimstyle_ids: HashSet<String> = parsed
            .tables
            .get("DimStyle")
            .map(|ds| {
                ds.live_slots
                    .keys()
                    .map(|idx| format!("00000000-0000-0000-0000-{:012x}", *idx as u32))
                    .collect()
            })
            .unwrap_or_default();
        compare_archive_id_set(
            &mut diagnostics,
            &mut total_diag_bytes,
            "DimStyle",
            records.dimstyles.iter().map(|d| d.id.as_str()),
            &dimstyle_ids,
        )?;

        let plugin_ids: HashSet<String> = parsed
            .tables
            .get("PluginUserData")
            .map(|p| p.live_uuids.iter().map(format_uuid).collect())
            .unwrap_or_default();
        compare_archive_id_set(
            &mut diagnostics,
            &mut total_diag_bytes,
            "PluginUserData",
            records.plugins.iter().map(|p| p.id.as_str()),
            &plugin_ids,
        )?;
    }

    Ok(diagnostics)
}

fn serialize_diagnostics(
    token: u64,
    parsed: &ParsedInput,
    diagnostics: &[Diagnostic],
) -> Result<Arc<[u8]>, i32> {
    let admitted = u32::from(diagnostics.is_empty());
    let mut sdk_derived_tables: u32 = 0;
    let mut nonwritten_tables: u32 = 0;
    let mut deleted_slot_count: u32 = 0;
    for name in &parsed.table_order {
        if let Some(t) = parsed.tables.get(name) {
            if t.known && t.disposition == DISP_SDK_DERIVED && t.live_count > 0 {
                sdk_derived_tables = sdk_derived_tables.saturating_add(1);
            }
            if t.known && t.disposition == DISP_NONWRITTEN && t.live_count > 0 {
                nonwritten_tables = nonwritten_tables.saturating_add(1);
            }
            deleted_slot_count = deleted_slot_count.saturating_add(t.deleted_count);
        }
    }

    let mut total_size = DIAG_HEADER_SIZE;
    for d in diagnostics {
        let rec_sz = DIAG_RECORD_PREFIX_SIZE
            .checked_add(d.table.len())
            .and_then(|n| n.checked_add(d.source_table.len()))
            .and_then(|n| n.checked_add(d.field.len()))
            .and_then(|n| n.checked_add(d.message.len()))
            .ok_or(STATUS_LIMIT)?;
        if rec_sz > u32::MAX as usize {
            return Err(STATUS_LIMIT);
        }
        total_size = total_size.checked_add(rec_sz).ok_or(STATUS_LIMIT)?;
    }
    for name in &parsed.table_order {
        let rec_sz = TABLE_SUMMARY_PREFIX_SIZE
            .checked_add(name.len())
            .ok_or(STATUS_LIMIT)?;
        total_size = total_size.checked_add(rec_sz).ok_or(STATUS_LIMIT)?;
    }
    if total_size > MAX_DIAGNOSTIC_BYTES {
        return Err(STATUS_LIMIT);
    }

    let mut out = Vec::with_capacity(total_size);
    push_u32(&mut out, ABI_VERSION);
    push_u32(&mut out, DIAG_HEADER_SIZE as u32);
    push_u64(&mut out, token);
    push_u32(&mut out, admitted);
    push_u32(&mut out, diagnostics.len() as u32);
    push_u32(&mut out, parsed.table_order.len() as u32);
    push_u32(&mut out, sdk_derived_tables);
    push_u32(&mut out, nonwritten_tables);
    push_u32(&mut out, deleted_slot_count);
    push_u64(&mut out, 0);
    debug_assert_eq!(out.len(), DIAG_HEADER_SIZE);

    for d in diagnostics {
        let rec_sz = DIAG_RECORD_PREFIX_SIZE
            + d.table.len()
            + d.source_table.len()
            + d.field.len()
            + d.message.len();
        push_u32(&mut out, ABI_VERSION);
        push_u32(&mut out, rec_sz as u32);
        push_u32(&mut out, d.reason_code);
        push_i32(&mut out, d.target_index);
        out.extend_from_slice(&d.object_id);
        out.extend_from_slice(&d.target_id);
        push_u32(&mut out, d.table.len() as u32);
        push_u32(&mut out, d.source_table.len() as u32);
        push_u32(&mut out, d.field.len() as u32);
        push_u32(&mut out, d.message.len() as u32);
        push_u32(&mut out, 0);
        out.extend_from_slice(d.table.as_bytes());
        out.extend_from_slice(d.source_table.as_bytes());
        out.extend_from_slice(d.field.as_bytes());
        out.extend_from_slice(d.message.as_bytes());
    }

    for name in &parsed.table_order {
        let t = parsed.tables.get(name).ok_or(STATUS_CORRUPT)?;
        let rec_sz = TABLE_SUMMARY_PREFIX_SIZE + name.len();
        push_u32(&mut out, ABI_VERSION);
        push_u32(&mut out, rec_sz as u32);
        push_u32(&mut out, if t.known { t.disposition } else { DISP_UNKNOWN });
        push_u32(&mut out, u32::from(t.indexed));
        push_u32(&mut out, t.index_limit);
        push_u32(&mut out, t.live_count);
        push_u32(&mut out, t.deleted_count);
        push_u32(&mut out, name.len() as u32);
        out.extend_from_slice(name.as_bytes());
    }

    Ok(Arc::from(out))
}

fn validate_inner<F>(
    request: &TableReferenceAdmissionRequestV1,
    records: &[u8],
    archive: Option<&[u8]>,
    publish_token: F,
) -> Result<i32, i32>
where
    F: FnOnce(u64),
{
    let start_epoch = {
        let mut store = lock_store()?;
        if store.state != StoreState::Open {
            return Err(STATUS_CLOSED);
        }
        if request.expected_epoch != 0 && request.expected_epoch != store.epoch {
            return Err(STATUS_STALE);
        }
        if store.cancelled_epoch == store.epoch {
            return Err(STATUS_CANCELLED);
        }
        if store.tokens.len() >= MAX_TOKENS || store.total_bytes >= MAX_TOTAL_RETAINED_BYTES {
            return Err(STATUS_LIMIT);
        }
        store.in_flight = store.in_flight.checked_add(1).ok_or(STATUS_LIMIT)?;
        store.epoch
    };
    let _in_flight_guard = InFlightGuard;

    let parsed = parse_input(records)?;
    let diagnostics = validate_against_tables(&parsed, request.flags, archive)?;
    let status = if diagnostics.is_empty() {
        STATUS_OK
    } else {
        STATUS_REFUSED
    };

    let mut store = lock_store()?;
    if store.state != StoreState::Open {
        return Err(STATUS_CLOSED);
    }
    if store.epoch != start_epoch {
        return Err(STATUS_STALE);
    }
    if store.cancelled_epoch == store.epoch {
        return Err(STATUS_CANCELLED);
    }
    if store.tokens.len() >= MAX_TOKENS {
        return Err(STATUS_LIMIT);
    }
    let seq = store.next_seq;
    let current_epoch = store.epoch;
    let token = make_token(current_epoch, seq)?;
    let serialized = serialize_diagnostics(token, &parsed, &diagnostics)?;
    let next_total = store
        .total_bytes
        .checked_add(serialized.len())
        .filter(|n| *n <= MAX_TOTAL_RETAINED_BYTES)
        .ok_or(STATUS_LIMIT)?;
    store.next_seq = seq.checked_add(1).ok_or(STATUS_LIMIT)?;
    store.total_bytes = next_total;
    store.tokens.insert(
        token,
        StoredResult {
            bytes: serialized,
            lease_count: 0,
            epoch: current_epoch,
        },
    );
    // Publish `*out_token` while still holding the store mutex and in-flight guard so
    // `begin_close_v1` / `drain_v1` cannot finish or remove the token before publication.
    publish_token(token);
    Ok(status)
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_table_reference_admission_abi() -> u32 {
    ABI_VERSION
}

/// Validate historical tables, manifest slots, and cross-references.
/// Returns `0` (`OK`) when admitted or `1` (`REFUSED`) when validation finds
/// diagnostic refusals; in both cases writes a nonzero generation-tagged token
/// to `*token` that must be released once via `release_v1`. On any error
/// status (>= 2), `*token` is left untouched and no token is created.
///
/// # Safety
/// `request` must address one aligned `TableReferenceAdmissionRequestV1`,
/// `token` must address one aligned writable `u64` that does not overlap
/// `request`, `records`, or `archive_bytes`. Each non-empty input span
/// (`records`, `archive_bytes`) must address initialized readable bytes within
/// a single allocation and must not be mutated for the duration of the call.
/// All input pointers are borrowed for this call only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_table_reference_admission_validate_v1(
    request: *const TableReferenceAdmissionRequestV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return STATUS_INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<TableReferenceAdmissionRequestV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return STATUS_INVALID;
    }
    let request_address = request as usize;
    // SAFETY: non-null; `read_unaligned` validates metadata before copying full struct.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != REQUEST_SIZE {
        return STATUS_INVALID;
    }
    // SAFETY: non-null, aligned, and exact version/size verified above.
    let req = unsafe { std::ptr::read(request) };
    if req.reserved != 0 || (req.flags & !FLAG_STRICT_NONWRITTEN) != 0 {
        return STATUS_INVALID;
    }
    if req.records_len == 0 {
        return STATUS_INVALID;
    }
    if req.records_len > MAX_STREAM_BYTES as u64 || req.archive_len > MAX_ARCHIVE_BYTES as u64 {
        return STATUS_LIMIT;
    }
    let Ok(records_len) = usize::try_from(req.records_len) else {
        return STATUS_LIMIT;
    };
    let Ok(archive_len) = usize::try_from(req.archive_len) else {
        return STATUS_LIMIT;
    };
    if !span_is_valid(req.records, records_len) || !span_is_valid(req.archive_bytes, archive_len) {
        return STATUS_INVALID;
    }
    let token_address = token as usize;
    let token_len = std::mem::size_of::<u64>();
    if ranges_overlap(
        token_address,
        token_len,
        request_address,
        REQUEST_SIZE as usize,
    ) || ranges_overlap(token_address, token_len, req.records as usize, records_len)
        || ranges_overlap(
            token_address,
            token_len,
            req.archive_bytes as usize,
            archive_len,
        )
    {
        return STATUS_INVALID;
    }
    // SAFETY: spans validated non-null, bounded, and non-overflowing above.
    let records = unsafe { std::slice::from_raw_parts(req.records, records_len) };
    let archive = if archive_len > 0 {
        // SAFETY: non-null and bounded above.
        Some(unsafe { std::slice::from_raw_parts(req.archive_bytes, archive_len) })
    } else {
        None
    };

    match catch_unwind(AssertUnwindSafe(|| {
        validate_inner(&req, records, archive, |value| {
            // SAFETY: aligned, exclusive writable u64 validated above; written under store lock.
            unsafe { *token = value };
        })
    })) {
        Ok(Ok(status)) => status,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

/// Read serialized diagnostics for `token`. Returns required byte length (>= 0)
/// and copies ONLY if `required <= capacity`; insufficient capacity (including
/// null/0 query) leaves `output` byte-for-byte untouched.
///
/// # Safety
/// `output` must address `capacity` writable bytes (or be null with `capacity == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_table_reference_admission_read_diagnostics_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if output.is_null() && capacity != 0 {
        return -(STATUS_INVALID as i64);
    }
    if capacity > 0 && !span_is_valid(output, capacity) {
        return -(STATUS_INVALID as i64);
    }
    let result = catch_unwind(AssertUnwindSafe(
        || -> Result<(usize, Option<Arc<[u8]>>), i32> {
            let store = lock_store()?;
            match store.tokens.get(&token) {
                Some(entry) => {
                    let len = entry.bytes.len();
                    let copy_arc = if len <= capacity && len > 0 {
                        Some(Arc::clone(&entry.bytes))
                    } else {
                        None
                    };
                    Ok((len, copy_arc))
                }
                None => {
                    if token != 0 && token_epoch(token) != 0 && token_epoch(token) < store.epoch {
                        Err(STATUS_STALE)
                    } else {
                        Err(STATUS_ABSENT)
                    }
                }
            }
        },
    ));
    match result {
        Ok(Ok((needed, maybe_bytes))) => {
            if let Some(bytes) = maybe_bytes {
                // SAFETY: `bytes.len() <= capacity`, `bytes.len() > 0`, and non-null `output` validated above.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
                }
            }
            needed as i64
        }
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(STATUS_PANIC as i64),
    }
}

/// Release `token` once. Returns `BUSY` (9) if an active lease is held;
/// `BUSY` means retain and retry, never free.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_table_reference_admission_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        let Some(entry) = store.tokens.get(&token) else {
            return if token != 0 && token_epoch(token) != 0 && token_epoch(token) < store.epoch {
                Err(STATUS_STALE)
            } else {
                Err(STATUS_ABSENT)
            };
        };
        if entry.lease_count > 0 {
            return Err(STATUS_BUSY);
        }
        if let Some(removed) = store.tokens.remove(&token) {
            store.total_bytes = store.total_bytes.saturating_sub(removed.bytes.len());
        }
        Ok(())
    })) {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

/// Acquire a lease pinning `token` so `release_v1` / `drain_v1` return `BUSY`
/// until the lease is released. Refused when closing/closed.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_table_reference_admission_acquire_lease_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        if store.state != StoreState::Open {
            return Err(STATUS_CLOSED);
        }
        let current_epoch = store.epoch;
        let Some(entry) = store.tokens.get_mut(&token) else {
            return if token != 0 && token_epoch(token) != 0 && token_epoch(token) < current_epoch {
                Err(STATUS_STALE)
            } else {
                Err(STATUS_ABSENT)
            };
        };
        if entry.epoch != current_epoch {
            return Err(STATUS_STALE);
        }
        entry.lease_count = entry.lease_count.checked_add(1).ok_or(STATUS_LIMIT)?;
        Ok(())
    })) {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

/// Release one active lease on `token`.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_table_reference_admission_release_lease_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        let Some(entry) = store.tokens.get_mut(&token) else {
            return Err(STATUS_ABSENT);
        };
        if entry.lease_count == 0 {
            return Err(STATUS_INVALID);
        }
        entry.lease_count -= 1;
        Ok(())
    })) {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

fn retain_leased_tokens(store: &mut AdmissionStore) {
    let mut freed_bytes: usize = 0;
    store.tokens.retain(|_, entry| {
        if entry.lease_count > 0 {
            true
        } else {
            freed_bytes = freed_bytes.saturating_add(entry.bytes.len());
            false
        }
    });
    store.total_bytes = store.total_bytes.saturating_sub(freed_bytes);
}

/// Transition store to CLOSING: reject new acquisitions, cancel pending work,
/// free unpinned tokens, and return `BUSY` (9) if any in-flight validation or
/// active lease remains, or `OK` (0) when fully drained and CLOSED.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_table_reference_admission_begin_close_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        if store.state == StoreState::Open {
            store.state = StoreState::Closing;
        }
        store.cancelled_epoch = store.epoch;
        retain_leased_tokens(&mut store);
        if store.tokens.is_empty() && store.in_flight == 0 {
            store.state = StoreState::Closed;
            Ok(())
        } else {
            Err(STATUS_BUSY)
        }
    })) {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

/// Drain unpinned tokens; returns `BUSY` (9) if any in-flight validation or
/// active lease remains.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_table_reference_admission_drain_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        retain_leased_tokens(&mut store);
        if !store.tokens.is_empty() || store.in_flight > 0 {
            return Err(STATUS_BUSY);
        }
        if store.state == StoreState::Closing {
            store.state = StoreState::Closed;
        }
        Ok(())
    })) {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

/// Reopen the store into a new generation epoch if 0 active leases or
/// in-flight validations remain.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_table_reference_admission_reset_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        if store.in_flight > 0 || store.tokens.values().any(|entry| entry.lease_count > 0) {
            return Err(STATUS_BUSY);
        }
        store.tokens.clear();
        store.total_bytes = 0;
        store.epoch = store.epoch.checked_add(1).ok_or(STATUS_LIMIT)?;
        store.cancelled_epoch = 0;
        store.state = StoreState::Open;
        Ok(())
    })) {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

/// Cancel pending work for `expected_epoch` (`0` = current open epoch).
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_table_reference_admission_cancel_v1(expected_epoch: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        if store.state == StoreState::Closed {
            return Err(STATUS_CLOSED);
        }
        if expected_epoch != 0 && expected_epoch != store.epoch {
            return Err(STATUS_STALE);
        }
        store.cancelled_epoch = store.epoch;
        Ok(())
    })) {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

/// Inspect current epoch, active token count, active lease sum, and store state.
///
/// # Safety
/// Any non-null output pointer must be aligned and writable for its type and
/// distinct from the other output pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_table_reference_admission_stats_v1(
    epoch: *mut u64,
    active_tokens: *mut u64,
    active_leases: *mut u64,
    state: *mut u32,
) -> i32 {
    for ptr in [epoch, active_tokens, active_leases] {
        if !ptr.is_null() && !(ptr as usize).is_multiple_of(std::mem::align_of::<u64>()) {
            return STATUS_INVALID;
        }
    }
    if !state.is_null() && !(state as usize).is_multiple_of(std::mem::align_of::<u32>()) {
        return STATUS_INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| -> Result<(u64, u64, u64, u32), i32> {
        let store = lock_store()?;
        let leases: u64 = store
            .tokens
            .values()
            .map(|entry| entry.lease_count as u64)
            .sum();
        Ok((
            store.epoch,
            store.tokens.len() as u64,
            leases,
            store.state.as_u32(),
        ))
    })) {
        Ok(Ok((ep, tok, lse, st))) => {
            // SAFETY: caller passed aligned, non-null or omitted pointers.
            unsafe {
                if !epoch.is_null() {
                    *epoch = ep;
                }
                if !active_tokens.is_null() {
                    *active_tokens = tok;
                }
                if !active_leases.is_null() {
                    *active_leases = lse;
                }
                if !state.is_null() {
                    *state = st;
                }
            }
            STATUS_OK
        }
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}
