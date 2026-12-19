// SPDX-License-Identifier: GPL-3.0-or-later
//! SDK-only document-state snapshot archive store and C ABI (#673, OURS policy).
//!
//! Admits raw `NWDSNAP1` snapshots produced by same-runtime CONST SDK writers
//! through [`crate::snapshot::index`], materializes immutable little-endian
//! archive records prefixed with `{abi_version=1, record_size}`, and serves
//! caller-capacity reads and lock-free private-model restore leases.
//!
//! No Python pointers, no foreign allocator frees, no host callbacks under
//! Rust locks, and zero production panics.

use crate::snapshot::{self, Section};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, Mutex, OnceLock},
};

pub const ABI_VERSION: u32 = 1;
pub const HEADER_SIZE: usize = 96;
pub const SECTION_PREFIX_SIZE: usize = 32;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const VERSION_MISMATCH: i32 = 2;
pub const INVALID: i32 = 3;
pub const CORRUPT: i32 = 4;
pub const LIMIT: i32 = 5;
pub const BUSY: i32 = 6;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;
pub const CLOSED: i32 = 9;
pub const STALE: i32 = 10;
pub const CANCELLED: i32 = 11;
pub const APPLY_FAILED: i32 = 12;

pub const RESTORE_FLAG_CHECK_DOCUMENT_ID: u32 = 1;
pub const RESTORE_FLAG_CHECK_GENERATION: u32 = 2;

// OURS: bounded admission limits for the document-state archive store.
pub const MAX_ARCHIVES: usize = 4096;
pub const MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;
pub const MAX_SECTIONS: usize = 65_536;

/// C ABI v1 extraction request. Begins with `abi_version` and `record_size`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DocumentStateArchiveExtractV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub wchar_size: u32,
    pub flags: u32,
    pub document_id: [u8; 16],
    pub snapshot_bytes: *const u8,
    pub snapshot_len: u64,
}

// SAFETY: plain C data; raw pointer is borrowed strictly for the synchronous call.
unsafe impl Send for DocumentStateArchiveExtractV1 {}
unsafe impl Sync for DocumentStateArchiveExtractV1 {}

pub type ApplyCallbackFn = unsafe extern "C" fn(
    ctx: *mut std::ffi::c_void,
    archive_bytes: *const u8,
    archive_len: usize,
) -> i32;

/// C ABI v1 private-model restore request. Begins with `abi_version` and `record_size`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DocumentStateArchiveRestorePrivateV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub token: u64,
    pub expected_generation: u64,
    pub expected_wchar_size: u32,
    pub flags: u32,
    pub expected_document_id: [u8; 16],
    pub apply_cb: Option<ApplyCallbackFn>,
    pub apply_ctx: *mut std::ffi::c_void,
}

// SAFETY: plain C data; callback and context are passed through synchronously outside Rust locks.
unsafe impl Send for DocumentStateArchiveRestorePrivateV1 {}
unsafe impl Sync for DocumentStateArchiveRestorePrivateV1 {}

const EXTRACT_REQUEST_SIZE: u32 = std::mem::size_of::<DocumentStateArchiveExtractV1>() as u32;
const RESTORE_REQUEST_SIZE: u32 =
    std::mem::size_of::<DocumentStateArchiveRestorePrivateV1>() as u32;

struct ArchiveEntry {
    generation: u64,
    document_id: [u8; 16],
    wchar_size: u32,
    bytes: Arc<Vec<u8>>,
    leases: usize,
    closing: bool,
    cancelled: bool,
}

struct ArchiveStore {
    next_token: u64,
    next_generation: u64,
    epoch: u64,
    closed: bool,
    total_bytes: u64,
    total_leases: usize,
    entries: HashMap<u64, ArchiveEntry>,
}

static STORE: OnceLock<Mutex<ArchiveStore>> = OnceLock::new();

fn store() -> Result<std::sync::MutexGuard<'static, ArchiveStore>, i32> {
    STORE
        .get_or_init(|| {
            Mutex::new(ArchiveStore {
                next_token: 1,
                next_generation: 1,
                epoch: 1,
                closed: false,
                total_bytes: 0,
                total_leases: 0,
                entries: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

fn span_is_valid<T>(pointer: *const T, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if pointer.is_null() || !(pointer as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (pointer as usize).checked_add(bytes).is_some()
}

fn ranges_overlap(first: usize, first_len: usize, second: usize, second_len: usize) -> bool {
    first_len != 0
        && second_len != 0
        && first < second.saturating_add(second_len)
        && second < first.saturating_add(first_len)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn classify_snapshot_error(err: &str) -> i32 {
    if err.contains("unsupported snapshot version") || err.contains("archive version") {
        VERSION_MISMATCH
    } else {
        CORRUPT
    }
}

fn serialized_size(sections: &[Section]) -> Result<usize, i32> {
    if sections.len() > MAX_SECTIONS || sections.len() > u32::MAX as usize {
        return Err(LIMIT);
    }
    let mut total_size: usize = HEADER_SIZE;
    for s in sections {
        let payload_len = usize::try_from(s.len).map_err(|_| LIMIT)?;
        let record_size = SECTION_PREFIX_SIZE.checked_add(payload_len).ok_or(LIMIT)?;
        if record_size > u32::MAX as usize {
            return Err(LIMIT);
        }
        total_size = total_size.checked_add(record_size).ok_or(LIMIT)?;
    }
    if total_size > MAX_ARCHIVE_BYTES {
        return Err(LIMIT);
    }
    Ok(total_size)
}

struct ArchiveMeta {
    token: u64,
    generation: u64,
    document_id: [u8; 16],
    wchar_size: u32,
    total_size: usize,
    digest: [u8; 32],
}

fn serialize_archive(
    meta: &ArchiveMeta,
    snapshot_bytes: &[u8],
    sections: &[Section],
) -> Result<Vec<u8>, i32> {
    let mut out = Vec::with_capacity(meta.total_size);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, HEADER_SIZE as u32);
    put_u64(&mut out, meta.token);
    put_u64(&mut out, meta.generation);
    out.extend_from_slice(&meta.document_id);
    put_u32(&mut out, meta.wchar_size);
    put_u32(&mut out, sections.len() as u32);
    put_u64(&mut out, meta.total_size as u64);
    put_u64(&mut out, snapshot_bytes.len() as u64);
    out.extend_from_slice(&meta.digest);

    for s in sections {
        let offset = usize::try_from(s.offset).map_err(|_| CORRUPT)?;
        let len = usize::try_from(s.len).map_err(|_| CORRUPT)?;
        let end = offset.checked_add(len).ok_or(CORRUPT)?;
        let payload = snapshot_bytes.get(offset..end).ok_or(CORRUPT)?;
        let record_size = (SECTION_PREFIX_SIZE + len) as u32;
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, record_size);
        put_u32(&mut out, s.tag);
        put_u32(&mut out, 0);
        put_u64(&mut out, s.len);
        put_u64(&mut out, s.offset);
        out.extend_from_slice(payload);
    }
    if out.len() != meta.total_size {
        return Err(CORRUPT);
    }
    Ok(out)
}

fn extract_impl(
    request: *const DocumentStateArchiveExtractV1,
    out_token: *mut u64,
) -> Result<(), i32> {
    if !span_is_valid(request, 1)
        || request.is_null()
        || !span_is_valid(out_token as *const u64, 1)
        || out_token.is_null()
    {
        return Err(INVALID);
    }
    if ranges_overlap(
        request as usize,
        std::mem::size_of::<DocumentStateArchiveExtractV1>(),
        out_token as usize,
        std::mem::size_of::<u64>(),
    ) {
        return Err(INVALID);
    }
    // SAFETY: validated non-null, aligned, and readable for one struct.
    let req = unsafe { &*request };
    if req.abi_version != ABI_VERSION {
        return Err(VERSION_MISMATCH);
    }
    if req.record_size != EXTRACT_REQUEST_SIZE {
        return Err(INVALID);
    }
    if req.flags != 0 || !matches!(req.wchar_size, 2 | 4) {
        return Err(INVALID);
    }
    let snapshot_len = usize::try_from(req.snapshot_len).map_err(|_| LIMIT)?;
    if snapshot_len > MAX_ARCHIVE_BYTES {
        return Err(LIMIT);
    }
    if !span_is_valid(req.snapshot_bytes, snapshot_len) {
        return Err(INVALID);
    }
    if ranges_overlap(
        req.snapshot_bytes as usize,
        snapshot_len,
        out_token as usize,
        std::mem::size_of::<u64>(),
    ) || ranges_overlap(
        req.snapshot_bytes as usize,
        snapshot_len,
        request as usize,
        std::mem::size_of::<DocumentStateArchiveExtractV1>(),
    ) {
        return Err(INVALID);
    }
    let snapshot_bytes = if snapshot_len == 0 {
        &[]
    } else {
        // SAFETY: validated non-null, valid span of `snapshot_len` readable bytes.
        unsafe { std::slice::from_raw_parts(req.snapshot_bytes, snapshot_len) }
    };

    // Enforce declared section-count ceiling before snapshot::index allocates `Vec<Section>`.
    if let Some(count_bytes) = snapshot_bytes.get(20..24) {
        if snapshot_bytes.get(..8) == Some(snapshot::MAGIC.as_slice()) {
            let declared_count = u32::from_le_bytes([
                count_bytes[0],
                count_bytes[1],
                count_bytes[2],
                count_bytes[3],
            ]);
            if declared_count as usize > MAX_SECTIONS {
                return Err(LIMIT);
            }
        }
    }

    let sections =
        snapshot::index(snapshot_bytes, req.wchar_size).map_err(|e| classify_snapshot_error(&e))?;
    let total_size = serialized_size(&sections)?;

    // Check store count and byte budget BEFORE hashing or copying the archive.
    let start_epoch = {
        let guard = store()?;
        if guard.closed {
            return Err(CLOSED);
        }
        if guard.entries.len() >= MAX_ARCHIVES {
            return Err(LIMIT);
        }
        if guard
            .total_bytes
            .checked_add(total_size as u64)
            .is_none_or(|total| total > MAX_TOTAL_BYTES)
        {
            return Err(LIMIT);
        }
        let _ = guard.next_token.checked_add(1).ok_or(LIMIT)?;
        let _ = guard.next_generation.checked_add(1).ok_or(LIMIT)?;
        guard.epoch
    };

    let digest: [u8; 32] = Sha256::digest(snapshot_bytes).into();

    let mut guard = store()?;
    if guard.closed || guard.epoch != start_epoch {
        return Err(CLOSED);
    }
    if guard.entries.len() >= MAX_ARCHIVES {
        return Err(LIMIT);
    }
    let token = guard.next_token;
    let generation = guard.next_generation;
    let next_token = token.checked_add(1).ok_or(LIMIT)?;
    let next_gen = generation.checked_add(1).ok_or(LIMIT)?;
    let new_total = guard
        .total_bytes
        .checked_add(total_size as u64)
        .filter(|total| *total <= MAX_TOTAL_BYTES)
        .ok_or(LIMIT)?;

    let meta = ArchiveMeta {
        token,
        generation,
        document_id: req.document_id,
        wchar_size: req.wchar_size,
        total_size,
        digest,
    };
    let bytes = serialize_archive(&meta, snapshot_bytes, &sections)?;

    guard.next_token = next_token;
    guard.next_generation = next_gen;
    guard.total_bytes = new_total;
    guard.entries.insert(
        token,
        ArchiveEntry {
            generation,
            document_id: req.document_id,
            wchar_size: req.wchar_size,
            bytes: Arc::new(bytes),
            leases: 0,
            closing: false,
            cancelled: false,
        },
    );
    // SAFETY: validated non-null, aligned, non-overlapping writable u64.
    unsafe { *out_token = token };
    Ok(())
}

fn read_impl(token: u64, output: *mut u8, capacity: usize) -> Result<i64, i32> {
    if capacity > isize::MAX as usize {
        return Err(INVALID);
    }
    if capacity > 0 && (output.is_null() || !span_is_valid(output as *const u8, capacity)) {
        return Err(INVALID);
    }
    if token == 0 {
        return Err(ABSENT);
    }
    let (arc, _lease) = {
        let mut guard = store()?;
        if guard.closed {
            return Err(CLOSED);
        }
        let next_total_leases = guard.total_leases.checked_add(1).ok_or(LIMIT)?;
        let Some(entry) = guard.entries.get_mut(&token) else {
            return Err(ABSENT);
        };
        if entry.closing {
            return Err(CLOSED);
        }
        if entry.cancelled {
            return Err(CANCELLED);
        }
        let required = entry.bytes.len();
        if capacity < required {
            // OURS: insufficient capacity (including NULL/0 query) leaves output untouched
            // and does not acquire a lease.
            let required_i64 = i64::try_from(required).map_err(|_| LIMIT)?;
            return Ok(required_i64);
        }
        let next_entry_leases = entry.leases.checked_add(1).ok_or(LIMIT)?;
        entry.leases = next_entry_leases;
        let bytes = Arc::clone(&entry.bytes);
        guard.total_leases = next_total_leases;
        (bytes, LeaseGuard { token })
    };
    let required = arc.len();
    let required_i64 = i64::try_from(required).map_err(|_| LIMIT)?;
    if required > 0 {
        // SAFETY: validated `output` non-null and writable for `capacity >= required` bytes;
        // `arc` is pinned by an active `LeaseGuard` until the copy finishes.
        unsafe {
            std::ptr::copy_nonoverlapping(arc.as_ptr(), output, required);
        }
    }
    Ok(required_i64)
}

struct LeaseGuard {
    token: u64,
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = store() {
            guard.total_leases = guard.total_leases.saturating_sub(1);
            if let Some(entry) = guard.entries.get_mut(&self.token) {
                entry.leases = entry.leases.saturating_sub(1);
            }
        }
    }
}

fn restore_private_impl(request: *const DocumentStateArchiveRestorePrivateV1) -> Result<(), i32> {
    if !span_is_valid(request, 1) || request.is_null() {
        return Err(INVALID);
    }
    // SAFETY: validated non-null, aligned, readable for one struct.
    let req = unsafe { &*request };
    if req.abi_version != ABI_VERSION {
        return Err(VERSION_MISMATCH);
    }
    if req.record_size != RESTORE_REQUEST_SIZE {
        return Err(INVALID);
    }
    if (req.flags & !(RESTORE_FLAG_CHECK_DOCUMENT_ID | RESTORE_FLAG_CHECK_GENERATION)) != 0 {
        return Err(INVALID);
    }
    if !matches!(req.expected_wchar_size, 2 | 4) {
        return Err(INVALID);
    }
    let Some(apply_cb) = req.apply_cb else {
        return Err(INVALID);
    };
    if req.token == 0 {
        return Err(ABSENT);
    }

    let archive = {
        let mut guard = store()?;
        if guard.closed {
            return Err(CLOSED);
        }
        let next_total_leases = guard.total_leases.checked_add(1).ok_or(LIMIT)?;
        let Some(entry) = guard.entries.get_mut(&req.token) else {
            return Err(ABSENT);
        };
        if entry.cancelled {
            return Err(CANCELLED);
        }
        if entry.closing {
            return Err(CLOSED);
        }
        if entry.wchar_size != req.expected_wchar_size {
            return Err(CORRUPT);
        }
        if (req.flags & RESTORE_FLAG_CHECK_GENERATION) != 0
            && entry.generation != req.expected_generation
        {
            return Err(STALE);
        }
        if (req.flags & RESTORE_FLAG_CHECK_DOCUMENT_ID) != 0
            && entry.document_id != req.expected_document_id
        {
            return Err(STALE);
        }
        let next_entry_leases = entry.leases.checked_add(1).ok_or(LIMIT)?;
        entry.leases = next_entry_leases;
        let bytes = Arc::clone(&entry.bytes);
        guard.total_leases = next_total_leases;
        bytes
    };

    // OURS: release all Rust locks before calling host/SDK glue; LeaseGuard ensures
    // active lease counts drain on normal return or unwind.
    let _lease = LeaseGuard { token: req.token };
    // SAFETY: `archive` is pinned for the call via `Arc` and active lease; `apply_cb`
    // is a caller-supplied C ABI function pointer operating on `apply_ctx`.
    let cb_rc = unsafe { apply_cb(req.apply_ctx, archive.as_ptr(), archive.len()) };
    if cb_rc == 0 {
        Ok(())
    } else {
        Err(APPLY_FAILED)
    }
}

fn release_impl(token: u64) -> Result<(), i32> {
    if token == 0 {
        return Err(ABSENT);
    }
    let mut guard = store()?;
    let Some(entry) = guard.entries.get_mut(&token) else {
        return Err(ABSENT);
    };
    // OURS: closing/releasing rejects new acquisitions immediately and waits for active
    // leases to drain (`BUSY` means retain/retry, not free).
    entry.closing = true;
    entry.cancelled = true;
    if entry.leases > 0 {
        return Err(BUSY);
    }
    if let Some(removed) = guard.entries.remove(&token) {
        guard.total_bytes = guard.total_bytes.saturating_sub(removed.bytes.len() as u64);
    }
    Ok(())
}

fn cancel_impl(token: u64) -> Result<(), i32> {
    if token == 0 {
        return Err(ABSENT);
    }
    let mut guard = store()?;
    let Some(entry) = guard.entries.get_mut(&token) else {
        return Err(ABSENT);
    };
    entry.cancelled = true;
    if entry.leases > 0 {
        return Err(BUSY);
    }
    Ok(())
}

fn close_impl() -> Result<(), i32> {
    let mut guard = store()?;
    guard.closed = true;
    guard.epoch = guard.epoch.wrapping_add(1);
    let mut freed_bytes: u64 = 0;
    guard.entries.retain(|_, entry| {
        entry.closing = true;
        entry.cancelled = true;
        if entry.leases > 0 {
            true
        } else {
            freed_bytes = freed_bytes.saturating_add(entry.bytes.len() as u64);
            false
        }
    });
    guard.total_bytes = guard.total_bytes.saturating_sub(freed_bytes);
    if guard.total_leases > 0 || !guard.entries.is_empty() {
        return Err(BUSY);
    }
    Ok(())
}

fn reopen_impl() -> Result<(), i32> {
    let mut guard = store()?;
    if guard.total_leases > 0 || !guard.entries.is_empty() {
        return Err(BUSY);
    }
    guard.closed = false;
    Ok(())
}

fn stats_impl(
    live_archives: *mut u64,
    active_leases: *mut u64,
    total_bytes: *mut u64,
    closed: *mut u32,
) -> Result<(), i32> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for ptr in [live_archives, active_leases, total_bytes] {
        if !ptr.is_null() {
            if !span_is_valid(ptr as *const u64, 1) {
                return Err(INVALID);
            }
            let r = (ptr as usize, std::mem::size_of::<u64>());
            if ranges.iter().any(|o| ranges_overlap(o.0, o.1, r.0, r.1)) {
                return Err(INVALID);
            }
            ranges.push(r);
        }
    }
    if !closed.is_null() {
        if !span_is_valid(closed as *const u32, 1) {
            return Err(INVALID);
        }
        let r = (closed as usize, std::mem::size_of::<u32>());
        if ranges.iter().any(|o| ranges_overlap(o.0, o.1, r.0, r.1)) {
            return Err(INVALID);
        }
    }
    let guard = store()?;
    let n_archives = guard.entries.len() as u64;
    let n_leases = guard.total_leases as u64;
    let n_bytes = guard.total_bytes;
    let is_closed = u32::from(guard.closed);
    drop(guard);
    // SAFETY: each non-null pointer was validated aligned, non-overlapping, and writable.
    unsafe {
        if !live_archives.is_null() {
            *live_archives = n_archives;
        }
        if !active_leases.is_null() {
            *active_leases = n_leases;
        }
        if !total_bytes.is_null() {
            *total_bytes = n_bytes;
        }
        if !closed.is_null() {
            *closed = is_closed;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- C ABI exports

#[no_mangle]
pub extern "C" fn narwhal_document_state_archive_abi() -> u32 {
    ABI_VERSION
}

/// # Safety
/// Caller must guarantee `request` and `token` point to live, properly aligned,
/// initialized/writable, non-overlapping caller storage for the duration of the call,
/// and `request->snapshot_bytes` references a live, readable, immutable buffer of
/// `request->snapshot_len` bytes that does not alias `request` or `token`.
/// Address/span validation cannot detect dangling pointers.
#[no_mangle]
pub unsafe extern "C" fn narwhal_document_state_archive_extract_v1(
    request: *const DocumentStateArchiveExtractV1,
    token: *mut u64,
) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| extract_impl(request, token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// # Safety
/// Caller must guarantee `output` addresses live, non-aliased, writable storage for
/// `capacity` bytes (or is `NULL` when `capacity == 0`) for the duration of the call.
/// Address validation cannot detect dangling pointers.
#[no_mangle]
pub unsafe extern "C" fn narwhal_document_state_archive_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    match catch_unwind(AssertUnwindSafe(|| read_impl(token, output, capacity))) {
        Ok(Ok(len)) => len,
        Ok(Err(status)) => -i64::from(status),
        Err(_) => -i64::from(PANIC),
    }
}

/// # Safety
/// Caller must guarantee `request` addresses live, properly aligned caller storage
/// for the duration of the call, and that `request->apply_cb` is a valid C ABI
/// function pointer for `request->apply_ctx` that never unwinds across the ABI.
#[no_mangle]
pub unsafe extern "C" fn narwhal_document_state_archive_restore_private_v1(
    request: *const DocumentStateArchiveRestorePrivateV1,
) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| restore_private_impl(request))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[no_mangle]
pub extern "C" fn narwhal_document_state_archive_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| release_impl(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[no_mangle]
pub extern "C" fn narwhal_document_state_archive_cancel_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| cancel_impl(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[no_mangle]
pub extern "C" fn narwhal_document_state_archive_close_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(close_impl)) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[no_mangle]
pub extern "C" fn narwhal_document_state_archive_reopen_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(reopen_impl)) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// # Safety
/// Any non-null pointer must address live, aligned, non-overlapping, writable
/// caller storage for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn narwhal_document_state_archive_stats_v1(
    live_archives: *mut u64,
    active_leases: *mut u64,
    total_bytes: *mut u64,
    closed: *mut u32,
) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| {
        stats_impl(live_archives, active_leases, total_bytes, closed)
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}
