//! Bounded import diagnostic accumulator and wire formatter (#682, OURS policy).
//!
//! Accumulates ordered diagnostic records (severity, object/table ID, name,
//! kind/category, reason, approximation), computes exact carried/refused/
//! approximated summaries without ever counting refused items as carried, and
//! formats:
//!   - `PART_WIRE` (0): framed little-endian binary bundle starting with
//!     `{abi_version=1, record_size}`;
//!   - `PART_REPORT` (1): durable UTF-8 JSON report excluding filesystem paths,
//!     usertext, and geometry;
//!   - `PART_MESSAGE` (2): user-facing UTF-8 display message naming resources
//!     with bounded lists (`limit` default 12 -> `"and K more"`), blank
//!     formatted as `"(unnamed)"`, and sorted object kind counts.

use crate::master_store::{ABSENT, INVALID, LIMIT, OK, PANIC, POISONED};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, OnceLock},
};

pub const ABI_VERSION: u32 = 1;

// OURS: task-local status codes beyond master_store's shared 0..13 set.
pub const BUSY: i32 = 15;
pub const NOT_FINALIZED: i32 = 16;
pub const ALREADY_FINALIZED: i32 = 17;
pub const CANCELLED: i32 = 18;

pub const SEVERITY_INFO: u32 = 0;
pub const SEVERITY_WARNING: u32 = 1;
pub const SEVERITY_REFUSED: u32 = 2;

pub const DISPOSITION_CARRIED_OBJECT: u32 = 1;
pub const DISPOSITION_CARRIED_RESOURCE: u32 = 2;
pub const DISPOSITION_REFUSED: u32 = 3;
pub const DISPOSITION_APPROXIMATED: u32 = 4;

pub const TABLE_NONE: u32 = 0;
pub const TABLE_OBJECT: u32 = 1;
pub const TABLE_LAYER: u32 = 2;
pub const TABLE_GROUP: u32 = 3;
pub const TABLE_MATERIAL: u32 = 4;
pub const TABLE_LINETYPE: u32 = 5;
pub const TABLE_INSTANCE_DEFINITION: u32 = 6;
pub const TABLE_EMBEDDED_FILE: u32 = 7;
pub const TABLE_RENDER_CONTENT: u32 = 8;
pub const TABLE_NAMED_VIEW: u32 = 9;
pub const TABLE_DOCUMENT_USER_TEXT: u32 = 10;
pub const TABLE_PICTURE_IMAGE: u32 = 11;
pub const TABLE_UNITS: u32 = 12;
pub const TABLE_OTHER: u32 = 13;

pub const PART_WIRE: u32 = 0;
pub const PART_REPORT: u32 = 1;
pub const PART_MESSAGE: u32 = 2;

pub const WIRE_HEADER_SIZE: usize = 64;
pub const WIRE_RECORD_PREFIX_SIZE: usize = 64;
pub const FLAG_REDACTED: u32 = 1;

// OURS: bounded admission limits for import diagnostics sessions.
pub const DEFAULT_NAMED_LIMIT: u32 = 12;
pub const MAX_NAMED_LIMIT: u32 = 256;
pub const MAX_RECORDS: u32 = 16_384;
pub const MAX_SESSIONS: usize = 4096;
pub const MAX_FIELD_BYTES: usize = 4096;
pub const MAX_SERIALIZED_BYTES: usize = 16 * 1024 * 1024;
const RECORD_JSON_OVERHEAD: usize = 256;

#[repr(C)]
pub struct ImportDiagnosticsCreateV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub named_limit: u32,
    pub max_records: u32,
    pub reserved: u32,
    pub source_name: *const u8,
    pub source_name_len: usize,
}

#[repr(C)]
pub struct ImportDiagnosticRecordV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub severity: u32,
    pub disposition: u32,
    pub table_kind: u32,
    pub table_index: i32,
    pub object_uuid: [u8; 16],
    pub name: *const u8,
    pub name_len: usize,
    pub kind: *const u8,
    pub kind_len: usize,
    pub reason: *const u8,
    pub reason_len: usize,
    pub approximation: *const u8,
    pub approximation_len: usize,
}

const CREATE_SIZE: u32 = std::mem::size_of::<ImportDiagnosticsCreateV1>() as u32;
const RECORD_SIZE: u32 = std::mem::size_of::<ImportDiagnosticRecordV1>() as u32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Severity {
    Info,
    Warning,
    Refused,
}

impl Severity {
    fn from_u32(v: u32) -> Result<Self, i32> {
        match v {
            SEVERITY_INFO => Ok(Self::Info),
            SEVERITY_WARNING => Ok(Self::Warning),
            SEVERITY_REFUSED => Ok(Self::Refused),
            _ => Err(INVALID),
        }
    }

    fn as_u32(self) -> u32 {
        match self {
            Self::Info => SEVERITY_INFO,
            Self::Warning => SEVERITY_WARNING,
            Self::Refused => SEVERITY_REFUSED,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Refused => "refused",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Disposition {
    CarriedObject,
    CarriedResource,
    Refused,
    Approximated,
}

impl Disposition {
    fn from_u32(v: u32, severity: Severity) -> Result<Self, i32> {
        let d = match v {
            DISPOSITION_CARRIED_OBJECT => Self::CarriedObject,
            DISPOSITION_CARRIED_RESOURCE => Self::CarriedResource,
            DISPOSITION_REFUSED => Self::Refused,
            DISPOSITION_APPROXIMATED => Self::Approximated,
            _ => return Err(INVALID),
        };
        let valid = match d {
            Self::CarriedObject | Self::CarriedResource => severity != Severity::Refused,
            Self::Refused => severity == Severity::Refused,
            Self::Approximated => severity == Severity::Warning,
        };
        if !valid {
            return Err(INVALID);
        }
        Ok(d)
    }

    fn as_u32(self) -> u32 {
        match self {
            Self::CarriedObject => DISPOSITION_CARRIED_OBJECT,
            Self::CarriedResource => DISPOSITION_CARRIED_RESOURCE,
            Self::Refused => DISPOSITION_REFUSED,
            Self::Approximated => DISPOSITION_APPROXIMATED,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::CarriedObject => "carried_object",
            Self::CarriedResource => "carried_resource",
            Self::Refused => "refused",
            Self::Approximated => "approximated",
        }
    }
}

fn table_kind_name(table_kind: u32) -> Result<&'static str, i32> {
    match table_kind {
        TABLE_NONE => Ok("none"),
        TABLE_OBJECT => Ok("object"),
        TABLE_LAYER => Ok("layer"),
        TABLE_GROUP => Ok("group"),
        TABLE_MATERIAL => Ok("material"),
        TABLE_LINETYPE => Ok("linetype"),
        TABLE_INSTANCE_DEFINITION => Ok("instance_definition"),
        TABLE_EMBEDDED_FILE => Ok("embedded_file"),
        TABLE_RENDER_CONTENT => Ok("render_content"),
        TABLE_NAMED_VIEW => Ok("named_view"),
        TABLE_DOCUMENT_USER_TEXT => Ok("document_user_text"),
        TABLE_PICTURE_IMAGE => Ok("picture_image"),
        TABLE_UNITS => Ok("units"),
        TABLE_OTHER => Ok("other"),
        _ => Err(INVALID),
    }
}

#[derive(Clone)]
struct Entry {
    seq: u32,
    severity: Severity,
    disposition: Disposition,
    table_kind: u32,
    table_index: i32,
    object_uuid: [u8; 16],
    name: String,
    kind: String,
    reason: String,
    approximation: String,
}

struct Finalized {
    wire: Arc<[u8]>,
    report: Arc<[u8]>,
    message: Arc<[u8]>,
}

enum SessionPhase {
    Open(Accumulator),
    Finalized(Finalized),
    Cancelled,
}

#[derive(Clone)]
struct Accumulator {
    named_limit: u32,
    max_records: u32,
    source_basename: String,
    pending_wire_bytes: usize,
    entries: Vec<Entry>,
}

struct SessionSlot {
    phase: Arc<Mutex<SessionPhase>>,
    active_leases: usize,
    closing: bool,
}

struct Store {
    next_token: u64,
    sessions: std::collections::HashMap<u64, SessionSlot>,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

fn lock_store() -> Result<std::sync::MutexGuard<'static, Store>, i32> {
    STORE
        .get_or_init(|| {
            Mutex::new(Store {
                next_token: 1,
                sessions: std::collections::HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

struct LeaseGuard {
    token: u64,
    phase: Arc<Mutex<SessionPhase>>,
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        if let Ok(mut store) = lock_store()
            && let Some(slot) = store.sessions.get_mut(&self.token)
        {
            slot.active_leases = slot.active_leases.saturating_sub(1);
        }
    }
}

fn acquire_lease(token: u64) -> Result<LeaseGuard, i32> {
    if token == 0 {
        return Err(ABSENT);
    }
    let mut store = lock_store()?;
    let Some(slot) = store.sessions.get_mut(&token) else {
        return Err(ABSENT);
    };
    if slot.closing {
        return Err(CANCELLED);
    }
    slot.active_leases = slot.active_leases.checked_add(1).ok_or(LIMIT)?;
    Ok(LeaseGuard {
        token,
        phase: Arc::clone(&slot.phase),
    })
}

fn span_is_valid(pointer: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if pointer.is_null() || len > isize::MAX as usize {
        return false;
    }
    (pointer as usize).checked_add(len).is_some()
}

fn ranges_overlap(first: usize, first_len: usize, second: usize, second_len: usize) -> bool {
    first_len != 0
        && second_len != 0
        && first < second.saturating_add(second_len)
        && second < first.saturating_add(first_len)
}

fn read_utf8_field(ptr: *const u8, len: usize) -> Result<String, i32> {
    if len > MAX_FIELD_BYTES {
        return Err(LIMIT);
    }
    if len == 0 {
        return Ok(String::new());
    }
    if !span_is_valid(ptr, len) {
        return Err(INVALID);
    }
    // SAFETY: `len > 0`, non-null, within `isize::MAX` and address space,
    // borrowed only for this call under the caller's read contract.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    Ok(text.to_owned())
}

fn basename_of(text: &str) -> &str {
    text.rsplit(['/', '\\']).next().unwrap_or(text)
}

fn looks_like_path(text: &str) -> bool {
    if text.contains('\\') || text.contains('/') || text.contains("://") {
        return true;
    }
    let bytes = text.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':')
}

fn py_repr(text: &str) -> String {
    let use_double = text.contains('\'') && !text.contains('"');
    let quote = if use_double { '"' } else { '\'' };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xff {
                    out.push_str(&format!("\\x{code:02x}"));
                } else if code <= 0xffff {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn format_named(label: &str, names: &[String], limit: usize) -> String {
    let normalized: Vec<&str> = names
        .iter()
        .map(|s| {
            if s.trim().is_empty() {
                "(unnamed)"
            } else {
                s.as_str()
            }
        })
        .collect();
    let show_count = normalized.len().min(limit);
    let shown = normalized
        .get(..show_count)
        .unwrap_or(&[])
        .iter()
        .map(|s| py_repr(s))
        .collect::<Vec<_>>()
        .join(", ");
    let more = if normalized.len() > show_count {
        format!(" and {} more", normalized.len() - show_count)
    } else {
        String::new()
    };
    format!("{label}: {} ({shown}{more})", normalized.len())
}

fn format_uuid(bytes: &[u8; 16]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(36);
    for (idx, byte) in bytes.iter().enumerate() {
        if matches!(idx, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn durable_sanitize(table_kind: u32, raw: &str) -> (Option<String>, bool) {
    if raw.is_empty() {
        return (None, false);
    }
    if table_kind == TABLE_EMBEDDED_FILE
        || table_kind == TABLE_DOCUMENT_USER_TEXT
        || looks_like_path(raw)
    {
        return (None, true);
    }
    (Some(raw.to_owned()), false)
}

#[derive(Serialize)]
struct ReportCounts {
    carried: u64,
    carried_objects: u64,
    carried_resources: u64,
    refused: u64,
    approximated: u64,
}

#[derive(Serialize)]
struct ReportKindCount {
    kind: String,
    count: u64,
}

#[derive(Serialize)]
struct ReportRefusedGroup {
    kind: String,
    count: usize,
    shown: Vec<String>,
    omitted: usize,
    reason: Option<String>,
}

#[derive(Serialize)]
struct ReportDiagnostic {
    seq: u32,
    severity: &'static str,
    disposition: &'static str,
    table_kind: &'static str,
    table_index: i32,
    object_uuid: String,
    redacted: bool,
    name: Option<String>,
    kind: String,
    reason: Option<String>,
    approximation: Option<String>,
}

#[derive(Serialize)]
struct DurableReport {
    abi_version: u32,
    counts: ReportCounts,
    named_limit: u32,
    carried_kinds: Vec<ReportKindCount>,
    refused_groups: Vec<ReportRefusedGroup>,
    diagnostics: Vec<ReportDiagnostic>,
}

struct RefusedBucket {
    display_kind: String,
    durable_kind: String,
    display_reason: String,
    durable_reason: Option<String>,
    display_names: Vec<String>,
    durable_names: Vec<String>,
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn finalize_accumulator(token: u64, acc: &Accumulator) -> Result<Finalized, i32> {
    let limit = if acc.named_limit == 0 {
        DEFAULT_NAMED_LIMIT as usize
    } else {
        acc.named_limit as usize
    };
    let mut carried_objects: u64 = 0;
    let mut carried_resources: u64 = 0;
    let mut refused_count: u64 = 0;
    let mut approximated_count: u64 = 0;

    let mut object_kinds: BTreeMap<String, u64> = BTreeMap::new();
    let mut durable_object_kinds: BTreeMap<String, u64> = BTreeMap::new();
    let mut carried_resource_groups: Vec<(String, u64)> = Vec::new();
    let mut carried_resource_index: HashMap<String, usize> = HashMap::new();
    let mut approx_notes: Vec<String> = Vec::new();
    let mut refused_buckets: Vec<RefusedBucket> = Vec::new();
    let mut refused_bucket_index: HashMap<(String, String), usize> = HashMap::new();
    let mut durable_rows: Vec<ReportDiagnostic> = Vec::with_capacity(acc.entries.len());

    // Prepared wire-safe fields per entry so wire records and durable JSON share exact redaction.
    struct WireEntry<'a> {
        entry: &'a Entry,
        redacted: bool,
        name: String,
        kind: String,
        reason: String,
        approx: String,
    }
    let mut wire_entries: Vec<WireEntry<'_>> = Vec::with_capacity(acc.entries.len());

    for entry in &acc.entries {
        let display_name = if entry.table_kind == TABLE_EMBEDDED_FILE && !entry.name.is_empty() {
            basename_of(&entry.name).to_owned()
        } else {
            entry.name.clone()
        };

        let (durable_name, red_name) = durable_sanitize(entry.table_kind, &entry.name);
        let (durable_kind_opt, red_kind) = durable_sanitize(entry.table_kind, &entry.kind);
        let durable_kind = if red_kind {
            "(redacted)".to_owned()
        } else {
            durable_kind_opt.unwrap_or_default()
        };
        let (durable_reason, red_reason) = durable_sanitize(entry.table_kind, &entry.reason);
        let (durable_approx, red_approx) = durable_sanitize(entry.table_kind, &entry.approximation);
        let redacted = red_name || red_kind || red_reason || red_approx;

        match entry.disposition {
            Disposition::CarriedObject => {
                carried_objects = carried_objects.checked_add(1).ok_or(LIMIT)?;
                let kind_key = if entry.kind.is_empty() {
                    "Object".to_owned()
                } else {
                    entry.kind.clone()
                };
                *object_kinds.entry(kind_key).or_insert(0) += 1;
                let durable_kind_key = if durable_kind.is_empty() {
                    "Object".to_owned()
                } else {
                    durable_kind.clone()
                };
                *durable_object_kinds.entry(durable_kind_key).or_insert(0) += 1;
                if entry.severity == Severity::Warning || !entry.approximation.is_empty() {
                    approximated_count = approximated_count.checked_add(1).ok_or(LIMIT)?;
                    if !entry.approximation.is_empty() {
                        approx_notes.push(entry.approximation.clone());
                    }
                }
            }
            Disposition::CarriedResource => {
                carried_resources = carried_resources.checked_add(1).ok_or(LIMIT)?;
                let label = if entry.kind.is_empty() {
                    "resource(s)".to_owned()
                } else {
                    entry.kind.clone()
                };
                if let Some(&idx) = carried_resource_index.get(&label) {
                    if let Some(existing) = carried_resource_groups.get_mut(idx) {
                        existing.1 = existing.1.checked_add(1).ok_or(LIMIT)?;
                    }
                } else {
                    let idx = carried_resource_groups.len();
                    carried_resource_index.insert(label.clone(), idx);
                    carried_resource_groups.push((label, 1));
                }
                if entry.severity == Severity::Warning || !entry.approximation.is_empty() {
                    approximated_count = approximated_count.checked_add(1).ok_or(LIMIT)?;
                    if !entry.approximation.is_empty() {
                        approx_notes.push(entry.approximation.clone());
                    }
                }
            }
            Disposition::Refused => {
                refused_count = refused_count.checked_add(1).ok_or(LIMIT)?;
                let bucket_kind = if entry.kind.is_empty() {
                    table_kind_name(entry.table_kind)?.to_owned()
                } else {
                    entry.kind.clone()
                };
                let durable_bucket_kind = if durable_kind.is_empty() {
                    table_kind_name(entry.table_kind)?.to_owned()
                } else {
                    durable_kind.clone()
                };
                let durable_label = if red_name {
                    "(redacted)".to_owned()
                } else {
                    durable_name.clone().unwrap_or_default()
                };
                let key = (bucket_kind.clone(), entry.reason.clone());
                if let Some(&idx) = refused_bucket_index.get(&key) {
                    if let Some(bucket) = refused_buckets.get_mut(idx) {
                        bucket.display_names.push(display_name);
                        bucket.durable_names.push(durable_label);
                        if durable_reason.is_none() {
                            bucket.durable_reason = None;
                        }
                    }
                } else {
                    let idx = refused_buckets.len();
                    refused_bucket_index.insert(key, idx);
                    refused_buckets.push(RefusedBucket {
                        display_kind: bucket_kind,
                        durable_kind: durable_bucket_kind,
                        display_reason: entry.reason.clone(),
                        durable_reason: durable_reason.clone(),
                        display_names: vec![display_name],
                        durable_names: vec![durable_label],
                    });
                }
            }
            Disposition::Approximated => {
                approximated_count = approximated_count.checked_add(1).ok_or(LIMIT)?;
                if !entry.approximation.is_empty() {
                    approx_notes.push(entry.approximation.clone());
                } else if !entry.reason.is_empty() {
                    approx_notes.push(entry.reason.clone());
                }
            }
        }

        durable_rows.push(ReportDiagnostic {
            seq: entry.seq,
            severity: entry.severity.as_str(),
            disposition: entry.disposition.as_str(),
            table_kind: table_kind_name(entry.table_kind)?,
            table_index: entry.table_index,
            object_uuid: format_uuid(&entry.object_uuid),
            redacted,
            name: durable_name.clone(),
            kind: durable_kind.clone(),
            reason: durable_reason.clone(),
            approximation: durable_approx.clone(),
        });

        wire_entries.push(WireEntry {
            entry,
            redacted,
            name: durable_name.unwrap_or_default(),
            kind: durable_kind,
            reason: durable_reason.unwrap_or_default(),
            approx: durable_approx.unwrap_or_default(),
        });
    }

    let carried_total = carried_objects
        .checked_add(carried_resources)
        .ok_or(LIMIT)?;

    // Build user-facing display message.
    let what = object_kinds
        .iter()
        .map(|(kind, count)| {
            let suffix = if *count != 1 { "s" } else { "" };
            format!("{count} {}{suffix}", kind.to_lowercase())
        })
        .collect::<Vec<_>>()
        .join(", ");

    let mut message = if acc.source_basename.is_empty() {
        format!("Imported {carried_objects} object(s)")
    } else {
        format!(
            "Imported {carried_objects} object(s) from {}",
            acc.source_basename
        )
    };
    if !what.is_empty() {
        message.push_str(": ");
        message.push_str(&what);
    }

    let mut notes: Vec<String> = Vec::new();
    for note in approx_notes {
        notes.push(note);
    }
    if !carried_resource_groups.is_empty() {
        let carried_list = carried_resource_groups
            .iter()
            .map(|(label, count)| format!("{count} {label}"))
            .collect::<Vec<_>>()
            .join(", ");
        notes.push(format!("carried {carried_list}"));
    }
    if !refused_buckets.is_empty() {
        let dropped = refused_buckets
            .iter()
            .map(|b| {
                let formatted = format_named(&b.display_kind, &b.display_names, limit);
                if b.display_reason.is_empty() {
                    formatted
                } else {
                    format!("{formatted} [{}]", b.display_reason)
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
        notes.push(format!("NOT imported -- {dropped}"));
    }
    if !notes.is_empty() {
        message.push_str(". ");
        message.push_str(&notes.join("; "));
    }

    // Build durable report JSON (excludes paths/usertext/geometry).
    let carried_kinds: Vec<ReportKindCount> = durable_object_kinds
        .iter()
        .map(|(kind, count)| ReportKindCount {
            kind: kind.clone(),
            count: *count,
        })
        .collect();
    let refused_groups: Vec<ReportRefusedGroup> = refused_buckets
        .iter()
        .map(|b| {
            let show_count = b.durable_names.len().min(limit);
            let shown = b
                .durable_names
                .get(..show_count)
                .unwrap_or(&[])
                .iter()
                .map(|s| {
                    if s.trim().is_empty() {
                        "(unnamed)".to_owned()
                    } else {
                        s.clone()
                    }
                })
                .collect();
            ReportRefusedGroup {
                kind: b.durable_kind.clone(),
                count: b.durable_names.len(),
                shown,
                omitted: b.durable_names.len().saturating_sub(show_count),
                reason: b.durable_reason.clone(),
            }
        })
        .collect();

    let report_struct = DurableReport {
        abi_version: ABI_VERSION,
        counts: ReportCounts {
            carried: carried_total,
            carried_objects,
            carried_resources,
            refused: refused_count,
            approximated: approximated_count,
        },
        named_limit: limit as u32,
        carried_kinds,
        refused_groups,
        diagnostics: durable_rows,
    };
    let report_bytes = serde_json::to_vec(&report_struct).map_err(|_| INVALID)?;
    let message_bytes = message.into_bytes();

    // Serialize binary wire frame.
    let mut records_total_len: usize = 0;
    for w in &wire_entries {
        let rec_len = WIRE_RECORD_PREFIX_SIZE
            .checked_add(w.name.len())
            .and_then(|n| n.checked_add(w.kind.len()))
            .and_then(|n| n.checked_add(w.reason.len()))
            .and_then(|n| n.checked_add(w.approx.len()))
            .ok_or(LIMIT)?;
        if u32::try_from(rec_len).is_err() {
            return Err(LIMIT);
        }
        records_total_len = records_total_len.checked_add(rec_len).ok_or(LIMIT)?;
    }

    let wire_total_len = WIRE_HEADER_SIZE
        .checked_add(records_total_len)
        .and_then(|n| n.checked_add(report_bytes.len()))
        .and_then(|n| n.checked_add(message_bytes.len()))
        .ok_or(LIMIT)?;
    if wire_total_len > MAX_SERIALIZED_BYTES
        || u32::try_from(report_bytes.len()).is_err()
        || u32::try_from(message_bytes.len()).is_err()
        || u32::try_from(wire_entries.len()).is_err()
    {
        return Err(LIMIT);
    }

    let mut wire = Vec::with_capacity(wire_total_len);
    put_u32(&mut wire, ABI_VERSION);
    put_u32(&mut wire, WIRE_HEADER_SIZE as u32);
    put_u64(&mut wire, token);
    put_u64(&mut wire, carried_objects);
    put_u64(&mut wire, carried_resources);
    put_u64(&mut wire, refused_count);
    put_u64(&mut wire, approximated_count);
    put_u32(&mut wire, wire_entries.len() as u32);
    put_u32(&mut wire, limit as u32);
    put_u32(&mut wire, report_bytes.len() as u32);
    put_u32(&mut wire, message_bytes.len() as u32);
    debug_assert_eq!(wire.len(), WIRE_HEADER_SIZE);

    for w in &wire_entries {
        let rec_len =
            WIRE_RECORD_PREFIX_SIZE + w.name.len() + w.kind.len() + w.reason.len() + w.approx.len();
        put_u32(&mut wire, ABI_VERSION);
        put_u32(&mut wire, rec_len as u32);
        put_u32(&mut wire, w.entry.seq);
        put_u32(&mut wire, w.entry.severity.as_u32());
        put_u32(&mut wire, w.entry.disposition.as_u32());
        put_u32(&mut wire, w.entry.table_kind);
        put_i32(&mut wire, w.entry.table_index);
        put_u32(&mut wire, if w.redacted { FLAG_REDACTED } else { 0 });
        wire.extend_from_slice(&w.entry.object_uuid);
        put_u32(&mut wire, w.name.len() as u32);
        put_u32(&mut wire, w.kind.len() as u32);
        put_u32(&mut wire, w.reason.len() as u32);
        put_u32(&mut wire, w.approx.len() as u32);
        wire.extend_from_slice(w.name.as_bytes());
        wire.extend_from_slice(w.kind.as_bytes());
        wire.extend_from_slice(w.reason.as_bytes());
        wire.extend_from_slice(w.approx.as_bytes());
    }
    wire.extend_from_slice(&report_bytes);
    wire.extend_from_slice(&message_bytes);
    debug_assert_eq!(wire.len(), wire_total_len);

    Ok(Finalized {
        wire: Arc::from(wire),
        report: Arc::from(report_bytes),
        message: Arc::from(message_bytes),
    })
}

fn create_session(req: &ImportDiagnosticsCreateV1) -> Result<u64, i32> {
    if req.abi_version != ABI_VERSION
        || req.record_size != CREATE_SIZE
        || req.flags != 0
        || req.reserved != 0
    {
        return Err(INVALID);
    }
    if req.named_limit > MAX_NAMED_LIMIT || req.max_records > MAX_RECORDS {
        return Err(LIMIT);
    }
    let named_limit = if req.named_limit == 0 {
        DEFAULT_NAMED_LIMIT
    } else {
        req.named_limit
    };
    let max_records = if req.max_records == 0 {
        MAX_RECORDS
    } else {
        req.max_records
    };
    let source_raw = read_utf8_field(req.source_name, req.source_name_len)?;
    let source_basename = if source_raw.is_empty() {
        String::new()
    } else {
        basename_of(&source_raw).to_owned()
    };

    let mut store = lock_store()?;
    if store.sessions.len() >= MAX_SESSIONS {
        return Err(LIMIT);
    }
    let mut token = store.next_token;
    while token == 0 || store.sessions.contains_key(&token) {
        token = token.checked_add(1).ok_or(LIMIT)?;
    }
    store.next_token = token.checked_add(1).ok_or(LIMIT)?;
    store.sessions.insert(
        token,
        SessionSlot {
            phase: Arc::new(Mutex::new(SessionPhase::Open(Accumulator {
                named_limit,
                max_records,
                source_basename,
                pending_wire_bytes: WIRE_HEADER_SIZE,
                entries: Vec::new(),
            }))),
            active_leases: 0,
            closing: false,
        },
    );
    Ok(token)
}

fn append_record(token: u64, rec: &ImportDiagnosticRecordV1) -> Result<(), i32> {
    if rec.abi_version != ABI_VERSION || rec.record_size != RECORD_SIZE || rec.table_index < -1 {
        return Err(INVALID);
    }
    let severity = Severity::from_u32(rec.severity)?;
    let disposition = Disposition::from_u32(rec.disposition, severity)?;
    let _ = table_kind_name(rec.table_kind)?;
    let name = read_utf8_field(rec.name, rec.name_len)?;
    let kind = read_utf8_field(rec.kind, rec.kind_len)?;
    let reason = read_utf8_field(rec.reason, rec.reason_len)?;
    let approximation = read_utf8_field(rec.approximation, rec.approximation_len)?;

    let lease = acquire_lease(token)?;
    let fields_len = name
        .len()
        .checked_add(kind.len())
        .and_then(|n| n.checked_add(reason.len()))
        .and_then(|n| n.checked_add(approximation.len()))
        .ok_or(LIMIT)?;
    // Budget wire record + durable JSON row + display note contribution conservatively
    // so admitted sessions finalize within MAX_SERIALIZED_BYTES.
    let rec_budget_bytes = WIRE_RECORD_PREFIX_SIZE
        .checked_add(RECORD_JSON_OVERHEAD)
        .and_then(|n| n.checked_add(fields_len.saturating_mul(3)))
        .ok_or(LIMIT)?;
    let store = lock_store()?;
    let Some(slot) = store.sessions.get(&token) else {
        return Err(ABSENT);
    };
    if slot.closing {
        return Err(CANCELLED);
    }
    let mut phase = lease.phase.lock().map_err(|_| POISONED)?;
    drop(store);
    match &mut *phase {
        SessionPhase::Open(acc) => {
            if acc.entries.len() >= acc.max_records as usize {
                return Err(LIMIT);
            }
            let next_pending = acc
                .pending_wire_bytes
                .checked_add(rec_budget_bytes)
                .ok_or(LIMIT)?;
            if next_pending > MAX_SERIALIZED_BYTES {
                return Err(LIMIT);
            }
            let seq = u32::try_from(acc.entries.len()).map_err(|_| LIMIT)?;
            acc.pending_wire_bytes = next_pending;
            acc.entries.push(Entry {
                seq,
                severity,
                disposition,
                table_kind: rec.table_kind,
                table_index: rec.table_index,
                object_uuid: rec.object_uuid,
                name,
                kind,
                reason,
                approximation,
            });
            Ok(())
        }
        SessionPhase::Finalized(_) => Err(ALREADY_FINALIZED),
        SessionPhase::Cancelled => Err(CANCELLED),
    }
}

fn finalize_session(token: u64) -> Result<(), i32> {
    let lease = acquire_lease(token)?;
    let acc = {
        let phase = lease.phase.lock().map_err(|_| POISONED)?;
        match &*phase {
            SessionPhase::Open(acc) => acc.clone(),
            SessionPhase::Finalized(_) => return Err(ALREADY_FINALIZED),
            SessionPhase::Cancelled => return Err(CANCELLED),
        }
    };
    let finalized = finalize_accumulator(token, &acc)?;
    // Acquire store lock before phase lock (strict order: store -> phase) so
    // release_session setting `closing = true` cannot race past publication.
    let store = lock_store()?;
    let Some(slot) = store.sessions.get(&token) else {
        return Err(ABSENT);
    };
    let mut phase = lease.phase.lock().map_err(|_| POISONED)?;
    if slot.closing {
        if matches!(&*phase, SessionPhase::Open(_)) {
            *phase = SessionPhase::Cancelled;
        }
        return Err(CANCELLED);
    }
    match &*phase {
        SessionPhase::Open(_) => {
            *phase = SessionPhase::Finalized(finalized);
            Ok(())
        }
        SessionPhase::Finalized(_) => Err(ALREADY_FINALIZED),
        SessionPhase::Cancelled => Err(CANCELLED),
    }
}

fn read_part(token: u64, part: u32) -> Result<(Arc<[u8]>, LeaseGuard), i32> {
    if part > PART_MESSAGE {
        return Err(INVALID);
    }
    let lease = acquire_lease(token)?;
    let bytes = {
        let phase = lease.phase.lock().map_err(|_| POISONED)?;
        match &*phase {
            SessionPhase::Open(_) => return Err(NOT_FINALIZED),
            SessionPhase::Finalized(fin) => match part {
                PART_WIRE => Arc::clone(&fin.wire),
                PART_REPORT => Arc::clone(&fin.report),
                PART_MESSAGE => Arc::clone(&fin.message),
                _ => return Err(INVALID),
            },
            SessionPhase::Cancelled => return Err(CANCELLED),
        }
    };
    Ok((bytes, lease))
}

fn release_session(token: u64) -> Result<(), i32> {
    if token == 0 {
        return Err(ABSENT);
    }
    let mut store = lock_store()?;
    let Some(slot) = store.sessions.get_mut(&token) else {
        return Err(ABSENT);
    };
    slot.closing = true;
    if slot.active_leases > 0 {
        return Err(BUSY);
    }
    let removed = store.sessions.remove(&token);
    drop(store);
    drop(removed);
    Ok(())
}

/// Create an import diagnostics accumulator session.
///
/// # Safety
/// Null, misaligned, wrapping, or input/output-overlapping `request`/`token`
/// descriptors, wrong `abi_version`/`record_size`, and invalid `source_name`
/// spans (`null` with nonzero length, `> MAX_FIELD_BYTES`, or address wrap)
/// are rejected with `INVALID`/`LIMIT` before accessing caller memory beyond
/// the 8-byte ABI header. When `request` is accepted, `request` must point to
/// live readable memory for `ImportDiagnosticsCreateV1`, any nonempty
/// `source_name` span must be readable for `source_name_len` bytes, and
/// `token` must point to writable `u64` storage with no concurrent access;
/// on failure `*token` is untouched.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_import_diagnostics_create_v1(
    request: *const ImportDiagnosticsCreateV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<ImportDiagnosticsCreateV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    let req_addr = request as usize;
    let Some(req_end) = req_addr.checked_add(std::mem::size_of::<ImportDiagnosticsCreateV1>())
    else {
        return INVALID;
    };
    let _ = req_end;
    // SAFETY: `request` is non-null; `read_unaligned` forms no reference.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != CREATE_SIZE {
        return INVALID;
    }
    let tok_addr = token as usize;
    let tok_len = std::mem::size_of::<u64>();
    if ranges_overlap(tok_addr, tok_len, req_addr, CREATE_SIZE as usize) {
        return INVALID;
    }
    // SAFETY: `request` is non-null, aligned, and covers `CREATE_SIZE` bytes.
    let req = unsafe { std::ptr::read(request) };
    if req.source_name_len > MAX_FIELD_BYTES {
        return LIMIT;
    }
    if !span_is_valid(req.source_name, req.source_name_len)
        || ranges_overlap(
            tok_addr,
            tok_len,
            req.source_name as usize,
            req.source_name_len,
        )
    {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| create_session(&req))) {
        Ok(Ok(value)) => {
            // SAFETY: `token` is aligned, non-null, non-overlapping, and writable.
            unsafe {
                std::ptr::write(token, value);
            }
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Append one ordered diagnostic record to an open session.
///
/// # Safety
/// Null, misaligned, or wrapping `record` pointers, wrong `abi_version`/
/// `record_size`, and invalid string spans (`null` with nonzero length,
/// `> MAX_FIELD_BYTES`, or address wrap) are rejected before reading field
/// slices. When `record` is accepted, `record` and each nonempty string span
/// must be live and readable without concurrent mutation for this call.
/// Scalar `token` values `0`, unknown, finalized, or closing are safely
/// rejected without memory access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_import_diagnostics_append_v1(
    token: u64,
    record: *const ImportDiagnosticRecordV1,
) -> i32 {
    if record.is_null()
        || !(record as usize).is_multiple_of(std::mem::align_of::<ImportDiagnosticRecordV1>())
        || (record as usize)
            .checked_add(std::mem::size_of::<ImportDiagnosticRecordV1>())
            .is_none()
    {
        return INVALID;
    }
    // SAFETY: `record` is non-null; `read_unaligned` forms no reference.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(record.cast::<u32>()),
            std::ptr::read_unaligned(record.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != RECORD_SIZE {
        return INVALID;
    }
    // SAFETY: `record` is non-null, aligned, and covers `RECORD_SIZE` bytes.
    let rec = unsafe { std::ptr::read(record) };
    for (ptr, len) in [
        (rec.name, rec.name_len),
        (rec.kind, rec.kind_len),
        (rec.reason, rec.reason_len),
        (rec.approximation, rec.approximation_len),
    ] {
        if len > MAX_FIELD_BYTES {
            return LIMIT;
        }
        if !span_is_valid(ptr, len) {
            return INVALID;
        }
    }
    match catch_unwind(AssertUnwindSafe(|| append_record(token, &rec))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Seal the accumulator and materialize immutable wire, durable report, and
/// user-facing display outputs.
///
/// # Safety
/// No caller pointers are dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_import_diagnostics_finalize_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| finalize_session(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read finalized output (`part`: 0=wire, 1=report, 2=message) under
/// caller-capacity / query-required-length semantics. Insufficient capacity
/// leaves `output` byte-for-byte untouched.
///
/// # Safety
/// Null `output` with nonzero `capacity`, `capacity > MAX_OUTPUT_CAPACITY`
/// (512 MiB), `capacity > isize::MAX`, address wrap, and `part > 2` are
/// rejected with `-INVALID` before any write. When `capacity >= required > 0`,
/// `output` must point to `capacity` exclusive writable bytes for this call.
/// Scalar `token` values `0`, unknown, unfinalized, or closing are safely
/// rejected without touching `output`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_import_diagnostics_read_v1(
    token: u64,
    part: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if (output.is_null() && capacity != 0)
        || capacity > crate::MAX_OUTPUT_CAPACITY
        || capacity > isize::MAX as usize
        || (capacity != 0 && (output as usize).checked_add(capacity).is_none())
        || part > PART_MESSAGE
    {
        return -(INVALID as i64);
    }
    match catch_unwind(AssertUnwindSafe(|| read_part(token, part))) {
        Ok(Ok((bytes, lease))) => {
            if bytes.len() <= capacity && !bytes.is_empty() {
                // SAFETY: `capacity >= bytes.len() > 0`, `output` is non-null and
                // caller-owned; `bytes` is an owned Rust `Arc<[u8]>`, and `lease`
                // keeps `release_v1` returning `BUSY` until the copy finishes.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
                }
            }
            let len = bytes.len() as i64;
            drop(lease);
            len
        }
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Close and drain a session token. Rejects new acquisitions, cancels pending
/// work, and frees when no lease is active; returns `BUSY` (15) while retaining
/// the token if a lease is in flight.
///
/// # Safety
/// `token` is a plain scalar; `0`, unknown, or already-released tokens are
/// safely rejected with `ABSENT` without accessing caller memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_import_diagnostics_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| release_session(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_create() -> ImportDiagnosticsCreateV1 {
        ImportDiagnosticsCreateV1 {
            abi_version: ABI_VERSION,
            record_size: CREATE_SIZE,
            flags: 0,
            named_limit: 0,
            max_records: 0,
            reserved: 0,
            source_name: std::ptr::null(),
            source_name_len: 0,
        }
    }

    #[test]
    fn close_and_drain_returns_busy_retains_token_and_rejects_new_acquisitions() {
        let mut token = 0u64;
        let req = empty_create();
        // SAFETY: live locals.
        assert_eq!(
            unsafe { narwhal_import_diagnostics_create_v1(&req, &mut token) },
            OK
        );
        assert_ne!(token, 0);

        let lease = acquire_lease(token).expect("lease acquired");
        // Closing while a lease is active rejects new acquisitions and returns BUSY without freeing.
        // SAFETY: valid token.
        assert_eq!(
            unsafe { narwhal_import_diagnostics_release_v1(token) },
            BUSY
        );
        // SAFETY: valid token.
        assert_eq!(
            unsafe { narwhal_import_diagnostics_finalize_v1(token) },
            CANCELLED
        );
        // SAFETY: valid token.
        assert_eq!(
            unsafe {
                narwhal_import_diagnostics_read_v1(token, PART_MESSAGE, std::ptr::null_mut(), 0)
            },
            -(CANCELLED as i64)
        );
        let rec = ImportDiagnosticRecordV1 {
            abi_version: ABI_VERSION,
            record_size: RECORD_SIZE,
            severity: SEVERITY_REFUSED,
            disposition: DISPOSITION_REFUSED,
            table_kind: TABLE_LAYER,
            table_index: 0,
            object_uuid: [0; 16],
            name: b"R".as_ptr(),
            name_len: 1,
            kind: b"layers".as_ptr(),
            kind_len: 6,
            reason: std::ptr::null(),
            reason_len: 0,
            approximation: std::ptr::null(),
            approximation_len: 0,
        };
        // SAFETY: live locals.
        assert_eq!(
            unsafe { narwhal_import_diagnostics_append_v1(token, &rec) },
            CANCELLED
        );

        // Dropping the last lease allows retry release_v1 to drain and free exactly once.
        drop(lease);
        // SAFETY: valid token.
        assert_eq!(unsafe { narwhal_import_diagnostics_release_v1(token) }, OK);
        // SAFETY: already released.
        assert_eq!(
            unsafe { narwhal_import_diagnostics_release_v1(token) },
            ABSENT
        );
    }
}
