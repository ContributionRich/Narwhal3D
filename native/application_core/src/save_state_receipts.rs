// SPDX-License-Identifier: GPL-3.0-or-later
//! Staged-history markers and native save-completion receipts (#686, OURS policy).
//!
//! Captures typed `(document_id, history, top_serial, state_id, uncertain_generation)`
//! markers from the existing `HISTORY_REGISTRY` at save-staging time, consumes async
//! completion at most once, and emits deterministic `current-saved` / `staged-only` /
//! `stale-document` / `failed` / `cancelled` decisions. No geometry or Python callbacks
//! cross this boundary; host field assignment stays minimal integration.
//!
//! Lock order invariant: whenever both `HISTORY_REGISTRY` and `STORE` are held
//! simultaneously, `HISTORY_REGISTRY` is ALWAYS acquired before `STORE` (and
//! `history.rs` never acquires `STORE`), so history reads and receipt transitions
//! are atomic and deadlock-free.

use crate::{HISTORY_REGISTRY, history, master_store};
use std::{
    collections::{HashMap, HashSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, OnceLock},
};

pub const ABI_VERSION: u32 = 1;
pub const RECEIPT_PREFIX_SIZE: usize = 152;
pub const MAX_TARGET_PATH_BYTES: usize = 8192;

// OURS: bounded process-wide admission for save receipts and closed document tombstones.
const MAX_RECEIPTS: usize = 4096;
const MAX_CLOSED_DOCS: usize = 65_536;

pub const OK: i32 = master_store::OK;
pub const ABSENT: i32 = master_store::ABSENT;
pub const INVALID: i32 = master_store::INVALID;
pub const LIMIT: i32 = master_store::LIMIT;
pub const PANIC: i32 = master_store::PANIC;
pub const POISONED: i32 = master_store::POISONED;
pub const HISTORY_UNKNOWN: i32 = history::HISTORY_UNKNOWN;
pub const DUPLICATE: i32 = 15;
pub const BUSY: i32 = 16;
pub const CLOSED: i32 = 17;

pub const JOB_KIND_USER: u32 = 1;
pub const JOB_KIND_AUTOSAVE: u32 = 2;

pub const PHASE_PENDING: u32 = 1;
pub const PHASE_COMPLETED: u32 = 2;

pub const OUTCOME_NONE: u32 = 0;
pub const OUTCOME_SUCCEEDED: u32 = 1;
pub const OUTCOME_FAILED: u32 = 2;
pub const OUTCOME_CANCELLED: u32 = 3;

pub const DECISION_NONE: u32 = 0;
pub const DECISION_CURRENT_SAVED: u32 = 1;
pub const DECISION_STAGED_ONLY: u32 = 2;
pub const DECISION_STALE_DOCUMENT: u32 = 3;
pub const DECISION_FAILED: u32 = 4;
pub const DECISION_CANCELLED: u32 = 5;

pub const FLAG_STAGED_UNCERTAIN: u32 = 1 << 0;
pub const FLAG_HAS_SAVED_MARKERS: u32 = 1 << 1;
pub const FLAG_SHOULD_MARK_SAVED: u32 = 1 << 2;
pub const FLAG_SHOULD_UPDATE_PATH: u32 = 1 << 3;
pub const FLAG_MODIFIED: u32 = 1 << 4;
pub const FLAG_SAVED_UNCERTAIN: u32 = 1 << 5;
pub const FLAG_CANCELLED_BY_CLOSE: u32 = 1 << 6;
pub const FLAG_AUTOSAVE_MATCHED_AT_COMPLETION: u32 = 1 << 7;

pub type DocumentId = [u8; 16];

/// v1 capture request. Must begin with `abi_version = 1` and
/// `record_size = sizeof(SaveStateCaptureV1)` (= 64 on 64-bit targets).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SaveStateCaptureV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub history: u64,
    pub job_id: u64,
    pub job_kind: u32,
    pub reserved: u32,
    pub document_id: DocumentId,
    pub target_path: *const u8,
    pub target_len: u64,
}

// SAFETY: plain C-ABI POD input; raw pointer is only validated and copied during the call.
unsafe impl Send for SaveStateCaptureV1 {}
// SAFETY: plain C-ABI POD input; raw pointer is only validated and copied during the call.
unsafe impl Sync for SaveStateCaptureV1 {}

/// v1 completion request. Must begin with `abi_version = 1` and
/// `record_size = sizeof(SaveStateCompleteV1)` (= 48).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SaveStateCompleteV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub token: u64,
    pub current_history: u64,
    pub outcome: u32,
    pub reserved: u32,
    pub current_document_id: DocumentId,
}

const CAPTURE_SIZE: u32 = std::mem::size_of::<SaveStateCaptureV1>() as u32;
const COMPLETE_SIZE: u32 = std::mem::size_of::<SaveStateCompleteV1>() as u32;

/// Typed staged/saved history markers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryStateMarkers {
    pub top_serial: u64,
    pub state_id: u64,
    pub uncertain_generation: Option<u64>,
}

impl From<history::SaveMarkers> for HistoryStateMarkers {
    fn from(m: history::SaveMarkers) -> Self {
        Self {
            top_serial: m.top_serial,
            state_id: m.state_id,
            uncertain_generation: m.uncertain.then_some(m.generation),
        }
    }
}

/// Safe Rust representation of a decoded receipt (mirrors the C ABI record).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveStateReceipt {
    pub token: u64,
    pub job_id: u64,
    pub job_kind: u32,
    pub phase: u32,
    pub outcome: u32,
    pub decision: u32,
    pub flags: u32,
    pub staged_document_id: DocumentId,
    pub staged_history: u64,
    pub staged_markers: HistoryStateMarkers,
    pub completion_document_id: Option<DocumentId>,
    pub completion_history: Option<u64>,
    pub saved_markers: Option<HistoryStateMarkers>,
    pub target_path: String,
}

impl SaveStateReceipt {
    pub fn should_mark_saved(&self) -> bool {
        (self.flags & FLAG_SHOULD_MARK_SAVED) != 0
    }

    pub fn should_update_path(&self) -> bool {
        (self.flags & FLAG_SHOULD_UPDATE_PATH) != 0
    }

    pub fn modified(&self) -> bool {
        (self.flags & FLAG_MODIFIED) != 0
    }

    pub fn cancelled_by_close(&self) -> bool {
        (self.flags & FLAG_CANCELLED_BY_CLOSE) != 0
    }

    pub fn autosave_matched_at_completion(&self) -> bool {
        (self.flags & FLAG_AUTOSAVE_MATCHED_AT_COMPLETION) != 0
    }
}

struct ReceiptEntry {
    receipt: SaveStateReceipt,
    cancelled_by_close: bool,
    serialized: Vec<u8>,
}

struct Store {
    next_token: u64,
    receipts: HashMap<u64, ReceiptEntry>,
    closing_docs: HashSet<DocumentId>,
    closed_docs: HashSet<DocumentId>,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

fn store() -> Result<std::sync::MutexGuard<'static, Store>, i32> {
    STORE
        .get_or_init(|| {
            Mutex::new(Store {
                next_token: 1,
                receipts: HashMap::new(),
                closing_docs: HashSet::new(),
                closed_docs: HashSet::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

fn history_registry() -> Result<std::sync::MutexGuard<'static, history::Registry>, i32> {
    HISTORY_REGISTRY
        .get_or_init(|| Mutex::new(history::Registry::default()))
        .lock()
        .map_err(|_| POISONED)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn serialize_receipt(r: &SaveStateReceipt) -> Result<Vec<u8>, i32> {
    let target_bytes = r.target_path.as_bytes();
    let total = RECEIPT_PREFIX_SIZE
        .checked_add(target_bytes.len())
        .ok_or(LIMIT)?;
    let record_size = u32::try_from(total).map_err(|_| LIMIT)?;
    let mut out = Vec::with_capacity(total);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, record_size);
    put_u64(&mut out, r.token);
    put_u64(&mut out, r.job_id);
    put_u32(&mut out, r.job_kind);
    put_u32(&mut out, r.phase);
    put_u32(&mut out, r.outcome);
    put_u32(&mut out, r.decision);
    put_u32(&mut out, r.flags);
    put_u32(&mut out, 0);
    out.extend_from_slice(&r.staged_document_id);
    put_u64(&mut out, r.staged_history);
    put_u64(&mut out, r.staged_markers.top_serial);
    put_u64(&mut out, r.staged_markers.state_id);
    put_u64(&mut out, r.staged_markers.uncertain_generation.unwrap_or(0));
    out.extend_from_slice(&r.completion_document_id.unwrap_or([0u8; 16]));
    put_u64(&mut out, r.completion_history.unwrap_or(0));
    if let Some(saved) = r.saved_markers {
        put_u64(&mut out, saved.top_serial);
        put_u64(&mut out, saved.state_id);
        put_u64(&mut out, saved.uncertain_generation.unwrap_or(0));
    } else {
        put_u64(&mut out, 0);
        put_u64(&mut out, 0);
        put_u64(&mut out, 0);
    }
    put_u64(&mut out, target_bytes.len() as u64);
    out.extend_from_slice(target_bytes);
    Ok(out)
}

fn span_is_valid(pointer: *const u8, len: usize) -> bool {
    if len == 0 || pointer.is_null() {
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

fn is_valid_document_id(id: &DocumentId) -> bool {
    *id != [0u8; 16]
}

fn validate_target_path(target_path: &str) -> Result<(), i32> {
    if target_path.is_empty()
        || target_path.len() > MAX_TARGET_PATH_BYTES
        || target_path.as_bytes().contains(&0)
    {
        return Err(INVALID);
    }
    Ok(())
}

/// Evaluate the saved-state decision for a completed save receipt against the
/// staged snapshot and the current document/history state.
fn evaluate_decision(
    receipt: &SaveStateReceipt,
    live: history::SaveMarkers,
) -> (u32, u32, u32, Option<HistoryStateMarkers>) {
    let mut flags = receipt.flags & FLAG_STAGED_UNCERTAIN;
    let current_markers = HistoryStateMarkers::from(live);
    let same_markers = !live.pending && current_markers == receipt.staged_markers;
    let saved = receipt.staged_markers;
    flags |= FLAG_HAS_SAVED_MARKERS;
    if saved.uncertain_generation.is_some() {
        flags |= FLAG_SAVED_UNCERTAIN;
    }
    let decision = if same_markers {
        DECISION_CURRENT_SAVED
    } else {
        DECISION_STAGED_ONLY
    };
    if receipt.job_kind == JOB_KIND_USER {
        flags |= FLAG_SHOULD_MARK_SAVED | FLAG_SHOULD_UPDATE_PATH;
        if !same_markers || is_history_modified(current_markers, live.captured, saved) {
            flags |= FLAG_MODIFIED;
        }
    } else {
        // AutoSave never clears modified or updates doc_path.
        flags |= FLAG_MODIFIED;
        if same_markers && !live.captured {
            flags |= FLAG_AUTOSAVE_MATCHED_AT_COMPLETION;
        }
    }
    (OUTCOME_SUCCEEDED, decision, flags, Some(saved))
}

/// Safe Rust wrapper for capturing a save-state receipt from the existing history.
///
/// Refuses `BUSY` while Undo/Redo navigation is pending or an open edit record has
/// already captured a pre-edit snapshot, so staged receipts always correspond to a
/// settled history `state_id`.
pub fn capture_receipt(
    document_id: DocumentId,
    history_id: u64,
    job_id: u64,
    job_kind: u32,
    target_path: &str,
) -> Result<u64, i32> {
    if !is_valid_document_id(&document_id)
        || history_id == 0
        || job_id == 0
        || (job_kind != JOB_KIND_USER && job_kind != JOB_KIND_AUTOSAVE)
    {
        return Err(INVALID);
    }
    validate_target_path(target_path)?;

    // Quick pre-check for closed/closing documents (dropped immediately so lock order
    // HISTORY_REGISTRY -> STORE is strictly respected below).
    {
        let st = store()?;
        if st.closing_docs.contains(&document_id) || st.closed_docs.contains(&document_id) {
            return Err(CLOSED);
        }
    }

    // Hold HISTORY_REGISTRY across STORE insertion so no edit or navigation can
    // interleave between reading markers and registering the pending receipt.
    let h_guard = history_registry()?;
    let live = h_guard.save_markers(history_id)?;
    if live.pending || live.captured {
        return Err(BUSY);
    }
    let staged_markers = HistoryStateMarkers::from(live);

    let mut st = store()?;
    if st.closing_docs.contains(&document_id) || st.closed_docs.contains(&document_id) {
        return Err(CLOSED);
    }
    if st.receipts.len() >= MAX_RECEIPTS {
        return Err(LIMIT);
    }
    let mut token = st.next_token;
    while token == 0 || st.receipts.contains_key(&token) {
        token = token.checked_add(1).ok_or(LIMIT)?;
    }
    let next_token = token.checked_add(1).ok_or(LIMIT)?;

    let mut flags = 0u32;
    if staged_markers.uncertain_generation.is_some() {
        flags |= FLAG_STAGED_UNCERTAIN;
    }
    let receipt = SaveStateReceipt {
        token,
        job_id,
        job_kind,
        phase: PHASE_PENDING,
        outcome: OUTCOME_NONE,
        decision: DECISION_NONE,
        flags,
        staged_document_id: document_id,
        staged_history: history_id,
        staged_markers,
        completion_document_id: None,
        completion_history: None,
        saved_markers: None,
        target_path: target_path.to_owned(),
    };
    let serialized = serialize_receipt(&receipt)?;
    st.next_token = next_token;
    st.receipts.insert(
        token,
        ReceiptEntry {
            receipt,
            cancelled_by_close: false,
            serialized,
        },
    );
    Ok(token)
}

/// Safe Rust wrapper for completing a pending receipt exactly once.
///
/// Acquires `HISTORY_REGISTRY` before `STORE` when `outcome == OUTCOME_SUCCEEDED`,
/// ensuring the live history read and receipt transition are atomic. Close-cancelled
/// receipts, explicit `FAILED`/`CANCELLED` outcomes, and `STALE_DOCUMENT` identity
/// mismatches finalize without requiring the retired history handle to still exist.
pub fn complete_receipt(
    token: u64,
    current_document_id: DocumentId,
    current_history: u64,
    outcome: u32,
) -> Result<(), i32> {
    if token == 0
        || !is_valid_document_id(&current_document_id)
        || current_history == 0
        || !matches!(
            outcome,
            OUTCOME_SUCCEEDED | OUTCOME_FAILED | OUTCOME_CANCELLED
        )
    {
        return Err(INVALID);
    }

    // Lock order: HISTORY_REGISTRY (if SUCCEEDED) -> STORE.
    let h_guard = if outcome == OUTCOME_SUCCEEDED {
        Some(history_registry()?)
    } else {
        None
    };

    let mut st = store()?;
    let entry = st.receipts.get_mut(&token).ok_or(ABSENT)?;
    if entry.receipt.phase != PHASE_PENDING {
        return Err(DUPLICATE);
    }

    let base_flags = entry.receipt.flags & FLAG_STAGED_UNCERTAIN;
    let (final_outcome, decision, flags, saved_markers) = if entry.cancelled_by_close {
        (
            OUTCOME_CANCELLED,
            DECISION_CANCELLED,
            base_flags | FLAG_CANCELLED_BY_CLOSE,
            None,
        )
    } else if outcome == OUTCOME_FAILED {
        (OUTCOME_FAILED, DECISION_FAILED, base_flags, None)
    } else if outcome == OUTCOME_CANCELLED {
        (OUTCOME_CANCELLED, DECISION_CANCELLED, base_flags, None)
    } else if current_document_id != entry.receipt.staged_document_id
        || current_history != entry.receipt.staged_history
    {
        (OUTCOME_SUCCEEDED, DECISION_STALE_DOCUMENT, base_flags, None)
    } else {
        let Some(ref h) = h_guard else {
            return Err(POISONED);
        };
        let live = h.save_markers(current_history)?;
        evaluate_decision(&entry.receipt, live)
    };

    let mut updated = entry.receipt.clone();
    updated.phase = PHASE_COMPLETED;
    updated.outcome = final_outcome;
    updated.decision = decision;
    updated.flags = flags;
    updated.completion_document_id = Some(current_document_id);
    updated.completion_history = Some(current_history);
    updated.saved_markers = saved_markers;
    let serialized = serialize_receipt(&updated)?;
    entry.receipt = updated;
    entry.serialized = serialized;
    Ok(())
}

/// Safe Rust wrapper for reading the serialized receipt bytes.
pub fn read_receipt_bytes(token: u64) -> Result<Vec<u8>, i32> {
    if token == 0 {
        return Err(ABSENT);
    }
    let st = store()?;
    let entry = st.receipts.get(&token).ok_or(ABSENT)?;
    Ok(entry.serialized.clone())
}

/// Safe Rust wrapper for releasing a receipt token once.
pub fn release_receipt(token: u64) -> Result<(), i32> {
    if token == 0 {
        return Err(ABSENT);
    }
    let mut st = store()?;
    let entry = st.receipts.remove(&token).ok_or(ABSENT)?;
    let doc_id = entry.receipt.staged_document_id;
    if st.closing_docs.contains(&doc_id)
        && !st
            .receipts
            .values()
            .any(|e| e.receipt.staged_document_id == doc_id)
    {
        // All leases drained for this closing document; finalize if within tombstone budget.
        if st.closed_docs.len() < MAX_CLOSED_DOCS {
            st.closing_docs.remove(&doc_id);
            st.closed_docs.insert(doc_id);
        }
    }
    Ok(())
}

/// Safe Rust wrapper for closing and draining a document's save-receipt scope.
/// Rejects new captures, cancels pending receipts, and returns `BUSY` while live
/// receipt tokens remain unreleased for `document_id`.
pub fn close_document(document_id: DocumentId) -> Result<(), i32> {
    if !is_valid_document_id(&document_id) {
        return Err(INVALID);
    }
    let mut st = store()?;
    if st.closed_docs.contains(&document_id) {
        return Ok(());
    }
    if !st.closing_docs.contains(&document_id)
        && st.closing_docs.len() + st.closed_docs.len() >= MAX_CLOSED_DOCS
    {
        return Err(LIMIT);
    }
    st.closing_docs.insert(document_id);

    let mut live_for_doc = false;
    for entry in st.receipts.values_mut() {
        if entry.receipt.staged_document_id == document_id {
            live_for_doc = true;
            if entry.receipt.phase == PHASE_PENDING && !entry.cancelled_by_close {
                entry.cancelled_by_close = true;
                entry.receipt.flags |= FLAG_CANCELLED_BY_CLOSE;
                entry.serialized = serialize_receipt(&entry.receipt)?;
            }
        }
    }
    if live_for_doc {
        return Err(BUSY);
    }
    st.closing_docs.remove(&document_id);
    st.closed_docs.insert(document_id);
    Ok(())
}

/// Check whether `current` is modified relative to `saved` under the host's
/// `doc_modified` contract (returns `false` when unmodified, `true` when modified).
pub fn is_history_modified(
    current: HistoryStateMarkers,
    current_captured: bool,
    saved: HistoryStateMarkers,
) -> bool {
    if current.uncertain_generation.is_some() {
        return current.uncertain_generation != saved.uncertain_generation;
    }
    saved.uncertain_generation.is_some() || current_captured || current.state_id != saved.state_id
}

/// Check whether a completed autosave's `saved` markers still cover the live
/// history state right now (callers must also check recovery file existence).
pub fn autosave_covers_current(
    current: HistoryStateMarkers,
    current_captured: bool,
    saved: HistoryStateMarkers,
) -> bool {
    !is_history_modified(current, current_captured, saved)
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_save_state_receipts_abi() -> u32 {
    ABI_VERSION
}

/// Capture staged history markers for a background save job and return a
/// generation-tagged receipt token. On failure `*token` is left untouched.
///
/// # Safety
/// `request` must address one aligned `SaveStateCaptureV1`; `target_path` must
/// address `target_len` readable UTF-8 bytes during the call; `token` must
/// address one aligned, writable `u64` that does not overlap `request` or
/// `target_path`. No pointers are retained after return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_save_state_receipts_capture_v1(
    request: *const SaveStateCaptureV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<SaveStateCaptureV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    let request_addr = request as usize;
    // SAFETY: non-null pointer; `read_unaligned` validates metadata before reading whole struct.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != CAPTURE_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and validated struct version/size.
    let req = unsafe { std::ptr::read(request) };
    if req.reserved != 0 {
        return INVALID;
    }
    if req.target_len > MAX_TARGET_PATH_BYTES as u64 {
        return if req.target_len > isize::MAX as u64 {
            LIMIT
        } else {
            INVALID
        };
    }
    let Ok(target_len) = usize::try_from(req.target_len) else {
        return LIMIT;
    };
    if !span_is_valid(req.target_path, target_len) {
        return INVALID;
    }
    let token_addr = token as usize;
    let token_len = std::mem::size_of::<u64>();
    if ranges_overlap(token_addr, token_len, request_addr, CAPTURE_SIZE as usize)
        || ranges_overlap(token_addr, token_len, req.target_path as usize, target_len)
    {
        return INVALID;
    }

    let result = catch_unwind(AssertUnwindSafe(|| -> Result<u64, i32> {
        // SAFETY: span_is_valid checked non-null, non-empty, non-wrapping length.
        let path_bytes = unsafe { std::slice::from_raw_parts(req.target_path, target_len) };
        let path_str = std::str::from_utf8(path_bytes).map_err(|_| INVALID)?;
        capture_receipt(
            req.document_id,
            req.history,
            req.job_id,
            req.job_kind,
            path_str,
        )
    }));
    match result {
        Ok(Ok(issued)) => {
            // SAFETY: aligned, non-overlapping writable u64 validated above.
            unsafe { *token = issued };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Consume save completion at most once for `request->token` and freeze the
/// receipt decision. Duplicate completion returns `DUPLICATE` (15).
///
/// # Safety
/// `request` must address one aligned `SaveStateCompleteV1` for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_save_state_receipts_complete_v1(
    request: *const SaveStateCompleteV1,
) -> i32 {
    if request.is_null()
        || !(request as usize).is_multiple_of(std::mem::align_of::<SaveStateCompleteV1>())
    {
        return INVALID;
    }
    // SAFETY: non-null pointer; `read_unaligned` validates metadata before reading whole struct.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != COMPLETE_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and validated struct version/size.
    let req = unsafe { std::ptr::read(request) };
    if req.reserved != 0 {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| {
        complete_receipt(
            req.token,
            req.current_document_id,
            req.current_history,
            req.outcome,
        )
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read the serialized receipt record for `token`. Returns required byte length;
/// copies only when `required <= capacity`, leaving `output` untouched when
/// insufficient (including `NULL, 0` length query). Unknown/released token -> `-1`.
///
/// # Safety
/// `output` addresses `capacity` writable bytes (or is null with `capacity == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_save_state_receipts_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if (output.is_null() && capacity != 0) || capacity > isize::MAX as usize {
        return -(INVALID as i64);
    }
    match catch_unwind(AssertUnwindSafe(|| read_receipt_bytes(token))) {
        Ok(Ok(bytes)) => {
            if bytes.len() <= capacity {
                // SAFETY: non-null output with checked capacity >= bytes.len().
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
                }
            }
            bytes.len() as i64
        }
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Release `token` once and free its receipt storage. Unknown/already-released -> `ABSENT` (1).
///
/// # Safety
/// `token` must be an opaque receipt token returned by `capture_v1` (or 0 / stale,
/// which cleanly returns `ABSENT`); no pointers are dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_save_state_receipts_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| release_receipt(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Close and drain the save-receipt scope for `document_id` (16-byte UUID).
/// Rejects new captures (`CLOSED` = 17), cancels pending receipts for `document_id`,
/// and returns `BUSY` (16) without freeing while any live receipts remain for
/// `document_id`; caller retries after releasing them until `OK` (0).
///
/// # Safety
/// `document_id` must address 16 readable bytes for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_save_state_receipts_close_v1(document_id: *const u8) -> i32 {
    if document_id.is_null() || (document_id as usize).checked_add(16).is_none() {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: non-null pointer with 16 readable bytes checked above.
        let slice = unsafe { std::slice::from_raw_parts(document_id, 16) };
        let id: DocumentId = slice.try_into().map_err(|_| INVALID)?;
        close_document(id)
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}
